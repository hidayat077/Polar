#!/usr/bin/env python3
"""Simulate and audit the Android APK's on-device shader preparation pipeline on Linux.

Reproduces the real divergences between desktop scripts/pack_android.py and the APK's
PackService.java + dmsh_xlate_android.csproj without modifying vk_android_build.py,
dmsh_chain.h, or CI packer caches:
  - DMSH_VK_REQUIRE_ALL=1 completeness gate against the profile's vk_delta.tsv ("-" rows)
  - .NET 10 NativeAOT translator (host linux-x64 libdmsh_xlate.so built from the exact
    dmsh_xlate_android.csproj, Entry.cs, and Sha256.cs; cached outside the repo by xlate_tree.sha())
  - In-process ctypes XlateLib (dmsh_xlate_main) and SpirvValLib (libSPIRV-Tools-shared.so)
  - Python sub-interpreters (DMSH_VK_PROCS) and concurrent translator calls (DMSH_VK_XLATE_J=2)
  - Optional split check mirroring PackService: J=1, DM_SPLIT_TARGETED=1, DM_SPLIT_SELECTED=1,
    DM_SPLIT_RESUME, and strict ShaderLibs.sameMap / absentOptional parity

Modes (default: audit):
  audit      <1s check on an existing android-shaders/ folder (no re-translation)
  aot-check  build/verify host linux-x64 NativeAOT libdmsh_xlate.so (no game dump needed)
  smoke      run vk_android_build.py in APK mode on a smart representative key subset
  full       run vk_android_build.py in APK mode on all keys (or shader_seen.tsv), optional --split

Usage:
  python3 scripts/test_ondevice_shaders.py --game <TITLE_ID> <android-shaders-or-work-dir>
  python3 scripts/test_ondevice_shaders.py --mode smoke --game <TITLE_ID> <android-shaders-or-work-dir>
  python3 scripts/test_ondevice_shaders.py --mode full --game <TITLE_ID> --split --dump <game.nup>
  python3 scripts/test_ondevice_shaders.py --mode aot-check
"""
import argparse
import ctypes
import ctypes.util
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
GFX_TOOLS = REPO / 'dm/gfx/tools'
GAMES_DIR = REPO / 'dm/games'
VK_BUILD = GFX_TOOLS / 'vk_android_build.py'
SPLIT_TOOL = GFX_TOOLS / 'shader_split.py'
XLATE_ANDROID_DIR = GFX_TOOLS / 'dmsh_xlate_android'
XLATE_ANDROID_CSPROJ = XLATE_ANDROID_DIR / 'dmsh_xlate_android.csproj'
CHAIN_VK_HEADER = REPO / 'dm/gfx/nvn/dmsh_chain_vk.h'
DEFAULT_CACHE = Path.home() / '.cache/polar-ondevice-sim'

BTCD_MAGIC = b'BTCDBTCD'
CTL_MAGIC = bytes.fromhex('34127698')
CS_MAGIC = bytes.fromhex('79563412')
GFX_MAGIC = bytes.fromhex('78563412')
EMPTY_CTL_PREFIX = b'DMEMPTY'  # matches shader_split.py EMPTY_RECORD marker if ever present
RES_MAGIC = b'DMVKRES1'
LIST_SEP = '\x1f'

if str(GFX_TOOLS) not in sys.path:
    sys.path.insert(0, str(GFX_TOOLS))


def vk_chain():
    m = re.search(r'#define DMSH_VK_CHAIN "([0-9a-f]+)"', CHAIN_VK_HEADER.read_text(encoding='utf-8'))
    if not m:
        raise RuntimeError(f'{CHAIN_VK_HEADER} has no DMSH_VK_CHAIN')
    return m.group(1)


def table_rows(path):
    """Non-comment lines of a TSV table, matching ShaderLibs.tableRows / pack_android.table_lines."""
    with open(path, encoding='utf-8') as f:
        return [line for line in f.read().splitlines() if not line.startswith('#')]


def map_keys(path):
    """Keys (column 4) of a shader_map.tsv package rows."""
    keys = set()
    with open(path, encoding='utf-8') as f:
        for line in f:
            cols = line.rstrip('\n').split('\t')
            if len(cols) > 4 and cols[0].endswith('.bin'):
                keys.add(cols[3])
    return keys


def read_map_entries(path):
    """List of (pkg, index, stage, key, source) rows from shader_map.tsv."""
    out = []
    with open(path, encoding='utf-8') as f:
        for line in f:
            cols = line.rstrip('\n').split('\t')
            if len(cols) > 4 and cols[0].endswith('.bin'):
                out.append((cols[0], int(cols[1]), cols[2], cols[3], cols[4]))
    return out


def same_map(profile_map, split_map):
    """Mirror of ShaderLibs.sameMap: identical non-comment rows in identical order."""
    return table_rows(profile_map) == table_rows(split_map)


