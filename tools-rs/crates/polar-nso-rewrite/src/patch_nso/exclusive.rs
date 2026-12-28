//! Exclusive load/store window detection, split/store-first window handling,
//! branch reservation safety checks, and out-of-line retry block recognition.

use std::collections::{BTreeSet, HashMap};

use polar_core::{PolarError, Result};

use crate::asm;
use crate::capstone::{Arm64Disasm, Arm64Insn};
use crate::patch_nso::x18::{has18, num};

pub const EXCL_LD: &[&str] = &[
    "ldxr", "ldaxr", "ldxp", "ldaxp", "ldxrb", "ldaxrb", "ldxrh", "ldaxrh",
];
pub const EXCL_ST: &[&str] = &[
    "stxr", "stlxr", "stxp", "stlxp", "stxrb", "stlxrb", "stxrh", "stlxrh",
];

#[inline]
pub fn is_excl_ld(m: &str) -> bool {
    EXCL_LD.contains(&m)
}

#[inline]
pub fn is_excl_st(m: &str) -> bool {
    EXCL_ST.contains(&m)
}

fn excl_kind(m: &str) -> String {
    let s = m.replace("ldax", "ldx").replace("stlx", "stx");
    s.get(2..).unwrap_or("").to_owned()
}

/// Result of `split_window`.
pub enum SplitWindowResult {
    Found(Vec<Arm64Insn>, Option<u64>, Vec<Arm64Insn>),
    BackwardRetryOfForward,
    None,
}

