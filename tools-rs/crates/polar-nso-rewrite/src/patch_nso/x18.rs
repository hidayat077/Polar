//! `x18` instruction analysis, `subst`, `sp_delta`, `csel` stack-free scratch proof,
//! `casp` pair detection, `tail_call` verifier, `jump_bytes_far`, and per-function analysis.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::OnceLock;

use polar_core::{PolarError, Result};
use regex::Regex;

use crate::capstone::{Arm64Disasm, Arm64Insn};
use crate::jump_solver;
use crate::patch_nso::exclusive::{find_windows, retry_block};
use crate::patch_nso::scan::{op_str_has_18, rd32};

const SELECT_WRITES: &[&str] = &[
    "adr", "adrp", "add", "adds", "and", "ands", "asr", "bic", "csel", "eor", "ldr", "ldrb",
    "ldrh", "ldrsb", "ldrsh", "ldrsw", "ldur", "lsl", "lsr", "mov", "movn", "movz", "mul", "orn",
    "orr", "sbfx", "sub", "subs", "ubfx",
];
const SELECT_READS: &[&str] = &[
    "cmp", "cmn", "tst", "nop", "str", "strb", "strh", "stur", "sturb", "sturh",
];

/// Parse register number from `xN` or `wN`.
pub fn num(name: &str) -> Option<u32> {
    let b = name.as_bytes();
    if b.len() >= 2 && matches!(b[0], b'x' | b'w') && b[1..].iter().all(|c| c.is_ascii_digit()) {
        name[1..].parse::<u32>().ok()
    } else {
        None
    }
}

/// True if `ins` names `x18` or `w18` in its operand text.
pub fn has18(ins: &Arm64Insn) -> bool {
    op_str_has_18(&ins.op_str)
}

/// Return `(read_reg_names, write_reg_names)` from Capstone `regs_access`.
pub fn regset<'a>(ins: &Arm64Insn, md: &'a Arm64Disasm) -> (BTreeSet<&'a str>, BTreeSet<&'a str>) {
    let r = ins.regs_read.iter().map(|&id| md.reg_name(id)).collect();
    let w = ins.regs_write.iter().map(|&id| md.reg_name(id)).collect();
    (r, w)
}

/// General-purpose register numbers written by `p` (handling `fp` -> 29, `lr` -> 30).
pub fn written_nums(p: &Arm64Insn, md: &Arm64Disasm) -> BTreeSet<u32> {
    p.regs_write
        .iter()
        .filter_map(|&id| {
            let nm = md.reg_name(id);
            match nm {
                "lr" => Some(30),
                "fp" => Some(29),
                other => num(other),
            }
        })
        .collect()
}

/// True if `p` writes GPR number `reg_n` (excluding compares `cmp`/`cmn`/`tst`).
pub fn writes_reg_num(p: &Arm64Insn, reg_n: u32, md: &Arm64Disasm) -> bool {
    !matches!(p.mnemonic.as_str(), "cmp" | "cmn" | "tst") && written_nums(p, md).contains(&reg_n)
}

/// Extract all `xN`/`wN` register numbers appearing in `op_str` or `regs_access()`.
pub fn regs_in(ins: &Arm64Insn, md: &Arm64Disasm) -> BTreeSet<u32> {
    let mut s = BTreeSet::new();
    extract_xw_nums(&ins.op_str, &mut s);
    for &id in ins.regs_read.iter().chain(ins.regs_write.iter()) {
        if let Some(n) = num(md.reg_name(id)) {
            s.insert(n);
        }
    }
    s
}

pub(crate) fn extract_xw_nums(text: &str, out: &mut BTreeSet<u32>) {
    let b = text.as_bytes();
    let len = b.len();
    let mut i = 0;
    while i < len {
        if (b[i] == b'x' || b[i] == b'w')
            && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
        {
            let mut j = i + 1;
            while j < len && b[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && (j == len || !(b[j].is_ascii_alphanumeric() || b[j] == b'_')) {
                if let Ok(n) = text[i + 1..j].parse::<u32>() {
                    out.insert(n);
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
}

/// Pick `n` free scratch registers in `0..16` avoiding `avoid` and `18`.
pub fn pick(avoid: &BTreeSet<u32>, n: usize) -> Result<Vec<u32>> {
    let out: Vec<u32> = (0u32..16)
        .filter(|r| !avoid.contains(r) && *r != 18)
        .take(n)
        .collect();
    if out.len() != n {
        return Err(PolarError::InvalidInput(format!(
            "cannot pick {n} scratch registers avoiding {avoid:?}"
        )));
    }
    Ok(out)
}

fn replace_18_with(op_str: &str, s_reg: u32) -> String {
    let b = op_str.as_bytes();
    let len = b.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;
    while i < len {
        if i + 2 < len
            && (b[i] == b'x' || b[i] == b'w')
            && b[i + 1] == b'1'
            && b[i + 2] == b'8'
            && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
            && (i + 3 == len || !(b[i + 3].is_ascii_alphanumeric() || b[i + 3] == b'_'))
        {
            out.push(b[i] as char);
            out.push_str(&s_reg.to_string());
            i += 3;
        } else {
            out.push(b[i] as char);
            i += 1;
        }
    }
    out
}

/// Rename `x18`/`w18` -> `xS`/`wS` across the 4 AArch64 5-bit register fields,
/// verified against Capstone disassembly text.
pub fn subst(ins: &Arm64Insn, s_reg: u32, md: &mut Arm64Disasm) -> Result<u32> {
    let w = ins.word;
    let want = replace_18_with(&ins.op_str, s_reg);
    let pos: Vec<u32> = [0u32, 5, 10, 16]
        .into_iter()
        .filter(|&p| ((w >> p) & 31) == 18)
        .collect();
    let mut matched = None;
    'outer: for k in (1..=pos.len()).rev() {
        let mut idx: Vec<usize> = (0..k).collect();
        loop {
            let mut nw = w;
            for &ci in &idx {
                let p = pos[ci];
                nw = (nw & !(31 << p)) | (s_reg << p);
            }
            let ok = md
                .with_word_lite(nw, ins.address, |m, os| m == ins.mnemonic && os == want)
                .unwrap_or(false);
            if ok {
                matched = Some(nw);
                break 'outer;
            }
            // Next k-combination in lexicographical order
            let mut t = k;
            while t > 0 && idx[t - 1] == pos.len() - k + (t - 1) {
                t -= 1;
            }
            if t == 0 {
                break;
            }
            idx[t - 1] += 1;
            for j in t..k {
                idx[j] = idx[j - 1] + 1;
            }
        }
    }
    matched.ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "subst fail {:x} {} {}",
            ins.address, ins.mnemonic, ins.op_str
        ))
    })
}

