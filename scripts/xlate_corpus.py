#!/usr/bin/env python3
"""Phase 7 (`polar-xlate`) verification ledger and Layer B shader corpus builder.

Subcommands:
  matrix   Extract every `nxnative:` marker from `dm/third_party/ryujinx/src/` into a
           persistent TSV ledger (`/mnt/hdd/polar-xlate-corpus/nxnative_matrix.tsv`)
           with 100% work-unit (WU) and target-crate coverage checks.
  extract  Curate a stratified, deterministic Layer B shader corpus from one or more
           local `shader-split` output directories (`pkg/*.bin` + `shader_map.tsv` +
           `shader_facts.tsv`), emit Android Vulkan `dmsh_xlate` jobs, and generate
           C# ground-truth `.spv`, `.res.json`, and `.reader.spv` files outside git.

All corpus outputs MUST live outside the repository (default `/mnt/hdd/polar-xlate-corpus`).
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import hashlib
import json
import os
from pathlib import Path
import random
import re
import struct
import subprocess
import sys

REPO = Path(__file__).resolve().parents[1]
RYUJINX_SRC = REPO / 'dm/third_party/ryujinx/src'
DEFAULT_CORPUS_ROOT = Path('/mnt/hdd/polar-xlate-corpus')
DEFAULT_XLATE = REPO / 'dm/gfx/tools/dmsh_xlate/bin/Release/net10.0/dmsh_xlate'

# Android Vulkan target answers matching `dm/gfx/tools/vk_android_build.py::ANSWERS`.
ANDROID_ANSWERS = {
    'subgroup_size': 64,
    'ssbo_align': 64,
    'gs_passthrough': False,
    'shared_max': 32768,
    'gather_bias': 8,
}

# Exact mapping of every file in `dm/third_party/ryujinx/src/` containing `nxnative:` markers
# to its Phase 7 work unit and target Rust crate.
WU_FILE_MAP: dict[str, tuple[str, str]] = {
    # Stage 7.1 — Core types, GpuAccessor, Arena IR, ShaderHeader (`polar-xlate-ir`)
    'Ryujinx.Graphics.Shader/BufferDescriptor.cs': ('WU-7.1.1', 'polar-xlate-ir'),
    'Ryujinx.Graphics.Shader/BufferUsageFlags.cs': ('WU-7.1.1', 'polar-xlate-ir'),
    'Ryujinx.Graphics.Shader/Constants.cs': ('WU-7.1.1', 'polar-xlate-ir'),
    'Ryujinx.Graphics.Shader/TextureDescriptor.cs': ('WU-7.1.1', 'polar-xlate-ir'),
    'Ryujinx.Graphics.Shader/IGpuAccessor.cs': ('WU-7.1.2', 'polar-xlate-ir'),
    'Ryujinx.Graphics.Shader/IntermediateRepresentation/Instruction.cs': ('WU-7.1.3', 'polar-xlate-ir'),
    'Ryujinx.Graphics.Shader/IntermediateRepresentation/IoVariable.cs': ('WU-7.1.3', 'polar-xlate-ir'),
    'Ryujinx.Graphics.Shader/IntermediateRepresentation/Operation.cs': ('WU-7.1.3', 'polar-xlate-ir'),
    'Ryujinx.Graphics.Shader/IntermediateRepresentation/StorageKind.cs': ('WU-7.1.3', 'polar-xlate-ir'),
    'Ryujinx.Graphics.Shader/Translation/ShaderHeader.cs': ('WU-7.1.4', 'polar-xlate-ir'),
    # Stage 7.2 — Decoders (`polar-xlate-decoders`)
    'Ryujinx.Graphics.Shader/Decoders/Decoder.cs': ('WU-7.2.1', 'polar-xlate-decoders'),
    # Stage 7.3 — Translation backbone
    'Ryujinx.Graphics.Shader/Translation/FeatureFlags.cs': ('WU-7.3.2', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/HelperFunctionManager.cs': ('WU-7.3.2', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/ResourceManager.cs': ('WU-7.3.2', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/ShaderDefinitions.cs': ('WU-7.3.2', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/EmitterContext.cs': ('WU-7.3.3a', 'polar-xlate-emit'),
    'Ryujinx.Graphics.Shader/Translation/EmitterContextInsts.cs': ('WU-7.3.3a', 'polar-xlate-emit'),
    'Ryujinx.Graphics.Shader/Translation/Translator.cs': ('WU-7.3.3b', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/TranslatorContext.cs': ('WU-7.3.3b', 'polar-xlate-opt'),
    # Stage 7.4 — Maxwell instruction emitters (`polar-xlate-emit`)
    'Ryujinx.Graphics.Shader/Instructions/InstEmitAluHelper.cs': ('WU-7.4.1', 'polar-xlate-emit'),
    'Ryujinx.Graphics.Shader/Instructions/InstEmitMove.cs': ('WU-7.4.1', 'polar-xlate-emit'),
    'Ryujinx.Graphics.Shader/Instructions/InstEmitFloatComparison.cs': ('WU-7.4.2a', 'polar-xlate-emit'),
    'Ryujinx.Graphics.Shader/Instructions/AttributeMap.cs': ('WU-7.4.3', 'polar-xlate-emit'),
    'Ryujinx.Graphics.Shader/Instructions/InstEmitAttribute.cs': ('WU-7.4.3', 'polar-xlate-emit'),
    'Ryujinx.Graphics.Shader/Instructions/InstEmitMemory.cs': ('WU-7.4.4', 'polar-xlate-emit'),
    'Ryujinx.Graphics.Shader/Instructions/InstEmitSurface.cs': ('WU-7.4.4', 'polar-xlate-emit'),
    'Ryujinx.Graphics.Shader/Instructions/InstEmitTexture.cs': ('WU-7.4.5', 'polar-xlate-emit'),
    # Stage 7.5 — Ampere SM86 emitters (`polar-xlate-emit`)
    'Ryujinx.Graphics.Shader/Instructions/InstEmitAmpereAlu.cs': ('WU-7.5.1', 'polar-xlate-emit'),
    'Ryujinx.Graphics.Shader/Instructions/InstEmitAmpereMem.cs': ('WU-7.5.2', 'polar-xlate-emit'),
    'Ryujinx.Graphics.Shader/Instructions/InstEmitAmpereTensor.cs': ('WU-7.5.3', 'polar-xlate-emit'),
    # Stage 7.6 — SSA optimizations & transforms (`polar-xlate-opt`)
    'Ryujinx.Graphics.Shader/Translation/Optimizations/BranchElimination.cs': ('WU-7.6.1', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/Optimizations/DirectCbeWrites.cs': ('WU-7.6.1', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/Optimizations/Optimizer.cs': ('WU-7.6.1', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/Optimizations/Utils.cs': ('WU-7.6.1', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/Optimizations/BindlessElimination.cs': ('WU-7.6.2', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/Optimizations/BindlessToArray.cs': ('WU-7.6.2', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/Optimizations/GlobalToStorage.cs': ('WU-7.6.3', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/TransformContext.cs': ('WU-7.6.4a', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/Transforms/ForcePreciseEnable.cs': ('WU-7.6.4a', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/Transforms/SharedMemoryFence.cs': ('WU-7.6.4a', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/Transforms/TransformPasses.cs': ('WU-7.6.4a', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/Translation/Transforms/TensorPass.cs': ('WU-7.6.4b', 'polar-xlate-opt'),
    # Stage 7.7 — Structured IR & AST optimizer
    'Ryujinx.Graphics.Shader/StructuredIr/MemoryDefinition.cs': ('WU-7.7.1', 'polar-xlate-ir'),
    'Ryujinx.Graphics.Shader/StructuredIr/ShaderProperties.cs': ('WU-7.7.1', 'polar-xlate-ir'),
    'Ryujinx.Graphics.Shader/StructuredIr/SharedSpillInfo.cs': ('WU-7.7.1', 'polar-xlate-ir'),
    'Ryujinx.Graphics.Shader/StructuredIr/LoopExitCohort.cs': ('WU-7.7.2', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/StructuredIr/StructuredProgram.cs': ('WU-7.7.2', 'polar-xlate-opt'),
    'Ryujinx.Graphics.Shader/StructuredIr/StructuredProgramContext.cs': ('WU-7.7.2', 'polar-xlate-opt'),
    # Stage 7.8 — SPIR-V generator (`polar-xlate-spv`)
    'Spv.Generator/Module.cs': ('WU-7.8.1', 'polar-xlate-spv'),
    'Spv.Generator/spirv.cs': ('WU-7.8.1', 'polar-xlate-spv'),
    'Ryujinx.Graphics.Shader/CodeGen/Spirv/CodeGenContext.cs': ('WU-7.8.2', 'polar-xlate-spv'),
    'Ryujinx.Graphics.Shader/CodeGen/Spirv/Declarations.cs': ('WU-7.8.2', 'polar-xlate-spv'),
    'Ryujinx.Graphics.Shader/CodeGen/Spirv/Instructions.cs': ('WU-7.8.3a', 'polar-xlate-spv'),
    'Ryujinx.Graphics.Shader/CodeGen/Spirv/SpirvGenerator.cs': ('WU-7.8.3b', 'polar-xlate-spv'),
}

BTCDBTCD = b'BTCDBTCD'
CTL_MAGIC = bytes.fromhex('34127698')
NVN2_CTL_MAGIC = 0x98761234
NVN2_CTL_VER = 0xC9
SUPPORTED_STAGES = ('vs', 'hs', 'ds', 'gs', 'ps', 'cs', 'ts', 'ms')


def extract_nxnative_matrix(src_root: Path = RYUJINX_SRC) -> list[dict[str, str]]:
    """Scan `dm/third_party/ryujinx/src/` for every `nxnative:` marker and map to a Phase 7 WU."""
    rows: list[dict[str, str]] = []
    unmapped: list[str] = []
    idx = 0

    for cs_path in sorted(src_root.rglob('*.cs')):
        rel = cs_path.relative_to(src_root).as_posix()
        text = cs_path.read_text(encoding='utf-8', errors='replace')
        for lineno, line in enumerate(text.splitlines(), 1):
            if 'nxnative:' not in line:
                continue
            mapping = WU_FILE_MAP.get(rel)
            if mapping is None:
                unmapped.append(f'{rel}:{lineno}')
                continue
            wu, crate = mapping
            idx += 1
            scope = 'shader' if rel.startswith('Ryujinx.Graphics.Shader/') else 'spv_gen'
            snippet = re.sub(r'\s+', ' ', line.strip())
            if len(snippet) > 200:
                snippet = snippet[:197] + '...'
            rows.append({
                'id': f'NX-{idx:03d}',
                'scope': scope,
                'file': rel,
                'line': str(lineno),
                'wu': wu,
                'target_crate': crate,
                'status': 'PENDING',
                'snippet': snippet,
            })

    if unmapped:
        raise ValueError(f'unmapped nxnative: markers found ({len(unmapped)}): ' + ', '.join(unmapped[:10]))
    return rows


def write_nxnative_matrix(rows: list[dict[str, str]], out_path: Path) -> None:
    """Write the `nxnative_matrix.tsv` verification ledger atomically."""
    out_path.parent.mkdir(parents=True, exist_ok=True)
    cols = ('id', 'scope', 'file', 'line', 'wu', 'target_crate', 'status', 'snippet')
    lines = ['\t'.join(cols) + '\n']
    for r in rows:
        lines.append('\t'.join(r[c].replace('\t', ' ') for c in cols) + '\n')
    tmp = out_path.with_suffix(out_path.suffix + '.tmp')
    tmp.write_text(''.join(lines), encoding='utf-8')
    tmp.replace(out_path)


def is_nvn2_ctl(ctl: bytes) -> bool:
    return len(ctl) >= 0x48 and struct.unpack_from('<II', ctl, 0) == (NVN2_CTL_MAGIC, NVN2_CTL_VER)


def iter_pkg_records(pkg_file: Path):
    """Yield `(rec_index, record_bytes)` for every `BTCDBTCD` record in a split `.bin` package."""
    data = pkg_file.read_bytes()
    pos = 0
    idx = 0
    total = len(data)
    while pos + 0x38 <= total:
        if data[pos:pos + 8] != BTCDBTCD:
            nxt = data.find(BTCDBTCD, pos + 1)
            if nxt < 0:
                break
            pos = nxt
            continue
        ctl_len, code_len = struct.unpack_from('<2I', data, pos + 0x28)
        end = pos + 0x38 + code_len + ctl_len
        if end > total or end <= pos + 0x38:
            break
        yield idx, data[pos:end]
        pos = end
        idx += 1


def record_key(rec: bytes) -> str | None:
    """Compute the 16-hex Polar shader key matching `dmsh_build.py::record_key` / `polar-shader-split`."""
    ci = rec.find(CTL_MAGIC)
    if ci < 0x38:
        return None
    code = rec[0x38:ci]
    ctl = rec[ci:]
    if is_nvn2_ctl(ctl):
        if len(ctl) < 0x48:
            return None
        h = hashlib.sha256()
        h.update(ctl[:0x30])
        h.update(b'\x00\x00\x00\x00')
        h.update(ctl[0x34:0x48])
        h.update(code)
        return h.hexdigest()[:16]
    if len(ctl) < 0x708:
        return None
    c1o, c1t = struct.unpack_from('<2I', ctl, 0x700)
    if c1o <= c1t <= len(code):
        code_part = code[:c1t]
    else:
        code_part = code
    return hashlib.sha256(code_part).hexdigest()[:16]


def vertex_ab(code: bytes, ctl: bytes) -> tuple[bytes, bytes] | None:
    """Merge Switch 1 VertexA + VertexB shaders (`dmsh_build.py::vertex_ab`)."""
    if len(code) < 0x80 or len(ctl) < 0x760 or code[:4] != bytes.fromhex('78563412'):
        return None
    w0 = struct.unpack_from('<I', code, 0x30)[0]
    if (w0 & 0x1F) != 1 or ((w0 >> 10) & 0xF) != 0:
        return None
    a_sph, a_len, _, b_sph, b_len, _ = struct.unpack_from('<6I', ctl, 0x748)
    if not any((a_sph, a_len, b_sph, b_len)):
        return None
    bw0 = struct.unpack_from('<I', code, b_sph)[0] if 0x80 <= b_sph <= len(code) - 0x50 else 0
    c1o = struct.unpack_from('<I', ctl, 0x700)[0]
    if (
        a_sph != 0x30
        or b_sph != c1o + 0x30
        or (bw0 & 0x1F) != 1
        or ((bw0 >> 10) & 0xF) != 1
        or (a_len - 0x50) % 32 != 0
        or (b_len - 0x50) % 32 != 0
        or b_sph + b_len > len(code)
    ):
        return None
    sa = list(struct.unpack_from('<20I', code, a_sph))
    sb = list(struct.unpack_from('<20I', code, b_sph))
    sph = (
        [sb[0] | (sa[0] & ~(0xF << 10))]
        + [max(sa[i] & 0xFFFFFF, sb[i] & 0xFFFFFF) | (sb[i] & ~0xFFFFFF) for i in (1, 2, 3)]
        + [sb[4]]
        + [sa[i] | sb[i] for i in range(5, 20)]
    )
    a = bytearray(code[a_sph + 0x50:a_sph + a_len])
    b = code[b_sph + 0x50:b_sph + b_len]
    for o in range(0, len(a), 8):
        if o % 32 == 0:
            continue
        ins = struct.unpack_from('<Q', a, o)[0]
        if (ins >> 52) == 0xE30 and (ins & 0x1F) == 0xF:
            struct.pack_into('<Q', a, o, (0xE24 << 52) | (((len(a) - (o + 8)) & 0xFFFFFF) << 20) | (ins & 0xFFFFF))
    return code[:0x30] + struct.pack('<20I', *sph) + bytes(a) + b, code[b_sph + b_len:]


def tf_layout(ctl: bytes) -> list[dict[str, object]] | None:
    """Decode transform feedback layout from an NVN control segment (`dmsh_build.py::tf_layout`)."""
    if len(ctl) < 0x6F0:
        return None
    strides = struct.unpack_from('<4H', ctl, 0x6DC)
    if not any(strides):
        return None
    out: list[dict[str, object]] = []
    for b in range(4):
        if not strides[b]:
            out.append([])
            continue
        count = ctl[0x6E8 + b]
        locs = list(ctl[0xDC + 0x80 * b:0xDC + 0x80 * b + count])
        sizes = list(ctl[0x4DC + 0x80 * b:0x4DC + 0x80 * b + count])
        if (
            not (1 <= count <= 128)
            or any(not (0x20 <= x < 0x40) for x in locs)
            or any(not (1 <= n <= 4) for n in sizes)
            or strides[b] != 4 * sum(sizes)
        ):
            return None
        out.append({'stride': strides[b], 'outputs': [[o - 0x20, n] for o, n in zip(locs, sizes)]})
    return out


def early_fragment_tests(ctl: bytes, code: bytes) -> bool:
    return (
        len(ctl) > 0x718
        and ctl[0x718] != 0
        and len(code) >= 0x50
        and not (struct.unpack_from('<I', code, 19 * 4)[0] & 2)
    )


def build_job_from_record(
    key: str,
    stage: str,
    rec: bytes,
    facts: dict[str, object] | None,
    code_out_path: Path,
) -> dict[str, object] | None:
    """Extract raw instruction bytes and construct an Android Vulkan `dmsh_xlate` job dict."""
    ci = rec.find(CTL_MAGIC)
    if ci < 0x38:
        return None
    code = rec[0x38:ci]
    ctl = rec[ci:]
    extra: dict[str, object] = {}

    if is_nvn2_ctl(ctl):
        if len(ctl) < 0x48:
            return None
        a, e = struct.unpack_from('<II', ctl, 0x40)
        c1 = code[a:e] if a <= e <= len(code) else b''
        inst_len = struct.unpack_from('<I', ctl, 0x38)[0]
        if inst_len == 0 or inst_len > len(code):
            return None
        code = code[:inst_len]
        extra['arch'] = 'sm86'
        stage_banks = {'vs': 0, 'hs': 1, 'ms': 1, 'ds': 2, 'gs': 3, 'ps': 4}
        if stage in stage_banks:
            extra['stage_bank'] = 25 + stage_banks[stage]
        if stage == 'cs' and len(ctl) >= 0xBC:
            extra['nvn2_cs'] = [
                ctl[0xB1],
                ctl[0xB2],
                ctl[0xB3],
                struct.unpack_from('<H', ctl, 0xBA)[0],
                ctl[0xA9] * 4,
                ctl[0xB4],
                ctl[0xB5],
            ]
    else:
        if len(ctl) < 0x708:
            return None
        c1o, c1t = struct.unpack_from('<2I', ctl, 0x700)
        c1 = code[c1o:c1t] if c1o <= c1t <= len(code) else b''
        if stage == 'vs':
            ab = vertex_ab(code, ctl)
            if ab is not None:
                code, c1 = ab
        if stage != 'cs':
            if len(code) < 0x80:
                return None
            code = code[0x30:]
        elif code[:4] == bytes.fromhex('79563412'):
            if len(code) < 0x110 or any(code[0x30:0x100]):
                return None
            code = code[0x100:]
        if stage in ('vs', 'gs'):
            tf = tf_layout(ctl)
            if tf:
                extra['tf'] = tf
        if stage == 'ps' and early_fragment_tests(ctl, code):
            extra['early_fragment_tests'] = True

    if not code:
        return None
    code_out_path.parent.mkdir(parents=True, exist_ok=True)
    code_out_path.write_bytes(code)

    job: dict[str, object] = {
        'key': key,
        'stage': stage,
        'code': str(code_out_path),
        'tex': {},
        'img': {},
        'attr': {},
        'fout': {},
        'c1': c1.hex(),
        'debug': True,
        'reduced': True,
        **ANDROID_ANSWERS,
        **extra,
    }
    if facts:
        job.update(facts)
    return job


def load_facts_tsv(path: Path) -> dict[str, dict[str, object]]:
    out: dict[str, dict[str, object]] = {}
    if not path.is_file():
        return out
    for line in path.read_text(encoding='utf-8', errors='replace').splitlines():
        if not line.strip() or line.startswith('#'):
            continue
        parts = line.split('\t', 1)
        if len(parts) == 2:
            try:
                out[parts[0]] = json.loads(parts[1])
            except json.JSONDecodeError:
                continue
    return out


def load_shader_map(path: Path) -> dict[tuple[str, int], str]:
    """Read `shader_map.tsv` (`key<TAB>pkg_file<TAB>record_index`) into `(pkg_name, rec_idx) -> key`."""
    out: dict[tuple[str, int], str] = {}
    if not path.is_file():
        return out
    for line in path.read_text(encoding='utf-8', errors='replace').splitlines():
        if not line.strip() or line.startswith('#'):
            continue
        parts = line.split('\t')
        if len(parts) >= 3:
            try:
                out[(parts[1], int(parts[2]))] = parts[0]
            except ValueError:
                continue
    return out


def parse_source_spec(spec: str) -> tuple[str, Path]:
    if '=' not in spec:
        raise ValueError(f'invalid --source {spec!r} (expected <TITLE_ID>=<SHADER_OR_PKG_DIR>)')
    tid, raw_dir = spec.split('=', 1)
    tid = tid.strip().upper()
    d = Path(raw_dir.strip()).expanduser().resolve()
    if not tid:
        raise ValueError(f'empty title ID in --source {spec!r}')
    if not d.is_dir():
        raise ValueError(f'source directory does not exist: {d}')
    return tid, d


def stratified_sample(
    candidates: list[dict[str, object]],
    limit: int,
    seed: int,
) -> list[dict[str, object]]:
    """Select up to `limit` diverse items across `(stage, arch)` strata, prioritizing rich features."""
    if len(candidates) <= limit:
        return list(candidates)

    rng = random.Random(seed)
    by_stratum: dict[tuple[str, str], list[dict[str, object]]] = defaultdict(list)
    for item in candidates:
        by_stratum[(str(item['stage']), str(item['arch']))].append(item)

    selected: list[dict[str, object]] = []
    strata = sorted(by_stratum.keys())
    per_stratum_base = max(1, limit // max(1, len(strata)))

    leftovers: list[dict[str, object]] = []
    for st in strata:
        bucket = by_stratum[st]
        # Deterministic diversity sort: prefer shaders with facts / c1 / non-trivial sizes, then shuffle within tiers.
        rng.shuffle(bucket)
        bucket.sort(
            key=lambda x: (
                int(bool(x.get('has_facts'))) * 2 + int(bool(x.get('has_c1'))),
                min(int(x.get('code_len', 0)), 32768) // 1024,
            ),
            reverse=True,
        )
        take = min(len(bucket), per_stratum_base)
        selected.extend(bucket[:take])
        leftovers.extend(bucket[take:])

    if len(selected) < limit and leftovers:
        rng.shuffle(leftovers)
        selected.extend(leftovers[:limit - len(selected)])

    return selected[:limit]


def run_oracle_batches(
    xlate_path: Path,
    jobs: list[dict[str, object]],
    gt_dir: Path,
    batch_size: int = 64,
) -> tuple[list[dict[str, object]], list[tuple[str, str, str]]]:
    """Translate `jobs` through C# `dmsh_xlate` in batches into `gt_dir`."""
    gt_dir.mkdir(parents=True, exist_ok=True)
    ok_jobs: list[dict[str, object]] = []
    failed: list[tuple[str, str, str]] = []

    cmd_prefix = ['dotnet', str(xlate_path)] if xlate_path.suffix == '.dll' else [str(xlate_path)]
    tmp_batch = gt_dir / '_batch_jobs.json'

    for start in range(0, len(jobs), batch_size):
        chunk = jobs[start:start + batch_size]
        tmp_batch.write_text(json.dumps(chunk, indent=2), encoding='utf-8')
        res = subprocess.run(
            [*cmd_prefix, str(tmp_batch), str(gt_dir)],
            capture_output=True,
            text=True,
        )
        err_map: dict[str, str] = {}
        for line in res.stderr.splitlines():
            line = line.strip()
            if line.startswith('[RED] '):
                body = line[6:]
                if ':' in body:
                    k, msg = body.split(':', 1)
                    err_map[k.strip()] = msg.strip()

        for job in chunk:
            key = str(job['key'])
            stage = str(job['stage'])
            spv_ok = (gt_dir / f'{key}.spv').is_file()
            res_ok = (gt_dir / f'{key}.res.json').is_file()
            if spv_ok and res_ok:
                ok_jobs.append(job)
            else:
                reason = err_map.get(key, f'batch_rc={res.returncode}')
                failed.append((key, stage, reason))

    if tmp_batch.exists():
        tmp_batch.unlink()
    return ok_jobs, failed


