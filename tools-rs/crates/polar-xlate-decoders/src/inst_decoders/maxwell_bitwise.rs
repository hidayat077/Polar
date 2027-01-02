// SPDX-License-Identifier: MIT
//! Maxwell Bitwise, Shift, Permute, BFE/BFI, LOP/LOP3, FLO, and POPC instruction decoders (WU-7.2.2a).

use super::enums::{LogicOp, MaxShift, PMode, PredicateOp, VectorSelect, VideoOp, XMode, XModeShf};

/// Maxwell `InstBfeR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstBfeR(pub u64);

impl InstBfeR {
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
    pub const fn brev(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstBfeI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstBfeI(pub u64);

impl InstBfeI {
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
    pub const fn brev(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstBfeC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstBfeC(pub u64);

impl InstBfeC {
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
    pub const fn brev(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstBfiR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstBfiR(pub u64);

impl InstBfiR {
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
}

/// Maxwell `InstBfiI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstBfiI(pub u64);

impl InstBfiI {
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
}

/// Maxwell `InstBfiC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstBfiC(pub u64);

impl InstBfiC {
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
}

/// Maxwell `InstBfiRc` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstBfiRc(pub u64);

impl InstBfiRc {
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
}

/// Maxwell `InstFloR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFloR(pub u64);

impl InstFloR {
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
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn sh(self) -> bool {
        (self.0 & 0x20000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstFloI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFloI(pub u64);

impl InstFloI {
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
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn sh(self) -> bool {
        (self.0 & 0x20000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstFloC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstFloC(pub u64);

impl InstFloC {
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
    pub const fn signed(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }

    #[inline]
    pub const fn sh(self) -> bool {
        (self.0 & 0x20000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstLopR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLopR(pub u64);

impl InstLopR {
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
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 48) & 0x7) as i32
    }

    #[inline]
    pub const fn predicate_op(self) -> PredicateOp {
        PredicateOp::from_u8(((self.0 >> 44) & 0x3) as u8)
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn lop(self) -> LogicOp {
        LogicOp::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstLopI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLopI(pub u64);

impl InstLopI {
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
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 48) & 0x7) as i32
    }

    #[inline]
    pub const fn predicate_op(self) -> PredicateOp {
        PredicateOp::from_u8(((self.0 >> 44) & 0x3) as u8)
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn logic_op(self) -> LogicOp {
        LogicOp::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstLopC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLopC(pub u64);

impl InstLopC {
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
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 48) & 0x7) as i32
    }

    #[inline]
    pub const fn predicate_op(self) -> PredicateOp {
        PredicateOp::from_u8(((self.0 >> 44) & 0x3) as u8)
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn logic_op(self) -> LogicOp {
        LogicOp::from_u8(((self.0 >> 41) & 0x3) as u8)
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstLop3R` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLop3R(pub u64);

impl InstLop3R {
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
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 48) & 0x7) as i32
    }

    #[inline]
    pub const fn predicate_op(self) -> PredicateOp {
        PredicateOp::from_u8(((self.0 >> 36) & 0x3) as u8)
    }

    #[inline]
    pub const fn x(self) -> bool {
        (self.0 & 0x4000000000) != 0
    }

    #[inline]
    pub const fn imm(self) -> i32 {
        ((self.0 >> 28) & 0xff) as i32
    }
}

/// Maxwell `InstLop3I` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLop3I(pub u64);

impl InstLop3I {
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
    pub const fn x(self) -> bool {
        (self.0 & 0x200000000000000) != 0
    }

    #[inline]
    pub const fn imm(self) -> i32 {
        ((self.0 >> 48) & 0xff) as i32
    }
}

/// Maxwell `InstLop3C` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLop3C(pub u64);

impl InstLop3C {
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
        (self.0 & 0x100000000000000) != 0
    }

    #[inline]
    pub const fn imm(self) -> i32 {
        ((self.0 >> 48) & 0xff) as i32
    }
}

/// Maxwell `InstLop32i` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLop32i(pub u64);

impl InstLop32i {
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
    pub const fn x(self) -> bool {
        (self.0 & 0x200000000000000) != 0
    }

    #[inline]
    pub const fn logic_op(self) -> LogicOp {
        LogicOp::from_u8(((self.0 >> 53) & 0x3) as u8)
    }

    #[inline]
    pub const fn neg_a(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x100000000000000) != 0
    }
}

/// Maxwell `InstPopcR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPopcR(pub u64);

impl InstPopcR {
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
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstPopcI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPopcI(pub u64);

impl InstPopcI {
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
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstPopcC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPopcC(pub u64);

impl InstPopcC {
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
    pub const fn neg_b(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }
}

/// Maxwell `InstPrmtR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPrmtR(pub u64);

impl InstPrmtR {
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
    pub const fn p_mode(self) -> PMode {
        PMode::from_u8(((self.0 >> 48) & 0xf) as u8)
    }
}

/// Maxwell `InstPrmtI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPrmtI(pub u64);

impl InstPrmtI {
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
    pub const fn p_mode(self) -> PMode {
        PMode::from_u8(((self.0 >> 48) & 0xf) as u8)
    }
}

/// Maxwell `InstPrmtC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPrmtC(pub u64);

impl InstPrmtC {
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
    pub const fn p_mode(self) -> PMode {
        PMode::from_u8(((self.0 >> 48) & 0xf) as u8)
    }
}

/// Maxwell `InstPrmtRc` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPrmtRc(pub u64);

impl InstPrmtRc {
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
    pub const fn p_mode(self) -> PMode {
        PMode::from_u8(((self.0 >> 48) & 0xf) as u8)
    }
}

/// Maxwell `InstShfLR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstShfLR(pub u64);

impl InstShfLR {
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
    pub const fn m(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn x_mode_shf(self) -> XModeShf {
        XModeShf::from_u8(((self.0 >> 48) & 0x3) as u8)
    }

    #[inline]
    pub const fn max_shift(self) -> MaxShift {
        MaxShift::from_u8(((self.0 >> 37) & 0x3) as u8)
    }
}

/// Maxwell `InstShfRR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstShfRR(pub u64);

impl InstShfRR {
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
    pub const fn m(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn x_mode_shf(self) -> XModeShf {
        XModeShf::from_u8(((self.0 >> 48) & 0x3) as u8)
    }

    #[inline]
    pub const fn max_shift(self) -> MaxShift {
        MaxShift::from_u8(((self.0 >> 37) & 0x3) as u8)
    }
}

/// Maxwell `InstShfLI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstShfLI(pub u64);

impl InstShfLI {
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
    pub const fn m(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn x_mode_shf(self) -> XModeShf {
        XModeShf::from_u8(((self.0 >> 48) & 0x3) as u8)
    }

    #[inline]
    pub const fn max_shift(self) -> MaxShift {
        MaxShift::from_u8(((self.0 >> 37) & 0x3) as u8)
    }

    #[inline]
    pub const fn imm6(self) -> i32 {
        ((self.0 >> 20) & 0x3f) as i32
    }
}

/// Maxwell `InstShfRI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstShfRI(pub u64);

impl InstShfRI {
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
    pub const fn m(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn x_mode_shf(self) -> XModeShf {
        XModeShf::from_u8(((self.0 >> 48) & 0x3) as u8)
    }

    #[inline]
    pub const fn max_shift(self) -> MaxShift {
        MaxShift::from_u8(((self.0 >> 37) & 0x3) as u8)
    }

    #[inline]
    pub const fn imm6(self) -> i32 {
        ((self.0 >> 20) & 0x3f) as i32
    }
}

/// Maxwell `InstShlR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstShlR(pub u64);

impl InstShlR {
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
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn m(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstShlI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstShlI(pub u64);

impl InstShlI {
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
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn m(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstShlC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstShlC(pub u64);

impl InstShlC {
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
        (self.0 & 0x80000000000) != 0
    }

    #[inline]
    pub const fn m(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstShrR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstShrR(pub u64);

impl InstShrR {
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
    pub const fn brev(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }

    #[inline]
    pub const fn m(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstShrI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstShrI(pub u64);

impl InstShrI {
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
    pub const fn brev(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }

    #[inline]
    pub const fn m(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstShrC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstShrC(pub u64);

impl InstShrC {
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
    pub const fn brev(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }

    #[inline]
    pub const fn m(self) -> bool {
        (self.0 & 0x8000000000) != 0
    }
}

/// Maxwell `InstVshl` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstVshl(pub u64);

impl InstVshl {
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
    pub const fn mv(self) -> bool {
        (self.0 & 0x2000000000000) != 0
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
        VectorSelect::from_u8(((self.0 >> 28) & 0x7) as u8)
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

/// Maxwell `InstVshr` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstVshr(pub u64);

impl InstVshr {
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
    pub const fn mv(self) -> bool {
        (self.0 & 0x2000000000000) != 0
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
        VectorSelect::from_u8(((self.0 >> 28) & 0x7) as u8)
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
