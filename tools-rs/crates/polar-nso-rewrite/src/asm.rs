//! AArch64 instruction encoders for the NSO rewriter and per-build patch stubs
//! (port of `dm/tools/nso_asm.py`).

use polar_core::{PolarError, Result};

/// `nop` (`0xD503201F`).
pub const NOP: u32 = 0xD503_201F;

/// Encode `b to` from `frm` (signed 28-bit PC-relative byte offset, 4-byte aligned).
pub fn b(frm: i64, to: i64) -> Result<u32> {
    let off = to - frm;
    if !(-(1i64 << 27)..(1i64 << 27)).contains(&off) || (off & 3) != 0 {
        return Err(PolarError::InvalidInput(format!(
            "B out of range: frm={frm:#x} to={to:#x} off={off:#x}"
        )));
    }
    Ok(0x1400_0000 | (((off >> 2) as u32) & 0x03FF_FFFF))
}

/// Encode `bl to` from `frm`.
pub fn bl(frm: i64, to: i64) -> Result<u32> {
    Ok(b(frm, to)? | 0x8000_0000)
}

/// Encode `cbnz wt, to` from `frm`.
pub fn cbnzw(t: u32, frm: i64, to: i64) -> Result<u32> {
    let off = to - frm;
    if !(-(1i64 << 20)..(1i64 << 20)).contains(&off) || (off & 3) != 0 {
        return Err(PolarError::InvalidInput(format!(
            "CBNZW out of range: frm={frm:#x} to={to:#x} off={off:#x}"
        )));
    }
    Ok(0x3500_0000 | ((((off >> 2) as u32) & 0x7FFFF) << 5) | (t & 31))
}

/// Encode `stp xt, xt2, [xn, #off]`.
pub fn stp(t: u32, t2: u32, n: u32, off: i32) -> u32 {
    0xA900_0000
        | ((((off / 8) as u32) & 0x7F) << 15)
        | ((t2 & 31) << 10)
        | ((n & 31) << 5)
        | (t & 31)
}

/// Encode `ldp xt, xt2, [xn, #off]`.
pub fn ldp(t: u32, t2: u32, n: u32, off: i32) -> u32 {
    0xA940_0000
        | ((((off / 8) as u32) & 0x7F) << 15)
        | ((t2 & 31) << 10)
        | ((n & 31) << 5)
        | (t & 31)
}

/// Encode `stp xt, xt2, [xn, #off]!`.
pub fn stp_pre(t: u32, t2: u32, n: u32, off: i32) -> u32 {
    0xA980_0000
        | ((((off / 8) as u32) & 0x7F) << 15)
        | ((t2 & 31) << 10)
        | ((n & 31) << 5)
        | (t & 31)
}

/// Encode `ldp xt, xt2, [xn], #off`.
pub fn ldp_post(t: u32, t2: u32, n: u32, off: i32) -> u32 {
    0xA8C0_0000
        | ((((off / 8) as u32) & 0x7F) << 15)
        | ((t2 & 31) << 10)
        | ((n & 31) << 5)
        | (t & 31)
}

/// Encode `stur xt, [xn, #off]` (`off` may be negative).
pub fn stur(t: u32, n: u32, off: i32) -> u32 {
    0xF800_0000 | (((off as u32) & 0x1FF) << 12) | ((n & 31) << 5) | (t & 31)
}

/// Encode `ldur xt, [xn, #off]` (`off` may be negative).
pub fn ldur(t: u32, n: u32, off: i32) -> u32 {
    0xF840_0000 | (((off as u32) & 0x1FF) << 12) | ((n & 31) << 5) | (t & 31)
}

/// Encode `ldr xt, [xn, #(imm12 * 8)]`.
pub fn ldrx(t: u32, n: u32, imm12: u32) -> u32 {
    0xF940_0000 | ((imm12 & 0xFFF) << 10) | ((n & 31) << 5) | (t & 31)
}

/// Encode `str xt, [xn, #(imm12 * 8)]`.
pub fn strx(t: u32, n: u32, imm12: u32) -> u32 {
    0xF900_0000 | ((imm12 & 0xFFF) << 10) | ((n & 31) << 5) | (t & 31)
}

/// Encode `mov xd, xm` (`orr xd, xzr, xm`).
pub fn movx(dd: u32, m: u32) -> u32 {
    0xAA00_03E0 | ((m & 31) << 16) | (dd & 31)
}

/// Encode `mrs xt, tpidrro_el0`.
pub fn mrs_tpidrro(t: u32) -> u32 {
    0xD53B_D060 | (t & 31)
}

/// Encode `mrs xt, tpidr_el0`.
pub fn mrs_tpidr(t: u32) -> u32 {
    0xD53B_D040 | (t & 31)
}

