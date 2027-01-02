//! Nintendo, Shin'en, and standard container formats:
//! `BNSH`, `BAHS` (+ `bahs_variations`), `SEADPRIM`, `NDSR`, `NDVE`, `SHN!`,
//! `SARC`, `Yaz0`, `BEA`/`SCNE`, `gzip`, `ZsDic`, `LZ4 frame`, `unsized`.

use std::collections::{HashMap, HashSet};
use std::io::Read;

use flate2::read::MultiGzDecoder;
use memchr::memmem;
use polar_core::romfs::RomFs;
use polar_core::{PolarError, Result};

use crate::formats::{
    lz4_decompress_block, zstd_decompress, zstd_decompress_with_dict, ScanContext, LZ4_FRAME_MAGIC,
    ZSTD_MAGIC,
};
use crate::key::{
    be_u32, check, ctl_len, field_u16, field_u32, field_u64, le_i32, le_u32, le_u64, nvn2_ctl,
    nvn2_ctl_stage_byte, nvn2_stage, span, sph_stage, ShaderItem, CS_MAGIC, CTL_MAGIC, GFX_MAGIC,
    NVN2_KEY_CTL, STAGES,
};
use crate::scanner::NEST;

const GZIP_FLOOR: usize = 1 << 30;

/// Extract shaders from a `BNSH\0\0\0\0` block starting at `base`.
pub fn bnsh_shaders(d: &[u8], base: usize, label: &str) -> Result<Vec<ShaderItem>> {
    let where_s = format!("{label} BNSH @{base:#x}");
    if d.get(base + 0x60..base + 0x64) != Some(b"grsc") {
        return Err(PolarError::InvalidInput(format!(
            "{where_s} has no grsc block"
        )));
    }
    let nvar = field_u32(d, base + 0x7c, &format!("{where_s} grsc"))? as usize;
    let pvar = field_u64(d, base + 0x80, &format!("{where_s} grsc"))? as usize;
    let mut out = Vec::new();

    for v in 0..nvar {
        let prog_off = base
            .checked_add(pvar)
            .and_then(|x| x.checked_add(0x40 * v))
            .and_then(|x| x.checked_add(0x10))
            .ok_or_else(|| PolarError::InvalidInput(format!("{where_s} variation {v} overflow")))?;
        let prog = field_u64(d, prog_off, &format!("{where_s} variation {v}"))? as usize;
        if prog == 0 {
            continue;
        }
        for si in 0..(STAGES.len() + 3) {
            let st_opt = STAGES.get(si).copied();
            let sc_off = base
                .checked_add(prog)
                .and_then(|x| x.checked_add(8 + 8 * si))
                .ok_or_else(|| {
                    PolarError::InvalidInput(format!("{where_s} variation {v} program overflow"))
                })?;
            let sc = field_u64(d, sc_off, &format!("{where_s} variation {v} program"))? as usize;
            if sc == 0 {
                continue;
            }
            let (mut st, pctl, pcode, ncode, nctl) = if let Some(st) = st_opt {
                let w = format!("{where_s} variation {v} {st}");
                let base_sc = base.checked_add(sc).ok_or_else(|| {
                    PolarError::InvalidInput(format!("{w}: stage descriptor overflow"))
                })?;
                let pctl = field_u64(d, base_sc + 8, &w)? as usize;
                let pcode = field_u64(d, base_sc + 16, &w)? as usize;
                let ncode = field_u32(d, base_sc + 24, &w)? as usize;
                let nctl = field_u32(d, base_sc + 28, &w)? as usize;
                (st, pctl, pcode, ncode, nctl)
            } else {
                let Some(base_sc) = base.checked_add(sc) else {
                    continue;
                };
                if base_sc.saturating_add(0x20) > d.len() {
                    continue;
                }
                let pctl = le_u64(d, base_sc + 8).unwrap_or(0) as usize;
                let pcode = le_u64(d, base_sc + 16).unwrap_or(0) as usize;
                let ncode = le_u32(d, base_sc + 24).unwrap_or(0) as usize;
                let nctl = le_u32(d, base_sc + 28).unwrap_or(0) as usize;
                if !(0x48..0x10000).contains(&nctl) {
                    continue;
                }
                let Some(ctl_s) = base
                    .checked_add(pctl)
                    .and_then(|s| s.checked_add(nctl).and_then(|e| d.get(s..e)))
                else {
                    continue;
                };
                let Some(code_s) = base
                    .checked_add(pcode)
                    .and_then(|s| s.checked_add(ncode).and_then(|e| d.get(s..e)))
                else {
                    continue;
                };
                if !nvn2_ctl(ctl_s) {
                    continue;
                }
                let st = nvn2_stage(ctl_s, code_s);
                if !matches!(st, Some("ts" | "ms")) {
                    return Err(PolarError::InvalidInput(format!(
                        "{where_s} variation {v}: NVN2 stage slot {si} holds a {st:?} shader, not a task or mesh shader"
                    )));
                }
                (st.unwrap_or("ms"), pctl, pcode, ncode, nctl)
            };

            let ctl_at = base.checked_add(pctl).ok_or_else(|| {
                PolarError::InvalidInput(format!("{where_s} variation {v} {st} control overflow"))
            })?;
            let code_at = base.checked_add(pcode).ok_or_else(|| {
                PolarError::InvalidInput(format!("{where_s} variation {v} {st} code overflow"))
            })?;
            let ctl = span(
                d,
                ctl_at,
                nctl,
                &format!("{where_s} variation {v} {st} control section"),
            )?;
            let code = span(
                d,
                code_at,
                ncode,
                &format!("{where_s} variation {v} {st} code area"),
            )?;
            if let Some(why) = check(st, ctl, code) {
                return Err(PolarError::InvalidInput(format!(
                    "{label} BNSH @{base:#x} variation {v} {st}: {why}"
                )));
            }
            if nvn2_ctl(ctl) {
                if let Some(&b) = ctl.get(0x56) {
                    if let Some(ts_ms) = nvn2_ctl_stage_byte(b) {
                        if ts_ms == "ts" || ts_ms == "ms" {
                            st = ts_ms;
                        }
                    }
                }
            }
            out.push(ShaderItem {
                where_label: format!("{label}#BNSH@{base:#x}#var{v}"),
                stage: st,
                ctl: ctl.to_vec(),
                code: code.to_vec(),
            });
        }
    }
    Ok(out)
}

