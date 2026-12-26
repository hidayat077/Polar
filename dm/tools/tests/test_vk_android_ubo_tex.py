"""vk_android_build.py's ubo_tex_c2_sampler: a type-1 handle whose texture word is in the game's own uniform buffer and whose separate sampler word is in the driver
table c2 (Unreal Engine 4's materials in Hogwarts Legacy) gets the texture's uniform slot and offset; other handles are left to the decoders before it."""
import ast
import os
import re
import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
TOOLS = REPO / 'dm/gfx/tools'
sys.path.insert(0, str(TOOLS))
import dmsh_abi as abi  # noqa: E402


def functions(path, *names):
    tree = ast.parse(path.read_text())
    return [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in names]


NS = {'re': re, 'os': os, 'abi': abi, 'TEX_BASE': abi.C2_TEX, 'IMG_BASE': abi.C2_IMG, 'IMG_SLOTS': abi.C2_IMG_SLOTS, 'SEPTEX_BASE': abi.C2_SEPTEX,
      'SEPTEX_SLOT0': abi.SEPTEX_SLOT0, 'SAMP_BASE': abi.C2_SAMP}
exec(compile(ast.Module(body=functions(TOOLS / 'dmsh_build.py', 'decode_tex', 'const_sampler', 'decode_ubo_tex'), type_ignores=[]), 'dmsh_build.py', 'exec'), NS)
NS['NS'] = NS   # vk_android_build.py reaches the borrowed decoders through NS[...]
NS['KIND_SAMP_ID_UBO'] = 'samp_id_ubo'
exec(compile(ast.Module(body=functions(TOOLS / 'vk_android_build.py', 'ubo_tex_c2_sampler', 'sep_sampler_id_ubo', 'sep_sampler_id_tex', 'sampler_half'), type_ignores=[]), 'vk_android_build.py', 'exec'), NS)
f = NS['ubo_tex_c2_sampler']
g = NS['sep_sampler_id_ubo']
gt = NS['sep_sampler_id_tex']
sh = NS['sampler_half']


class UboTexC2Sampler(unittest.TestCase):
    def test_hogwarts_arrays(self):   # c7 (uniform slot 4) from byte 0, separate samplers 0-3 at c2 words 0x15A-0x160
        self.assertEqual(f('fp_t2d_cb196615_10568000'), ((4, 0), 0))
        self.assertEqual(f('fp_t2d_cb196615_10570000'), ((4, 0), 1))
        self.assertEqual(f('fp_t2d_cb196615_10580000'), ((4, 0), 3))

    def test_offset(self):   # texture word 0x2A of c4 (uniform slot 1), separate sampler 2
        self.assertEqual(f('fp_t_cb196612_1057802A'), ((1, 0xA8), 2))

    def test_left_to_the_others(self):
        self.assertIsNone(f('fp_t_cb7_2A'))                 # type 0 in a uniform buffer: decode_ubo_tex
        self.assertIsNone(f('fp_t_cb262151_1000C02A'))      # type 1, sampler in another uniform buffer (c3): decode_ubo_tex
        self.assertIsNone(f('fp_t_cb196610_1017815A'))      # both in c2: decode_tex
        self.assertIsNone(f('fp_t_cb65538_3041005C'))       # type 3 (constant sampler)
        self.assertIsNone(NS['decode_ubo_tex']('fp_t2d_cb196615_10568000'))   # why the branch exists


class SepSamplerIdUbo(unittest.TestCase):
    def test_witcher3_handles(self):   # handle type 2: raw unshifted 12-bit sampler ID in c[10] (slot 7) or compute c[7] (slot 4)
        self.assertEqual(g('fp_t_cb720898_2000005A'), (7, 0x0))
        self.assertEqual(sh('fp_t_cb720898_2000005A'), ('samp_id_ubo', 7, 0x0))
        self.assertEqual(g('fp_t_cb720898_2000405C'), (7, 0x4))
        self.assertEqual(sh('fp_t_cb720898_2000405C'), ('samp_id_ubo', 7, 0x4))
        self.assertEqual(g('cp_t_cb524290_2002807C'), (4, 0x28))
        self.assertEqual(sh('cp_t_cb524290_2002807C'), ('samp_id_ubo', 4, 0x28))

    def test_witcher3_tex_slots_not_stolen_by_o1(self):   # handle type 2: decode o0 only, never let o1 steal c[2] combined slot 0..3
        self.assertEqual(gt('fp_t_cb720898_20028078'), 143)
        self.assertEqual(gt('fp_t_cb720898_20028080'), 147)
        self.assertEqual(gt('fp_t_cb720898_20038076'), 142)
        self.assertEqual(gt('fp_t_cb720898_2002807C'), 145)
        self.assertEqual(gt('fp_t_cb720898_20028062'), 132)
        self.assertEqual(gt('fp_t_cb720898_20028082'), 148)
        self.assertEqual(gt('fp_t_cb720898_2000005A'), 128)
        # Genuine combined texture slot in C2_TEX (o0 = 0x08 -> 0, o0 = 0x0a -> 1)
        self.assertEqual(gt('fp_t_cb720898_20000008'), 0)
        self.assertEqual(gt('fp_t_cb720898_2000000A'), 1)
        # Non-matching cases (types 0, 1, 3, tb != 2, c[2] combined)
        self.assertIsNone(gt('fp_t_cb7_2A'))                 # type 0 in UBO
        self.assertIsNone(gt('fp_t_cb262151_1000C02A'))      # type 1, sampler in c[3]
        self.assertIsNone(gt('fp_t_cb65538_3041005C'))       # type 3 (constant sampler)
        self.assertIsNone(gt('fp_t_cb720899_20028078'))      # type 2 with tb == 3 (not c[2])
        self.assertIsNone(gt('fp_t_tcb_5C'))                 # c[2] combined

    def test_non_matching(self):
        self.assertIsNone(g('fp_t_cb7_2A'))                 # type 0 in UBO
        self.assertIsNone(g('fp_t_cb262151_1000C02A'))      # type 1, sampler in c[3]
        self.assertIsNone(g('fp_t_cb65538_3041005C'))       # type 3 (constant sampler)
        self.assertIsNone(g('fp_t_cb196610_2017815A'))      # type 2 with sb == 2 (c[2])
        self.assertIsNone(g('fp_t_tcb_5C'))                 # c[2] combined
        self.assertEqual(sh('fp_t_cb262151_1000C02A'), (abi.KIND_SAMP_UBO, 0, 0xC))
        self.assertEqual(sh('fp_t_cb65538_3041005C'), (abi.KIND_SAMP_ID, 0x104, 0))
        self.assertEqual(sh('fp_t_tcb_5C'), (abi.KIND_SAMP_TEX, 129, 0))


if __name__ == '__main__':
    unittest.main()
