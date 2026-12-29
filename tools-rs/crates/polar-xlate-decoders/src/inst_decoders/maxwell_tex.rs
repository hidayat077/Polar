// SPDX-License-Identifier: MIT
//! Maxwell Texture and Surface (TEX/TLD/TLD4/TXD/TXQ/TMML/SULD/SUST/SUATOM/SURED) instruction decoders (WU-7.2.2b).

use super::enums::{
    CacheOpLd, CacheOpSt, Clamp, Lod, RedOp, SuDim, SuRgba, SuSize, SuatomOp, SuatomSize, TexComp,
    TexDim, TexOffset, TexQuery, TexsTarget, TldsTarget,
};

/// Maxwell `InstSuatomB` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSuatomB(pub u64);

impl InstSuatomB {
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
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn size(self) -> SuatomSize {
        SuatomSize::from_u8(((self.0 >> 36) & 0x7) as u8)
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn op(self) -> SuatomOp {
        SuatomOp::from_u8(((self.0 >> 29) & 0xf) as u8)
    }

    #[inline]
    pub const fn ba(self) -> bool {
        (self.0 & 0x10000000) != 0
    }
}

/// Maxwell `InstSuatom` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSuatom(pub u64);

impl InstSuatom {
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
    pub const fn size(self) -> SuatomSize {
        SuatomSize::from_u8(((self.0 >> 51) & 0x7) as u8)
    }

    #[inline]
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn op(self) -> SuatomOp {
        SuatomOp::from_u8(((self.0 >> 29) & 0xf) as u8)
    }

    #[inline]
    pub const fn ba(self) -> bool {
        (self.0 & 0x10000000) != 0
    }
}

/// Maxwell `InstSuatomB2` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSuatomB2(pub u64);

impl InstSuatomB2 {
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
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 51) & 0x7) as i32
    }

    #[inline]
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn size(self) -> SuatomSize {
        SuatomSize::from_u8(((self.0 >> 36) & 0x7) as u8)
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn op(self) -> SuatomOp {
        SuatomOp::from_u8(((self.0 >> 29) & 0xf) as u8)
    }

    #[inline]
    pub const fn ba(self) -> bool {
        (self.0 & 0x10000000) != 0
    }
}

/// Maxwell `InstSuatomCasB` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSuatomCasB(pub u64);

impl InstSuatomCasB {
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
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn size(self) -> SuatomSize {
        SuatomSize::from_u8(((self.0 >> 36) & 0x7) as u8)
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 30) & 0x7) as i32
    }

    #[inline]
    pub const fn ba(self) -> bool {
        (self.0 & 0x10000000) != 0
    }
}

/// Maxwell `InstSuatomCas` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSuatomCas(pub u64);

impl InstSuatomCas {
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
    pub const fn size(self) -> SuatomSize {
        SuatomSize::from_u8(((self.0 >> 51) & 0x7) as u8)
    }

    #[inline]
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 30) & 0x7) as i32
    }

    #[inline]
    pub const fn ba(self) -> bool {
        (self.0 & 0x10000000) != 0
    }
}

/// Maxwell `InstSuldDB` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSuldDB(pub u64);

impl InstSuldDB {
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
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn dest_pred2(self) -> i32 {
        ((self.0 >> 30) & 0x7) as i32
    }

    #[inline]
    pub const fn cache_op(self) -> CacheOpLd {
        CacheOpLd::from_u8(((self.0 >> 24) & 0x3) as u8)
    }

    #[inline]
    pub const fn ba(self) -> bool {
        (self.0 & 0x800000) != 0
    }

    #[inline]
    pub const fn size(self) -> SuSize {
        SuSize::from_u8(((self.0 >> 20) & 0x7) as u8)
    }
}

/// Maxwell `InstSuldD` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSuldD(pub u64);

impl InstSuldD {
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
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn dest_pred2(self) -> i32 {
        ((self.0 >> 30) & 0x7) as i32
    }

    #[inline]
    pub const fn cache_op(self) -> CacheOpLd {
        CacheOpLd::from_u8(((self.0 >> 24) & 0x3) as u8)
    }

    #[inline]
    pub const fn ba(self) -> bool {
        (self.0 & 0x800000) != 0
    }

    #[inline]
    pub const fn size(self) -> SuSize {
        SuSize::from_u8(((self.0 >> 20) & 0x7) as u8)
    }
}

