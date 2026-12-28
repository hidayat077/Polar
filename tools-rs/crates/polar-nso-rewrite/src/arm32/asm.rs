//! Minimal ARMv7-A instruction assembler for Thumb normalization (`dm/tools/arm32_asm.py` port).
//!
//! Encodes the exact subset emitted by [`crate::arm32::thumb`] into 32-bit ARM machine words
//! without shelling out to `clang`.

use polar_core::{PolarError, Result};

fn core_reg(s: &str) -> Result<u32> {
    let s = s.trim().to_ascii_lowercase();
    match s.as_str() {
        "sp" => Ok(13),
        "lr" => Ok(14),
        "pc" => Ok(15),
        "ip" => Ok(12),
        "fp" => Ok(11),
        "sl" => Ok(10),
        "sb" => Ok(9),
        _ => {
            if let Some(rest) = s.strip_prefix('r') {
                if let Ok(n) = rest.parse::<u32>() {
                    if n <= 15 {
                        return Ok(n);
                    }
                }
            }
            Err(PolarError::InvalidInput(format!(
                "{s}: not a core register"
            )))
        }
    }
}

fn cond_code(s: &str) -> Option<u32> {
    match s {
        "eq" => Some(0),
        "ne" => Some(1),
        "hs" | "cs" => Some(2),
        "lo" | "cc" => Some(3),
        "mi" => Some(4),
        "pl" => Some(5),
        "vs" => Some(6),
        "vc" => Some(7),
        "hi" => Some(8),
        "ls" => Some(9),
        "ge" => Some(10),
        "lt" => Some(11),
        "gt" => Some(12),
        "le" => Some(13),
        "al" => Some(14),
        _ => None,
    }
}

fn dp_opcode(base: &str) -> Option<u32> {
    match base {
        "and" => Some(0),
        "eor" => Some(1),
        "sub" => Some(2),
        "rsb" => Some(3),
        "add" => Some(4),
        "adc" => Some(5),
        "sbc" => Some(6),
        "rsc" => Some(7),
        "tst" => Some(8),
        "teq" => Some(9),
        "cmp" => Some(10),
        "cmn" => Some(11),
        "orr" => Some(12),
        "mov" => Some(13),
        "bic" => Some(14),
        "mvn" => Some(15),
        _ => None,
    }
}

fn shift_code(base: &str) -> Option<u32> {
    match base {
        "lsl" => Some(0),
        "lsr" => Some(1),
        "asr" => Some(2),
        "ror" => Some(3),
        _ => None,
    }
}

fn parse_num(s: &str) -> Result<i64> {
    let raw = s.trim().trim_start_matches('#');
    let (neg, body) = if let Some(r) = raw.strip_prefix('-') {
        (true, r)
    } else {
        (false, raw)
    };
    let abs = if let Some(h) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        i64::from_str_radix(h, 16)
    } else if let Some(b) = body.strip_prefix("0b").or_else(|| body.strip_prefix("0B")) {
        i64::from_str_radix(b, 2)
    } else {
        body.parse::<i64>()
    }
    .map_err(|_| PolarError::InvalidInput(format!("{s}: invalid integer")))?;
    Ok(if neg { -abs } else { abs })
}

fn sreg(s: &str) -> Result<(u32, u32)> {
    let s = s.trim().to_ascii_lowercase();
    let rest = s
        .strip_prefix('s')
        .ok_or_else(|| PolarError::InvalidInput(format!("{s}: not a VFP single register")))?;
    let n: u32 = rest
        .parse()
        .map_err(|_| PolarError::InvalidInput(format!("{s}: not a VFP single register")))?;
    if n > 31 {
        return Err(PolarError::InvalidInput(format!(
            "{s}: not a VFP single register"
        )));
    }
    Ok((n >> 1, n & 1))
}

