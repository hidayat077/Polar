//! Unwind table (`.eh_frame_hdr` / FDE / LSDA), text data-block detector, out-pointer store
//! finder, and `sead` frame-rate controller scanner (port of `dm/tools/nso_code.py`).

use std::collections::{BTreeMap, HashMap};

use polar_core::{PolarError, Result};

use crate::accel;
use crate::capstone::{Arm64Disasm, GRP_BRANCH_RELATIVE, GRP_CALL, GRP_JUMP, GRP_RET};

pub const DATA_MIN: usize = 0x1000;
pub const OBS_SEAD_RATE: u32 = 27;

const SDIV_W: u32 = 0x1AC0_0C00;
const SDIV_M: u32 = 0xFFE0_FC00;
const MOV60: u32 = 0x5280_0780;
const STRW: u32 = 0xB900_0000;
const LDRW: u32 = 0xB940_0000;
const UIMM_M: u32 = 0xFFC0_0000;
const LDPW0_M: u32 = 0xFFFF_8000;
const LDPW0: u32 = 0x2940_0000;
const F60: u32 = 0x52A8_4E00;
const F60_M: u32 = 0xFFFF_FFE0;
const FCVTZS_WS: u32 = 0x1E38_0000;
const FCVTZS_M: u32 = 0xFFFF_FC00;

#[inline]
fn read_u32(img: &[u8], off: usize) -> Result<u32> {
    let bytes: [u8; 4] = img
        .get(off..off + 4)
        .ok_or_else(|| PolarError::InvalidInput(format!("out of bounds u32 at {off:#x}")))?
        .try_into()
        .map_err(|_| PolarError::InvalidInput(format!("out of bounds u32 at {off:#x}")))?;
    Ok(u32::from_le_bytes(bytes))
}

#[inline]
fn read_i32(img: &[u8], off: usize) -> Result<i32> {
    Ok(read_u32(img, off)? as i32)
}

#[inline]
fn read_u64(img: &[u8], off: usize) -> Result<u64> {
    let bytes: [u8; 8] = img
        .get(off..off + 8)
        .ok_or_else(|| PolarError::InvalidInput(format!("out of bounds u64 at {off:#x}")))?
        .try_into()
        .map_err(|_| PolarError::InvalidInput(format!("out of bounds u64 at {off:#x}")))?;
    Ok(u64::from_le_bytes(bytes))
}

#[inline]
fn read_i64(img: &[u8], off: usize) -> Result<i64> {
    Ok(read_u64(img, off)? as i64)
}

/// Return `(eh_frame_hdr_start, eh_frame_hdr_end)` from the `MOD0` header.
pub fn eh_frame_hdr(img: &[u8]) -> Result<(usize, usize)> {
    let m0 = read_u32(img, 4)? as usize;
    if img.get(m0..m0 + 4) != Some(b"MOD0") {
        return Err(PolarError::InvalidInput("no MOD0".to_owned()));
    }
    let start_rel = read_i32(img, m0 + 16)?;
    let end_rel = read_i32(img, m0 + 20)?;
    let start = (m0 as i64 + i64::from(start_rel)) as usize;
    let end = (m0 as i64 + i64::from(end_rel)) as usize;
    Ok((start, end))
}

fn read_uleb(img: &[u8], mut o: usize) -> Result<(u64, usize)> {
    let mut r = 0u64;
    let mut sh = 0u32;
    loop {
        let b = *img
            .get(o)
            .ok_or_else(|| PolarError::InvalidInput(format!("truncated ULEB128 at {o:#x}")))?;
        o += 1;
        if sh < 64 {
            r |= u64::from(b & 0x7F) << sh;
        }
        sh += 7;
        if (b & 0x80) == 0 {
            return Ok((r, o));
        }
    }
}

