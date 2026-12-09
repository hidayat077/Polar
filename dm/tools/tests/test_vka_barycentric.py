"""vka_spv_has_barycentric and the subgroup rewrites' refusal of barycentric fragment shaders
(dm/gfx/vk_android/vka_spvpatch.c): a fragment shader with the FragmentBarycentricKHR capability
whose subgroup operations are rewritten as one-invocation subgroups or quad derivatives crashes
Turnip's ir3 compiler (a null shader variant in ir3_get_addr0) on Devil May Cry 5 (fs
1a2932e4513227d0 at the title screen, and the family paired with vs 5de2552e0e4abacb, 2026-12-09;
the base modules and every rewritten form pass spirv-val, so the fault is the driver's). The
rewrites refuse such a module (NULL, err empty: used as built, as when it has no subgroup ops).
Built with the host's C compiler; the spirv-val check is skipped without SPIRV-Tools."""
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
int main(int c, char **v) {
    FILE *f = fopen(v[2], "rb"); fseek(f, 0, SEEK_END); long n = ftell(f); rewind(f);
    uint32_t *w = malloc(n); if (fread(w, 1, n, f) != (size_t)n) return 2; fclose(f);
    if (!strcmp(v[1], "has")) { printf("%d\n", vka_spv_has_barycentric(w, n / 4)); return 0; }
    char e[256]; e[0] = 0; size_t on = 0; int ch = 0;
    uint32_t *o = vka_spv_subgroup_single(w, n / 4, &on, &ch, e, sizeof e);
    if (!o) { printf("null:%s\n", e); return 0; }
    printf("ok:%d\n", ch);
    if (c > 3) { f = fopen(v[3], "wb"); fwrite(o, 4, on, f); fclose(f); }
    return 0;
}
'''
OpCapability, OpExtension, OpEntryPoint, OpExecutionMode, OpDecorate = 17, 10, 15, 16, 71
CapShader, CapBarycentricKHR = 1, 5284
FragModel, OriginUpperLeft, DecBuiltIn, DecFlat, BISubgroupLocalInvocationId = 4, 7, 11, 14, 41


def ins(op, *a):
    return [(len(a) + 1) << 16 | op, *a]


def words_of(s):
    b = s.encode() + b'\0'
    b += b'\0' * (-len(b) % 4)
    return list(struct.unpack(f'<{len(b) // 4}I', b))


def module(bary=True):
    """A fragment module: main loads its SubgroupLocalInvocationId input and returns."""
    void, fn, b, u, pin, lane_v, main, lbl, x = 1, 2, 3, 4, 5, 6, 10, 7, 8
    w = ins(OpCapability, CapShader) + ins(OpCapability, 61)   # GroupNonUniform, for the lane built-in
    if bary:
        w += ins(OpCapability, CapBarycentricKHR)
        w += ins(OpExtension, *words_of('SPV_KHR_fragment_shader_barycentric'))
    w += ins(14, 0, 1)                  # OpMemoryModel Logical Physical32
    w += ins(OpEntryPoint, FragModel, main, *words_of('main'), lane_v)
    w += ins(OpExecutionMode, main, OriginUpperLeft)
    w += ins(OpDecorate, lane_v, DecBuiltIn, BISubgroupLocalInvocationId)
    w += ins(OpDecorate, lane_v, DecFlat)
    w += ins(19, void)                  # OpTypeVoid
    w += ins(33, fn, void)              # OpTypeFunction
    w += ins(20, b)                     # OpTypeBool
    w += ins(21, u, 32, 0)              # OpTypeInt 32 0
    w += ins(32, pin, 1, u)             # OpTypePointer Input uint
    w += ins(59, pin, lane_v, 1)        # OpVariable Input
    w += ins(54, void, main, 0, fn)     # OpFunction
    w += ins(248, lbl)                  # OpLabel
    w += ins(61, u, x, lane_v)          # OpLoad
    w += ins(253)                       # OpReturn
    w += ins(56)                        # OpFunctionEnd
    return struct.pack('<5I', 0x07230203, 0x00010300, 0, 20, 0) + struct.pack(f'<{len(w)}I', *w)


class Barycentric(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cc = shutil.which('cc') or shutil.which('clang')
        if not cc:
            raise unittest.SkipTest('no C compiler')
        cls.d = tempfile.TemporaryDirectory()
        d = Path(cls.d.name)
        (d / 'm.c').write_text(MAIN)
        r = subprocess.run([cc, '-std=c11', '-O1', '-I', str(SRC.parent), str(SRC), str(d / 'm.c'), '-o', str(d / 'bary')], capture_output=True, text=True)
        if r.returncode:
            raise AssertionError(r.stderr)
        cls.exe = d / 'bary'

    @classmethod
    def tearDownClass(cls):
        cls.d.cleanup()

    def run_mode(self, mode, data):
        d = Path(self.d.name)
        (d / 'in.spv').write_bytes(data)
        r = subprocess.run([str(self.exe), mode, str(d / 'in.spv'), str(d / 'out.spv')], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        return r.stdout.strip()

    def check_valid(self, data):
        val = shutil.which('spirv-val')
        if not val:
            return
        p = Path(self.d.name) / 'v.spv'
        p.write_bytes(data)
        r = subprocess.run([val, '--target-env', 'vulkan1.3', str(p)], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)

    def test_has_barycentric(self):
        self.assertEqual(self.run_mode('has', module(True)), '1')
        self.assertEqual(self.run_mode('has', module(False)), '0')
        self.assertEqual(self.run_mode('has', module(True)[:24]), '0')   # truncated inside the capability
        self.check_valid(module(True))
        self.check_valid(module(False))

    def test_subgroup_single_refuses_barycentric(self):
        self.assertEqual(self.run_mode('single', module(True)), 'null:')   # refused, nothing to do: used as built
        self.assertTrue(self.run_mode('single', module(False)).startswith('ok'))   # the same module without the capability is rewritten


if __name__ == '__main__':
    unittest.main()