/// Encode `adrp xd, target` at `pc`.
pub fn adrp(dd: u32, pc: i64, target: i64) -> Result<u32> {
    let imm = ((target & !0xFFF) - (pc & !0xFFF)) >> 12;
    if !(-(1i64 << 20)..(1i64 << 20)).contains(&imm) {
        return Err(PolarError::InvalidInput(format!(
            "ADRP out of range: pc={pc:#x} target={target:#x} imm={imm:#x}"
        )));
    }
    let u = imm as u32;
    Ok(0x9000_0000 | ((u & 3) << 29) | (((u >> 2) & 0x7FFFF) << 5) | (dd & 31))
}

/// Encode `add xd, xn, #imm12[, lsl #12]`.
pub fn addi(dd: u32, n: u32, imm12: u32, sh: u32) -> u32 {
    0x9100_0000 | ((sh & 1) << 22) | ((imm12 & 0xFFF) << 10) | ((n & 31) << 5) | (dd & 31)
}

/// Encode `add xd, xn, xm`.
pub fn addr(dd: u32, n: u32, m: u32) -> u32 {
    0x8B00_0000 | ((m & 31) << 16) | ((n & 31) << 5) | (dd & 31)
}

/// Encode `sub xd, xn, #imm12[, lsl #12]`.
pub fn subi(dd: u32, n: u32, imm12: u32, sh: u32) -> u32 {
    0xD100_0000 | ((sh & 1) << 22) | ((imm12 & 0xFFF) << 10) | ((n & 31) << 5) | (dd & 31)
}

/// Encode `br xn`.
pub fn br(n: u32) -> u32 {
    0xD61F_0000 | ((n & 31) << 5)
}

/// Encode `cmp xn, xm` (`subs xzr, xn, xm`).
pub fn cmpr(n: u32, m: u32) -> u32 {
    0xEB00_001F | ((m & 31) << 16) | ((n & 31) << 5)
}

/// Encode `b.eq to` from `frm`.
pub fn beq(frm: i64, to: i64) -> Result<u32> {
    let off = to - frm;
    if !(-(1i64 << 20)..(1i64 << 20)).contains(&off) || (off & 3) != 0 {
        return Err(PolarError::InvalidInput(format!(
            "BEQ out of range: frm={frm:#x} to={to:#x} off={off:#x}"
        )));
    }
    Ok(0x5400_0000 | ((((off >> 2) as u32) & 0x7FFFF) << 5))
}

/// Encode `brk #imm`.
pub fn brk(imm: u32) -> u32 {
    0xD420_0000 | ((imm & 0xFFFF) << 5)
}

/// Encode `blr xn`.
pub fn blr(n: u32) -> u32 {
    0xD63F_0000 | ((n & 31) << 5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoders_match_python_nso_asm() {
        assert_eq!(b(0x1000, 0x1010).ok(), Some(0x1400_0004));
        assert_eq!(bl(0x1000, 0x1010).ok(), Some(0x9400_0004));
        assert_eq!(cbnzw(2, 0x108, 0x120).ok(), Some(0x3500_00C2));
        assert_eq!(stp(29, 30, 31, -16), 0xA93F_7BFD);
        assert_eq!(stp_pre(29, 30, 31, -16), 0xA9BF_7BFD);
        assert_eq!(ldp_post(29, 30, 31, 16), 0xA8C1_7BFD);
        assert_eq!(stur(16, 31, -16), 0xF81F_03F0);
        assert_eq!(ldur(16, 31, -16), 0xF85F_03F0);
        assert_eq!(ldrx(16, 16, 0), 0xF940_0210);
        assert_eq!(strx(16, 17, 2), 0xF900_0A30);
        assert_eq!(movx(0, 1), 0xAA01_03E0);
        assert_eq!(mrs_tpidrro(16), 0xD53B_D070);
        assert_eq!(mrs_tpidr(16), 0xD53B_D050);
        assert_eq!(adrp(8, 0x100, 0x2200).ok(), Some(0xD000_0008));
        assert_eq!(addi(8, 8, 0x200, 0), 0x9108_0108);
        assert_eq!(addr(18, 18, 4), 0x8B04_0252);
        assert_eq!(subi(16, 16, 1, 1), 0xD140_0610);
        assert_eq!(br(18), 0xD61F_0240);
        assert_eq!(cmpr(16, 17), 0xEB11_021F);
        assert_eq!(beq(0x1000, 0x1010).ok(), Some(0x5400_0080));
        assert_eq!(brk(0x18), 0xD420_0300);
        assert_eq!(blr(30), 0xD63F_03C0);
    }
}
