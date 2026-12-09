"""BaryCoordKHR loads lowered to centroid weights (vka_spv_lower_barycentric_fallback in vka_spvpatch.c).

A driver without VK_KHR_fragment_shader_barycentric (Turnip: its ir3 has no load_barycentric_coord_* case
and faults in ir3_context_error's UNREACHABLE fallthrough on them; Devil May Cry 5's a2773b3d0a9cfb60 and
e2d0fdcf8f6b936f) never sees a barycentric load: every load of the BaryCoordKHR / BaryCoordNoPerspKHR
variables becomes 1/3 per component, and the capability, the SPIR-V extension, the variables and their
chains go. dm_pv* inputs (plain flat Location inputs) are untouched. A module with a PerVertexKHR
capability/decoration, or a barycentric variable used other than by those loads, is refused (used as
built). Literal operands that numerically equal a barycentric variable's id (an extended-instruction
number, a decoration offset) are not uses and do not refuse it (Devil May Cry 5's f0825a0530fdd805:
OpExtInst NMin's literal 79 equals the BaryCoordKHR variable's id). Built with the host's C compiler;
the spirv-val check is skipped without SPIRV-Tools. The real library modules are checked when
DM_TEST_VK_LIB points at a dmsh_vk.lib.
"""
import os
import shutil
import struct
import subprocess
import tempfile
from pathlib import Path
import unittest

REPO = Path(__file__).resolve().parents[3]
SRC = REPO / 'dm/gfx/vk_android/vka_spvpatch.c'
MAIN = r'''
#include "vka_spvpatch.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static uint32_t *rd(const char *p, size_t *n) {
    FILE *f = fopen(p, "rb"); if (!f) return NULL;
    fseek(f, 0, SEEK_END); long z = ftell(f); rewind(f);
    uint32_t *w = malloc(z); if (fread(w, 1, z, f) != (size_t)z) return NULL;
    fclose(f); *n = z / 4; return w;
}
int main(int argc, char **v) {
    size_t nw = 0; uint32_t *w = rd(v[2], &nw); if (!w) return 2;
    char e[256]; e[0] = 0; size_t on = 0; int ch = 0; uint32_t *o;
    if (!strcmp(v[1], "fallback")) {
        o = vka_spv_lower_barycentric_fallback(w, nw, &on, &ch, e, sizeof e);
    } else {   // stacked: prep_words order for these four (RSQ guard, divide guard, high-location remap, fallback)
        uint32_t *cur = w; size_t cn = nw;
        uint32_t *o1 = vka_spv_safe_rsqrt(cur, cn, &on, &ch, e, sizeof e); if (o1) { cur = o1; cn = on; }
        e[0] = 0; o1 = vka_spv_safe_fdiv(cur, cn, &on, &ch, e, sizeof e); if (o1) { cur = o1; cn = on; }
        e[0] = 0; o1 = vka_spv_remap_high_locations(cur, cn, &on, &ch, e, sizeof e); if (o1) { cur = o1; cn = on; }
        e[0] = 0; o = vka_spv_lower_barycentric_fallback(cur, cn, &on, &ch, e, sizeof e);
        if (!o && !e[0]) { o = cur; on = cn; ch = 0; }
    }
    if (!o) { printf("null:%s\n", e); return 0; }
    printf("ok:%d\n", ch);
    if (argc > 3) { FILE *f = fopen(v[3], "wb"); fwrite(o, 4, on, f); fclose(f); }
    return 0;
}
'''
OpCapability, OpExtension, OpMemoryModel, OpEntryPoint, OpExecutionMode, OpName, OpVariable, OpFunction, OpLabel, \
    OpAccessChain, OpLoad, OpStore, OpCompositeExtract, OpReturn, OpFunctionEnd, OpDecorate = \
    17, 10, 14, 15, 16, 5, 59, 54, 248, 65, 61, 62, 81, 253, 56, 71
CapShader, In, Out = 1, 1, 3
FragModel, OriginUpperLeft = 4, 7
DecBuiltIn, DecLocation, DecFlat, DecPerVertex = 11, 30, 14, 5285
CapBarycentric = 5284
BaryCoordKHR, BaryCoordNoPerspKHR = 5286, 5287
THIRD = 0x3eaaaaab   # 1.0f / 3.0f


def ins(op, *a):
    return [(len(a) + 1) << 16 | op, *a]


def words_of(s):
    b = s.encode() + b'\0'
    b += b'\0' * (-len(b) % 4)
    return list(struct.unpack(f'<{len(b) // 4}I', b))


def bary_refs(data):
    """(capability, builtin decoration, extension string) present in the module?"""
    w = struct.unpack(f'<{len(data) // 4}I', data)
    cap = dec = False
    i = 5
    while i < len(w):
        op, ln = w[i] & 0xffff, w[i] >> 16
        if not ln: break
        if op == OpCapability and ln == 2 and w[i + 1] == CapBarycentric: cap = True
        if op == OpDecorate and ln >= 4 and w[i + 2] == DecBuiltIn and w[i + 3] in (BaryCoordKHR, BaryCoordNoPerspKHR): dec = True
        i += ln
    return cap, dec, b'SPV_KHR_fragment_shader_barycentric' in data


