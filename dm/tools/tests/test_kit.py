"""PhyreEngine kit archives (kit.py): the kit! index entry table and LZ4X decompression (blocks of LZ4 whose matches may reach into earlier blocks' output)."""
import struct
import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO / 'dm/gfx/tools'))
import kit


def lz4_block(*seqs):
    """LZ4 block bytes from (literals, offset, matchlen) sequences; a sequence with offset None ends the block (literals only)"""
    out = bytearray()
    for lit, off, ml in seqs:
        out.append((min(len(lit), 15) << 4) | (0 if off is None else min(ml - 4, 15)))
        if len(lit) >= 15:
            n = len(lit) - 15
            while n >= 255:
                out.append(255); n -= 255
            out.append(n)
        out += lit
        if off is None:
            break
        out += struct.pack('<H', off)
        if ml - 4 >= 15:
            n = ml - 4 - 15
            while n >= 255:
                out.append(255); n -= 255
            out.append(n)
    return bytes(out)


def lz4x_stream(*blocks):
    return b''.join(struct.pack('<I', len(b)) + b for b in blocks)


class KitIndex(unittest.TestCase):
    def index(self, ents):
        head = b'kit!' + struct.pack('<IIIQI', 1, 1, 1, 0x100, len(ents)) + struct.pack('<I', 12) + b'\x2f' + struct.pack('<I', 0)
        assert len(head) == 37
        data = bytearray(head.ljust(0x100 + 37, b'\0'))
        for flags, pak, off, zsize, size in ents:
            data += struct.pack('<IH', flags, pak) + struct.pack('<I', off & 0xffffffff) + struct.pack('<H', off >> 32)
            data += struct.pack('<QQ', zsize, size) + bytes(20) + struct.pack('<II', 0, 0x1234)
        return bytes(data)

    def test_entries(self):
        ents = [(9, 0, 0, 641, 2497), (1, 11, 0x100000002, 10, 20)]
        self.assertEqual(kit.entries(self.index(ents)), ents)

    def test_bad_index(self):
        with self.assertRaises(ValueError):
            kit.entries(b'kit!' + bytes(8))
        with self.assertRaises(ValueError):
            kit.entries(b'nope' + bytes(60))


class Lz4x(unittest.TestCase):
    def test_literals_and_match_in_one_block(self):
        stream = lz4x_stream(lz4_block((b'AB', 2, 6), (b'', None, 0)))
        self.assertEqual(kit.decompress(stream), b'ABABABAB')

    def test_match_into_previous_block(self):
        first = lz4_block((b'ABCDEFGH', None, 0))
        # second block: literals XYZW, then a match of 4 at offset 12, reaching back to the first block's ABCDEFGH
        second = lz4_block((b'XYZW', 12, 4), (b'', None, 0))
        self.assertEqual(kit.decompress(lz4x_stream(first, second)), b'ABCDEFGHXYZWABCD')

    def test_bad_offset(self):
        with self.assertRaises(ValueError):
            kit.decompress(lz4x_stream(lz4_block((b'A', 5, 4), (b'', None, 0))))


if __name__ == '__main__':
    unittest.main()