def shader_versions(game_dir):
    tsv = Path(game_dir) / 'game.tsv'
    if not tsv.is_file():
        return []
    out = []
    for line in tsv.read_text(encoding='utf-8').splitlines():
        cols = line.split('\t', 1)
        if len(cols) == 2 and cols[0].strip() == 'shader_versions':
            out.extend(v for v in cols[1].strip().split() if re.fullmatch(r'v[0-9]+', v))
    return out


def other_version_keys(game_dir, version):
    if version is None:
        return set()
    listed = shader_versions(game_dir)
    if f'v{version}' not in listed:
        return set()
    others = [v for v in listed if v != f'v{version}']
    mp = Path(game_dir) / 'shader_map.tsv'
    if not others or not mp.is_file():
        return set()
    keys = set()
    with open(mp, encoding='utf-8') as f:
        for line in f:
            cols = line.rstrip('\n').split('\t')
            if len(cols) <= 4 or not cols[0].endswith('.bin'):
                continue
            src = cols[4]
            if any(src.startswith(f'/{v}/') or ((i := src.find(f'@{v}')) >= 0 and not src[i + len(v) + 1:i + len(v) + 2].isdigit()) for v in others):
                keys.add(cols[3])
    return keys


def optional_keys(game_dir):
    f = Path(game_dir) / 'shader_optional.tsv'
    if not f.is_file():
        return set()
    keys = set()
    for line in f.read_text(encoding='utf-8').splitlines():
        s = line.strip()
        if not s or s.startswith('#'):
            continue
        k = s.split('\t', 1)[0].strip()
        if re.fullmatch(r'[0-9a-f]{16}', k):
            keys.add(k)
    return keys


def absent_optional(game_dir, split_map, version=None):
    """Mirror of ShaderLibs.absentOptional: sorted missing keys when all are optional/other-version, else None."""
    game_dir = Path(game_dir)
    prof_map = game_dir / 'shader_map.tsv'
    want = map_keys(prof_map)
    have = map_keys(split_map)
    if have - want:
        return None
    missing = sorted(want - have)
    if not missing:
        return None
    allowed = optional_keys(game_dir) | other_version_keys(game_dir, version)
    return missing if set(missing) <= allowed else None


def selection_keys(game_dir):
    """Mirror of ShaderLibs.selection: sorted selected keys from shader_seen.tsv present in shader_map.tsv, or None."""
    game_dir = Path(game_dir)
    seen = game_dir / 'shader_seen.tsv'
    mp = game_dir / 'shader_map.tsv'
    if not seen.is_file() or not mp.is_file():
        return None
    mkeys = map_keys(mp)
    keys = set()
    for line in seen.read_text(encoding='utf-8').splitlines():
        if len(line) >= 16 and re.fullmatch(r'[0-9a-f]{16}', line[:16]) and line[:16] in mkeys:
            keys.add(line[:16])
    return sorted(keys)


def load_delta_manifest(game_dir):
    """Load vk_delta.tsv using vk_android_delta.parse_manifest, returning dict or None."""
    path = Path(game_dir) / 'vk_delta.tsv'
    if not path.is_file():
        return None
    import vk_android_delta
    return vk_android_delta.parse_manifest(path.read_text(encoding='utf-8'))


def excused_failures(game_dir, failed_keys, version=None):
    """Keys among failed_keys that vk_delta.tsv excuses as '-' for the current chain version."""
    manifest = load_delta_manifest(game_dir)
    if not manifest:
        return set(), manifest
    cur_v = version or vk_chain()
    if manifest.get('version') != cur_v:
        return set(), manifest
    import vk_android_delta
    return vk_android_delta.not_built_there(manifest, failed_keys), manifest


def load_build_results(lib_dir):
    """Read results list [{key, st, err}] from _vk_build.json, falling back to results/*.r."""
    lib_dir = Path(lib_dir)
    summary = lib_dir / '_vk_build.json'
    if summary.is_file():
        return json.loads(summary.read_text(encoding='utf-8'))
    res_dir = lib_dir / 'results'
    if not res_dir.is_dir():
        return None
    out = []
    for p in sorted(res_dir.glob('*.r')):
        data = p.read_bytes()
        if len(data) < 12 or data[:8] != RES_MAGIC:
            out.append({'key': p.stem, 'st': 'corrupt result', 'err': f'bad header in {p.name}'})
            continue
        hlen = struct.unpack_from('<I', data, 8)[0]
        if 12 + hlen > len(data):
            out.append({'key': p.stem, 'st': 'corrupt result', 'err': f'truncated header in {p.name}'})
            continue
        try:
            head = json.loads(data[12:12 + hlen].decode('utf-8'))
            out.append({'key': head.get('key', p.stem), 'st': head.get('st', 'unknown'), 'err': head.get('err', '')})
        except (UnicodeDecodeError, json.JSONDecodeError) as e:
            out.append({'key': p.stem, 'st': 'corrupt result', 'err': str(e)})
    return out