fn parse_signed_hex_or_dec(s: &str) -> Option<i32> {
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else {
        (false, s)
    };
    let val = if let Some(h) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        i32::from_str_radix(h, 16).ok()?
    } else {
        rest.parse::<i32>().ok()?
    };
    Some(if neg { -val } else { val })
}

/// Return the writeback SP delta (`[sp, #imm]!` or `[sp], #imm`), or `0` if none.
pub fn sp_delta(ins: &Arm64Insn) -> Result<i32> {
    static RE_PRE: OnceLock<Regex> = OnceLock::new();
    static RE_POST: OnceLock<Regex> = OnceLock::new();
    let re_pre = RE_PRE.get_or_init(|| {
        Regex::new(r"\[sp, #(-?(?:0x)?[0-9a-f]+)\]!").unwrap_or_else(|_| unreachable!())
    });
    let re_post = RE_POST.get_or_init(|| {
        Regex::new(r"\[sp\], #(-?(?:0x)?[0-9a-f]+)$").unwrap_or_else(|_| unreachable!())
    });
    if let Some(c) = re_pre.captures(&ins.op_str) {
        if let Some(v) = c.get(1).and_then(|m| parse_signed_hex_or_dec(m.as_str())) {
            return Ok(v);
        }
    }
    if let Some(c) = re_post.captures(&ins.op_str) {
        if let Some(v) = c.get(1).and_then(|m| parse_signed_hex_or_dec(m.as_str())) {
            return Ok(v);
        }
    }
    if ins.op_str.starts_with("sp,") || ins.op_str.starts_with("wsp,") {
        return Err(PolarError::InvalidInput(format!(
            "writes sp: {:x} {}",
            ins.address, ins.op_str
        )));
    }
    Ok(0)
}

/// Decoded `csel` with one guest `x18` source and a normal register destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectX18Args {
    pub rd: u32,
    pub other: u32,
    pub other_cond: u32,
    pub wide: bool,
}

pub fn select_x18(ins: &Arm64Insn) -> Option<SelectX18Args> {
    let w = ins.word;
    let rd = w & 31;
    let rn = (w >> 5) & 31;
    let rm = (w >> 16) & 31;
    let cond = (w >> 12) & 15;
    if (w & 0x7FE0_0C00) != 0x1A80_0000
        || rd == 18
        || rd == 31
        || (rn == 18) == (rm == 18)
        || cond >= 14
    {
        return None;
    }
    Some(SelectX18Args {
        rd,
        other: if rn == 18 { rm } else { rn },
        other_cond: cond ^ u32::from(rn == 18),
        wide: (w >> 31) != 0,
    })
}

