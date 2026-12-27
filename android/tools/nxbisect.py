#!/usr/bin/env python3
"""Live shader auto-bisect tool for Polar on Android (Milestone 2).

Uses DM_VK_BISECT (live, zero restart) via android/tools/nxctl.sh to isolate the shader key
causing a graphical artifact in ~ceil(log2(N)) steps:
  - For <= 64 candidates in a split, uses exact list mode: DM_VK_BISECT=<stage>:list:<k1>,...
  - For > 64 candidates, picks the single discriminating bit (mask, value) closest to a 50/50 split.

Examples:
  # Auto-bisect fragment shaders using a passdump folder (fastest)
  python3 android/tools/nxbisect.py --stage fs --passdump dump_dir --roi 100,100,400,400 --mode auto-diff

  # Live run (takes passdump + screenshots automatically via nxctl.sh)
  python3 android/tools/nxbisect.py --stage fs --roi 0,0,1280,720 --mode interactive
"""
from __future__ import annotations

import argparse
import json
import os
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from pathlib import Path
from typing import Callable, Iterable, List, Optional, Sequence, Tuple

STAGE_MAP = {"vs": 0, "fs": 1, "gs": 2, "tcs": 3, "tes": 4, "cs": 5}
MAX_LIST_KEYS = 64


# ---------- Minimal pure-stdlib PNG reader (8-bit RGB/RGBA, filter types 0-4) ----------
def _paeth(a: int, b: int, c: int) -> int:
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    return b if pb <= pc else c