def resolve_dirs(path, game_id):
    """Accept either an android-shaders/ dir or a <TITLE>-work/ dir containing android-shaders/."""
    p = Path(path).resolve()
    if (p / 'android-shaders').is_dir():
        return p / 'android-shaders'
    return p


def scan_pkg_records(pkg_dir, game_dir=None):
    """Scan pkg/*.bin for structural issues and return (issues, meta).

    issues: list of dicts {pkg, index, key, kind, detail}
    meta:   dict key -> {'pkg', 'index', 'stage', 'code_len', 'magic', 'empty'}
    """
    pkg_dir = Path(pkg_dir)
    issues = []
    meta = {}
    loc_to_entry = {}
    if game_dir and (Path(game_dir) / 'shader_map.tsv').is_file():
        for pkg, idx, stage, key, _src in read_map_entries(Path(game_dir) / 'shader_map.tsv'):
            loc_to_entry[(pkg, idx)] = (stage, key)
    if not pkg_dir.is_dir():
        return [{'pkg': str(pkg_dir), 'index': -1, 'key': '', 'kind': 'missing_pkg', 'detail': 'pkg directory not found'}], meta

    for bin_path in sorted(pkg_dir.glob('*.bin')):
        name = bin_path.name
        data = bin_path.read_bytes()
        if not data:
            continue
        if not data.startswith(BTCD_MAGIC):
            issues.append({'pkg': name, 'index': 0, 'key': '', 'kind': 'bad_magic', 'detail': f'file does not start with {BTCD_MAGIC!r}'})
            continue
        offs = [m.start() for m in re.finditer(re.escape(BTCD_MAGIC), data)] + [len(data)]
        is_cs = name.startswith('cs_')
        is_gfx = name.startswith(('vs_', 'ps_', 'gs_', 'hs_', 'ds_'))
        for idx in range(len(offs) - 1):
            rec = data[offs[idx]:offs[idx + 1]]
            stage, key = loc_to_entry.get((name, idx), (name[:2], ''))
            if len(rec) < 0x38:
                issues.append({'pkg': name, 'index': idx, 'key': key, 'kind': 'truncated_record', 'detail': f'record length {len(rec)} < 0x38'})
                continue
            ctl_len, code_len = struct.unpack_from('<II', rec, 0x28)
            if ctl_len == 0 and code_len == 0:
                if key:
                    meta[key] = {'pkg': name, 'index': idx, 'stage': stage, 'code_len': 0, 'magic': b'', 'empty': True}
                continue
            if 0x38 + code_len + ctl_len > len(rec):
                issues.append({
                    'pkg': name, 'index': idx, 'key': key, 'kind': 'size_mismatch',
                    'detail': f'0x38 + code({code_len:#x}) + ctl({ctl_len:#x}) > record({len(rec):#x})',
                })
                continue
            code = rec[0x38:0x38 + code_len]
            magic = code[:4]
            if key:
                meta[key] = {'pkg': name, 'index': idx, 'stage': stage, 'code_len': code_len, 'magic': magic, 'empty': False}
            if is_cs and magic != CS_MAGIC:
                shifted = code.find(CS_MAGIC)
                if shifted > 0:
                    issues.append({
                        'pkg': name, 'index': idx, 'key': key, 'kind': 'shifted_cs_magic',
                        'detail': f'code[:4]={magic.hex()} (expected {CS_MAGIC.hex()}); CS_MAGIC found at +{shifted:#x}',
                    })
                elif magic == GFX_MAGIC:
                    issues.append({
                        'pkg': name, 'index': idx, 'key': key, 'kind': 'wrong_magic',
                        'detail': f'compute record starts with GFX_MAGIC ({magic.hex()})',
                    })
            elif is_gfx and magic != GFX_MAGIC:
                # NVN2 Ampere graphics shaders have an 0x80-byte SPH and no GFX_MAGIC; detect only shifted GFX_MAGIC or missing CTL_MAGIC
                ctl = rec[0x38 + code_len:0x38 + code_len + ctl_len]
                is_nvn2 = len(ctl) >= 0x48 and ctl[:4] == CTL_MAGIC and struct.unpack_from('<I', ctl, 0x44)[0] == code_len and ctl[0x04:0x08] != b'\x01\x00\x00\x00'
                shifted = code.find(GFX_MAGIC)
                if not is_nvn2 and shifted > 0:
                    issues.append({
                        'pkg': name, 'index': idx, 'key': key, 'kind': 'shifted_gfx_magic',
                        'detail': f'code[:4]={magic.hex()} (expected {GFX_MAGIC.hex()}); GFX_MAGIC found at +{shifted:#x}',
                    })
    return issues, meta


