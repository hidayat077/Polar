// SPDX-License-Identifier: MIT
//! Register re-exports and core Maxwell bitfield decoders required by the CFG walker.
//!
//! Full Maxwell instruction bitfield views (`InstDecoders.cs`) are expanded in WU-7.2.2a/b/c
//! and re-export these core types cleanly.

pub use polar_xlate_ir::{register_consts, Register, RegisterType};

/// Maxwell condition-code check (`Ccc` in `InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Ccc {
    F = 0,
    Lt = 1,
    Eq = 2,
    Le = 3,
    Gt = 4,
    Ne = 5,
    Ge = 6,
    Num = 7,
    Nan = 8,
    Ltu = 9,
    Equ = 10,
    Leu = 11,
    Gtu = 12,
    Neu = 13,
    Geu = 14,
    T = 15,
    Off = 16,
    Lo = 17,
    Sff = 18,
    Ls = 19,
    Hi = 20,
    Sft = 21,
    Hs = 22,
    Oft = 23,
    CsmTa = 24,
    CsmTr = 25,
    CsmMx = 26,
    FcsmTa = 27,
    FcsmTr = 28,
    FcsmMx = 29,
    Rle = 30,
    Rgt = 31,
}

impl Ccc {
    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        match raw & 0x1f {
            0 => Self::F,
            1 => Self::Lt,
            2 => Self::Eq,
            3 => Self::Le,
            4 => Self::Gt,
            5 => Self::Ne,
            6 => Self::Ge,
            7 => Self::Num,
            8 => Self::Nan,
            9 => Self::Ltu,
            10 => Self::Equ,
            11 => Self::Leu,
            12 => Self::Gtu,
            13 => Self::Neu,
            14 => Self::Geu,
            15 => Self::T,
            16 => Self::Off,
            17 => Self::Lo,
            18 => Self::Sff,
            19 => Self::Ls,
            20 => Self::Hi,
            21 => Self::Sft,
            22 => Self::Hs,
            23 => Self::Oft,
            24 => Self::CsmTa,
            25 => Self::CsmTr,
            26 => Self::CsmMx,
            27 => Self::FcsmTa,
            28 => Self::FcsmTr,
            29 => Self::FcsmMx,
            30 => Self::Rle,
            _ => Self::Rgt,
        }
    }
}

/// Guest special/system register numbers (`SReg` in `InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum SReg {
    LaneId = 0,
    Clock = 1,
    VirtCfg = 2,
    VirtId = 3,
    Pm0 = 4,
    Pm1 = 5,
    Pm2 = 6,
    Pm3 = 7,
    Pm4 = 8,
    Pm5 = 9,
    Pm6 = 10,
    Pm7 = 11,
    OrderingTicket = 15,
    PrimType = 16,
    InvocationId = 17,
    YDirection = 18,
    ThreadKill = 19,
    ShaderType = 20,
    DirectCbeWriteAddressLow = 21,
    DirectCbeWriteAddressHigh = 22,
    DirectCbeWriteEnabled = 23,
    MachineId0 = 24,
    MachineId1 = 25,
    MachineId2 = 26,
    MachineId3 = 27,
    Affinity = 28,
    InvocationInfo = 29,
    WScaleFactorXY = 30,
    WScaleFactorZ = 31,
    TId = 32,
    TIdX = 33,
    TIdY = 34,
    TIdZ = 35,
    CtaParam = 36,
    CtaIdX = 37,
    CtaIdY = 38,
    CtaIdZ = 39,
    Ntid = 40,
    CirQueueIncrMinusOne = 41,
    Nlatc = 42,
    Swinlo = 48,
    Swinsz = 49,
    Smemsz = 50,
    Smembanks = 51,
    LWinLo = 52,
    LWinSz = 53,
    LMemLoSz = 54,
    LMemHiOff = 55,
    EqMask = 56,
    LtMask = 57,
    LeMask = 58,
    GtMask = 59,
    GeMask = 60,
    RegAlloc = 61,
    CtxAddr = 62,
    GlobalErrorStatus = 64,
    WarpErrorStatus = 66,
    WarpErrorStatusClear = 67,
    PmHi0 = 72,
    PmHi1 = 73,
    PmHi2 = 74,
    PmHi3 = 75,
    PmHi4 = 76,
    PmHi5 = 77,
    PmHi6 = 78,
    PmHi7 = 79,
    ClockLo = 80,
    ClockHi = 81,
    GlobalTimerLo = 82,
    GlobalTimerHi = 83,
    HwTaskId = 96,
    CircularQueueEntryIndex = 97,
    CircularQueueEntryAddressLow = 98,
    CircularQueueEntryAddressHigh = 99,
    VariableRate = 132,
}