def cmd_matrix(args: argparse.Namespace) -> int:
    rows = extract_nxnative_matrix(RYUJINX_SRC)
    out = Path(args.out)
    write_nxnative_matrix(rows, out)

    shader_rows = [r for r in rows if r['scope'] == 'shader']
    spv_rows = [r for r in rows if r['scope'] == 'spv_gen']
    by_wu = Counter(r['wu'] for r in rows)
    files = {r['file'] for r in shader_rows}

    print(
        f'wrote {out}: {len(rows)} markers total '
        f'({len(shader_rows)} in Ryujinx.Graphics.Shader across {len(files)} files, '
        f'{len(spv_rows)} in Spv.Generator)'
    )
    for wu, count in sorted(by_wu.items()):
        print(f'  {wu}: {count}')
    return 0


def cmd_extract(args: argparse.Namespace) -> int:
    out_root = Path(args.out).resolve()
    if REPO in out_root.parents or out_root == REPO:
        raise SystemExit(f'refusing to write shader corpus inside git repo: {out_root}')

    layer_b = out_root / 'layer_b'
    code_dir = layer_b / 'code'
    gt_dir = layer_b / 'ground_truth'
    code_dir.mkdir(parents=True, exist_ok=True)
    gt_dir.mkdir(parents=True, exist_ok=True)

    sources = [parse_source_spec(s) for s in args.source]
    all_jobs: list[dict[str, object]] = []
    manifest_rows: list[tuple[str, str, str, str, str, int]] = []
    seen_keys: set[str] = set()

    for tid, src_dir in sources:
        pkg_dir = src_dir / 'pkg' if (src_dir / 'pkg').is_dir() else src_dir
        if not pkg_dir.is_dir():
            print(f'[WARN] {tid}: skipping missing pkg dir {pkg_dir}')
            continue

        # Merge local split facts + repo profile facts (profile facts override missing local ones).
        facts: dict[str, dict[str, object]] = {}
        for fpath in (REPO / 'dm/games' / tid / 'shader_facts.tsv', src_dir / 'shader_facts.tsv'):
            facts.update(load_facts_tsv(fpath))

        smap = load_shader_map(src_dir / 'shader_map.tsv')
        if not smap:
            smap = load_shader_map(REPO / 'dm/games' / tid / 'shader_map.tsv')

        candidates: list[dict[str, object]] = []
        for bin_file in sorted(pkg_dir.glob('*.bin')):
            stage = bin_file.name[:2].lower()
            if stage not in SUPPORTED_STAGES:
                continue
            for rec_idx, rec in iter_pkg_records(bin_file):
                ci = rec.find(CTL_MAGIC)
                if ci < 0x38:
                    continue
                key = smap.get((bin_file.name, rec_idx)) or record_key(rec)
                if not key or key in seen_keys:
                    continue
                ctl = rec[ci:]
                arch = 'sm86' if is_nvn2_ctl(ctl) else 'maxwell'
                has_c1 = False
                if arch == 'sm86' and len(ctl) >= 0x48:
                    a, e = struct.unpack_from('<II', ctl, 0x40)
                    has_c1 = e > a
                elif len(ctl) >= 0x708:
                    c1o, c1t = struct.unpack_from('<2I', ctl, 0x700)
                    has_c1 = c1t > c1o
                candidates.append({
                    'key': key,
                    'stage': stage,
                    'arch': arch,
                    'pkg': bin_file.name,
                    'rec_idx': rec_idx,
                    'rec': rec,
                    'has_facts': key in facts,
                    'has_c1': has_c1,
                    'code_len': ci - 0x38,
                })

        picked = stratified_sample(candidates, args.per_source, args.seed)
        added_tid = 0
        for item in picked:
            key = str(item['key'])
            if key in seen_keys:
                continue
            stage = str(item['stage'])
            code_path = code_dir / f'{key}.bin'
            job = build_job_from_record(key, stage, item['rec'], facts.get(key), code_path)
            if job is None:
                continue
            seen_keys.add(key)
            all_jobs.append(job)
            manifest_rows.append((
                key,
                tid,
                str(item['arch']),
                stage,
                f"{item['pkg']}#{item['rec_idx']}",
                code_path.stat().st_size,
            ))
            added_tid += 1

        print(f'{tid}: scanned {len(candidates)} records -> selected {added_tid} shaders')

    jobs_path = layer_b / 'jobs.json'
    jobs_path.write_text(json.dumps(all_jobs, indent=2) + '\n', encoding='utf-8')

    manifest_path = layer_b / 'manifest.tsv'
    with manifest_path.open('w', encoding='utf-8') as f:
        f.write('key\ttitle_id\tarch\tstage\tsource\tcode_bytes\n')
        for row in manifest_rows:
            f.write('\t'.join(map(str, row)) + '\n')

    xlate_path = Path(args.xlate or os.environ.get('POLAR_XLATE_ORACLE') or DEFAULT_XLATE)
    if not xlate_path.is_file():
        raise SystemExit(f'C# oracle not found: {xlate_path} (pass --xlate or set POLAR_XLATE_ORACLE)')

    ok_jobs, failed = run_oracle_batches(xlate_path, all_jobs, gt_dir, batch_size=args.batch_size)
    jobs_ok_path = layer_b / 'jobs_ok.json'
    jobs_ok_path.write_text(json.dumps(ok_jobs, indent=2) + '\n', encoding='utf-8')

    failed_path = layer_b / 'failed.tsv'
    with failed_path.open('w', encoding='utf-8') as f:
        f.write('key\tstage\treason\n')
        for key, stage, reason in failed:
            f.write(f'{key}\t{stage}\t{reason}\n')

    by_arch = Counter(str(j.get('arch', 'maxwell')) for j in ok_jobs)
    by_stage = Counter(str(j['stage']) for j in ok_jobs)
    by_tid = Counter(r[1] for r in manifest_rows if r[0] in {str(j['key']) for j in ok_jobs})

    meta = {
        'total_extracted': len(all_jobs),
        'oracle_ok': len(ok_jobs),
        'oracle_failed': len(failed),
        'oracle_path': str(xlate_path),
        'by_arch': dict(sorted(by_arch.items())),
        'by_stage': dict(sorted(by_stage.items())),
        'by_title_id': dict(sorted(by_tid.items())),
    }
    (layer_b / 'corpus_meta.json').write_text(json.dumps(meta, indent=2) + '\n', encoding='utf-8')

    print(
        f'layer_b ready at {layer_b}: {len(ok_jobs)}/{len(all_jobs)} C# ground-truth ok '
        f'({len(failed)} failed) | arch={dict(sorted(by_arch.items()))} | stage={dict(sorted(by_stage.items()))}'
    )
    return 0


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(description='Phase 7 polar-xlate ledger and Layer B corpus tool')
    sub = p.add_subparsers(dest='cmd', required=True)

    pm = sub.add_parser('matrix', help='Extract nxnative: markers to nxnative_matrix.tsv')
    pm.add_argument(
        '--out',
        default=str(DEFAULT_CORPUS_ROOT / 'nxnative_matrix.tsv'),
        help='Output TSV path (default: /mnt/hdd/polar-xlate-corpus/nxnative_matrix.tsv)',
    )

    pe = sub.add_parser('extract', help='Extract Layer B corpus + C# ground truth')
    pe.add_argument(
        '--out',
        default=str(DEFAULT_CORPUS_ROOT),
        help='Persistent corpus root outside git (default: /mnt/hdd/polar-xlate-corpus)',
    )
    pe.add_argument(
        '--source',
        action='append',
        required=True,
        help='Source shader-split directory as <TITLE_ID>=<DIR> (repeatable)',
    )
    pe.add_argument('--per-source', type=int, default=120, help='Max shaders sampled per source (default: 120)')
    pe.add_argument('--batch-size', type=int, default=64, help='Shaders per dmsh_xlate invocation (default: 64)')
    pe.add_argument('--seed', type=int, default=42, help='Deterministic sampling seed (default: 42)')
    pe.add_argument('--xlate', default=None, help='Path to C# dmsh_xlate binary or dll')

    ns = p.parse_args(argv)
    if ns.cmd == 'matrix':
        return cmd_matrix(ns)
    if ns.cmd == 'extract':
        return cmd_extract(ns)
    return 1


if __name__ == '__main__':
    raise SystemExit(main())