fn dreg(s: &str) -> Result<(u32, u32)> {
    let s = s.trim().to_ascii_lowercase();
    let rest = s
        .strip_prefix('d')
        .ok_or_else(|| PolarError::InvalidInput(format!("{s}: not a VFP double register")))?;
    let n: u32 = rest
        .parse()
        .map_err(|_| PolarError::InvalidInput(format!("{s}: not a VFP double register")))?;
    if n > 31 {
        return Err(PolarError::InvalidInput(format!(
            "{s}: not a VFP double register"
        )));
    }
    Ok((n & 15, n >> 4))
}

fn is_vreg(s: &str) -> bool {
    let s = s.trim().to_ascii_lowercase();
    if let Some(rest) = s.strip_prefix('s').or_else(|| s.strip_prefix('d')) {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
    } else {
        false
    }
}

fn vfp_reg(s: &str) -> Result<(u32, u32)> {
    if s.trim().to_ascii_lowercase().starts_with('d') {
        dreg(s)
    } else {
        sreg(s)
    }
}

fn split_ops(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for ch in s.chars() {
        if matches!(ch, '[' | '{') {
            depth += 1;
        } else if matches!(ch, ']' | '}') {
            depth -= 1;
        }
        if ch == ',' && depth == 0 {
            let t = cur.trim();
            if !t.is_empty() {
                out.push(t.to_owned());
            }
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    let t = cur.trim();
    if !t.is_empty() {
        out.push(t.to_owned());
    }
    out
}

fn is_known_base(b: &str) -> bool {
    dp_opcode(b).is_some()
        || shift_code(b).is_some()
        || matches!(
            b,
            "ldr"
                | "str"
                | "ldrb"
                | "strb"
                | "ldrh"
                | "strh"
                | "ldrsb"
                | "ldrsh"
                | "ldm"
                | "stm"
                | "push"
                | "pop"
                | "nop"
                | "bx"
                | "clz"
                | "uxtb"
                | "sxtb"
                | "uxth"
                | "sxth"
                | "uxtab"
                | "movw"
                | "movt"
                | "rev"
                | "rev16"
                | "revsh"
                | "mul"
                | "svc"
                | "bkpt"
                | "udf"
                | "hint"
                | "wfe"
                | "wfi"
                | "sev"
                | "yield"
                | "vadd"
                | "vsub"
                | "vmul"
                | "vdiv"
                | "vsel"
                | "vneg"
                | "vsqrt"
                | "vcvt"
                | "vmov"
                | "vldr"
                | "vstr"
                | "vpush"
                | "vpop"
        )
}

fn split_mnemonic(m: &str) -> Result<(&str, u32, u32, &str)> {
    let (m, dt) = match m.find('.') {
        Some(i) => (&m[..i], &m[i..]),
        None => (m, ""),
    };
    for cut in (2..=m.len()).rev() {
        let base = &m[..cut];
        let tail = &m[cut..];
        if !is_known_base(base) {
            continue;
        }
        if tail.is_empty() {
            return Ok((base, 14, 0, dt));
        }
        if let Some(c) = cond_code(tail) {
            return Ok((base, c, 0, dt));
        }
        if tail == "s" {
            return Ok((base, 14, 1, dt));
        }
    }
    Err(PolarError::InvalidInput(format!(
        "{m}{dt}: unknown ARM mnemonic"
    )))
}

fn imm12(v: u32) -> Option<u32> {
    for rot in 0u32..16 {
        let x = if rot == 0 { v } else { v.rotate_left(2 * rot) };
        if x < 256 {
            let back = if rot == 0 { x } else { x.rotate_right(2 * rot) };
            if back == v {
                return Some((rot << 8) | x);
            }
        }
    }
    None
}

fn shift_of(s: &str) -> Result<(u32, u32, Option<u32>)> {
    let mut it = s.split_whitespace();
    let t = it
        .next()
        .ok_or_else(|| PolarError::InvalidInput(format!("{s}: not a shift")))?;
    let v = it
        .next()
        .ok_or_else(|| PolarError::InvalidInput(format!("{s}: not a shift")))?;
    if it.next().is_some() {
        return Err(PolarError::InvalidInput(format!("{s}: not a shift")));
    }
    let sh = shift_code(t).ok_or_else(|| PolarError::InvalidInput(format!("{s}: not a shift")))?;
    if v.starts_with('#') {
        Ok((sh, (parse_num(v)? as u32) & 31, None))
    } else {
        Ok((sh, 0, Some(core_reg(v)?)))
    }
}

fn reglist(s: &str) -> Result<u32> {
    let mut m = 0u32;
    for r in s.trim_matches(|c| c == '{' || c == '}').split(',') {
        let r = r.trim();
        if let Some((a, b)) = r.split_once('-') {
            let ra = core_reg(a)?;
            let rb = core_reg(b)?;
            for i in ra..=rb {
                m |= 1 << i;
            }
        } else {
            m |= 1 << core_reg(r)?;
        }
    }
    Ok(m)
}

fn arm_dp(base: &str, cond: u32, mut s: u32, op: &[String]) -> Result<u32> {
    if let Some(sh) = shift_code(base) {
        let (rd, rm, a) = match op.len() {
            2 => (core_reg(&op[0])?, core_reg(&op[0])?, &op[1]),
            3 => (core_reg(&op[0])?, core_reg(&op[1])?, &op[2]),
            _ => return Err(PolarError::InvalidInput(format!("{base} {op:?}"))),
        };
        if a.starts_with('#') {
            return Ok((cond << 28)
                | (13 << 21)
                | (s << 20)
                | (rd << 12)
                | (((parse_num(a)? as u32) & 31) << 7)
                | (sh << 5)
                | rm);
        }
        return Ok((cond << 28)
            | (13 << 21)
            | (s << 20)
            | (rd << 12)
            | rm
            | (core_reg(a)? << 8)
            | (sh << 5)
            | (1 << 4));
    }
    let mut o = dp_opcode(base).unwrap_or(0);
    if matches!(base, "mov" | "mvn") {
        let rd = core_reg(&op[0])?;
        if op.len() == 2 && op[1].starts_with('#') {
            let n = parse_num(&op[1])? as u32;
            let mut r = imm12(n);
            if r.is_none() && base == "mov" {
                if let Some(c) = imm12(!n) {
                    r = Some(c);
                    o = 15; // mvn
                }
            }
            let r = r.ok_or_else(|| {
                PolarError::InvalidInput(format!("{}: not an ARM immediate", op[1]))
            })?;
            return Ok((cond << 28) | (1 << 25) | (o << 21) | (s << 20) | (rd << 12) | r);
        }
        if op.len() == 2 {
            return Ok((cond << 28) | (o << 21) | (s << 20) | (rd << 12) | core_reg(&op[1])?);
        }
        if op.len() == 3 {
            let (sh, si, sr) = shift_of(&op[2])?;
            let rm = core_reg(&op[1])?;
            return match sr {
                None => Ok((cond << 28)
                    | (o << 21)
                    | (s << 20)
                    | (rd << 12)
                    | (si << 7)
                    | (sh << 5)
                    | rm),
                Some(rs) => Ok((cond << 28)
                    | (o << 21)
                    | (s << 20)
                    | (rd << 12)
                    | rm
                    | (rs << 8)
                    | (sh << 5)
                    | (1 << 4)),
            };
        }
        return Err(PolarError::InvalidInput(format!("{base} {op:?}")));
    }
    let (rd, rn, rest) = if matches!(base, "tst" | "teq" | "cmp" | "cmn") {
        s = 1;
        (0, core_reg(&op[0])?, &op[1..])
    } else if op.len() == 2 {
        let r = core_reg(&op[0])?;
        (r, r, &op[1..])
    } else {
        (core_reg(&op[0])?, core_reg(&op[1])?, &op[2..])
    };
    if rest.len() == 1 && rest[0].starts_with('#') {
        let mut v = parse_num(&rest[0])?;
        if v < 0 && matches!(base, "add" | "sub" | "cmp" | "cmn") {
            v = -v;
            o = match base {
                "add" => 2,
                "sub" => 4,
                "cmp" => 11,
                "cmn" => 10,
                _ => o,
            };
        }
        let r = imm12(v as u32).ok_or_else(|| {
            PolarError::InvalidInput(format!("{}: not an ARM immediate", rest[0]))
        })?;
        return Ok((cond << 28) | (1 << 25) | (o << 21) | (s << 20) | (rn << 16) | (rd << 12) | r);
    }
    let (rm, sh, si, sr) = match rest.len() {
        1 => (core_reg(&rest[0])?, 0, 0, None),
        2 => {
            let (sh, si, sr) = shift_of(&rest[1])?;
            (core_reg(&rest[0])?, sh, si, sr)
        }
        _ => return Err(PolarError::InvalidInput(format!("{base} {op:?}"))),
    };
    if sr.is_some() {
        return Err(PolarError::InvalidInput(format!(
            "{base} {op:?}: register shift"
        )));
    }
    Ok((cond << 28) | (o << 21) | (s << 20) | (rn << 16) | (rd << 12) | (si << 7) | (sh << 5) | rm)
}

fn arm_mem(base: &str, cond: u32, op: &[String]) -> Result<u32> {
    let (l, h): (u32, Option<u32>) = match base {
        "ldr" => (1, None),
        "str" => (0, None),
        "ldrb" => (1, None),
        "strb" => (0, None),
        "ldrh" => (1, Some(0xB)),
        "strh" => (0, Some(0xB)),
        "ldrsb" => (1, Some(0xD)),
        "ldrsh" => (1, Some(0xF)),
        _ => return Err(PolarError::InvalidInput(format!("{base}: unknown mem op"))),
    };
    let b = u32::from(matches!(base, "ldrb" | "strb"));
    let rd = core_reg(&op[0])?;
    let addr = &op[1];
    if !addr.starts_with('[') {
        return Err(PolarError::InvalidInput(format!("{base} {op:?}")));
    }
    let close = addr
        .find(']')
        .ok_or_else(|| PolarError::InvalidInput(format!("{base} {op:?}")))?;
    let inner: Vec<&str> = addr[1..close].split(',').collect();
    let rn = core_reg(inner[0])?;
    let mut tail = addr[close + 1..].trim();
    if tail == "!" {
        tail = "";
    }
    let post = {
        let t = tail.trim_start_matches(',').trim();
        if !t.is_empty() {
            t
        } else if op.len() > 2 {
            op[2].as_str()
        } else {
            ""
        }
    };
    let mut p = 1u32;
    let mut w = u32::from(addr.ends_with('!'));
    let mut u = 1u32;
    let mut off = 0u32;
    let mut i = 0u32;
    let mut si = 0u32;
    let mut st = 0u32;
    if inner.len() > 1 {
        let a = inner[1].trim();
        if !a.is_empty() {
            if a.starts_with('#') {
                let v = parse_num(a)?;
                u = u32::from(v >= 0);
                off = v.unsigned_abs() as u32;
            } else {
                i = 1;
                off = core_reg(a)?;
                if inner.len() > 2 {
                    let (t, imm, sr) = shift_of(&inner[2..].join(","))?;
                    if sr.is_some() {
                        return Err(PolarError::InvalidInput(format!(
                            "{base} {op:?}: register shift"
                        )));
                    }
                    st = t;
                    si = imm;
                }
            }
        }
    }
    if !post.is_empty() {
        p = 0;
        w = 0;
        let v = parse_num(post)?;
        u = u32::from(v >= 0);
        off = v.unsigned_abs() as u32;
    }
    if let Some(h) = h {
        if i != 0 {
            return Ok((cond << 28)
                | (p << 24)
                | (u << 23)
                | (w << 21)
                | (l << 20)
                | (rn << 16)
                | (rd << 12)
                | (h << 4)
                | 0x90
                | off);
        }
        if off >= 256 {
            return Err(PolarError::InvalidInput(format!(
                "{base} {op:?}: offset too large"
            )));
        }
        return Ok((cond << 28)
            | (p << 24)
            | (u << 23)
            | (1 << 22)
            | (w << 21)
            | (l << 20)
            | (rn << 16)
            | (rd << 12)
            | ((off & 0xF0) << 4)
            | (h << 4)
            | 0x90
            | (off & 0xF));
    }
    Ok((cond << 28)
        | (1 << 26)
        | (i << 25)
        | (p << 24)
        | (u << 23)
        | (b << 22)
        | (w << 21)
        | (l << 20)
        | (rn << 16)
        | (rd << 12)
        | (si << 7)
        | (st << 5)
        | off)
}

fn arm_block(base: &str, cond: u32, op: &[String]) -> Result<u32> {
    let rn = core_reg(op[0].trim_end_matches('!'))?;
    let w = u32::from(op[0].ends_with('!'));
    let l = u32::from(base == "ldm");
    Ok((cond << 28)
        | 0x0800_0000
        | (1 << 23)
        | (w << 21)
        | (l << 20)
        | (rn << 16)
        | reglist(&op[1])?)
}

fn arm_stack(base: &str, cond: u32, op: &[String]) -> Result<u32> {
    let m = reglist(&op[0])?;
    if m != 0 && (m & (m - 1)) == 0 {
        let r = m.trailing_zeros();
        let tpl = if base == "push" {
            0x052D_0004
        } else {
            0x049D_0004
        };
        return Ok((cond << 28) | tpl | (r << 12));
    }
    let tpl = if base == "push" {
        0x092D_0000
    } else {
        0x08BD_0000
    };
    Ok((cond << 28) | tpl | m)
}

fn arm_misc(base: &str, cond: u32, s: u32, op: &[String]) -> Result<u32> {
    match base {
        "nop" => Ok((cond << 28) | 0x0320_F000),
        "bx" => Ok((cond << 28) | 0x012F_FF10 | core_reg(&op[0])?),
        "clz" => Ok((cond << 28) | 0x016F_0F10 | (core_reg(&op[0])? << 12) | core_reg(&op[1])?),
        "uxtb" | "sxtb" | "uxth" | "sxth" => {
            let tpl = match base {
                "uxtb" => 0x06EF_0070,
                "sxtb" => 0x06AF_0070,
                "uxth" => 0x06FF_0070,
                _ => 0x06BF_0070,
            };
            Ok((cond << 28) | tpl | (core_reg(&op[0])? << 12) | core_reg(&op[1])?)
        }
        "rev" | "rev16" | "revsh" => {
            let tpl = match base {
                "rev" => 0x06BF_0F30,
                "rev16" => 0x06BF_0FB0,
                _ => 0x06FF_0FB0,
            };
            Ok((cond << 28) | tpl | (core_reg(&op[0])? << 12) | core_reg(&op[1])?)
        }
        "yield" => Ok((cond << 28) | 0x0320_F001),
        "wfe" => Ok((cond << 28) | 0x0320_F002),
        "wfi" => Ok((cond << 28) | 0x0320_F003),
        "sev" => Ok((cond << 28) | 0x0320_F004),
        "svc" | "bkpt" | "udf" | "hint" => {
            let v = if let Some(a) = op.first() {
                parse_num(a)? as u32
            } else {
                0
            };
            match base {
                "svc" => Ok((cond << 28) | 0x0F00_0000 | (v & 0x00FF_FFFF)),
                "hint" => Ok((cond << 28) | 0x0320_F000 | (v & 0xFF)),
                "bkpt" => Ok((cond << 28) | 0x0120_0070 | ((v & 0xFFF0) << 4) | (v & 0xF)),
                _ => Ok((cond << 28) | 0x07F0_00F0 | ((v & 0xFFF0) << 4) | (v & 0xF)),
            }
        }
        "mul" => {
            let rd = core_reg(&op[0])?;
            let rm = core_reg(&op[1])?;
            let rs = core_reg(&op[2])?;
            Ok((cond << 28) | (s << 20) | (rd << 16) | (rs << 8) | 0x90 | rm)
        }
        "uxtab" => Ok((cond << 28)
            | 0x06E0_0070
            | (core_reg(&op[0])? << 12)
            | (core_reg(&op[1])? << 16)
            | core_reg(&op[2])?),
        "movw" | "movt" => {
            let v = parse_num(&op[1])? as u32;
            let tpl = if base == "movw" {
                0x0300_0000
            } else {
                0x0340_0000
            };
            Ok((cond << 28) | tpl | ((v & 0xF000) << 4) | (core_reg(&op[0])? << 12) | (v & 0xFFF))
        }
        _ => Err(PolarError::InvalidInput(format!("{base} {op:?}"))),
    }
}

fn arm_vfp(base: &str, cond: u32, op: &[String], dt: &str) -> Result<u32> {
    match base {
        "vpush" | "vpop" => {
            let mut regs = Vec::new();
            for part in op[0].trim_matches(|c| c == '{' || c == '}').split(',') {
                let part = part.trim();
                if let Some((a, b)) = part.split_once('-') {
                    let a = a.trim();
                    let b = b.trim();
                    let prefix = a.chars().next().unwrap_or('s');
                    let sa: u32 = a[1..].parse().map_err(|_| {
                        PolarError::InvalidInput(format!("{part}: invalid vfp range"))
                    })?;
                    let sb: u32 = b[1..].parse().map_err(|_| {
                        PolarError::InvalidInput(format!("{part}: invalid vfp range"))
                    })?;
                    for i in sa..=sb {
                        regs.push(format!("{prefix}{i}"));
                    }
                } else {
                    regs.push(part.to_owned());
                }
            }
            let (f, x) = vfp_reg(&regs[0])?;
            let single = regs[0].starts_with('s');
            let n = (regs.len() as u32) * if single { 1 } else { 2 };
            let tpl = if base == "vpush" {
                0x0D2D_0A00
            } else {
                0x0CBD_0A00
            };
            Ok((cond << 28) | tpl | (x << 22) | (f << 12) | if single { 0 } else { 0x100 } | n)
        }
        "vldr" | "vstr" => {
            let (f, x) = vfp_reg(&op[0])?;
            let addr = &op[1];
            let close = addr
                .find(']')
                .ok_or_else(|| PolarError::InvalidInput(format!("{base} {op:?}")))?;
            let inner = &addr[1..close];
            let (rn_s, off) = match inner.split_once(',') {
                Some((r, o)) => (r, parse_num(o)?),
                None => (inner, 0),
            };
            let rn = core_reg(rn_s)?;
            if off % 4 != 0 || !(-1020..=1020).contains(&off) {
                return Err(PolarError::InvalidInput(format!("{base} {op:?}: offset")));
            }
            let tpl = if base == "vldr" {
                0x0D10_0A00
            } else {
                0x0D00_0A00
            };
            let u = u32::from(off >= 0);
            Ok((cond << 28)
                | tpl
                | (u << 23)
                | (rn << 16)
                | (f << 12)
                | (x << 22)
                | ((off.unsigned_abs() as u32) / 4))
        }
        "vmov" if op.len() == 2 => {
            let a = op[0].trim();
            let b = op[1].trim();
            if is_vreg(a) && is_vreg(b) {
                let (fd, xd) = sreg(a)?;
                let (fm, xm) = sreg(b)?;
                Ok((cond << 28) | 0x0EB0_0A40 | (xd << 22) | (fd << 12) | (xm << 5) | fm)
            } else if is_vreg(a) {
                let (fd, xd) = sreg(a)?;
                let rt = core_reg(b)?;
                Ok((cond << 28) | 0x0E00_0A10 | (fd << 16) | (rt << 12) | (xd << 7))
            } else {
                let (fd, xd) = sreg(b)?;
                let rt = core_reg(a)?;
                Ok((cond << 28) | 0x0E10_0A10 | (fd << 16) | (rt << 12) | (xd << 7))
            }
        }
        "vadd" | "vsub" | "vmul" | "vdiv" | "vsel" => {
            let (fd, xd) = sreg(&op[0])?;
            let (fn_, xn) = sreg(&op[1])?;
            let (fm, xm) = sreg(&op[2])?;
            let o = match base {
                "vadd" => 0x0E30_0A00,
                "vsub" => 0x0E30_0A40,
                "vmul" => 0x0E20_0A00,
                "vdiv" => 0x0E80_0A00,
                _ => 0x0E00_0A00,
            };
            let (c, m) = if base == "vsel" {
                let m = match cond {
                    0 => 0,
                    6 => 1,
                    10 => 2,
                    12 => 3,
                    _ => return Err(PolarError::InvalidInput(format!("vsel cond {cond}"))),
                };
                (0xFu32, m)
            } else {
                (cond, 0)
            };
            Ok((c << 28)
                | o
                | (m << 20)
                | (xd << 22)
                | (fn_ << 16)
                | (fd << 12)
                | (xn << 7)
                | (xm << 5)
                | fm)
        }
        "vneg" | "vsqrt" | "vcvt" => {
            let (fd, xd) = sreg(&op[0])?;
            let (fm, xm) = sreg(&op[1])?;
            let o = if base == "vsqrt" {
                0x0EB1_0AC0
            } else if base == "vcvt" {
                let mut parts = dt.trim_start_matches('.').split('.');
                let t0 = parts.next().unwrap_or("");
                let t1 = parts.next().unwrap_or("");
                match (t0, t1) {
                    ("f32", "s32") => 0x0EB8_0AC0,
                    ("f32", "u32") => 0x0EB8_0A40,
                    ("s32", "f32") => 0x0EBD_0AC0,
                    ("u32", "f32") => 0x0EB8_0A40,
                    _ => {
                        return Err(PolarError::InvalidInput(format!(
                            "vcvt{dt}: unsupported types"
                        )));
                    }
                }
            } else {
                0x0EB1_0A40
            };
            Ok((cond << 28) | o | (xd << 22) | (fd << 12) | (xm << 5) | fm)
        }
        _ => Err(PolarError::InvalidInput(format!("{base} {op:?}"))),
    }
}

/// Assemble one normalized ARM assembly line into its 32-bit little-endian instruction word.
pub fn assemble(line: &str) -> Result<u32> {
    let line = line.trim();
    let (mnem, rest) = match line.split_once(char::is_whitespace) {
        Some((m, r)) => (m, r.trim()),
        None => (line, ""),
    };
    let (base, cond, s, dt) = split_mnemonic(mnem)?;
    let op = if rest.is_empty() {
        Vec::new()
    } else {
        split_ops(rest)
    };
    if dp_opcode(base).is_some() || shift_code(base).is_some() {
        arm_dp(base, cond, s, &op)
    } else if matches!(
        base,
        "ldr" | "str" | "ldrb" | "strb" | "ldrh" | "strh" | "ldrsb" | "ldrsh"
    ) {
        arm_mem(base, cond, &op)
    } else if matches!(base, "ldm" | "stm") {
        arm_block(base, cond, &op)
    } else if matches!(base, "push" | "pop") {
        arm_stack(base, cond, &op)
    } else if base.starts_with('v') {
        arm_vfp(base, cond, &op, dt)
    } else {
        arm_misc(base, cond, s, &op)
    }
}
