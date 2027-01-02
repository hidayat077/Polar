// SPDX-License-Identifier: MIT
//! Maxwell Memory, Cache Control, Load/Store, and Atomic instruction decoders (WU-7.2.2b).

use super::enums::{
    AddressMode, AtomOp, AtomSize, AtomsSize, CacheOp2, CacheOpLd, CacheOpSt, CacheType, CctlOp,
    CctltOp, LsSize, LsSize2, RedOp,
};

/// Maxwell `InstAtom` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstAtom(pub u64);

impl InstAtom {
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
    pub const fn imm20(self) -> i32 {
        ((self.0 >> 28) & 0xfffff) as i32
    }

    #[inline]
    pub const fn size(self) -> AtomSize {
        AtomSize::from_u8(((self.0 >> 49) & 0x7) as u8)
    }

    #[inline]
    pub const fn op(self) -> AtomOp {
        AtomOp::from_u8(((self.0 >> 52) & 0xf) as u8)
    }

    #[inline]
    pub const fn e(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstAtomCas` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstAtomCas(pub u64);

impl InstAtomCas {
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
    pub const fn bc_rz(self) -> i32 {
        ((self.0 >> 50) & 0x3) as i32
    }

    #[inline]
    pub const fn e(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstAtoms` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstAtoms(pub u64);

impl InstAtoms {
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
    pub const fn imm22(self) -> i32 {
        ((self.0 >> 30) & 0x3fffff) as i32
    }

    #[inline]
    pub const fn atoms_size(self) -> AtomsSize {
        AtomsSize::from_u8(((self.0 >> 28) & 0x3) as u8)
    }

    #[inline]
    pub const fn atom_op(self) -> AtomOp {
        AtomOp::from_u8(((self.0 >> 52) & 0xf) as u8)
    }
}

/// Maxwell `InstAtomsCas` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstAtomsCas(pub u64);

impl InstAtomsCas {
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
    pub const fn atoms_bc_rz(self) -> i32 {
        ((self.0 >> 28) & 0x3) as i32
    }
}

/// Maxwell `InstCctl` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstCctl(pub u64);

impl InstCctl {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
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
    pub const fn imm30(self) -> i32 {
        ((self.0 >> 22) & 0x3fffffff) as i32
    }

    #[inline]
    pub const fn e(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn cache(self) -> CacheType {
        CacheType::from_u8(((self.0 >> 4) & 0x7) as u8)
    }

    #[inline]
    pub const fn cctl_op(self) -> CctlOp {
        CctlOp::from_u8((self.0 & 0xf) as u8)
    }
}

/// Maxwell `InstCctll` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstCctll(pub u64);

impl InstCctll {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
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
    pub const fn imm22(self) -> i32 {
        ((self.0 >> 22) & 0x3fffff) as i32
    }

    #[inline]
    pub const fn cache(self) -> i32 {
        ((self.0 >> 4) & 0x3) as i32
    }

    #[inline]
    pub const fn cctl_op(self) -> CctlOp {
        CctlOp::from_u8((self.0 & 0xf) as u8)
    }
}

/// Maxwell `InstCctlt` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstCctlt(pub u64);

impl InstCctlt {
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
    pub const fn ts_idx13(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn cctlt_op(self) -> CctltOp {
        CctltOp::from_u8((self.0 & 0x3) as u8)
    }
}

/// Maxwell `InstCctltR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstCctltR(pub u64);

impl InstCctltR {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn src_c(self) -> i32 {
        ((self.0 >> 39) & 0xff) as i32
    }

    #[inline]
    pub const fn cctlt_op(self) -> CctltOp {
        CctltOp::from_u8((self.0 & 0x3) as u8)
    }
}

/// Maxwell `InstLd` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLd(pub u64);

impl InstLd {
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
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 58) & 0x7) as i32
    }

    #[inline]
    pub const fn cache_op(self) -> CacheOpLd {
        CacheOpLd::from_u8(((self.0 >> 56) & 0x3) as u8)
    }

    #[inline]
    pub const fn ls_size(self) -> LsSize {
        LsSize::from_u8(((self.0 >> 53) & 0x7) as u8)
    }

    #[inline]
    pub const fn e(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn imm32(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }
}

/// Maxwell `InstLdc` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLdc(pub u64);

impl InstLdc {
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
    pub const fn ls_size(self) -> LsSize2 {
        LsSize2::from_u8(((self.0 >> 48) & 0x7) as u8)
    }

    #[inline]
    pub const fn address_mode(self) -> AddressMode {
        AddressMode::from_u8(((self.0 >> 44) & 0x3) as u8)
    }

    #[inline]
    pub const fn cbuf_slot(self) -> i32 {
        ((self.0 >> 36) & 0x1f) as i32
    }

    #[inline]
    pub const fn cbuf_offset(self) -> i32 {
        ((self.0 >> 20) & 0xffff) as i32
    }
}

/// Maxwell `InstLdg` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLdg(pub u64);

impl InstLdg {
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
    pub const fn ls_size(self) -> LsSize {
        LsSize::from_u8(((self.0 >> 48) & 0x7) as u8)
    }

    #[inline]
    pub const fn cache_op(self) -> CacheOpLd {
        CacheOpLd::from_u8(((self.0 >> 46) & 0x3) as u8)
    }

    #[inline]
    pub const fn e(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }
}

/// Maxwell `InstLdl` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLdl(pub u64);

impl InstLdl {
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
    pub const fn ls_size(self) -> LsSize2 {
        LsSize2::from_u8(((self.0 >> 48) & 0x7) as u8)
    }

    #[inline]
    pub const fn cache_op(self) -> CacheOp2 {
        CacheOp2::from_u8(((self.0 >> 44) & 0x3) as u8)
    }

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }
}

/// Maxwell `InstLds` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLds(pub u64);

impl InstLds {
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
    pub const fn ls_size(self) -> LsSize2 {
        LsSize2::from_u8(((self.0 >> 48) & 0x7) as u8)
    }