def audit_build(game_dir, shaders_dir, version=None):
    """Instant pre-flight audit of an existing android-shaders/ directory.

    Returns dict:
      ok: bool
      errors: list[str]
      warnings: list[str]
      unexcused_failures: list[dict]
      excused_failures: list[str]
      pkg_issues: list[dict]
      pkg_meta: dict
      chain: str
    """
    game_dir = Path(game_dir)
    shaders_dir = Path(shaders_dir)
    cur_v = vk_chain()
    lib_dir = shaders_dir / 'lib' / f'v-{cur_v}'
    pkg_dir = shaders_dir / 'pkg'
    errors = []
    warnings = []
    unexcused = []
    excused = []

    if not game_dir.is_dir():
        errors.append(f'profile directory missing: {game_dir}')
        return {'ok': False, 'errors': errors, 'warnings': warnings, 'unexcused_failures': unexcused,
                'excused_failures': excused, 'pkg_issues': [], 'pkg_meta': {}, 'chain': cur_v}

    # 1. Check shader_map.tsv parity (mirrors PackService.splitMatchesProfile)
    prof_map = game_dir / 'shader_map.tsv'
    split_map = shaders_dir / 'shader_map.tsv'
    if prof_map.is_file() and split_map.is_file():
        if not same_map(prof_map, split_map):
            opt = absent_optional(game_dir, split_map, version)
            if opt is not None:
                warnings.append(f'shader_map.tsv lacks {len(opt)} optional/other-version key(s) (allowed on APK)')
            else:
                want, have = map_keys(prof_map), map_keys(split_map)
                missing, extra = sorted(want - have), sorted(have - want)
                errors.append(
                    f'shader_map.tsv differs from profile (APK splitMatchesProfile will reject): '
                    f'{len(missing)} missing (e.g. {", ".join(missing[:3])}), {len(extra)} extra (e.g. {", ".join(extra[:3])})'
                )
    elif not split_map.is_file():
        warnings.append(f'no split shader_map.tsv at {split_map}')

    # 2. Check package records for structural / shifted-magic issues (prefer split's shader_map.tsv for accurate record keys)
    pkg_issues, pkg_meta = scan_pkg_records(pkg_dir, shaders_dir if split_map.is_file() else game_dir) if pkg_dir.is_dir() else ([], {})
    if not pkg_dir.is_dir():
        warnings.append(f'no pkg/ directory at {pkg_dir}')
    for iss in pkg_issues:
        tag = f"{iss['pkg']}[{iss['index']}]" + (f" ({iss['key']})" if iss['key'] else '')
        if iss['kind'] in ('shifted_cs_magic', 'shifted_gfx_magic', 'wrong_magic', 'bad_magic', 'truncated_record', 'size_mismatch'):
            errors.append(f"{tag}: {iss['kind']}: {iss['detail']}")
        else:
            warnings.append(f"{tag}: {iss['kind']}: {iss['detail']}")

    # 3. Check existing build results against DMSH_VK_REQUIRE_ALL=1 + vk_delta.tsv
    results = load_build_results(lib_dir) if lib_dir.is_dir() else None
    if results is None:
        warnings.append(f'no build results found at {lib_dir} (cannot verify DMSH_VK_REQUIRE_ALL=1)')
    else:
        failed = [r for r in results if r.get('st') != 'ok']
        if failed:
            exc_set, manifest = excused_failures(game_dir, [r['key'] for r in failed], cur_v)
            excused = sorted(exc_set)
            unexcused = [r for r in failed if r['key'] not in exc_set]
            if manifest and manifest.get('version') != cur_v:
                warnings.append(f'vk_delta.tsv is for v-{manifest.get("version")}, current chain is v-{cur_v} (manifest excuses ignored)')
            if excused:
                warnings.append(f'{len(excused)} failed shader(s) excused by vk_delta.tsv "-": {", ".join(excused[:5])}')
            if unexcused:
                eg = unexcused[0]
                errors.append(
                    f'DMSH_VK_REQUIRE_ALL=1 FAIL: {len(unexcused)} of {len(results)} shader(s) failed and are not excused in vk_delta.tsv '
                    f'(e.g. {eg["key"]}: {eg["st"]}: {eg.get("err", "")})'
                )

    # 4. Check inputs.tsv stamp and dmsh_vk.lib presence
    if lib_dir.is_dir():
        import dmsh_chain
        stamp = dmsh_chain.read_stamp(str(lib_dir))
        if not (lib_dir / 'dmsh_vk.lib').is_file():
            warnings.append(f'missing {lib_dir / "dmsh_vk.lib"}')
        if stamp:
            if stamp.get('game') != game_dir.name:
                errors.append(f'inputs.tsv game mismatch: got {stamp.get("game")}, expected {game_dir.name}')
            if game_dir.resolve().parent == GAMES_DIR.resolve():
                want_inputs = dmsh_chain.inputs(_load_game(game_dir.name))
                if stamp.get('inputs') != want_inputs:
                    warnings.append(f'inputs.tsv is stale: got {stamp.get("inputs")}, current profile inputs {want_inputs}')
        else:
            warnings.append(f'no inputs.tsv in {lib_dir}')

    # 5. Check shader_seen.tsv sanity
    sel = selection_keys(game_dir)
    if sel is not None and not sel:
        errors.append('shader_seen.tsv names none of the keys in shader_map.tsv (APK will abort)')

    return {
        'ok': not errors,
        'errors': errors,
        'warnings': warnings,
        'unexcused_failures': unexcused,
        'excused_failures': excused,
        'pkg_issues': pkg_issues,
        'pkg_meta': pkg_meta,
        'chain': cur_v,
    }


