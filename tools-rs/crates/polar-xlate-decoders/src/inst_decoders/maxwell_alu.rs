// SPDX-License-Identifier: MIT
//! Maxwell ALU, Move, Predicate, Conversion, Video, Half/Double, and XMAD instruction decoders (WU-7.2.2a).

use super::enums::{
    ASelect4, AvgMode, BSelect4, BoolOp, ByteSel, Ccc, ChkModeF, DstFmt, FComp, Fmz, HalfSelect,
    HalfSwizzle, IComp, IDstFmt, ISrcDstFmt, ISrcFmt, ImadspASelect, ImadspBSelect, IntegerRound,
    LaneMask4, Lrs, MufuOp, MultiplyScale, OFmt, RoundMode, RoundMode2, SReg, VectorSelect,
    VideoOp, VideoRed, VideoScale, XMode, XmadCop, XmadCop2,
};

/// Maxwell `InstConditional` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstConditional(pub u64);

impl InstConditional {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn ccc(self) -> Ccc {
        Ccc::from_u8((self.0 & 0x1f) as u8)
    }
}

/// Maxwell `InstCset` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstCset(pub u64);

impl InstCset {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn ccc(self) -> Ccc {
        Ccc::from_u8(((self.0 >> 8) & 0x1f) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn b_val(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }
}

/// Maxwell `InstCsetp` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstCsetp(pub u64);

impl InstCsetp {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn ccc(self) -> Ccc {
        Ccc::from_u8(((self.0 >> 8) & 0x1f) as u8)
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }
}

/// Maxwell `InstCs2r` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstCs2r(pub u64);

impl InstCs2r {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn s_reg_raw(self) -> u8 {
        ((self.0 >> 20) & 0xff) as u8
    }

    #[inline]
    pub const fn s_reg(self) -> Option<SReg> {
        SReg::from_u8(self.s_reg_raw())
    }
}

/// Maxwell `InstDaddR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDaddR(pub u64);

impl InstDaddR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstDaddI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDaddI(pub u64);

impl InstDaddI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstDaddC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDaddC(pub u64);

impl InstDaddC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstDfmaR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDfmaR(pub u64);

impl InstDfmaR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 50) & 0x3) as u8)
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstDfmaI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDfmaI(pub u64);

impl InstDfmaI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 50) & 0x3) as u8)
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstDfmaC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDfmaC(pub u64);

impl InstDfmaC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 50) & 0x3) as u8)
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstDfmaRc` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDfmaRc(pub u64);

impl InstDfmaRc {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 50) & 0x3) as u8)
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstDmnmxR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDmnmxR(pub u64);

impl InstDmnmxR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstDmnmxI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDmnmxI(pub u64);

impl InstDmnmxI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstDmnmxC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDmnmxC(pub u64);

impl InstDmnmxC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstDmulR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDmulR(pub u64);

impl InstDmulR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstDmulI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDmulI(pub u64);

impl InstDmulI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstDmulC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDmulC(pub u64);

impl InstDmulC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstDsetR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDsetR(pub u64);

impl InstDsetR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn b_val(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstDsetI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDsetI(pub u64);

impl InstDsetI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn b_val(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstDsetC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDsetC(pub u64);

impl InstDsetC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn b_val(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstDsetpR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDsetpR(pub u64);

impl InstDsetpR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x80) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x40) != 0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }
}

/// Maxwell `InstDsetpI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDsetpI(pub u64);

impl InstDsetpI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x80) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x40) != 0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }
}

/// Maxwell `InstDsetpC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDsetpC(pub u64);

impl InstDsetpC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x80) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x40) != 0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }
}

/// Maxwell `InstF2fR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstF2fR(pub u64);

