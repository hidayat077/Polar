// SPDX-License-Identifier: MIT
//! Maxwell Control Flow, Warp Shuffle/Vote, and Barrier instruction decoders (WU-7.2.2c).

use super::enums::{BarOp, BarRedOp, Bpt, Ccc, Ivall, Membar, ShflMode, VoteMode};

/// Maxwell `InstBar` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstBar(pub u64);

impl InstBar {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn src_a(self) -> i32 {
        ((self.0 >> 8) & 0xff) as i32
    }

    #[inline]
    pub const fn imm12(self) -> i32 {
        ((self.0 >> 20) & 0xfff) as i32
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
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn bar_op(self) -> BarOp {
        BarOp::from_u8(((self.0 >> 32) & 0x7) as u8)
    }

    #[inline]
    pub const fn bar_red_op(self) -> BarRedOp {
        BarRedOp::from_u8(((self.0 >> 35) & 0x3) as u8)
    }

    #[inline]
    pub const fn a_fix_bar(self) -> bool {
        (self.0 & 0x100000000000) != 0
    }

    #[inline]
    pub const fn b_fix_bar(self) -> bool {
        (self.0 & 0x80000000000) != 0
    }
}

/// Maxwell `InstBpt` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstBpt(pub u64);

impl InstBpt {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn imm20(self) -> i32 {
        ((self.0 >> 20) & 0xfffff) as i32
    }

    #[inline]
    pub const fn bpt(self) -> Bpt {
        Bpt::from_u8(((self.0 >> 6) & 0x7) as u8)
    }
}

/// Maxwell `InstBra` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstBra(pub u64);

impl InstBra {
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

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }

    #[inline]
    pub const fn ca(self) -> bool {
        (self.0 & 0x20) != 0
    }

    #[inline]
    pub const fn lmt(self) -> bool {
        (self.0 & 0x40) != 0
    }

    #[inline]
    pub const fn u(self) -> bool {
        (self.0 & 0x80) != 0
    }
}

/// Maxwell `InstBrk` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstBrk(pub u64);

impl InstBrk {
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

/// Maxwell `InstBrx` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstBrx(pub u64);

impl InstBrx {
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
    pub const fn ccc(self) -> Ccc {
        Ccc::from_u8((self.0 & 0x1f) as u8)
    }

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }

    #[inline]
    pub const fn ca(self) -> bool {
        (self.0 & 0x20) != 0
    }

    #[inline]
    pub const fn lmt(self) -> bool {
        (self.0 & 0x40) != 0
    }
}

/// Maxwell `InstCal` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstCal(pub u64);

impl InstCal {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn ca(self) -> bool {
        (self.0 & 0x20) != 0
    }

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }

    #[inline]
    pub const fn inc(self) -> bool {
        (self.0 & 0x40) != 0
    }
}

/// Maxwell `InstCont` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstCont(pub u64);

impl InstCont {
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

/// Maxwell `InstDepbar` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstDepbar(pub u64);

impl InstDepbar {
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
    pub const fn le(self) -> bool {
        (self.0 & 0x20000000) != 0
    }

    #[inline]
    pub const fn sbid(self) -> i32 {
        ((self.0 >> 26) & 0x7) as i32
    }

    #[inline]
    pub const fn pend_cnt(self) -> i32 {
        ((self.0 >> 20) & 0x3f) as i32
    }

    #[inline]
    pub const fn imm6(self) -> i32 {
        (self.0 & 0x3f) as i32
    }
}

/// Maxwell `InstExit` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstExit(pub u64);

impl InstExit {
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

    #[inline]
    pub const fn keep_ref_cnt(self) -> bool {
        (self.0 & 0x20) != 0
    }
}

/// Maxwell `InstJcal` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstJcal(pub u64);

impl InstJcal {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn imm32(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }

    #[inline]
    pub const fn ca(self) -> bool {
        (self.0 & 0x20) != 0
    }

    #[inline]
    pub const fn inc(self) -> bool {
        (self.0 & 0x40) != 0
    }
}

/// Maxwell `InstJmp` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstJmp(pub u64);

impl InstJmp {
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
    pub const fn ccc(self) -> Ccc {
        Ccc::from_u8((self.0 & 0x1f) as u8)
    }

    #[inline]
    pub const fn ca(self) -> bool {
        (self.0 & 0x20) != 0
    }

    #[inline]
    pub const fn imm32(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }

    #[inline]
    pub const fn lmt(self) -> bool {
        (self.0 & 0x40) != 0
    }

    #[inline]
    pub const fn u(self) -> bool {
        (self.0 & 0x80) != 0
    }
}

/// Maxwell `InstJmx` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstJmx(pub u64);

impl InstJmx {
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
    pub const fn ccc(self) -> Ccc {
        Ccc::from_u8((self.0 & 0x1f) as u8)
    }

