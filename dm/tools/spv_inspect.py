#!/usr/bin/env python3
"""Inspect raw vs post-patch SPIR-V modules dumped by DM_VK_SPV_DUMP or extracted from dmsh_vk.lib (Milestone 3).

Examples:
  python3 dm/tools/spv_inspect.py /path/to/spv_dump --key abcd1234abcd1234
  python3 dm/tools/spv_inspect.py /tmp/spv_dump --pull --pkg dev.nxnative.android.exp --title 01002C9022770000
  python3 dm/tools/spv_inspect.py /tmp/spv_out --shlib /path/to/dmsh_vk.lib --key e356305a9fe7e4de --dis
  python3 dm/tools/spv_inspect.py /tmp/spv_out --device-shlib --pkg dev.nxnative.android.exp --title 01002C9022770000 --key e356305a9fe7e4de --dis
"""
from __future__ import annotations

import argparse
import difflib
import shutil
import struct
import subprocess
import sys
from pathlib import Path
from typing import Callable, Dict, Iterable, List, Optional, Tuple

MSVK_MAGIC = 0x4B56534D
MSVK_VERSION = 1
MSVK_HEADER_SIZE = 128
MSVK_ENTRY_SIZE = 64
MSVK_BIND_SIZE = 24
MSVK_MOD_SIZE = 16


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


def _decompress_zstd(data: bytes) -> bytes:
    if shutil.which("zstd"):
        res = subprocess.run(["zstd", "-dc"], input=data, capture_output=True)
        if res.returncode != 0:
            raise RuntimeError(res.stderr.decode("utf-8", "replace").strip() or "zstd decompression failed")
        return res.stdout
    try:
        import zstandard  # type: ignore
    except ImportError as exc:
        raise RuntimeError("zstd CLI or python 'zstandard' package required to decompress MSVK module") from exc
    return zstandard.ZstdDecompressor().decompress(data)


def _parse_key_filters(key_arg: Optional[str]) -> List[str]:
    if not key_arg:
        return []
    return [k.strip().lower().removeprefix("0x") for k in key_arg.split(",") if k.strip()]


def extract_from_shlib_reader(
    read_range: Callable[[int, int], bytes],
    out_dir: Path,
    key_filters: List[str],
) -> List[Dict[str, object]]:
    """Extract matching shader modules from an MSVK dmsh_vk.lib using a range reader."""
    if not key_filters:
        raise ValueError("--key is required when extracting from dmsh_vk.lib")
    hdr = read_range(0, MSVK_HEADER_SIZE)
    if len(hdr) < MSVK_HEADER_SIZE:
        raise RuntimeError(f"short MSVK header ({len(hdr)} bytes)")
    magic, ver = struct.unpack_from("<II", hdr, 0)
    if magic != MSVK_MAGIC or ver != MSVK_VERSION:
        raise RuntimeError(f"invalid MSVK header (magic=0x{magic:08x}, version={ver})")
    entry_count, entry_off, bind_count, bind_off, mod_count, mod_off = struct.unpack_from("<IIIIII", hdr, 72)
    blob_off, _blob_size = struct.unpack_from("<QQ", hdr, 96)
    tbl = read_range(0, blob_off)
    if len(tbl) < blob_off:
        raise RuntimeError(f"short MSVK tables ({len(tbl)} < {blob_off} bytes)")

    out_dir.mkdir(parents=True, exist_ok=True)
    extracted: List[Dict[str, object]] = []
    for i in range(entry_count):
        eo = entry_off + i * MSVK_ENTRY_SIZE
        key, _vin = struct.unpack_from("<QQ", tbl, eo)
        key_hex = f"{key:016x}"
        if not any(key_hex.startswith(f) for f in key_filters):
            continue
        stage, mc, flags, mod_idx, bind_idx = struct.unpack_from("<BBHII", tbl, eo + 16)
        bc = struct.unpack_from("<H", tbl, eo + 28)[0]
        mod_paths: List[Path] = []
        for j in range(mc):
            mo = mod_off + (mod_idx + j) * MSVK_MOD_SIZE
            moff, msize, mstored, variant, codec, off_hi = struct.unpack_from("<IIIBBH", tbl, mo)
            boff = blob_off + ((off_hi << 32) | moff)
            raw = read_range(boff, mstored)
            if len(raw) != mstored:
                raise RuntimeError(f"short module read for {key_hex} v{variant} ({len(raw)} != {mstored})")
            if codec == 1:
                raw = _decompress_zstd(raw)
            elif codec != 0:
                raise RuntimeError(f"unsupported MSVK codec {codec} for {key_hex} v{variant}")
            if len(raw) != msize:
                raise RuntimeError(f"decompressed size mismatch for {key_hex} v{variant} ({len(raw)} != {msize})")
            out_path = out_dir / f"{key_hex}_s{stage}_v{variant}_raw.spv"
            out_path.write_bytes(raw)
            mod_paths.append(out_path)
        extracted.append(
            {
                "key": key_hex,
                "stage": stage,
                "flags": flags,
                "bind_count": bc,
                "mod_count": mc,
                "files": mod_paths,
            }
        )
    return extracted


def extract_from_shlib(shlib_path: Path, out_dir: Path, key_arg: Optional[str]) -> List[Dict[str, object]]:
    filters = _parse_key_filters(key_arg)
    with shlib_path.open("rb") as f:
        def _read(off: int, n: int) -> bytes:
            f.seek(off)
            return f.read(n)
        return extract_from_shlib_reader(_read, out_dir, filters)