def read_png_rgb(path: Path) -> Tuple[int, int, bytearray]:
    raw = path.read_bytes()
    if raw[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"{path}: not a PNG file")
    pos = 8
    w = h = bit_depth = color_type = 0
    idat = bytearray()
    while pos + 8 <= len(raw):
        length = struct.unpack(">I", raw[pos : pos + 4])[0]
        ctype = raw[pos + 4 : pos + 8]
        chunk = raw[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if ctype == b"IHDR":
            w, h, bit_depth, color_type = struct.unpack(">IIBB", chunk[:10])
        elif ctype == b"IDAT":
            idat.extend(chunk)
        elif ctype == b"IEND":
            break
    if bit_depth != 8 or color_type not in (2, 6):
        raise ValueError(f"{path}: unsupported PNG format (depth={bit_depth}, color={color_type})")
    bpp = 3 if color_type == 2 else 4
    stride = w * bpp
    data = zlib.decompress(bytes(idat))
    out = bytearray(w * h * 3)
    prev = bytearray(stride)
    idx = 0
    for y in range(h):
        flt = data[idx]
        idx += 1
        row = bytearray(data[idx : idx + stride])
        idx += stride
        if flt == 1:
            for x in range(bpp, stride):
                row[x] = (row[x] + row[x - bpp]) & 0xFF
        elif flt == 2:
            for x in range(stride):
                row[x] = (row[x] + prev[x]) & 0xFF
        elif flt == 3:
            for x in range(stride):
                a = row[x - bpp] if x >= bpp else 0
                row[x] = (row[x] + ((a + prev[x]) >> 1)) & 0xFF
        elif flt == 4:
            for x in range(stride):
                a = row[x - bpp] if x >= bpp else 0
                b = prev[x]
                c = prev[x - bpp] if x >= bpp else 0
                row[x] = (row[x] + _paeth(a, b, c)) & 0xFF
        elif flt != 0:
            raise ValueError(f"{path}: unsupported PNG filter {flt}")
        prev = row
        dst = y * w * 3
        if bpp == 3:
            out[dst : dst + w * 3] = row
        else:
            for x in range(w):
                out[dst + 3 * x] = row[4 * x]
                out[dst + 3 * x + 1] = row[4 * x + 1]
                out[dst + 3 * x + 2] = row[4 * x + 2]
    return w, h, out


def parse_roi(spec: Optional[str], w: int, h: int) -> Tuple[int, int, int, int]:
    if not spec:
        return (0, 0, w, h)
    parts = [int(p.strip()) for p in spec.split(",")]
    if len(parts) != 4:
        raise ValueError("--roi must be x0,y0,x1,y1")
    x0, y0, x1, y1 = parts
    x0 = max(0, min(w, x0))
    y0 = max(0, min(h, y0))
    x1 = max(x0 + 1, min(w, x1)) if w > 0 else 0
    y1 = max(y0 + 1, min(h, y1)) if h > 0 else 0
    return (x0, y0, x1, y1)


def roi_mean_abs_diff(
    img_a: Tuple[int, int, bytearray],
    img_b: Tuple[int, int, bytearray],
    roi: Tuple[int, int, int, int],
) -> float:
    wa, ha, ba = img_a
    wb, hb, bb = img_b
    w, h = min(wa, wb), min(ha, hb)
    x0, y0, x1, y1 = roi
    x1, y1 = min(x1, w), min(y1, h)
    if x1 <= x0 or y1 <= y0:
        return 0.0
    total = 0
    count = (x1 - x0) * (y1 - y0) * 3
    for y in range(y0, y1):
        oa = (y * wa + x0) * 3
        ob = (y * wb + x0) * 3
        span = (x1 - x0) * 3
        sa = ba[oa : oa + span]
        sb = bb[ob : ob + span]
        for i in range(span):
            total += abs(sa[i] - sb[i])
    return total / count


def roi_color_fraction(
    img: Tuple[int, int, bytearray],
    roi: Tuple[int, int, int, int],
    target_rgb: Tuple[int, int, int],
    tol: int = 16,
) -> float:
    w, h, buf = img
    x0, y0, x1, y1 = roi
    x1, y1 = min(x1, w), min(y1, h)
    if x1 <= x0 or y1 <= y0:
        return 0.0
    tr, tg, tb = target_rgb
    hits = 0
    pixels = (x1 - x0) * (y1 - y0)
    for y in range(y0, y1):
        base = (y * w + x0) * 3
        for x in range(x1 - x0):
            i = base + 3 * x
            if abs(buf[i] - tr) <= tol and abs(buf[i + 1] - tg) <= tol and abs(buf[i + 2] - tb) <= tol:
                hits += 1
    return hits / pixels


# ---------- Candidate Loading & Bisection Planning ----------
def load_candidates_from_passdump(path: Path, stage_name: str) -> List[int]:
    detail = path / "passes_detail.json" if path.is_dir() else path
    data = json.loads(detail.read_text(encoding="utf-8"))
    keys = set()
    for ev in data:
        kind = ev.get("kind")
        if stage_name == "cs":
            if kind == "CS":
                k = int(ev.get("cs", "0"), 16)
                if k:
                    keys.add(k)
        else:
            if kind == "RP":
                for sh in ev.get("shaders", []):
                    raw = sh.get(stage_name, "0")
                    k = int(raw, 16) if isinstance(raw, str) else int(raw)
                    if k:
                        keys.add(k)
    return sorted(keys)


def choose_split(candidates: Sequence[int], stage_idx: int) -> Tuple[List[int], List[int], str]:
    """Return (dropped_subset, kept_subset, DM_VK_BISECT value) closest to a 50/50 split."""
    n = len(candidates)
    if n <= 1:
        raise ValueError("need at least 2 candidates to split")
    if n <= MAX_LIST_KEYS * 2:
        mid = n // 2
        drop = list(candidates[:mid])
        keep = list(candidates[mid:])
        if len(drop) <= MAX_LIST_KEYS:
            spec = f"{stage_idx}:list:" + ",".join(f"{k:016x}" for k in drop)
            return drop, keep, spec
    # > 128 keys: pick the single bit that splits closest to 50/50.
    best_bit = -1
    best_score = n
    best_val = 0
    for bit in range(64):
        ones = sum(1 for k in candidates if (k >> bit) & 1)
        if ones == 0 or ones == n:
            continue
        score = abs(ones - (n - ones))
        if score < best_score:
            best_score = score
            best_bit = bit
            best_val = 1
    if best_bit < 0:
        # Degenerate fallback: exact list of first MAX_LIST_KEYS items.
        drop = list(candidates[:MAX_LIST_KEYS])
        keep = list(candidates[MAX_LIST_KEYS:])
        spec = f"{stage_idx}:list:" + ",".join(f"{k:016x}" for k in drop)
        return drop, keep, spec
    mask = 1 << best_bit
    val = mask if best_val else 0
    drop = [k for k in candidates if (k & mask) == val]
    keep = [k for k in candidates if (k & mask) != val]
    spec = f"{stage_idx}:{mask:x}:{val:x}"
    return drop, keep, spec


def bisect_shaders(
    candidates: Sequence[int],
    stage_idx: int,
    test_drop_fn: Callable[[str, Sequence[int], int], bool],
    on_step: Optional[Callable[[int, Sequence[int], Sequence[int], str, bool], None]] = None,
) -> Optional[int]:
    """Run binary search over candidates.

    test_drop_fn(bisect_spec, dropped_keys, step_idx) returns True when dropping that subset
    removes the graphical bug (meaning the culprit is inside dropped_keys).
    """
    cur = sorted(set(candidates))
    if not cur:
        return None
    step = 0
    while len(cur) > 1:
        step += 1
        drop, keep, spec = choose_split(cur, stage_idx)
        bug_gone = test_drop_fn(spec, drop, step)
        if on_step:
            on_step(step, drop, keep, spec, bug_gone)
        cur = drop if bug_gone else keep
    return cur[0]


# ---------- nxctl.sh Wrapper ----------
class NxCtl:
    def __init__(self, script: Path, settle_s: float = 0.25):
        self.script = script
        self.settle_s = settle_s

    def _run(self, *args: str) -> str:
        res = subprocess.run([str(self.script), *args], capture_output=True, text=True)
        if res.returncode != 0:
            raise RuntimeError(f"nxctl {' '.join(args)} failed: {res.stderr.strip() or res.stdout.strip()}")
        return res.stdout

    def set_bisect(self, value: str) -> None:
        self._run("env", f"DM_VK_BISECT={value}")
        if self.settle_s > 0:
            time.sleep(self.settle_s)

    def screenshot(self, out_path: Path) -> Path:
        self._run("screenshot", str(out_path))
        return out_path

    def passdump(self, out_dir: Path) -> Path:
        self._run("passdump", str(out_dir))
        return out_dir


def aggregate_scores(scores: Sequence[float], agg: str) -> float:
    if not scores:
        return 0.0
    if agg == "max":
        return max(scores)
    if agg == "min":
        return min(scores)
    s = sorted(scores)
    mid = len(s) // 2
    return s[mid] if (len(s) % 2 == 1) else 0.5 * (s[mid - 1] + s[mid])


def parse_color(spec: str) -> Tuple[int, int, int]:
    parts = [int(p.strip()) for p in spec.split(",")]
    if len(parts) != 3:
        raise ValueError("--color must be r,g,b")
    return (parts[0], parts[1], parts[2])


def main(argv: Optional[Iterable[str]] = None) -> int:
    ap = argparse.ArgumentParser(description="Live shader auto-bisect using DM_VK_BISECT and nxctl.sh")
    ap.add_argument("--stage", choices=sorted(STAGE_MAP), default="fs", help="shader stage to bisect (default: fs)")
    ap.add_argument("--passdump", type=Path, help="existing passdump dir or passes_detail.json (else runs nxctl.sh passdump)")
    ap.add_argument("--keys", help="comma-separated hex shader keys (overrides --passdump)")
    ap.add_argument("--roi", help="region of interest x0,y0,x1,y1 (default: full image)")
    ap.add_argument("--mode", choices=("auto-diff", "auto-color", "interactive"), default="interactive")
    ap.add_argument("--threshold", type=float, default=8.0, help="mean abs RGB diff threshold for auto-diff (default: 8.0)")
    ap.add_argument("--color", default="255,0,255", help="target r,g,b artifact color for auto-color (default: 255,0,255)")
    ap.add_argument("--color-drop", type=float, default=0.5, help="fraction reduction required for auto-color (default: 0.5)")
    ap.add_argument("--frames", type=int, default=1, help="burst screenshots per step to handle flickering bugs (default: 1)")
    ap.add_argument("--agg", choices=("auto", "max", "median", "min"), default="auto", help="metric aggregation across --frames (default: max for auto-color, median for auto-diff)")
    ap.add_argument("--settle", type=float, default=0.25, help="seconds to wait after setting DM_VK_BISECT (default: 0.25)")
    ap.add_argument("--nxctl", type=Path, default=Path(__file__).with_name("nxctl.sh"))
    ap.add_argument("--out", type=Path, help="directory to store step screenshots (default: temp dir)")
    args = ap.parse_args(list(argv) if argv is not None else None)

    stage_idx = STAGE_MAP[args.stage]
    out_dir = args.out or Path(tempfile.mkdtemp(prefix="nxbisect-"))
    out_dir.mkdir(parents=True, exist_ok=True)
    ctl = NxCtl(args.nxctl, settle_s=args.settle)

    if args.keys:
        candidates = sorted({int(k.strip(), 16) for k in args.keys.split(",") if k.strip()})
    else:
        pd_path = args.passdump or ctl.passdump(out_dir / "passdump")
        candidates = load_candidates_from_passdump(pd_path, args.stage)

    if not candidates:
        print(f"nxbisect: no active {args.stage} shaders found", file=sys.stderr)
        return 1
    print(f"nxbisect: {len(candidates)} candidate {args.stage} shader(s); output -> {out_dir}")

    nframes = max(1, args.frames)
    agg = args.agg if args.agg != "auto" else ("max" if args.mode == "auto-color" else "median")
    base_path = ctl.screenshot(out_dir / "baseline.png")
    base_img = read_png_rgb(base_path)
    roi = parse_roi(args.roi, base_img[0], base_img[1])
    target_rgb = parse_color(args.color)
    base_color = roi_color_fraction(base_img, roi, target_rgb) if args.mode == "auto-color" else 0.0
    if args.mode == "auto-color" and nframes > 1:
        bscores = [base_color]
        for fi in range(1, nframes):
            bscores.append(roi_color_fraction(read_png_rgb(ctl.screenshot(out_dir / f"baseline_f{fi}.png")), roi, target_rgb))
        base_color = aggregate_scores(bscores, agg)

    def eval_step(spec: str, dropped: Sequence[int], step: int) -> bool:
        ctl.set_bisect(spec)
        paths = []
        for fi in range(nframes):
            suffix = f"_f{fi}" if nframes > 1 else ""
            paths.append(ctl.screenshot(out_dir / f"step_{step:02d}{suffix}.png"))
        if args.mode == "auto-diff":
            scores = [roi_mean_abs_diff(base_img, read_png_rgb(p), roi) for p in paths]
            diff = aggregate_scores(scores, agg)
            gone = diff >= args.threshold
            print(f"  step {step:02d}: drop {len(dropped)} ({spec[:40]}...) -> diff={diff:.2f} ({agg} of {nframes}) {'[GONE]' if gone else '[STILL]'}")
            return gone
        if args.mode == "auto-color":
            scores = [roi_color_fraction(read_png_rgb(p), roi, target_rgb) for p in paths]
            frac = aggregate_scores(scores, agg)
            gone = base_color > 0.0 and frac <= base_color * (1.0 - args.color_drop)
            print(f"  step {step:02d}: drop {len(dropped)} ({spec[:40]}...) -> color={frac:.3f} ({agg} of {nframes}, base {base_color:.3f}) {'[GONE]' if gone else '[STILL]'}")
            return gone
        print(f"  step {step:02d}: drop {len(dropped)} shaders ({spec}) -> {', '.join(str(p) for p in paths)}")
        ans = input("  Did the bug disappear? [y/N]: ").strip().lower()
        return ans in ("y", "yes")

    try:
        culprit = bisect_shaders(candidates, stage_idx, eval_step)
    finally:
        try:
            ctl.set_bisect("")
        except Exception as exc:
            print(f"warning: failed to clear DM_VK_BISECT: {exc}", file=sys.stderr)

    if culprit is None:
        print("nxbisect: no culprit found", file=sys.stderr)
        return 1
    print(f"CULPRIT ({args.stage}): {culprit:016x}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