fn read_encoded(img: &[u8], o: usize, enc: u8, ehs: usize) -> Result<(i64, usize)> {
    let fmt = enc & 0x0F;
    let app = enc & 0x70;
    let (mut v, sz): (i64, usize) = match fmt {
        0x1 => {
            let (val, end) = read_uleb(img, o)?;
            (val as i64, end - o)
        }
        0x3 => (i64::from(read_u32(img, o)?), 4),
        0xB => (i64::from(read_i32(img, o)?), 4),
        0x0 | 0x4 => (read_u64(img, o)? as i64, 8),
        0xC => (read_i64(img, o)?, 8),
        _ => {
            return Err(PolarError::InvalidInput(format!(
                "pointer encoding {enc:#x} at {o:#x}"
            )));
        }
    };
    if app == 0x10 {
        v += o as i64;
    } else if app == 0x30 {
        v += ehs as i64;
    }
    Ok((v, sz))
}

/// Return `[(function_start, fde_offset)]` from `.eh_frame_hdr`'s binary search table.
pub fn fde_table(img: &[u8]) -> Result<Vec<(usize, usize)>> {
    let (ehs, ehe) = eh_frame_hdr(img)?;
    if ehe < ehs || ehe - ehs < 12 || ehs + 4 > img.len() {
        return Ok(Vec::new());
    }
    if img[ehs] != 1 || matches!(img[ehs + 3], 0xFF | 0) {
        return Ok(Vec::new());
    }
    let penc = img[ehs + 1];
    let cenc = img[ehs + 2];
    let tenc = img[ehs + 3];
    let mut o = ehs + 4;
    let (_, s) = read_encoded(img, o, penc, ehs)?;
    o += s;
    let (n, s) = read_encoded(img, o, cenc, ehs)?;
    o += s;
    if n < 0 {
        return Ok(Vec::new());
    }
    let count = n as usize;
    let mut out = Vec::with_capacity(count.min(1 << 20));
    for _ in 0..count {
        let (a, sa) = read_encoded(img, o, tenc, ehs)?;
        o += sa;
        let (f, sf) = read_encoded(img, o, tenc, ehs)?;
        o += sf;
        out.push((a as usize, f as usize));
    }
    Ok(out)
}

fn parse_cie(img: &[u8], cie: usize, ehs: usize) -> Result<(u8, Option<u8>, bool)> {
    let mut p = cie + 8;
    let ver = *img
        .get(p)
        .ok_or_else(|| PolarError::InvalidInput(format!("truncated CIE at {cie:#x}")))?;
    p += 1;
    let nul = img
        .get(p..)
        .and_then(|s| s.iter().position(|&b| b == 0))
        .ok_or_else(|| PolarError::InvalidInput(format!("unterminated CIE aug at {cie:#x}")))?;
    let aug = &img[p..p + nul];
    p += nul + 1;
    let (_, next_p) = read_uleb(img, p)?;
    p = next_p;
    // data alignment (sleb)
    while (*img
        .get(p)
        .ok_or_else(|| PolarError::InvalidInput(format!("truncated CIE sleb at {cie:#x}")))?
        & 0x80)
        != 0
    {
        p += 1;
    }
    p += 1;
    p = if ver == 1 {
        p + 1
    } else {
        read_uleb(img, p)?.1
    };
    let mut enc = 0u8;
    let mut lenc = None;
    if aug.starts_with(b"z") {
        let (_, np) = read_uleb(img, p)?;
        p = np;
        for &ch in &aug[1..] {
            match ch {
                b'R' => {
                    enc = *img.get(p).ok_or_else(|| {
                        PolarError::InvalidInput(format!("truncated CIE R at {cie:#x}"))
                    })?;
                    p += 1;
                }
                b'P' => {
                    let pe = *img.get(p).ok_or_else(|| {
                        PolarError::InvalidInput(format!("truncated CIE P at {cie:#x}"))
                    })?;
                    p += 1;
                    let (_, sz) = read_encoded(img, p, pe, ehs)?;
                    p += sz;
                }
                b'L' => {
                    let le = *img.get(p).ok_or_else(|| {
                        PolarError::InvalidInput(format!("truncated CIE L at {cie:#x}"))
                    })?;
                    lenc = Some(le);
                    p += 1;
                }
                _ => {}
            }
        }
    }
    let has_p = aug.starts_with(b"z") && aug.contains(&b'P');
    Ok((enc, lenc, has_p))
}

