"""Single-stage GLSLC outputs whose control +0x20 falls short of the code area:
SDK 17's Ys X: Nordics (main#GLSLC@0x9d56a4) stores 0x180 bytes of data between
control +0x20 and the compute code area. Slicing at c + nctl produced a code
buffer starting with non-magic bytes that glslc_stage treated as a headerless
compute shader (because control +0x748 holds the thread group) and check()
accepted, bypassing the glslc_section fallback and failing translation with
IndexOutOfRangeException inside Ryujinx Decoder.FillBlock."""
import os
import struct
import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO / 'dm/gfx/tools'))
_had = os.environ.get('DM_GAME'); os.environ['DM_GAME'] = '0100BAC01E57E000'
import shader_split as ss
if _had is None: del os.environ['DM_GAME']
else: os.environ['DM_GAME'] = _had

GLSLC_MAGIC = bytes.fromhex('91688619')


def glslc_compute_with_gap(gap=0x180, with_section=True, headerless=False):
    nctl_hdr = 0x880
    nctl_sec = nctl_hdr + gap
    ncode = 0x140
    soff = 0x120
    ssz = nctl_sec + ncode
    total = soff + ssz
    d = bytearray(total)
    d[:4] = GLSLC_MAGIC
    struct.pack_into('<I', d, 0x44, total)
    if with_section:
        struct.pack_into('<I', d, 0x4c, 1)
        struct.pack_into('<3I', d, 0x90, ssz, soff, 0)
        struct.pack_into('<4I', d, 0x90 + 0x30, 0, nctl_sec, ncode, nctl_sec)
    c = soff
    d[c:c + 4] = ss.CTL_MAGIC
    struct.pack_into('<I', d, c + 0x20, nctl_hdr)
    struct.pack_into('<I', d, c + 0x700, ncode)
    struct.pack_into('<I', d, c + 0x704, ncode)
    struct.pack_into('<3I', d, c + 0x748, 128, 1, 1)
    if gap:
        d[c + nctl_hdr:c + nctl_sec] = b'\x2e\xbd\x3b\xb3' * (gap // 4)
    k = c + nctl_sec
    if headerless:
        d[k:k + 8] = struct.pack('<Q', 0x001c4480f62007f2)
    else:
        d[k:k + 4] = ss.CS_MAGIC
    return bytes(d), nctl_sec, ncode


class GlslcSectionFallback(unittest.TestCase):
    def test_gap_before_compute_code_uses_section_header(self):
        d, nctl_sec, ncode = glslc_compute_with_gap(gap=0x180, with_section=True)
        out = ss.glslc_shaders(d, 'main')
        self.assertEqual(len(out), 1)
        where, st, ctl, code = out[0]
        self.assertEqual(where, 'main#GLSLC@0x0')
        self.assertEqual(st, 'cs')
        self.assertEqual(len(ctl), nctl_sec)
        self.assertEqual(len(code), ncode)
        self.assertEqual(code[:4], ss.CS_MAGIC)

    def test_genuine_headerless_compute_without_section_header_kept(self):
        d, nctl_sec, ncode = glslc_compute_with_gap(gap=0, with_section=False, headerless=True)
        out = ss.glslc_shaders(d, 'main')
        self.assertEqual(len(out), 1)
        _, st, ctl, code = out[0]
        self.assertEqual(st, 'cs')
        self.assertEqual(len(ctl), nctl_sec)
        self.assertEqual(len(code), ncode)
        self.assertNotEqual(code[:4], ss.CS_MAGIC)

    def test_normal_compute_output_unchanged(self):
        d, nctl_sec, ncode = glslc_compute_with_gap(gap=0, with_section=True)
        out = ss.glslc_shaders(d, 'main')
        self.assertEqual(len(out), 1)
        _, st, ctl, code = out[0]
        self.assertEqual(st, 'cs')
        self.assertEqual(len(ctl), nctl_sec)
        self.assertEqual(len(code), ncode)
        self.assertEqual(code[:4], ss.CS_MAGIC)


if __name__ == '__main__':
    unittest.main()