/// Find one dead AAPCS64 temporary (`x9..=x17`, excluding `rd`) after `at` inside the same FDE.
pub fn select_scratch(
    at: u64,
    by_address: &HashMap<u64, &Arm64Insn>,
    function_end: u64,
    rd: u32,
    md: &Arm64Disasm,
) -> Option<u32> {
    let mut budget = 64usize;

    fn dead_after(
        pc: u64,
        pending: BTreeSet<u32>,
        budget: &mut usize,
        by_address: &HashMap<u64, &Arm64Insn>,
        function_end: u64,
        md: &Arm64Disasm,
    ) -> BTreeSet<u32> {
        if pending.is_empty() || *budget == 0 || pc >= function_end {
            return BTreeSet::new();
        }
        let Some(&ins) = by_address.get(&pc) else {
            return BTreeSet::new();
        };
        *budget -= 1;
        let m = ins.mnemonic.as_str();
        if m == "ret" && ins.op_str.is_empty() {
            return pending;
        }
        if m == "b" {
            let Some(tgt) = ins.last_imm() else {
                return BTreeSet::new();
            };
            return dead_after(tgt as u64, pending, budget, by_address, function_end, md);
        }
        if m.starts_with("b.") || matches!(m, "cbz" | "cbnz" | "tbz" | "tbnz") {
            let used = regs_in(ins, md);
            let next_pending: BTreeSet<u32> = pending.difference(&used).copied().collect();
            let a = dead_after(
                pc + 4,
                next_pending.clone(),
                budget,
                by_address,
                function_end,
                md,
            );
            let Some(tgt) = ins.last_imm() else {
                return BTreeSet::new();
            };
            let b = dead_after(
                tgt as u64,
                next_pending,
                budget,
                by_address,
                function_end,
                md,
            );
            return a.intersection(&b).copied().collect();
        }
        if !SELECT_WRITES.contains(&m) && !SELECT_READS.contains(&m) {
            return BTreeSet::new();
        }
        let mut dead = BTreeSet::new();
        if SELECT_WRITES.contains(&m) && !ins.writeback {
            let (dst, sources) = ins
                .op_str
                .split_once(',')
                .unwrap_or((ins.op_str.as_str(), ""));
            if let Some(dst_n) = num(dst) {
                if pending.contains(&dst_n) {
                    let mut read_nums = BTreeSet::new();
                    for &rid in &ins.regs_read {
                        if let Some(n) = num(md.reg_name(rid)) {
                            read_nums.insert(n);
                        }
                    }
                    extract_xw_nums(sources, &mut read_nums);
                    if !read_nums.contains(&dst_n) {
                        dead.insert(dst_n);
                    }
                }
            }
        }
        let used = regs_in(ins, md);
        let next_pending: BTreeSet<u32> = pending.difference(&used).copied().collect();
        let rest = dead_after(pc + 4, next_pending, budget, by_address, function_end, md);
        dead.union(&rest).copied().collect()
    }

    let initial: BTreeSet<u32> = (9..18).filter(|&r| r != rd).collect();
    dead_after(at + 4, initial, &mut budget, by_address, function_end, md)
        .into_iter()
        .next()
}

/// True if `ins` is `casp{a}{l}` whose compare pair (`Rs`) or new-value pair (`Rt`) is `x18, x19`.
pub fn casp_pair18(ins: &Arm64Insn) -> bool {
    let w = ins.word;
    (w & 0xBFA0_7C00) == 0x0820_7C00 && (((w >> 16) & 31) == 18 || (w & 31) == 18)
}

fn is_plain_ldr_x18(op_str: &str, allow_pair: bool) -> bool {
    static RE_LDR: OnceLock<Regex> = OnceLock::new();
    static RE_LDP: OnceLock<Regex> = OnceLock::new();
    if allow_pair {
        let re = RE_LDP.get_or_init(|| {
            Regex::new(r"^x18, (x\d+, )?\[(x\d+|sp)(, #(0x[0-9a-f]+|\d+))?\]$")
                .unwrap_or_else(|_| unreachable!())
        });
        re.is_match(op_str)
    } else {
        let re = RE_LDR.get_or_init(|| {
            Regex::new(r"^x18, \[(x\d+|sp)(, #(0x[0-9a-f]+|\d+))?\]$")
                .unwrap_or_else(|_| unreachable!())
        });
        re.is_match(op_str)
    }
}

pub fn tail_call_at_end(insl: &[Arm64Insn], j: usize, md: &Arm64Disasm) -> bool {
    if j + 1 != insl.len() {
        return false;
    }
    for p in insl[..j].iter().rev() {
        if !p.regs_write.iter().any(|&r| md.reg_name(r) == "x18") {
            continue;
        }
        return p.mnemonic == "ldr" && is_plain_ldr_x18(&p.op_str, false);
    }
    false
}

pub fn tail_call_padded(insl: &[Arm64Insn], j: usize, md: &Arm64Disasm) -> bool {
    if j + 1 >= insl.len() {
        return false;
    }
    if insl[j + 1..]
        .iter()
        .any(|p| !(p.mnemonic == "nop" || (p.mnemonic == "udf" && p.op_str == "#0")))
    {
        return false;
    }
    if !insl.windows(2).all(|w| w[1].address == w[0].address + 4) {
        return false;
    }
    for p in &insl[..j] {
        if !matches!(
            p.mnemonic.as_str(),
            "mov"
                | "ldr"
                | "ldrb"
                | "ldrh"
                | "ldur"
                | "ldurb"
                | "ldurh"
                | "ldp"
                | "add"
                | "str"
                | "strb"
                | "strh"
                | "stur"
                | "sturb"
                | "sturh"
                | "stp"
        ) {
            return false;
        }
        if p.regs_write.iter().any(|&r| {
            matches!(
                md.reg_name(r),
                "sp" | "wsp" | "fp" | "lr" | "x29" | "w29" | "x30" | "w30"
            )
        }) {
            return false;
        }
    }
    for p in insl[..j].iter().rev() {
        if !p
            .regs_write
            .iter()
            .any(|&r| matches!(md.reg_name(r), "x18" | "w18"))
        {
            continue;
        }
        return matches!(p.mnemonic.as_str(), "ldr" | "ldp") && is_plain_ldr_x18(&p.op_str, true);
    }
    false
}

