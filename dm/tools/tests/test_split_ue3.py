"""Unreal Engine 3 package and shader cache readers (uncompressed SDK 14 and LZ4-compressed SDK 4). Synthetic bytes only."""
import contextlib
import io
import lz4.block
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'fuzz'))
import fuzz_shader_split as fz

ss = fz.ss


def stage_sdk4(sph_type):
    """SDK 4 0x848-byte control section + Maxwell code area."""
    ctl, code = fz.stage(sph_type)
    c4 = bytearray(ctl[:0x848])
    struct.pack_into('<I', c4, 0x20, 0x848)
    return bytes(c4), code


def ue3_lz4_record(ctl, code, extra_count=0):
    """TArray<uint8> holding a UE3 SDK 4 LZ4-compressed shader record."""
    comp = lz4.block.compress(code + ctl, store_size=False)
    body = struct.pack('<HHHH', len(code), len(ctl), 0, extra_count) + bytes(2 * extra_count) + comp
    return struct.pack('<I', len(body)) + body


def ue3_lz4_chunk(raw, block_size=0x80000):
    """UE3 compressed chunk using LZ4 blocks."""
    blocks = []
    for off in range(0, len(raw), block_size):
        piece = raw[off:off + block_size]
        comp = lz4.block.compress(piece, store_size=False)
        blocks.append((comp, len(piece)) if len(comp) < len(piece) else (piece, len(piece)))
    comp_tot = sum(len(c) for c, _ in blocks)
    hdr = struct.pack('<4sIII', ss.UE3_TAG, block_size, comp_tot, len(raw))
    hdr += b''.join(struct.pack('<II', len(c), u) for c, u in blocks)
    return hdr + b''.join(c for c, _ in blocks)


class Ue3Shaders(unittest.TestCase):
    def scan(self, data, name='pkg.xxx'):
        with tempfile.TemporaryDirectory() as root, contextlib.redirect_stdout(io.StringIO()) as log:
            p = Path(root) / name
            p.write_bytes(data)
            res = ss.scan_file((str(p), name))
        return res, log.getvalue()

    def test_uncompressed_bmsg_global_cache(self):
        # Batman: Arkham Knight style uncompressed record in BMSG global cache
        vs_ctl, vs_code = fz.VS
        ps_ctl, ps_code = fz.PS
        rec_vs = struct.pack('<IIII', len(vs_code) + len(vs_ctl) + 12, len(vs_code), len(vs_ctl), 0) + vs_code + vs_ctl
        rec_ps = struct.pack('<III', len(ps_code) + len(ps_ctl) + 8, len(ps_code), len(ps_ctl)) + ps_code + ps_ctl
        blob = b'BMSG' + bytes(16) + rec_vs + rec_ps
        (_, keys, _, _), log = self.scan(blob, 'GlobalShaderCache-Switch.bin')
        self.assertEqual(log, '')
        self.assertEqual(set(keys), {ss.skey(vs_ctl, vs_code), ss.skey(ps_ctl, ps_code)})

    def test_lz4_bmsg_and_standard_package_with_zero_padding(self):
        vs = stage_sdk4(0x0461)
        ps = stage_sdk4(0x1462)
        payload = b'pad' + ue3_lz4_record(*vs, extra_count=3) + b'mid' + ue3_lz4_record(*ps, extra_count=0)

        # GlobalShaderCache-Switch.bin (BMSG)
        (_, keys_bmsg, _, _), log = self.scan(b'BMSG' + bytes(12) + payload, 'GlobalShaderCache-Switch.bin')
        self.assertEqual(log, '')
        self.assertEqual(set(keys_bmsg), {ss.skey(*vs), ss.skey(*ps)})

        # Standard UE3 package summary + LZ4 chunk + trailing zero padding
        summary = struct.pack('<4sHHII', ss.UE3_TAG, 0x364, 3, 0, 0) + bytes(16)
        pkg = summary + ue3_lz4_chunk(payload) + bytes(123)
        (_, keys_pkg, _, _), log = self.scan(pkg, 'Lab_LD.xxx')
        self.assertEqual(log, '')
        self.assertEqual(set(keys_pkg), {ss.skey(*vs), ss.skey(*ps)})

    def test_whole_file_lz4_compressed_package(self):
        vs = stage_sdk4(0x0461)
        ps = stage_sdk4(0x1462)
        inner = struct.pack('<4sHH', ss.UE3_TAG, 0x364, 3) + bytes(24) + ue3_lz4_record(*vs) + ue3_lz4_record(*ps)
        # Whole-file compressed package starts directly with a chunk header at offset 0 + trailing zero padding
        pkg = ue3_lz4_chunk(inner) + bytes(4096)
        self.assertTrue(ss.ue3_package(pkg[:16]))
        (_, keys, _, _), log = self.scan(pkg, 'OLGame.xxx')
        self.assertEqual(log, '')
        self.assertEqual(set(keys), {ss.skey(*vs), ss.skey(*ps)})


if __name__ == '__main__':
    unittest.main()