    #[inline]
    pub const fn u(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }
}

/// Maxwell `InstRed` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstRed(pub u64);

impl InstRed {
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
    pub const fn imm20(self) -> i32 {
        ((self.0 >> 28) & 0xfffff) as i32
    }

    #[inline]
    pub const fn red_size(self) -> AtomSize {
        AtomSize::from_u8(((self.0 >> 20) & 0x7) as u8)
    }

    #[inline]
    pub const fn red_op(self) -> RedOp {
        RedOp::from_u8(((self.0 >> 23) & 0x7) as u8)
    }

    #[inline]
    pub const fn e(self) -> bool {
        (self.0 & 0x1000000000000) != 0
    }
}

/// Maxwell `InstSt` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSt(pub u64);

impl InstSt {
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
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 58) & 0x7) as i32
    }

    #[inline]
    pub const fn cache_op(self) -> CacheOpSt {
        CacheOpSt::from_u8(((self.0 >> 56) & 0x3) as u8)
    }

    #[inline]
    pub const fn ls_size(self) -> LsSize {
        LsSize::from_u8(((self.0 >> 53) & 0x7) as u8)
    }

    #[inline]
    pub const fn e(self) -> bool {
        (self.0 & 0x10000000000000) != 0
    }

    #[inline]
    pub const fn imm32(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }
}

/// Maxwell `InstStg` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstStg(pub u64);

impl InstStg {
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
    pub const fn ls_size(self) -> LsSize2 {
        LsSize2::from_u8(((self.0 >> 48) & 0x7) as u8)
    }

    #[inline]
    pub const fn cache_op(self) -> CacheOpSt {
        CacheOpSt::from_u8(((self.0 >> 46) & 0x3) as u8)
    }

    #[inline]
    pub const fn e(self) -> bool {
        (self.0 & 0x200000000000) != 0
    }

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }
}

/// Maxwell `InstStl` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstStl(pub u64);

impl InstStl {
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
    pub const fn ls_size(self) -> LsSize2 {
        LsSize2::from_u8(((self.0 >> 48) & 0x7) as u8)
    }

    #[inline]
    pub const fn cache_op(self) -> CacheOpSt {
        CacheOpSt::from_u8(((self.0 >> 44) & 0x3) as u8)
    }

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }
}

/// Maxwell `InstStp` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstStp(pub u64);

impl InstStp {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn wait(self) -> bool {
        (self.0 & 0x80000000) != 0
    }

    #[inline]
    pub const fn imm8(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }
}

/// Maxwell `InstSts` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSts(pub u64);

impl InstSts {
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
    pub const fn ls_size(self) -> LsSize2 {
        LsSize2::from_u8(((self.0 >> 48) & 0x7) as u8)
    }

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }
}
