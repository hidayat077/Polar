//! Thumb-1 / Thumb-2 decoder and normalizer for `arm32_xlate` (`dm/tools/arm32_thumb.py` port).

use std::collections::{BTreeMap, BTreeSet};

use polar_core::{PolarError, Result};

use crate::arm32::asm;
use crate::capstone::ArmThumbDisasm;

const COND: [&str; 14] = [
    "eq", "ne", "hs", "lo", "mi", "pl", "vs", "vc", "hi", "ls", "ge", "lt", "gt", "le",
];

fn reg_num(name: &str) -> Result<u32> {
    match name {
        "sp" => Ok(13),
        "lr" => Ok(14),
        "pc" => Ok(15),
        "ip" => Ok(12),
        "fp" => Ok(11),
        "sl" => Ok(10),
        "sb" => Ok(9),
        _ => {
            if let Some(r) = name.strip_prefix('r') {
                if let Ok(n) = r.parse::<u32>() {
                    if n <= 12 {
                        return Ok(n);
                    }
                }
            }
            Err(PolarError::InvalidInput(format!(
                "unknown thumb reg {name}"
            )))
        }
    }
}

fn parse_number(s: &str) -> Result<u32> {
    let raw = s.trim().trim_start_matches('#');
    if let Some(h) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        u32::from_str_radix(h, 16)
            .map_err(|_| PolarError::InvalidInput(format!("bad thumb imm {s}")))
    } else {
        raw.parse::<u32>()
            .map_err(|_| PolarError::InvalidInput(format!("bad thumb imm {s}")))
    }
}

/// Find candidate Thumb function roots targeted by ARM `BLX`-immediate calls.
pub fn roots(text: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    for (pos, &b) in text.iter().enumerate() {
        if b != 0xfa && b != 0xfb {
            continue;
        }
        if pos < 3 {
            continue;
        }
        let at = pos - 3;
        if (at & 3) != 0 || at + 4 > text.len() {
            continue;
        }
        let w = u32::from_le_bytes([text[at], text[at + 1], text[at + 2], text[at + 3]]);
        let target = (at as i64) + 8 + i64::from((w & 0x00ff_ffff) << 2) + i64::from((w >> 23) & 2)
            - i64::from((w & 0x0080_0000) << 3);
        if target >= 0 && (target as usize) + 4 <= text.len() {
            let t = target as usize;
            if text[t + 1] == 0xb5
                || (text[t] == 0x2d && text[t + 1] == 0xe9 && (text[t + 3] & 0x40) != 0)
            {
                out.push(t);
            }
        }
    }
    out
}

/// Decoded Thumb instruction record `(width, mnemonic, op_str)`.
pub type ThumbMap = BTreeMap<usize, (usize, String, String)>;