def _load_game(game_id):
    sys.path.insert(0, str(REPO / 'dm/games'))
    import game as game_mod
    return game_mod.load(game_id)


def select_smoke_keys(game_dir, pkg_dir=None, lib_dir=None, sample_size=200, pkg_issues=None, pkg_meta=None):
    """Select a fast, high-signal subset of shader keys for --mode smoke.

    Always includes:
      - all failed/non-'ok' keys from lib_dir (_vk_build.json / results/*.r)
      - all keys flagged in pkg_issues
      - at least one key of every stage present
      - top 5 largest shaders per stage (catches decoder/buffer edge cases like Ys X 93 KB cs)
      - compute shaders with shared memory > 0 (from shader_facts.tsv)
      - deterministic sample from remaining keys up to sample_size
    """
    game_dir = Path(game_dir)
    sel = selection_keys(game_dir)
    entries = read_map_entries(game_dir / 'shader_map.tsv')
    if sel is not None:
        sel_set = set(sel)
        entries = [e for e in entries if e[3] in sel_set]
    all_keys = {e[3] for e in entries}
    stage_of = {e[3]: e[2] for e in entries}

    if pkg_meta is None and pkg_dir and Path(pkg_dir).is_dir():
        pkg_issues, pkg_meta = scan_pkg_records(pkg_dir, game_dir)
    pkg_issues = pkg_issues or []
    pkg_meta = pkg_meta or {}

    chosen = []
    seen = set()

    def add(k):
        if k and k in all_keys and k not in seen:
            seen.add(k)
            chosen.append(k)

    # 1. All previously failed shaders
    if lib_dir and Path(lib_dir).is_dir():
        res = load_build_results(lib_dir) or []
        for r in res:
            if r.get('st') != 'ok':
                add(r.get('key', ''))

    # 2. All keys flagged in pkg scan
    for iss in pkg_issues:
        add(iss.get('key', ''))

    # 3. Top 5 largest code-size shaders per stage (also guarantees every stage is covered)
    by_stage = {}
    for k, st in stage_of.items():
        if pkg_meta.get(k, {}).get('empty'):
            continue
        by_stage.setdefault(st, []).append(k)
    for st in sorted(by_stage):
        ranked = sorted(by_stage[st], key=lambda k: (-pkg_meta.get(k, {}).get('code_len', 0), k))
        for k in ranked[:5]:
            add(k)

    # 4. Compute shaders with shared memory > 0 (up to 10)
    facts_path = game_dir / 'shader_facts.tsv'
    if facts_path.is_file():
        shared_cs = []
        for line in facts_path.read_text(encoding='utf-8').splitlines():
            if not line or line.startswith('#'):
                continue
            parts = line.split('\t', 1)
            if len(parts) != 2 or parts[0] not in all_keys:
                continue
            try:
                obj = json.loads(parts[1])
            except json.JSONDecodeError:
                continue
            if obj.get('shared', 0) > 0:
                shared_cs.append((obj.get('shared', 0), parts[0]))
        for _, k in sorted(shared_cs, reverse=True)[:10]:
            add(k)

    # 5. Deterministic spread sample across remaining keys up to sample_size
    remaining = sorted(
        (k for k in all_keys if k not in seen and not pkg_meta.get(k, {}).get('empty')),
        key=lambda k: hashlib.sha256(k.encode('ascii')).digest(),
    )
    need = max(0, sample_size - len(chosen))
    for k in remaining[:need]:
        add(k)

    return sorted(chosen)


def build_ondevice_env(game_id, xlate_lib, spirv_lib, results_dir, procs=2, xlate_j=2, batch=64, require_all=True, work_dir=None, delta_from=None):
    """Build environment dict matching PackService.java lines 601-648."""
    env = dict(os.environ)
    env.update({
        'DM_GAME': game_id,
        'XLATE': str(xlate_lib),
        'SPIRV_VAL': str(spirv_lib),
        'DMSH_VK_RESULTS': str(results_dir),
        'DMSH_VK_REQUIRE_ALL': '1' if require_all else '0',
        'DMSH_VK_PROCS': str(procs),
        'DMSH_VK_XLATE_J': str(xlate_j),
        'DMSH_VK_BATCH': str(batch),
        'J': str(max(procs, xlate_j)),
    })
    if work_dir:
        env['WORK'] = str(work_dir)
    if delta_from:
        env['DMSH_VK_DELTA_FROM'] = str(delta_from)
    return env