impl InstF2fR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn dst_fmt(self) -> DstFmt {
        DstFmt::from_u8(((self.0 >> 8) & 0x3) as u8)
    }

    #[inline]
    pub const fn src_fmt(self) -> DstFmt {
        DstFmt::from_u8(((self.0 >> 10) & 0x3) as u8)
    }

    #[inline]
    pub const fn round_mode(self) -> IntegerRound {
        IntegerRound::from_u8((((self.0 >> 40) & 0x4) | ((self.0 >> 39) & 0x3)) as u8)
    }

    #[inline]
    pub const fn sh(self) -> bool {
        (self.0 & 0x20000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstF2fI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstF2fI(pub u64);

impl InstF2fI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn dst_fmt(self) -> DstFmt {
        DstFmt::from_u8(((self.0 >> 8) & 0x3) as u8)
    }

    #[inline]
    pub const fn src_fmt(self) -> DstFmt {
        DstFmt::from_u8(((self.0 >> 10) & 0x3) as u8)
    }

    #[inline]
    pub const fn round_mode(self) -> IntegerRound {
        IntegerRound::from_u8((((self.0 >> 40) & 0x4) | ((self.0 >> 39) & 0x3)) as u8)
    }

    #[inline]
    pub const fn sh(self) -> bool {
        (self.0 & 0x20000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstF2fC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstF2fC(pub u64);

impl InstF2fC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn dst_fmt(self) -> DstFmt {
        DstFmt::from_u8(((self.0 >> 8) & 0x3) as u8)
    }

    #[inline]
    pub const fn src_fmt(self) -> DstFmt {
        DstFmt::from_u8(((self.0 >> 10) & 0x3) as u8)
    }

    #[inline]
    pub const fn round_mode(self) -> IntegerRound {
        IntegerRound::from_u8((((self.0 >> 40) & 0x4) | ((self.0 >> 39) & 0x3)) as u8)
    }

    #[inline]
    pub const fn sh(self) -> bool {
        (self.0 & 0x20000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstF2iR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstF2iR(pub u64);

impl InstF2iR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn sh(self) -> bool {
        (self.0 & 0x20000000000) != 0
    }

    #[inline]
    pub const fn i_dst_fmt(self) -> IDstFmt {
        IDstFmt::from_u8((((self.0 >> 10) & 0x4) | ((self.0 >> 8) & 0x3)) as u8)
    }

    #[inline]
    pub const fn src_fmt(self) -> DstFmt {
        DstFmt::from_u8(((self.0 >> 10) & 0x3) as u8)
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode2 {
        RoundMode2::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstF2iI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstF2iI(pub u64);

impl InstF2iI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn sh(self) -> bool {
        (self.0 & 0x20000000000) != 0
    }

    #[inline]
    pub const fn i_dst_fmt(self) -> IDstFmt {
        IDstFmt::from_u8((((self.0 >> 10) & 0x4) | ((self.0 >> 8) & 0x3)) as u8)
    }

    #[inline]
    pub const fn src_fmt(self) -> DstFmt {
        DstFmt::from_u8(((self.0 >> 10) & 0x3) as u8)
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode2 {
        RoundMode2::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstF2iC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstF2iC(pub u64);

impl InstF2iC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn sh(self) -> bool {
        (self.0 & 0x20000000000) != 0
    }

    #[inline]
    pub const fn i_dst_fmt(self) -> IDstFmt {
        IDstFmt::from_u8((((self.0 >> 10) & 0x4) | ((self.0 >> 8) & 0x3)) as u8)
    }

    #[inline]
    pub const fn src_fmt(self) -> DstFmt {
        DstFmt::from_u8(((self.0 >> 10) & 0x3) as u8)
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode2 {
        RoundMode2::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstFaddR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFaddR(pub u64);

impl InstFaddR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstFaddI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFaddI(pub u64);

impl InstFaddI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstFaddC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFaddC(pub u64);

impl InstFaddC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstFadd32i` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFadd32i(pub u64);

impl InstFadd32i {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn imm32(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x200000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x100000000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }
}

/// Maxwell `InstFchkR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFchkR(pub u64);

impl InstFchkR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn chk_mode_f(self) -> ChkModeF {
        ChkModeF::from_u8(((self.0 >> 39) & 0x3f) as u8)
    }
}

/// Maxwell `InstFchkI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFchkI(pub u64);

impl InstFchkI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn chk_mode_f(self) -> ChkModeF {
        ChkModeF::from_u8(((self.0 >> 39) & 0x3f) as u8)
    }
}

/// Maxwell `InstFchkC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFchkC(pub u64);

impl InstFchkC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn chk_mode_f(self) -> ChkModeF {
        ChkModeF::from_u8(((self.0 >> 39) & 0x3f) as u8)
    }
}

/// Maxwell `InstFcmpR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFcmpR(pub u64);

impl InstFcmpR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }
}

/// Maxwell `InstFcmpI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFcmpI(pub u64);

impl InstFcmpI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }
}

/// Maxwell `InstFcmpC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFcmpC(pub u64);

impl InstFcmpC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }
}

/// Maxwell `InstFcmpRc` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFcmpRc(pub u64);

impl InstFcmpRc {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }
}

/// Maxwell `InstFfmaR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFfmaR(pub u64);

impl InstFfmaR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 51) & 0x3) as u8)
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 53) & 0x3) as u8)
    }
}

/// Maxwell `InstFfmaI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFfmaI(pub u64);

impl InstFfmaI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 51) & 0x3) as u8)
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 53) & 0x3) as u8)
    }
}

/// Maxwell `InstFfmaC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFfmaC(pub u64);

impl InstFfmaC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 51) & 0x3) as u8)
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 53) & 0x3) as u8)
    }
}

/// Maxwell `InstFfmaRc` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFfmaRc(pub u64);

impl InstFfmaRc {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 51) & 0x3) as u8)
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 53) & 0x3) as u8)
    }
}

/// Maxwell `InstFfma32i` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFfma32i(pub u64);

impl InstFfma32i {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm32(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x200000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x100000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 53) & 0x3) as u8)
    }
}

/// Maxwell `InstFmnmxR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFmnmxR(pub u64);

impl InstFmnmxR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstFmnmxI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFmnmxI(pub u64);

impl InstFmnmxI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstFmnmxC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFmnmxC(pub u64);

impl InstFmnmxC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstFmulR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFmulR(pub u64);

impl InstFmulR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 44) & 0x3) as u8)
    }

    #[inline]
    pub const fn scale(self) -> MultiplyScale {
        MultiplyScale::from_u8(((self.0 >> 41) & 0x7) as u8)
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstFmulI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFmulI(pub u64);

impl InstFmulI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 44) & 0x3) as u8)
    }

    #[inline]
    pub const fn scale(self) -> MultiplyScale {
        MultiplyScale::from_u8(((self.0 >> 41) & 0x7) as u8)
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstFmulC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFmulC(pub u64);

impl InstFmulC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 44) & 0x3) as u8)
    }

    #[inline]
    pub const fn scale(self) -> MultiplyScale {
        MultiplyScale::from_u8(((self.0 >> 41) & 0x7) as u8)
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstFmul32i` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFmul32i(pub u64);

impl InstFmul32i {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn imm32(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 53) & 0x3) as u8)
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }
}

/// Maxwell `InstFsetR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFsetR(pub u64);

impl InstFsetR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn b_val(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }
}

/// Maxwell `InstFsetC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFsetC(pub u64);

impl InstFsetC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn b_val(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }
}

/// Maxwell `InstFsetI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFsetI(pub u64);

impl InstFsetI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn b_val(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }
}

/// Maxwell `InstFsetpR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFsetpR(pub u64);

impl InstFsetpR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x40) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x80) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }
}

/// Maxwell `InstFsetpI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFsetpI(pub u64);

impl InstFsetpI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x40) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x80) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }
}

/// Maxwell `InstFsetpC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFsetpC(pub u64);

impl InstFsetpC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x40) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x80) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 48) & 0xf) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }
}

/// Maxwell `InstFswzadd` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFswzadd(pub u64);