/// Sorted `[(start, end)]` of every function described by `.eh_frame` FDEs.
pub fn fde_ranges(img: &[u8]) -> Result<Vec<(usize, usize)>> {
    let (ehs, _) = eh_frame_hdr(img)?;
    let mut cies: HashMap<usize, u8> = HashMap::new();
    let table = fde_table(img)?;
    let mut out = Vec::with_capacity(table.len());
    for (_, f) in table {
        let cptr = f + 4;
        let cie_off = cptr
            .checked_sub(read_u32(img, cptr)? as usize)
            .ok_or_else(|| PolarError::InvalidInput(format!("invalid CIE pointer at {cptr:#x}")))?;
        let enc = if let Some(&e) = cies.get(&cie_off) {
            e
        } else {
            let (e, _, _) = parse_cie(img, cie_off, ehs)?;
            cies.insert(cie_off, e);
            e
        };
        let (st, s) = read_encoded(img, f + 8, enc, ehs)?;
        let (ln, _) = read_encoded(img, f + 8 + s, enc & 0x0F, ehs)?;
        out.push((st as usize, (st + ln) as usize));
    }
    out.sort_unstable();
    Ok(out)
}

/// `{landing_pad: [(call_start, call_end)]}` from every FDE's LSDA (`.gcc_except_table`).
pub fn landing_pads(img: &[u8]) -> BTreeMap<usize, Vec<(usize, usize)>> {
    let mut out: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
    let Ok((ehs, _)) = eh_frame_hdr(img) else {
        return out;
    };
    let Ok(table) = fde_table(img) else {
        return out;
    };
    let mut cies: HashMap<usize, (u8, Option<u8>, bool)> = HashMap::new();

    for (_, f) in table {
        let res: Result<()> = (|| {
            let cptr = f + 4;
            let cie_off = cptr
                .checked_sub(read_u32(img, cptr)? as usize)
                .ok_or_else(|| PolarError::InvalidInput("bad cie".to_owned()))?;
            let (enc, lenc, has_p) = if let Some(&v) = cies.get(&cie_off) {
                v
            } else {
                let v = parse_cie(img, cie_off, ehs)?;
                cies.insert(cie_off, v);
                v
            };
            let Some(lenc) = lenc else { return Ok(()) };
            if lenc == 0xFF || !has_p {
                return Ok(());
            }
            let (st_i, s1) = read_encoded(img, f + 8, enc, ehs)?;
            let mut p = f + 8 + s1;
            let (ln_i, s2) = read_encoded(img, p, enc & 0x0F, ehs)?;
            p += s2;
            let (_, p_after_aug) = read_uleb(img, p)?;
            p = p_after_aug;
            let (lsda_i, _) = read_encoded(img, p, lenc, ehs)?;
            if lsda_i <= 0 {
                return Ok(());
            }
            let st = st_i as usize;
            let ln = ln_i as usize;
            let mut p = lsda_i as usize;
            let lpe = *img
                .get(p)
                .ok_or_else(|| PolarError::InvalidInput("lsda lpe".to_owned()))?;
            p += 1;
            let mut lpstart = st_i;
            if lpe != 0xFF {
                let (v, sz) = read_encoded(img, p, lpe, ehs)?;
                lpstart = v;
                p += sz;
            }
            let tte = *img
                .get(p)
                .ok_or_else(|| PolarError::InvalidInput("lsda tte".to_owned()))?;
            p += 1;
            if tte != 0xFF {
                p = read_uleb(img, p)?.1;
            }
            let cse = *img
                .get(p)
                .ok_or_else(|| PolarError::InvalidInput("lsda cse".to_owned()))?;
            p += 1;
            let (n, np) = read_uleb(img, p)?;
            p = np;
            let end = p + n as usize;
            let mut got = Vec::new();
            while p < end {
                let (cs, s1) = read_encoded(img, p, cse & 0x0F, ehs)?;
                p += s1;
                let (cl, s2) = read_encoded(img, p, cse & 0x0F, ehs)?;
                p += s2;
                let (lp, s3) = read_encoded(img, p, cse & 0x0F, ehs)?;
                p += s3;
                p = read_uleb(img, p)?.1;
                if cs < 0 || cl < 0 || (cs + cl) as usize > ln {
                    return Err(PolarError::InvalidInput(
                        "a call site outside its function".to_owned(),
                    ));
                }
                if lp != 0 {
                    let pad = lpstart + lp;
                    if pad < st_i || pad >= st_i + ln_i {
                        return Err(PolarError::InvalidInput(
                            "a call site outside its function".to_owned(),
                        ));
                    }
                    got.push((pad as usize, (st + cs as usize, st + (cs + cl) as usize)));
                }
            }
            for (pad, r) in got {
                out.entry(pad).or_default().push(r);
            }
            Ok(())
        })();
        let _ = res;
    }

    out
}