    #[inline]
    pub const fn ca(self) -> bool {
        (self.0 & 0x20) != 0
    }

    #[inline]
    pub const fn imm32(self) -> i32 {
        (self.0 >> 20) as u32 as i32
    }

    #[inline]
    pub const fn lmt(self) -> bool {
        (self.0 & 0x40) != 0
    }
}

/// Maxwell `InstKil` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstKil(pub u64);

impl InstKil {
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

/// Maxwell `InstLongjmp` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstLongjmp(pub u64);

impl InstLongjmp {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn ccc(self) -> Ccc {
        Ccc::from_u8((self.0 & 0x1f) as u8)
    }
}

/// Maxwell `InstMembar` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstMembar(pub u64);

impl InstMembar {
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
    pub const fn membar(self) -> Membar {
        Membar::from_u8(((self.0 >> 8) & 0x3) as u8)
    }

    #[inline]
    pub const fn ivall(self) -> Ivall {
        Ivall::from_u8((self.0 & 0x3) as u8)
    }
}

/// Maxwell `InstPbk` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPbk(pub u64);

impl InstPbk {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }

    #[inline]
    pub const fn ca(self) -> bool {
        (self.0 & 0x20) != 0
    }
}

/// Maxwell `InstPcnt` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPcnt(pub u64);

impl InstPcnt {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }

    #[inline]
    pub const fn ca(self) -> bool {
        (self.0 & 0x20) != 0
    }
}

/// Maxwell `InstPexit` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPexit(pub u64);

impl InstPexit {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }
}

/// Maxwell `InstPlongjmp` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPlongjmp(pub u64);

impl InstPlongjmp {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }

    #[inline]
    pub const fn ca(self) -> bool {
        (self.0 & 0x20) != 0
    }
}

/// Maxwell `InstPret` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstPret(pub u64);

impl InstPret {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn ca(self) -> bool {
        (self.0 & 0x20) != 0
    }

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }

    #[inline]
    pub const fn inc(self) -> bool {
        (self.0 & 0x40) != 0
    }
}

/// Maxwell `InstRet` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstRet(pub u64);

impl InstRet {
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

/// Maxwell `InstShfl` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstShfl(pub u64);

impl InstShfl {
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
    pub const fn src_b_imm(self) -> i32 {
        ((self.0 >> 20) & 0x1f) as i32
    }

    #[inline]
    pub const fn src_c_imm(self) -> i32 {
        ((self.0 >> 34) & 0x1fff) as i32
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
    pub const fn shfl_mode(self) -> ShflMode {
        ShflMode::from_u8(((self.0 >> 30) & 0x3) as u8)
    }

    #[inline]
    pub const fn c_fix_shfl(self) -> bool {
        (self.0 & 0x20000000) != 0
    }

    #[inline]
    pub const fn b_fix_shfl(self) -> bool {
        (self.0 & 0x10000000) != 0
    }

    #[inline]
    pub const fn dest_pred(self) -> i32 {
        ((self.0 >> 48) & 0x7) as i32
    }
}

/// Maxwell `InstSsy` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSsy(pub u64);

impl InstSsy {
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn imm24(self) -> i32 {
        ((self.0 >> 20) & 0xffffff) as i32
    }

    #[inline]
    pub const fn ca(self) -> bool {
        (self.0 & 0x20) != 0
    }
}

/// Maxwell `InstSync` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstSync(pub u64);

impl InstSync {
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

/// Maxwell `InstVote` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstVote(pub u64);

impl InstVote {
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
    pub const fn src_pred(self) -> i32 {
        ((self.0 >> 39) & 0x7) as i32
    }

    #[inline]
    pub const fn src_pred_inv(self) -> bool {
        (self.0 & 0x40000000000) != 0
    }

    #[inline]
    pub const fn vote_mode(self) -> VoteMode {
        VoteMode::from_u8(((self.0 >> 48) & 0x3) as u8)
    }

    #[inline]
    pub const fn vp_dest(self) -> i32 {
        ((self.0 >> 45) & 0x7) as i32
    }
}

/// Maxwell `InstVotevtg` 64-bit instruction decoder (`InstDecoders.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstVotevtg(pub u64);

impl InstVotevtg {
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
    pub const fn vote_mode(self) -> VoteMode {
        VoteMode::from_u8(((self.0 >> 48) & 0x3) as u8)
    }

    #[inline]
    pub const fn imm28(self) -> i32 {
        ((self.0 >> 20) & 0xfffffff) as i32
    }
}