/// Extract Shin'en `SHN!` / `SHDROUNC` NVN2 shaders.
pub fn shn_shaders(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    span(d, 0, 0x44, &format!("{label} SHN! header"))?;
    let read_block = |at: usize| -> Result<Vec<u8>> {
        let w = format!("{label} SHN! block");
        let off = field_u32(d, at, &w)? as usize;
        let stored = field_u32(d, at + 4, &w)? as usize;
        let size = field_u32(d, at + 8, &w)? as usize;
        if stored > 0 && off < 0x44 {
            return Err(PolarError::InvalidInput(format!(
                "{label} SHN! block at {at:#x}: data overlaps the header"
            )));
        }
        let raw = span(d, off, stored, &format!("{label} SHN! block at {at:#x}"))?;
        if stored == size {
            return Ok(raw.to_vec());
        }
        if stored == 0 || size > stored.saturating_mul(255) {
            return Err(PolarError::InvalidInput(format!(
                "{label} SHN! block at {at:#x}: impossible LZ4 length {size:#x} for {stored:#x} bytes"
            )));
        }
        let dec = lz4_decompress_block(raw, size, None, &format!("{label} SHN! block at {at:#x}"))?;
        if dec.len() != size {
            return Err(PolarError::InvalidInput(format!(
                "{label} SHN! block at {at:#x}: decoded {:#x} bytes, expected {size:#x}",
                dec.len()
            )));
        }
        Ok(dec)
    };

    let meta = read_block(4)?;
    let objects: Vec<usize> = memmem::find_iter(&meta, b"SHDROUNC").collect();
    if objects.is_empty() {
        return Ok(Vec::new());
    }
    let data = read_block(0x24)?;
    let mut out = Vec::new();
    for h in objects {
        let count = field_u32(&meta, h + 0xc, &format!("{label} SHDROUNC header"))? as usize;
        let table = field_u64(&meta, h + 0x30, &format!("{label} SHDROUNC header"))? as usize;
        let tbl_bytes = count.checked_mul(9 * 0x50).ok_or_else(|| {
            PolarError::InvalidInput(format!("{label} SHDROUNC stage table overflow"))
        })?;
        span(
            &meta,
            table,
            tbl_bytes,
            &format!("{label} SHDROUNC stage table"),
        )?;
        for v in 0..count {
            for slot in 0..9usize {
                let r = table + (v * 9 + slot) * 0x50;
                let k = le_u64(&meta, r).unwrap_or(0) as usize;
                let c = le_u64(&meta, r + 8).unwrap_or(0) as usize;
                if c == 0 {
                    continue;
                }
                let nk = le_u32(&meta, r + 0x40).unwrap_or(0) as usize;
                let nc = le_u32(&meta, r + 0x44).unwrap_or(0) as usize;
                let ctl = span(&meta, c, nc, &format!("{label} SHDROUNC control section"))?;
                let code = span(&data, k, nk, &format!("{label} SHDROUNC code area"))?;
                if !nvn2_ctl(ctl) {
                    return Err(PolarError::InvalidInput(format!(
                        "{label} SHDROUNC: invalid NVN2 control section at {c:#x}"
                    )));
                }
                let st = nvn2_stage(ctl, code).ok_or_else(|| {
                    PolarError::InvalidInput(format!(
                        "{label} SHDROUNC variant {v} slot {slot}: unknown shader stage"
                    ))
                })?;
                if let Some(why) = check(st, ctl, code) {
                    return Err(PolarError::InvalidInput(format!(
                        "{label} SHDROUNC variant {v} slot {slot}: {why}"
                    )));
                }
                out.push(ShaderItem {
                    where_label: format!("{label}#SHN@{h:#x}#var{v}"),
                    stage: st,
                    ctl: ctl.to_vec(),
                    code: code.to_vec(),
                });
            }
        }
    }
    Ok(out)
}