def find_spirv_tools_lib():
    """Find libSPIRV-Tools-shared.so and verify it exports spvValidateWithOptions."""
    cands = [
        '/usr/lib64/libSPIRV-Tools-shared.so',
        '/usr/lib/x86_64-linux-gnu/libSPIRV-Tools-shared.so',
        '/usr/lib/aarch64-linux-gnu/libSPIRV-Tools-shared.so',
        '/usr/lib/libSPIRV-Tools-shared.so',
    ]
    found = ctypes.util.find_library('SPIRV-Tools-shared')
    if found and found not in cands:
        cands.append(found)
    for p in cands:
        if os.sep in p and not os.path.exists(p):
            continue
        try:
            lib = ctypes.CDLL(p)
            if hasattr(lib, 'spvValidateWithOptions') and hasattr(lib, 'spvContextCreate'):
                return p
        except OSError:
            continue
    return None


def _host_rid():
    import platform
    m = platform.machine().lower()
    if sys.platform.startswith('linux'):
        return 'linux-arm64' if m in ('aarch64', 'arm64') else 'linux-x64'
    if sys.platform == 'darwin':
        return 'osx-arm64' if m in ('aarch64', 'arm64') else 'osx-x64'
    raise RuntimeError(f'unsupported host platform for NativeAOT simulation: {sys.platform} {m}')


def build_or_get_nativeaot_xlate(cache_dir=DEFAULT_CACHE, rebuild=False):
    """Build or reuse a host NativeAOT libdmsh_xlate.{so,dylib} compiled from dmsh_xlate_android.csproj."""
    import xlate_tree
    tree_sha = xlate_tree.sha()
    ext = '.dylib' if sys.platform == 'darwin' else '.so'
    out_dir = Path(cache_dir) / 'xlate' / tree_sha
    lib_path = out_dir / f'libdmsh_xlate{ext}'
    if not rebuild and lib_path.is_file():
        bad = xlate_tree.check_lib(str(lib_path))
        if not bad:
            return lib_path
        print(f'[sim] cached NativeAOT library failed check ({"; ".join(bad)}), rebuilding...', flush=True)

    dotnet = shutil.which('dotnet')
    if not dotnet:
        raise RuntimeError('dotnet SDK 10 not found on PATH (needed for NativeAOT libdmsh_xlate)')

    rid = _host_rid()
    obj_dir = XLATE_ANDROID_DIR / 'obj'
    obj_dir.mkdir(parents=True, exist_ok=True)
    (obj_dir / 'tree.sha').write_text(tree_sha + '\n', encoding='utf-8')
    native_dir = obj_dir / 'Release' / 'net10.0' / rid / 'native'
    shutil.rmtree(native_dir, ignore_errors=True)

    tmp_out = out_dir.with_name(f'{tree_sha}.tmp-{os.getpid()}')
    shutil.rmtree(tmp_out, ignore_errors=True)
    tmp_out.mkdir(parents=True, exist_ok=True)

    cmd = [
        dotnet, 'publish', str(XLATE_ANDROID_CSPROJ),
        '-c', 'Release',
        '-r', rid,
        '-p:NativeLib=Shared',
        '-p:OutputType=Library',
        '-p:PublishAotUsingRuntimePack=false',
        '-nologo',
        '-o', str(tmp_out),
    ]
    print(f'[sim] building host NativeAOT libdmsh_xlate{ext} ({rid}, tree {tree_sha})...', flush=True)
    t0 = time.monotonic()
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode != 0:
        shutil.rmtree(tmp_out, ignore_errors=True)
        raise RuntimeError(
            f'dotnet publish NativeAOT failed (exit {r.returncode}):\n'
            f'{r.stdout.strip()}\n{r.stderr.strip()}'
        )
    built = tmp_out / f'dmsh_xlate{ext}'
    if not built.is_file():
        shutil.rmtree(tmp_out, ignore_errors=True)
        raise RuntimeError(f'dotnet publish succeeded but {built} was not produced')
    shutil.rmtree(out_dir, ignore_errors=True)
    out_dir.parent.mkdir(parents=True, exist_ok=True)
    built.rename(tmp_out / f'libdmsh_xlate{ext}')
    os.replace(tmp_out, out_dir)
    bad = xlate_tree.check_lib(str(lib_path))
    if bad:
        raise RuntimeError(f'built NativeAOT library failed xlate_tree check: {"; ".join(bad)}')
    print(f'[sim] built {lib_path} in {time.monotonic() - t0:.1f}s (tree {tree_sha})', flush=True)
    return lib_path