/// Full tail-call verifier for `br x18` (terminal, padded, 16-byte framed thunk, or N-byte frame).
pub fn tail_call(insl: &[Arm64Insn], j: usize, md: &Arm64Disasm) -> bool {
    if j + 1 == insl.len() {
        return tail_call_at_end(insl, j, md);
    }
    if tail_call_padded(insl, j, md) {
        return true;
    }
    if j < 4 || !insl.windows(2).all(|w| w[1].address == w[0].address + 4) {
        return false;
    }
    let writes_has = |p: &Arm64Insn, names: &[&str]| -> bool {
        p.regs_write
            .iter()
            .any(|&r| names.contains(&md.reg_name(r)))
    };
    let is_cond = |p: &Arm64Insn| -> bool {
        matches!(p.mnemonic.as_str(), "cbz" | "cbnz" | "tbz" | "tbnz")
            || p.mnemonic.starts_with("b.")
    };

    let load = (0..j)
        .rev()
        .find(|&k| writes_has(&insl[k], &["x18", "w18"]));
    let Some(load) = load else {
        return false;
    };
    if !matches!(insl[load].mnemonic.as_str(), "ldr" | "ldp")
        || !is_plain_ldr_x18(&insl[load].op_str, true)
    {
        return false;
    }

    static RE_SP_IMM: OnceLock<Regex> = OnceLock::new();
    static RE_LDP_FP_LR: OnceLock<Regex> = OnceLock::new();
    let re_sp_imm = RE_SP_IMM.get_or_init(|| {
        Regex::new(r"^sp, sp, #(0x[0-9a-f]+|\d+)$").unwrap_or_else(|_| unreachable!())
    });
    let re_ldp_fp_lr = RE_LDP_FP_LR.get_or_init(|| {
        Regex::new(r"^x29, x30, \[sp(, #(0x[0-9a-f]+|\d+))?\]$").unwrap_or_else(|_| unreachable!())
    });

    let thunk = insl[0].mnemonic == "stp" && insl[0].op_str == "x29, x30, [sp, #-0x10]!";
    let (restore, start, disp, mut saved, mut fp_set) = if thunk {
        if insl[1].mnemonic != "mov" || insl[1].op_str != "x29, sp" {
            return false;
        }
        if insl[j - 1].mnemonic != "ldp" || insl[j - 1].op_str != "x29, x30, [sp], #0x10" {
            return false;
        }
        (j - 1, 2usize, 0i32, true, true)
    } else {
        let sub_val = if insl[0].mnemonic == "sub" {
            re_sp_imm
                .captures(&insl[0].op_str)
                .and_then(|c| c.get(1))
                .and_then(|m| parse_signed_hex_or_dec(m.as_str()))
        } else {
            None
        };
        let add_val = if insl[j - 1].mnemonic == "add" {
            re_sp_imm
                .captures(&insl[j - 1].op_str)
                .and_then(|c| c.get(1))
                .and_then(|m| parse_signed_hex_or_dec(m.as_str()))
        } else {
            None
        };
        let (Some(sv), Some(av)) = (sub_val, add_val) else {
            return false;
        };
        if sv != av {
            return false;
        }
        let Some(rest) = (1..j - 1)
            .rev()
            .find(|&k| insl[k].mnemonic == "ldp" && re_ldp_fp_lr.is_match(&insl[k].op_str))
        else {
            return false;
        };
        let Some(mem) = insl[rest].operands.last().and_then(|o| o.mem()) else {
            return false;
        };
        if mem.disp < 0 || mem.disp + 16 > sv {
            return false;
        }
        (rest, 1usize, mem.disp, false, false)
    };

    let tail = load.min(restore);
    let after_br = insl[j].address;
    let mut setup_end = insl[start].address;
    let mut targets = Vec::new();
    let mut guarded = false;

    for k in start..j - 1 {
        let p = &insl[k];
        if k == restore {
            continue;
        }
        if is_cond(p) || p.mnemonic == "b" {
            let Some(t) = p.last_imm() else {
                return false;
            };
            let tu = t as u64;
            if !saved || k >= restore || (p.mnemonic == "b" && k >= tail) {
                return false;
            }
            if tu > after_br {
                guarded = true;
            } else if thunk {
                return false;
            }
            targets.push(tu);
            continue;
        }
        if matches!(p.mnemonic.as_str(), "bl" | "blr") {
            if thunk || !saved || k >= tail {
                return false;
            }
            continue;
        }
        if matches!(
            p.mnemonic.as_str(),
            "br" | "ret"
                | "udf"
                | "brk"
                | "hlt"
                | "svc"
                | "hvc"
                | "smc"
                | "msr"
                | "sys"
                | "dc"
                | "ic"
        ) {
            return false;
        }
        if writes_has(p, &["sp", "wsp", "lr", "x30", "w30"]) {
            return false;
        }
        if writes_has(p, &["fp", "x29", "w29"]) {
            let sets_fp = if p.mnemonic == "mov" {
                p.op_str == "x29, sp" && disp == 0
            } else {
                p.mnemonic == "add"
                    && p.op_str.starts_with("x29, sp, #")
                    && p.operands.get(2).and_then(|o| o.imm()) == Some(i64::from(disp))
            };
            if k > restore || fp_set || !saved || !sets_fp {
                return false;
            }
            fp_set = true;
            setup_end = insl[k + 1].address;
            continue;
        }
        if !saved && p.mnemonic == "stp" && p.op_str == insl[restore].op_str {
            saved = true;
            setup_end = insl[k + 1].address;
            continue;
        }
        if !p.op_str.contains('[')
            || p.mnemonic.starts_with("ldr")
            || p.mnemonic.starts_with("ldur")
            || p.mnemonic.starts_with("ldp")
            || p.mnemonic.starts_with("ldar")
            || p.mnemonic.starts_with("prfm")
        {
            continue;
        }
        if k > restore
            || !matches!(
                p.mnemonic.as_str(),
                "str" | "strb" | "strh" | "stur" | "sturb" | "sturh" | "stp"
            )
            || p.writeback
        {
            return false;
        }
        let Some(mem) = p.operands.last().and_then(|o| o.mem()) else {
            return false;
        };
        let base = md.reg_name(mem.base);
        if !matches!(base, "sp" | "fp" | "x29") {
            if thunk {
                return false;
            }
            continue;
        }
        if mem.index != 0 || (base != "sp" && !fp_set) {
            return false;
        }
        let at = mem.disp + if base != "sp" { disp } else { 0 };
        let mut size = match p.mnemonic.as_bytes().last().copied() {
            Some(b'b') => 1i32,
            Some(b'h') => 2i32,
            _ => p
                .operands
                .first()
                .and_then(|o| o.reg())
                .and_then(|r| md.reg_name(r).as_bytes().first().copied())
                .map(|c| match c {
                    b'x' | b'd' => 8,
                    b'w' | b's' => 4,
                    b'q' => 16,
                    b'h' => 2,
                    b'b' => 1,
                    _ => 8,
                })
                .unwrap_or(8),
        };
        if p.mnemonic == "stp" {
            size *= 2;
        }
        if at < 0 || (at < disp + 16 && at + size > disp) {
            return false;
        }
    }
    if !saved {
        return false;
    }

    let suffix = &insl[j + 1..];
    let mut leaves = false;
    for p in suffix {
        if p.mnemonic == "bl" {
            let Some(tgt) = p.last_imm() else {
                return false;
            };
            let tu = tgt as u64;
            if insl[0].address <= tu && tu <= insl[insl.len() - 1].address {
                return false;
            }
            leaves = true;
        } else if (is_cond(p) || p.mnemonic == "b")
            && p.last_imm().is_some_and(|t| (t as u64) <= after_br)
        {
            return false;
        }
    }
    if thunk {
        let last_ok = suffix
            .last()
            .is_some_and(|p| matches!(p.mnemonic.as_str(), "bl" | "udf" | "b"));
        let has_bad = suffix
            .iter()
            .any(|p| matches!(p.mnemonic.as_str(), "ret" | "br" | "blr"));
        if !guarded || !leaves || !last_ok || has_bad {
            return false;
        }
    }

    !targets
        .into_iter()
        .any(|t| t < setup_end || (insl[restore].address < t && t <= after_br))
}

