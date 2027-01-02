//! GLSLC outputs, NVN shader dumps, MSHD, Bethesda FXP, RFX, GPUCODEONLY, CIVBSF, Needle, PACx 403,
//! Sumo (`MuxFDMR`/`Ninty_NX`/`NVNsh`), Phyre, SHAD, and `raw_shaders` (ARM64 relocation & ADRP pairing).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

use memchr::memmem;
use polar_core::log::LogSink;
use polar_core::{PolarError, Result};

use crate::formats::{lz4_decompress_block, zlib_decompress_one};
use crate::key::{
    be_u32, check, field_u32, field_u64, glslc_stage, le_i32, le_u16, le_u32, le_u64, nvn2_ctl,
    skey, span, sph_stage, KeySkip, ShaderItem, CS_MAGIC, CTL_MAGIC, GFX_MAGIC, GLSLC_MAGIC,
    NVN2_KEY_CTL, STAGES,
};

pub const NEEDLE: &[u8; 8] = b"HNSHV002";
pub const PACX4: &[u8; 8] = b"PACx403L";
pub const PACX4_ROOT: &[u8; 8] = b"PACx402L";
pub const SUMO_NX: &[u8; 16] = b"Ninty_NX\0\0\0\0\0\0\0\0";
pub const NVNSH: &[u8; 6] = b"NVNsh\0";
pub const SUMO_MUX: &[u8; 8] = b"MuxFDMR\x02";
pub const CIVBSF: &[u8; 8] = b"CIVBSF\0\0";

/// Extract MercurySteam `MSHD` paired VS/PS shaders.
pub fn mshd_shaders(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel) = memmem::find(&d[search_from..], &CTL_MAGIC) {
        let c = search_from + rel;
        let nctl = field_u32(
            d,
            c + 0x20,
            &format!("{label} MSHD control section @{c:#x}"),
        )? as usize;
        let after_ctl = c.saturating_add(nctl);
        let g = d
            .get(after_ctl..)
            .and_then(|s| memmem::find(s, &GFX_MAGIC).map(|r| after_ctl + r));
        let Some(g) = g else {
            return Err(PolarError::InvalidInput(format!(
                "{label} MSHD control section @{c:#x}: length {nctl:#x}, no code area header after it"
            )));
        };
        if nctl < 0x880 || g - after_ctl > 0x400 {
            return Err(PolarError::InvalidInput(format!(
                "{label} MSHD control section @{c:#x}: length {nctl:#x}, no code area header after it"
            )));
        }
        let ncode = field_u32(d, c + 0x704, &format!("{label} MSHD @{c:#x}"))? as usize;
        let ctl = span(d, c, nctl, &format!("{label} MSHD @{c:#x} control section"))?;
        let code = span(d, g, ncode, &format!("{label} MSHD @{c:#x} code area"))?;
        if ncode < 0x34 {
            return Err(PolarError::InvalidInput(format!(
                "{label} MSHD @{c:#x}: a code area of {ncode:#x} bytes, shorter than its header"
            )));
        }
        let st = sph_stage(code);
        let expected = if out.len().is_multiple_of(2) {
            "vs"
        } else {
            "ps"
        };
        if st != Some(expected) {
            return Err(PolarError::InvalidInput(format!(
                "{label} MSHD @{c:#x}: stage {} is {st:?}, not alternating vertex / pixel",
                out.len()
            )));
        }
        if let Some(why) = check(expected, ctl, code) {
            return Err(PolarError::InvalidInput(format!(
                "{label} MSHD @{c:#x} {expected}: {why}"
            )));
        }
        let var_idx = out.len() / 2;
        out.push(ShaderItem {
            where_label: format!("{label}#MSHD#var{var_idx}"),
            stage: expected,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
        search_from = g + ncode;
    }
    if !out.len().is_multiple_of(2) {
        return Err(PolarError::InvalidInput(format!(
            "{label} MSHD: {} stages, not in pairs",
            out.len()
        )));
    }
    Ok(out)
}

/// Read host-saved NVN shader dumps (`<key>.ctl` + `<key>.code`) from directory `dir`.
pub fn nvn_dumps(dir: &Path, label: &str, skip: KeySkip, log: &LogSink) -> Vec<ShaderItem> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut names: Vec<String> = fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter_map(|f| {
            let stem = f.strip_suffix(".code")?;
            if dir.join(format!("{stem}.ctl")).is_file() {
                Some(stem.to_owned())
            } else {
                None
            }
        })
        .collect();
    names.sort();

    let mut out = Vec::new();
    let mut bad: BTreeMap<&'static str, usize> = BTreeMap::new();
    for k in &names {
        let ctl_res = fs::read(dir.join(format!("{k}.ctl")));
        let code_res = fs::read(dir.join(format!("{k}.code")));
        let (Ok(mut ctl), Ok(code)) = (ctl_res, code_res) else {
            *bad.entry("a file that could not be read").or_insert(0) += 1;
            continue;
        };
        let nvn2 = nvn2_ctl(&ctl);
        if nvn2 && ctl.len() > 0xd8 {
            ctl.truncate(0xd8);
        }
        let st = if ctl.len() >= 0x24 {
            glslc_stage(&ctl, &code)
        } else {
            None
        };
        let why = if nvn2 && ctl.len() < 0xd8 {
            Some("an NVN2 control section of less than 0xd8 bytes")
        } else if let Some(st) = st {
            check(st, &ctl, &code).or_else(|| {
                if skey(&ctl, &code, skip) != *k {
                    Some("bytes that do not hash to the file name")
                } else {
                    None
                }
            })
        } else {
            Some("no stage")
        };
        if let Some(w) = why {
            *bad.entry(w).or_insert(0) += 1;
            continue;
        }
        if let Some(st) = st {
            out.push(ShaderItem {
                where_label: format!("{label}/{k}"),
                stage: st,
                ctl,
                code,
            });
        }
    }
    if !names.is_empty() {
        let _ = log.emit_line(&format!(
            "{label}: {} of {} saved shaders taken",
            out.len(),
            names.len()
        ));
        for (w, n) in bad {
            let _ = log.emit_red(&format!("{label}: {n} with {w}, left out"));
        }
    }
    out
}

/// GLSLC output header layout `(total_size, section_count, first_section_offset, section_stride)`.
#[inline]
pub fn glslc_layout(d: &[u8], h: usize) -> (usize, usize, usize, usize) {
    if h.saturating_add(0x68) <= d.len()
        && le_u32(d, h + 0x30) == Some(0xc9)
        && le_u32(d, h + 0x44) == Some(0)
    {
        return (
            le_u32(d, h + 0x5c).unwrap_or(0) as usize,
            le_u32(d, h + 0x64).unwrap_or(0) as usize,
            0xa8,
            0x98,
        );
    }
    if h.saturating_add(0x50) <= d.len() {
        (
            le_u32(d, h + 0x44).unwrap_or(0) as usize,
            le_u32(d, h + 0x4c).unwrap_or(0) as usize,
            0x90,
            0x90,
        )
    } else {
        (0, 0, 0x90, 0x90)
    }
}