/// Maxwell `InstSuldB` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSuldB(pub u64);

impl InstSuldB {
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
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn dest_pred2(self) -> i32 {
        ((self.0 >> 30) & 0x7) as i32
    }

    #[inline]
    pub const fn cache_op(self) -> CacheOpLd {
        CacheOpLd::from_u8(((self.0 >> 24) & 0x3) as u8)
    }

    #[inline]
    pub const fn rgba(self) -> SuRgba {
        SuRgba::from_u8(((self.0 >> 20) & 0xf) as u8)
    }
}

/// Maxwell `InstSuld` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSuld(pub u64);

impl InstSuld {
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
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn dest_pred2(self) -> i32 {
        ((self.0 >> 30) & 0x7) as i32
    }

    #[inline]
    pub const fn cache_op(self) -> CacheOpLd {
        CacheOpLd::from_u8(((self.0 >> 24) & 0x3) as u8)
    }

    #[inline]
    pub const fn rgba(self) -> SuRgba {
        SuRgba::from_u8(((self.0 >> 20) & 0xf) as u8)
    }
}

/// Maxwell `InstSuredB` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSuredB(pub u64);

impl InstSuredB {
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
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn op(self) -> RedOp {
        RedOp::from_u8(((self.0 >> 24) & 0x7) as u8)
    }

    #[inline]
    pub const fn ba(self) -> bool {
        (self.0 & 0x800000) != 0
    }

    #[inline]
    pub const fn size(self) -> SuatomSize {
        SuatomSize::from_u8(((self.0 >> 20) & 0x7) as u8)
    }
}

/// Maxwell `InstSured` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSured(pub u64);

impl InstSured {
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
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn op(self) -> RedOp {
        RedOp::from_u8(((self.0 >> 24) & 0x7) as u8)
    }

    #[inline]
    pub const fn ba(self) -> bool {
        (self.0 & 0x800000) != 0
    }

    #[inline]
    pub const fn size(self) -> SuatomSize {
        SuatomSize::from_u8(((self.0 >> 20) & 0x7) as u8)
    }
}

/// Maxwell `InstSustDB` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSustDB(pub u64);

impl InstSustDB {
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
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn cache_op(self) -> CacheOpSt {
        CacheOpSt::from_u8(((self.0 >> 24) & 0x3) as u8)
    }

    #[inline]
    pub const fn ba(self) -> bool {
        (self.0 & 0x800000) != 0
    }

    #[inline]
    pub const fn size(self) -> SuSize {
        SuSize::from_u8(((self.0 >> 20) & 0x7) as u8)
    }
}

/// Maxwell `InstSustD` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSustD(pub u64);

impl InstSustD {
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
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn cache_op(self) -> CacheOpSt {
        CacheOpSt::from_u8(((self.0 >> 24) & 0x3) as u8)
    }

    #[inline]
    pub const fn ba(self) -> bool {
        (self.0 & 0x800000) != 0
    }

    #[inline]
    pub const fn size(self) -> SuSize {
        SuSize::from_u8(((self.0 >> 20) & 0x7) as u8)
    }
}

/// Maxwell `InstSustB` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSustB(pub u64);

impl InstSustB {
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
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn cache_op(self) -> CacheOpSt {
        CacheOpSt::from_u8(((self.0 >> 24) & 0x3) as u8)
    }

    #[inline]
    pub const fn rgba(self) -> SuRgba {
        SuRgba::from_u8(((self.0 >> 20) & 0xf) as u8)
    }
}

/// Maxwell `InstSust` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSust(pub u64);

impl InstSust {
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
    pub const fn clamp(self) -> Clamp {
        Clamp::from_u8(((self.0 >> 49) & 0x3) as u8)
    }

    #[inline]
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn dim(self) -> SuDim {
        SuDim::from_u8(((self.0 >> 33) & 0x7) as u8)
    }

    #[inline]
    pub const fn cache_op(self) -> CacheOpSt {
        CacheOpSt::from_u8(((self.0 >> 24) & 0x3) as u8)
    }

    #[inline]
    pub const fn rgba(self) -> SuRgba {
        SuRgba::from_u8(((self.0 >> 20) & 0xf) as u8)
    }
}

/// Maxwell `InstTex` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTex(pub u64);

