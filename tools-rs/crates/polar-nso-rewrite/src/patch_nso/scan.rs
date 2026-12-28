//! Read-only and in-place linear code scanners for `patch_nso`:
//! exclusive ordering upgrade, exclusive swap-spill lowering, odd-SP frames,
//! Trinity completer barrier, parallel x18 scan, special-kind scan, branch entries,
//! and alignment padding hop holes.

use std::collections::{BTreeMap, BTreeSet};

use polar_core::{CancelToken, PolarError, Result};
use rayon::prelude::*;

use crate::accel::{self, ScanKind, ScanKindTag};
use crate::capstone::{
    Arm64Disasm, Arm64Insn, Arm64OpKind, GRP_CALL, GRP_INT, GRP_JUMP, GRP_RET, REG_SP,
};

pub const SPIN_WIN: u32 = 512;

#[inline]
pub(crate) fn rd32(img: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([img[off], img[off + 1], img[off + 2], img[off + 3]])
}

#[inline]
pub(crate) fn wr32(img: &mut [u8], off: usize, word: u32) {
    img[off..off + 4].copy_from_slice(&word.to_le_bytes());
}

/// Offsets of unordered exclusive loads/stores (`ldxr*`/`ldxp`/`stxr*`/`stxp`).
/// Setting bit 15 upgrades them in-place to `ldaxr*`/`ldaxp`/`stlxr*`/`stlxp`.
pub fn exclusive_order_sites(img: &[u8], ranges: &[(usize, usize)]) -> Vec<usize> {
    let mut out = Vec::new();
    for &(s, e) in ranges {
        let end = e.min(img.len());
        let mut o = s;
        while o + 4 <= end {
            let top = img[o + 3];
            if matches!(top, 0x08 | 0x48 | 0x88 | 0xC8) {
                let w = rd32(img, o);
                if (w & 0x3FFF_FC00) == 0x085F_7C00
                    || (w & 0xBFFF_8000) == 0x887F_0000
                    || (w & 0x3FE0_FC00) == 0x0800_7C00
                    || (w & 0xBFE0_8000) == 0x8820_0000
                {
                    out.push(o);
                }
            }
            o += 4;
        }
    }
    out
}

