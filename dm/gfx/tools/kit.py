"""PhyreEngine kit archives (Unravel Two's NVNKits/Data.kit + Data.kit.0 .. Data.kit.11): a `kit!` index file and part files holding the entries it names.

Index (`Data.kit`): `kit!`, three u32 (1, 1, 1), u64 info offset, u32 entry count, u32 part
count, a byte and a u32 (37 bytes in all); the entry table starts at 37 + info offset
(0x40000 in Unravel Two, so the table ends exactly at the end of the 1,509,189-byte index).
One 56-byte entry per file: u32 flags, u16 part number, a 48-bit offset in that part
(u32 low, u16 high), u64 stored size, u64 size, 20 bytes (a hash), u32 zero, u32 hash.
The entry's bytes are in `Data.kit.<part>` at its offset: stored plain when the sizes are
equal, otherwise LZ4X (below). Entry order in the table is not offset order.

LZ4X (Ilya Muravyov's variant of LZ4, as used by the kit writer): a stream of blocks, each
a u32 compressed size then that many bytes of LZ4 block data (token, literals, u16 offset,
match length, the usual LZ4 sequences). A match offset may reach back past the start of
its block into the output already produced for this entry (the previous blocks): the copy
then reads from that earlier output first, exactly as a long-offset match in one LZ4 block
would. Decompression here is written from that format description.
"""
import struct


def entries(data):
    """[(flags, part, offset, stored size, size)] of a kit index's bytes; ValueError on a bad index"""
    if len(data) < 37 or data[:4] != b'kit!':
        raise ValueError('not a kit! index')
    info_off, count = struct.unpack_from('<QI', data, 16)
    base = 37 + info_off
    if base + 56 * count > len(data):
        raise ValueError(f'kit entry table at +{info_off:#x} with {count} entries runs past the {len(data)}-byte index')
    out = []
    for i in range(count):
        o = base + i * 56
        flags, pak = struct.unpack_from('<IH', data, o)
        off = struct.unpack_from('<I', data, o + 6)[0] | (struct.unpack_from('<H', data, o + 10)[0] << 32)
        zsize, size = struct.unpack_from('<QQ', data, o + 12)
        out.append((flags, pak, off, zsize, size))
    return out


def decompress(data):
    """One entry's LZ4X stream → its bytes (blocks of LZ4 with matches into earlier blocks' output)"""
    out = bytearray(); i = 0
    while i < len(data):
        if i + 4 > len(data):
            raise ValueError('lz4x block size runs past the data')
        (bsize,) = struct.unpack_from('<I', data, i); i += 4
        block = data[i:i + bsize]; i += bsize
        if len(block) != bsize:
            raise ValueError('lz4x block runs past the data')
        j = 0
        while j < len(block):
            tag = block[j]; j += 1
            lit = tag >> 4
            if lit == 15:
                while True:
                    if j >= len(block):
                        raise ValueError('lz4x literal length runs past the block')
                    c = block[j]; j += 1; lit += c
                    if c < 255:
                        break
            out += block[j:j + lit]; j += lit
            if j >= len(block):
                break
            if j + 2 > len(block):
                raise ValueError('lz4x match offset runs past the block')
            offset = struct.unpack_from('<H', block, j)[0]; j += 2
            ml = (tag & 15) + 4
            if tag & 15 == 15:
                while True:
                    if j >= len(block):
                        raise ValueError('lz4x match length runs past the block')
                    c = block[j]; j += 1; ml += c
                    if c < 255:
                        break
            if not offset or offset > len(out):
                raise ValueError(f'lz4x match offset {offset} reaches before the output ({len(out)} bytes)')
            seg = bytes(out[-offset:])   # an overlapping copy repeats the last `offset` bytes, into earlier blocks' output included
            out += (seg * (ml // offset + 1))[:ml]
        if j != len(block):
            raise ValueError('lz4x block not consumed')
    return bytes(out)