/// Search up to 32 instructions back for a byte/halfword jump table whose `add` is far before `br x18`.
pub fn jump_bytes_far(
    insl: &[Arm64Insn],
    j: usize,
    md: &Arm64Disasm,
    mut half: impl FnMut(u64) -> Option<usize>,
) -> Option<(u64, usize)> {
    let ctx = &insl[j.saturating_sub(32)..j];
    let mut add_idx = None;
    for (k, p) in ctx.iter().enumerate().rev() {
        if p.mnemonic == "add" && p.op_str.starts_with("x18, x18,") && p.op_str.contains("lsl #2") {
            add_idx = Some(k);
            break;
        }
        if writes_reg_num(p, 18, md) {
            return None;
        }
    }
    let k = add_idx?;
    let p = &ctx[k];
    let r2 = p.operands.get(2)?.reg()?;
    let rn = md.reg_name(r2);
    let idx = match rn {
        "lr" => 30,
        "fp" => 29,
        other => num(other)?,
    };
    let base = ctx[..k]
        .iter()
        .rev()
        .find(|q| q.mnemonic == "adr" && q.op_str.starts_with("x18,"))
        .and_then(|q| q.operands.get(1))
        .and_then(|o| o.imm())? as u64;
    let ld = ctx[..k].iter().rev().find(|q| {
        matches!(q.mnemonic.as_str(), "ldrb" | "ldrsb" | "ldrh" | "ldrsh")
            && q.operands
                .first()
                .and_then(|o| o.reg())
                .and_then(|r| num(md.reg_name(r)))
                == Some(idx)
    })?;
    let width = if matches!(ld.mnemonic.as_str(), "ldrb" | "ldrsb") {
        256
    } else {
        half(base).unwrap_or(65536)
    };
    Some((base, width))
}

#[inline]
fn is_excl_ld_word(w: u32) -> bool {
    (w & 0x3FFF_7C00) == 0x085F_7C00 || (w & 0xBFFF_0000) == 0x887F_0000
}

#[inline]
fn is_excl_st_word(w: u32) -> bool {
    (w & 0x3FE0_7C00) == 0x0800_7C00 || (w & 0xBFE0_0000) == 0x8820_0000
}

#[inline]
fn is_cbz_cbnz_word(w: u32) -> bool {
    (w & 0x7E00_0000) == 0x3400_0000
}

#[inline]
fn branch_b_delta(w: u32) -> Option<i64> {
    if (w & 0xFC00_0000) == 0x1400_0000 {
        let mut d = i64::from(w & 0x03FF_FFFF);
        d -= (d & 0x0200_0000) << 1;
        Some(d * 4)
    } else {
        None
    }
}

#[inline]
fn branch_beq_delta(w: u32) -> Option<i64> {
    if (w & 0xFF00_001F) == 0x5400_0000 {
        let mut d = i64::from((w >> 5) & 0x7FFFF);
        d -= (d & 0x40000) << 1;
        Some(d * 4)
    } else {
        None
    }
}

#[inline]
fn has_x18_in(x18_sorted: &[usize], lo_addr: usize, hi_incl: usize) -> bool {
    let lo = x18_sorted.partition_point(|&x| x < lo_addr);
    let hi = x18_sorted.partition_point(|&x| x <= hi_incl);
    lo < hi
}