impl InstFswzadd {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }

    #[inline]
    pub const fn ndv(self) -> bool {
        (self.0 & 0x4000000000) != 0
    }

    #[inline]
    pub const fn pn_word(self) -> i32 {
        ((self.0 >> 28) & 0xff) as i32
    }
}

/// Maxwell `InstHadd2R` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHadd2R(pub u64);

impl InstHadd2R {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn o_fmt(self) -> OFmt {
        OFmt::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn b_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 28) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x80000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x40000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x100000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstHadd2I` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHadd2I(pub u64);

impl InstHadd2I {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn bimm_h0(self) -> i32 {
        ((self.0 >> 20) & 0x3ff) as i32
    }

    #[inline]
    pub const fn bimm_h1(self) -> i32 {
        (((self.0 >> 47) & 0x200) | ((self.0 >> 30) & 0x1ff)) as i32
    }

    #[inline]
    pub const fn o_fmt(self) -> OFmt {
        OFmt::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstHadd2C` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHadd2C(pub u64);

impl InstHadd2C {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn o_fmt(self) -> OFmt {
        OFmt::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x100000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstHadd232i` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHadd232i(pub u64);

impl InstHadd232i {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 53) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x100000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }
}

/// Maxwell `InstHfma2R` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHfma2R(pub u64);

impl InstHfma2R {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn o_fmt(self) -> OFmt {
        OFmt::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn b_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 28) & 0x3) as u8)
    }

    #[inline]
    pub const fn c_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 35) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000) != 0
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x40000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x100000000) != 0
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 37) & 0x3) as u8)
    }
}

/// Maxwell `InstHfma2I` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHfma2I(pub u64);

impl InstHfma2I {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn bimm_h0(self) -> i32 {
        ((self.0 >> 20) & 0x3ff) as i32
    }

    #[inline]
    pub const fn bimm_h1(self) -> i32 {
        (((self.0 >> 47) & 0x200) | ((self.0 >> 30) & 0x1ff)) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn o_fmt(self) -> OFmt {
        OFmt::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn c_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 53) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x8000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 57) & 0x3) as u8)
    }
}

/// Maxwell `InstHfma2C` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHfma2C(pub u64);

impl InstHfma2C {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn o_fmt(self) -> OFmt {
        OFmt::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn c_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 53) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x100000000000000) != 0
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x8000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 57) & 0x3) as u8)
    }
}

/// Maxwell `InstHfma2Rc` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHfma2Rc(pub u64);

impl InstHfma2Rc {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn o_fmt(self) -> OFmt {
        OFmt::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn c_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 53) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x100000000000000) != 0
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x8000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 57) & 0x3) as u8)
    }
}

/// Maxwell `InstHfma232i` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHfma232i(pub u64);

impl InstHfma232i {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x8000000000000) != 0
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 57) & 0x3) as u8)
    }
}

/// Maxwell `InstHmul2R` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHmul2R(pub u64);

impl InstHmul2R {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn o_fmt(self) -> OFmt {
        OFmt::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn b_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 28) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x40000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x100000000) != 0
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstHmul2I` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHmul2I(pub u64);

impl InstHmul2I {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn bimm_h0(self) -> i32 {
        ((self.0 >> 20) & 0x3ff) as i32
    }

    #[inline]
    pub const fn bimm_h1(self) -> i32 {
        (((self.0 >> 47) & 0x200) | ((self.0 >> 30) & 0x1ff)) as i32
    }

    #[inline]
    pub const fn o_fmt(self) -> OFmt {
        OFmt::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstHmul2C` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHmul2C(pub u64);

impl InstHmul2C {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn o_fmt(self) -> OFmt {
        OFmt::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstHmul232i` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHmul232i(pub u64);

impl InstHmul232i {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm32(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 53) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn fmz(self) -> Fmz {
        Fmz::from_u8(((self.0 >> 55) & 0x3) as u8)
    }
}

/// Maxwell `InstHset2R` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHset2R(pub u64);

impl InstHset2R {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn b_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 28) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x80000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x40000000) != 0
    }

    #[inline]
    pub const fn bval(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn cmp(self) -> FComp {
        FComp::from_u8(((self.0 >> 35) & 0xf) as u8)
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstHset2I` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHset2I(pub u64);

impl InstHset2I {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn bimm_h0(self) -> i32 {
        ((self.0 >> 20) & 0x3ff) as i32
    }

    #[inline]
    pub const fn bimm_h1(self) -> i32 {
        (((self.0 >> 47) & 0x200) | ((self.0 >> 30) & 0x1ff)) as i32
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn bval(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn cmp(self) -> FComp {
        FComp::from_u8(((self.0 >> 49) & 0xf) as u8)
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }
}

/// Maxwell `InstHset2C` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHset2C(pub u64);

impl InstHset2C {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x100000000000000) != 0
    }

    #[inline]
    pub const fn bval(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn cmp(self) -> FComp {
        FComp::from_u8(((self.0 >> 49) & 0xf) as u8)
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }
}

/// Maxwell `InstHsetp2R` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHsetp2R(pub u64);

impl InstHsetp2R {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x80000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x40000000) != 0
    }

    #[inline]
    pub const fn f_comp2(self) -> FComp {
        FComp::from_u8(((self.0 >> 35) & 0xf) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x40) != 0
    }

    #[inline]
    pub const fn h_and(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn b_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 28) & 0x3) as u8)
    }
}

/// Maxwell `InstHsetp2I` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHsetp2I(pub u64);

impl InstHsetp2I {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn bimm_h0(self) -> i32 {
        ((self.0 >> 20) & 0x3ff) as i32
    }

    #[inline]
    pub const fn bimm_h1(self) -> i32 {
        (((self.0 >> 47) & 0x200) | ((self.0 >> 30) & 0x1ff)) as i32
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 49) & 0xf) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x40) != 0
    }

    #[inline]
    pub const fn h_and(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }
}

/// Maxwell `InstHsetp2C` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstHsetp2C(pub u64);

impl InstHsetp2C {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x100000000000000) != 0
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn f_comp(self) -> FComp {
        FComp::from_u8(((self.0 >> 49) & 0xf) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn ftz(self) -> bool {
        (self.0 & 0x40) != 0
    }

    #[inline]
    pub const fn h_and(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn a_swizzle(self) -> HalfSwizzle {
        HalfSwizzle::from_u8(((self.0 >> 47) & 0x3) as u8)
    }
}

/// Maxwell `InstI2fR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstI2fR(pub u64);

impl InstI2fR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn byte_sel(self) -> ByteSel {
        ByteSel::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }

    #[inline]
    pub const fn i_src_fmt(self) -> ISrcFmt {
        ISrcFmt::from_u8((((self.0 >> 11) & 0x4) | ((self.0 >> 10) & 0x3)) as u8)
    }

    #[inline]
    pub const fn dst_fmt(self) -> DstFmt {
        DstFmt::from_u8(((self.0 >> 8) & 0x3) as u8)
    }
}

/// Maxwell `InstI2fI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstI2fI(pub u64);

impl InstI2fI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn byte_sel(self) -> ByteSel {
        ByteSel::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }

    #[inline]
    pub const fn i_src_fmt(self) -> ISrcFmt {
        ISrcFmt::from_u8((((self.0 >> 11) & 0x4) | ((self.0 >> 10) & 0x3)) as u8)
    }

    #[inline]
    pub const fn dst_fmt(self) -> DstFmt {
        DstFmt::from_u8(((self.0 >> 8) & 0x3) as u8)
    }
}

/// Maxwell `InstI2fC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstI2fC(pub u64);

impl InstI2fC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn byte_sel(self) -> ByteSel {
        ByteSel::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn round_mode(self) -> RoundMode {
        RoundMode::from_u8(((self.0 >> 39) & 0x3) as u8)
    }