impl SReg {
    #[inline]
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::LaneId),
            1 => Some(Self::Clock),
            2 => Some(Self::VirtCfg),
            3 => Some(Self::VirtId),
            4 => Some(Self::Pm0),
            5 => Some(Self::Pm1),
            6 => Some(Self::Pm2),
            7 => Some(Self::Pm3),
            8 => Some(Self::Pm4),
            9 => Some(Self::Pm5),
            10 => Some(Self::Pm6),
            11 => Some(Self::Pm7),
            15 => Some(Self::OrderingTicket),
            16 => Some(Self::PrimType),
            17 => Some(Self::InvocationId),
            18 => Some(Self::YDirection),
            19 => Some(Self::ThreadKill),
            20 => Some(Self::ShaderType),
            21 => Some(Self::DirectCbeWriteAddressLow),
            22 => Some(Self::DirectCbeWriteAddressHigh),
            23 => Some(Self::DirectCbeWriteEnabled),
            24 => Some(Self::MachineId0),
            25 => Some(Self::MachineId1),
            26 => Some(Self::MachineId2),
            27 => Some(Self::MachineId3),
            28 => Some(Self::Affinity),
            29 => Some(Self::InvocationInfo),
            30 => Some(Self::WScaleFactorXY),
            31 => Some(Self::WScaleFactorZ),
            32 => Some(Self::TId),
            33 => Some(Self::TIdX),
            34 => Some(Self::TIdY),
            35 => Some(Self::TIdZ),
            36 => Some(Self::CtaParam),
            37 => Some(Self::CtaIdX),
            38 => Some(Self::CtaIdY),
            39 => Some(Self::CtaIdZ),
            40 => Some(Self::Ntid),
            41 => Some(Self::CirQueueIncrMinusOne),
            42 => Some(Self::Nlatc),
            48 => Some(Self::Swinlo),
            49 => Some(Self::Swinsz),
            50 => Some(Self::Smemsz),
            51 => Some(Self::Smembanks),
            52 => Some(Self::LWinLo),
            53 => Some(Self::LWinSz),
            54 => Some(Self::LMemLoSz),
            55 => Some(Self::LMemHiOff),
            56 => Some(Self::EqMask),
            57 => Some(Self::LtMask),
            58 => Some(Self::LeMask),
            59 => Some(Self::GtMask),
            60 => Some(Self::GeMask),
            61 => Some(Self::RegAlloc),
            62 => Some(Self::CtxAddr),
            64 => Some(Self::GlobalErrorStatus),
            66 => Some(Self::WarpErrorStatus),
            67 => Some(Self::WarpErrorStatusClear),
            72 => Some(Self::PmHi0),
            73 => Some(Self::PmHi1),
            74 => Some(Self::PmHi2),
            75 => Some(Self::PmHi3),
            76 => Some(Self::PmHi4),
            77 => Some(Self::PmHi5),
            78 => Some(Self::PmHi6),
            79 => Some(Self::PmHi7),
            80 => Some(Self::ClockLo),
            81 => Some(Self::ClockHi),
            82 => Some(Self::GlobalTimerLo),
            83 => Some(Self::GlobalTimerHi),
            96 => Some(Self::HwTaskId),
            97 => Some(Self::CircularQueueEntryIndex),
            98 => Some(Self::CircularQueueEntryAddressLow),
            99 => Some(Self::CircularQueueEntryAddressHigh),
            132 => Some(Self::VariableRate),
            _ => None,
        }
    }
}

/// Conditional/predicated Maxwell instruction header (`InstConditional`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstConditional(pub u64);

impl InstConditional {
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

/// Maxwell `SHL` immediate bitfield view used by `FindBrxTargetRange`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstShlI(pub u64);

impl InstShlI {
    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }
}

/// Maxwell `IMNMX` immediate bitfield view used by `FindBrxTargetRange`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstImnmxI(pub u64);

impl InstImnmxI {
    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        (((self.0 >> 37) & 0x80000) | ((self.0 >> 20) & 0x7ffff)) as i32
    }

    #[inline]
    pub const fn signed(self) -> bool {
        (self.0 & 0x1_0000_0000_0000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x400_0000_0000) != 0
    }
}