/// True when strictly more than a quarter of the 4-byte words in `[s, e)` fail to decode as AArch64.
pub fn is_data_gap(img: &[u8], s: usize, e: usize, md: &mut Arm64Disasm) -> bool {
    if e <= s || e > img.len() {
        return false;
    }
    let total = (e - s) / 4;
    if total == 0 {
        return false;
    }
    let limit = total / 4;
    let need = (total - limit) as u64;
    if accel::count_sure_valid(img, s, e, need) >= need {
        return false;
    }
    md.exceeds_undecodable_limit(&img[s..e], s as u64, limit)
}

/// Sorted `[(start, end)]` of data blocks embedded inside text `[0, text_end)`.
pub fn data_blocks(
    img: &[u8],
    text_end: usize,
    md: &mut Arm64Disasm,
) -> Result<Vec<(usize, usize)>> {
    let nro = img.get(0x10..0x14) == Some(b"NRO0");
    let mut gaps = Vec::new();
    let mut last = if nro { 0x80 } else { 0 };
    for (s, e) in fde_ranges(img)? {
        if s >= text_end {
            break;
        }
        if s > last {
            gaps.push((last, s));
        }
        last = last.max(e);
    }
    if last < text_end {
        gaps.push((last, text_end));
    }
    let mut out = if nro { vec![(8, 0x80)] } else { Vec::new() };
    for (raw_s, raw_e) in gaps {
        let s = (raw_s + 3) & !3;
        let e = raw_e & !3;
        if e <= s || e - s < DATA_MIN {
            continue;
        }
        if is_data_gap(img, s, e, md) {
            out.push((s, e));
        }
    }
    Ok(out)
}

/// Return `(offset, register)` of the single store through a function's second argument (`x1`,
/// copied once in the prologue: `mov xB, x1 ... str xA, [xB]`).
pub fn out_store(
    img: &[u8],
    start: usize,
    size: usize,
    md: &mut Arm64Disasm,
) -> Result<(usize, u32)> {
    let slice = img
        .get(start..start + size)
        .ok_or_else(|| PolarError::InvalidInput("out_store slice out of bounds".to_owned()))?;
    let ins = md.disasm_strict(slice, start as u64);
    let mut out_moves = Vec::new();
    for i in ins.iter().take(16) {
        if i.mnemonic == "mov" {
            if let Some(dst) = i.op_str.strip_suffix(", x1") {
                if dst.starts_with('x') && dst[1..].chars().all(|c| c.is_ascii_digit()) {
                    out_moves.push(dst);
                }
            }
        }
    }
    if out_moves.len() != 1 {
        return Err(PolarError::InvalidInput(
            "no single copy of the out pointer in the prologue".to_owned(),
        ));
    }
    let xb = out_moves[0];
    let suffix = format!(", [{xb}]");
    let mut stores = Vec::new();
    for i in &ins {
        if i.mnemonic == "str" {
            if let Some(src) = i.op_str.strip_suffix(&suffix) {
                if src.starts_with('x') && src[1..].chars().all(|c| c.is_ascii_digit()) {
                    if let Ok(r) = src[1..].parse::<u32>() {
                        stores.push((i.address as usize, r));
                    }
                }
            }
        }
    }
    if stores.len() != 1 {
        return Err(PolarError::InvalidInput(format!(
            "{} stores through the out pointer",
            stores.len()
        )));
    }
    Ok(stores[0])
}

