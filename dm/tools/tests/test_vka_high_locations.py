"""IO locations >= 64 remapped below 32 (vka_spv_remap_high_locations in vka_spvpatch.c).

The translator's per-vertex inputs (dm_pv*, from LDTRAM reads, at 64 + 3*attribute + vertex) and the
vertex pads matching them (dm_pad*) are the only IO locations >= 64 in the libraries. Turnip's
nir_assign_io_var_locations indexes a 96-entry stack table by location + VARYING_SLOT_VAR0 with no bounds
check, so location 64 onward overflows it into saved registers (Devil May Cry 5 vs fc31b4357ee82395 and
2566f165591ee751 fault vkCreateGraphicsPipelines in tu_lower_nir); locations 32..63 it misclassifies as
patch slots in nir_gather_info. The patcher maps 64..75 to 20..31 (loc - 44), a pure function of the
location so paired stages stay matched, and refuses a module (used as built) when a location is >= 76 or
a target collides with a variable the module already has there. Built with the host's C compiler; the
spirv-val check is skipped without SPIRV-Tools. The real library modules are checked when DM_TEST_VK_LIB
points at a dmsh_vk.lib.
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
    if (!strcmp(v[1], "remap")) {
        o = vka_spv_remap_high_locations(w, nw, &on, &ch, e, sizeof e);
    } else {   // stacked: the order prep_words applies them (safe divide guard, then the remap)
        uint32_t *o1 = vka_spv_safe_fdiv(w, nw, &on, &ch, e, sizeof e);
        uint32_t *cur = w; size_t cn = nw;
        if (o1) { cur = o1; cn = on; }
        e[0] = 0;
        o = vka_spv_remap_high_locations(cur, cn, &on, &ch, e, sizeof e);
        if (!o && !e[0]) { o = cur; on = cn; ch = 0; }   // nothing high: the fdiv form (or the input) stands
    }
    if (!o) { printf("null:%s\n", e); return 0; }
    printf("ok:%d\n", ch);
    if (argc > 3) { FILE *f = fopen(v[3], "wb"); fwrite(o, 4, on, f); fclose(f); }
    return 0;
}
'''
OpCapability, OpMemoryModel, OpEntryPoint, OpExecutionMode, OpName, OpTypeVoid, OpTypeFloat, OpTypeVector, OpTypeFunction, \
    OpTypePointer, OpVariable, OpFunction, OpLabel, OpLoad, OpReturn, OpFunctionEnd, OpDecorate, OpMemberDecorate = \
    17, 14, 15, 16, 5, 19, 22, 23, 33, 32, 59, 54, 248, 61, 253, 56, 71, 72
CapShader, In, Out = 1, 1, 3
FragModel, VertModel, OriginUpperLeft = 4, 0, 7
DecLocation, DecFlat = 30, 14


def ins(op, *a):
    return [(len(a) + 1) << 16 | op, *a]


def words_of(s):
    b = s.encode() + b'\0'
    b += b'\0' * (-len(b) % 4)
    return list(struct.unpack(f'<{len(b) // 4}I', b))


def locations(data):
    """{storage class (1 in / 3 out): sorted locations} of a module's IO variables"""
    w = struct.unpack(f'<{len(data) // 4}I', data)
    stor, loc = {}, {}
    i = 5
    while i < len(w):
        op, ln = w[i] & 0xffff, w[i] >> 16
        if not ln: break
        if op == OpVariable and ln >= 4: stor[w[i + 2]] = w[i + 3]
        elif op == OpDecorate and ln >= 4 and w[i + 2] == DecLocation: loc[w[i + 1]] = w[i + 3]
        elif op == OpMemberDecorate and ln >= 5 and w[i + 3] == DecLocation: loc[('m', w[i + 1], w[i + 2])] = w[i + 4]
        i += ln
    out = {1: [], 3: []}
    for v, sc in stor.items():
        if v in loc: out[sc].append(loc[v])
    return {k: sorted(v) for k, v in out.items()}