def extract_from_device_shlib(
    out_dir: Path,
    pkg: str,
    title_id: str,
    serial: Optional[str],
    key_arg: Optional[str],
) -> List[Dict[str, object]]:
    filters = _parse_key_filters(key_arg)
    adb = ["adb"] + (["-s", serial] if serial else [])
    find_cmd = (
        f"ls -t /sdcard/Android/data/{pkg}/files/packs/{title_id}/shaders/v-*/dmsh_vk.lib "
        f"2>/dev/null | head -1"
    )
    res = subprocess.run([*adb, "shell", find_cmd], capture_output=True, text=True)
    remote = res.stdout.strip().replace("\r", "")
    if res.returncode != 0 or not remote:
        raise RuntimeError(f"dmsh_vk.lib not found on device for {pkg} / {title_id}")

    def _read_adb(off: int, n: int) -> bytes:
        b0 = (off // 4096) * 4096
        cnt = ((off + n - b0) + 4095) // 4096
        raw = subprocess.check_output(
            [*adb, "exec-out", f"dd if='{remote}' bs=4096 skip={b0 // 4096} count={cnt} 2>/dev/null"]
        )
        return raw[off - b0 : off - b0 + n]

    return extract_from_shlib_reader(_read_adb, out_dir, filters)


def inspect_pair(raw: Optional[Path], patched: Optional[Path], show_dis: bool = False) -> str:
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
    elif show_dis and (raw or patched):
        target = patched or raw
        if has_dis and target is not None:
            rc, dis = run_tool("spirv-dis", [str(target)])
            if rc == 0:
                lines.append(f"--- spirv-dis ({target.name}) ---")
                lines.extend(dis.splitlines())
            else:
                lines.append(f"spirv-dis failed: {dis.strip()}")
        else:
            lines.append("(spirv-dis not installed)")
    return "\n".join(lines)


def find_pairs(dump_dir: Path, key_filter: Optional[str] = None) -> List[Tuple[str, Optional[Path], Optional[Path]]]:
    filters = _parse_key_filters(key_filter)
    groups: Dict[str, List[Optional[Path]]] = {}
    for p in sorted(dump_dir.glob("*.spv")):
        name = p.name
        if filters and not any(name.lower().startswith(f) for f in filters):
            continue
        if name.endswith("_raw.spv"):
            base = name[: -len("_raw.spv")]
            groups.setdefault(base, [None, None])[0] = p
        elif "_patched" in name:
            base = name.split("_patched")[0]
            groups.setdefault(base, [None, None])[1] = p
    return [(k, v[0], v[1]) for k, v in sorted(groups.items())]


def pull_from_device(dest: Path, pkg: str, serial: Optional[str], title: Optional[str] = None) -> None:
    adb = ["adb"] + (["-s", serial] if serial else [])
    if title:
        remote = f"/sdcard/Android/data/{pkg}/files/temp/{title}/spv_dump"
    else:
        probe = (
            f"ls -td /sdcard/Android/data/{pkg}/files/temp/*/spv_dump "
            f"/sdcard/Android/data/{pkg}/files/temp/spv_dump 2>/dev/null | head -1"
        )
        res = subprocess.run([*adb, "shell", probe], capture_output=True, text=True)
        remote = res.stdout.strip().replace("\r", "") or f"/sdcard/Android/data/{pkg}/files/temp/spv_dump"
    dest.mkdir(parents=True, exist_ok=True)
    res = subprocess.run([*adb, "pull", f"{remote}/.", str(dest)], capture_output=True, text=True)
    if res.returncode != 0:
        raise RuntimeError(res.stderr.strip() or res.stdout.strip() or "adb pull failed")


def main(argv: Optional[Iterable[str]] = None) -> int:
    ap = argparse.ArgumentParser(description="Inspect raw vs post-patch SPIR-V dumps from DM_VK_SPV_DUMP or dmsh_vk.lib")
    ap.add_argument("dir", type=Path, help="local spv_dump folder")
    ap.add_argument("--key", help="filter by comma-separated shader key prefixes (hex)")
    ap.add_argument("--pull", action="store_true", help="adb pull spv_dump from device first")
    ap.add_argument("--shlib", type=Path, help="extract --key shaders from a local dmsh_vk.lib into dir first")
    ap.add_argument("--device-shlib", action="store_true", help="range-read --key shaders from device dmsh_vk.lib via adb")
    ap.add_argument("--title", help="title ID (for --pull or --device-shlib, e.g. 01002C9022770000)")
    ap.add_argument("--pkg", default="dev.nxnative.android", help="Android package name for --pull / --device-shlib")
    ap.add_argument("--serial", help="adb device serial for --pull / --device-shlib")
    ap.add_argument("--dis", action="store_true", help="print spirv-dis output for single-file modules")
    args = ap.parse_args(list(argv) if argv is not None else None)

    if args.shlib:
        meta = extract_from_shlib(args.shlib, args.dir, args.key)
        for m in meta:
            print(f"[shlib] key={m['key']} stage={m['stage']} flags={m['flags']:#x} binds={m['bind_count']} mods={m['mod_count']}")
    elif args.device_shlib:
        if not args.title:
            ap.error("--device-shlib requires --title <TITLE_ID>")
        meta = extract_from_device_shlib(args.dir, args.pkg, args.title, args.serial, args.key)
        for m in meta:
            print(f"[shlib] key={m['key']} stage={m['stage']} flags={m['flags']:#x} binds={m['bind_count']} mods={m['mod_count']}")
    elif args.pull:
        pull_from_device(args.dir, args.pkg, args.serial, args.title)

    pairs = find_pairs(args.dir, args.key)
    if not pairs:
        print(f"spv_inspect: no matching .spv files in {args.dir}", file=sys.stderr)
        return 1
    for base, raw, patched in pairs:
        print(f"=== {base} ===")
        print(inspect_pair(raw, patched, show_dis=args.dis))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