/// Recognize split exclusive windows (over an unrelated block, or store-first compare-exchange).
pub fn split_window(
    insl: &[Arm64Insn],
    i: usize,
    by_addr: &HashMap<u64, usize>,
    out_stores: &BTreeSet<u64>,
    md: &Arm64Disasm,
) -> SplitWindowResult {
    let load = &insl[i];
    let mut k = i + 1;
    let mut branched = false;
    while k < insl.len() && k - i < 16 {
        if insl[k].address != insl[k - 1].address + 4 {
            return SplitWindowResult::None;
        }
        let m = insl[k].mnemonic.as_str();
        if m == "b.eq" && !branched && k - i <= 8 {
            if let Some(tgt) = insl[k].last_imm() {
                if let Some(&pos) = by_addr.get(&(tgt as u64)) {
                    if pos + 1 < i {
                        let st = &insl[pos];
                        let status = &insl[pos + 1];
                        let load_base =
                            load.operands.last().and_then(|o| o.mem()).map(|mm| mm.base);
                        let st_base = st.operands.last().and_then(|o| o.mem()).map(|mm| mm.base);
                        let load_rt_ch = load
                            .operands
                            .first()
                            .and_then(|o| o.reg())
                            .and_then(|r| md.reg_name(r).as_bytes().first().copied());
                        let st_rt_ch = st
                            .operands
                            .get(1)
                            .and_then(|o| o.reg())
                            .and_then(|r| md.reg_name(r).as_bytes().first().copied());
                        let st_ws = st.operands.first().and_then(|o| o.reg());
                        let status_r = status.operands.first().and_then(|o| o.reg());
                        let status_tgt = status.last_imm();
                        if status.address == st.address + 4
                            && is_excl_st(&st.mnemonic)
                            && excl_kind(&load.mnemonic) == excl_kind(&st.mnemonic)
                            && load_base.is_some()
                            && load_base == st_base
                            && load_rt_ch.is_some()
                            && load_rt_ch == st_rt_ch
                            && status.mnemonic == "cbnz"
                            && status_r.is_some()
                            && status_r == st_ws
                            && status_tgt == Some(load.address as i64)
                            && k + 1 < insl.len()
                            && insl[k + 1].address == insl[k].address + 4
                        {
                            let mut end_opt = Some(&insl[k + 1]);
                            if let Some(e_ins) = end_opt {
                                if e_ins.mnemonic == "b" {
                                    end_opt = e_ins
                                        .last_imm()
                                        .and_then(|t| by_addr.get(&(t as u64)))
                                        .map(|&q| &insl[q]);
                                }
                            }
                            if end_opt.is_some_and(|e| e.mnemonic == "clrex") {
                                if out_stores.contains(&st.address) {
                                    return SplitWindowResult::BackwardRetryOfForward;
                                }
                                if pos > 0
                                    && insl[pos - 1].address + 4 == st.address
                                    && matches!(
                                        insl[pos - 1].mnemonic.as_str(),
                                        "b" | "ret" | "br" | "udf" | "brk" | "hlt"
                                    )
                                {
                                    return SplitWindowResult::Found(
                                        insl[i..=k].to_vec(),
                                        Some(insl[k].address + 4),
                                        vec![st.clone(), status.clone()],
                                    );
                                }
                                return SplitWindowResult::None;
                            }
                        }
                    }
                }
            }
        }
        if m == "b" {
            let Some(tgt) = insl[k].last_imm() else {
                return SplitWindowResult::None;
            };
            let Some(&pos) = by_addr.get(&(tgt as u64)) else {
                return SplitWindowResult::None;
            };
            if pos == 0 || pos == k + 1 || (i <= pos && pos <= k) {
                return SplitWindowResult::None;
            }
            if insl[pos - 1].address + 4 != insl[pos].address
                || !matches!(
                    insl[pos - 1].mnemonic.as_str(),
                    "b" | "ret" | "br" | "udf" | "brk" | "hlt"
                )
            {
                return SplitWindowResult::None;
            }
            let mut j = pos;
            while j < insl.len() && (k - i + 1) + (j - pos) < 16 {
                if j > pos && insl[j].address != insl[j - 1].address + 4 {
                    return SplitWindowResult::None;
                }
                let mj = insl[j].mnemonic.as_str();
                if is_excl_st(mj) {
                    if j + 1 < insl.len()
                        && insl[j + 1].address == insl[j].address + 4
                        && matches!(insl[j + 1].mnemonic.as_str(), "cbz" | "cbnz")
                    {
                        j += 1;
                    }
                    let seg1 = insl[i..=k].to_vec();
                    let seg2 = insl[pos..=j].to_vec();
                    let s1: BTreeSet<u64> = seg1.iter().map(|x| x.address).collect();
                    if seg2.iter().any(|x| s1.contains(&x.address)) {
                        return SplitWindowResult::None;
                    }
                    return SplitWindowResult::Found(seg1, None, seg2);
                }
                if is_excl_ld(mj)
                    || matches!(
                        mj,
                        "clrex" | "b" | "ret" | "bl" | "br" | "blr" | "udf" | "brk" | "hlt" | "svc"
                    )
                {
                    return SplitWindowResult::None;
                }
                j += 1;
            }
            return SplitWindowResult::None;
        }
        if is_excl_st(m)
            || is_excl_ld(m)
            || matches!(
                m,
                "clrex" | "ret" | "bl" | "br" | "blr" | "udf" | "brk" | "hlt" | "svc"
            )
        {
            return SplitWindowResult::None;
        }
        if matches!(m, "cbz" | "cbnz" | "tbz" | "tbnz") || m.starts_with("b.") {
            branched = true;
        }
        k += 1;
    }
    SplitWindowResult::None
}

/// Split exclusive window `(head_segment, optional_head_fallthrough, tail_segment)`.
pub type SplitWindow = (Vec<Arm64Insn>, Option<u64>, Vec<Arm64Insn>);

/// Find contiguous and split exclusive windows that touch `x18`/`w18`.
pub fn find_windows(
    insl: &[Arm64Insn],
    md: &Arm64Disasm,
) -> (Vec<Vec<Arm64Insn>>, Vec<SplitWindow>) {
    let mut out = Vec::new();
    let mut splits = Vec::new();
    let mut by_addr: Option<HashMap<u64, usize>> = None;
    let mut out_stores: BTreeSet<u64> = BTreeSet::new();

    for (i, ins) in insl.iter().enumerate() {
        if !is_excl_ld(&ins.mnemonic) {
            continue;
        }
        let map = by_addr.get_or_insert_with(|| {
            insl.iter()
                .enumerate()
                .map(|(idx, x)| (x.address, idx))
                .collect()
        });
        match split_window(insl, i, map, &out_stores, md) {
            SplitWindowResult::Found(seg1, ft1, seg2) => {
                if seg1.iter().chain(seg2.iter()).any(has18) {
                    splits.push((seg1, ft1, seg2));
                }
                continue;
            }
            SplitWindowResult::BackwardRetryOfForward => continue,
            SplitWindowResult::None => {}
        }
        let mut j = i;
        while j < insl.len() && !is_excl_st(&insl[j].mnemonic) {
            j += 1;
        }
        if j >= insl.len() || j - i >= 16 {
            continue;
        }
        if insl[i + 1..j].iter().any(|x| is_excl_ld(&x.mnemonic)) {
            continue;
        }
        let st_addr = insl[j].address;
        if j + 1 < insl.len() && matches!(insl[j + 1].mnemonic.as_str(), "cbz" | "cbnz") {
            j += 1;
        }
        let seg = &insl[i..=j];
        if seg.iter().any(has18) {
            out.push(seg.to_vec());
            out_stores.insert(st_addr);
        }
    }
    (out, splits)
}