/// Extract agl `BAHS` shaders and record program variations in `bahs_var` (no global state).
pub fn bahs_shaders(
    d: &[u8],
    label: &str,
    bahs_var: &mut HashMap<String, String>,
) -> Result<Vec<ShaderItem>> {
    let rsz = field_u32(d, 0x18, &format!("{label} BAHS header"))? as usize;
    let region = field_u32(d, 0x1c, &format!("{label} BAHS header"))? as usize;
    if region.checked_add(rsz).is_none_or(|e| e > d.len()) {
        return Err(PolarError::InvalidInput(format!(
            "{label} BAHS code region out of bounds"
        )));
    }
    let mut found: Vec<(usize, usize, ShaderItem)> = Vec::new();
    let limit = region.saturating_sub(16);
    let mut a = 0usize;
    while a < limit {
        let off = le_u32(d, a).unwrap_or(0) as usize;
        let z = le_u32(d, a + 4).unwrap_or(1);
        let csz = le_u32(d, a + 8).unwrap_or(0) as usize;
        let rel = le_i32(d, a + 12).unwrap_or(0);
        let c_opt = (a as i64)
            .checked_add(i64::from(rel))
            .and_then(|v| usize::try_from(v).ok());
        let nvn2 = (0x48..0x10000).contains(&csz)
            && c_opt.is_some_and(|c| {
                c.checked_add(csz)
                    .is_some_and(|e| e <= region && nvn2_ctl(&d[c..e]))
            });
        if z == 0
            && (nvn2 || csz == 0x880 || csz == 0x88c || (0x760..0x880).contains(&csz))
            && off.is_multiple_of(0x100)
        {
            if let Some(c) = c_opt {
                if c.checked_add(csz).is_some_and(|e| e <= region)
                    && d.get(c..c + 4) == Some(&CTL_MAGIC)
                {
                    let len_off = if nvn2 { 0x44 } else { 0x704 };
                    if let Some(n) = le_u32(d, c + len_off).map(|v| v as usize) {
                        if off.checked_add(n).is_some_and(|e| e <= rsz) {
                            let code = &d[region + off..region + off + n];
                            let ctl = &d[c..c + csz];
                            let st = if nvn2 {
                                nvn2_stage(ctl, code)
                            } else if code.get(..4) == Some(&CS_MAGIC) {
                                Some("cs")
                            } else if code.get(..4) == Some(&GFX_MAGIC) {
                                sph_stage(code)
                            } else {
                                None
                            };
                            if let Some(st) = st {
                                if check(st, ctl, code).is_none() {
                                    found.push((
                                        a,
                                        c,
                                        ShaderItem {
                                            where_label: format!("{label}#BAHS@{a:#x}"),
                                            stage: st,
                                            ctl: ctl.to_vec(),
                                            code: code.to_vec(),
                                        },
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        a += 4;
    }

    let spans: Vec<(usize, usize)> = found
        .iter()
        .map(|(_, c, s)| (*c, c.saturating_add(ctl_len(&s.ctl))))
        .collect();
    let mut out = Vec::with_capacity(found.len());
    let mut offsets = Vec::with_capacity(found.len());
    for (a, _, s) in found {
        if !spans.iter().any(|&(lo, hi)| lo <= a && a < hi) {
            offsets.push(a);
            out.push(s);
        }
    }
    bahs_variations(d, label, &offsets, bahs_var);
    Ok(out)
}

/// Populate `bahs_var` for agl BAHS binary/program arrays (port of `shader_split.py::bahs_variations`).
pub fn bahs_variations(
    d: &[u8],
    label: &str,
    entry_offsets: &[usize],
    bahs_var: &mut HashMap<String, String>,
) {
    if entry_offsets.is_empty() {
        return;
    }
    let taken: HashSet<usize> = entry_offsets.iter().copied().collect();
    let Some(&min_taken) = taken.iter().min() else {
        return;
    };
    if min_taken < 0x38 {
        return;
    }
    let arr = min_taken - 0x18;
    let Some(asz) = le_u32(d, arr).map(|v| v as usize) else {
        return;
    };
    let Some(acnt) = le_u32(d, arr + 4).map(|v| v as usize) else {
        return;
    };
    let tol = (taken.len() / 100).max(1);
    if arr.saturating_add(asz).saturating_add(8) > d.len() || acnt < taken.len().saturating_sub(tol)
    {
        return;
    }
    let mut o = arr + 8;
    let mut recs = Vec::with_capacity(acnt);
    for _ in 0..acnt {
        if o.saturating_add(0x20) > arr + asz {
            return;
        }
        let rs = le_u32(d, o).unwrap_or(0) as usize;
        let kind = le_u32(d, o + 4).unwrap_or(0);
        if rs < 0x20 {
            return;
        }
        recs.push((o + 0x10, kind));
        o += rs;
    }
    if o != arr + asz {
        return;
    }
    let rec_addrs: HashSet<usize> = recs.iter().map(|&(a, _)| a).collect();
    let outside = taken.iter().filter(|a| !rec_addrs.contains(a)).count();
    if outside > tol {
        return;
    }
    let Some(psz) = le_u32(d, o).map(|v| v as usize) else {
        return;
    };
    let Some(pcnt) = le_u32(d, o + 4).map(|v| v as usize) else {
        return;
    };
    if o.saturating_add(psz) > d.len() || pcnt == 0 {
        return;
    }
    let mut q = o + 8;
    let mut bases = Vec::with_capacity(pcnt + 1);
    for _ in 0..pcnt {
        if q.saturating_add(16) > o + psz {
            return;
        }
        let rs = le_u32(d, q).unwrap_or(0) as usize;
        let base = le_u32(d, q + 12).unwrap_or(0) as usize;
        if rs < 16 || base > acnt || bases.last().is_some_and(|&prev| base < prev) {
            return;
        }
        bases.push(base);
        q += rs;
    }
    if q != o + psz {
        return;
    }
    bases.push(acnt);

    for p in 0..pcnt {
        let mut seen = [0usize; 6];
        for &(a, k) in &recs[bases[p]..bases[p + 1]] {
            if !matches!(k, 0 | 1 | 4 | 5) {
                continue;
            }
            let ku = k as usize;
            if taken.contains(&a) {
                bahs_var.insert(
                    format!("{label}#BAHS@{a:#x}"),
                    format!("{label}#BAHS#prog{p}#var{}", seen[ku]),
                );
            }
            seen[ku] += 1;
        }
    }
}

/// Extract sead's NVN2 primitive drawer shader pair (`primitive_drawer_nvn2_shader.bin`).
pub fn sead_prim_shaders(d: &[u8], label: &str) -> Vec<ShaderItem> {
    if d.len() < 0x10 {
        return Vec::new();
    }
    let offs = [
        le_u32(d, 0).unwrap_or(0) as usize,
        le_u32(d, 4).unwrap_or(0) as usize,
        le_u32(d, 8).unwrap_or(0) as usize,
        le_u32(d, 12).unwrap_or(0) as usize,
    ];
    let mut out = Vec::with_capacity(2);
    for (st, c, k) in [("vs", offs[0], offs[2]), ("ps", offs[1], offs[3])] {
        if c < 0x10 || c.saturating_add(0x48) > d.len() || !nvn2_ctl(&d[c..c + 0x48]) {
            return Vec::new();
        }
        let own = le_u32(d, c + 0x30).unwrap_or(0) as usize;
        let clen = own.max(0x48);
        let Some(ctl) = d.get(c..c.saturating_add(clen)) else {
            return Vec::new();
        };
        let n = le_u32(ctl, 0x44).unwrap_or(0) as usize;
        let Some(code) = d.get(k..k.saturating_add(n)) else {
            return Vec::new();
        };
        if nvn2_stage(ctl, code) != Some(st) || check(st, ctl, code).is_some() {
            return Vec::new();
        }
        out.push(ShaderItem {
            where_label: format!("{label}#SEADPRIM@{c:#x}"),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
    }
    out
}

/// Extract agl's `NDSR` upscaler pack shaders and record VS/PS pairings in `bahs_var`.
pub fn ndsr_shaders(
    d: &[u8],
    label: &str,
    bahs_var: &mut HashMap<String, String>,
) -> Vec<ShaderItem> {
    if d.get(..4) != Some(b"NDSR") || d.len() < 0x20 {
        return Vec::new();
    }
    let records_from = |o: usize| -> usize {
        let count = ((d.len().saturating_sub(o)) / 16).min(16);
        let mut hits = 0usize;
        for i in 0..count {
            let c = le_u32(d, o + 16 * i).unwrap_or(0) as usize;
            if c.checked_add(0x48)
                .is_some_and(|e| e <= d.len() && nvn2_ctl(&d[c..e]))
            {
                hits += 1;
            }
        }
        hits
    };
    let mut o = if records_from(0x14) > records_from(0x10) {
        0x14usize
    } else {
        0x10usize
    };
    let mut out = Vec::new();
    let mut prog: Option<String> = None;
    while o + 8 <= d.len() {
        let c = le_u32(d, o).unwrap_or(0) as usize;
        let cl = le_u32(d, o + 4).unwrap_or(0) as usize;
        if c == 0 && cl == 0 {
            break;
        }
        o += 8;
        if !c
            .checked_add(0x48)
            .is_some_and(|e| e <= d.len() && nvn2_ctl(&d[c..e]))
            || o + 8 > d.len()
        {
            continue;
        }
        let k = le_u32(d, o).unwrap_or(0) as usize;
        o += 8;
        let clen = (cl >> 4).max(0x48);
        let Some(ctl) = d.get(c..c.saturating_add(clen)) else {
            continue;
        };
        let n = le_u32(ctl, 0x44).unwrap_or(0) as usize;
        let Some(code) = d.get(k..k.saturating_add(n)) else {
            continue;
        };
        let Some(st) = nvn2_stage(ctl, code) else {
            continue;
        };
        if check(st, ctl, code).is_some() {
            continue;
        }
        let where_s = format!("{label}#NDSR@{c:#x}");
        out.push(ShaderItem {
            where_label: where_s.clone(),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
        if st == "vs" {
            prog = Some(where_s);
        } else if st == "ps" {
            if let Some(p) = prog.take() {
                let suffix = p.rsplit('@').next().unwrap_or("");
                let tag = format!("{label}#NDSR#{suffix}");
                bahs_var.insert(p, tag.clone());
                bahs_var.insert(where_s, tag);
            }
        }
    }
    out
}

/// Extract Nintendo movie library `NDVE` NVN2 compute shaders.
pub fn ndve_shaders(d: &[u8], label: &str) -> Vec<ShaderItem> {
    if d.get(..4) != Some(b"NDVE") {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(t) = memmem::find(&d[..d.len().min(0x100)], b"NDSR") {
        let limit = d.len().saturating_sub(16).min(t + 0x1000);
        let mut o = t + 4;
        while o < limit {
            let c_rel = le_u32(d, o).unwrap_or(0) as usize;
            let cl = le_u32(d, o + 4).unwrap_or(0) as usize;
            let k_rel = le_u32(d, o + 8).unwrap_or(0) as usize;
            let kl = le_u32(d, o + 12).unwrap_or(0) as usize;
            o += 4;
            if !matches!(cl & 0xf, 0 | 3 | 6)
                || (kl & 0xff) != 7
                || !(0x48..0x10000).contains(&(cl >> 4))
            {
                continue;
            }
            let c = t.saturating_add(c_rel);
            let k = t.saturating_add(k_rel);
            let n = (kl >> 8).saturating_mul(16);
            let clen = cl >> 4;
            if c.checked_add(clen).is_none_or(|e| e > d.len())
                || k.checked_add(n).is_none_or(|e| e > d.len())
                || !nvn2_ctl(&d[c..c + NVN2_KEY_CTL])
                || le_u32(d, c + 0x44).map(|v| v as usize) != Some(n)
            {
                continue;
            }
            let ctl = &d[c..c + clen];
            let code = &d[k..k + n];
            if let Some(st) = nvn2_stage(ctl, code) {
                if check(st, ctl, code).is_none() {
                    out.push(ShaderItem {
                        where_label: format!("{label}#NDVE#NDSR@{c:#x}"),
                        stage: st,
                        ctl: ctl.to_vec(),
                        code: code.to_vec(),
                    });
                }
            }
        }
    }
    for c in memmem::find_iter(d, &CTL_MAGIC) {
        if c + NVN2_KEY_CTL > d.len()
            || !nvn2_ctl(&d[c..c + NVN2_KEY_CTL])
            || le_u32(d, c + 8) != Some(0x14)
        {
            continue;
        }
        let rel = le_u64(d, c + 0x30).unwrap_or(0) as usize;
        let n = le_u32(d, c + 0x44).unwrap_or(0) as usize;
        if rel < 0x68
            || n == 0
            || c.checked_add(rel)
                .and_then(|x| x.checked_add(n))
                .is_none_or(|e| e > d.len())
        {
            continue;
        }
        let ctl = &d[c..c + rel];
        let code = &d[c + rel..c + rel + n];
        if let Some(st) = nvn2_stage(ctl, code) {
            if check(st, ctl, code).is_none() {
                out.push(ShaderItem {
                    where_label: format!("{label}#NDVE@{c:#x}"),
                    stage: st,
                    ctl: ctl.to_vec(),
                    code: code.to_vec(),
                });
            }
        }
    }
    out
}

/// Decompress a Yaz0 stream (exact match with `shader_split.py::yaz0`).
pub fn yaz0(s: &[u8], label: &str) -> Result<Vec<u8>> {
    if s.len() < 16 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: truncated Yaz0 header"
        )));
    }
    let n = be_u32(s, 4).unwrap_or(0) as usize;
    let mut out = Vec::with_capacity(n.min(64 << 20));
    let mut si = 16usize;
    while out.len() < n {
        let &h_init = s.get(si).ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "{label}: the Yaz0 stream ends at {:#x} with {:#x} of its {n:#x} bytes decoded",
                s.len(),
                out.len()
            ))
        })?;
        si += 1;
        let mut h = h_init;
        for _ in 0..8 {
            if (h & 0x80) != 0 {
                let &b = s.get(si).ok_or_else(|| {
                    PolarError::InvalidInput(format!(
                        "{label}: the Yaz0 stream ends at {:#x} with {:#x} of its {n:#x} bytes decoded",
                        s.len(),
                        out.len()
                    ))
                })?;
                si += 1;
                out.push(b);
            } else {
                let Some(pair) = s.get(si..si + 2) else {
                    return Err(PolarError::InvalidInput(format!(
                        "{label}: the Yaz0 stream ends at {:#x} with {:#x} of its {n:#x} bytes decoded",
                        s.len(),
                        out.len()
                    )));
                };
                let (b1, b2) = (pair[0], pair[1]);
                si += 2;
                let dist = (((b1 as usize & 0xf) << 8) | b2 as usize) + 1;
                let mut ln = (b1 >> 4) as usize;
                if ln != 0 {
                    ln += 2;
                } else {
                    let &b3 = s.get(si).ok_or_else(|| {
                        PolarError::InvalidInput(format!(
                            "{label}: the Yaz0 stream ends at {:#x} with {:#x} of its {n:#x} bytes decoded",
                            s.len(),
                            out.len()
                        ))
                    })?;
                    si += 1;
                    ln = b3 as usize + 0x12;
                }
                if dist > out.len() {
                    let under = dist - out.len();
                    return Err(PolarError::InvalidInput(format!(
                        "{label}: a back-reference at {si:#x} reaches {under:#x} bytes before the start"
                    )));
                }
                let st = out.len() - dist;
                if dist >= ln {
                    out.extend_from_within(st..st + ln);
                } else {
                    for k in 0..ln {
                        let byte = out[st + (k % dist)];
                        out.push(byte);
                    }
                }
            }
            if out.len() >= n {
                break;
            }
            h <<= 1;
        }
    }
    out.truncate(n);
    Ok(out)
}

/// Extract `(name, slice)` members of a Nintendo `SARC` archive.
pub fn sarc_members<'a>(d: &'a [u8], label: &str) -> Result<Vec<(String, &'a [u8])>> {
    let hl = field_u16(d, 4, &format!("{label} SARC header"))? as usize;
    let doff = field_u32(d, 12, &format!("{label} SARC header"))? as usize;
    let n = field_u16(d, hl + 6, &format!("{label} SFAT header"))? as usize;
    let names = hl + 12 + 16 * n + 8;
    if names > doff || doff > d.len() {
        return Err(PolarError::InvalidInput(format!(
            "{label}: SARC data at {doff:#x}, its {n} entries and the names end at {names:#x}, the archive at {:#x}",
            d.len()
        )));
    }
    let data_len = d.len() - doff;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let base = hl + 12 + 16 * i;
        let attr = le_u32(d, base + 4).unwrap_or(0);
        let s = le_u32(d, base + 8).unwrap_or(0) as usize;
        let e = le_u32(d, base + 12).unwrap_or(0) as usize;
        if s > e || e > data_len {
            return Err(PolarError::InvalidInput(format!(
                "{label}: SARC member {i} at {s:#x}..{e:#x} of the data lies outside its {data_len:#x} bytes"
            )));
        }
        let nm = if (attr >> 24) != 0 {
            let o = names + ((attr & 0x00ff_ffff) as usize) * 4;
            let slice = d.get(o..).unwrap_or(&[]);
            let z = memchr::memchr(0, slice).unwrap_or(slice.len());
            String::from_utf8_lossy(&slice[..z]).into_owned()
        } else {
            format!("#{i}")
        };
        out.push((nm, &d[doff + s..doff + e]));
    }
    Ok(out)
}

/// Extract `(path, bytes)` members of a NintendoWare Bezel Engine `.bea` (`SCNE`) archive.
pub fn bea_members(d: &[u8], label: &str) -> Result<Vec<(String, Vec<u8>)>> {
    let n = field_u64(d, 0x20, label)? as usize;
    let arr = field_u64(d, 0x28, label)? as usize;
    let inline = d.get(arr..arr + 4) == Some(b"ASST");
    let mut o = arr;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        if !inline {
            o = field_u64(d, arr + 8 * i, label)? as usize;
        }
        if d.get(o..o + 4) != Some(b"ASST") {
            return Err(PolarError::InvalidInput(format!(
                "{label}: entry {i} @{o:#x} is not an ASST entry"
            )));
        }
        let size = if inline {
            field_u32(d, o + 4, label)? as usize
        } else {
            0x30
        };
        let csz = field_u32(d, o + 0x14, label)? as usize;
        let usz = field_u32(d, o + 0x18, label)? as usize;
        if size < 0x10 {
            return Err(PolarError::InvalidInput(format!(
                "{label}: invalid ASST size {size:#x}"
            )));
        }
        let off = field_u64(d, o + size - 0x10, label)? as usize;
        let nm = field_u64(d, o + size - 8, label)? as usize;
        if inline {
            o += size;
        }
        let nlen = field_u16(d, nm, label)? as usize;
        let path_bytes = span(d, nm + 2, nlen, label)?;
        let path = String::from_utf8_lossy(path_bytes).into_owned();
        let raw = span(d, off, csz, &format!("{label}/{path}"))?;
        let data = if raw.get(..4) == Some(&ZSTD_MAGIC) {
            zstd_decompress(raw, &format!("{label}/{path}"))?
        } else {
            raw.to_vec()
        };
        if data.len() != usz {
            return Err(PolarError::InvalidInput(format!(
                "{label}/{path}: {:#x} bytes, the entry says {usz:#x}",
                data.len()
            )));
        }
        out.push((path, data));
    }
    Ok(out)
}

/// Load `Pack/ZsDic.pack.zs` zstd dictionaries from a RomFS, if present.
pub fn zs_dicts(romfs: &RomFs) -> Result<HashMap<u32, Vec<u8>>> {
    if !romfs.exists("Pack/ZsDic.pack.zs") {
        return Ok(HashMap::new());
    }
    let raw = romfs.read_bytes("Pack/ZsDic.pack.zs")?;
    let d = zstd_decompress(&raw, "/Pack/ZsDic.pack.zs")?;
    let mut out = HashMap::new();
    for (_, m) in sarc_members(&d, "/Pack/ZsDic.pack.zs")? {
        if m.get(..4) == Some(&[0x37, 0xa4, 0x30, 0xec]) {
            if let Some(id) = le_u32(m, 4) {
                out.insert(id, m.to_vec());
            }
        }
    }
    Ok(out)
}

/// Return the zstd dictionary ID named in a frame header, or `0` when none.
pub fn zs_dict_id(d: &[u8]) -> u32 {
    if d.len() <= 5 || d[..4] != ZSTD_MAGIC {
        return 0;
    }
    let fhd = d[4];
    let n = [0usize, 1, 2, 4][(fhd & 3) as usize];
    if n == 0 {
        return 0;
    }
    let o = 6 - ((fhd >> 5) & 1) as usize;
    let Some(s) = d.get(o..o + n) else {
        return 0;
    };
    let mut v = 0u32;
    for (i, &b) in s.iter().enumerate() {
        v |= u32::from(b) << (8 * i);
    }
    v
}

/// Decompress a zstd stream, resolving any frame dictionary from `ctx.zdicts`.
pub fn unzs_bytes(ctx: &ScanContext, d: &[u8], where_label: &str) -> Result<Vec<u8>> {
    let did = zs_dict_id(d);
    if did == 0 {
        zstd_decompress(d, where_label)
    } else if let Some(dict) = ctx.zdicts.get(&did) {
        zstd_decompress_with_dict(d, dict, where_label)
    } else {
        Err(PolarError::InvalidInput(format!(
            "{where_label}: a frame needs zstd dictionary {did}, which Pack/ZsDic.pack.zs does not have"
        )))
    }
}

/// Read the uncompressed size recorded in a zstd or LZ4 frame header, if any.
pub fn frame_size(f: &[u8]) -> Option<u64> {
    if f.get(..4) == Some(&LZ4_FRAME_MAGIC) {
        return if f.len() > 14 && (f[4] & 8) != 0 {
            le_u64(f, 6)
        } else {
            None
        };
    }
    if f.len() <= 5 {
        return None;
    }
    let fhd = f[4];
    let single = ((fhd >> 5) & 1) as usize;
    let n = [single, 2, 4, 8][(fhd >> 6) as usize];
    if n == 0 {
        return None;
    }
    let o = 6 - single + [0usize, 1, 2, 4][(fhd & 3) as usize];
    let s = f.get(o..o + n)?;
    let mut v = 0u64;
    for (i, &b) in s.iter().enumerate() {
        v |= u64::from(b) << (8 * i);
    }
    Some(v + if n == 2 { 256 } else { 0 })
}

/// Decompress an LZ4 frame block-by-block with linked-block 64 KiB dictionary support.
pub fn lz4_frame(f: &[u8], where_label: &str) -> Result<Vec<u8>> {
    if f.len() < 7 {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: truncated LZ4 frame header"
        )));
    }
    let flg = f[4];
    let bd = f[5];
    let bmax_id = (bd >> 4) & 7;
    if (flg >> 6) != 1 || bmax_id < 4 {
        return Err(PolarError::InvalidInput(format!(
            "an LZ4 frame descriptor this reader does not know (FLG {flg:#04x}, BD {bd:#04x})"
        )));
    }
    let bmax = 1usize << (8 + 2 * bmax_id as usize);
    let linked = (flg & 0x20) == 0;
    let mut o = 6 + if (flg & 8) != 0 { 8 } else { 0 } + if (flg & 1) != 0 { 4 } else { 0 } + 1;
    let mut out = Vec::new();
    loop {
        let n_raw = le_u32(f, o).ok_or_else(|| {
            PolarError::InvalidInput("the LZ4 frame ends before its end mark".to_owned())
        })?;
        o += 4;
        if n_raw == 0 {
            return Ok(out);
        }
        let stored = (n_raw >> 31) != 0;
        let n = (n_raw & 0x7fff_ffff) as usize;
        if n > bmax || o.checked_add(n).is_none_or(|e| e > f.len()) {
            return Err(PolarError::InvalidInput(format!(
                "an LZ4 block of {n} bytes (at most {bmax}, {} left)",
                f.len().saturating_sub(o)
            )));
        }
        let b = &f[o..o + n];
        o += n + if (flg & 0x10) != 0 { 4 } else { 0 };
        if stored {
            out.extend_from_slice(b);
        } else if linked && !out.is_empty() {
            let dict_start = out.len().saturating_sub(0x10000);
            let dec = lz4_decompress_block(b, bmax, Some(&out[dict_start..]), where_label)?;
            out.extend_from_slice(&dec);
        } else {
            let dec = lz4_decompress_block(b, bmax, None, where_label)?;
            out.extend_from_slice(&dec);
        }
    }
}