def fs_module(bary_builtin=BaryCoordKHR, direct=False, dynamic=False, pervertex=False, store_to_bary=False, cap=True,
              bary_id=20, extinst_literal=None, extinst_operand_bary=False, member_offset=None):
    """A fragment shader reading its barycentric variable (through access chains by default, one direct vec3
    load with direct=True, a dynamic index with dynamic=True), plus a plain Location 0 output.
    extinst_literal: also emit a GLSL.std.450 OpExtInst whose literal extended-instruction number is this
    (a float binary op over the first loaded component); extinst_operand_bary: that instruction's first
    operand is the barycentric variable itself instead. member_offset: also emit an OpMemberDecorate
    Offset with this literal parameter on a struct type."""
    void, fn, f32, i32, v3, v4, pin3, pout4, pinf, main_id, lbl, pini = 1, 2, 3, 4, 5, 6, 7, 8, 9, 90, 10, 11
    bary, out0, in_dyn = bary_id, 21, 22
    glsl_set, struct_ty = 23, 24
    c1, c2, third = 30, 31, 32
    w = ins(OpCapability, CapShader)
    if cap: w += ins(OpCapability, CapBarycentric)
    if cap: w += ins(OpExtension, *words_of('SPV_KHR_fragment_shader_barycentric'))
    if extinst_literal is not None: w += ins(11, glsl_set, *words_of('GLSL.std.450'))
    w += ins(OpMemoryModel, 0, 1)
    iface = [bary, out0] + ([in_dyn] if dynamic else [])
    w += ins(OpEntryPoint, FragModel, main_id, *words_of('main'), *iface)
    w += ins(OpExecutionMode, main_id, OriginUpperLeft)
    w += ins(OpName, bary, *words_of('bary'))
    w += ins(OpDecorate, bary, DecBuiltIn, bary_builtin)
    w += ins(OpDecorate, out0, DecLocation, 0)
    if member_offset is not None: w += ins(72, struct_ty, 0, 35, member_offset)   # OpMemberDecorate Offset
    if dynamic: w += ins(OpDecorate, in_dyn, DecLocation, 5) + ins(OpDecorate, in_dyn, DecFlat)
    if pervertex: w += ins(OpDecorate, out0, DecPerVertex)
    w += ins(19, void) + ins(33, fn, void) + ins(22, f32, 32) + ins(21, i32, 32, 0) \
        + ins(23, v3, f32, 3) + ins(23, v4, f32, 4) \
        + ins(32, pin3, In, v3) + ins(32, pinf, In, f32) + ins(32, pini, In, i32) + ins(32, pout4, Out, v4) \
        + ins(43, i32, c1, 1) + ins(43, i32, c2, 2) + ins(43, f32, third, THIRD) \
        + ins(44, v3, 33, third, third, third)
    if member_offset is not None: w += ins(30, struct_ty, f32)   # OpTypeStruct
    w += ins(OpVariable, pin3, bary, In)
    w += ins(OpVariable, pout4, out0, Out)
    if dynamic: w += ins(OpVariable, pini, in_dyn, In)
    w += ins(OpFunction, void, main_id, 0, fn) + ins(OpLabel, lbl)
    if store_to_bary:
        w += ins(OpStore, bary, 33)
    elif direct:
        w += ins(OpLoad, v3, 40, bary) + ins(OpCompositeExtract, f32, 41, 40, 1) + ins(80, v4, 42, 41, 41, 41, 41) + ins(OpStore, out0, 42)
    else:
        w += ins(OpAccessChain, pinf, 40, bary, c1) + ins(OpLoad, f32, 41, 40)
        if dynamic:
            w += ins(OpLoad, i32, 43, in_dyn) + ins(OpAccessChain, pinf, 44, bary, 43) + ins(OpLoad, f32, 45, 44) + ins(129, f32, 46, 41, 45)
            s = 46
        else:
            w += ins(OpAccessChain, pinf, 44, bary, c2) + ins(OpLoad, f32, 45, 44) + ins(129, f32, 46, 41, 45)
            s = 46
        if extinst_literal is not None:
            w += ins(12, f32, 47, glsl_set, extinst_literal, bary if extinst_operand_bary else s, s)   # OpExtInst
            s = 47
        w += ins(80, v4, 42, s, s, s, s) + ins(OpStore, out0, 42)
    w += ins(OpReturn) + ins(OpFunctionEnd)
    return struct.pack('<5I', 0x07230203, 0x00010300, 0, max(100, bary_id + 1), 0) + struct.pack(f'<{len(w)}I', *w)