/// Decode reachable Thumb blocks from `text` starting at `roots(text)`.
pub fn decode(text: &[u8]) -> Result<ThumbMap> {
    let mut md = ArmThumbDisasm::new()?;
    let mut todo: BTreeSet<usize> = roots(text).into_iter().collect();
    let mut seen: ThumbMap = BTreeMap::new();
    while let Some(start) = todo.pop_last() {
        if seen.contains_key(&start) || start >= text.len() {
            continue;
        }
        let end = (start + 65536).min(text.len());
        let mut branch_targets: Vec<usize> = Vec::new();
        md.disasm_lite_iter(&text[start..end], start as u64, |ins| {
            let pc = ins.address as usize;
            if seen.contains_key(&pc) {
                return false;
            }
            let m = ins
                .mnemonic
                .strip_suffix(".w")
                .unwrap_or(&ins.mnemonic)
                .to_owned();
            let op = ins.op_str;
            seen.insert(pc, (ins.size, m.clone(), op.clone()));

            let is_cond = m.strip_prefix('b').is_some_and(|rest| COND.contains(&rest));
            if matches!(m.as_str(), "b" | "bl" | "cbz" | "cbnz") || is_cond {
                if let Some(last) = op.rsplit(", ").next() {
                    if let Ok(tgt) = parse_number(last) {
                        branch_targets.push(tgt as usize);
                    }
                }
            }
            if matches!(m.as_str(), "tbb" | "tbh") {
                let inner = op.trim_matches(|c| c == '[' || c == ']');
                let mut parts = inner.split(", ");
                let base = parts.next().unwrap_or("");
                let idx = parts.next().unwrap_or("");
                let mut table: Option<usize> = if base == "pc" { Some(pc + 4) } else { None };
                let mut p = pc as isize - 2;
                let lo = (pc as isize - 128).max(0);
                while p >= lo {
                    if let Some((_, prev, args)) = seen.get(&(p as usize)) {
                        if prev == "addw" && args.starts_with(&format!("{base}, pc, ")) {
                            if let Some(imm_s) = args.split(", ").nth(2) {
                                if let Ok(imm) = parse_number(imm_s) {
                                    table = Some((((p as usize) + 4) & !3) + imm as usize);
                                }
                            }
                        }
                        if prev == "cmp" && args.starts_with(&format!("{idx}, #")) {
                            if let Some(imm_s) = args.split(", ").nth(1) {
                                if let Ok(n0) = parse_number(imm_s) {
                                    let n = n0 as usize + 1;
                                    let step = if m == "tbh" { 2 } else { 1 };
                                    if let Some(tb) = table {
                                        if n > 0 && n <= 65536 && tb + n * step <= text.len() {
                                            for k in 0..n {
                                                let v = if m == "tbh" {
                                                    usize::from(u16::from_le_bytes([
                                                        text[tb + 2 * k],
                                                        text[tb + 2 * k + 1],
                                                    ]))
                                                } else {
                                                    usize::from(text[tb + k])
                                                };
                                                branch_targets.push(pc + 4 + 2 * v);
                                            }
                                        }
                                    }
                                }
                            }
                            break;
                        }
                    }
                    p -= 2;
                }
                return false;
            }
            !(matches!(m.as_str(), "b" | "bx") || (m == "pop" && op.contains("pc")))
        });
        for t in branch_targets {
            todo.insert(t);
        }
    }

    for (&pc, (width, m, op)) in &seen {
        if !seen.contains_key(&(pc + width))
            && !matches!(m.as_str(), "b" | "bx" | "tbb" | "tbh")
            && !(m == "pop" && op.contains("pc"))
        {
            return Err(PolarError::InvalidInput(format!(
                "incomplete Thumb block after {pc:#x} ({m} {op})"
            )));
        }
    }
    Ok(seen)
}

/// Lowered Thumb record payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LowerCode {
    Word(u32),
    Asm(Vec<String>),
}