/// Conservative raw-word check whether an exclusive load at `a` can form a contiguous or split
/// window touching any address in `x18_sorted`. Matches `exclusive::find_windows` bounds.
fn excl_window_touches_x18(
    img: &[u8],
    fa: usize,
    end: usize,
    a: usize,
    x18_sorted: &[usize],
) -> bool {
    let max_len = 16usize;
    let mut k = 1usize;
    while k < max_len && a + k * 4 + 4 <= end {
        let ka = a + k * 4;
        let kw = rd32(img, ka);
        if let Some(d) = branch_beq_delta(kw) {
            if k <= 8 {
                let tgt = ka as i64 + d;
                if tgt >= fa as i64 && (tgt as usize) + 8 <= end {
                    let t = tgt as usize;
                    if has_x18_in(x18_sorted, a, ka) || has_x18_in(x18_sorted, t, t + 4) {
                        return true;
                    }
                }
            }
        } else if let Some(d) = branch_b_delta(kw) {
            let tgt = ka as i64 + d;
            if tgt >= fa as i64 && (tgt as usize) < end {
                let t = tgt as usize;
                let rem = max_len.saturating_sub(k + 1);
                let tail_end = (t + (rem + 1) * 4).min(end);
                if has_x18_in(x18_sorted, a, ka) || has_x18_in(x18_sorted, t, tail_end) {
                    return true;
                }
            }
        }
        if is_excl_st_word(kw) {
            let mut win_end = ka;
            if ka + 8 <= end && is_cbz_cbnz_word(rd32(img, ka + 4)) {
                win_end = ka + 4;
            }
            return has_x18_in(x18_sorted, a, win_end);
        }
        if is_excl_ld_word(kw) {
            return false;
        }
        k += 1;
    }
    false
}

/// Fast raw-word pre-filter before full Capstone disassembly of `[fa, fb)`.
/// Returns `(needs_disasm, has_br18)`.
pub fn fn_needs_disasm(
    img: &[u8],
    fa: usize,
    fb: usize,
    check_csel: bool,
    x18_sorted: &[usize],
) -> (bool, bool) {
    let end = fb.min(img.len());
    if end < fa + 4 {
        return (false, false);
    }
    let mut need = false;
    let mut a = fa;
    while a + 4 <= end {
        let w = rd32(img, a);
        if w == 0xD61F_0240 {
            return (true, true);
        }
        if !need {
            if is_excl_ld_word(w) {
                if excl_window_touches_x18(img, fa, end, a, x18_sorted) {
                    need = true;
                }
            } else if check_csel && (w & 0x7FE0_0C00) == 0x1A80_0000 {
                let rd = w & 31;
                let rn = (w >> 5) & 31;
                let rm = (w >> 16) & 31;
                let cond = (w >> 12) & 15;
                if rd != 18 && rd != 31 && (rn == 18) != (rm == 18) && cond < 14 {
                    need = true;
                }
            }
        }
        a += 4;
    }
    (need, false)
}

/// Retry-window parts `(head_addrs, optional_head_ft, tail_addrs, tail_ft)`.
pub type RetryParts = (Vec<u64>, Option<u64>, Vec<u64>, u64);

/// Result of analysing one function or piece `(fa, fb)`.
#[derive(Debug, Clone)]
pub struct FnAnalysis {
    pub range: (usize, usize),
    pub windows: Vec<Vec<u64>>,
    pub splits: Vec<(Vec<u64>, Vec<u64>)>,
    pub split_mid: BTreeSet<u64>,
    pub done: BTreeSet<u64>,
    pub newly_accepted: BTreeSet<u64>,
    pub selects: BTreeMap<u64, (SelectX18Args, u32)>,
    pub jumps: BTreeMap<u64, (u64, usize)>,
    pub tabjumps: BTreeMap<u64, Vec<u64>>,
    pub tailcalls: BTreeSet<u64>,
    pub retries: Vec<RetryParts>,
    pub rmid: BTreeSet<u64>,
    pub solved: Option<jump_solver::SolveResult>,
}

/// Shared read-only context for parallel `analyse_fn`.
pub struct AnalyseCtx<'a> {
    pub img: &'a [u8],
    pub function_ends: &'a HashMap<usize, usize>,
    pub fde_starts: &'a BTreeSet<usize>,
    pub entries_in: &'a BTreeMap<(usize, usize), BTreeSet<u64>>,
    pub pads_at: &'a BTreeMap<usize, Vec<(usize, usize)>>,
    pub func_of: &'a (dyn Fn(usize) -> (usize, usize) + Sync),
}