impl InstTex {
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
    pub const fn lc(self) -> bool {
        (self.0 & 0x400000000000000) != 0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 51) & 0x7) as i32
    }

    #[inline]
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn lod(self) -> Lod {
        Lod::from_u8(((self.0 >> 55) & 0x7) as u8)
    }

    #[inline]
    pub const fn aoffi(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn dc(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn ndv(self) -> bool {
        (self.0 & 0x800000000) != 0
    }

    #[inline]
    pub const fn dim(self) -> TexDim {
        TexDim::from_u8(((self.0 >> 28) & 0x7) as u8)
    }

    #[inline]
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 31) & 0xf) as i32
    }

    #[inline]
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }
}

/// Maxwell `InstTexB` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTexB(pub u64);

impl InstTexB {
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
    pub const fn lcb(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 51) & 0x7) as i32
    }

    #[inline]
    pub const fn lodb(self) -> Lod {
        Lod::from_u8(((self.0 >> 37) & 0x7) as u8)
    }

    #[inline]
    pub const fn aoffib(self) -> bool {
        (self.0 & 0x1000000000) != 0
    }

    #[inline]
    pub const fn dc(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn ndv(self) -> bool {
        (self.0 & 0x800000000) != 0
    }

    #[inline]
    pub const fn dim(self) -> TexDim {
        TexDim::from_u8(((self.0 >> 28) & 0x7) as u8)
    }

    #[inline]
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 31) & 0xf) as i32
    }

    #[inline]
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }
}

/// Maxwell `InstTexs` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTexs(pub u64);

impl InstTexs {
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
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn target(self) -> TexsTarget {
        TexsTarget::from_u8(((self.0 >> 53) & 0xf) as u8)
    }

    #[inline]
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 50) & 0x7) as i32
    }

    #[inline]
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn dest2(self) -> i32 {
        ((self.0 >> 28) & 0xff) as i32
    }
}

/// Maxwell `InstTld` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTld(pub u64);

impl InstTld {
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
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 31) & 0xf) as i32
    }

    #[inline]
    pub const fn lod(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn toff(self) -> bool {
        (self.0 & 0x800000000) != 0
    }

    #[inline]
    pub const fn ms(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn cl(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 51) & 0x7) as i32
    }

    #[inline]
    pub const fn dim(self) -> TexDim {
        TexDim::from_u8(((self.0 >> 28) & 0x7) as u8)
    }
}

/// Maxwell `InstTldB` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTldB(pub u64);

impl InstTldB {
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
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 31) & 0xf) as i32
    }

    #[inline]
    pub const fn lod(self) -> bool {
        (self.0 & 0x80000000000000) != 0
    }

    #[inline]
    pub const fn toff(self) -> bool {
        (self.0 & 0x800000000) != 0
    }

    #[inline]
    pub const fn ms(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn cl(self) -> bool {
        (self.0 & 0x40000000000000) != 0
    }

    #[inline]
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 51) & 0x7) as i32
    }

    #[inline]
    pub const fn dim(self) -> TexDim {
        TexDim::from_u8(((self.0 >> 28) & 0x7) as u8)
    }
}

/// Maxwell `InstTlds` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTlds(pub u64);

impl InstTlds {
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
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn target(self) -> TldsTarget {
        TldsTarget::from_u8(((self.0 >> 53) & 0xf) as u8)
    }

    #[inline]
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 50) & 0x7) as i32
    }

    #[inline]
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn dest2(self) -> i32 {
        ((self.0 >> 28) & 0xff) as i32
    }
}

/// Maxwell `InstTld4` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTld4(pub u64);

impl InstTld4 {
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
    pub const fn lc(self) -> bool {
        (self.0 & 0x400000000000000) != 0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 51) & 0x7) as i32
    }

    #[inline]
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn tex_comp(self) -> TexComp {
        TexComp::from_u8(((self.0 >> 56) & 0x3) as u8)
    }

    #[inline]
    pub const fn toff(self) -> TexOffset {
        TexOffset::from_u8(((self.0 >> 54) & 0x3) as u8)
    }

    #[inline]
    pub const fn dc(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn ndv(self) -> bool {
        (self.0 & 0x800000000) != 0
    }

    #[inline]
    pub const fn dim(self) -> TexDim {
        TexDim::from_u8(((self.0 >> 28) & 0x7) as u8)
    }

    #[inline]
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 31) & 0xf) as i32
    }

    #[inline]
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }
}

/// Maxwell `InstTld4B` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTld4B(pub u64);

