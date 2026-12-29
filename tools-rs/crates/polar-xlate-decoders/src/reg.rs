// SPDX-License-Identifier: MIT
//! Register re-exports and core Maxwell bitfield decoders required by the CFG walker.
//!
//! `Ccc`, `SReg`, `InstConditional`, `InstImnmxI`, and `InstShlI` are unified with
//! [`crate::inst_decoders`]. The remaining memory/flow/attribute views (`InstAld`,
//! `InstAst`, `InstIpa`, `InstS2r`, `InstBrx`, `InstLdc`) will unify in WU-7.2.2b/c.

pub use polar_xlate_ir::{register_consts, Register, RegisterType};

pub use crate::inst_decoders::{Ccc, InstConditional, InstImnmxI, InstShlI, SReg};

/// Maxwell `ALD` bitfield view used by attribute usage discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstAld(pub u64);

impl InstAld {
    #[inline]
    pub const fn dest(self) -> i32 {
        (self.0 & 0xff) as i32
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm11(self) -> i32 {
        ((self.0 >> 20) & 0x7ff) as i32
    }

    #[inline]
    pub const fn p(self) -> bool {
        (self.0 & 0x8000_0000) != 0
    }

    #[inline]
    pub const fn o(self) -> bool {
        (self.0 & 0x1_0000_0000) != 0
    }

    #[inline]
    pub const fn al_size(self) -> i32 {
        ((self.0 >> 47) & 0x3) as i32
    }

    #[inline]
    pub const fn phys(self) -> bool {
        !self.p() && self.imm11() == 0 && self.src_a() != register_consts::REGISTER_ZERO_INDEX
    }
}

/// Maxwell `AST` bitfield view used by attribute usage discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstAst(pub u64);

impl InstAst {
    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm11(self) -> i32 {
        ((self.0 >> 20) & 0x7ff) as i32
    }

    #[inline]
    pub const fn p(self) -> bool {
        (self.0 & 0x8000_0000) != 0
    }

    #[inline]
    pub const fn al_size(self) -> i32 {
        ((self.0 >> 47) & 0x3) as i32
    }

    #[inline]
    pub const fn phys(self) -> bool {
        !self.p() && self.imm11() == 0 && self.src_a() != register_consts::REGISTER_ZERO_INDEX
    }
}

/// Maxwell `IPA` bitfield view used by attribute usage discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstIpa(pub u64);

impl InstIpa {
    #[inline]
    pub const fn idx(self) -> bool {
        (self.0 & 0x40_0000_0000) != 0
    }

    #[inline]
    pub const fn imm10(self) -> i32 {
        ((self.0 >> 28) & 0x3ff) as i32
    }
}

/// Maxwell `S2R` bitfield view used by `SetDirectCbeUses`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstS2r(pub u64);

impl InstS2r {
    #[inline]
    pub const fn sreg_raw(self) -> u8 {
        ((self.0 >> 20) & 0xff) as u8
    }

    #[inline]
    pub const fn sreg(self) -> Option<SReg> {
        SReg::from_u8(self.sreg_raw())
    }
}

/// Maxwell `BRX` bitfield view used by `FindBrxTargets`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstBrx(pub u64);

impl InstBrx {
    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }
}

/// Maxwell `LDC` bitfield view used by `FindBrxTargetRange`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLdc(pub u64);

impl InstLdc {
    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn address_mode(self) -> i32 {
        ((self.0 >> 44) & 0x3) as i32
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