// SAFETY: `AnalyseCtx` only holds shared references and a pure function pointer/Sync closure.
pub fn analyse_fn(
    fa: usize,
    fb: usize,
    ctx: &AnalyseCtx<'_>,
    md: &mut Arm64Disasm,
) -> Result<FnAnalysis> {
    let insl = md.disasm_range_skip_invalid(&ctx.img[fa..fb], fa as u64);
    let (mut ws, sps) = find_windows(&insl, md);
    let mut fn_done = BTreeSet::new();
    let mut fn_new = BTreeSet::new();
    let mut fn_selects = BTreeMap::new();
    let mut fn_jumps = BTreeMap::new();
    let mut fn_tabjumps: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut fn_tailcalls = BTreeSet::new();
    let mut fn_retries = Vec::new();
    let mut fn_splits = Vec::new();
    let mut fn_split_mid = BTreeSet::new();
    let mut local_solved: Option<jump_solver::SolveResult> = None;

    for wseg in &ws {
        for x in wseg {
            fn_done.insert(x.address);
        }
        if wseg.iter().any(|x| x.mnemonic == "b") {
            fn_new.insert(wseg[0].address);
        }
    }
    let split_count = sps.len();
    for (seg1, ft1, seg2) in sps {
        let mut both = seg1.clone();
        both.extend(seg2.iter().cloned());
        if both.iter().any(|x| fn_done.contains(&x.address)) {
            return Err(PolarError::InvalidInput(format!(
                "split window overlaps a window {:x}",
                seg1[0].address
            )));
        }
        let a1: Vec<u64> = seg1.iter().map(|x| x.address).collect();
        let a2: Vec<u64> = seg2.iter().map(|x| x.address).collect();
        let ft2 = seg2.last().map_or(0, |x| x.address + 4);
        for x in &both {
            fn_done.insert(x.address);
        }
        for x in both.iter().skip(1) {
            fn_split_mid.insert(x.address);
        }
        ws.push(both);
        fn_splits.push((a1.clone(), a2.clone()));
        fn_retries.push((a1, ft1, a2, ft2));
    }

    let mut by_address: Option<HashMap<u64, &Arm64Insn>> = None;

    fn ensure_solved<'s>(
        fa: usize,
        fb: usize,
        ctx: &AnalyseCtx<'_>,
        insl_ref: &[Arm64Insn],
        md_ref: &Arm64Disasm,
        slot: &'s mut Option<jump_solver::SolveResult>,
    ) -> &'s jump_solver::SolveResult {
        if slot.is_none() {
            let entries: Vec<u64> = ctx
                .entries_in
                .get(&(fa, fb))
                .map(|s| s.iter().copied().collect())
                .unwrap_or_default();
            let landing: BTreeMap<usize, Vec<(usize, usize)>> = ctx
                .pads_at
                .range(fa..fb)
                .map(|(&a, r)| (a, r.clone()))
                .collect();
            let unwound = (ctx.func_of)(fa) == (fa, fb) && ctx.fde_starts.contains(&fa);
            *slot = Some(jump_solver::solve(
                insl_ref,
                ctx.img,
                md_ref,
                &entries,
                &[],
                &landing,
                unwound,
            ));
        }
        slot.as_ref().unwrap_or_else(|| unreachable!())
    }

    for (j, ins) in insl.iter().enumerate() {
        if ins.mnemonic == "csel" && !fn_done.contains(&ins.address) {
            if let Some(&fend) = ctx.function_ends.get(&fa) {
                if (ins.address as usize) < fend && fend <= fb {
                    if let Some(args) = select_x18(ins) {
                        let map = by_address
                            .get_or_insert_with(|| insl.iter().map(|p| (p.address, p)).collect());
                        if let Some(temp) =
                            select_scratch(ins.address, map, fend as u64, args.rd, md)
                        {
                            fn_selects.insert(ins.address, (args, temp));
                        }
                    }
                }
            }
        }
        if ins.mnemonic == "br" && ins.op_str == "x18" {
            let mut base: Option<u64> = None;
            let mut width: Option<usize> = None;
            let ctx_slice = &insl[j.saturating_sub(16)..j];
            for p in ctx_slice.iter().rev() {
                if p.mnemonic == "adr" && p.op_str.starts_with("x18,") {
                    base = p.operands.get(1).and_then(|o| o.imm()).map(|v| v as u64);
                    break;
                }
            }
            for p in ctx_slice.iter().rev() {
                if p.mnemonic == "add"
                    && p.op_str.starts_with("x18, x18,")
                    && p.op_str.contains("lsl #2")
                {
                    if let Some(r2) = p.operands.get(2).and_then(|o| o.reg()) {
                        let rn = md.reg_name(r2);
                        let idx = match rn {
                            "lr" => Some(30),
                            "fp" => Some(29),
                            other => num(other),
                        };
                        if let Some(idx) = idx {
                            for q in ctx_slice.iter().rev() {
                                let q_rd = q
                                    .operands
                                    .first()
                                    .and_then(|o| o.reg())
                                    .and_then(|r| num(md.reg_name(r)));
                                if q_rd != Some(idx) {
                                    continue;
                                }
                                if matches!(q.mnemonic.as_str(), "ldrb" | "ldrsb") {
                                    width = Some(256);
                                } else if matches!(q.mnemonic.as_str(), "ldrh" | "ldrsh") {
                                    let hp = if q.mnemonic == "ldrh" {
                                        base.and_then(|b| {
                                            let (found, _) = ensure_solved(
                                                fa,
                                                fb,
                                                ctx,
                                                &insl,
                                                md,
                                                &mut local_solved,
                                            );
                                            let tgt = found.get(&ins.address)?;
                                            if tgt.is_empty()
                                                || tgt.iter().any(|&t| t < b || ((t - b) & 3) != 0)
                                            {
                                                return None;
                                            }
                                            tgt.iter().map(|&t| ((t - b) / 4) as usize + 1).max()
                                        })
                                    } else {
                                        None
                                    };
                                    width = Some(hp.unwrap_or(65536));
                                }
                                if width.is_some() {
                                    break;
                                }
                            }
                        }
                    }
                    break;
                }
            }
            if let (Some(b), Some(w)) = (base, width) {
                fn_jumps.insert(ins.address, (b, w));
                continue;
            }
            let far = jump_bytes_far(&insl, j, md, |b| {
                let (found, _) = ensure_solved(fa, fb, ctx, &insl, md, &mut local_solved);
                let tgt = found.get(&ins.address)?;
                if tgt.is_empty() || tgt.iter().any(|&t| t < b || ((t - b) & 3) != 0) {
                    return None;
                }
                tgt.iter().map(|&t| ((t - b) / 4) as usize + 1).max()
            });
            if let Some(fpair) = far {
                fn_jumps.insert(ins.address, fpair);
                continue;
            }
            let (tgt_opt, why) = {
                let (found, failed) = ensure_solved(fa, fb, ctx, &insl, md, &mut local_solved);
                (
                    found.get(&ins.address).cloned(),
                    failed
                        .get(&ins.address)
                        .cloned()
                        .unwrap_or_else(|| "not a dispatch".to_owned()),
                )
            };
            if let Some(tgt) = tgt_opt {
                if !tgt.is_empty() {
                    fn_tabjumps.insert(ins.address, tgt);
                    continue;
                }
            }
            if tail_call(&insl, j, md) {
                fn_tailcalls.insert(ins.address);
                continue;
            }
            return Err(PolarError::InvalidInput(format!(
                "jump table {:x}: {why}",
                ins.address
            )));
        }
    }

    let inwin: BTreeSet<u64> = ws
        .iter()
        .flat_map(|w| w.iter().map(|x| x.address))
        .collect();
    let heads: BTreeSet<u64> = ws.iter().map(|w| w[0].address).collect();
    let mut rmid = BTreeSet::new();
    if !inwin.is_empty() {
        for (k, x) in insl.iter().enumerate() {
            let m = x.mnemonic.as_str();
            if matches!(m, "b" | "bl" | "cbz" | "cbnz" | "tbz" | "tbnz") || m.starts_with("b.") {
                let Some(t_imm) = x.last_imm() else { continue };
                let t = t_imm as u64;
                if inwin.contains(&t) && !heads.contains(&t) {
                    let Some(wseg) = ws.iter().find(|w| w.iter().any(|y| y.address == t)) else {
                        continue;
                    };
                    if m != "bl" && wseg.iter().any(|y| y.address == x.address) {
                        fn_new.insert(wseg[0].address);
                        continue;
                    }
                    let rb = if !matches!(m, "b" | "bl") {
                        retry_block(&insl, k, wseg)
                    } else {
                        None
                    };
                    let Some((rb0, rb1)) = rb else {
                        return Err(PolarError::InvalidInput(format!(
                            "branch into window {:x}",
                            x.address
                        )));
                    };
                    if rb0.iter().any(|y| fn_done.contains(&y.address)) {
                        return Err(PolarError::InvalidInput(format!(
                            "retry block overlaps a window {:x}",
                            rb0[0].address
                        )));
                    }
                    let tail_addrs: BTreeSet<u64> = rb1.iter().map(|y| y.address).collect();
                    for y in &rb1 {
                        let ym = y.mnemonic.as_str();
                        if matches!(ym, "cbz" | "cbnz" | "tbz" | "tbnz") || ym.starts_with("b.") {
                            if let Some(dest_i) = y.last_imm() {
                                let dest = dest_i as u64;
                                if inwin.contains(&dest)
                                    && !heads.contains(&dest)
                                    && !tail_addrs.contains(&dest)
                                {
                                    return Err(PolarError::InvalidInput(format!(
                                        "retry copy branches into window {:x}",
                                        y.address
                                    )));
                                }
                            }
                        }
                    }
                    let w_ft = wseg.last().map_or(0, |y| y.address + 4);
                    for y in &rb0 {
                        fn_done.insert(y.address);
                    }
                    for y in rb0.iter().skip(1) {
                        rmid.insert(y.address);
                    }
                    fn_retries.push((
                        rb0.iter().map(|y| y.address).collect(),
                        Some(x.address + 4),
                        rb1.iter().map(|y| y.address).collect(),
                        w_ft,
                    ));
                }
            }
        }
        if !rmid.is_empty() {
            for x in &insl {
                let m = x.mnemonic.as_str();
                if matches!(m, "b" | "bl" | "cbz" | "cbnz" | "tbz" | "tbnz") || m.starts_with("b.")
                {
                    if let Some(t) = x.last_imm() {
                        if rmid.contains(&(t as u64)) {
                            return Err(PolarError::InvalidInput(format!(
                                "branch into retry block {:x}",
                                x.address
                            )));
                        }
                    }
                }
            }
        }
        for (&a_, tgt) in &fn_tabjumps {
            if tgt.iter().any(|t| inwin.contains(t) && !heads.contains(t)) {
                return Err(PolarError::InvalidInput(format!(
                    "jump table target into window {a_:x}"
                )));
            }
        }
    }

    // Keep only non-split contiguous windows (splits were pushed at the end of `ws`).
    let orig_ws_len = ws.len() - split_count;
    let fn_ws: Vec<Vec<u64>> = ws[..orig_ws_len]
        .iter()
        .map(|w| w.iter().map(|x| x.address).collect())
        .collect();

    Ok(FnAnalysis {
        range: (fa, fb),
        windows: fn_ws,
        splits: fn_splits,
        split_mid: fn_split_mid,
        done: fn_done,
        newly_accepted: fn_new,
        selects: fn_selects,
        jumps: fn_jumps,
        tabjumps: fn_tabjumps,
        tailcalls: fn_tailcalls,
        retries: fn_retries,
        rmid,
        solved: local_solved,
    })
}
