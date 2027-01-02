"""Synthetic checks for UbiArt IPK archives (.ipk, Rayman Legends' bundle_nn.ipk): the big-endian directory is read entry by entry, each .fxb effect file's zlib stream (or stored
bytes) is scanned for whole GLSLC outputs, and the development build under shaders_dev/ is left out. No game files needed."""
import contextlib
import io
import struct
import tempfile
import unittest
import zlib
from pathlib import Path

from dm.tools.tests.test_split_gzip import fz, ss


def program(salt):
    """A GLSLC output of a vertex and a pixel stage whose code differs by salt, so each program has keys of its own"""
    stages = []
    for ctl, code in (fz.VS, fz.PS):
        code = bytearray(code); code[-8:] = bytes.fromhex('0f00000000000000'); code[-16:-8] = struct.pack('<Q', 0x0f00 + salt); stages.append((ctl, bytes(code)))
    return fz.glslc(stages)


def fxb(salt):
    """An .fxb effect file: a short header, then the GLSLC outputs (the first at 0x1c, as in bundle_nn.ipk)"""
    return bytes(0x1c) + program(salt)


def ipk(entries):
    """entries: [(path in the archive, raw bytes, compress?)] → an IPK file: the 48-byte header, the entries (36-byte record, directory and name as big-endian u32 lengths), an 8-byte trailer, then the entries' data at their offsets from the data base"""
    chunks, records = [], []
    for name, raw, compress in entries:
        data = zlib.compress(raw) if compress else raw
        chunks.append(data)
        records.append([name, len(raw), len(data) if compress else 0, 0])
    directory = b''
    for name, unc, comp, _off in records:
        directory += struct.pack('>9I', 0x12345678, 0, 1, unc, comp, 0x01d2b874, 0x297d39e4, 0, 0)
        cut = name.rfind('/')
        for part in (name[:cut + 1], name[cut + 1:]):
            directory += struct.pack('>I', len(part)) + part.encode()
    data_base = 48 + len(directory) + 8
    out_directory = b''
    at = 0
    for (name, unc, comp, _off), data in zip(records, chunks):
        out_directory += struct.pack('>9I', 0x12345678, 0, 1, unc, comp, 0x01d2b874, 0x297d39e4, 0, at)
        cut = name.rfind('/')
        for part in (name[:cut + 1], name[cut + 1:]):
            out_directory += struct.pack('>I', len(part)) + part.encode()
        at += len(data)
    head = struct.pack('>12I', 0x50ec12ba, 7, 10, data_base, len(entries), 0, 1, 1, 0, 0, 0, 0)
    return head + out_directory + bytes(8) + b''.join(chunks)


def archive():
    return ipk([
        ('enginedata/shaders/compiled/nx/afterfx.fx.fxb', fxb(1), True),
        ('enginedata/shaders/compiled/nx/font.fx.fxb', fxb(2), False),
        ('enginedata/shaders_dev/compiled/nx/afterfx.fx.fxb', fxb(3), True),
        ('enginedata/console/x360/fontdebug.fx', fxb(4), True),
        ('cache/itf_cooked/some.tpl.ckd', b'not an effect file', False),
    ])


class Ipk(unittest.TestCase):
    def scan(self, data, name='bundle_nn.ipk'):
        with tempfile.TemporaryDirectory() as t, contextlib.redirect_stdout(io.StringIO()) as log:
            path = Path(t) / 'bundle_nn.ipk'; path.write_bytes(data)
            result = ss.scan_file((str(path), name))
        return result, log.getvalue()

    def test_compiled_fxb_entries_are_scanned(self):
        (rel, keys, pairs, extra), log = self.scan(archive())
        self.assertEqual(log, ''); self.assertEqual(extra, {})
        self.assertEqual(len(keys), 4)   # the zlib and the stored compiled .fxb, a vertex and a pixel stage each; the shaders_dev copy and the x360 .fx are left out
        self.assertEqual(sorted(v[1] for v in keys.values()), ['ps', 'ps', 'vs', 'vs'])
        self.assertEqual(len(pairs), 2)

    def test_entries(self):
        with tempfile.TemporaryDirectory() as t:
            path = Path(t) / 'bundle_nn.ipk'; path.write_bytes(archive())
            got = ss.ipk_entries(str(path))
        self.assertEqual([name for name, _off, _unc, _comp in got], [
            'enginedata/shaders/compiled/nx/afterfx.fx.fxb',
            'enginedata/shaders/compiled/nx/font.fx.fxb',
            'enginedata/shaders_dev/compiled/nx/afterfx.fx.fxb',
            'enginedata/console/x360/fontdebug.fx',
            'cache/itf_cooked/some.tpl.ckd',
        ])
        self.assertEqual(got[0][2:], (len(fxb(1)), len(zlib.compress(fxb(1)))))
        self.assertEqual(got[1][2:], (len(fxb(2)), 0))   # stored raw: a stored size of 0

    def test_a_file_that_is_not_an_ipk_is_scanned_raw(self):
        (rel, keys, pairs, extra), log = self.scan(fxb(1))
        self.assertEqual((log, extra), ('', {}))
        self.assertEqual(len(keys), 2)   # not an IPK layout: the raw GLSLC outputs are still found by the plain scan
        for data in (b'not an ipk archive at all', bytes(4096)):
            with self.subTest(data=data[:8]):
                (rel, keys, pairs, extra), log = self.scan(data)
                self.assertEqual((keys, pairs, extra, log), ({}, set(), {}, ''))

    def test_damaged_zlib_stream_names_the_entry(self):
        data = bytearray(ipk([('enginedata/shaders/compiled/nx/afterfx.fx.fxb', fxb(1), True)]))
        data_base, = struct.unpack_from('>I', data, 12)
        data[data_base + 10] ^= 0xff
        (rel, keys, pairs, extra), log = self.scan(bytes(data))
        self.assertEqual((keys, pairs), ({}, set()))
        self.assertIsInstance(extra, tuple); self.assertEqual(extra[0], 'unreadable')
        self.assertIn('enginedata/shaders/compiled/nx/afterfx.fx.fxb: invalid zlib stream', extra[1])


if __name__ == '__main__':
    unittest.main()