    #[inline]
    pub const fn i_src_fmt(self) -> ISrcFmt {
        ISrcFmt::from_u8((((self.0 >> 11) & 0x4) | ((self.0 >> 10) & 0x3)) as u8)
    }

    #[inline]
    pub const fn dst_fmt(self) -> DstFmt {
        DstFmt::from_u8(((self.0 >> 8) & 0x3) as u8)
    }
}

/// Maxwell `InstI2iR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstI2iR(pub u64);

impl InstI2iR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn byte_sel(self) -> ByteSel {
        ByteSel::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn i_dst_fmt(self) -> ISrcDstFmt {
        ISrcDstFmt::from_u8((((self.0 >> 10) & 0x4) | ((self.0 >> 8) & 0x3)) as u8)
    }

    #[inline]
    pub const fn i_src_fmt(self) -> ISrcDstFmt {
        ISrcDstFmt::from_u8((((self.0 >> 11) & 0x4) | ((self.0 >> 10) & 0x3)) as u8)
    }
}

/// Maxwell `InstI2iI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstI2iI(pub u64);

impl InstI2iI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn byte_sel(self) -> ByteSel {
        ByteSel::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn i_dst_fmt(self) -> ISrcDstFmt {
        ISrcDstFmt::from_u8((((self.0 >> 10) & 0x4) | ((self.0 >> 8) & 0x3)) as u8)
    }

    #[inline]
    pub const fn i_src_fmt(self) -> ISrcDstFmt {
        ISrcDstFmt::from_u8((((self.0 >> 11) & 0x4) | ((self.0 >> 10) & 0x3)) as u8)
    }
}

/// Maxwell `InstI2iC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstI2iC(pub u64);

impl InstI2iC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn byte_sel(self) -> ByteSel {
        ByteSel::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn i_dst_fmt(self) -> ISrcDstFmt {
        ISrcDstFmt::from_u8((((self.0 >> 10) & 0x4) | ((self.0 >> 8) & 0x3)) as u8)
    }

    #[inline]
    pub const fn i_src_fmt(self) -> ISrcDstFmt {
        ISrcDstFmt::from_u8((((self.0 >> 11) & 0x4) | ((self.0 >> 10) & 0x3)) as u8)
    }
}

/// Maxwell `InstIaddR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIaddR(pub u64);

impl InstIaddR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn avg_mode(self) -> AvgMode {
        AvgMode::from_u8(((self.0 >> 48) & 0x3) as u8)
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }
}

/// Maxwell `InstIaddI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIaddI(pub u64);

impl InstIaddI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn avg_mode(self) -> AvgMode {
        AvgMode::from_u8(((self.0 >> 48) & 0x3) as u8)
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }
}

/// Maxwell `InstIaddC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIaddC(pub u64);

impl InstIaddC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn avg_mode(self) -> AvgMode {
        AvgMode::from_u8(((self.0 >> 48) & 0x3) as u8)
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }
}

/// Maxwell `InstIadd32i` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIadd32i(pub u64);

impl InstIadd32i {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn imm32(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }

    #[inline]
    pub const fn avg_mode(self) -> AvgMode {
        AvgMode::from_u8(((self.0 >> 55) & 0x3) as u8)
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }
}

/// Maxwell `InstIadd3R` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIadd3R(pub u64);

impl InstIadd3R {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x8000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn lrs(self) -> Lrs {
        Lrs::from_u8(((self.0 >> 37) & 0x3) as u8)
    }

    #[inline]
    pub const fn apart(self) -> HalfSelect {
        HalfSelect::from_u8(((self.0 >> 35) & 0x3) as u8)
    }

    #[inline]
    pub const fn bpart(self) -> HalfSelect {
        HalfSelect::from_u8(((self.0 >> 33) & 0x3) as u8)
    }

    #[inline]
    pub const fn cpart(self) -> HalfSelect {
        HalfSelect::from_u8(((self.0 >> 31) & 0x3) as u8)
    }
}

/// Maxwell `InstIadd3I` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIadd3I(pub u64);