/// Extract GPU code sections `(ctl, code)` from a GLSLC output header at `h`.
pub fn glslc_section(d: &[u8], h: usize, size: usize) -> Option<Vec<(&[u8], &[u8])>> {
    let (_, n, first, stride) = glslc_layout(d, h);
    if n == 0
        || n > 16
        || h.checked_add(first + stride * n)
            .is_none_or(|e| e > d.len())
    {
        return None;
    }
    let mut secs = Vec::new();
    for i in 0..n {
        let s = h + first + stride * i;
        let ssz = le_u32(d, s)? as usize;
        let soff = le_u32(d, s + 4)? as usize;
        let typ = le_u32(d, s + 8)?;
        if typ != 0 {
            continue;
        }
        let co = le_u32(d, s + 0x30)? as usize;
        let ko = le_u32(d, s + 0x34)? as usize;
        let kn = le_u32(d, s + 0x38)? as usize;
        let cn = le_u32(d, s + 0x3c)? as usize;
        if soff.checked_add(ssz).is_none_or(|e| e > size)
            || co.checked_add(cn).is_none_or(|e| e > ssz)
            || ko.checked_add(kn).is_none_or(|e| e > ssz)
        {
            return None;
        }
        let base = h.checked_add(soff)?;
        let ctl = d.get(base + co..base + co + cn)?;
        let code = d.get(base + ko..base + ko + kn)?;
        secs.push((ctl, code));
    }
    Some(secs)
}

/// Extract a multi-stage GLSLC program at `h` (paired with `#var`).
pub fn glslc_program(d: &[u8], h: usize, size: usize, label: &str) -> Vec<ShaderItem> {
    let Some(secs) = glslc_section(d, h, size) else {
        return Vec::new();
    };
    if secs.len() < 2 {
        return Vec::new();
    }
    let mut sts = Vec::with_capacity(secs.len());
    let mut seen_st = HashSet::new();
    for &(ctl, code) in &secs {
        let Some(st) = glslc_stage(ctl, code) else {
            return Vec::new();
        };
        if !seen_st.insert(st) || check(st, ctl, code).is_some() {
            return Vec::new();
        }
        sts.push(st);
    }
    sts.into_iter()
        .zip(secs)
        .map(|(st, (ctl, code))| ShaderItem {
            where_label: format!("{label}#GLSLC@{h:#x}#var"),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        })
        .collect()
}

/// Extract GLSLC compiler outputs from `d` (single-stage or multi-stage, Maxwell or NVN2).
pub fn glslc_shaders(
    d: &[u8],
    label: &str,
    need: bool,
    skip: &[(usize, usize)],
    offsets: Option<&[usize]>,
    mut ranges: Option<&mut Vec<(usize, usize)>>,
) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    let cand_owned;
    let candidates: &[usize] = match offsets {
        Some(offs) => offs,
        None => {
            cand_owned = memmem::find_iter(d, &GLSLC_MAGIC).collect::<Vec<usize>>();
            &cand_owned
        }
    };

    for &h in candidates {
        if skip.iter().any(|&(a, b)| a <= h && h < b) {
            continue;
        }
        if h.saturating_add(0x48) > d.len() {
            continue;
        }
        let (size, _, first, _) = glslc_layout(d, h);
        if first == 0xa8 {
            if size == 0 || size > d.len() - h {
                continue;
            }
            let secs = glslc_section(d, h, size).unwrap_or_default();
            let progs = if secs.len() > 1 {
                glslc_program(d, h, size, label)
            } else if let Some(&(ctl, code)) = secs.first() {
                if let Some(st) = glslc_stage(ctl, code) {
                    if check(st, ctl, code).is_none() {
                        vec![ShaderItem {
                            where_label: format!("{label}#GLSLC@{h:#x}"),
                            stage: st,
                            ctl: ctl.to_vec(),
                            code: code.to_vec(),
                        }]
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            if !progs.is_empty() {
                if let Some(ref mut r) = ranges {
                    r.push((h, h + size));
                }
                out.extend(progs);
            }
            continue;
        }

        if size <= 0x760 || size > d.len() - h {
            continue;
        }
        let end = h + size;
        let Some(rel_c) = memmem::find(&d[h..end], &CTL_MAGIC) else {
            continue;
        };
        let c = h + rel_c;
        if c + 4 < end && memmem::find(&d[c + 4..end], &CTL_MAGIC).is_some() {
            let progs = glslc_program(d, h, size, label);
            if !progs.is_empty() {
                if let Some(ref mut r) = ranges {
                    r.push((h, end));
                }
                out.extend(progs);
            }
            continue;
        }

        let (nctl, ncode) = if c + 0x708 <= end {
            (
                le_u32(d, c + 0x20).unwrap_or(0) as usize,
                le_u32(d, c + 0x704).unwrap_or(0) as usize,
            )
        } else {
            (0, 0)
        };
        let mut ctl_slice: &[u8] = if nctl >= 0x760
            && (nctl & 3) == 0
            && c.checked_add(nctl)
                .and_then(|x| x.checked_add(ncode))
                .is_some_and(|e| e <= end)
        {
            &d[c..c + nctl]
        } else {
            &[]
        };
        let mut code_slice: &[u8] = if !ctl_slice.is_empty() {
            &d[c + nctl..c + nctl + ncode]
        } else {
            &[]
        };
        let mut st = if !ctl_slice.is_empty() {
            glslc_stage(ctl_slice, code_slice)
        } else {
            None
        };
        let direct_headed =
            matches!(code_slice.get(..4), Some(m) if m == CS_MAGIC || m == GFX_MAGIC);
        if st.is_none()
            || !direct_headed
            || st.is_some_and(|s| check(s, ctl_slice, code_slice).is_some())
        {
            if let Some(sec) = glslc_section(d, h, size) {
                if sec.len() == 1 {
                    let (sctl, scode) = sec[0];
                    if let Some(sst) = glslc_stage(sctl, scode) {
                        if check(sst, sctl, scode).is_none() {
                            ctl_slice = sctl;
                            code_slice = scode;
                            st = Some(sst);
                        }
                    }
                }
            }
            if st.is_none_or(|s| check(s, ctl_slice, code_slice).is_some()) {
                continue;
            }
        }
        if let Some(st) = st {
            if let Some(ref mut r) = ranges {
                r.push((h, end));
            }
            out.push(ShaderItem {
                where_label: format!("{label}#GLSLC@{h:#x}"),
                stage: st,
                ctl: ctl_slice.to_vec(),
                code: code_slice.to_vec(),
            });
        }
    }

    if out.is_empty() && need {
        return Err(PolarError::InvalidInput(format!(
            "{label}: no GLSLC output"
        )));
    }
    Ok(out)
}

/// Extract Needle `HNSHV002` shader containers (Maxwell & NVN2).
pub fn needle_shaders(d: &[u8], label: &str, offsets: Option<&[usize]>) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    let cand_owned;
    let candidates: &[usize] = match offsets {
        Some(offs) => offs,
        None => {
            cand_owned = memmem::find_iter(d, NEEDLE).collect::<Vec<usize>>();
            &cand_owned
        }
    };
    let min_record = 0x98 + NVN2_KEY_CTL;
    for &h in candidates {
        if h.saturating_add(12) > d.len() {
            continue;
        }
        let size = be_u32(d, h + 8).unwrap_or(0) as usize;
        if size < min_record || size > d.len() - h {
            continue;
        }
        let end = h + size;
        let mut scan_from = h + 12;
        while let Some(rel) = memmem::find(&d[scan_from..end], &CTL_MAGIC) {
            let c = scan_from + rel;
            let is_nvn2 = nvn2_ctl(&d[c..end.min(c + NVN2_KEY_CTL)]);
            let (desc, cmin, own) = if is_nvn2 {
                (0x98usize, NVN2_KEY_CTL, 0x30usize)
            } else {
                (0x90usize, 0x760usize, 0x20usize)
            };
            if size < desc + cmin {
                break;
            }
            if c < h + 12 + desc || c + cmin > end {
                return Err(PolarError::InvalidInput(format!(
                    "{label} NEEDLE @{h:#x}: incomplete NVN section at {c:#x}"
                )));
            }
            let s = c - desc;
            let co = le_u32(d, s + 0x30).unwrap_or(0) as usize;
            let ko = le_u32(d, s + 0x34).unwrap_or(0) as usize;
            let kn = le_u32(d, s + 0x38).unwrap_or(0) as usize;
            let cn = le_u32(d, s + 0x3c).unwrap_or(0) as usize;
            let ctl_own = le_u32(d, c + own).unwrap_or(0) as usize;
            if co != desc || cn < cmin || cn != ctl_own {
                return Err(PolarError::InvalidInput(format!(
                    "{label} NEEDLE @{h:#x}: invalid control offset or control length at {s:#x}"
                )));
            }
            if ko < co.saturating_add(cn)
                || kn == 0
                || co.saturating_add(cn).max(ko.saturating_add(kn)) > end - s
            {
                return Err(PolarError::InvalidInput(format!(
                    "{label} NEEDLE @{h:#x}: NVN section at {s:#x} is outside its HNSHV002 container"
                )));
            }
            let ctl = &d[c..c + cn];
            let code = &d[s + ko..s + ko + kn];
            let st = glslc_stage(ctl, code).ok_or_else(|| {
                PolarError::InvalidInput(format!(
                    "{label} NEEDLE @{h:#x}: NVN section at {s:#x}: unknown shader stage"
                ))
            })?;
            if let Some(why) = check(st, ctl, code) {
                return Err(PolarError::InvalidInput(format!(
                    "{label} NEEDLE @{h:#x}: NVN section at {s:#x}: {why}"
                )));
            }
            out.push(ShaderItem {
                where_label: format!("{label}#NEEDLE@{s:#x}"),
                stage: st,
                ctl: ctl.to_vec(),
                code: code.to_vec(),
            });
            scan_from = s + ko + kn;
        }
    }
    Ok(out)
}

fn pacx4_unchunk(
    d: &[u8],
    mut at: usize,
    chunks: &[(usize, usize)],
    expected: usize,
    where_label: &str,
) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(expected);
    for &(c, u) in chunks {
        let raw = span(d, at, c, where_label)?;
        if c == u {
            out.extend_from_slice(raw);
        } else {
            out.extend_from_slice(&lz4_decompress_block(raw, u, None, where_label)?);
        }
        at += c;
    }
    if out.len() != expected {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: its chunks give {:#x} bytes, its length is {expected:#x}",
            out.len()
        )));
    }
    Ok(out)
}