def module(model, ios, extra_decos=(), divide=False):
    """A minimal valid graphics module: io = [(storage, location, name)] vec4 float variables; the body
    stores a constant to every output (and, for divide, a scalar OpFDiv of two constants)."""
    void, fn, f32, v4, pin, pout, main_id, lbl = 1, 2, 3, 4, 5, 6, 90, 7
    w = ins(OpCapability, CapShader) + ins(OpMemoryModel, 0, 1)
    ids = [10 + n for n in range(len(ios))]
    w += ins(OpEntryPoint, model, main_id, *words_of('main'), *ids)
    if model == FragModel: w += ins(OpExecutionMode, main_id, OriginUpperLeft)
    for (s, l, nm), vid in zip(ios, ids):
        if nm: w += ins(OpName, vid, *words_of(nm))
    for (s, l, _nm), vid in zip(ios, ids):
        w += ins(OpDecorate, vid, DecLocation, l)
        if s == In and l >= 64: w += ins(OpDecorate, vid, DecFlat)
    w += extra_decos
    w += ins(OpTypeVoid, void) + ins(OpTypeFunction, fn, void) + ins(OpTypeFloat, f32, 32) \
        + ins(OpTypeVector, v4, f32, 4) + ins(OpTypePointer, pin, In, v4) + ins(OpTypePointer, pout, Out, v4) \
        + ins(43, f32, 8, 0x3f800000) + ins(44, v4, 9, 8, 8, 8, 8)   # OpConstant 1.0, OpConstantComposite (1,1,1,1)
    for (s, l, _nm), vid in zip(ios, ids):
        w += ins(OpVariable, pin if s == In else pout, vid, s)
    w += ins(OpFunction, void, main_id, 0, fn) + ins(OpLabel, lbl)
    if divide:
        w += ins(136, f32, 20, 8, 8)   # OpFDiv 1.0 / 1.0 (unused result: spirv-val accepts)
    for (s, l, _nm), vid in zip(ios, ids):
        if s == Out: w += ins(62, vid, 9)   # OpStore variable, constant
    w += ins(OpReturn) + ins(OpFunctionEnd)
    return struct.pack('<5I', 0x07230203, 0x00010300, 0, 100, 0) + struct.pack(f'<{len(w)}I', *w)


def vs(pad_locs=(73, 74, 75), real=(0, 1, 2, 3)):
    ios = [(In, l, None) for l in real] + [(Out, l, None) for l in real] + [(Out, l, f'dm_pad{l}') for l in pad_locs]
    return module(VertModel, ios)


def fs(pv_locs=(70, 71, 72), real=(0, 1)):
    ios = [(In, l, None) for l in real] + [(In, l, f'dm_pv{(l - 64) // 3}_{(l - 64) % 3}') for l in pv_locs] + [(Out, 0, None)]
    return module(FragModel, ios)


