#!/usr/bin/env python3
"""Inspect raw vs post-patch SPIR-V modules dumped by DM_VK_SPV_DUMP (Milestone 3).

Examples:
  python3 dm/tools/spv_inspect.py /path/to/spv_dump --key abcd1234abcd1234
  python3 dm/tools/spv_inspect.py /tmp/spv_dump --pull --pkg dev.nxnative.android
"""
from __future__ import annotations

import argparse
import difflib
import shutil
import struct
import subprocess
import sys
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Tuple


def spv_header_summary(path: Path) -> Dict[str, object]:
    data = path.read_bytes()
    if len(data) < 20:
        return {"ok": False, "error": f"too small ({len(data)} bytes)"}
    magic, ver, gen, bound, schema = struct.unpack("<IIIII", data[:20])
    if magic != 0x07230203:
        return {"ok": False, "error": f"bad magic 0x{magic:08x}"}
    return {
        "ok": True,
        "bytes": len(data),
        "words": len(data) // 4,
        "version": f"{(ver >> 16) & 0xFF}.{(ver >> 8) & 0xFF}",
        "generator": f"0x{gen:08x}",
        "id_bound": bound,
        "schema": schema,
    }


def run_tool(tool: str, args: List[str]) -> Tuple[int, str]:
    res = subprocess.run([tool, *args], capture_output=True, text=True)
    return res.returncode, (res.stdout + res.stderr)


def inspect_pair(raw: Optional[Path], patched: Optional[Path]) -> str:
    lines: List[str] = []
    has_val = shutil.which("spirv-val") is not None
    has_dis = shutil.which("spirv-dis") is not None

    for label, p in (("raw", raw), ("patched", patched)):
        if p is None:
            continue
        hdr = spv_header_summary(p)
        if not hdr["ok"]:
            lines.append(f"[{label}] {p.name}: INVALID ({hdr['error']})")
            continue
        lines.append(f"[{label}] {p.name}: {hdr['words']} words ({hdr['bytes']} bytes), SPIR-V {hdr['version']}, bound={hdr['id_bound']}")
        if has_val:
            rc, out = run_tool("spirv-val", ["--target-env", "vulkan1.3", str(p)])
            lines.append(f"  spirv-val: {'OK' if rc == 0 else 'FAIL'}")
            if rc != 0:
                lines.extend("    " + ln for ln in out.strip().splitlines()[:12])

    if raw and patched and has_dis:
        rc1, dis1 = run_tool("spirv-dis", [str(raw)])
        rc2, dis2 = run_tool("spirv-dis", [str(patched)])
        if rc1 == 0 and rc2 == 0:
            diff = list(
                difflib.unified_diff(
                    dis1.splitlines(),
                    dis2.splitlines(),
                    fromfile=raw.name,
                    tofile=patched.name,
                    lineterm="",
                )
            )
            if diff:
                lines.append(f"--- diff ({len(diff)} lines) ---")
                lines.extend(diff[:200])
                if len(diff) > 200:
                    lines.append(f"... ({len(diff) - 200} more lines truncated)")
            else:
                lines.append("diff: identical disassembly")
    elif raw and patched and not has_dis:
        lines.append("(spirv-dis not installed: showing header summary only)")
    return "\n".join(lines)


def find_pairs(dump_dir: Path, key_filter: Optional[str] = None) -> List[Tuple[str, Optional[Path], Optional[Path]]]:
    groups: Dict[str, List[Optional[Path]]] = {}
    for p in sorted(dump_dir.glob("*.spv")):
        name = p.name
        if key_filter and not name.lower().startswith(key_filter.lower()):
            continue
        if name.endswith("_raw.spv"):
            base = name[: -len("_raw.spv")]
            groups.setdefault(base, [None, None])[0] = p
        elif "_patched" in name:
            base = name.split("_patched")[0]
            groups.setdefault(base, [None, None])[1] = p
    return [(k, v[0], v[1]) for k, v in sorted(groups.items())]


def pull_from_device(dest: Path, pkg: str, serial: Optional[str]) -> None:
    adb = ["adb"] + (["-s", serial] if serial else [])
    remote = f"/sdcard/Android/data/{pkg}/files/temp/spv_dump"
    dest.mkdir(parents=True, exist_ok=True)
    res = subprocess.run([*adb, "pull", f"{remote}/.", str(dest)], capture_output=True, text=True)
    if res.returncode != 0:
        raise RuntimeError(res.stderr.strip() or res.stdout.strip() or "adb pull failed")


def main(argv: Optional[Iterable[str]] = None) -> int:
    ap = argparse.ArgumentParser(description="Inspect raw vs post-patch SPIR-V dumps from DM_VK_SPV_DUMP")
    ap.add_argument("dir", type=Path, help="local spv_dump folder")
    ap.add_argument("--key", help="filter by shader key prefix (hex)")
    ap.add_argument("--pull", action="store_true", help="adb pull spv_dump from device first")
    ap.add_argument("--pkg", default="dev.nxnative.android", help="Android package name for --pull")
    ap.add_argument("--serial", help="adb device serial for --pull")
    args = ap.parse_args(list(argv) if argv is not None else None)

    if args.pull:
        pull_from_device(args.dir, args.pkg, args.serial)

    pairs = find_pairs(args.dir, args.key)
    if not pairs:
        print(f"spv_inspect: no matching .spv files in {args.dir}", file=sys.stderr)
        return 1
    for base, raw, patched in pairs:
        print(f"=== {base} ===")
        print(inspect_pair(raw, patched))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