impl InstIadd3I {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x8000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstIadd3C` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIadd3C(pub u64);

impl InstIadd3C {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x8000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn neg_c(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstIcmpR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIcmpR(pub u64);

impl InstIcmpR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn i_comp(self) -> IComp {
        IComp::from_u8(((self.0 >> 49) & 0x7) as u8)
    }

    #[inline]
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstIcmpI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIcmpI(pub u64);

impl InstIcmpI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn i_comp(self) -> IComp {
        IComp::from_u8(((self.0 >> 49) & 0x7) as u8)
    }

    #[inline]
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstIcmpC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIcmpC(pub u64);

impl InstIcmpC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn i_comp(self) -> IComp {
        IComp::from_u8(((self.0 >> 49) & 0x7) as u8)
    }

    #[inline]
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstIcmpRc` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIcmpRc(pub u64);

impl InstIcmpRc {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn i_comp(self) -> IComp {
        IComp::from_u8(((self.0 >> 49) & 0x7) as u8)
    }

    #[inline]
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstIdpR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIdpR(pub u64);

impl InstIdpR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn is_hi(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn src_a_sign(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn is_dp(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn src_b_sign(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }
}

/// Maxwell `InstIdpC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIdpC(pub u64);

impl InstIdpC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn is_hi(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn src_a_sign(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn is_dp(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn src_b_sign(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }
}

/// Maxwell `InstImadR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImadR(pub u64);

impl InstImadR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn hilo(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn b_signed(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn avg_mode(self) -> AvgMode {
        AvgMode::from_u8(((self.0 >> 51) & 0x3) as u8)
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn a_signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstImadI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImadI(pub u64);

impl InstImadI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn hilo(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn b_signed(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn avg_mode(self) -> AvgMode {
        AvgMode::from_u8(((self.0 >> 51) & 0x3) as u8)
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn a_signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstImadC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImadC(pub u64);

impl InstImadC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn hilo(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn b_signed(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn avg_mode(self) -> AvgMode {
        AvgMode::from_u8(((self.0 >> 51) & 0x3) as u8)
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn a_signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstImadRc` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImadRc(pub u64);

impl InstImadRc {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn hilo(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn b_signed(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn avg_mode(self) -> AvgMode {
        AvgMode::from_u8(((self.0 >> 51) & 0x3) as u8)
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn a_signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstImad32i` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImad32i(pub u64);

impl InstImad32i {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn imm32(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }

    #[inline]
    pub const fn b_signed(self) -> bool {
        (self.0 & 0x200000000000000) != 0
    }

    #[inline]
    pub const fn avg_mode(self) -> AvgMode {
        AvgMode::from_u8(((self.0 >> 55) & 0x3) as u8)
    }

    #[inline]
    pub const fn a_signed(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn hilo(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }
}

/// Maxwell `InstImadspR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImadspR(pub u64);

impl InstImadspR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn a_select(self) -> ImadspASelect {
        ImadspASelect::from_u8(((self.0 >> 48) & 0x7) as u8)
    }

    #[inline]
    pub const fn b_select(self) -> ImadspBSelect {
        ImadspBSelect::from_u8(((self.0 >> 53) & 0x3) as u8)
    }

    #[inline]
    pub const fn c_select(self) -> ImadspASelect {
        ImadspASelect::from_u8((((self.0 >> 50) & 0x6) | ((self.0 >> 48) & 0x1)) as u8)
    }
}

/// Maxwell `InstImadspI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImadspI(pub u64);

impl InstImadspI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn a_select(self) -> ImadspASelect {
        ImadspASelect::from_u8(((self.0 >> 48) & 0x7) as u8)
    }

    #[inline]
    pub const fn b_select(self) -> ImadspBSelect {
        ImadspBSelect::from_u8(((self.0 >> 53) & 0x3) as u8)
    }

    #[inline]
    pub const fn c_select(self) -> ImadspASelect {
        ImadspASelect::from_u8((((self.0 >> 50) & 0x6) | ((self.0 >> 48) & 0x1)) as u8)
    }
}

/// Maxwell `InstImadspC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImadspC(pub u64);

impl InstImadspC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn a_select(self) -> ImadspASelect {
        ImadspASelect::from_u8(((self.0 >> 48) & 0x7) as u8)
    }

    #[inline]
    pub const fn b_select(self) -> ImadspBSelect {
        ImadspBSelect::from_u8(((self.0 >> 53) & 0x3) as u8)
    }

    #[inline]
    pub const fn c_select(self) -> ImadspASelect {
        ImadspASelect::from_u8((((self.0 >> 50) & 0x6) | ((self.0 >> 48) & 0x1)) as u8)
    }
}

/// Maxwell `InstImadspRc` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImadspRc(pub u64);

impl InstImadspRc {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn a_select(self) -> ImadspASelect {
        ImadspASelect::from_u8(((self.0 >> 48) & 0x7) as u8)
    }

    #[inline]
    pub const fn b_select(self) -> ImadspBSelect {
        ImadspBSelect::from_u8(((self.0 >> 53) & 0x3) as u8)
    }

    #[inline]
    pub const fn c_select(self) -> ImadspASelect {
        ImadspASelect::from_u8((((self.0 >> 50) & 0x6) | ((self.0 >> 48) & 0x1)) as u8)
    }
}

/// Maxwell `InstImnmxR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImnmxR(pub u64);

impl InstImnmxR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn x_mode(self) -> XMode {
        XMode::from_u8(((self.0 >> 43) & 0x3) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstImnmxI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImnmxI(pub u64);

impl InstImnmxI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn x_mode(self) -> XMode {
        XMode::from_u8(((self.0 >> 43) & 0x3) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstImnmxC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImnmxC(pub u64);

impl InstImnmxC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn x_mode(self) -> XMode {
        XMode::from_u8(((self.0 >> 43) & 0x3) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstImulR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImulR(pub u64);

impl InstImulR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn a_signed(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }

    #[inline]
    pub const fn b_signed(self) -> bool {
        (self.0 & 0x20000000000) != 0
    }

    #[inline]
    pub const fn hilo(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstImulI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImulI(pub u64);

impl InstImulI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn a_signed(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }

    #[inline]
    pub const fn b_signed(self) -> bool {
        (self.0 & 0x20000000000) != 0
    }

    #[inline]
    pub const fn hilo(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstImulC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImulC(pub u64);

impl InstImulC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn a_signed(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }

    #[inline]
    pub const fn b_signed(self) -> bool {
        (self.0 & 0x20000000000) != 0
    }

    #[inline]
    pub const fn hilo(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstImul32i` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImul32i(pub u64);

impl InstImul32i {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn imm32(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }

    #[inline]
    pub const fn a_signed(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn b_signed(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn hilo(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }
}

/// Maxwell `InstIscaddR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIscaddR(pub u64);

impl InstIscaddR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn imm5(self) -> i32 {
        ((self.0 >> 39) & 0x1f) as i32
    }

    #[inline]
    pub const fn avg_mode(self) -> AvgMode {
        AvgMode::from_u8(((self.0 >> 48) & 0x3) as u8)
    }
}

/// Maxwell `InstIscaddI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIscaddI(pub u64);

impl InstIscaddI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn imm5(self) -> i32 {
        ((self.0 >> 39) & 0x1f) as i32
    }

    #[inline]
    pub const fn avg_mode(self) -> AvgMode {
        AvgMode::from_u8(((self.0 >> 48) & 0x3) as u8)
    }
}

/// Maxwell `InstIscaddC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIscaddC(pub u64);

impl InstIscaddC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn imm5(self) -> i32 {
        ((self.0 >> 39) & 0x1f) as i32
    }

    #[inline]
    pub const fn avg_mode(self) -> AvgMode {
        AvgMode::from_u8(((self.0 >> 48) & 0x3) as u8)
    }
}

/// Maxwell `InstIscadd32i` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIscadd32i(pub u64);

impl InstIscadd32i {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn imm32(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn imm5(self) -> i32 {
        ((self.0 >> 53) & 0x1f) as i32
    }
}

/// Maxwell `InstIsetR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIsetR(pub u64);

impl InstIsetR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn i_comp(self) -> IComp {
        IComp::from_u8(((self.0 >> 49) & 0x7) as u8)
    }

    #[inline]
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn b_val(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }
}

/// Maxwell `InstIsetI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIsetI(pub u64);

impl InstIsetI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn i_comp(self) -> IComp {
        IComp::from_u8(((self.0 >> 49) & 0x7) as u8)
    }

    #[inline]
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn b_val(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }
}

/// Maxwell `InstIsetC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIsetC(pub u64);

impl InstIsetC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn i_comp(self) -> IComp {
        IComp::from_u8(((self.0 >> 49) & 0x7) as u8)
    }

    #[inline]
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn b_val(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }
}

/// Maxwell `InstIsetpR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIsetpR(pub u64);

impl InstIsetpR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn i_comp(self) -> IComp {
        IComp::from_u8(((self.0 >> 49) & 0x7) as u8)
    }

    #[inline]
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }
}

/// Maxwell `InstIsetpI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIsetpI(pub u64);

impl InstIsetpI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn i_comp(self) -> IComp {
        IComp::from_u8(((self.0 >> 49) & 0x7) as u8)
    }

    #[inline]
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }
}

/// Maxwell `InstIsetpC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIsetpC(pub u64);

impl InstIsetpC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn i_comp(self) -> IComp {
        IComp::from_u8(((self.0 >> 49) & 0x7) as u8)
    }

    #[inline]
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn bop(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }
}

/// Maxwell `InstLeaR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLeaR(pub u64);

impl InstLeaR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn imm_u5(self) -> i32 {
        ((self.0 >> 39) & 0x1f) as i32
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 48) & 0x7) as i32
    }
}

/// Maxwell `InstLeaI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLeaI(pub u64);

impl InstLeaI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn imm_u5(self) -> i32 {
        ((self.0 >> 39) & 0x1f) as i32
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 48) & 0x7) as i32
    }
}

/// Maxwell `InstLeaC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLeaC(pub u64);

impl InstLeaC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn imm_u5(self) -> i32 {
        ((self.0 >> 39) & 0x1f) as i32
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 48) & 0x7) as i32
    }
}

/// Maxwell `InstLeaHiR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLeaHiR(pub u64);

impl InstLeaHiR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x4000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x2000000000) != 0
    }