/// Decompress HAL's size-prefixed zstd/LZ4 `.cmp` containers (`shader_split.py::unsized`).
pub fn unsized_frame(ctx: &ScanContext, d: &[u8], where_label: &str) -> Vec<u8> {
    if d.len() < 8 {
        return d.to_vec();
    }
    let n = le_u32(d, 0).unwrap_or(0) as usize;
    let f = &d[4..];
    if let Some(fsz) = frame_size(f) {
        if fsz != n as u64 {
            return d.to_vec();
        }
    }
    let did = zs_dict_id(f);
    let res = if f.get(..4) == Some(&LZ4_FRAME_MAGIC) {
        lz4_frame(f, where_label).map(Some)
    } else if did != 0 && !ctx.zdicts.contains_key(&did) {
        Ok(None)
    } else {
        unzs_bytes(ctx, f, where_label).map(Some)
    };
    let why = match res {
        Ok(Some(dec)) if dec.len() == n => return dec,
        Ok(Some(dec)) => format!(
            "the size prefix says {n} bytes, the frame holds {}",
            dec.len()
        ),
        Ok(None) => {
            format!("the frame needs zstd dictionary {did}, which Pack/ZsDic.pack.zs does not have")
        }
        Err(e) => e.to_string(),
    };
    let _ = ctx.log.emit_red(&format!(
        "{where_label}: a size-prefixed frame that did not open ({why}): the file is read as it is"
    ));
    d.to_vec()
}

/// Validate every gzip member and bound decoded bytes (`shader_split.py::ungzip`).
pub fn ungzip(d: &[u8], label: &str) -> Result<Vec<u8>> {
    let limit = GZIP_FLOOR.max(NEST.saturating_mul(d.len()));
    let mut dec = MultiGzDecoder::new(d);
    let mut out = Vec::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = dec
            .read(&mut buf)
            .map_err(|e| PolarError::InvalidInput(format!("{label}: invalid gzip stream ({e})")))?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > limit {
            return Err(PolarError::InvalidInput(format!(
                "{label}: gzip stream expands beyond its {limit:#x} byte budget"
            )));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}
