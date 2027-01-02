// SPDX-License-Identifier: MIT
//! Maxwell Attribute, Geometry Output, Special Register, and Misc instruction decoders (WU-7.2.2c).

use super::enums::{AlSize, BarMode, Ccc, IBase, IpaOp, OutType, PixMode, SReg};

/// Maxwell `InstAl2p` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstAl2p(pub u64);

impl InstAl2p {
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
    pub const fn al_size(self) -> AlSize {
        AlSize::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn aio(self) -> bool {
        (self.0 & 0x100000000) != 0
    }

    #[inline]
    pub const fn imm11(self) -> i32 {
        ((self.0 >> 20) & 0x7ff) as i32
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 44) & 0x7) as i32
    }
}

/// Maxwell `InstAld` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstAld(pub u64);

impl InstAld {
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
    pub const fn imm11(self) -> i32 {
        ((self.0 >> 20) & 0x7ff) as i32
    }

    #[inline]
    pub const fn p(self) -> bool {
        (self.0 & 0x80000000) != 0
    }

    #[inline]
    pub const fn o(self) -> bool {
        (self.0 & 0x100000000) != 0
    }

    #[inline]
    pub const fn al_size(self) -> AlSize {
        AlSize::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn phys(self) -> bool {
        !self.p()
            && self.imm11() == 0
            && self.src_a() != polar_xlate_ir::register_consts::REGISTER_ZERO_INDEX
    }
}

/// Maxwell `InstAst` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstAst(pub u64);

impl InstAst {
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
    pub const fn imm11(self) -> i32 {
        ((self.0 >> 20) & 0x7ff) as i32
    }

    #[inline]
    pub const fn p(self) -> bool {
        (self.0 & 0x80000000) != 0
    }

    #[inline]
    pub const fn al_size(self) -> AlSize {
        AlSize::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn phys(self) -> bool {
        !self.p()
            && self.imm11() == 0
            && self.src_a() != polar_xlate_ir::register_consts::REGISTER_ZERO_INDEX
    }
}

/// Maxwell `InstB2r` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstB2r(pub u64);

impl InstB2r {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 45) & 0x7) as i32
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
    pub const fn mode(self) -> BarMode {
        BarMode::from_u8(((self.0 >> 32) & 0x3) as u8)
    }
}

/// Maxwell `InstGetcrsptr` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstGetcrsptr(pub u64);

impl InstGetcrsptr {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }
}

/// Maxwell `InstGetlmembase` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstGetlmembase(pub u64);

impl InstGetlmembase {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }
}

/// Maxwell `InstIde` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIde(pub u64);

impl InstIde {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn imm16(self) -> i32 {
        ((self.0 >> 20) & 0xffff) as i32
    }

    #[inline]
    pub const fn di(self) -> bool {
        (self.0 & 0x20) != 0
    }
}

/// Maxwell `InstIpa` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIpa(pub u64);

impl InstIpa {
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
    pub const fn ipa_op(self) -> IpaOp {
        IpaOp::from_u8(((self.0 >> 54) & 0x3) as u8)
    }

    #[inline]
    pub const fn msi(self) -> i32 {
        ((self.0 >> 52) & 0x3) as i32
    }

    #[inline]
    pub const fn sat(self) -> bool {
        (self.0 & 0x8000000000000) != 0
    }

    #[inline]
    pub const fn idx(self) -> bool {
        (self.0 & 0x4000000000) != 0
    }

    #[inline]
    pub const fn imm10(self) -> i32 {
        ((self.0 >> 28) & 0x3ff) as i32
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 47) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x4000000000000) != 0
    }
}

/// Maxwell `InstIsberd` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIsberd(pub u64);

impl InstIsberd {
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
    pub const fn al_size(self) -> AlSize {
        AlSize::from_u8(((self.0 >> 47) & 0x3) as u8)
    }

    #[inline]
    pub const fn i_base(self) -> IBase {
        IBase::from_u8(((self.0 >> 33) & 0x3) as u8)
    }

    #[inline]
    pub const fn o(self) -> bool {
        (self.0 & 0x100000000) != 0
    }

    #[inline]
    pub const fn p(self) -> bool {
        (self.0 & 0x80000000) != 0
    }
}

/// Maxwell `InstLepc` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLepc(pub u64);

impl InstLepc {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Maxwell `InstNop` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstNop(pub u64);

impl InstNop {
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
    pub const fn imm16(self) -> i32 {
        ((self.0 >> 20) & 0xffff) as i32
    }

    #[inline]
    pub const fn trig(self) -> bool {
        (self.0 & 0x2000) != 0
    }

    #[inline]
    pub const fn ccc(self) -> Ccc {
        Ccc::from_u8(((self.0 >> 8) & 0x1f) as u8)
    }
}

/// Maxwell `InstOutR` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstOutR(pub u64);

impl InstOutR {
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
    pub const fn out_type(self) -> OutType {
        OutType::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstOutI` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstOutI(pub u64);

impl InstOutI {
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
    pub const fn out_type(self) -> OutType {
        OutType::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstOutC` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstOutC(pub u64);

impl InstOutC {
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
    pub const fn out_type(self) -> OutType {
        OutType::from_u8(((self.0 >> 39) & 0x3) as u8)
    }
}

/// Maxwell `InstPixld` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPixld(pub u64);

impl InstPixld {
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
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 45) & 0x7) as i32
    }

    #[inline]
    pub const fn pix_mode(self) -> PixMode {
        PixMode::from_u8(((self.0 >> 31) & 0x7) as u8)
    }

    #[inline]
    pub const fn imm8(self) -> i32 {
        ((self.0 >> 20) & 0xff) as i32
    }
}

/// Maxwell `InstR2b` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstR2b(pub u64);

impl InstR2b {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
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
    pub const fn mode(self) -> BarMode {
        BarMode::from_u8(((self.0 >> 32) & 0x3) as u8)
    }

    #[inline]
    pub const fn name(self) -> i32 {
        ((self.0 >> 28) & 0xf) as i32
    }
}

/// Maxwell `InstRam` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstRam(pub u64);

impl InstRam {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Maxwell `InstRtt` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstRtt(pub u64);

impl InstRtt {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Maxwell `InstS2r` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstS2r(pub u64);

impl InstS2r {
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

/// Maxwell `InstSam` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSam(pub u64);

impl InstSam {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Maxwell `InstSetcrsptr` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSetcrsptr(pub u64);

impl InstSetcrsptr {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }
}

/// Maxwell `InstSetlmembase` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSetlmembase(pub u64);

impl InstSetlmembase {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }
}
