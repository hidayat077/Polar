"""Synthetic checks for Bethesda BSA archives (.bsa, Skyrim's Skyrim - Shaders.bsa): the version 105 directory is read entry by entry, each .fxp shader package's control-section/code pairs are scanned (stored or zlib), and every other member is left unread. No game files needed."""
import contextlib
import io
import struct
import tempfile
import unittest
import zlib
from pathlib import Path

from dm.tools.tests.test_split_gzip import fz, ss


def stage(pair, salt):
    ctl, code = pair
    code = bytearray(code); code[-8:] = bytes.fromhex('0f00000000000000'); code[-16:-8] = struct.pack('<Q', 0x0f00 + salt)
    return ctl + bytes(code)


def fxp(salt):
    """An .fxp shader package: a record header, then one single-stage shader per record (a control section immediately followed by its code area)"""
    return bytes(0x38) + stage(fz.VS, salt) + stage(fz.PS, salt + 100)


def bsa(folders):
    """folders: [(folder name, [(file name, raw bytes, compress?)])] → a BSA version 105 file: the 36-byte header, the 24-byte folder records, the folder data blocks (u8 name length, the folder name, then per file {hash, size, offset}; a compressed entry stores a u32 unpacked size then its zlib stream, with the 0x40000000 bit in the size word), the file-name block, then the entries' data"""
    chunks, names = [], []
    for _folder, members in folders:
        for name, raw, compress in members:
            chunks.append(struct.pack('<I', len(raw)) + zlib.compress(raw) if compress else raw)
            names.append(name)
    names_block = b''.join(n.encode() + b'\x00' for n in names)
    folder_data_len = sum(1 + len(folder) + 1 + 16 * len(members) for folder, members in folders)
    data_base = 36 + 24 * len(folders) + folder_data_len + len(names_block)
    head = b'BSA\x00' + struct.pack('<8I', 105, 36, 3, len(folders), len(names),
                                     sum(len(folder) + 1 for folder, _m in folders), len(names_block), 0)
    records, folder_data, at, ci = b'', b'', data_base, 0
    block_at = 36 + 24 * len(folders)
    for folder, members in folders:
        records += struct.pack('<QIIQ', 0x1122334455667788, len(members), 0, block_at + len(names_block))
        block_at += 1 + len(folder) + 1 + 16 * len(members)
        folder_data += bytes([len(folder) + 1]) + folder.encode() + b'\x00'
        for _name, raw, compress in members:
            size_word = len(chunks[ci]) | (0x40000000 if compress else 0)
            folder_data += struct.pack('<QII', 0x1122334455667788, size_word, at)
            at += len(chunks[ci]); ci += 1
    return head + records + folder_data + names_block + b''.join(chunks)


def archive():
    return bsa([
        ('shadersfx', [('shaders011.fxp', fxp(1), False), ('notes.txt', b'not a shader package', False)]),
        ('more', [('shaders012.fxp', fxp(2), True)]),
    ])


class Bsa(unittest.TestCase):
    def scan(self, data, name='Skyrim - Shaders.bsa'):
        with tempfile.TemporaryDirectory() as t, contextlib.redirect_stdout(io.StringIO()) as log:
            path = Path(t) / 'Skyrim - Shaders.bsa'; path.write_bytes(data)
            result = ss.scan_file((str(path), name))
        return result, log.getvalue()

    def test_fxp_entries_are_scanned(self):
        (rel, keys, pairs, extra), log = self.scan(archive())
        self.assertEqual(log, ''); self.assertEqual(extra, {})
        self.assertEqual(len(keys), 4)   # the stored and the compressed .fxp, a vertex and a pixel stage each; the .txt member is left out
        self.assertEqual(sorted(v[1] for v in keys.values()), ['ps', 'ps', 'vs', 'vs'])
        self.assertEqual(pairs, set())   # single-stage records (#FXP@, no #var) pair with nothing
        self.assertTrue(all('#FXP@' in v[0] for v in keys.values()))

    def test_entries(self):
        with tempfile.TemporaryDirectory() as t:
            path = Path(t) / 'Skyrim - Shaders.bsa'; path.write_bytes(archive())
            got = ss.bsa_entries(str(path))
        self.assertEqual([name for name, _off, _size, _comp in got], [
            'shadersfx/shaders011.fxp',
            'shadersfx/notes.txt',
            'more/shaders012.fxp',
        ])
        self.assertEqual([comp for _n, _o, _s, comp in got], [False, False, True])
        self.assertEqual(got[0][2], len(fxp(1)))   # stored raw at its own size

    def test_a_file_that_is_not_a_bsa_is_scanned_raw(self):
        for data in (fxp(1), b'not a bsa archive at all', bytes(4096)):
            with self.subTest(data=data[:8]):
                (rel, keys, pairs, extra), log = self.scan(data)
                self.assertEqual((keys, pairs, extra, log), ({}, set(), {}, ''))

    def test_damaged_zlib_stream_names_the_entry(self):
        data = bytearray(bsa([('more', [('shaders012.fxp', fxp(2), True)])]))
        data[-4] ^= 0xff
        (rel, keys, pairs, extra), log = self.scan(bytes(data))
        self.assertEqual(keys, {})
        self.assertIn('more/shaders012.fxp: invalid zlib stream', log)


if __name__ == '__main__':
    unittest.main()