def run_split_check(game_dir, dump_path, version, out_dir):
    """Simulate PackService's split step: J=1, DM_SPLIT_TARGETED=1, DM_SPLIT_SELECTED, DM_SPLIT_RESUME, sameMap."""
    sys.path.insert(0, str(REPO / 'scripts'))
    import pack_dump
    dump = Path(dump_path).resolve()
    info = pack_dump.scan(dump)
    ver = version if version is not None else info.default_version
    vdir, parts = pack_dump.version_part(dump, info, ver)
    rd, ed = parts if parts else (vdir / 'romfs', vdir / 'exefs')
    aoc = pack_dump.split_addons(dump, info, ver) if hasattr(pack_dump, 'split_addons') else ()

    split_dir = Path(out_dir) / 'split'
    scan_dir = Path(out_dir) / 'split_scan'
    shutil.rmtree(split_dir, ignore_errors=True)
    split_dir.mkdir(parents=True, exist_ok=True)
    scan_dir.mkdir(parents=True, exist_ok=True)

    sel = selection_keys(game_dir)
    env = dict(os.environ)
    env.update({
        'DM_GAME': Path(game_dir).name,
        'J': '1',
        'DM_SPLIT_RESUME': str(scan_dir),
        'DM_SPLIT_DUMP': str(dump),
        'DM_SPLIT_TARGETED': '1',
        'DM_SPLIT_SELECTED': '1' if sel is not None else '0',
    })
    argv = [
        sys.executable, str(SPLIT_TOOL),
        str(rd), str(ed / 'main'),
        str(split_dir / 'pkg'),
        str(split_dir / 'shader_map.tsv'),
        str(split_dir / 'shader_facts.tsv'),
        str(split_dir / 'shader_pairs.tsv'),
        str(split_dir / 'pso_pairs.tsv'),
    ]
    if aoc:
        argv.append(LIST_SEP.join(map(str, aoc)))
    print(f'[sim] running APK-mode split (J=1, DM_SPLIT_TARGETED=1, DM_SPLIT_SELECTED={env["DM_SPLIT_SELECTED"]})...', flush=True)
    t0 = time.monotonic()
    r = subprocess.run(argv, env=env)
    if r.returncode != 0:
        raise RuntimeError(f'shader_split.py failed with exit code {r.returncode}')
    prof_map = Path(game_dir) / 'shader_map.tsv'
    split_map = split_dir / 'shader_map.tsv'
    if prof_map.is_file() and not same_map(prof_map, split_map):
        opt = absent_optional(game_dir, split_map, ver)
        if opt is None:
            raise RuntimeError(f'APK splitMatchesProfile FAIL: {split_map} differs from {prof_map}')
        print(f'[sim] split lacks {len(opt)} optional/other-version key(s) (allowed by APK)', flush=True)
    print(f'[sim] split passed in {time.monotonic() - t0:.1f}s -> {split_dir}', flush=True)
    return split_dir, ver


def _print_audit(report):
    for w in report['warnings']:
        print(f'[WARN] {w}')
    for e in report['errors']:
        print(f'[RED] {e}')
    if report['ok']:
        print(f'[OK] audit passed (chain v-{report["chain"]})')
    else:
        print(f'[RED] audit FAILED: {len(report["errors"])} error(s) (chain v-{report["chain"]})')


def run_build_sim(args, game_dir, pkg_dir, existing_lib, xlate_lib, spirv_lib):
    sel = selection_keys(game_dir)
    if args.keys:
        keys = sorted(set(args.keys))
        label = f'{len(keys)} explicit key(s)'
    elif args.mode == 'smoke':
        issues, meta = scan_pkg_records(pkg_dir, game_dir)
        keys = select_smoke_keys(game_dir, pkg_dir=pkg_dir, lib_dir=existing_lib, sample_size=args.sample, pkg_issues=issues, pkg_meta=meta)
        label = f'{len(keys)} smart-sampled smoke key(s)'
    else:
        keys = sel or []
        label = f'{len(keys)} selected key(s)' if sel is not None else 'all shaders'

    with tempfile.TemporaryDirectory(prefix='polar-ondevice-sim-') as tmp:
        out_root = Path(args.work_dir).resolve() if args.work_dir else Path(tmp)
        out_lib = out_root / 'lib'
        results_dir = out_root / 'results'
        work_dir = out_root / 'work'
        if not args.reuse_results:
            shutil.rmtree(results_dir, ignore_errors=True)
        out_lib.mkdir(parents=True, exist_ok=True)
        results_dir.mkdir(parents=True, exist_ok=True)
        work_dir.mkdir(parents=True, exist_ok=True)

        env = build_ondevice_env(
            game_id=args.game,
            xlate_lib=xlate_lib,
            spirv_lib=spirv_lib,
            results_dir=results_dir,
            procs=args.procs,
            xlate_j=args.xlate_j,
            batch=args.batch,
            require_all=True,
            work_dir=work_dir,
        )
        cmd = [sys.executable, str(VK_BUILD), '--target', 'vulkan', str(pkg_dir), str(out_lib)] + keys
        print(
            f'[sim] running vk_android_build.py ({args.mode}, {label}, '
            f'DMSH_VK_REQUIRE_ALL=1, DMSH_VK_PROCS={args.procs}, DMSH_VK_XLATE_J={args.xlate_j})...',
            flush=True,
        )
        t0 = time.monotonic()
        r = subprocess.run(cmd, env=env)
        elapsed = time.monotonic() - t0
        if r.returncode != 0:
            print(f'[RED] on-device {args.mode} simulation FAILED (exit {r.returncode}, {elapsed:.1f}s)')
            return r.returncode
        print(f'[OK] on-device {args.mode} simulation PASSED ({label}, {elapsed:.1f}s)')
        return 0