    #[inline]
    pub const fn imm_u5(self) -> i32 {
        ((self.0 >> 28) & 0x1f) as i32
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 48) & 0x7) as i32
    }
}

/// Maxwell `InstLeaHiC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLeaHiC(pub u64);

impl InstLeaHiC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x200000000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x100000000000000) != 0
    }

    #[inline]
    pub const fn imm_u5(self) -> i32 {
        ((self.0 >> 51) & 0x1f) as i32
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 48) & 0x7) as i32
    }
}

/// Maxwell `InstMovR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstMovR(pub u64);

impl InstMovR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn quad_mask(self) -> i32 {
        ((self.0 >> 39) & 0xf) as i32
    }
}

/// Maxwell `InstMovI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstMovI(pub u64);

impl InstMovI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn quad_mask(self) -> i32 {
        ((self.0 >> 39) & 0xf) as i32
    }
}

/// Maxwell `InstMovC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstMovC(pub u64);

impl InstMovC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn quad_mask(self) -> i32 {
        ((self.0 >> 39) & 0xf) as i32
    }
}

/// Maxwell `InstMov32i` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstMov32i(pub u64);

impl InstMov32i {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn imm32(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn quad_mask(self) -> i32 {
        ((self.0 >> 12) & 0xf) as i32
    }
}

/// Maxwell `InstMufu` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstMufu(pub u64);

impl InstMufu {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn mufu_op(self) -> MufuOp {
        MufuOp::from_u8(((self.0 >> 20) & 0xf) as u8)
    }