/// Normalize one Thumb instruction to `(kind, arg, code)`.
pub fn lower(m: &str, width: usize, op: &str) -> Result<(u32, u32, LowerCode)> {
    let args: Vec<&str> = op.split(", ").collect();
    if m == "b" {
        return Ok((1, 14, LowerCode::Word(parse_number(op)? | 1)));
    }
    if let Some(tail) = m.strip_prefix('b') {
        if let Some(cidx) = COND.iter().position(|&c| c == tail) {
            return Ok((1, cidx as u32, LowerCode::Word(parse_number(op)? | 1)));
        }
    }
    if matches!(m, "bl" | "blx") {
        if op.starts_with('#') {
            return Ok((
                2,
                width as u32,
                LowerCode::Word(parse_number(op)? | u32::from(m == "bl")),
            ));
        }
        return Ok((3, width as u32, LowerCode::Word(reg_num(op)?)));
    }
    if matches!(m, "cbz" | "cbnz") {
        return Ok((
            4,
            reg_num(args[0])? | (u32::from(m == "cbnz") << 4),
            LowerCode::Word(parse_number(args[1])? | 1),
        ));
    }
    if matches!(m, "tbb" | "tbh") {
        let inner = op.trim_matches(|c| c == '[' || c == ']');
        let mut parts = inner.split(", ");
        let base = parts.next().unwrap_or("");
        let idx = parts.next().unwrap_or("");
        return Ok((
            5,
            reg_num(base)?,
            LowerCode::Word(reg_num(idx)? | (u32::from(m == "tbh") << 4)),
        ));
    }
    if m == "orn" && args.len() == 3 {
        if let (Ok(r0), Ok(r1), Ok(r2)) = (reg_num(args[0]), reg_num(args[1]), reg_num(args[2])) {
            return Ok((6, r0, LowerCode::Word(r1 | (r2 << 4))));
        }
    }
    if m.starts_with("it") {
        return Ok((0, 0, LowerCode::Asm(vec!["nop".to_owned()])));
    }
    if matches!(m, "ldrd" | "strd") {
        if let Some((a, b, base, off)) = parse_ldrd_strd(op) {
            if m == "strd" || a != base {
                let pfx = &m[..3];
                return Ok((
                    0,
                    0,
                    LowerCode::Asm(vec![
                        format!("{pfx} {a}, [{base}, #{off}]"),
                        format!("{pfx} {b}, [{base}, #{}]", off + 4),
                    ]),
                ));
            }
        }
    }
    let mut mn = m;
    let mut o = op.to_owned();
    if mn == "addw" {
        mn = "add";
    }
    if mn == "adr" {
        mn = "add";
        o = format!("{}, pc, {}", args[0], args[1]);
    }
    if matches!(
        mn,
        "adds"
            | "subs"
            | "ands"
            | "orrs"
            | "bics"
            | "eors"
            | "add"
            | "sub"
            | "and"
            | "orr"
            | "bic"
            | "eor"
    ) && args.len() == 2
    {
        o = format!("{}, {op}", args[0]);
    }
    let pc_rel = u32::from(o.contains("pc") && (o.contains("[pc") || o.contains('#')));
    Ok((0, pc_rel, LowerCode::Asm(vec![format!("{mn} {o}")])))
}

fn parse_ldrd_strd(op: &str) -> Option<(&str, &str, &str, i64)> {
    let br = op.find('[')?;
    let end = op.find(']')?;
    if end + 1 != op.len() {
        return None;
    }
    let head = op[..br].trim().trim_end_matches(',');
    let (a, b) = head.split_once(", ")?;
    let inside = &op[br + 1..end];
    let (base, disp) = match inside.split_once(", #") {
        Some((ba, d)) => (ba.trim(), d.trim()),
        None => (inside.trim(), "0"),
    };
    let off = if let Some(h) = disp.strip_prefix("0x").or_else(|| disp.strip_prefix("0X")) {
        i64::from_str_radix(h, 16).ok()?
    } else if let Some(h) = disp
        .strip_prefix("-0x")
        .or_else(|| disp.strip_prefix("-0X"))
    {
        -i64::from_str_radix(h, 16).ok()?
    } else {
        disp.parse::<i64>().ok()?
    };
    Some((a.trim(), b.trim(), base, off))
}

/// Encode `seen` into the 16-byte-per-record binary table passed to `arm32_xlate_nso`.
pub fn records(seen: &ThumbMap) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(seen.len() * 16);
    for (&pc, (width, m, op)) in seen {
        let (kind, arg, code) = lower(m, *width, op)?;
        match code {
            LowerCode::Word(w) => {
                out.extend_from_slice(&(pc as u32).to_le_bytes());
                out.extend_from_slice(&kind.to_le_bytes());
                out.extend_from_slice(&arg.to_le_bytes());
                out.extend_from_slice(&w.to_le_bytes());
            }
            LowerCode::Asm(lines) => {
                for line in lines {
                    let w = asm::assemble(&line)?;
                    out.extend_from_slice(&(pc as u32).to_le_bytes());
                    out.extend_from_slice(&kind.to_le_bytes());
                    out.extend_from_slice(&arg.to_le_bytes());
                    out.extend_from_slice(&w.to_le_bytes());
                }
            }
        }
    }
    Ok(out)
}
