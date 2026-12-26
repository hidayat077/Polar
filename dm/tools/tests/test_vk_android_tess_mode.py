"""Tests for vk_android_build.py's tess_mode_of() GLSLC control-section decoder and vk_android_spv.py's tess_mode()
OpExecutionMode rewriter (domain primitive, spacing, winding inversion for Vulkan UPPER_LEFT, and PointMode)."""
import ast
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
TOOLS = REPO / 'dm/gfx/tools'
sys.path.insert(0, str(TOOLS))
import dmsh_ampere  # noqa: E402
import vk_android_spv as spv  # noqa: E402


def _load_tess_mode_of():
    src = (TOOLS / 'vk_android_build.py').read_text()
    tree = ast.parse(src)
    body = []
    for n in tree.body:
        if isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id in ('GL_TESS_PRIM', 'GL_TESS_SPACING', 'GL_TESS_ORDER') for t in n.targets):
            body.append(n)
        elif isinstance(n, ast.FunctionDef) and n.name == 'tess_mode_of':
            body.append(n)
    ns = {'struct': struct, 'dmsh_ampere': dmsh_ampere}
    exec(compile(ast.Module(body=body, type_ignores=[]), 'vk_android_build.py', 'exec'), ns)
    return ns['tess_mode_of']


tess_mode_of = _load_tess_mode_of()


def make_ctl(prim, spacing, point, order, length=0x850, magic=b'\x34\x12\x76\x98', prefix=b''):
    ctl = bytearray(length)
    ctl[0:4] = magic
    if length >= 0x748:
        struct.pack_into('<4I', ctl, 0x738, prim, spacing, point, order)
    return prefix + bytes(ctl)


def make_minimal_tes_spv(prim=spv.EM_TRIANGLES, spacing=spv.EM_SPACING_EQUAL, order=spv.EM_ORDER_CW, point=False):
    def s_words(s):
        b = s.encode() + b'\0'
        b += b'\0' * (-len(b) % 4)
        return list(struct.unpack(f'<{len(b) // 4}I', b))

    ins = [
        [2 << 16 | spv.OP_CAPABILITY, 3],                 # Tessellation
        [3 << 16 | 14, 0, 1],                             # OpMemoryModel Logical GLSL450
    ]
    nm = s_words('main')
    ins.append([(3 + len(nm)) << 16 | spv.OP_ENTRY_POINT, 2, 4, *nm])   # TessellationEvaluation, %4
    ins.append([3 << 16 | spv.OP_EXECUTION_MODE, 4, prim])
    ins.append([3 << 16 | spv.OP_EXECUTION_MODE, 4, spacing])
    ins.append([3 << 16 | spv.OP_EXECUTION_MODE, 4, order])
    if point:
        ins.append([3 << 16 | spv.OP_EXECUTION_MODE, 4, spv.EM_POINT_MODE])
    ins += [
        [2 << 16 | spv.OP_TYPE_VOID, 1],
        [3 << 16 | 33, 2, 1],                             # OpTypeFunction %2 %1
        [5 << 16 | spv.OP_FUNCTION, 1, 4, 0, 2],          # void main()
        [2 << 16 | spv.OP_LABEL, 5],
        [1 << 16 | spv.OP_RETURN],
        [1 << 16 | spv.OP_FUNCTION_END],
    ]
    words = [spv.MAGIC, 0x00010500, 0, 6, 0]
    for x in ins:
        words.extend(x)
    return struct.pack(f'<{len(words)}I', *words)


def exec_modes(m):
    entry = m.entry_function()
    return [x[2] for x in m.ins if (x[0] & 0xffff) == spv.OP_EXECUTION_MODE and len(x) == 3 and x[1] == entry]


class TessModeDecode(unittest.TestCase):
    def test_witcher3_quads_fractional_even_cw(self):
        rec = make_ctl(0x0007, 0x8E7C, 0, 0x0900, prefix=b'\0' * 16)
        self.assertEqual(tess_mode_of('ds', rec), {'prim': 'quads', 'spacing': 'fractional_even', 'cw': True, 'point': False})

    def test_triangles_equal_ccw_point(self):
        rec = make_ctl(0x0004, 0x0202, 1, 0x0901)
        self.assertEqual(tess_mode_of('ds', rec), {'prim': 'triangles', 'spacing': 'equal', 'cw': False, 'point': True})

    def test_isolines_fractional_odd(self):
        rec = make_ctl(0x8E7A, 0x8E7B, 0, 0x0901)
        self.assertEqual(tess_mode_of('ds', rec), {'prim': 'isolines', 'spacing': 'fractional_odd', 'cw': False, 'point': False})

    def test_guards(self):
        quad = make_ctl(0x0007, 0x8E7C, 0, 0x0900)
        self.assertIsNone(tess_mode_of('hs', quad))
        self.assertIsNone(tess_mode_of('vs', quad))
        self.assertIsNone(tess_mode_of('ps', quad))
        self.assertIsNone(tess_mode_of('ds', make_ctl(0, 0, 0, 0, length=0x100)))    # short ctl
        self.assertIsNone(tess_mode_of('ds', make_ctl(0, 0, 0, 0)))                  # all zero
        self.assertIsNone(tess_mode_of('ds', b'\x00' * 0x850))                       # no magic
        # NVN2 control section (dmsh_ampere.is_nvn2: magic + CTL_VERSION 0xc9)
        nvn2 = bytearray(0x850)
        struct.pack_into('<II', nvn2, 0, dmsh_ampere.CTL_MAGIC, dmsh_ampere.CTL_VERSION)
        struct.pack_into('<4I', nvn2, 0x738, 0x0007, 0x8E7C, 0, 0x0900)
        self.assertTrue(dmsh_ampere.is_nvn2(bytes(nvn2)))
        self.assertIsNone(tess_mode_of('ds', bytes(nvn2)))


class TessModeRewrite(unittest.TestCase):
    def test_rewrite_quads_and_noop(self):
        m = spv.Module(make_minimal_tes_spv())
        self.assertTrue(spv.tess_mode(m, 'quads', 'fractional_even', True, False))
        self.assertEqual(exec_modes(m), [spv.EM_QUADS, spv.EM_SPACING_FRAC_EVEN, spv.EM_ORDER_CCW])
        self.assertFalse(spv.tess_mode(m, 'quads', 'fractional_even', True, False))
        sv = shutil.which('spirv-val')
        if sv:
            with tempfile.NamedTemporaryFile(suffix='.spv') as tf:
                tf.write(m.data())
                tf.flush()
                r = subprocess.run([sv, '--target-env', 'vulkan1.3', tf.name], capture_output=True, text=True)
                self.assertEqual(r.returncode, 0, r.stderr)

    def test_point_mode_insert_and_remove(self):
        m = spv.Module(make_minimal_tes_spv())
        self.assertTrue(spv.tess_mode(m, 'isolines', 'fractional_odd', False, True))
        self.assertEqual(set(exec_modes(m)), {spv.EM_ISOLINES, spv.EM_SPACING_FRAC_ODD, spv.EM_ORDER_CW, spv.EM_POINT_MODE})
        self.assertFalse(spv.tess_mode(m, 'isolines', 'fractional_odd', False, True))
        self.assertTrue(spv.tess_mode(m, 'isolines', 'fractional_odd', False, False))
        self.assertEqual(exec_modes(m), [spv.EM_ISOLINES, spv.EM_SPACING_FRAC_ODD, spv.EM_ORDER_CW])


if __name__ == '__main__':
    unittest.main()