/// Unpack Hedgehog Engine 2 `PACx403L` archives containing shader types.
pub fn pacx4_parts(d: &[u8], label: &str) -> Result<Vec<(String, Vec<u8>)>> {
    span(d, 0x10, 12, &format!("{label}: PACx 403 header"))?;
    let roff = le_u32(d, 0x10).unwrap_or(0) as usize;
    let rstored = le_u32(d, 0x14).unwrap_or(0) as usize;
    let rlen = le_u32(d, 0x18).unwrap_or(0) as usize;
    let deps = field_u32(d, 0x20, &format!("{label}: PACx 403 header"))? as usize;
    let ctab = field_u32(d, 0x24, &format!("{label}: PACx 403 header"))? as usize;
    let n = field_u32(
        d,
        0x30 + deps,
        &format!("{label}: PACx 403 root chunk table"),
    )? as usize;
    if n == 0 || 4 + 8 * n > ctab {
        return Err(PolarError::InvalidInput(format!(
            "{label}: PACx 403 root chunk count {n} in a table of {ctab:#x} bytes"
        )));
    }
    let mut chunks = Vec::with_capacity(n);
    let mut sum_c = 0usize;
    for i in 0..n {
        let c = field_u32(d, 0x34 + deps + 8 * i, label)? as usize;
        let u = field_u32(d, 0x34 + deps + 8 * i + 4, label)? as usize;
        sum_c = sum_c.saturating_add(c);
        chunks.push((c, u));
    }
    if sum_c != rstored {
        return Err(PolarError::InvalidInput(format!(
            "{label}: the PACx 403 root chunks do not add up to its stored length {rstored:#x}"
        )));
    }
    let root = pacx4_unchunk(d, roff, &chunks, rlen, &format!("{label}: PACx 403 root"))?;
    if root.get(..8) != Some(PACX4_ROOT) {
        return Err(PolarError::InvalidInput(format!(
            "{label}: the PACx 403 root is not a PACx 402 archive"
        )));
    }
    if memmem::find(&root, b"Shader").is_none() {
        return Ok(Vec::new());
    }
    let trees = field_u32(&root, 0x10, label)? as usize;
    let info = field_u32(&root, 0x14, label)? as usize;
    let mut out = vec![("root".to_owned(), root)];
    if info == 0 {
        return Ok(out);
    }
    let root_ref = &out[0].1;
    let blk_hdr = span(
        root_ref,
        0x30 + trees,
        16,
        &format!("{label}: PACx 403 block table"),
    )?;
    let nb = le_u64(blk_hdr, 0).unwrap_or(0) as usize;
    let tab = le_u64(blk_hdr, 8).unwrap_or(0) as usize;
    let mut blocks = Vec::with_capacity(nb);
    let mut info_check = 0x10usize;
    for i in 0..nb {
        let b = span(
            root_ref,
            tab + 0x20 * i,
            0x20,
            &format!("{label}: PACx 403 block {i}"),
        )?;
        let name = le_u64(b, 0).unwrap_or(0) as usize;
        let stored = le_u32(b, 8).unwrap_or(0) as usize;
        let ln = le_u32(b, 12).unwrap_or(0) as usize;
        let off = le_u32(b, 16).unwrap_or(0) as usize;
        let nch = le_u32(b, 20).unwrap_or(0) as usize;
        let cptr = le_u64(b, 24).unwrap_or(0) as usize;
        info_check = info_check.saturating_add(0x20 + 8 * nch);
        blocks.push((name, stored, ln, off, nch, cptr));
    }
    if info_check != info {
        return Err(PolarError::InvalidInput(format!(
            "{label}: the PACx 403 block table is not {info:#x} bytes"
        )));
    }
    let mut extra = Vec::with_capacity(blocks.len());
    for (i, (name, stored, ln, off, nch, cptr)) in blocks.into_iter().enumerate() {
        let nm = if name < root_ref.len() {
            let s = &root_ref[name..];
            let z = memchr::memchr(0, s).unwrap_or(s.len());
            String::from_utf8_lossy(&s[..z]).into_owned()
        } else {
            i.to_string()
        };
        let mut cks = Vec::with_capacity(nch);
        let mut sum_s = 0usize;
        for k in 0..nch {
            let c_bytes = span(
                root_ref,
                cptr + 8 * k,
                8,
                &format!("{label}/{nm}: chunk {k}"),
            )?;
            let c = le_u32(c_bytes, 0).unwrap_or(0) as usize;
            let u = le_u32(c_bytes, 4).unwrap_or(0) as usize;
            sum_s = sum_s.saturating_add(c);
            cks.push((c, u));
        }
        if sum_s != stored {
            return Err(PolarError::InvalidInput(format!(
                "{label}/{nm}: the chunks do not add up to the block's stored length {stored:#x}"
            )));
        }
        let part = pacx4_unchunk(d, off, &cks, ln, &format!("{label}/{nm}"))?;
        extra.push((nm, part));
    }
    out.extend(extra);
    Ok(out)
}

