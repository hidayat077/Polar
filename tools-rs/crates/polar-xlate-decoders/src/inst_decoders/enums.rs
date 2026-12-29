// SPDX-License-Identifier: MIT
//! Maxwell (SM50/SM53) instruction bitfield enums ported from `Decoders/InstDecoders.cs`.
//!
//! Non-exhaustive / sparse C# enums are represented as lossless `u8` newtypes with
//! named `pub const` variants so reserved or zero bit patterns never lose raw bits or panic.
//! `Ccc` (exhaustive 0..31) and `SReg` are kept as Rust enums for compatibility with the CFG walker.

use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign};

/// Maxwell decoder enum `AlSize` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct AlSize(pub u8);

impl AlSize {
    pub const _32: Self = Self(0);
    pub const _64: Self = Self(1);
    pub const _96: Self = Self(2);
    pub const _128: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `AtomSize` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct AtomSize(pub u8);

impl AtomSize {
    pub const U32: Self = Self(0);
    pub const S32: Self = Self(1);
    pub const U64: Self = Self(2);
    pub const F32_FTZ_RN: Self = Self(3);
    pub const F16X2_FTZ_RN: Self = Self(4);
    pub const S64: Self = Self(5);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `AtomOp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct AtomOp(pub u8);

impl AtomOp {
    pub const ADD: Self = Self(0);
    pub const MIN: Self = Self(1);
    pub const MAX: Self = Self(2);
    pub const INC: Self = Self(3);
    pub const DEC: Self = Self(4);
    pub const AND: Self = Self(5);
    pub const OR: Self = Self(6);
    pub const XOR: Self = Self(7);
    pub const EXCH: Self = Self(8);
    pub const SAFEADD: Self = Self(10);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `AtomsSize` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct AtomsSize(pub u8);

impl AtomsSize {
    pub const U32: Self = Self(0);
    pub const S32: Self = Self(1);
    pub const U64: Self = Self(2);
    pub const S64: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `BarMode` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct BarMode(pub u8);

impl BarMode {
    pub const BAR: Self = Self(0);
    pub const RESULT: Self = Self(1);
    pub const WARP: Self = Self(2);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `BarOp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct BarOp(pub u8);

impl BarOp {
    pub const SYNC: Self = Self(0);
    pub const ARV: Self = Self(1);
    pub const RED: Self = Self(2);
    pub const SCAN: Self = Self(3);
    pub const SYNC_ALL: Self = Self(4);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `BarRedOp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct BarRedOp(pub u8);

impl BarRedOp {
    pub const POPC: Self = Self(0);
    pub const AND: Self = Self(1);
    pub const OR: Self = Self(2);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `Bpt` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Bpt(pub u8);

impl Bpt {
    pub const DRAIN_ILLEGAL: Self = Self(0);
    pub const CAL: Self = Self(1);
    pub const PAUSE: Self = Self(2);
    pub const TRAP: Self = Self(3);
    pub const INT: Self = Self(4);
    pub const DRAIN: Self = Self(5);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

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

/// Maxwell decoder enum `CacheType` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct CacheType(pub u8);

impl CacheType {
    pub const U: Self = Self(1);
    pub const C: Self = Self(2);
    pub const I: Self = Self(3);
    pub const CRS: Self = Self(4);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `CctlOp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct CctlOp(pub u8);

impl CctlOp {
    pub const PF1: Self = Self(1);
    pub const PF1_5: Self = Self(2);
    pub const PF2: Self = Self(3);
    pub const WB: Self = Self(4);
    pub const IV: Self = Self(5);
    pub const IVALL: Self = Self(6);
    pub const RS: Self = Self(7);
    pub const RSLB: Self = Self(9);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `CctltOp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct CctltOp(pub u8);

impl CctltOp {
    pub const IVTH: Self = Self(1);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `BoolOp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct BoolOp(pub u8);

impl BoolOp {
    pub const AND: Self = Self(0);
    pub const OR: Self = Self(1);
    pub const XOR: Self = Self(2);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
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

/// Maxwell decoder enum `RoundMode` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct RoundMode(pub u8);

impl RoundMode {
    pub const RN: Self = Self(0);
    pub const RM: Self = Self(1);
    pub const RP: Self = Self(2);
    pub const RZ: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `FComp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct FComp(pub u8);

impl FComp {
    pub const F: Self = Self(0);
    pub const LT: Self = Self(1);
    pub const EQ: Self = Self(2);
    pub const LE: Self = Self(3);
    pub const GT: Self = Self(4);
    pub const NE: Self = Self(5);
    pub const GE: Self = Self(6);
    pub const NUM: Self = Self(7);
    pub const NAN: Self = Self(8);
    pub const LTU: Self = Self(9);
    pub const EQU: Self = Self(10);
    pub const LEU: Self = Self(11);
    pub const GTU: Self = Self(12);
    pub const NEU: Self = Self(13);
    pub const GEU: Self = Self(14);
    pub const T: Self = Self(15);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `IntegerRound` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct IntegerRound(pub u8);

impl IntegerRound {
    pub const PASS: Self = Self(1);
    pub const ROUND: Self = Self(4);
    pub const FLOOR: Self = Self(5);
    pub const CEIL: Self = Self(6);
    pub const TRUNC: Self = Self(7);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `IDstFmt` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct IDstFmt(pub u8);

impl IDstFmt {
    pub const U16: Self = Self(1);
    pub const U32: Self = Self(2);
    pub const U64: Self = Self(3);
    pub const S16: Self = Self(5);
    pub const S32: Self = Self(6);
    pub const S64: Self = Self(7);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `ISrcFmt` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ISrcFmt(pub u8);

impl ISrcFmt {
    pub const U8: Self = Self(0);
    pub const U16: Self = Self(1);
    pub const U32: Self = Self(2);
    pub const U64: Self = Self(3);
    pub const S8: Self = Self(4);
    pub const S16: Self = Self(5);
    pub const S32: Self = Self(6);
    pub const S64: Self = Self(7);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `ISrcDstFmt` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ISrcDstFmt(pub u8);

impl ISrcDstFmt {
    pub const U8: Self = Self(0);
    pub const U16: Self = Self(1);
    pub const U32: Self = Self(2);
    pub const S8: Self = Self(4);
    pub const S16: Self = Self(5);
    pub const S32: Self = Self(6);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `RoundMode2` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct RoundMode2(pub u8);

impl RoundMode2 {
    pub const ROUND: Self = Self(0);
    pub const FLOOR: Self = Self(1);
    pub const CEIL: Self = Self(2);
    pub const TRUNC: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `ChkModeF` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ChkModeF(pub u8);

impl ChkModeF {
    pub const DIVIDE: Self = Self(0);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `Fmz` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Fmz(pub u8);

impl Fmz {
    pub const FTZ: Self = Self(1);
    pub const FMZ: Self = Self(2);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `MultiplyScale` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct MultiplyScale(pub u8);

impl MultiplyScale {
    pub const NO_SCALE: Self = Self(0);
    pub const D2: Self = Self(1);
    pub const D4: Self = Self(2);
    pub const D8: Self = Self(3);
    pub const M8: Self = Self(4);
    pub const M4: Self = Self(5);
    pub const M2: Self = Self(6);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `OFmt` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct OFmt(pub u8);

impl OFmt {
    pub const F16: Self = Self(0);
    pub const F32: Self = Self(1);
    pub const MRG_H0: Self = Self(2);
    pub const MRG_H1: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `HalfSwizzle` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct HalfSwizzle(pub u8);

impl HalfSwizzle {
    pub const F16: Self = Self(0);
    pub const F32: Self = Self(1);
    pub const H0_H0: Self = Self(2);
    pub const H1_H1: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `ByteSel` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ByteSel(pub u8);

impl ByteSel {
    pub const B0: Self = Self(0);
    pub const B1: Self = Self(1);
    pub const B2: Self = Self(2);
    pub const B3: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `DstFmt` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct DstFmt(pub u8);

impl DstFmt {
    pub const F16: Self = Self(1);
    pub const F32: Self = Self(2);
    pub const F64: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `AvgMode` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct AvgMode(pub u8);

impl AvgMode {
    pub const NO_NEG: Self = Self(0);
    pub const NEG_B: Self = Self(1);
    pub const NEG_A: Self = Self(2);
    pub const PLUS_ONE: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `Lrs` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Lrs(pub u8);

impl Lrs {
    pub const NONE: Self = Self(0);
    pub const RIGHT_SHIFT: Self = Self(1);
    pub const LEFT_SHIFT: Self = Self(2);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `HalfSelect` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct HalfSelect(pub u8);

impl HalfSelect {
    pub const B32: Self = Self(0);
    pub const H0: Self = Self(1);
    pub const H1: Self = Self(2);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `IComp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct IComp(pub u8);

impl IComp {
    pub const F: Self = Self(0);
    pub const LT: Self = Self(1);
    pub const EQ: Self = Self(2);
    pub const LE: Self = Self(3);
    pub const GT: Self = Self(4);
    pub const NE: Self = Self(5);
    pub const GE: Self = Self(6);
    pub const T: Self = Self(7);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `XMode` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct XMode(pub u8);

impl XMode {
    pub const XLO: Self = Self(1);
    pub const XMED: Self = Self(2);
    pub const XHI: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `IpaOp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct IpaOp(pub u8);

impl IpaOp {
    pub const PASS: Self = Self(0);
    pub const MULTIPLY: Self = Self(1);
    pub const CONSTANT: Self = Self(2);
    pub const SC: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `IBase` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct IBase(pub u8);

impl IBase {
    pub const PATCH: Self = Self(1);
    pub const PRIM: Self = Self(2);
    pub const ATTR: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `CacheOpLd` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct CacheOpLd(pub u8);

impl CacheOpLd {
    pub const CA: Self = Self(0);
    pub const CG: Self = Self(1);
    pub const CI: Self = Self(2);
    pub const CV: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `CacheOpSt` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct CacheOpSt(pub u8);

impl CacheOpSt {
    pub const WB: Self = Self(0);
    pub const CG: Self = Self(1);
    pub const CI: Self = Self(2);
    pub const WT: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `LsSize` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct LsSize(pub u8);

impl LsSize {
    pub const U8: Self = Self(0);
    pub const S8: Self = Self(1);
    pub const U16: Self = Self(2);
    pub const S16: Self = Self(3);
    pub const B32: Self = Self(4);
    pub const B64: Self = Self(5);
    pub const B128: Self = Self(6);
    pub const UB128: Self = Self(7);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `LsSize2` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct LsSize2(pub u8);

impl LsSize2 {
    pub const U8: Self = Self(0);
    pub const S8: Self = Self(1);
    pub const U16: Self = Self(2);
    pub const S16: Self = Self(3);
    pub const B32: Self = Self(4);
    pub const B64: Self = Self(5);
    pub const B128: Self = Self(6);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `AddressMode` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct AddressMode(pub u8);

impl AddressMode {
    pub const IL: Self = Self(1);
    pub const IS: Self = Self(2);
    pub const ISL: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `CacheOp2` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct CacheOp2(pub u8);

impl CacheOp2 {
    pub const LU: Self = Self(1);
    pub const CI: Self = Self(2);
    pub const CV: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `PredicateOp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct PredicateOp(pub u8);

impl PredicateOp {
    pub const F: Self = Self(0);
    pub const T: Self = Self(1);
    pub const Z: Self = Self(2);
    pub const NZ: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `LogicOp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct LogicOp(pub u8);

impl LogicOp {
    pub const AND: Self = Self(0);
    pub const OR: Self = Self(1);
    pub const XOR: Self = Self(2);
    pub const PASS_B: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `Membar` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Membar(pub u8);

impl Membar {
    pub const CTA: Self = Self(0);
    pub const GL: Self = Self(1);
    pub const SYS: Self = Self(2);
    pub const VC: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `Ivall` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Ivall(pub u8);

impl Ivall {
    pub const IVALLD: Self = Self(1);
    pub const IVALLT: Self = Self(2);
    pub const IVALLTD: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `MufuOp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct MufuOp(pub u8);

impl MufuOp {
    pub const COS: Self = Self(0);
    pub const SIN: Self = Self(1);
    pub const EX2: Self = Self(2);
    pub const LG2: Self = Self(3);
    pub const RCP: Self = Self(4);
    pub const RSQ: Self = Self(5);
    pub const RCP64H: Self = Self(6);
    pub const RSQ64H: Self = Self(7);
    pub const SQRT: Self = Self(8);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `OutType` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct OutType(pub u8);

impl OutType {
    pub const EMIT: Self = Self(1);
    pub const CUT: Self = Self(2);
    pub const EMIT_THEN_CUT: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `PixMode` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct PixMode(pub u8);

impl PixMode {
    pub const COVMASK: Self = Self(1);
    pub const COVERED: Self = Self(2);
    pub const OFFSET: Self = Self(3);
    pub const CENTROID_OFFSET: Self = Self(4);
    pub const MY_INDEX: Self = Self(5);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `PMode` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct PMode(pub u8);

impl PMode {
    pub const F4E: Self = Self(1);
    pub const B4E: Self = Self(2);
    pub const RC8: Self = Self(3);
    pub const ECL: Self = Self(4);
    pub const ECR: Self = Self(5);
    pub const RC16: Self = Self(6);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `RedOp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct RedOp(pub u8);

impl RedOp {
    pub const ADD: Self = Self(0);
    pub const MIN: Self = Self(1);
    pub const MAX: Self = Self(2);
    pub const INC: Self = Self(3);
    pub const DEC: Self = Self(4);
    pub const AND: Self = Self(5);
    pub const OR: Self = Self(6);
    pub const XOR: Self = Self(7);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `XModeShf` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct XModeShf(pub u8);

impl XModeShf {
    pub const HI: Self = Self(1);
    pub const X: Self = Self(2);
    pub const XHI: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `MaxShift` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct MaxShift(pub u8);

impl MaxShift {
    pub const U64: Self = Self(2);
    pub const S64: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `ShflMode` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ShflMode(pub u8);

impl ShflMode {
    pub const IDX: Self = Self(0);
    pub const UP: Self = Self(1);
    pub const DOWN: Self = Self(2);
    pub const BFLY: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `Clamp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Clamp(pub u8);

impl Clamp {
    pub const IGN: Self = Self(0);
    pub const TRAP: Self = Self(2);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `SuatomSize` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SuatomSize(pub u8);

impl SuatomSize {
    pub const U32: Self = Self(0);
    pub const S32: Self = Self(1);
    pub const U64: Self = Self(2);
    pub const F32_FTZ_RN: Self = Self(3);
    pub const F16X2_FTZ_RN: Self = Self(4);
    pub const S64: Self = Self(5);
    pub const SD32: Self = Self(6);
    pub const SD64: Self = Self(7);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `SuDim` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SuDim(pub u8);

impl SuDim {
    pub const _1D: Self = Self(0);
    pub const _1D_BUFFER: Self = Self(1);
    pub const _1D_ARRAY: Self = Self(2);
    pub const _2D: Self = Self(3);
    pub const _2D_ARRAY: Self = Self(4);
    pub const _3D: Self = Self(5);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `SuatomOp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SuatomOp(pub u8);

impl SuatomOp {
    pub const ADD: Self = Self(0);
    pub const MIN: Self = Self(1);
    pub const MAX: Self = Self(2);
    pub const INC: Self = Self(3);
    pub const DEC: Self = Self(4);
    pub const AND: Self = Self(5);
    pub const OR: Self = Self(6);
    pub const XOR: Self = Self(7);
    pub const EXCH: Self = Self(8);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `SuSize` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SuSize(pub u8);

impl SuSize {
    pub const U8: Self = Self(0);
    pub const S8: Self = Self(1);
    pub const U16: Self = Self(2);
    pub const S16: Self = Self(3);
    pub const B32: Self = Self(4);
    pub const B64: Self = Self(5);
    pub const B128: Self = Self(6);
    pub const UB128: Self = Self(7);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `SuRgba` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SuRgba(pub u8);

impl SuRgba {
    pub const R: Self = Self(1);
    pub const G: Self = Self(2);
    pub const RG: Self = Self(3);
    pub const B: Self = Self(4);
    pub const RB: Self = Self(5);
    pub const GB: Self = Self(6);
    pub const RGB: Self = Self(7);
    pub const A: Self = Self(8);
    pub const RA: Self = Self(9);
    pub const GA: Self = Self(10);
    pub const RGA: Self = Self(11);
    pub const BA: Self = Self(12);
    pub const RBA: Self = Self(13);
    pub const GBA: Self = Self(14);
    pub const RGBA: Self = Self(15);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }
}

impl BitOr for SuRgba {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for SuRgba {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for SuRgba {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for SuRgba {
    #[inline]
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

/// Maxwell decoder enum `Lod` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Lod(pub u8);

impl Lod {
    pub const LZ: Self = Self(1);
    pub const LB: Self = Self(2);
    pub const LL: Self = Self(3);
    pub const LBA: Self = Self(6);
    pub const LLA: Self = Self(7);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `TexDim` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct TexDim(pub u8);

impl TexDim {
    pub const _1D: Self = Self(0);
    pub const ARRAY1D: Self = Self(1);
    pub const _2D: Self = Self(2);
    pub const ARRAY2D: Self = Self(3);
    pub const _3D: Self = Self(4);
    pub const ARRAY3D: Self = Self(5);
    pub const CUBE: Self = Self(6);
    pub const ARRAY_CUBE: Self = Self(7);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `TexsTarget` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct TexsTarget(pub u8);

impl TexsTarget {
    pub const TEXTURE1_D_LOD_ZERO: Self = Self(0);
    pub const TEXTURE2_D: Self = Self(1);
    pub const TEXTURE2_D_LOD_ZERO: Self = Self(2);
    pub const TEXTURE2_D_LOD_LEVEL: Self = Self(3);
    pub const TEXTURE2_D_DEPTH_COMPARE: Self = Self(4);
    pub const TEXTURE2_D_LOD_LEVEL_DEPTH_COMPARE: Self = Self(5);
    pub const TEXTURE2_D_LOD_ZERO_DEPTH_COMPARE: Self = Self(6);
    pub const TEXTURE2_D_ARRAY: Self = Self(7);
    pub const TEXTURE2_D_ARRAY_LOD_ZERO: Self = Self(8);
    pub const TEXTURE2_D_ARRAY_LOD_ZERO_DEPTH_COMPARE: Self = Self(9);
    pub const TEXTURE3_D: Self = Self(10);
    pub const TEXTURE3_D_LOD_ZERO: Self = Self(11);
    pub const TEXTURE_CUBE: Self = Self(12);
    pub const TEXTURE_CUBE_LOD_LEVEL: Self = Self(13);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `TldsTarget` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct TldsTarget(pub u8);

impl TldsTarget {
    pub const TEXTURE1_D_LOD_ZERO: Self = Self(0);
    pub const TEXTURE1_D_LOD_LEVEL: Self = Self(1);
    pub const TEXTURE2_D_LOD_ZERO: Self = Self(2);
    pub const TEXTURE2_D_LOD_ZERO_OFFSET: Self = Self(4);
    pub const TEXTURE2_D_LOD_LEVEL: Self = Self(5);
    pub const TEXTURE2_D_LOD_ZERO_MULTISAMPLE: Self = Self(6);
    pub const TEXTURE3_D_LOD_ZERO: Self = Self(7);
    pub const TEXTURE2_D_ARRAY_LOD_ZERO: Self = Self(8);
    pub const TEXTURE2_D_LOD_LEVEL_OFFSET: Self = Self(12);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `TexComp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct TexComp(pub u8);

impl TexComp {
    pub const R: Self = Self(0);
    pub const G: Self = Self(1);
    pub const B: Self = Self(2);
    pub const A: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `TexOffset` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct TexOffset(pub u8);

impl TexOffset {
    pub const NONE: Self = Self(0);
    pub const AOFFI: Self = Self(1);
    pub const PTP: Self = Self(2);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `TexQuery` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct TexQuery(pub u8);

impl TexQuery {
    pub const TEX_HEADER_DIMENSION: Self = Self(1);
    pub const TEX_HEADER_TEXTURE_TYPE: Self = Self(2);
    pub const TEX_HEADER_SAMPLER_POS: Self = Self(5);
    pub const TEX_SAMPLER_FILTER: Self = Self(16);
    pub const TEX_SAMPLER_LOD: Self = Self(18);
    pub const TEX_SAMPLER_WRAP: Self = Self(20);
    pub const TEX_SAMPLER_BORDER_COLOR: Self = Self(22);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `VectorSelect` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct VectorSelect(pub u8);

impl VectorSelect {
    pub const U8_B0: Self = Self(0);
    pub const U8_B1: Self = Self(1);
    pub const U8_B2: Self = Self(2);
    pub const U8_B3: Self = Self(3);
    pub const U16_H0: Self = Self(4);
    pub const U16_H1: Self = Self(5);
    pub const U32: Self = Self(6);
    pub const S8_B0: Self = Self(8);
    pub const S8_B1: Self = Self(9);
    pub const S8_B2: Self = Self(10);
    pub const S8_B3: Self = Self(11);
    pub const S16_H0: Self = Self(12);
    pub const S16_H1: Self = Self(13);
    pub const S32: Self = Self(14);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }
}

impl BitOr for VectorSelect {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for VectorSelect {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for VectorSelect {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for VectorSelect {
    #[inline]
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

/// Maxwell decoder enum `VideoOp` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct VideoOp(pub u8);

impl VideoOp {
    pub const MRG16H: Self = Self(0);
    pub const MRG16L: Self = Self(1);
    pub const MRG8B0: Self = Self(2);
    pub const MRG8B2: Self = Self(3);
    pub const ACC: Self = Self(4);
    pub const MIN: Self = Self(5);
    pub const MAX: Self = Self(6);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `VideoRed` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct VideoRed(pub u8);

impl VideoRed {
    pub const ACC: Self = Self(1);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `LaneMask4` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct LaneMask4(pub u8);

impl LaneMask4 {
    pub const Z: Self = Self(1);
    pub const W: Self = Self(2);
    pub const ZW: Self = Self(3);
    pub const X: Self = Self(4);
    pub const XZ: Self = Self(5);
    pub const XW: Self = Self(6);
    pub const XZW: Self = Self(7);
    pub const Y: Self = Self(8);
    pub const YZ: Self = Self(9);
    pub const YW: Self = Self(10);
    pub const YZW: Self = Self(11);
    pub const XY: Self = Self(12);
    pub const XYZ: Self = Self(13);
    pub const XYW: Self = Self(14);
    pub const XYZW: Self = Self(15);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }
}

impl BitOr for LaneMask4 {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for LaneMask4 {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for LaneMask4 {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for LaneMask4 {
    #[inline]
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

/// Maxwell decoder enum `ASelect4` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ASelect4(pub u8);

impl ASelect4 {
    pub const _0000: Self = Self(0);
    pub const _1111: Self = Self(1);
    pub const _2222: Self = Self(2);
    pub const _3333: Self = Self(3);
    pub const _3210: Self = Self(4);
    pub const _5432: Self = Self(6);
    pub const _6543: Self = Self(7);
    pub const _3201: Self = Self(8);
    pub const _3012: Self = Self(9);
    pub const _0213: Self = Self(10);
    pub const _3120: Self = Self(11);
    pub const _1230: Self = Self(12);
    pub const _2310: Self = Self(13);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `BSelect4` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct BSelect4(pub u8);

impl BSelect4 {
    pub const _4444: Self = Self(0);
    pub const _5555: Self = Self(1);
    pub const _6666: Self = Self(2);
    pub const _7777: Self = Self(3);
    pub const _7654: Self = Self(4);
    pub const _5432: Self = Self(6);
    pub const _4321: Self = Self(7);
    pub const _4567: Self = Self(8);
    pub const _6745: Self = Self(9);
    pub const _5476: Self = Self(10);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `VideoScale` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct VideoScale(pub u8);

impl VideoScale {
    pub const SHR7: Self = Self(1);
    pub const SHR15: Self = Self(2);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `VoteMode` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct VoteMode(pub u8);

impl VoteMode {
    pub const ALL: Self = Self(0);
    pub const ANY: Self = Self(1);
    pub const EQ: Self = Self(2);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `XmadCop` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct XmadCop(pub u8);

impl XmadCop {
    pub const CFULL: Self = Self(0);
    pub const CLO: Self = Self(1);
    pub const CHI: Self = Self(2);
    pub const CSFU: Self = Self(3);
    pub const CBCC: Self = Self(4);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `XmadCop2` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct XmadCop2(pub u8);

impl XmadCop2 {
    pub const CFULL: Self = Self(0);
    pub const CLO: Self = Self(1);
    pub const CHI: Self = Self(2);
    pub const CSFU: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `ImadspASelect` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ImadspASelect(pub u8);

impl ImadspASelect {
    pub const U32: Self = Self(0);
    pub const S32: Self = Self(1);
    pub const U24: Self = Self(2);
    pub const S24: Self = Self(3);
    pub const U16H0: Self = Self(4);
    pub const S16H0: Self = Self(5);
    pub const U16H1: Self = Self(6);
    pub const S16H1: Self = Self(7);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Maxwell decoder enum `ImadspBSelect` (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ImadspBSelect(pub u8);

impl ImadspBSelect {
    pub const U24: Self = Self(0);
    pub const S24: Self = Self(1);
    pub const U16H0: Self = Self(2);
    pub const S16H0: Self = Self(3);

    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}
