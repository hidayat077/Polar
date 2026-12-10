"""Early Unreal paks: version 5's legacy footer and archive version 1's Zlib shaders; no game files or keys."""
import io
from pathlib import Path
import struct
import sys
import tempfile
import unittest
import zlib

REPO = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO / 'dm/gfx/tools'))
import uepak


def v1_archive(raws):
    """A version 1 shader code archive: one 37-byte entry per shader, then its Zlib stream."""
    entries, code = bytearray(), bytearray()
    for fr, raw in raws:
        stored = zlib.compress(raw)
        entries += bytes(28) + struct.pack('<IIB', len(stored), len(raw), fr)
        code += stored
    return struct.pack('<II', 1, len(raws)) + bytes(entries) + bytes(code)


def v5_pak(index, version=5):
    """A legacy footer whose index names the files; the blob is the index itself."""
    return index + bytes((0,)) + struct.pack('<IIQQ', uepak.PAK_MAGIC, version, 0, len(index)) + bytes(20)


class Legacy(unittest.TestCase):
    def test_v1_archive_decodes_zlib_shaders(self):
        raws = [(5, b'LSLG' + bytes(100)), (3, b'LSLG' + bytes(60))]
        b = v1_archive(raws)
        a = uepak.archive(b)
        self.assertEqual(a['version'], 1)
        self.assertEqual([e[1:] for e in a['shaders']], [(len(zlib.compress(r)), len(r), fr) for fr, r in raws])
        self.assertEqual(a['code'], 8 + 37 * len(raws))
        self.assertEqual(list(uepak.zlib_records(b, a)), [r for _, r in raws])
        out = io.BytesIO()
        uepak.write_decoded_archive(out, b, a, uepak.zlib_records(b, a))
        d = out.getvalue()
        a2 = uepak.archive(d)
        self.assertEqual([e[1] for e in a2['shaders']], [len(r) for _, r in raws])
        self.assertEqual([e[2] for e in a2['shaders']], [len(r) for _, r in raws])
        self.assertEqual([d[a2['code'] + off:a2['code'] + off + size] for off, size, _, _ in a2['shaders']], [r for _, r in raws])

    def test_v5_footer_and_inline_detection(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for name, index, want in (('archive', b'../../../\0' + struct.pack('<i', 25) + b'.ushaderbytecode\0', False),
                                      ('inline', b'../../../\0' + struct.pack('<i', 5) + b'game.uexp\0', True)):
                p = root / f'{name}.pak'; p.write_bytes(v5_pak(index))
                with open(p, 'rb') as f:
                    enc, ioff, isz, _, ver = uepak.footer(f)
                self.assertEqual((enc, ioff, isz, ver), (0, 0, len(index), 5))
                self.assertEqual(uepak.inline_shaders(str(p)), want)

    def test_a_pak_without_shaders_is_neither(self):
        # Persona 3 Reload's pakchunk1/2/4-Sage.pak: CRI sound banks, movies and fonts only — no
        # .ushaderbytecode, no .uexp, no GlobalShaderCache. Counting such a pak as "has archives"
        # made shader_split.py demand decoded archives that do not exist.
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for name, body, _ in (('sound', b'bank.awb\0', None), ('font', b'font.ufont\0', None)):
                # a version 11 footer over the index blob (footer() reads the last 0xdd bytes)
                idx = struct.pack('<i', 9) + b'../../../' + struct.pack('<i', 1) + struct.pack('<Q', 1) + struct.pack('<i', 0) + struct.pack('<i', 1) + struct.pack('<QQ', 0, len(body)) + bytes(20) + body
                blob = idx + bytes(16) + struct.pack('<B', 0) + struct.pack('<II', uepak.PAK_MAGIC, 11) + struct.pack('<QQ', 0, len(idx)) + bytes(20) + b'\0' * (32 * 5)
                p = root / f'{name}.pak'; p.write_bytes(blob)
                self.assertIsNone(uepak.inline_shaders(str(p)), name)


class InlineSageRt(unittest.TestCase):
    """Switch 2 inline records (Persona 3 Reload): an LSLG-prefixed NVN2 Sage record and an
    LSLG ray record, as ue_inline_shaders takes them; a stage tag that disagrees with the
    control section is refused."""

    def setUp(self):
        import os
        os.environ.setdefault('DM_GAME', '0100A3501946E000')   # any profile: the split reads GAME at import
        import importlib.util
        spec = importlib.util.spec_from_file_location('shader_split_inline', REPO / 'dm/gfx/tools/shader_split.py')
        self.ss = importlib.util.module_from_spec(spec); spec.loader.exec_module(self.ss)

    def nvn2(self, stage, code_len=32):
        ctl = bytearray(0xe0)
        struct.pack_into('<II', ctl, 0, 0x98761234, 0xc9)
        struct.pack_into('<I', ctl, 0x44, code_len)
        ctl[0x56] = stage
        return bytes(ctl), bytes(code_len)

    def sage_lslg(self, tag=b'LSLGSC'):
        ctl, code = self.nvn2(5)
        return tag + bytes(0x38) + b'Global/TestCS\0' + struct.pack('<I', len(code)) + code + struct.pack('<I', len(ctl)) + ctl + bytes(12), ctl, code

    def rt_lslg(self):
        # lslg_rt_records walks {nmeta, pmeta, ncode} at +0x5c and takes the control slice to
        # pmeta + nmeta + 16: the metadata follows the 0xe0 header inside the slice
        header, code = self.nvn2(8)
        ctl = bytearray(0xe0 + 0x68 + 16)
        ctl[:0xe0] = header
        struct.pack_into('<III', ctl, 0x5c, 0x68, 0xe0, len(code))
        ctl = bytes(ctl)
        return b'LSLGS1' + bytes(0x38) + struct.pack('<I', len(code)) + code + struct.pack('<I', len(ctl)) + ctl, ctl, code

    def test_extracts_sage_and_rt_lslg_records(self):
        sage, sage_ctl, sage_code = self.sage_lslg()
        rt, rt_ctl, rt_code = self.rt_lslg()
        # the stored form (length in front): the Sage record as it is; the ray record as a zlib
        # stream, as the inline scan's literal pass takes only records it can prove
        rt_stored = zlib.compress(rt)
        blob = (bytes(16) + struct.pack('<I', len(sage)) + sage + bytes(24)
                + struct.pack('<I', len(rt_stored)) + rt_stored + bytes(16))
        got = []
        self.ss.ue_inline_shaders(blob, '/GlobalShaderCache-SF_GLSL_SAGE.bin', got)
        self.assertEqual(sorted((r[1], r[2], r[3]) for r in got), sorted([('cs', sage_ctl, sage_code), ('rt', rt_ctl, rt_code)]))

    def test_a_tag_that_disagrees_with_the_control_section_is_refused(self):
        sage, _, _ = self.sage_lslg(b'LSLGSP')   # a pixel tag over a compute control section
        bad = zlib.compress(sage)
        with self.assertRaisesRegex(SystemExit, r'^\[RED\]'):
            self.ss.ue_inline_shaders(struct.pack('<I', len(bad)) + bad, '/bad_tag.bin', [])


if __name__ == '__main__':
    unittest.main()