#[inline]
fn sead_rn(w: u32) -> u32 {
    (w >> 5) & 31
}

fn sead_regs(ins: &crate::capstone::Arm64Insn, md: &Arm64Disasm, writes: bool) -> u32 {
    let mut mask = 0u32;
    let slice = if writes {
        &ins.regs_write
    } else {
        &ins.regs_read
    };
    for &r in slice {
        let nm = md.reg_name(r);
        if let Some(rest) = nm.strip_prefix('x').or_else(|| nm.strip_prefix('w')) {
            if let Ok(n) = rest.parse::<u32>() {
                if n < 32 {
                    mask |= 1u32 << n;
                }
            }
        }
    }
    mask
}

/// Check if word index `i` is `sead`'s dynamic frame-rate controller `sdiv`.
pub fn sead_site(words: &[u32], i: usize, md: &mut Arm64Disasm) -> Option<(u32, u32, u32)> {
    let v = *words.get(i)?;
    if (v & SDIV_M) != SDIV_W {
        return None;
    }
    let d = v & 31;
    let n = sead_rn(v);
    let m = (v >> 16) & 31;
    if m == n || n > 28 || m > 28 || d > 28 {
        return None;
    }
    let mut base: Option<u32> = None;
    let mut interval: Option<usize> = None;
    let lo = i.saturating_sub(4);
    let mut found_mov60 = false;
    for k in (lo..i).rev() {
        let u = words[k];
        if u == (MOV60 | n) {
            found_mov60 = true;
            break;
        }
        let op = u & UIMM_M;
        if op != STRW && op != LDRW {
            return None;
        }
        let rn = sead_rn(u);
        if base.is_none() {
            base = Some(rn);
        }
        let b = base?;
        if rn != b || (op == LDRW && matches!(u & 31, r if r == n || r == m || r == b)) {
            return None;
        }
        if op == STRW && (u & 31) == m {
            interval = Some(k);
        }
    }
    if !found_mov60 {
        return None;
    }
    let base = base?;
    let _ = interval?;
    if base == n || base == m || base == d || base > 28 {
        return None;
    }

    let mut stored = false;
    let mut dead = d == n;
    let hi = (i + 5).min(words.len());
    for (k, &u) in words.iter().enumerate().take(hi).skip(i + 1) {
        let ins = md.disasm_word(u, (k * 4) as u64)?;
        if (u & UIMM_M) == STRW && (u & 31) == d && sead_rn(u) == base {
            stored = true;
        }
        let rd_mask = sead_regs(&ins, md, false);
        let wr_mask = sead_regs(&ins, md, true);
        if !dead && (rd_mask & (1u32 << n)) != 0 {
            return None;
        }
        if !dead && (wr_mask & (1u32 << n)) != 0 {
            dead = true;
        }
        if (wr_mask & (1u32 << d)) != 0 && !stored {
            return None;
        }
        if stored && dead {
            return Some((n, m, base));
        }
        if ins.has_group(GRP_JUMP)
            || ins.has_group(GRP_CALL)
            || ins.has_group(GRP_RET)
            || ins.has_group(GRP_BRANCH_RELATIVE)
        {
            return None;
        }
    }
    None
}

/// Check if function `[lo, hi)` (word indices) contains the `ldp [xC]`, `60.0f` constant, and `fcvtzs`.
pub fn sead_controller(words: &[u32], lo: usize, hi: usize, base: u32) -> bool {
    let Some(seg) = words.get(lo..hi) else {
        return false;
    };
    seg.iter()
        .any(|&u| (u & LDPW0_M) == LDPW0 && sead_rn(u) == base)
        && seg.iter().any(|&u| (u & F60_M) == F60)
        && seg.iter().any(|&u| (u & FCVTZS_M) == FCVTZS_WS)
}