def main(argv=None):
    ap = argparse.ArgumentParser(description='Audit and simulate the APK on-device shader preparation pipeline on Linux.')
    ap.add_argument('--mode', choices=('audit', 'aot-check', 'smoke', 'full'), default='audit',
                    help='default: audit (<1s check on existing android-shaders/)')
    ap.add_argument('--game', help='Title ID (e.g. 0100BAC01E57E000); required except for --mode aot-check')
    ap.add_argument('path', nargs='?', help='android-shaders/ or <TITLE>-work/ directory')
    ap.add_argument('--dump', help='path to game folder or .nup (used with --split)')
    ap.add_argument('--version', type=int, help='dump version override (optional)')
    ap.add_argument('--split', action='store_true', help='run APK-mode shader_split.py first (requires --dump)')
    ap.add_argument('--sample', type=int, default=200, help='smoke mode target sample size (default: 200)')
    ap.add_argument('--keys', nargs='+', help='explicit shader keys to build in smoke/full mode')
    ap.add_argument('--procs', type=int, default=2, help='DMSH_VK_PROCS sub-interpreter count (default: 2)')
    ap.add_argument('--xlate-j', type=int, default=2, help='DMSH_VK_XLATE_J translator threads (default: 2)')
    ap.add_argument('--batch', type=int, default=64, help='DMSH_VK_BATCH shaders per translator call (default: 64)')
    ap.add_argument('--cache-dir', default=str(DEFAULT_CACHE), help=f'NativeAOT cache dir (default: {DEFAULT_CACHE})')
    ap.add_argument('--rebuild-xlate', action='store_true', help='force rebuild of host NativeAOT libdmsh_xlate.so')
    ap.add_argument('--work-dir', help='keep simulation output/results in this directory instead of a temp dir')
    ap.add_argument('--reuse-results', action='store_true', help='reuse DMSH_VK_RESULTS in --work-dir')
    args = ap.parse_args(argv)

    if args.mode == 'aot-check':
        lib_path = build_or_get_nativeaot_xlate(args.cache_dir, rebuild=args.rebuild_xlate)
        print(f'[OK] NativeAOT check passed: {lib_path}')
        return 0

    if not args.game:
        ap.error('--game <TITLE_ID> is required for mode ' + args.mode)
    game_dir = GAMES_DIR / args.game
    if not game_dir.is_dir():
        print(f'[RED] unknown game profile: {game_dir}', file=sys.stderr)
        return 2

    if args.mode == 'audit':
        if not args.path:
            ap.error('<android-shaders-or-work-dir> is required for --mode audit')
        shaders_dir = resolve_dirs(args.path, args.game)
        t0 = time.monotonic()
        report = audit_build(game_dir, shaders_dir, version=args.version)
        _print_audit(report)
        print(f'[sim] audit finished in {time.monotonic() - t0:.2f}s')
        return 0 if report['ok'] else 1

    # smoke or full
    xlate_lib = build_or_get_nativeaot_xlate(args.cache_dir, rebuild=args.rebuild_xlate)
    spirv_lib = find_spirv_tools_lib()
    if not spirv_lib:
        print('[RED] libSPIRV-Tools-shared.so not found (needed to mirror APK SpirvValLib)', file=sys.stderr)
        return 2

    existing_lib = None
    if args.split:
        if not args.dump:
            ap.error('--split requires --dump <game folder or .nup>')
        split_root = Path(args.work_dir).resolve() if args.work_dir else Path(tempfile.mkdtemp(prefix='polar-split-sim-'))
        split_dir, _ = run_split_check(game_dir, args.dump, args.version, split_root)
        pkg_dir = split_dir / 'pkg'
    else:
        if not args.path:
            ap.error('<android-shaders-or-work-dir> is required unless --split --dump is given')
        shaders_dir = resolve_dirs(args.path, args.game)
        pkg_dir = shaders_dir / 'pkg'
        existing_lib = shaders_dir / 'lib' / f'v-{vk_chain()}'
        if not pkg_dir.is_dir():
            print(f'[RED] shader package directory not found: {pkg_dir}', file=sys.stderr)
            return 2

    return run_build_sim(args, game_dir, pkg_dir, existing_lib, xlate_lib, spirv_lib)


if __name__ == '__main__':
    sys.exit(main())