/// Extract Sumo Digital `MuxFDMR` v2 zlib streams.
pub fn sumo_members(d: &[u8], label: &str) -> Result<Vec<(String, Vec<u8>)>> {
    if d.len() < 44 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: truncated MuxFDMR header"
        )));
    }
    let mut head = le_u32(d, 8).unwrap_or(0) as usize;
    let n = d[18] as usize;
    if d[17] != 2 || (n != 1 && n != 2) || head != 44 + 4 * n || head > d.len() {
        return Err(PolarError::InvalidInput(format!(
            "{label}: unsupported MuxFDMR layout"
        )));
    }
    let mut sizes = Vec::with_capacity(n);
    let mut total = 0usize;
    for i in 0..n {
        let s = le_u32(d, 40 + 4 * i).unwrap_or(0) as usize;
        total = total.saturating_add(s);
        sizes.push(s);
    }
    if head + total != d.len() {
        return Err(PolarError::InvalidInput(format!(
            "{label}: MuxFDMR streams do not fit the file"
        )));
    }
    let mut out = Vec::with_capacity(n);
    for (i, size) in sizes.into_iter().enumerate() {
        let expected = le_u32(d, 24 + 8 * i).unwrap_or(0) as usize;
        let slice = &d[head..head + size];
        let Some((raw, consumed)) = zlib_decompress_one(slice, expected) else {
            return Err(PolarError::InvalidInput(format!(
                "{label}: MuxFDMR stream {i} length does not match its header"
            )));
        };
        if consumed != size || raw.len() != expected {
            return Err(PolarError::InvalidInput(format!(
                "{label}: MuxFDMR stream {i} length does not match its header"
            )));
        }
        out.push((format!("#MUX{i}"), raw));
        head += size;
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn sumo_program(
    d: &[u8],
    base: usize,
    size: usize,
    co: usize,
    ko: usize,
    cn: usize,
    kn: usize,
    label: String,
    expected_stage: Option<&'static str>,
) -> Result<ShaderItem> {
    let disjoint = co.saturating_add(cn) <= ko || ko.saturating_add(kn) <= co;
    if size < 0x34
        || base.checked_add(size).is_none_or(|e| e > d.len())
        || cn < 0x760
        || kn < 0x40
        || co.min(ko) < 0x34
        || co.saturating_add(cn).max(ko.saturating_add(kn)) > size
        || !disjoint
    {
        return Err(PolarError::InvalidInput(format!(
            "{label}: shader ranges do not fit the container"
        )));
    }
    let ctl = &d[base + co..base + co + cn];
    let code = &d[base + ko..base + ko + kn];
    let st = glslc_stage(ctl, code)
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: invalid shader stage")))?;
    if expected_stage.is_some_and(|exp| exp != st) {
        return Err(PolarError::InvalidInput(format!(
            "{label}: invalid shader stage"
        )));
    }
    if let Some(why) = check(st, ctl, code) {
        return Err(PolarError::InvalidInput(format!("{label}: {why}")));
    }
    Ok(ShaderItem {
        where_label: label,
        stage: st,
        ctl: ctl.to_vec(),
        code: code.to_vec(),
    })
}

/// Extract Sumo Digital `Ninty_NX` and `NVNsh` v1 shader containers.
pub fn sumo_shaders(
    d: &[u8],
    label: &str,
    sumo_offsets: Option<&[usize]>,
    nvnsh_offsets: Option<&[usize]>,
) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    let sumo_owned: Vec<usize>;
    let sumo_cands: &[usize] = match sumo_offsets {
        Some(o) => o,
        None => {
            sumo_owned = memmem::find_iter(d, SUMO_NX).collect();
            &sumo_owned
        }
    };
    for &at in sumo_cands {
        if at < 0x30 {
            continue;
        }
        let r = at - 0x30;
        let rel = le_u64(d, r + 0x28).unwrap_or(u64::MAX) as usize;
        if rel > r {
            continue;
        }
        let base = r - rel;
        if r < base + 0x38 {
            continue;
        }
        let size = le_u64(d, base + 8).unwrap_or(0) as usize;
        if r + 0x40 > base.saturating_add(size) || base.saturating_add(size) > d.len() {
            continue;
        }
        if le_u32(d, base + 4) != Some(1) {
            return Err(PolarError::InvalidInput(format!(
                "{label}: unsupported Ninty_NX container version"
            )));
        }
        let co = le_u64(d, r).unwrap_or(0) as usize;
        let ko = le_u64(d, r + 8).unwrap_or(0) as usize;
        let cn = le_u32(d, r + 16).unwrap_or(0) as usize;
        let kn = le_u32(d, r + 20).unwrap_or(0) as usize;
        out.push(sumo_program(
            d,
            base,
            size,
            co,
            ko,
            cn,
            kn,
            format!("{label}#SUMO@{r:#x}"),
            None,
        )?);
    }

    let nvnsh_owned: Vec<usize>;
    let nvnsh_cands: &[usize] = match nvnsh_offsets {
        Some(o) => o,
        None => {
            nvnsh_owned = memmem::find_iter(d, NVNSH).collect();
            &nvnsh_owned
        }
    };
    for &h in nvnsh_cands {
        if h.saturating_add(0x34) > d.len() {
            continue;
        }
        let size = le_u32(d, h + 8).unwrap_or(0) as usize;
        if size < 0x34 || size > d.len() - h {
            continue;
        }
        if le_u16(d, h + 6) != Some(1) {
            return Err(PolarError::InvalidInput(format!(
                "{label}: unsupported NVNsh version"
            )));
        }
        let stage_idx = le_u32(d, h + 28).unwrap_or(u32::MAX) as usize;
        let Some(&st) = STAGES.get(stage_idx) else {
            return Err(PolarError::InvalidInput(format!(
                "{label}: invalid NVNsh stage {stage_idx}"
            )));
        };
        let co = le_u32(d, h + 32).unwrap_or(0) as usize;
        let ko = le_u32(d, h + 36).unwrap_or(0) as usize;
        let kn = le_u32(d, h + 40).unwrap_or(0) as usize;
        let cn = le_u32(d, h + 44).unwrap_or(0) as usize;
        out.push(sumo_program(
            d,
            h,
            size,
            co,
            ko,
            cn,
            kn,
            format!("{label}#NVNSH@{h:#x}"),
            Some(st),
        )?);
    }
    Ok(out)
}

/// True when `code` looks like Maxwell compute SASS (scheduling words have bit 63 == 0 and at least one EXIT `0xe30`).
pub fn is_maxwell_cs(ctl: &[u8], code: &[u8]) -> bool {
    let s = if code.get(..4) == Some(&CS_MAGIC) {
        0x100usize
    } else {
        0usize
    };
    if code.len() < s + 32 || !(code.len() - s).is_multiple_of(8) {
        return false;
    }
    let c1 = le_u32(ctl, 0x700).unwrap_or(0) as usize;
    let e = if s < c1 && c1 <= code.len() {
        c1
    } else {
        code.len()
    };
    if e.saturating_sub(s) < 32 {
        return false;
    }
    let mut i = s;
    while i + 8 <= e {
        if (le_u64(code, i).unwrap_or(u64::MAX) >> 63) != 0 {
            return false;
        }
        i += 32;
    }
    let mut j = s;
    while j + 8 <= e {
        if !(j - s).is_multiple_of(32) && (le_u64(code, j).unwrap_or(0) >> 52) == 0xe30 {
            return true;
        }
        j += 8;
    }
    false
}