impl InstTld4B {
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
    pub const fn lc(self) -> bool {
        (self.0 & 0x10000000000) != 0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 51) & 0x7) as i32
    }

    #[inline]
    pub const fn tex_comp(self) -> TexComp {
        TexComp::from_u8(((self.0 >> 38) & 0x3) as u8)
    }

    #[inline]
    pub const fn toff(self) -> TexOffset {
        TexOffset::from_u8(((self.0 >> 36) & 0x3) as u8)
    }

    #[inline]
    pub const fn dc(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn ndv(self) -> bool {
        (self.0 & 0x800000000) != 0
    }

    #[inline]
    pub const fn dim(self) -> TexDim {
        TexDim::from_u8(((self.0 >> 28) & 0x7) as u8)
    }

    #[inline]
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 31) & 0xf) as i32
    }

    #[inline]
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }
}

/// Maxwell `InstTld4s` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTld4s(pub u64);

impl InstTld4s {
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
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn tex_comp(self) -> TexComp {
        TexComp::from_u8(((self.0 >> 52) & 0x3) as u8)
    }

    #[inline]
    pub const fn aoffi(self) -> bool {
        (self.0 & 0x8000000000000) != 0
    }

    #[inline]
    pub const fn dc(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn dest2(self) -> i32 {
        ((self.0 >> 28) & 0xff) as i32
    }
}

/// Maxwell `InstTmml` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTmml(pub u64);

impl InstTmml {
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
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn ndv(self) -> bool {
        (self.0 & 0x800000000) != 0
    }

    #[inline]
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 31) & 0xf) as i32
    }

    #[inline]
    pub const fn dim(self) -> TexDim {
        TexDim::from_u8(((self.0 >> 28) & 0x7) as u8)
    }
}

/// Maxwell `InstTmmlB` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTmmlB(pub u64);

impl InstTmmlB {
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
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn ndv(self) -> bool {
        (self.0 & 0x800000000) != 0
    }

    #[inline]
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 31) & 0xf) as i32
    }

    #[inline]
    pub const fn dim(self) -> TexDim {
        TexDim::from_u8(((self.0 >> 28) & 0x7) as u8)
    }
}

/// Maxwell `InstTxa` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTxa(pub u64);

impl InstTxa {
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
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn ndv(self) -> bool {
        (self.0 & 0x800000000) != 0
    }

    #[inline]
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 31) & 0xf) as i32
    }
}

/// Maxwell `InstTxd` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTxd(pub u64);

impl InstTxd {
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
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 51) & 0x7) as i32
    }

    #[inline]
    pub const fn lc(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn toff(self) -> bool {
        (self.0 & 0x800000000) != 0
    }

    #[inline]
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 31) & 0xf) as i32
    }

    #[inline]
    pub const fn dim(self) -> TexDim {
        TexDim::from_u8(((self.0 >> 28) & 0x7) as u8)
    }
}

/// Maxwell `InstTxdB` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTxdB(pub u64);

impl InstTxdB {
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
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 51) & 0x7) as i32
    }

    #[inline]
    pub const fn lc(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }

    #[inline]
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn toff(self) -> bool {
        (self.0 & 0x800000000) != 0
    }

    #[inline]
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 31) & 0xf) as i32
    }

    #[inline]
    pub const fn dim(self) -> TexDim {
        TexDim::from_u8(((self.0 >> 28) & 0x7) as u8)
    }
}

/// Maxwell `InstTxq` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTxq(pub u64);

impl InstTxq {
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
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn tid_b(self) -> i32 {
        ((self.0 >> 36) & 0x1fff) as i32
    }

    #[inline]
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 31) & 0xf) as i32
    }

    #[inline]
    pub const fn tex_query(self) -> TexQuery {
        TexQuery::from_u8(((self.0 >> 22) & 0x3f) as u8)
    }
}

/// Maxwell `InstTxqB` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstTxqB(pub u64);

impl InstTxqB {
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
    pub const fn nodep(self) -> bool {
        (self.0 & 0x2000000000000) != 0
    }

    #[inline]
    pub const fn w_mask(self) -> i32 {
        ((self.0 >> 31) & 0xf) as i32
    }

    #[inline]
    pub const fn tex_query(self) -> TexQuery {
        TexQuery::from_u8(((self.0 >> 22) & 0x3f) as u8)
    }
}
