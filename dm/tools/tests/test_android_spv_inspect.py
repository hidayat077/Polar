"""Unit tests for dm/tools/spv_inspect.py (Milestone 3 SPIR-V dump inspector)."""
import struct
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO / "dm/tools"))
import spv_inspect  # noqa: E402


def make_spv(path: Path, extra_words: int = 0) -> None:
    header = struct.pack("<IIIII", 0x07230203, 0x00010300, 0x00000000, 8, 0)
    body = b"\x00\x00\x00\x00" * extra_words
    path.write_bytes(header + body)


class TestSpvInspect(unittest.TestCase):
    def test_header_summary_valid_and_invalid(self):
        with tempfile.TemporaryDirectory() as td:
            good = Path(td) / "ok.spv"
            bad = Path(td) / "bad.spv"
            make_spv(good, extra_words=3)
            bad.write_bytes(b"not-spirv-data-at-all-0000")
            h_good = spv_inspect.spv_header_summary(good)
            self.assertTrue(h_good["ok"])
            self.assertEqual(h_good["words"], 8)
            self.assertEqual(h_good["version"], "1.3")
            h_bad = spv_inspect.spv_header_summary(bad)
            self.assertFalse(h_bad["ok"])

    def test_find_pairs_and_filter(self):
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            make_spv(d / "abcd000000000001_s1_v0_raw.spv")
            make_spv(d / "abcd000000000001_s1_v0_patched.spv", 1)
            make_spv(d / "ffff000000000002_s0_v0_raw.spv")
            all_pairs = spv_inspect.find_pairs(d)
            self.assertEqual(len(all_pairs), 2)
            filtered = spv_inspect.find_pairs(d, "abcd")
            self.assertEqual(len(filtered), 1)
            self.assertIsNotNone(filtered[0][1])
            self.assertIsNotNone(filtered[0][2])
            multi = spv_inspect.find_pairs(d, "abcd,ffff")
            self.assertEqual(len(multi), 2)

    def test_extract_from_shlib_raw(self):
        with tempfile.TemporaryDirectory() as td:
            shlib = Path(td) / "dmsh_vk.lib"
            out_dir = Path(td) / "out"
            spv1 = struct.pack("<IIIII", 0x07230203, 0x00010300, 0, 12, 0) + b"\x00" * 16
            spv2 = struct.pack("<IIIII", 0x07230203, 0x00010300, 0, 20, 0) + b"\x00" * 32
            entry_off = spv_inspect.MSVK_HEADER_SIZE
            bind_off = entry_off + 2 * spv_inspect.MSVK_ENTRY_SIZE
            mod_off = bind_off
            blob_off = mod_off + 2 * spv_inspect.MSVK_MOD_SIZE
            blob = spv1 + spv2
            hdr = bytearray(spv_inspect.MSVK_HEADER_SIZE)
            struct.pack_into("<II", hdr, 0, spv_inspect.MSVK_MAGIC, spv_inspect.MSVK_VERSION)
            struct.pack_into("<IIIIII", hdr, 72, 2, entry_off, 0, bind_off, 2, mod_off)
            struct.pack_into("<QQ", hdr, 96, blob_off, len(blob))

            e1 = bytearray(spv_inspect.MSVK_ENTRY_SIZE)
            struct.pack_into("<QQBBHII", e1, 0, 0x1111222233334444, 0, 0, 1, 0x500, 0, 0)
            e2 = bytearray(spv_inspect.MSVK_ENTRY_SIZE)
            struct.pack_into("<QQBBHII", e2, 0, 0xE356305A9FE7E4DE, 0, 4, 1, 0x100, 1, 0)

            m1 = struct.pack("<IIIBBH", 0, len(spv1), len(spv1), 0, 0, 0)
            m2 = struct.pack("<IIIBBH", len(spv1), len(spv2), len(spv2), 0, 0, 0)
            shlib.write_bytes(bytes(hdr) + bytes(e1) + bytes(e2) + m1 + m2 + blob)

            meta = spv_inspect.extract_from_shlib(shlib, out_dir, "e356305a")
            self.assertEqual(len(meta), 1)
            self.assertEqual(meta[0]["key"], "e356305a9fe7e4de")
            self.assertEqual(meta[0]["stage"], 4)
            extracted_file = out_dir / "e356305a9fe7e4de_s4_v0_raw.spv"
            self.assertTrue(extracted_file.exists())
            self.assertEqual(extracted_file.read_bytes(), spv2)
            self.assertFalse((out_dir / "1111222233334444_s0_v0_raw.spv").exists())


if __name__ == "__main__":
    unittest.main()