/// Extract PhyreEngine NVN shaders (code immediately precedes control).
pub fn phyre_shaders(d: &[u8], label: &str) -> Vec<ShaderItem> {
    let mut out = Vec::new();
    for c in memmem::find_iter(d, &CTL_MAGIC) {
        if c + 0x708 > d.len() {
            continue;
        }
        let cn = le_u32(d, c + 0x20).unwrap_or(0) as usize;
        let kn = le_u32(d, c + 0x704).unwrap_or(0) as usize;
        if kn > c || cn < 0x760 || c.checked_add(cn).is_none_or(|e| e > d.len()) {
            continue;
        }
        let k = c - kn;
        let ctl = &d[c..c + cn];
        let code = &d[k..c];
        let st = if kn >= 0x80 && code.get(..4) == Some(&GFX_MAGIC) {
            sph_stage(code)
        } else if kn >= 0x20 && is_maxwell_cs(ctl, code) {
            Some("cs")
        } else {
            None
        };
        if let Some(st) = st {
            if check(st, ctl, code).is_none() {
                out.push(ShaderItem {
                    where_label: format!("{label}#PHYRE@{k:#x}"),
                    stage: st,
                    ctl: ctl.to_vec(),
                    code: code.to_vec(),
                });
            }
        }
    }
    out
}

