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


if __name__ == "__main__":
    unittest.main()
