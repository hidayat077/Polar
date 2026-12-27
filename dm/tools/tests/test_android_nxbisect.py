"""Unit tests for android/tools/nxbisect.py (Milestone 2 live shader auto-bisect)."""
import json
import math
import struct
import sys
import tempfile
import unittest
import zlib
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO / "android/tools"))
import nxbisect  # noqa: E402


def write_rgb_png(path: Path, w: int, h: int, pixels: bytes) -> None:
    def chunk(ctype: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(ctype + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + ctype + data + struct.pack(">I", crc)

    raw = bytearray()
    for y in range(h):
        raw.append(0)
        raw.extend(pixels[y * w * 3 : (y + 1) * w * 3])
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    idat = zlib.compress(bytes(raw), 1)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b""))


class TestNxBisect(unittest.TestCase):
    def test_bisect_exact_list_converges_log2(self):
        keys = [0x1000000000000000 + i * 0x1357 for i in range(40)]
        culprit = keys[27]
        steps = []

        def test_drop(spec: str, dropped, step: int) -> bool:
            self.assertTrue(spec.startswith("1:list:"), spec)
            steps.append(spec)
            return culprit in dropped

        found = nxbisect.bisect_shaders(keys, 1, test_drop)
        self.assertEqual(found, culprit)
        self.assertLessEqual(len(steps), math.ceil(math.log2(len(keys))) + 1)

    def test_bisect_large_set_uses_bitmask(self):
        keys = [0xABCDEF0000000000 + i for i in range(200)]
        culprit = keys[143]
        saw_mask = False

        def test_drop(spec: str, dropped, step: int) -> bool:
            nonlocal saw_mask
            if ":list:" not in spec:
                saw_mask = True
            return culprit in dropped

        found = nxbisect.bisect_shaders(keys, 1, test_drop)
        self.assertEqual(found, culprit)
        self.assertTrue(saw_mask)

    def test_load_candidates_from_passdump(self):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "passes_detail.json"
            p.write_text(
                json.dumps(
                    [
                        {
                            "kind": "RP",
                            "shaders": [
                                {"vs": "0000000000000001", "fs": "00000000000000aa"},
                                {"vs": "0000000000000001", "fs": "00000000000000bb"},
                            ],
                        },
                        {"kind": "CS", "cs": "00000000000000cc"},
                    ]
                ),
                encoding="utf-8",
            )
            self.assertEqual(nxbisect.load_candidates_from_passdump(Path(td), "fs"), [0xAA, 0xBB])
            self.assertEqual(nxbisect.load_candidates_from_passdump(Path(td), "vs"), [0x01])
            self.assertEqual(nxbisect.load_candidates_from_passdump(Path(td), "cs"), [0xCC])

    def test_png_roundtrip_and_metrics(self):
        with tempfile.TemporaryDirectory() as td:
            pa = Path(td) / "a.png"
            pb = Path(td) / "b.png"
            # 2x2: baseline all magenta (255,0,255); fixed all black (0,0,0)
            write_rgb_png(pa, 2, 2, bytes([255, 0, 255] * 4))
            write_rgb_png(pb, 2, 2, bytes([0, 0, 0] * 4))
            ia = nxbisect.read_png_rgb(pa)
            ib = nxbisect.read_png_rgb(pb)
            roi = nxbisect.parse_roi("0,0,2,2", 2, 2)
            self.assertAlmostEqual(nxbisect.roi_mean_abs_diff(ia, ib, roi), 170.0, places=2)
            self.assertAlmostEqual(nxbisect.roi_color_fraction(ia, roi, (255, 0, 255)), 1.0, places=3)
            self.assertAlmostEqual(nxbisect.roi_color_fraction(ib, roi, (255, 0, 255)), 0.0, places=3)

    def test_aggregate_scores_flicker(self):
        # Flicker: 1 of 3 frames has glitch color fraction 0.8; max catches it, median ignores single-frame spike.
        scores = [0.0, 0.8, 0.0]
        self.assertAlmostEqual(nxbisect.aggregate_scores(scores, "max"), 0.8, places=3)
        self.assertAlmostEqual(nxbisect.aggregate_scores(scores, "median"), 0.0, places=3)
        self.assertAlmostEqual(nxbisect.aggregate_scores([1.0, 5.0, 9.0, 13.0], "median"), 7.0, places=3)
        self.assertAlmostEqual(nxbisect.aggregate_scores(scores, "min"), 0.0, places=3)
        self.assertAlmostEqual(nxbisect.aggregate_scores([], "max"), 0.0, places=3)


if __name__ == "__main__":
    unittest.main()