/// Bethesda `.fxp` shader packages (The Elder Scrolls V: Skyrim's `shaders011.fxp` inside
/// `Skyrim - Shaders.bsa`): a record header per shader (a `0x11223344` word in it), then the
/// control section immediately followed by its code area, one single-stage shader per record,
/// of any stage (the records are not vertex/pixel pairs). A control section starts with
/// `CTL_MAGIC`, `+0x20` its length and `+0x704` the code area length at its end; the triple
/// check (control magic, code header via `glslc_stage`, `check`) rejects any magic inside
/// instructions or asset data.
pub fn fxp_shaders(d: &[u8], label: &str) -> Vec<ShaderItem> {
    let mut out = Vec::new();
    for c in memmem::find_iter(d, &CTL_MAGIC) {
        if c + 0x708 > d.len() {
            continue;
        }
        let nctl = le_u32(d, c + 0x20).unwrap_or(0) as usize;
        let n = le_u32(d, c + 0x704).unwrap_or(0) as usize;
        if !(0x760..=(1 << 16)).contains(&nctl)
            || !(0x80..=(1 << 22)).contains(&n)
            || c.checked_add(nctl)
                .and_then(|e| e.checked_add(n))
                .is_none_or(|e| e > d.len())
        {
            continue;
        }
        let ctl = &d[c..c + nctl];
        let code = &d[c + nctl..c + nctl + n];
        let Some(st) = glslc_stage(ctl, code) else {
            continue;
        };
        if check(st, ctl, code).is_some() {
            continue;
        }
        out.push(ShaderItem {
            where_label: format!("{label}#FXP@{c:#x}"),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
    }
    out
}

/// Remedy `RFX ` compiled shader archives (alternating VS/PS code + control pairs).
pub fn rfx_shaders(d: &[u8], label: &str) -> Vec<ShaderItem> {
    let mut out = Vec::new();
    for c in memmem::find_iter(d, &CTL_MAGIC) {
        if c + 0x708 > d.len() {
            continue;
        }
        let nctl = le_u32(d, c + 0x20).unwrap_or(0) as usize;
        let n = le_u32(d, c + 0x704).unwrap_or(0) as usize;
        if !(0x760..=(1 << 16)).contains(&nctl)
            || !(0x80..=(1 << 22)).contains(&n)
            || c.checked_add(nctl).is_none_or(|e| e > d.len())
            || n > c
        {
            continue;
        }
        let ctl = &d[c..c + nctl];
        let code = &d[c - n..c];
        let Some(st) = glslc_stage(ctl, code) else {
            continue;
        };
        if check(st, ctl, code).is_some() {
            continue;
        }
        let var = out.len() / 2;
        out.push(ShaderItem {
            where_label: format!("{label}#RFX#var{var}"),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
    }
    out
}

/// Ubisoft Anvil `GPUCODEONLY` code-only shader archives.
pub fn gpu_codeonly_shaders(d: &[u8], label: &str) -> Vec<ShaderItem> {
    let mut out = Vec::new();
    for c in memmem::find_iter(d, &CTL_MAGIC) {
        if c + 0x708 > d.len() {
            continue;
        }
        let nctl = le_u32(d, c + 0x20).unwrap_or(0) as usize;
        let n = le_u32(d, c + 0x704).unwrap_or(0) as usize;
        if !(0x760..=(1 << 16)).contains(&nctl)
            || !(0x80..=(1 << 22)).contains(&n)
            || c.checked_add(nctl).is_none_or(|e| e > d.len())
            || n + 4 > c
        {
            continue;
        }
        let k = c - 4 - n;
        let ctl = &d[c..c + nctl];
        let code = &d[k..c - 4];
        if let Some(st) = glslc_stage(ctl, code) {
            if check(st, ctl, code).is_none() {
                out.push(ShaderItem {
                    where_label: format!("{label}#GPU@{c:#x}"),
                    stage: st,
                    ctl: ctl.to_vec(),
                    code: code.to_vec(),
                });
            }
        }
    }
    out
}

/// Firaxis `CIVBSF\0\0` shader library (revisions `0x1118` and `0x1218`).
pub fn civbsf_shaders(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let where_s = format!("{label} CIVBSF");
    span(d, 0, 0x90, &where_s)?;
    let version = field_u32(d, 8, &where_s)?;
    let size = field_u32(d, 0xc, &where_s)? as usize;
    if size != d.len() {
        return Err(PolarError::InvalidInput(format!(
            "{where_s}: file size {size:#x} does not match {:#x} bytes",
            d.len()
        )));
    }
    let table = field_u64(d, 0x20, &where_s)? as usize;
    let count = field_u32(d, 0x68, &where_s)? as usize;
    if table < 0x90 {
        return Err(PolarError::InvalidInput(format!(
            "{where_s}: shader table overlaps the header"
        )));
    }
    if version != 0x1118 && version != 0x1218 {
        return Err(PolarError::InvalidInput(format!(
            "{where_s}: unknown revision {version:#x}"
        )));
    }

    let try_pair = |entry: usize| -> Option<(usize, usize, usize, usize, usize)> {
        let descriptor = le_u64(d, entry.checked_add(8)?)? as usize;
        if descriptor < 0x90 || descriptor.checked_add(16)? > d.len() {
            return None;
        }
        let off = le_u64(d, descriptor)? as usize;
        let ln = le_u64(d, descriptor + 8)? as usize;
        if off < 0x90 || ln < 16 || off.checked_add(ln)? > d.len() {
            return None;
        }
        let tag = le_u32(d, off)?;
        let ncode = le_u32(d, off + 4)? as usize;
        let nctl = le_u32(d, off + 8)? as usize;
        if tag == 0xff00_ff00 && 16usize.checked_add(ncode)?.checked_add(nctl)? == ln {
            Some((descriptor, off, ln, ncode, nctl))
        } else {
            None
        }
    };

    let probe_cnt = count.min(4);
    let stride =
        if version == 0x1218 || (0..probe_cnt).all(|i| try_pair(table + i * 0x50).is_some()) {
            0x50usize
        } else {
            0x48usize
        };
    let tbl_bytes = count
        .checked_mul(stride)
        .ok_or_else(|| PolarError::InvalidInput(format!("{where_s} shader table overflow")))?;
    span(d, table, tbl_bytes, &format!("{where_s} shader table"))?;

    let mut out = Vec::new();
    for i in 0..count {
        let entry = table + i * stride;
        let source = format!("{label} CIVBSF shader {i}");
        let descriptor = field_u64(d, entry + 8, &source)? as usize;
        if let Some((_, off, ln, ncode, _nctl)) = try_pair(entry) {
            let payload = span(d, off, ln, &source)?;
            let code = &payload[16..16 + ncode];
            let ctl = &payload[16 + ncode..];
            let st = glslc_stage(ctl, code).ok_or_else(|| {
                PolarError::InvalidInput(format!("{source}: unknown shader stage"))
            })?;
            if let Some(why) = check(st, ctl, code) {
                return Err(PolarError::InvalidInput(format!("{source}: {why}")));
            }
            out.push(ShaderItem {
                where_label: format!("{label}#CIVBSF@{entry:#x}"),
                stage: st,
                ctl: ctl.to_vec(),
                code: code.to_vec(),
            });
            continue;
        }
        if version == 0x1118 {
            span(
                d,
                descriptor,
                0x40,
                &format!("{source} platform descriptors"),
            )?;
            for platform in 0..4u32 {
                let p_at = descriptor + (platform as usize) * 16;
                let offset = field_u64(d, p_at, &source)? as usize;
                let length = field_u32(d, p_at + 8, &source)? as usize;
                let kind = field_u32(d, p_at + 12, &source)?;
                if kind != platform {
                    return Err(PolarError::InvalidInput(format!(
                        "{source}: platform descriptor {platform} has kind {kind}"
                    )));
                }
                let payload = span(
                    d,
                    offset,
                    length,
                    &format!("{source} platform {platform} data"),
                )?;
                if platform != 3 {
                    continue;
                }
                span(payload, 0, 0x28, &format!("{source} NVBC"))?;
                if payload.get(..8) != Some(b"NVBC\0\0\0\0") {
                    return Err(PolarError::InvalidInput(format!(
                        "{source}: unknown NVBC tag"
                    )));
                }
                let nout = le_u64(payload, 8).unwrap_or(0) as usize;
                let nrefl = le_u64(payload, 16).unwrap_or(0) as usize;
                if 0x28usize
                    .checked_add(nout)
                    .and_then(|x| x.checked_add(nrefl))
                    != Some(length)
                {
                    return Err(PolarError::InvalidInput(format!(
                        "{source}: NVBC output and reflection lengths do not match the data size"
                    )));
                }
                let output = &payload[0x28..0x28 + nout];
                if output.get(..4) != Some(&GLSLC_MAGIC) || glslc_layout(output, 0).0 != nout {
                    return Err(PolarError::InvalidInput(format!(
                        "{source}: invalid NVBC GLSLC output length or tag"
                    )));
                }
                out.extend(glslc_shaders(
                    output,
                    &format!("{label}#CIVBSF@{entry:#x}"),
                    true,
                    &[],
                    None,
                    None,
                )?);
            }
            continue;
        }
        let offset = field_u64(d, descriptor, &source)? as usize;
        let length = field_u64(d, descriptor + 8, &source)? as usize;
        let payload = span(d, offset, length, &source)?;
        let tag = field_u32(payload, 0, &source)?;
        let ncode = field_u32(payload, 4, &source)? as usize;
        let nctl = field_u32(payload, 8, &source)? as usize;
        if tag != 0xff00_ff00 {
            return Err(PolarError::InvalidInput(format!(
                "{source}: unknown data tag {tag:#x}"
            )));
        }
        if 16usize.checked_add(ncode).and_then(|x| x.checked_add(nctl)) != Some(length) {
            return Err(PolarError::InvalidInput(format!(
                "{source}: code and control lengths do not match the data size"
            )));
        }
        let code = &payload[16..16 + ncode];
        let ctl = &payload[16 + ncode..];
        let st = glslc_stage(ctl, code)
            .ok_or_else(|| PolarError::InvalidInput(format!("{source}: unknown shader stage")))?;
        if let Some(why) = check(st, ctl, code) {
            return Err(PolarError::InvalidInput(format!("{source}: {why}")));
        }
        out.push(ShaderItem {
            where_label: format!("{label}#CIVBSF@{entry:#x}"),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
    }
    Ok(out)
}

/// Diablo II: Resurrected SHAD record at `d[at..end]`.
pub fn shad_record(d: &[u8], at: usize, end: usize) -> Option<(&[u8], &[u8])> {
    if at.checked_add(0x14)? > end || end > d.len() {
        return None;
    }
    let w0 = le_u32(d, at)?;
    let w1 = le_u32(d, at + 4)? as usize;
    let w2 = le_u32(d, at + 8)? as usize;
    let w3 = le_u32(d, at + 12)? as usize;
    let w4 = le_u32(d, at + 16)?;
    if w0 != 5
        || w4 != 4
        || w2 != w3.checked_add(0xc)?
        || at.checked_add(0x14)?.checked_add(w3)?.checked_add(w1)? != end
    {
        return None;
    }
    Some((&d[at + 0x14 + w3..end], &d[at + 0x14..at + 0x14 + w3]))
}

/// Find a unique adjacent code area for an unreferenced control section (`shader_split.py::adjacent_shader`).
pub fn adjacent_shader(
    d: &[u8],
    c: usize,
    start: usize,
    end: usize,
) -> Option<(usize, &'static str, &[u8], &[u8])> {
    let end = end.min(d.len());
    if c < start || c.saturating_add(0x760) > end {
        return None;
    }
    let cn = le_u32(d, c + 0x20)? as usize;
    let kn = le_u32(d, c + 0x704)? as usize;
    if cn < 0x760 || c.checked_add(cn)? > end || kn < 8 {
        return None;
    }
    let ctl = &d[c..c + cn];
    let has_exit = |st: &str, code: &[u8]| -> bool { st == "cs" && is_maxwell_cs(ctl, code) };
    let aligned = (c + cn + 15) & !15;
    let mut offs = Vec::with_capacity(3);
    offs.push(c + cn);
    if aligned != c + cn
        && (c & 3) == 0
        && (d
            .get(c + cn..aligned)
            .is_some_and(|s| s.iter().all(|&b| b == 0))
            || matches!(d.get(aligned..aligned + 4), Some(m) if m == GFX_MAGIC || m == CS_MAGIC))
    {
        offs.push(aligned);
    }
    if c >= kn {
        let before = c - kn;
        if !offs.contains(&before) {
            offs.push(before);
        }
    }

    let mut candidates = Vec::new();
    for k in offs {
        if k < start || k.checked_add(kn).is_none_or(|e| e > end) {
            continue;
        }
        let code = &d[k..k + kn];
        if memmem::find(code, &CTL_MAGIC).is_some() {
            continue;
        }
        let Some(st) = glslc_stage(ctl, code) else {
            continue;
        };
        if st == "cs"
            && code.get(..4) != Some(&CS_MAGIC)
            && (code.iter().all(|&b| b == 0) || ((c & 3) != 0 && !has_exit(st, code)))
        {
            continue;
        }
        if check(st, ctl, code).is_none() {
            candidates.push((k, st, ctl, code));
        }
    }
    if candidates.len() > 1 {
        let headed: Vec<_> = candidates
            .iter()
            .copied()
            .filter(|v| matches!(v.3.get(..4), Some(m) if m == GFX_MAGIC || m == CS_MAGIC))
            .collect();
        if headed.len() == 1 {
            return Some(headed[0]);
        }
        candidates.retain(|v| has_exit(v.1, v.3));
    }
    if candidates.len() == 1 {
        Some(candidates[0])
    } else {
        None
    }
}

/// Extract relative relocations (`R_AARCH64_RELATIVE` + `DT_RELR`) from an NSO image.
pub fn rel_targets(img: &[u8]) -> HashMap<usize, usize> {
    let mut out = HashMap::new();
    let Some(m) = le_u32(img, 4).map(|v| v as usize) else {
        return out;
    };
    let Some(rel_dyn) = le_i32(img, m.saturating_add(4)) else {
        return out;
    };
    let Ok(mut o) = usize::try_from(m as i64 + i64::from(rel_dyn)) else {
        return out;
    };
    let mut tags: HashMap<i64, u64> = HashMap::new();
    while o + 16 <= img.len() {
        let tag = le_u64(img, o).unwrap_or(0) as i64;
        let v = le_u64(img, o + 8).unwrap_or(0);
        o += 16;
        if tag == 0 {
            break;
        }
        tags.entry(tag).or_insert(v);
    }
    if let Some(&rela_off) = tags.get(&7) {
        let rela_sz = tags.get(&8).copied().unwrap_or(0) as usize;
        let base = rela_off as usize;
        let mut i = 0usize;
        while i + 24 <= rela_sz {
            let at = base.saturating_add(i);
            if at + 24 > img.len() {
                break;
            }
            let off = le_u64(img, at).unwrap_or(0) as usize;
            let info = le_u64(img, at + 8).unwrap_or(0);
            let add = le_u64(img, at + 16).unwrap_or(0) as i64;
            if (info & 0xffff_ffff) == 0x403 {
                if let Ok(target) = usize::try_from(add) {
                    out.insert(off, target);
                }
            }
            i += 24;
        }
    }
    if let Some(&relr_off) = tags.get(&36) {
        let relr_sz = tags.get(&35).copied().unwrap_or(0) as usize;
        let base = relr_off as usize;
        let mut nxt = 0usize;
        let mut i = 0usize;
        while i + 8 <= relr_sz {
            let at = base.saturating_add(i);
            if at + 8 > img.len() {
                break;
            }
            let e = le_u64(img, at).unwrap_or(0);
            if (e & 1) == 0 {
                let slot = e as usize;
                if let Some(target) = le_u64(img, slot) {
                    out.insert(slot, target as usize);
                }
                nxt = slot.saturating_add(8);
            } else {
                for b in 0..63usize {
                    if ((e >> (b + 1)) & 1) != 0 {
                        let s = nxt.saturating_add(8 * b);
                        if let Some(target) = le_u64(img, s) {
                            out.insert(s, target as usize);
                        }
                    }
                }
                nxt = nxt.saturating_add(8 * 63);
            }
            i += 8;
        }
    }
    out
}

/// Find `ADRP + ADD` pairs building addresses in `[lo, hi)`.
pub fn adrp_targets(d: &[u8], lo: usize, hi: usize) -> HashMap<usize, Vec<usize>> {
    let mut out: HashMap<usize, Vec<usize>> = HashMap::new();
    let nwords = d.len() / 4;
    let lo_i = lo as i64;
    let hi_i = hi as i64;
    for i in 0..nwords {
        let x = le_u32(d, i * 4).unwrap_or(0);
        if (x & 0x9f00_0000) != 0x9000_0000 {
            continue;
        }
        let rd = x & 31;
        let imm_raw = i64::from(((x >> 5) & 0x7ffff) << 2 | ((x >> 29) & 3));
        let signed = (imm_raw << 43) >> 43;
        let page = ((i * 4) & !0xfff) as i64 + (signed << 12);
        if page < lo_i - 0x1000 || page >= hi_i {
            continue;
        }
        let max_j = (i + 9).min(nwords);
        for j in (i + 1)..max_j {
            let y = le_u32(d, j * 4).unwrap_or(0);
            if (y & 0xffc0_0000) == 0x9100_0000 && ((y >> 5) & 31) == rd {
                let t = page + i64::from((y >> 10) & 0xfff);
                if t >= lo_i && t < hi_i {
                    out.entry(t as usize).or_default().push(j * 4);
                }
                break;
            }
        }
    }
    out
}

/// Resolve a separately-stored headed shader copied via `ADRP x1 + ADD x1 + MOV w2, #size + BL`.
pub fn referenced_shader_copy<'a>(
    d: &'a [u8],
    ctl: &'a [u8],
    uses: &[usize],
) -> Option<(&'static str, &'a [u8], &'a [u8])> {
    if ctl.len() < 0x760 {
        return None;
    }
    let source = le_u32(ctl, 0x14)? as usize;
    let stage = match ctl.get(source..source + 9)? {
        b"!!NVvp5.0" => "vs",
        b"!!NVfp5.0" => "ps",
        _ => return None,
    };
    let size = le_u32(ctl, 0x704)? as usize;
    if size == 0 || size > 0xffff {
        return None;
    }
    let is_branch = |ins: u32| -> bool {
        (ins & 0x7c00_0000) == 0x1400_0000
            || (ins & 0xfe00_0000) == 0xd600_0000
            || (ins & 0xff00_0010) == 0x5400_0000
            || matches!(ins & 0x7e00_0000, 0x3400_0000 | 0x3600_0000)
    };
    let mov_w2_size = 0x5280_0002u32 | ((size as u32) << 5);
    let mut candidates = BTreeSet::new();
    for &u in uses {
        let start_pc = u.saturating_sub(0x34) & !3;
        let end_pc = u.saturating_add(0x34).min(d.len().saturating_sub(8));
        let mut pc = start_pc;
        while pc < end_pc {
            let page = le_u32(d, pc).unwrap_or(0);
            let add = le_u32(d, pc + 4).unwrap_or(0);
            if (page & 0x9f00_001f) == 0x9000_0001 && (add & 0xffc0_03ff) == 0x9100_0021 {
                let mut delta = i64::from(((page >> 5) & 0x7ffff) << 2 | ((page >> 29) & 3));
                if (delta & 0x10_0000) != 0 {
                    delta -= 0x20_0000;
                }
                let addr_i = (pc & !0xfff) as i64 + (delta << 12) + i64::from((add >> 10) & 0xfff);
                if let Ok(addr) = usize::try_from(addr_i) {
                    if d.get(addr..addr + 4) == Some(&GFX_MAGIC) {
                        if let Some(code) = d.get(addr..addr + size) {
                            if sph_stage(code) == Some(stage) && check(stage, ctl, code).is_none() {
                                let mut length_ok = false;
                                let mut at = pc + 8;
                                let at_end = (pc + 0x20).min(d.len().saturating_sub(3));
                                while at < at_end {
                                    let ins = le_u32(d, at).unwrap_or(0);
                                    if (ins >> 26) == 0x25 {
                                        let (lo, hi) = if u <= at { (u, at) } else { (at, u) };
                                        let has_br = (lo + 4..hi)
                                            .step_by(4)
                                            .any(|p| le_u32(d, p).is_some_and(is_branch));
                                        if length_ok && !has_br {
                                            candidates.insert(addr);
                                        }
                                        break;
                                    }
                                    if ins == mov_w2_size {
                                        length_ok = true;
                                    } else if (ins & 0xffe0_ffff) == 0xaa00_03e0
                                        || (ins & 0xffc0_03e0) == 0xf900_03e0
                                        || ((ins & 31) > 2
                                            && matches!(
                                                ins & 0xff00_0000,
                                                0x9100_0000 | 0x8b00_0000
                                            ))
                                    {
                                        // harmless setup instructions
                                    } else {
                                        break;
                                    }
                                    at += 4;
                                }
                            }
                        }
                    }
                }
            }
            pc += 4;
        }
    }
    if candidates.len() != 1 {
        return None;
    }
    let &k = candidates.iter().next()?;
    Some((stage, ctl, &d[k..k + size]))
}

/// Extract loose NVN control sections in `main` not belonging to GLSLC or BNSH (`shader_split.py::raw_shaders`).
pub fn raw_shaders(
    d: &[u8],
    label: &str,
    known_ctls: &HashSet<Vec<u8>>,
    log: &LogSink,
) -> Vec<ShaderItem> {
    let adjacent_headed = |c: usize, start: usize| -> Option<usize> {
        let nctl = le_u32(d, c + 0x20)? as usize;
        let n = le_u32(d, c + 0x704)? as usize;
        if n < 0x80 || nctl < 0x760 || c.checked_add(nctl)? > d.len() || n > c {
            return None;
        }
        let k = c - n;
        if k >= start
            && matches!(d.get(k..k + 4), Some(m) if m == GFX_MAGIC || m == CS_MAGIC)
            && memmem::find(&d[k..c], &CTL_MAGIC).is_none()
        {
            Some(k)
        } else {
            None
        }
    };

    let mut skip = Vec::new();
    for h in memmem::find_iter(d, &GLSLC_MAGIC) {
        let (size, _, first, _) = glslc_layout(d, h);
        let min_sz = if first == 0xa8 { 0 } else { 0x760 };
        if size > min_sz && size <= d.len() - h {
            skip.push((h, h + size));
        }
    }
    for h in memmem::find_iter(d, b"BNSH\0\0\0\0") {
        if let Some(sz) = le_u32(d, h + 0x1c).map(|v| v as usize) {
            skip.push((h, h.saturating_add(sz)));
        }
    }

    let mut ctls = Vec::new();
    for c in memmem::find_iter(d, &CTL_MAGIC) {
        if c + 0x708 > d.len() || skip.iter().any(|&(a, b)| a <= c && c < b) {
            continue;
        }
        if (c & 3) != 0
            && adjacent_headed(c, 0).is_none()
            && adjacent_shader(d, c, c, d.len()).is_none()
        {
            continue;
        }
        let nctl = le_u32(d, c + 0x20).unwrap_or(0) as usize;
        if let Some(ctl_b) = d.get(c..c.saturating_add(nctl)) {
            if known_ctls.contains(ctl_b) {
                continue;
            }
        }
        ctls.push(c);
    }
    if ctls.is_empty() {
        return Vec::new();
    }

    let rel = rel_targets(d);
    let cset: HashSet<usize> = ctls.iter().copied().collect();
    let mut code_of: HashMap<usize, usize> = HashMap::new();
    for (&s, &c) in &rel {
        if cset.contains(&c)
            && s >= 8
            && !code_of.contains_key(&c)
            && le_u32(d, s + 8) == le_u32(d, c + 0x704)
        {
            if let Some(&k) = rel.get(&(s - 8)) {
                code_of.insert(c, k);
            }
        }
    }

    let built = if ctls.iter().any(|c| !code_of.contains_key(c)) {
        let min_c = ctls.iter().copied().min().unwrap_or(0);
        let max_c = ctls.iter().copied().max().unwrap_or(0);
        adrp_targets(
            d,
            min_c.saturating_sub(0x10_0000),
            max_c.saturating_add(0x10_0000),
        )
    } else {
        HashMap::new()
    };
    let targets: HashSet<usize> = rel.values().copied().collect();

    let mut out = Vec::new();
    let mut prev_end = 0usize;
    for c in ctls {
        let nctl = le_u32(d, c + 0x20).unwrap_or(0) as usize;
        let n = le_u32(d, c + 0x704).unwrap_or(0) as usize;
        if !code_of.contains_key(&c) && c >= n.saturating_add(0x14) {
            let r = c - n - 0x14;
            if targets.contains(&r) || built.contains_key(&r) {
                if let Some(w1) = le_u32(d, r + 4).map(|v| v as usize) {
                    if shad_record(
                        d,
                        r,
                        r.saturating_add(0x14).saturating_add(n).saturating_add(w1),
                    )
                    .is_some()
                    {
                        code_of.insert(c, c - n);
                    }
                }
            }
        }
        let ctl = d.get(c..c.saturating_add(nctl)).unwrap_or(&[]);
        let mut found_one = false;

        let mut ks = Vec::new();
        if let Some(&k) = code_of.get(&c) {
            ks.push(k);
        } else if let Some(c_uses) = built.get(&c) {
            let mut scored = Vec::new();
            for cand_k in [(c + nctl + 15) & !15, c.wrapping_sub(n)] {
                if cand_k >= d.len() {
                    continue;
                }
                if let Some(k_uses) = built.get(&cand_k) {
                    let dist = k_uses
                        .iter()
                        .flat_map(|&a| c_uses.iter().map(move |&b| a.abs_diff(b)))
                        .min()
                        .unwrap_or(usize::MAX);
                    if dist < 0x400 {
                        scored.push((dist, cand_k));
                    }
                }
            }
            scored.sort_by_key(|&(dist, _)| dist);
            ks.extend(scored.into_iter().map(|(_, k)| k));
        }

        for k in ks {
            if let Some(code) = d.get(k..k.saturating_add(n)) {
                if memmem::find(code, &CTL_MAGIC).is_none() {
                    if let Some(st) = glslc_stage(ctl, code) {
                        if check(st, ctl, code).is_none() {
                            out.push(ShaderItem {
                                where_label: format!("{label}#RAW@{c:#x}"),
                                stage: st,
                                ctl: ctl.to_vec(),
                                code: code.to_vec(),
                            });
                            found_one = true;
                            prev_end = prev_end.max(if c <= k && k <= c + nctl + 16 {
                                k + code.len()
                            } else {
                                c + nctl
                            });
                            break;
                        }
                    }
                }
            }
        }

        if !found_one && !code_of.contains_key(&c) {
            if let Some(uses) = built.get(&c) {
                if let Some((st, ctl_s, code_s)) = referenced_shader_copy(d, ctl, uses) {
                    out.push(ShaderItem {
                        where_label: format!("{label}#RAW@{c:#x}"),
                        stage: st,
                        ctl: ctl_s.to_vec(),
                        code: code_s.to_vec(),
                    });
                    found_one = true;
                    prev_end = prev_end.max(c + nctl);
                }
            }
        }
        if !found_one && !code_of.contains_key(&c) {
            if let Some(k) = adjacent_headed(c, prev_end) {
                let code = &d[k..c];
                if let Some(st) = glslc_stage(ctl, code) {
                    if check(st, ctl, code).is_none() {
                        out.push(ShaderItem {
                            where_label: format!("{label}#PHYRE@{k:#x}"),
                            stage: st,
                            ctl: ctl.to_vec(),
                            code: code.to_vec(),
                        });
                        found_one = true;
                        prev_end = prev_end.max(c + nctl);
                    }
                }
            }
        }
        if !found_one && !code_of.contains_key(&c) {
            if let Some((k, st, ctl_s, code_s)) = adjacent_shader(d, c, prev_end, d.len()) {
                out.push(ShaderItem {
                    where_label: format!("{label}#RAW@{c:#x}"),
                    stage: st,
                    ctl: ctl_s.to_vec(),
                    code: code_s.to_vec(),
                });
                found_one = true;
                prev_end = prev_end.max(k + code_s.len()).max(c + nctl);
            }
        }
        if !found_one {
            let _ = log.emit_red(&format!(
                "{label} control section @{c:#x}: no code area: no data record points at one, the code builds the address of none right after or right before it, and none of its length ends at it; left out"
            ));
        }
    }
    out
}