/// `(offset, swpal, store, mov_zero)` of 4-instruction atomic-exchange loops with a
/// frame-local stack spill between `ldaxr*` and `stlxr*`.
pub fn exclusive_swap_spill_sites(
    img: &[u8],
    ranges: &[(usize, usize)],
) -> Vec<(usize, u32, u32, u32)> {
    let mut cands = Vec::new();
    for &(s, e) in ranges {
        let end = e.min(img.len());
        let mut o = s;
        while o + 16 <= end {
            let top = img[o + 3];
            if matches!(top, 0x08 | 0x48 | 0x88 | 0xC8) {
                let w0 = rd32(img, o);
                if (w0 & 0x3FFF_FC00) == 0x085F_FC00 {
                    let sz = (w0 >> 30) & 3;
                    let rn = (w0 >> 5) & 31;
                    let rt = w0 & 31;
                    if rt != 31 && rt != rn {
                        let w1 = rd32(img, o + 4);
                        if (w1 & 0x3FC0_0000) == 0x3900_0000 || (w1 & 0x3FE0_0C00) == 0x3800_0000 {
                            let rb = (w1 >> 5) & 31;
                            if (rb == 29 || rb == 31) && (w1 & 31) == rt {
                                let w2 = rd32(img, o + 8);
                                if (w2 & 0x3FE0_FC00) == 0x0800_FC00 && ((w2 >> 30) & 3) == sz {
                                    let ws = (w2 >> 16) & 31;
                                    let rn2 = (w2 >> 5) & 31;
                                    let rv = w2 & 31;
                                    if rn2 == rn
                                        && ws != 31
                                        && ws != rn
                                        && ws != rv
                                        && ws != rb
                                        && rv != rt
                                        && rn != 18
                                        && rt != 18
                                        && rv != 18
                                        && ws != 18
                                    {
                                        let w3 = rd32(img, o + 12);
                                        if (w3 & 0x7FFF_FFFF) == (0x35FF_FFA0 | ws) {
                                            let swpal = (sz << 30)
                                                | 0x38E0_8000
                                                | (rv << 16)
                                                | (rn << 5)
                                                | rt;
                                            cands.push((o, swpal, w1, 0x2A1F_03E0 | ws));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            o += 4;
        }
    }
    if cands.is_empty() {
        return Vec::new();
    }
    let mut mids = BTreeSet::new();
    for &(o, _, _, _) in &cands {
        mids.insert(o + 4);
        mids.insert(o + 8);
        mids.insert(o + 12);
    }
    let mut hit = BTreeSet::new();
    for &(s, e) in ranges {
        let end = e.min(img.len());
        let mut at = s;
        while at + 4 <= end {
            let w = rd32(img, at);
            let t = w >> 24;
            let d_opt: Option<i64> = if (t == 0x54 && (w & 0x10) == 0) || (t & 0x7E) == 0x34 {
                let mut d = i64::from((w >> 5) & 0x7FFFF);
                d -= (d & 0x40000) << 1;
                Some(d)
            } else if (t & 0x7E) == 0x36 {
                let mut d = i64::from((w >> 5) & 0x3FFF);
                d -= (d & 0x2000) << 1;
                Some(d)
            } else if (t & 0x7C) == 0x14 {
                let mut d = i64::from(w & 0x03FF_FFFF);
                d -= (d & 0x0200_0000) << 1;
                Some(d)
            } else {
                None
            };
            if let Some(d) = d_opt {
                let dest = at as i64 + 4 * d;
                if dest >= 0 && mids.contains(&(dest as usize)) {
                    hit.insert(dest as usize);
                }
            }
            at += 4;
        }
    }
    cands
        .into_iter()
        .filter(|&(o, _, _, _)| {
            !hit.contains(&(o + 4)) && !hit.contains(&(o + 8)) && !hit.contains(&(o + 12))
        })
        .collect()
}

fn narrow_width(m: &str) -> Option<i32> {
    match m {
        "ldrb" | "strb" | "ldrsb" | "ldurb" | "sturb" | "ldursb" => Some(1),
        "ldrh" | "strh" | "ldrsh" | "ldurh" | "sturh" | "ldursh" => Some(2),
        "ldrsw" | "ldursw" => Some(4),
        _ => None,
    }
}

fn reg_bytes(name: &str) -> Option<i32> {
    match name.as_bytes().first().copied()? {
        b'x' | b'd' => Some(8),
        b'w' | b's' => Some(4),
        b'q' => Some(16),
        b'h' => Some(2),
        b'b' => Some(1),
        _ => None,
    }
}

fn odd_sp_inside(ins: &Arm64Insn, md: &Arm64Disasm, size: i32) -> bool {
    if ins.has_group(GRP_RET) || (ins.has_group(GRP_JUMP) && !ins.has_group(GRP_CALL)) {
        return false;
    }
    if ins.has_group(GRP_CALL) || ins.has_group(GRP_INT) {
        return true;
    }
    let reads_sp = ins.regs_read.contains(&REG_SP);
    let writes_sp = ins.regs_write.contains(&REG_SP);
    if !reads_sp && !writes_sp {
        return true;
    }
    if writes_sp || ins.writeback {
        return false;
    }
    let mut mems = Vec::new();
    let mut regs = Vec::new();
    for op in &ins.operands {
        match op.kind {
            Arm64OpKind::Mem(m) => mems.push(m),
            Arm64OpKind::Reg(r) => regs.push(md.reg_name(r)),
            _ => {}
        }
    }
    if mems.len() != 1
        || mems[0].base != REG_SP
        || mems[0].index != 0
        || regs.is_empty()
        || regs.len() > 2
    {
        return false;
    }
    let width = narrow_width(&ins.mnemonic).or_else(|| reg_bytes(regs[0]));
    width.is_some_and(|w| mems[0].disp >= 0 && mems[0].disp + w * (regs.len() as i32) <= size)
}

/// `(sub_off, add_off, size)` of stack frames whose size is not a multiple of 16.
pub fn odd_sp_frames(
    img: &[u8],
    ranges: &[(usize, usize)],
    md: &mut Arm64Disasm,
) -> Vec<(usize, usize, u32)> {
    const WIN: usize = 64;
    let mut out = Vec::new();
    for &(s, e) in ranges {
        let end = e.min(img.len());
        let mut o = s;
        while o + 4 <= end {
            if img[o + 3] == 0xD1 {
                let w = rd32(img, o);
                if (w & 0xFFC0_03FF) == 0xD100_03FF && ((w >> 10) & 15) != 0 {
                    let size = (w >> 10) & 0xFFF;
                    let add = 0x9100_03FF | (size << 10);
                    let lim = end.min(o + 4 + 4 * WIN);
                    let mut q = o + 4;
                    while q + 4 <= lim {
                        let wq = rd32(img, q);
                        if wq == add {
                            out.push((o, q, size));
                            break;
                        }
                        let Some(ins) = md.disasm_word(wq, q as u64) else {
                            break;
                        };
                        if !odd_sp_inside(&ins, md, size as i32) {
                            break;
                        }
                        q += 4;
                    }
                }
            }
            o += 4;
        }
    }
    out
}

/// Encode `sub` (`0xD10003FF`) or `add` (`0x910003FF`) `sp, sp, #n` (handling `0x1000` shift).
pub fn sp_adjust(op: u32, n: u32) -> Result<u32> {
    if n <= 0xFFF {
        return Ok(op | (n << 10));
    }
    if (n & 0xFFF) != 0 || (n >> 12) > 0xFFF {
        return Err(PolarError::InvalidInput(format!(
            "sp_adjust invalid {n:#x}"
        )));
    }
    Ok(op | (1 << 22) | ((n >> 12) << 10))
}

/// Offsets of Trinity's per-frame rendezvous completer.
pub fn trinity_completer_sites(img: &[u8], ranges: &[(usize, usize)]) -> Vec<usize> {
    let mut needle = [0u8; 8];
    needle[..4].copy_from_slice(&0x88DF_FD28u32.to_le_bytes());
    needle[4..].copy_from_slice(&0x7100_091Fu32.to_le_bytes());
    let finder = memchr::memmem::Finder::new(&needle);
    let mut out = Vec::new();
    for &(s, e) in ranges {
        let end = e.min(img.len());
        let mut pos = s;
        while pos + 8 <= end {
            let Some(rel) = finder.find(&img[pos..end]) else {
                break;
            };
            let o = pos + rel;
            if (o & 3) == 0 && o >= s + 40 && o + 12 <= end {
                let f = o - 40;
                let w: [u32; 13] = std::array::from_fn(|k| rd32(img, f + 4 * k));
                if w[0] == 0xA9BE_7BFD
                    && w[1] == 0xA901_4FF4
                    && w[2] == 0x9100_03FD
                    && (w[3] & 0xFFC0_03FF) == 0xF940_0008
                    && w[4] == 0x5280_0029
                    && (w[5] & 0xFFC0_03FF) == 0x3900_0109
                    && (w[6] & 0xFFC0_03FF) == 0x3940_0109
                    && ((w[6] >> 10) & 0xFFF) == ((w[5] >> 10) & 0xFFF) + 1
                    && (w[7] & 0xFF00_001F) == 0x3400_0009
                    && (w[8] & 0xFFC0_03FF) == 0xF940_0114
                    && (w[9] & 0xFFC0_03FF) == 0x9100_0289
                    && (w[12] & 0xFF00_001F) == 0x5400_0001
                {
                    out.push(f);
                }
            }
            pos = o + 4;
        }
    }
    out
}

/// Apply the `dmb ish` barrier transform to Trinity's completer function at `f`.
pub fn trinity_completer_barrier(img: &mut [u8], f: usize) {
    let w3 = rd32(img, f + 12);
    let w4 = rd32(img, f + 16);
    let w5 = rd32(img, f + 20);
    wr32(img, f + 8, w3);
    wr32(img, f + 12, w4);
    wr32(img, f + 16, w5);
    wr32(img, f + 20, 0xD503_3BBF);
}

#[inline]
pub(crate) fn op_str_has_18(op_str: &str) -> bool {
    let b = op_str.as_bytes();
    let len = b.len();
    let mut i = 0;
    while i + 2 < len {
        if (b[i] == b'x' || b[i] == b'w') && b[i + 1] == b'1' && b[i + 2] == b'8' {
            let left_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
            let right_ok = i + 3 == len || !(b[i + 3].is_ascii_alphanumeric() || b[i + 3] == b'_');
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Scan `[lo, hi)` for all instructions whose operands reference `x18`/`w18`.
pub fn x18_words_piece(img: &[u8], lo: usize, hi: usize, md: &mut Arm64Disasm) -> Vec<usize> {
    let cands = accel::x18_filter(img, lo, hi);
    let mut out = Vec::new();
    for addr in cands {
        let a = addr as usize;
        let w = rd32(img, a);
        if md
            .with_word_lite(w, u64::from(addr), |_, op_str| op_str_has_18(op_str))
            .unwrap_or(false)
        {
            out.push(a);
        }
    }
    out
}

/// Parallel x18 scan across `code_ranges` in 1 MiB pieces (100% deterministic sorted output).
pub fn find_x18_words(
    img: &[u8],
    code_ranges: &[(usize, usize)],
    workers: usize,
    cancel: &CancelToken,
    mut on_progress: impl FnMut(usize, usize),
) -> Result<BTreeSet<usize>> {
    let mut pieces = Vec::new();
    for &(start, end) in code_ranges {
        let mut lo = start;
        while lo < end {
            let hi = (lo + 0x10_0000).min(end);
            pieces.push((lo, hi));
            lo = hi;
        }
    }
    if pieces.is_empty() {
        return Ok(BTreeSet::new());
    }
    if workers < 2 || pieces.len() < 2 {
        let mut md = Arm64Disasm::new(false)?;
        let mut out = BTreeSet::new();
        let total = pieces.len();
        for (i, (lo, hi)) in pieces.into_iter().enumerate() {
            cancel.check()?;
            out.extend(x18_words_piece(img, lo, hi, &mut md));
            on_progress(i + 1, total);
        }
        return Ok(out);
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(workers.min(pieces.len()))
        .build()
        .map_err(|e| PolarError::InvalidInput(format!("rayon pool: {e}")))?;
    let results: Result<Vec<Vec<usize>>> = pool.install(|| {
        pieces
            .par_iter()
            .map_init(
                || Arm64Disasm::new(false),
                |md_res, &(lo, hi)| {
                    cancel.check()?;
                    let md = match md_res {
                        Ok(m) => m,
                        Err(e) => return Err(PolarError::InvalidInput(e.to_string())),
                    };
                    Ok(x18_words_piece(img, lo, hi, md))
                },
            )
            .collect()
    });
    let mut out = BTreeSet::new();
    for chunk in results? {
        out.extend(chunk);
    }
    Ok(out)
}

/// Site kind recorded for each rewrite offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteKind {
    X18,
    Svc(u32),
    TpidrR,
    TpidrW,
    TpidrroR,
    Cntpct(u32),
    Cntvct(u32),
    Ctr(u32),
    SpAlign(u32),
}

impl SiteKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::X18 => "x18",
            Self::Svc(_) => "svc",
            Self::TpidrR => "tpidr_r",
            Self::TpidrW => "tpidr_w",
            Self::TpidrroR => "tpidrro_r",
            Self::Cntpct(_) => "cntpct",
            Self::Cntvct(_) => "cntvct",
            Self::Ctr(_) => "ctr",
            Self::SpAlign(_) => "sp_align",
        }
    }
}

/// Output of [`scan_kinds_and_spin`]: `(site_kinds_by_offset, spin_candidates_by_head)`.
pub type ScanOutput = (BTreeMap<usize, SiteKind>, BTreeMap<usize, Vec<usize>>);

/// Scan `code_ranges` for special instructions (`kinds`) and spin candidates (`spin_cand`),
/// merging `x18` sites without overwriting higher-priority special kinds (exact `patch_nso.py` order).
pub fn scan_kinds_and_spin(
    img: &[u8],
    code_ranges: &[(usize, usize)],
    x18: &BTreeSet<usize>,
) -> Result<ScanOutput> {
    let (raw_kinds, raw_spins) = accel::scan_ranges(img, code_ranges, SPIN_WIN)
        .ok_or_else(|| PolarError::InvalidInput("scan_ranges out of bounds".to_owned()))?;
    let mut spin_cand: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for e in raw_spins {
        spin_cand
            .entry(e.tgt as usize)
            .or_default()
            .push(e.src as usize);
    }
    let mut kinds: BTreeMap<usize, SiteKind> = BTreeMap::new();
    for ScanKind { off, kind, param } in raw_kinds {
        let sk = match kind {
            ScanKindTag::Svc => SiteKind::Svc(param),
            ScanKindTag::TpidrR => SiteKind::TpidrR,
            ScanKindTag::TpidrW => SiteKind::TpidrW,
            ScanKindTag::TpidrroR => SiteKind::TpidrroR,
            ScanKindTag::Cntpct => SiteKind::Cntpct(param),
            ScanKindTag::Cntvct => SiteKind::Cntvct(param),
            ScanKindTag::Ctr => SiteKind::Ctr(param),
            ScanKindTag::SpAlign => SiteKind::SpAlign(param),
        };
        kinds.insert(off as usize, sk);
    }
    for &xo in x18 {
        kinds.entry(xo).or_insert(SiteKind::X18);
    }
    Ok((kinds, spin_cand))
}

/// Direct branches from anywhere in `code_ranges` into each `(fa, fb)` from outside it.
pub fn branch_entries(
    img: &[u8],
    code_ranges: &[(usize, usize)],
    funcs: &[(usize, usize)],
) -> BTreeMap<(usize, usize), BTreeSet<u64>> {
    let mut out: BTreeMap<(usize, usize), BTreeSet<u64>> =
        funcs.iter().map(|&r| (r, BTreeSet::new())).collect();
    if funcs.is_empty() {
        return out;
    }
    let mut near_windows: Vec<(usize, usize)> = Vec::new();
    for &(a, b) in funcs {
        let wa = a.saturating_sub(1 << 20) & !3;
        let wb = b + (1 << 20);
        if let Some(last) = near_windows.last_mut() {
            if wa <= last.1 {
                last.1 = last.1.max(wb);
                continue;
            }
        }
        near_windows.push((wa, wb));
    }

    let mut scan = |start: usize, end: usize, near: bool| {
        let end = end.min(img.len());
        let mut at = start;
        while at + 4 <= end {
            let top = img[at + 3];
            let matched = if !near {
                (0x14..=0x17).contains(&top) || (0x94..=0x97).contains(&top)
            } else {
                matches!(
                    top,
                    0x54 | 0x34 | 0x35 | 0xB4 | 0xB5 | 0x36 | 0x37 | 0xB6 | 0xB7
                )
            };
            if matched {
                let w = rd32(img, at);
                let t = w >> 24;
                let d_opt: Option<i64> = if t == 0x54 || (t & 0x7E) == 0x34 {
                    if t == 0x54 && (w & 0x10) != 0 {
                        None
                    } else {
                        let mut d = i64::from((w >> 5) & 0x7FFFF);
                        d -= (d & 0x40000) << 1;
                        Some(d)
                    }
                } else if (t & 0x7E) == 0x36 {
                    let mut d = i64::from((w >> 5) & 0x3FFF);
                    d -= (d & 0x2000) << 1;
                    Some(d)
                } else {
                    let mut d = i64::from(w & 0x03FF_FFFF);
                    d -= (d & 0x0200_0000) << 1;
                    Some(d)
                };
                if let Some(d) = d_opt {
                    let dest_i = at as i64 + 4 * d;
                    if dest_i >= 0 {
                        let dest = dest_i as usize;
                        let k = funcs.partition_point(|&(lo, _)| lo <= dest);
                        if k > 0 {
                            let r = funcs[k - 1];
                            if dest < r.1 && !(r.0 <= at && at < r.1) {
                                if let Some(set) = out.get_mut(&r) {
                                    set.insert(dest as u64);
                                }
                            }
                        }
                    }
                }
            }
            at += 4;
        }
    };

    for &(start, end) in code_ranges {
        scan(start, end, false);
        for &(a, b) in &near_windows {
            let lo = start.max(a);
            let hi = end.min(b);
            if lo < hi {
                scan(lo, hi, true);
            }
        }
    }
    out
}

/// Alignment padding words (`0` or `NOP`) before FDE starts that may hold range-extension hops.
pub fn hop_holes(orig_text: &[u8], starts: &[usize], data_blocks: &[(usize, usize)]) -> Vec<usize> {
    let mut out = Vec::new();
    for &s in starts {
        if s < 8 || (s & 15) != 0 || s > orig_text.len() {
            continue;
        }
        let align = s.isolate_lowest_one();
        let mut k = s;
        while k >= 4 && matches!(rd32(orig_text, k - 4), 0 | 0xD503_201F) {
            k -= 4;
        }
        if k == s || s - k >= align || k < 4 {
            continue;
        }
        let p = rd32(orig_text, k - 4);
        let is_term = (p & 0xFC00_0000) == 0x1400_0000
            || matches!(p & 0xFFFF_FC1F, 0xD61F_0000 | 0xD65F_0000)
            || (p & 0xFFE0_001F) == 0xD420_0000;
        if !is_term {
            continue;
        }
        if data_blocks.iter().any(|&(a, b)| a < s && k < b) {
            continue;
        }
        let mut cur = k;
        while cur < s {
            out.push(cur);
            cur += 4;
        }
    }
    out
}