/// Re-encode an `adrp` inside an exclusive window at its copied address `pc`.
pub fn window_adrp(x: &Arm64Insn, s_reg: u32, pc: i64, md: &Arm64Disasm) -> Result<u32> {
    let reg_id =
        x.operands.first().and_then(|o| o.reg()).ok_or_else(|| {
            PolarError::InvalidInput(format!("adrp missing rd at {:#x}", x.address))
        })?;
    let rd = num(md.reg_name(reg_id))
        .ok_or_else(|| PolarError::InvalidInput(format!("adrp bad rd at {:#x}", x.address)))?;
    let imm =
        x.operands.get(1).and_then(|o| o.imm()).ok_or_else(|| {
            PolarError::InvalidInput(format!("adrp missing imm at {:#x}", x.address))
        })?;
    asm::adrp(if rd == 18 { s_reg } else { rd }, pc, imm)
}

/// For windows containing an unconditional `b`, verify no path exits with a live reservation.
pub fn check_window_branches(seg: &[Arm64Insn]) -> Result<()> {
    if !seg.iter().any(|x| x.mnemonic == "b") {
        return Ok(());
    }
    if !seg.windows(2).all(|w| w[1].address == w[0].address + 4) {
        return Err(PolarError::InvalidInput(format!(
            "noncontiguous window {:x}",
            seg[0].address
        )));
    }
    let by_addr: HashMap<u64, &Arm64Insn> = seg.iter().map(|x| (x.address, x)).collect();
    let mut pending: Vec<(u64, bool)> = vec![(seg[0].address, false)];
    let mut seen: BTreeSet<(u64, bool)> = BTreeSet::new();
    while let Some((addr, mut live)) = pending.pop() {
        let Some(&x) = by_addr.get(&addr) else {
            if live {
                return Err(PolarError::InvalidInput(format!(
                    "branch leaves window with live reservation {addr:x}"
                )));
            }
            continue;
        };
        if !seen.insert((addr, live)) {
            continue;
        }
        let m = x.mnemonic.as_str();
        if is_excl_ld(m) {
            live = true;
        } else if is_excl_st(m) || m == "clrex" {
            live = false;
        }
        if m == "b" {
            if let Some(tgt) = x.last_imm() {
                pending.push((tgt as u64, live));
            }
        } else if matches!(m, "cbz" | "cbnz" | "tbz" | "tbnz") || m.starts_with("b.") {
            if let Some(tgt) = x.last_imm() {
                pending.push((tgt as u64, live));
            }
            pending.push((addr + 4, live));
        } else {
            pending.push((addr + 4, live));
        }
    }
    Ok(())
}

/// Recognize an out-of-line retry block whose branch `insl[k]` targets `wseg`'s store-exclusive.
pub fn retry_block(
    insl: &[Arm64Insn],
    k: usize,
    wseg: &[Arm64Insn],
) -> Option<(Vec<Arm64Insn>, Vec<Arm64Insn>)> {
    let t = insl[k].last_imm()? as u64;
    let tail: Vec<Arm64Insn> = wseg.iter().filter(|y| y.address >= t).cloned().collect();
    if tail.is_empty() || !is_excl_st(&tail[0].mnemonic) {
        return None;
    }
    let lo = k.saturating_sub(7);
    for p in (lo..k).rev() {
        let q = &insl[p];
        let m = q.mnemonic.as_str();
        if is_excl_ld(m) {
            return Some((insl[p..=k].to_vec(), tail));
        }
        if matches!(
            m,
            "b" | "bl" | "br" | "blr" | "ret" | "cbz" | "cbnz" | "tbz" | "tbnz"
        ) || m.starts_with("b.")
            || is_excl_st(m)
        {
            return None;
        }
    }
    None
}