pub fn sead_param(regs: (u32, u32, u32)) -> u32 {
    regs.0 | (regs.1 << 5) | (regs.2 << 10)
}

pub fn sead_check(
    img: &[u8],
    text_end: usize,
    off: usize,
    md: &mut Arm64Disasm,
) -> (Option<(u32, u32, u32)>, Option<String>) {
    if (off & 3) != 0 || off >= text_end || text_end > img.len() {
        return (None, Some(format!("{off:#x} is not in the text")));
    }
    let words: Vec<u32> = img[..text_end & !3]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| u32::from_le_bytes(c))
        .collect();
    if let Some(r) = sead_site(&words, off / 4, md) {
        (Some(r), None)
    } else {
        let w = words[off / 4];
        (
            None,
            Some(format!(
                "{off:#x} ({w:08x}) is not the controller's sdiv of 60 by its interval"
            )),
        )
    }
}

/// Search `img[..text_end]` for `sead`'s frame-rate controller `sdiv`.
pub fn sead_find(
    img: &[u8],
    text_end: usize,
    md: &mut Arm64Disasm,
) -> (Option<usize>, Option<(u32, u32, u32)>, String) {
    let limit = (text_end.min(img.len())) & !3;
    let nwords = limit / 4;
    if nwords == 0 {
        return (None, None, String::new());
    }
    // Single pass without allocating the full word vec unless at least one SDIV candidate exists.
    let mut cand_indices = Vec::new();
    for i in 0..nwords {
        let off = i * 4;
        let w = u32::from_le_bytes([img[off], img[off + 1], img[off + 2], img[off + 3]]);
        if (w & SDIV_M) == SDIV_W {
            cand_indices.push(i);
        }
    }
    if cand_indices.is_empty() {
        return (None, None, String::new());
    }
    let words: Vec<u32> = img[..limit]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| u32::from_le_bytes(c))
        .collect();
    let mut cands = Vec::new();
    for i in cand_indices {
        if let Some(r) = sead_site(&words, i, md) {
            cands.push((i, r));
        }
    }
    if cands.is_empty() {
        return (None, None, String::new());
    }
    let Ok(fns) = fde_ranges(img) else {
        return (None, None, String::new());
    };
    type SeadHit = (usize, (u32, u32, u32));
    let mut hits: BTreeMap<usize, Vec<SeadHit>> = BTreeMap::new();
    for (i, r) in cands {
        let addr = i * 4;
        let j = fns.partition_point(|&(s, _)| s <= addr);
        if j == 0 || addr >= fns[j - 1].1 {
            continue;
        }
        let (lo, hi) = fns[j - 1];
        if sead_controller(&words, lo / 4, hi / 4, r.2) {
            hits.entry(lo).or_default().push((addr, r));
        }
    }
    if hits.is_empty() {
        return (None, None, String::new());
    }
    if hits.len() > 1 {
        let list = hits
            .keys()
            .map(|f| format!("{f:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        return (
            None,
            None,
            format!("[RED] sead's frame-rate controller: {list} all look like it"),
        );
    }
    let Some((fn_off, sites)) = hits.into_iter().next() else {
        return (None, None, String::new());
    };
    if sites.len() > 1 {
        let list = sites
            .iter()
            .map(|(o, _)| format!("{o:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        return (
            None,
            None,
            format!(
                "[RED] sead's frame-rate controller at {fn_off:#x}: {list} all look like its sdiv"
            ),
        );
    }
    let (off, r) = sites[0];
    (
        Some(off),
        Some(r),
        format!(
            "sead's frame-rate controller at {fn_off:#x}: 60 / interval at {off:#x} (w{} / w{}, the controller in x{})",
            r.0, r.1, r.2
        ),
    )
}