class LowerBarycentric(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cc = shutil.which('cc') or shutil.which('clang')
        if not cc: raise unittest.SkipTest('no C compiler')
        cls.d = tempfile.TemporaryDirectory()
        d = Path(cls.d.name)
        (d / 'm.c').write_text(MAIN)
        r = subprocess.run([cc, '-std=c11', '-O1', '-I', str(SRC.parent), str(SRC), str(d / 'm.c'), '-o', str(d / 'bary')], capture_output=True, text=True)
        if r.returncode: raise AssertionError(r.stderr)
        cls.exe = d / 'bary'

    def run_mode(self, mode, data, out=True):
        d = Path(self.d.name)
        (d / 'in.spv').write_bytes(data)
        o = d / 'out.spv'
        if o.exists(): o.unlink()
        args = [str(self.exe), mode, str(d / 'in.spv')] + ([str(o)] if out else [])
        r = subprocess.run(args, capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        return r.stdout.strip(), (o.read_bytes() if o.exists() else None)

    def check_valid(self, data):
        val = shutil.which('spirv-val')
        if not val: return
        p = Path(self.d.name) / 'v.spv'
        p.write_bytes(data)
        r = subprocess.run([val, '--target-env', 'vulkan1.3', str(p)], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)

    def fallen(self, data, mode='fallback'):
        s, o = self.run_mode(mode, data)
        self.assertTrue(s.startswith('ok'), s)
        self.assertIsNotNone(o)
        self.check_valid(o)
        self.assertEqual(bary_refs(o), (False, False, False))
        return o

    def test_access_chain_loads(self):
        o = self.fallen(fs_module())
        w = struct.unpack(f'<{len(o) // 4}I', o)
        self.assertIn(THIRD, w)   # the centroid scalar replaced both component loads

    def test_direct_vec3_load(self):
        self.fallen(fs_module(direct=True))

    def test_dynamic_index_load(self):
        self.fallen(fs_module(dynamic=True))

    def test_nopersp_variant(self):
        self.fallen(fs_module(bary_builtin=BaryCoordNoPerspKHR))

    def test_no_bary_noop(self):
        # the fallback's own output (no capability/variable/extension left) is a clean no-op the second time
        s, o = self.run_mode('fallback', self.fallen(fs_module()))
        self.assertTrue(s.startswith('null:'), s)
        self.assertIsNone(o)

    def test_pervertex_refused(self):
        s, _o = self.run_mode('fallback', fs_module(pervertex=True), out=False)
        self.assertTrue(s.startswith('null:') and len(s) > 5, s)

    def test_store_to_bary_refused(self):
        s, _o = self.run_mode('fallback', fs_module(store_to_bary=True), out=False)
        self.assertTrue(s.startswith('null:') and len(s) > 5, s)

    def test_extinst_literal_equals_bary_id(self):
        # f0825a0530fdd805: the OpExtInst NMin literal (79) numerically equals the BaryCoordKHR id (79);
        # the instruction's operands are loaded values, so the module lowers and the ExtInst stays
        self.fallen(fs_module(bary_id=79, extinst_literal=79))

    def test_extinst_operand_bary_refused(self):
        # an ExtInst operand slot that really holds the barycentric variable still refuses the module
        s, _o = self.run_mode('fallback', fs_module(bary_id=79, extinst_literal=50, extinst_operand_bary=True), out=False)
        self.assertTrue(s.startswith('null:') and len(s) > 5, s)

    def test_memberdecorate_offset_equals_bary_id(self):
        # an OpMemberDecorate Offset literal (144) numerically equals the BaryCoordKHR id (144)
        self.fallen(fs_module(bary_id=144, member_offset=144))

    def test_stacked(self):
        self.fallen(fs_module(), mode='stacked')


@unittest.skipUnless(os.environ.get('DM_TEST_VK_LIB'), 'DM_TEST_VK_LIB not set to a dmsh_vk.lib')
class RealLibrary(LowerBarycentric):
    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        import sys
        sys.path.insert(0, str(REPO / 'dm/gfx/tools'))
        import vk_android_delta as delta
        from compression import zstd
        cls.L = delta.Library(os.environ['DM_TEST_VK_LIB'])
        cls.zstd = zstd

    def base(self, key):
        import vk_android_delta as delta
        i = self.L.index[key]
        _k, _e, _b, _c, mods = self.L.entry(i)
        return delta.spirv(mods[0][2], mods[0][3], self.zstd)

    def test_named_modules(self):
        for key in ('a2773b3d0a9cfb60', 'e2d0fdcf8f6b936f', '1a2932e4513227d0', 'f0825a0530fdd805'):
            data = self.base(key)
            self.check_valid(data)
            self.assertTrue(all(bary_refs(data)), key)
            self.fallen(data)
            self.fallen(data, mode='stacked')


if __name__ == '__main__':
    unittest.main()