class RemapHighLocations(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cc = shutil.which('cc') or shutil.which('clang')
        if not cc: raise unittest.SkipTest('no C compiler')
        cls.d = tempfile.TemporaryDirectory()
        d = Path(cls.d.name)
        (d / 'm.c').write_text(MAIN)
        r = subprocess.run([cc, '-std=c11', '-O1', '-I', str(SRC.parent), str(SRC), str(d / 'm.c'), '-o', str(d / 'remap')], capture_output=True, text=True)
        if r.returncode: raise AssertionError(r.stderr)
        cls.exe = d / 'remap'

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

    def remapped_locs(self, data, mode='remap'):
        s, o = self.run_mode(mode, data)
        self.assertTrue(s.startswith('ok'), s)
        self.assertIsNotNone(o)
        self.check_valid(o)
        return s, locations(o)

    def test_vs_pads(self):
        _s, loc = self.remapped_locs(vs())
        self.assertEqual(loc[Out], [0, 1, 2, 3, 29, 30, 31])
        self.assertEqual(loc[In], [0, 1, 2, 3])

    def test_fs_pv_pairwise(self):
        _s, floc = self.remapped_locs(fs())
        _s, vloc = self.remapped_locs(vs(pad_locs=(70, 71, 72)))
        self.assertEqual(floc[In], [0, 1, 26, 27, 28])
        self.assertEqual([l for l in vloc[Out] if l >= 20], [l for l in floc[In] if l >= 20])   # the pair still matches

    def test_attr1_and_attr3(self):
        _s, loc = self.remapped_locs(fs(pv_locs=(67, 68, 69)))
        self.assertEqual(loc[In], [0, 1, 23, 24, 25])
        _s, loc = self.remapped_locs(fs(pv_locs=(73, 74, 75)))
        self.assertEqual(loc[In], [0, 1, 29, 30, 31])

    def test_no_high_locations(self):
        s, o = self.run_mode('remap', vs(pad_locs=()))
        self.assertEqual(s, 'null:')   # nothing to do, err empty: used as built
        self.assertIsNone(o)

    def test_collision_refused(self):
        ios = [(Out, 26, None), (Out, 70, 'dm_pad70')]
        s, _o = self.run_mode('remap', module(VertModel, ios), out=False)
        self.assertTrue(s.startswith('null:') and len(s) > 5, s)

    def test_input_output_namespaces(self):
        # Input and Output locations are independent namespaces: a vertex attribute Input at 23 does not
        # block an Output pad at 67 remapping to 23, but an Output at 23 does
        data = module(VertModel, [(In, 23, None), (Out, 0, None), (Out, 67, 'dm_pad67')])
        _s, loc = self.remapped_locs(data)
        self.assertEqual(loc[In], [23])
        self.assertEqual(loc[Out], [0, 23])
        data = module(VertModel, [(Out, 23, None), (Out, 67, 'dm_pad67')])
        s, _o = self.run_mode('remap', data, out=False)
        self.assertTrue(s.startswith('null:') and len(s) > 5, s)
        # and the other way round: an FS colour Output at 23 does not block its dm_pv Input at 67
        data = module(FragModel, [(In, 67, 'dm_pv1_0'), (In, 68, 'dm_pv1_1'), (In, 69, 'dm_pv1_2'), (Out, 23, None)])
        _s, loc = self.remapped_locs(data)
        self.assertEqual(loc[In], [23, 24, 25])
        self.assertEqual(loc[Out], [23])

    def test_out_of_range_refused(self):
        for bad in (76, 100):
            s, _o = self.run_mode('remap', vs(pad_locs=(bad,)), out=False)
            self.assertTrue(s.startswith('null:') and len(s) > 5, (bad, s))

    def test_member_decorate(self):
        # a struct output whose member carries Location 73: OpMemberDecorate is remapped too
        struct_ty, member = 30, 0
        decs = ins(OpMemberDecorate, struct_ty, member, DecLocation, 73)
        ios = [(Out, 0, None)]
        # struct type must exist for the decoration to be meaningful; append it via extra words is not
        # possible after the fact, so build the module with a declared (unused) struct type id 30
        data = module(VertModel, ios, extra_decos=decs + ins(30, struct_ty, 3, 3))   # OpTypeStruct float (id 3 = f32 above? ids: f32 is 3 in module())
        s, o = self.run_mode('remap', data)
        self.assertTrue(s.startswith('ok'), s)
        w = struct.unpack(f'<{len(o) // 4}I', o)
        hits = [w[i + 4] for i in range(len(w) - 4) if (w[i] & 0xffff) == OpMemberDecorate and w[i + 3] == DecLocation]
        self.assertEqual(hits, [29])

    def test_stacked_with_fdiv(self):
        data = module(FragModel, [(In, 0, None), (In, 73, 'dm_pv3_0'), (In, 74, 'dm_pv3_1'), (In, 75, 'dm_pv3_2'), (Out, 0, None)], divide=True)
        _s, loc = self.remapped_locs(data, mode='stacked')
        self.assertEqual(loc[In], [0, 29, 30, 31])


@unittest.skipUnless(os.environ.get('DM_TEST_VK_LIB'), 'DM_TEST_VK_LIB not set to a dmsh_vk.lib')
class RealLibrary(RemapHighLocations):
    """The named DMC5 modules through the same harness (DM_TEST_VK_LIB=<path to dmsh_vk.lib>)."""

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
        want = {'fc31b4357ee82395': ('out', {29, 30, 31}), '2566f165591ee751': ('out', {29, 30, 31}),
                'e2d0fdcf8f6b936f': ('in', {26, 27, 28}), '5de2552e0e4abacb': ('out', {26, 27, 28}),
                '1a2932e4513227d0': ('in', {23, 24, 25})}
        got = {}
        for key, (which, dm) in want.items():
            data = self.base(key)
            self.check_valid(data)
            s, loc = self.remapped_locs(data, mode='stacked')
            hi = {l for l in loc[Out if which == 'out' else In] if l >= 20}
            self.assertEqual(hi, dm, key)
            self.assertTrue(all(l < 32 for v in loc.values() for l in v), key)
            got[key] = loc
        # the paired stages still match after the remap
        self.assertEqual({l for l in got['5de2552e0e4abacb'][Out] if l >= 20}, {l for l in got['e2d0fdcf8f6b936f'][In] if l >= 20})


if __name__ == '__main__':
    unittest.main()
