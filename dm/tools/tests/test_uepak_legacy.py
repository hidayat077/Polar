"""Early Unreal paks: version 5's legacy footer and archive version 1's Zlib shaders; no game files or keys."""
import hashlib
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


def fstr(s):
    b = s.encode() + b'\0'
    return struct.pack('<i', len(b)) + b


def v9_pak(entries, enc=0, methods=('zstd', 'Zlib', '', '', '')):
    """A version 9 pak (Guilty Gear Strive): data blobs with their repeated FPakEntry heads, a legacy
    per-file index (mount, count, then name + FPakEntry with the compression method as a 1-based index
    into the footer's names and block offsets from the entry), and a 222-byte footer whose five method
    names follow one extra byte after the index SHA-1 (magic 0xcd from the end). entries: (name, raw,
    method index, compressed block)."""
    blob, index_entries, off = bytearray(), bytearray(), 0
    for name, raw, meth, comp in entries:
        head = 53 + 4 + 16
        blob += bytes(head) + comp
        index_entries += fstr(name) + struct.pack('<qqqi', off, head + len(comp), len(raw), meth) + bytes(20)
        index_entries += struct.pack('<i', 1) + struct.pack('<qq', head, head + len(comp)) + struct.pack('<BI', 0, len(raw))
        off += head + len(comp)
    index = fstr('../../../') + struct.pack('<i', len(entries)) + bytes(index_entries)
    names = b''.join(m.encode().ljust(32, b'\0') for m in methods)
    footer = bytes(16) + bytes((enc,)) + struct.pack('<IIQQ', uepak.PAK_MAGIC, 9, len(blob), len(index)) \
        + hashlib.sha1(index).digest() + b'\0' + names
    assert len(footer) == 222
    return bytes(blob) + index + footer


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

    def test_v9_footer_index_and_lowercase_zstd(self):
        # Guilty Gear Strive's pak version 9: legacy per-file index, footer magic 0xcd from the end with
        # the method names after one extra byte, and a 'zstd' (lower case) method whose blocks are
        # zstd frames decoded here, beside a Zlib entry (method 2 of the same footer).
        import nup
        zstd = nup.zstd()
        uexp = b'cooked package bytes ' * 10
        cache = b'global shader cache ' * 20
        blob = v9_pak((('RED/Content/Test.uexp', uexp, 1, zstd.compress(uexp)),
                       ('Engine/GlobalShaderCache-GLSL_SWITCH.bin', cache, 2, zlib.compress(cache))))
        with tempfile.TemporaryDirectory() as folder:
            p = Path(folder) / 'pakchunk0-Switch.pak'; p.write_bytes(blob)
            with open(p, 'rb') as f:
                self.assertEqual(uepak.pak_version(f), 9)
                f.seek(0); enc, ioff, isz, methods, ver = uepak.footer(f)
            self.assertEqual((enc, ver), (0, 9))
            self.assertEqual(methods, ['zstd', 'Zlib', '', '', ''])
            self.assertEqual(ioff + isz + 222, len(blob))
            self.assertTrue(uepak.inline_shaders(str(p)))
            pk = uepak.Pak(str(p))
            self.assertEqual(pk.version, 9)
            self.assertEqual(pk.read('RED/Content/Test.uexp'), uexp)
            self.assertEqual(pk.read('Engine/GlobalShaderCache-GLSL_SWITCH.bin'), cache)
            pk.f.close()
            # the encrypted-index flag is the byte right before the magic, as in version 8's footer
            p.write_bytes(v9_pak((('RED/Content/Test.uexp', uexp, 1, zstd.compress(uexp)),), enc=1))
            with open(p, 'rb') as f:
                self.assertEqual(uepak.footer(f)[0], 1)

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