    #[inline]
    pub const fn abs_a(self) -> bool {
        (self.0 & 0x400000000000) != 0
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstP2rR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstP2rR(pub u64);

impl InstP2rR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn byte_sel(self) -> ByteSel {
        ByteSel::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn ccpr(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstP2rI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstP2rI(pub u64);

impl InstP2rI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn byte_sel(self) -> ByteSel {
        ByteSel::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn ccpr(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstP2rC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstP2rC(pub u64);

impl InstP2rC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn byte_sel(self) -> ByteSel {
        ByteSel::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn ccpr(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstPset` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPset(pub u64);

impl InstPset {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn src2_pred(self) -> i32 {
        ((self.0 >> 12) & 0x7) as i32
    }

    #[inline]
    pub const fn src2_pred_inv(self) -> bool {
        (self.0 & 0x8000) != 0
    }

    #[inline]
    pub const fn src1_pred(self) -> i32 {
        ((self.0 >> 29) & 0x7) as i32
    }

    #[inline]
    pub const fn src1_pred_inv(self) -> bool {
        (self.0 & 0x100000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn bool_op_ab(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 24) & 0x3) as u8)
    }

    #[inline]
    pub const fn bool_op_c(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn b_val(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }
}

/// Maxwell `InstPsetp` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPsetp(pub u64);

impl InstPsetp {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }

    #[inline]
    pub const fn src2_pred(self) -> i32 {
        ((self.0 >> 12) & 0x7) as i32
    }

    #[inline]
    pub const fn src2_pred_inv(self) -> bool {
        (self.0 & 0x8000) != 0
    }

    #[inline]
    pub const fn src1_pred(self) -> i32 {
        ((self.0 >> 29) & 0x7) as i32
    }

    #[inline]
    pub const fn src1_pred_inv(self) -> bool {
        (self.0 & 0x100000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn bool_op_ab(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 24) & 0x3) as u8)
    }

    #[inline]
    pub const fn bool_op_c(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }
}

/// Maxwell `InstR2pR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstR2pR(pub u64);

impl InstR2pR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn byte_sel(self) -> ByteSel {
        ByteSel::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn ccpr(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstR2pI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstR2pI(pub u64);

impl InstR2pI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn byte_sel(self) -> ByteSel {
        ByteSel::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn ccpr(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstR2pC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstR2pC(pub u64);

impl InstR2pC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn byte_sel(self) -> ByteSel {
        ByteSel::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn ccpr(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstRroR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstRroR(pub u64);

impl InstRroR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn rro_op(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstRroI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstRroI(pub u64);

impl InstRroI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn rro_op(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstRroC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstRroC(pub u64);

impl InstRroC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn abs_b(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn rro_op(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstSelR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSelR(pub u64);

impl InstSelR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstSelI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSelI(pub u64);

impl InstSelI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstSelC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSelC(pub u64);

impl InstSelC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }
}

/// Maxwell `InstVabsdiff` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstVabsdiff(pub u64);

impl InstVabsdiff {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn d_format(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn a_select(self) -> VectorSelect {
        VectorSelect::from_u8((((self.0 >> 45) & 0x8) | ((self.0 >> 36) & 0x7)) as u8)
    }

    #[inline]
    pub const fn b_select(self) -> VectorSelect {
        VectorSelect::from_u8((((self.0 >> 46) & 0x8) | ((self.0 >> 28) & 0x7)) as u8)
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn video_op(self) -> VideoOp {
        VideoOp::from_u8(((self.0 >> 51) & 0x7) as u8)
    }

    #[inline]
    pub const fn b_video(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstVabsdiff4` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstVabsdiff4(pub u64);

impl InstVabsdiff4 {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn v_red(self) -> VideoRed {
        VideoRed::from_u8(((self.0 >> 53) & 0x3) as u8)
    }

    #[inline]
    pub const fn lane_mask4(self) -> LaneMask4 {
        LaneMask4::from_u8((((self.0 >> 49) & 0xc) | ((self.0 >> 36) & 0x3)) as u8)
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn src_b_fmt(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn src_a_fmt(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn d_format(self) -> bool {
        (self.0 & 0x4000000000) != 0
    }

    #[inline]
    pub const fn asel4(self) -> ASelect4 {
        ASelect4::from_u8(((self.0 >> 32) & 0xf) as u8)
    }

    #[inline]
    pub const fn bsel4(self) -> BSelect4 {
        BSelect4::from_u8(((self.0 >> 28) & 0xf) as u8)
    }
}

/// Maxwell `InstVadd` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstVadd(pub u64);

impl InstVadd {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn imm16(self) -> i32 {
        ((self.0 >> 20) & 0xffff) as i32
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn avg_mode(self) -> AvgMode {
        AvgMode::from_u8(((self.0 >> 56) & 0x3) as u8)
    }

    #[inline]
    pub const fn d_format(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn a_select(self) -> VectorSelect {
        VectorSelect::from_u8((((self.0 >> 45) & 0x8) | ((self.0 >> 36) & 0x7)) as u8)
    }

    #[inline]
    pub const fn b_select(self) -> VectorSelect {
        VectorSelect::from_u8((((self.0 >> 46) & 0x8) | ((self.0 >> 28) & 0x7)) as u8)
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn video_op(self) -> VideoOp {
        VideoOp::from_u8(((self.0 >> 51) & 0x7) as u8)
    }

    #[inline]
    pub const fn b_video(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstVmad` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstVmad(pub u64);

impl InstVmad {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn imm16(self) -> i32 {
        ((self.0 >> 20) & 0xffff) as i32
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn a_select(self) -> VectorSelect {
        VectorSelect::from_u8((((self.0 >> 45) & 0x8) | ((self.0 >> 36) & 0x7)) as u8)
    }

    #[inline]
    pub const fn b_select(self) -> VectorSelect {
        VectorSelect::from_u8((((self.0 >> 46) & 0x8) | ((self.0 >> 28) & 0x7)) as u8)
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn avg_mode(self) -> AvgMode {
        AvgMode::from_u8(((self.0 >> 53) & 0x3) as u8)
    }

    #[inline]
    pub const fn video_scale(self) -> VideoScale {
        VideoScale::from_u8(((self.0 >> 51) & 0x3) as u8)
    }

    #[inline]
    pub const fn b_video(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstVmnmx` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstVmnmx(pub u64);

impl InstVmnmx {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn imm16(self) -> i32 {
        ((self.0 >> 20) & 0xffff) as i32
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn d_format(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn a_select(self) -> VectorSelect {
        VectorSelect::from_u8((((self.0 >> 45) & 0x8) | ((self.0 >> 36) & 0x7)) as u8)
    }

    #[inline]
    pub const fn b_select(self) -> VectorSelect {
        VectorSelect::from_u8((((self.0 >> 46) & 0x8) | ((self.0 >> 28) & 0x7)) as u8)
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn video_op(self) -> VideoOp {
        VideoOp::from_u8(((self.0 >> 51) & 0x7) as u8)
    }

    #[inline]
    pub const fn mn(self) -> bool {
        (self.0 & 0x100000000000000) != 0
    }

    #[inline]
    pub const fn b_video(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstVset` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstVset(pub u64);

impl InstVset {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn v_comp(self) -> IComp {
        IComp::from_u8(((self.0 >> 54) & 0x7) as u8)
    }

    #[inline]
    pub const fn a_select(self) -> VectorSelect {
        VectorSelect::from_u8((((self.0 >> 45) & 0x8) | ((self.0 >> 36) & 0x7)) as u8)
    }

    #[inline]
    pub const fn b_select(self) -> VectorSelect {
        VectorSelect::from_u8((((self.0 >> 46) & 0x8) | ((self.0 >> 28) & 0x7)) as u8)
    }

    #[inline]
    pub const fn video_op(self) -> VideoOp {
        VideoOp::from_u8(((self.0 >> 51) & 0x7) as u8)
    }

    #[inline]
    pub const fn b_video(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstVsetp` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstVsetp(pub u64);

impl InstVsetp {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn imm16(self) -> i32 {
        ((self.0 >> 20) & 0xffff) as i32
    }

    #[inline]
    pub const fn a_select(self) -> VectorSelect {
        VectorSelect::from_u8((((self.0 >> 45) & 0x8) | ((self.0 >> 36) & 0x7)) as u8)
    }

    #[inline]
    pub const fn b_select(self) -> VectorSelect {
        VectorSelect::from_u8((((self.0 >> 46) & 0x8) | ((self.0 >> 28) & 0x7)) as u8)
    }

    #[inline]
    pub const fn v_comp(self) -> IComp {
        IComp::from_u8((((self.0 >> 45) & 0x4) | ((self.0 >> 43) & 0x3)) as u8)
    }

    #[inline]
    pub const fn bool_op(self) -> BoolOp {
        BoolOp::from_u8(((self.0 >> 45) & 0x3) as u8)
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 3) & 0x7) as i32
    }

    #[inline]
    pub const fn dest_pred_inv(self) -> i32 {
        (self.0 & 0x7) as i32
    }

    #[inline]
    pub const fn b_video(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstXmadR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstXmadR(pub u64);

impl InstXmadR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_b(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn hilo_a(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn xmad_cop(self) -> XmadCop {
        XmadCop::from_u8(((self.0 >> 50) & 0x7) as u8)
    }

    #[inline]
    pub const fn b_signed(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn a_signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x4000000000) != 0
    }

    #[inline]
    pub const fn mrg(self) -> bool {
        (self.0 & 0x2000000000) != 0
    }

    #[inline]
    pub const fn psl(self) -> bool {
        (self.0 & 0x1000000000) != 0
    }

    #[inline]
    pub const fn hilo_b(self) -> bool {
        (self.0 & 0x800000000) != 0
    }
}

/// Maxwell `InstXmadI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstXmadI(pub u64);

impl InstXmadI {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn imm16(self) -> i32 {
        ((self.0 >> 20) & 0xffff) as i32
    }

    #[inline]
    pub const fn hilo_a(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn xmad_cop(self) -> XmadCop {
        XmadCop::from_u8(((self.0 >> 50) & 0x7) as u8)
    }

    #[inline]
    pub const fn b_signed(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn a_signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x4000000000) != 0
    }

    #[inline]
    pub const fn mrg(self) -> bool {
        (self.0 & 0x2000000000) != 0
    }

    #[inline]
    pub const fn psl(self) -> bool {
        (self.0 & 0x1000000000) != 0
    }
}

/// Maxwell `InstXmadC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstXmadC(pub u64);

impl InstXmadC {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn mrg(self) -> bool {
        (self.0 & 0x100000000000000) != 0
    }

    #[inline]
    pub const fn psl(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn hilo_a(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn hilo_b(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn xmad_cop(self) -> XmadCop2 {
        XmadCop2::from_u8(((self.0 >> 50) & 0x3) as u8)
    }

    #[inline]
    pub const fn b_signed(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn a_signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstXmadRc` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstXmadRc(pub u64);

impl InstXmadRc {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 34) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0x3fff) as i32
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        ((self.0 >> 16) & 0x7) as i32
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        (self.0 & 0x80000) != 0
    }

    #[inline]
    pub const fn write_cc(self) -> bool {
        (self.0 & 0x800000000000) != 0
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn hilo_a(self) -> bool {
        (self.0 & 0x20000000000000) != 0
    }

    #[inline]
    pub const fn hilo_b(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn xmad_cop(self) -> XmadCop2 {
        XmadCop2::from_u8(((self.0 >> 50) & 0x3) as u8)
    }

    #[inline]
    pub const fn b_signed(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn a_signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}
