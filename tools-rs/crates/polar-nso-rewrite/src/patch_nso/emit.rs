//! Patch-area code emitters, range-extension hops, exclusive/spin/x18/sysreg/gate/obs stubs,
//! and SDK `VammManager`/`StandardAllocator` observation gate locators.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use polar_core::{nso_syms, PolarError, Result};

use crate::asm::{self, NOP};
use crate::capstone::{Arm64Disasm, Arm64Insn};
use crate::code;
use crate::patch_nso::exclusive::{check_window_branches, window_adrp};
use crate::patch_nso::scan::{hop_holes, rd32, wr32, SiteKind};
use crate::patch_nso::spin::{spin_norm, SpinNodeKind, SpinReg, SpinRegion};
use crate::patch_nso::x18::{has18, pick, regs_in, sp_delta, subst, SelectX18Args};
use crate::patch_nso::RewriteTarget;

pub const REACH: i64 = (1i64 << 27) - 4;

pub const OBS_REGION_ASK: u32 = 22;
pub const OBS_REGION_GOT: u32 = 23;
pub const OBS_REGION_FREE: u32 = 24;
pub const OBS_STDALLOC_INIT: u32 = 25;

/// Fixed key-page slot indices (`KEY_INDEX` in `patch_nso.py`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum KeyKind {
    K18 = 0,
    Ktls = 1,
    Ktlr = 2,
    Kgate = 3,
}

/// One host gate entry written to `<name>.gates.tsv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateEntry {
    pub ret: i64,
    pub kind: String,
    pub arg: u32,
    pub orig: u64,
}

/// Source for `site_slot_copy`: either another thread slot or a literal instruction word writing `x15`.
#[derive(Debug, Clone, Copy)]
pub enum SlotCopySrc {
    Slot(KeyKind),
    Word(u32),
}

/// Patch area assembler supporting single-area, `FAR` (negative `PATCH_OFF`), `TWO` (front + back),
/// and `GAP` (range-extension hops in alignment padding).
pub struct PatchEmitter<'a> {
    pub target: RewriteTarget,
    pub patch_off: i64,
    pub back_off: i64,
    pub key_page_off: i64,
    pub two: bool,
    pub split: Option<usize>,
    pub patch_front: Vec<u8>,
    pub patch_back: Vec<u8>,
    use_back: bool,
    pub fix_count: usize,
    pub gates: Vec<GateEntry>,
    pub stats: BTreeMap<String, usize>,
    holes: Option<Vec<usize>>,
    hops: HashMap<i64, Vec<usize>>,
    orig_text: &'a [u8],
    starts: &'a [usize],
    data_blocks: &'a [(usize, usize)],
}

impl<'a> PatchEmitter<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        target: RewriteTarget,
        patch_off: i64,
        back_off: i64,
        key_page_off: i64,
        two: bool,
        split: Option<usize>,
        orig_text: &'a [u8],
        starts: &'a [usize],
        data_blocks: &'a [(usize, usize)],
    ) -> Self {
        Self {
            target,
            patch_off,
            back_off,
            key_page_off,
            two,
            split,
            patch_front: Vec::new(),
            patch_back: Vec::new(),
            use_back: false,
            fix_count: 0,
            gates: Vec::new(),
            stats: BTreeMap::new(),
            holes: None,
            hops: HashMap::new(),
            orig_text,
            starts,
            data_blocks,
        }
    }

    pub fn stat(&mut self, k: &str) {
        *self.stats.entry(k.to_owned()).or_insert(0) += 1;
    }

    pub fn use_area(&mut self, a: usize) {
        self.use_back = self.two && self.split.is_some_and(|sp| a >= sp);
    }

    #[inline]
    pub fn patch_base(&self) -> i64 {
        if self.use_back {
            self.back_off
        } else {
            self.patch_off
        }
    }

    #[inline]
    pub fn cur_len(&self) -> usize {
        if self.use_back {
            self.patch_back.len()
        } else {
            self.patch_front.len()
        }
    }

    #[inline]
    pub fn here(&self) -> i64 {
        self.patch_base() + self.cur_len() as i64
    }

    pub fn emit(&mut self, w: u32) {
        let buf = if self.use_back {
            &mut self.patch_back
        } else {
            &mut self.patch_front
        };
        buf.extend_from_slice(&w.to_le_bytes());
    }

    pub fn patch_u32_at(&mut self, idx: usize, w: u32) {
        let buf = if self.use_back {
            &mut self.patch_back
        } else {
            &mut self.patch_front
        };
        buf[idx..idx + 4].copy_from_slice(&w.to_le_bytes());
    }

    pub fn emit_key_addr(&mut self, reg: u32, kind: KeyKind) -> Result<()> {
        self.fix_count += 1;
        let pc = self.here();
        self.emit(asm::adrp(reg, pc, self.key_page_off)?);
        self.emit(asm::ldrx(reg, reg, kind as u32));
        Ok(())
    }

    pub fn emit_tp(&mut self, reg: u32) {
        match self.target {
            RewriteTarget::Android => {
                self.emit(asm::mrs_tpidr(reg));
                self.emit(asm::ldrx(reg, reg, 2));
            }
            RewriteTarget::Apple => {
                self.emit(asm::mrs_tpidrro(reg));
            }
        }
    }

    pub fn emit_slot_addr(&mut self, base: u32, key_reg: u32, kind: KeyKind) -> Result<()> {
        self.emit_key_addr(key_reg, kind)?;
        self.emit(asm::addr(base, base, key_reg));
        Ok(())
    }

    pub fn reach_via(&mut self, frm: i64, to: i64, img: &mut [u8]) -> Result<i64> {
        let diff = to - frm;
        if (-REACH - 4..=REACH).contains(&diff) {
            return Ok(to);
        }
        if let Some(existing) = self.hops.get(&to) {
            for &h in existing {
                if (h as i64 - frm).abs() <= REACH {
                    return Ok(h as i64);
                }
            }
        }
        if self.holes.is_none() {
            self.holes = Some(hop_holes(self.orig_text, self.starts, self.data_blocks));
        }
        let lo = (frm.max(to) - REACH).max(0) as usize;
        let hi = (frm.min(to) + REACH).max(0) as usize;
        let holes = self.holes.as_mut().unwrap_or_else(|| unreachable!());
        let i = holes.partition_point(|&x| x < lo);
        if i >= holes.len() || holes[i] > hi {
            return Err(PolarError::InvalidInput(format!(
                "no padding word for a hop from {frm:#x} to {to:#x} (between {lo:#x} and {hi:#x})"
            )));
        }
        let h = holes.remove(i);
        if img.get(h..h + 4) != self.orig_text.get(h..h + 4) {
            return Err(PolarError::InvalidInput(format!(
                "hop {h:#x} was written by something else"
            )));
        }
        wr32(img, h, asm::b(h as i64, to)?);
        self.hops.entry(to).or_default().push(h);
        self.stat("hop");
        Ok(h as i64)
    }

    pub fn bx(&mut self, frm: i64, to: i64, img: &mut [u8]) -> Result<u32> {
        let target = self.reach_via(frm, to, img)?;
        asm::b(frm, target)
    }

    pub fn put_branch(&mut self, at: usize, to: i64, img: &mut [u8]) -> Result<()> {
        let w = self.bx(at as i64, to, img)?;
        wr32(img, at, w);
        Ok(())
    }

    pub fn emit_gate_call(&mut self) -> Result<()> {
        self.emit_tp(30);
        self.emit_slot_addr(30, 29, KeyKind::Kgate)?;
        self.emit(asm::ldrx(30, 30, 0));
        self.emit(asm::ldrx(29, 31, 0));
        Ok(())
    }

    pub fn emit_registered_gate(&mut self, kind: &str, arg: u32, off: u64) -> Result<()> {
        self.emit(asm::stp_pre(29, 30, 31, -16));
        self.emit_gate_call()?;
        self.emit(asm::blr(30));
        let ret = self.here();
        self.emit(asm::ldp_post(29, 30, 31, 16));
        self.gates.push(GateEntry {
            ret,
            kind: kind.to_owned(),
            arg,
            orig: off,
        });
        Ok(())
    }

    pub fn site_plain(
        &mut self,
        ins: &Arm64Insn,
        md: &mut Arm64Disasm,
        img: &mut [u8],
    ) -> Result<i64> {
        let avoid = regs_in(ins, md);
        let picked = pick(&avoid, 2)?;
        let (s, t) = (picked[0], picked[1]);
        let dlt = sp_delta(ins)?;
        let save = if dlt == 0 { -16 } else { -112 };
        if dlt != 0 && dlt < -96 {
            return Err(PolarError::InvalidInput(format!(
                "sp delta {dlt} at {:x}",
                ins.address
            )));
        }
        let start = self.here();
        self.emit(asm::stp(s, t, 31, save));
        self.emit_tp(t);
        self.emit_slot_addr(t, s, KeyKind::K18)?;
        self.emit(asm::ldrx(s, t, 0));
        self.emit(subst(ins, s, md)?);
        self.emit(asm::strx(s, t, 0));
        self.emit(asm::ldp(s, t, 31, save - dlt));
        let pc = self.here();
        let br = self.bx(pc, (ins.address + 4) as i64, img)?;
        self.emit(br);
        Ok(start)
    }

    pub fn site_select(
        &mut self,
        ins: &Arm64Insn,
        args: SelectX18Args,
        temp: u32,
        img: &mut [u8],
    ) -> Result<i64> {
        let start = self.here();
        let skip = self.cur_len();
        self.emit(NOP);
        self.emit_tp(temp);
        self.emit_slot_addr(temp, args.rd, KeyKind::K18)?;
        if args.wide {
            self.emit(asm::ldrx(args.rd, temp, 0));
        } else {
            self.emit(0xB940_0000 | (temp << 5) | args.rd);
        }
        let pc1 = self.here();
        let b1 = self.bx(pc1, (ins.address + 4) as i64, img)?;
        self.emit(b1);
        let other_arm = self.here();
        self.patch_u32_at(skip, asm::beq(start, other_arm)? | args.other_cond);
        if !args.wide || args.rd != args.other {
            let mv = asm::movx(args.rd, args.other);
            self.emit(if args.wide { mv } else { mv & 0x7FFF_FFFF });
        }
        let pc2 = self.here();
        let b2 = self.bx(pc2, (ins.address + 4) as i64, img)?;
        self.emit(b2);
        Ok(start)
    }

    pub fn site_sp(
        &mut self,
        ins: &Arm64Insn,
        md: &mut Arm64Disasm,
        img: &mut [u8],
    ) -> Result<i64> {
        let avoid = regs_in(ins, md);
        let picked = pick(&avoid, 2)?;
        let (s, t) = (picked[0], picked[1]);
        let start = self.here();
        self.emit(asm::stp(s, t, 31, -16));
        self.emit_tp(t);
        self.emit_slot_addr(t, s, KeyKind::K18)?;
        self.emit(asm::ldrx(s, t, 0));
        self.emit(asm::addi(t, 31, 0, 0));
        self.emit(subst(ins, s, md)?);
        self.emit(asm::ldp(s, t, t, -16));
        let pc = self.here();
        let br = self.bx(pc, (ins.address + 4) as i64, img)?;
        self.emit(br);
        Ok(start)
    }

    pub fn site_casp(
        &mut self,
        ins: &Arm64Insn,
        md: &mut Arm64Disasm,
        img: &mut [u8],
    ) -> Result<i64> {
        let w = ins.word;
        let rs = (w >> 16) & 31;
        let rn = (w >> 5) & 31;
        let rt = w & 31;
        if rn == 18 {
            return Err(PolarError::InvalidInput(format!(
                "casp with x18 as its base and in a pair {:x} {}",
                ins.address, ins.op_str
            )));
        }
        let mut used = regs_in(ins, md);
        used.insert(18);
        used.insert(19);
        let p = (0u32..16)
            .step_by(2)
            .find(|&r| !used.contains(&r) && !used.contains(&(r + 1)))
            .ok_or_else(|| {
                PolarError::InvalidInput("no free even pair for site_casp".to_owned())
            })?;
        let t = (0u32..16)
            .find(|&r| !used.contains(&r) && r != p && r != p + 1)
            .ok_or_else(|| PolarError::InvalidInput("no free temp for site_casp".to_owned()))?;
        let mut nw = w;
        if rs == 18 {
            nw = (nw & !(31 << 16)) | (p << 16);
        }
        if rt == 18 {
            nw = (nw & !31) | p;
        }
        let want = replace_18_19_with(&ins.op_str, p);
        let ok = md
            .with_word_lite(nw, ins.address, |m, os| m == ins.mnemonic && os == want)
            .unwrap_or(false);
        if !ok {
            return Err(PolarError::InvalidInput(format!(
                "casp subst fail {:x} {} {}",
                ins.address, ins.mnemonic, ins.op_str
            )));
        }
        let start = self.here();
        self.emit(asm::stp(p, p + 1, 31, -16));
        self.emit(asm::stur(t, 31, -24));
        self.emit_tp(t);
        self.emit_slot_addr(t, p, KeyKind::K18)?;
        self.emit(asm::ldrx(p, t, 0));
        self.emit(asm::movx(p + 1, 19));
        self.emit(nw);
        if rs == 18 {
            self.emit(asm::strx(p, t, 0));
            self.emit(asm::movx(19, p + 1));
        }
        self.emit(asm::ldur(t, 31, -24));
        self.emit(asm::ldp(p, p + 1, 31, -16));
        let pc = self.here();
        let br = self.bx(pc, (ins.address + 4) as i64, img)?;
        self.emit(br);
        Ok(start)
    }

    pub fn site_sp_align(&mut self, ins: &Arm64Insn, n: u32, img: &mut [u8]) -> Result<i64> {
        let start = self.here();
        self.emit(asm::addi(n, n, 15, 0));
        self.emit(0x927C_EC00 | (n << 5) | n);
        self.emit(ins.word);
        let pc = self.here();
        let br = self.bx(pc, (ins.address + 4) as i64, img)?;
        self.emit(br);
        Ok(start)
    }

    pub fn site_cond(
        &mut self,
        ins: &Arm64Insn,
        md: &mut Arm64Disasm,
        img: &mut [u8],
    ) -> Result<i64> {
        let w = ins.word;
        let avoid = regs_in(ins, md);
        let picked = pick(&avoid, 2)?;
        let (s, t) = (picked[0], picked[1]);
        let tgt = ins.last_imm().ok_or_else(|| {
            PolarError::InvalidInput(format!("site_cond missing target {:x}", ins.address))
        })?;
        let start = self.here();
        self.emit(asm::stp(s, t, 31, -16));
        self.emit_tp(t);
        self.emit_slot_addr(t, s, KeyKind::K18)?;
        self.emit(asm::ldrx(s, t, 0));
        let pc = self.here();
        let taken = pc + 12;
        let off = ((taken - pc) >> 2) as u32;
        let nw = if matches!(ins.mnemonic.as_str(), "cbz" | "cbnz") {
            (w & 0xFF00_0000) | ((off & 0x7FFFF) << 5) | s
        } else {
            (w & 0xFFF8_0000) | ((off & 0x3FFF) << 5) | s
        };
        self.emit(nw);
        let dd = md
            .disasm_word(nw, pc as u64)
            .ok_or_else(|| PolarError::InvalidInput(format!("site_cond bad encode {nw:#x}")))?;
        if dd.mnemonic != ins.mnemonic || dd.last_imm() != Some(taken) {
            return Err(PolarError::InvalidInput(format!(
                "site_cond verify fail {:x}",
                ins.address
            )));
        }
        self.emit(asm::ldp(s, t, 31, -16));
        let pc_ft = self.here();
        let b_ft = self.bx(pc_ft, (ins.address + 4) as i64, img)?;
        self.emit(b_ft);
        if self.here() != taken {
            return Err(PolarError::InvalidInput(
                "site_cond alignment mismatch".to_owned(),
            ));
        }
        self.emit(asm::ldp(s, t, 31, -16));
        let pc_tk = self.here();
        let b_tk = self.bx(pc_tk, tgt, img)?;
        self.emit(b_tk);
        Ok(start)
    }

    pub fn site_pcrel(&mut self, ins: &Arm64Insn, img: &mut [u8]) -> Result<i64> {
        let tgt = ins.operands.get(1).and_then(|o| o.imm()).ok_or_else(|| {
            PolarError::InvalidInput(format!("site_pcrel missing imm {:x}", ins.address))
        })?;
        let picked = pick(&BTreeSet::new(), 2)?;
        let (s, t) = (picked[0], picked[1]);
        let start = self.here();
        self.emit(asm::stp(s, t, 31, -16));
        self.emit_tp(t);
        self.emit_slot_addr(t, s, KeyKind::K18)?;
        let pc = self.here();
        self.emit(asm::adrp(s, pc, tgt)?);
        if ins.mnemonic == "adr" {
            self.emit(asm::addi(s, s, (tgt & 0xFFF) as u32, 0));
        }
        self.emit(asm::strx(s, t, 0));
        self.emit(asm::ldp(s, t, 31, -16));
        let pc2 = self.here();
        let br = self.bx(pc2, (ins.address + 4) as i64, img)?;
        self.emit(br);
        Ok(start)
    }

    pub fn site_br(&mut self, base: u64, count: usize, img: &mut [u8]) -> Result<i64> {
        let start = self.here();
        self.emit(asm::stur(16, 31, -16));
        self.emit(asm::stur(17, 31, -24));
        self.emit_tp(16);
        self.emit_slot_addr(16, 17, KeyKind::K18)?;
        self.emit(asm::ldrx(16, 16, 0));
        self.emit(asm::ldur(17, 31, -24));
        let padbase = start + 4 * 24;
        let delta = padbase - base as i64;
        let dl = delta.unsigned_abs();
        let mut ops = Vec::new();
        let mut hi = dl >> 12;
        let lo = (dl & 0xFFF) as u32;
        while hi > 0 {
            let h = hi.min(0xFFF) as u32;
            ops.push(if delta >= 0 {
                asm::addi(16, 16, h, 1)
            } else {
                asm::subi(16, 16, h, 1)
            });
            hi -= u64::from(h);
        }
        if lo > 0 {
            ops.push(if delta >= 0 {
                asm::addi(16, 16, lo, 0)
            } else {
                asm::subi(16, 16, lo, 0)
            });
        }
        if ops.len() > 12 {
            return Err(PolarError::InvalidInput(format!(
                "site_br delta ops overflow: {}",
                ops.len()
            )));
        }
        for o in ops {
            self.emit(o);
        }
        self.emit(asm::br(16));
        while self.here() < padbase {
            self.emit(NOP);
        }
        let tails = padbase + 4 * (count as i64);
        for i in 0..count {
            let pc = self.here();
            let br = self.bx(pc, tails + 8 * (i as i64), img)?;
            self.emit(br);
        }
        for i in 0..count {
            self.emit(0xF85F_0000 | (31 << 5) | 16);
            let pc = self.here();
            let br = self.bx(pc, (base + 4 * (i as u64)) as i64, img)?;
            self.emit(br);
        }
        Ok(start)
    }

    pub fn site_br_tab(&mut self, targets: &[u64], img: &mut [u8]) -> Result<i64> {
        let start = self.here();
        self.emit(asm::stur(16, 31, -16));
        self.emit(asm::stur(17, 31, -24));
        self.emit_tp(16);
        self.emit_slot_addr(16, 17, KeyKind::K18)?;
        self.emit(asm::ldrx(16, 16, 0));
        let uniq: Vec<u64> = {
            let s: BTreeSet<u64> = targets.iter().copied().collect();
            s.into_iter().collect()
        };
        let pads = self.here() + 4 * (4 * (uniq.len() as i64) + 1);
        for (k, &t) in uniq.iter().enumerate() {
            let pc_a = self.here();
            self.emit(asm::adrp(17, pc_a, t as i64)?);
            self.emit(asm::addi(17, 17, (t & 0xFFF) as u32, 0));
            self.emit(asm::cmpr(16, 17));
            let pc_b = self.here();
            self.emit(asm::beq(pc_b, pads + 12 * (k as i64))?);
        }
        self.emit(asm::brk(0x18));
        for &t in &uniq {
            self.emit(asm::ldur(16, 31, -16));
            self.emit(asm::ldur(17, 31, -24));
            let pc = self.here();
            let br = self.bx(pc, t as i64, img)?;
            self.emit(br);
        }
        Ok(start)
    }

    pub fn site_blr(&mut self, ins: &Arm64Insn) -> Result<i64> {
        let start = self.here();
        self.emit_tp(16);
        self.emit_slot_addr(16, 17, KeyKind::K18)?;
        self.emit(asm::ldrx(16, 16, 0));
        let ret = (ins.address + 4) as i64;
        let pc = self.here();
        self.emit(asm::adrp(30, pc, ret)?);
        self.emit(asm::addi(30, 30, (ret & 0xFFF) as u32, 0));
        self.emit(asm::br(16));
        Ok(start)
    }

    pub fn site_br_call(&mut self) -> Result<i64> {
        let start = self.here();
        self.emit_tp(16);
        self.emit_slot_addr(16, 17, KeyKind::K18)?;
        self.emit(asm::ldrx(16, 16, 0));
        self.emit(asm::br(16));
        Ok(start)
    }

    pub fn site_slot_copy(
        &mut self,
        ins: &Arm64Insn,
        src: SlotCopySrc,
        dst: KeyKind,
        img: &mut [u8],
    ) -> Result<i64> {
        let start = self.here();
        self.emit(asm::stp(16, 17, 31, -16));
        self.emit(asm::stur(15, 31, -24));
        match src {
            SlotCopySrc::Slot(sk) => {
                self.emit_tp(16);
                self.emit_slot_addr(16, 17, sk)?;
                self.emit(asm::ldrx(15, 16, 0));
            }
            SlotCopySrc::Word(w) => {
                self.emit(w);
            }
        }
        self.emit_tp(16);
        self.emit_slot_addr(16, 17, dst)?;
        self.emit(asm::strx(15, 16, 0));
        self.emit(asm::ldur(15, 31, -24));
        self.emit(asm::ldp(16, 17, 31, -16));
        let pc = self.here();
        let br = self.bx(pc, (ins.address + 4) as i64, img)?;
        self.emit(br);
        Ok(start)
    }

    pub fn site_sysreg_read(
        &mut self,
        ins: &Arm64Insn,
        kind: KeyKind,
        img: &mut [u8],
    ) -> Result<i64> {
        let n = ins.word & 31;
        if n == 18 {
            return self.site_slot_copy(ins, SlotCopySrc::Slot(kind), KeyKind::K18, img);
        }
        let tmp = if n != 16 { 16 } else { 17 };
        let start = self.here();
        self.emit(asm::stur(tmp, 31, -16));
        self.emit_tp(n);
        self.emit_slot_addr(n, tmp, kind)?;
        self.emit(asm::ldrx(n, n, 0));
        self.emit(asm::ldur(tmp, 31, -16));
        let pc = self.here();
        let br = self.bx(pc, (ins.address + 4) as i64, img)?;
        self.emit(br);
        Ok(start)
    }

    pub fn site_tpidr_write(&mut self, ins: &Arm64Insn, img: &mut [u8]) -> Result<i64> {
        let n = ins.word & 31;
        if n == 18 {
            return self.site_slot_copy(ins, SlotCopySrc::Slot(KeyKind::K18), KeyKind::Ktls, img);
        }
        let mut avoid = BTreeSet::new();
        avoid.insert(n);
        let t = pick(&avoid, 1)?[0];
        let tmp = if n != 16 && t != 16 { 16 } else { 17 };
        let start = self.here();
        self.emit(0xF81F_0000 | (31 << 5) | t);
        self.emit(asm::stur(tmp, 31, -24));
        self.emit_tp(t);
        self.emit_slot_addr(t, tmp, KeyKind::Ktls)?;
        self.emit(asm::strx(n, t, 0));
        self.emit(asm::ldur(tmp, 31, -24));
        self.emit(0xF85F_0000 | (31 << 5) | t);
        let pc = self.here();
        let br = self.bx(pc, (ins.address + 4) as i64, img)?;
        self.emit(br);
        Ok(start)
    }

    pub fn site_gate(
        &mut self,
        ins: &Arm64Insn,
        kind: &str,
        arg: u32,
        img: &mut [u8],
    ) -> Result<i64> {
        let start = self.here();
        self.emit_registered_gate(kind, arg, ins.address)?;
        let pc = self.here();
        let br = self.bx(pc, (ins.address + 4) as i64, img)?;
        self.emit(br);
        Ok(start)
    }

    pub fn site_obs(
        &mut self,
        off: usize,
        oid: u32,
        word: u32,
        replay: bool,
        md: &mut Arm64Disasm,
        img: &mut [u8],
    ) -> Result<i64> {
        let ins = md.disasm_word(word, off as u64).ok_or_else(|| {
            PolarError::InvalidInput(format!("undecodable obs word {word:#x} at {off:#x}"))
        })?;
        if replay {
            let m = ins.mnemonic.as_str();
            let bad_m = matches!(
                m,
                "adr"
                    | "adrp"
                    | "b"
                    | "bl"
                    | "br"
                    | "blr"
                    | "ret"
                    | "cbz"
                    | "cbnz"
                    | "tbz"
                    | "tbnz"
            ) || m.starts_with("b.")
                || (m.starts_with("ldr") && !ins.op_str.contains('['))
                || has18(&ins);
            if bad_m {
                return Err(PolarError::InvalidInput(format!(
                    "observation gate original instruction cannot be relocated {off:#x} {} {}",
                    ins.mnemonic, ins.op_str
                )));
            }
        }
        let start = self.here();
        self.emit(asm::stp_pre(29, 30, 31, -16));
        self.emit_gate_call()?;
        self.emit(asm::blr(30));
        let ret = self.here();
        self.emit(asm::ldp_post(29, 30, 31, 16));
        if replay {
            self.emit(word);
        }
        let pc = self.here();
        let br = self.bx(pc, (off + 4) as i64, img)?;
        self.emit(br);
        self.gates.push(GateEntry {
            ret,
            kind: "obs".to_owned(),
            arg: oid,
            orig: off as u64,
        });
        Ok(start)
    }

    pub fn site_window(
        &mut self,
        seg: &[Arm64Insn],
        md: &mut Arm64Disasm,
        img: &mut [u8],
    ) -> Result<(i64, u64, u64)> {
        check_window_branches(seg)?;
        let mut used = BTreeSet::new();
        for x in seg {
            used.extend(regs_in(x, md));
        }
        let picked = pick(&used, 2)?;
        let (s, t) = (picked[0], picked[1]);
        let lo = seg[0].address;
        let hi = seg.last().map_or(lo, |x| x.address + 4);
        let start = self.here();
        self.emit(asm::stp(s, t, 31, -16));
        self.emit_tp(t);
        self.emit_slot_addr(t, s, KeyKind::K18)?;
        self.emit(asm::ldrx(s, t, 0));
        let copy0 = self.here();
        let n = seg.len() as i64;
        let exits = copy0 + 4 * n + 16;
        let mut ex_targets: Vec<u64> = Vec::new();
        let mut words = Vec::with_capacity(seg.len());
        for (k, x) in seg.iter().enumerate() {
            let mut w = x.word;
            if has18(x) {
                w = subst(x, s, md)?;
            }
            let m = x.mnemonic.as_str();
            let pc = copy0 + 4 * (k as i64);
            if matches!(m, "b" | "cbz" | "cbnz" | "tbz" | "tbnz") || m.starts_with("b.") {
                let tgt = x.last_imm().ok_or_else(|| {
                    PolarError::InvalidInput(format!("window branch target {:x}", x.address))
                })? as u64;
                let newt = if lo <= tgt && tgt < hi {
                    copy0 + (tgt - lo) as i64
                } else {
                    ex_targets.push(tgt);
                    exits + 16 * ((ex_targets.len() - 1) as i64)
                };
                let off = ((newt - pc) >> 2) as u32;
                w = if m == "b" {
                    asm::b(pc, newt)?
                } else if matches!(m, "tbz" | "tbnz") {
                    (w & 0xFFF8_001F) | ((off & 0x3FFF) << 5)
                } else {
                    (w & 0xFF00_001F) | ((off & 0x7FFFF) << 5)
                };
                let dd = md.disasm_word(w, pc as u64).ok_or_else(|| {
                    PolarError::InvalidInput(format!("window branch verify {:x}", x.address))
                })?;
                if dd.mnemonic != m || dd.last_imm() != Some(newt) {
                    return Err(PolarError::InvalidInput(format!(
                        "window branch mismatch {:x}",
                        x.address
                    )));
                }
            } else if m == "adrp" {
                w = window_adrp(x, s, pc, md)?;
            } else if matches!(m, "adr" | "adrp" | "b" | "bl" | "br" | "blr" | "ret")
                || (m == "ldr" && !x.op_str.contains('['))
            {
                return Err(PolarError::InvalidInput(format!("{:x}", x.address)));
            }
            words.push(w);
        }
        for w in words {
            self.emit(w);
        }
        for tgt in std::iter::once(hi).chain(ex_targets) {
            self.emit(asm::strx(s, t, 0));
            self.emit(asm::ldp(s, t, 31, -16));
            let pc = self.here();
            let br = self.bx(pc, tgt as i64, img)?;
            self.emit(br);
            self.emit(NOP);
        }
        Ok((start, lo, hi))
    }

    pub fn site_retry_window(
        &mut self,
        parts: &[(Vec<Arm64Insn>, Option<u64>)],
        md: &mut Arm64Disasm,
        img: &mut [u8],
    ) -> Result<i64> {
        let mut used = BTreeSet::new();
        for (seg, _) in parts {
            for x in seg {
                used.extend(regs_in(x, md));
            }
        }
        let picked = pick(&used, 2)?;
        let (s, t) = (picked[0], picked[1]);
        let start = self.here();
        self.emit(asm::stp(s, t, 31, -16));
        self.emit_tp(t);
        self.emit_slot_addr(t, s, KeyKind::K18)?;
        self.emit(asm::ldrx(s, t, 0));
        let mut pos: HashMap<u64, i64> = HashMap::new();
        let mut at = self.here();
        for (seg, ft) in parts {
            for x in seg {
                pos.insert(x.address, at);
                at += 4;
            }
            if ft.is_some() {
                at += 16;
            }
        }
        let exits = at;
        let mut ex_targets: Vec<u64> = Vec::new();
        for (seg, ft) in parts {
            for x in seg {
                let mut w = x.word;
                if has18(x) {
                    w = subst(x, s, md)?;
                }
                let m = x.mnemonic.as_str();
                let pc = self.here();
                if matches!(m, "b" | "cbz" | "cbnz" | "tbz" | "tbnz") || m.starts_with("b.") {
                    let tgt = x.last_imm().ok_or_else(|| {
                        PolarError::InvalidInput(format!("retry branch {:x}", x.address))
                    })? as u64;
                    if m == "b" && !pos.contains_key(&tgt) {
                        return Err(PolarError::InvalidInput(format!(
                            "branch leaves split window {:x}",
                            x.address
                        )));
                    }
                    let newt = if let Some(&p) = pos.get(&tgt) {
                        p
                    } else {
                        let idx = if let Some(i) = ex_targets.iter().position(|&v| v == tgt) {
                            i
                        } else {
                            ex_targets.push(tgt);
                            ex_targets.len() - 1
                        };
                        exits + 16 * (idx as i64)
                    };
                    let off = ((newt - pc) >> 2) as u32;
                    w = if m == "b" {
                        asm::b(pc, newt)?
                    } else if matches!(m, "tbz" | "tbnz") {
                        (w & 0xFFF8_001F) | ((off & 0x3FFF) << 5)
                    } else {
                        (w & 0xFF00_001F) | ((off & 0x7FFFF) << 5)
                    };
                    let dd = md.disasm_word(w, pc as u64).ok_or_else(|| {
                        PolarError::InvalidInput(format!("retry verify {:x}", x.address))
                    })?;
                    if dd.mnemonic != m || dd.last_imm() != Some(newt) {
                        return Err(PolarError::InvalidInput(format!(
                            "retry branch verify fail {:x}",
                            x.address
                        )));
                    }
                } else if m == "adrp" {
                    w = window_adrp(x, s, pc, md)?;
                } else if matches!(m, "adr" | "adrp" | "b" | "bl" | "br" | "blr" | "ret")
                    || (m == "ldr" && !x.op_str.contains('['))
                {
                    return Err(PolarError::InvalidInput(format!("{:x}", x.address)));
                }
                self.emit(w);
            }
            if let Some(ft_addr) = *ft {
                self.emit(asm::strx(s, t, 0));
                self.emit(asm::ldp(s, t, 31, -16));
                let pc = self.here();
                let br = self.bx(pc, ft_addr as i64, img)?;
                self.emit(br);
                self.emit(NOP);
            }
        }
        for tgt in ex_targets {
            self.emit(asm::strx(s, t, 0));
            self.emit(asm::ldp(s, t, 31, -16));
            let pc = self.here();
            let br = self.bx(pc, tgt as i64, img)?;
            self.emit(br);
            self.emit(NOP);
        }
        Ok(start)
    }

    pub fn spin_rebranch(
        &mut self,
        ins: &Arm64Insn,
        pc: i64,
        tgt: i64,
        img: &mut [u8],
    ) -> Result<u32> {
        let w = ins.word;
        let off = tgt - pc;
        if ins.mnemonic == "b" {
            return self.bx(pc, tgt, img);
        }
        if matches!(ins.mnemonic.as_str(), "tbz" | "tbnz") {
            if !(-(1i64 << 15)..(1i64 << 15)).contains(&off) || (off & 3) != 0 {
                return Err(PolarError::InvalidInput(format!(
                    "spin wait tbz out of range {pc:#x}"
                )));
            }
            return Ok((w & !(0x3FFF << 5)) | ((((off >> 2) as u32) & 0x3FFF) << 5));
        }
        if !(-(1i64 << 20)..(1i64 << 20)).contains(&off) || (off & 3) != 0 {
            return Err(PolarError::InvalidInput(format!(
                "spin wait branch out of range {pc:#x}"
            )));
        }
        Ok((w & !(0x7FFFF << 5)) | ((((off >> 2) as u32) & 0x7FFFF) << 5))
    }

    pub fn spin_emit(&mut self, g: &SpinRegion, md: &Arm64Disasm, img: &mut [u8]) -> Result<()> {
        let head_t = g.head_t;
        self.use_area(head_t);
        let mut cpy: HashMap<usize, i64> = HashMap::new();
        enum FixInfo<'r> {
            Fallthrough(usize),
            Orig(usize),
            Copy(usize),
            Branch(&'r Arm64Insn),
        }
        let mut fixes: Vec<(usize, FixInfo<'_>)> = Vec::new();
        let mut tramp: HashMap<usize, i64> = HashMap::new();

        for (i, &a) in g.region.iter().enumerate() {
            let n = &g.nodes[&a];
            cpy.insert(a, self.here());
            let x = &n.ins[0];
            match n.kind {
                SpinNodeKind::Rmw => {
                    for y in &n.ins[..3] {
                        self.emit(y.word);
                    }
                    fixes.push((self.cur_len(), FixInfo::Copy(a)));
                    self.emit(0);
                }
                SpinNodeKind::Acq | SpinNodeKind::Rel => {
                    cpy.insert(a, self.here() + 4 * (n.pre as i64));
                    for y in &n.ins {
                        self.emit(y.word);
                    }
                }
                SpinNodeKind::Tst => {
                    for y in &n.ins[..2] {
                        self.emit(y.word);
                    }
                    fixes.push((self.cur_len(), FixInfo::Orig(a)));
                    self.emit(0);
                }
                SpinNodeKind::Pc => {
                    let rd_id = x.operands.first().and_then(|o| o.reg()).ok_or_else(|| {
                        PolarError::InvalidInput(format!("spin pc missing rd {:x}", x.address))
                    })?;
                    let rd = match spin_norm(md.reg_name(rd_id)) {
                        Some(SpinReg::X(r)) => u32::from(r),
                        _ => {
                            return Err(PolarError::InvalidInput(format!(
                                "spin pc bad rd {:x}",
                                x.address
                            )))
                        }
                    };
                    let tgt = x.operands.get(1).and_then(|o| o.imm()).ok_or_else(|| {
                        PolarError::InvalidInput(format!("spin pc missing imm {:x}", x.address))
                    })?;
                    let pc = self.here();
                    self.emit(asm::adrp(rd, pc, tgt)?);
                    if x.mnemonic == "adr" {
                        self.emit(asm::addi(rd, rd, (tgt & 0xFFF) as u32, 0));
                    }
                }
                SpinNodeKind::Br => {
                    fixes.push((self.cur_len(), FixInfo::Branch(x)));
                    self.emit(0);
                }
                _ => {
                    self.emit(x.word);
                }
            }
            if !(n.kind == SpinNodeKind::Br && x.mnemonic == "b") {
                let ft = a + 4 * (n.ins.len() - n.pre);
                if !(i + 1 < g.region.len() && g.region[i + 1] == ft) {
                    fixes.push((self.cur_len(), FixInfo::Fallthrough(ft)));
                    self.emit(0);
                }
            }
        }
        let pause = self.here();
        self.emit(asm::stp_pre(29, 30, 31, -16));
        self.emit_gate_call()?;
        self.emit(asm::blr(30));
        let ret = self.here();
        self.emit(asm::ldp_post(29, 30, 31, 16));
        self.gates.push(GateEntry {
            ret,
            kind: "spin".to_owned(),
            arg: 0,
            orig: head_t as u64,
        });
        let cpy_t = cpy[&head_t];
        let pc_p = self.here();
        let br_p = self.bx(pc_p, cpy_t, img)?;
        self.emit(br_p);

        let mut get_tramp = |emitter: &mut Self, t: usize, img_ref: &mut [u8]| -> Result<i64> {
            if let Some(&loc) = tramp.get(&t) {
                return Ok(loc);
            }
            let loc = emitter.here();
            let br = emitter.bx(loc, t as i64, img_ref)?;
            emitter.emit(br);
            tramp.insert(t, loc);
            Ok(loc)
        };

        for (idx, info) in fixes {
            let pc = self.patch_base() + idx as i64;
            let w = match info {
                FixInfo::Fallthrough(ft) => {
                    let dst = cpy.get(&ft).copied().unwrap_or(ft as i64);
                    self.bx(pc, dst, img)?
                }
                FixInfo::Orig(a) => {
                    let x = &g.nodes[&a].ins[2];
                    let dst = get_tramp(self, a, img)?;
                    self.spin_rebranch(x, pc, dst, img)?
                }
                FixInfo::Copy(a) => {
                    let x = &g.nodes[&a].ins[3];
                    self.spin_rebranch(x, pc, cpy[&a], img)?
                }
                FixInfo::Branch(x) => {
                    let t = x.last_imm().ok_or_else(|| {
                        PolarError::InvalidInput(format!("spin br {:x}", x.address))
                    })? as usize;
                    let cond = x.mnemonic != "b";
                    let d = if t == head_t && g.valid.contains(&(x.address as usize)) {
                        pause
                    } else if t != head_t {
                        if let Some(&ct) = cpy.get(&t) {
                            ct
                        } else if cond {
                            get_tramp(self, t, img)?
                        } else {
                            t as i64
                        }
                    } else if cond {
                        get_tramp(self, t, img)?
                    } else {
                        t as i64
                    };
                    self.spin_rebranch(x, pc, d, img)?
                }
            };
            self.patch_u32_at(idx, w);
        }

        for &b in &g.valid {
            let x = &g.nodes[&b].ins[0];
            if x.mnemonic == "b" {
                self.put_branch(b, cpy_t, img)?;
            } else {
                let st = self.here();
                let rebr = self.spin_rebranch(x, st, cpy_t, img)?;
                self.emit(rebr);
                let pc_ft = self.here();
                let b_ft = self.bx(pc_ft, (b + 4) as i64, img)?;
                self.emit(b_ft);
                self.put_branch(b, st, img)?;
            }
        }
        self.stat("spin");
        Ok(())
    }
}

fn replace_18_19_with(op_str: &str, p: u32) -> String {
    let b = op_str.as_bytes();
    let len = b.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;
    while i < len {
        if i + 2 < len
            && (b[i] == b'x' || b[i] == b'w')
            && b[i + 1] == b'1'
            && (b[i + 2] == b'8' || b[i + 2] == b'9')
            && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
            && (i + 3 == len || !(b[i + 3].is_ascii_alphanumeric() || b[i + 3] == b'_'))
        {
            out.push(b[i] as char);
            let reg = if b[i + 2] == b'9' { p + 1 } else { p };
            out.push_str(&reg.to_string());
            i += 3;
        } else {
            out.push(b[i] as char);
            i += 1;
        }
    }
    out
}

/// One observation gate record `(offset, oid, orig_word_hex8, why, replay)`.
#[derive(Debug, Clone)]
pub struct ObsEntry {
    pub offset: usize,
    pub oid: u32,
    pub orig_word_hex: String,
    pub why: String,
    pub replay: bool,
}

fn conflicts_site_or_window(
    off: usize,
    text_end: usize,
    kinds: &BTreeMap<usize, SiteKind>,
    windows: &[Vec<Arm64Insn>],
) -> bool {
    off >= text_end
        || kinds.contains_key(&off)
        || windows.iter().any(|wseg| {
            let lo = wseg[0].address as usize;
            let hi = wseg.last().map_or(lo, |x| x.address as usize + 4);
            lo <= off && off < hi
        })
}

/// Find `VammManager::AllocateAddressRegion` / `FreeAddressRegion` observation gates by dynamic symbols.
pub fn region_gates(
    img: &[u8],
    text_end: usize,
    kinds: &BTreeMap<usize, SiteKind>,
    windows: &[Vec<Arm64Insn>],
    md: &mut Arm64Disasm,
) -> (Vec<ObsEntry>, Option<String>) {
    let sym = nso_syms::defined(img);
    let Some(&(ask_off, ask_sz)) =
        sym.get("_ZN2nn2os6detail11VammManager21AllocateAddressRegionEPmm")
    else {
        return (Vec::new(), None);
    };
    let Some(&(free_off, _)) = sym.get("_ZN2nn2os6detail11VammManager17FreeAddressRegionEm") else {
        return (Vec::new(), None);
    };
    let (got, reg) = match code::out_store(img, ask_off as usize, ask_sz as usize, md) {
        Ok(v) => v,
        Err(e) => return (Vec::new(), Some(e.to_string())),
    };
    let sites = [
        (
            ask_off as usize,
            OBS_REGION_ASK,
            "VammManager::AllocateAddressRegion entry: the size in x2".to_owned(),
        ),
        (
            got,
            OBS_REGION_GOT | (reg << 8),
            format!(
                "VammManager::AllocateAddressRegion: the new region's address in x{reg}, stored through the out pointer"
            ),
        ),
        (
            free_off as usize,
            OBS_REGION_FREE,
            "VammManager::FreeAddressRegion entry: the address in x1".to_owned(),
        ),
    ];
    for (off, _, _) in &sites {
        if conflicts_site_or_window(*off, text_end, kinds, windows) {
            return (
                Vec::new(),
                Some(format!("no observation gate possible at {off:#x}")),
            );
        }
    }
    let out = sites
        .into_iter()
        .map(|(off, oid, why)| ObsEntry {
            offset: off,
            oid,
            orig_word_hex: format!("{:08x}", rd32(img, off)),
            why,
            replay: true,
        })
        .collect();
    (out, None)
}

/// Find `nn::mem::StandardAllocator::Initialize` observation gates by dynamic symbols.
pub fn stdalloc_gates(
    img: &[u8],
    text_end: usize,
    kinds: &BTreeMap<usize, SiteKind>,
    windows: &[Vec<Arm64Insn>],
    name: &str,
    log_msg: &mut dyn FnMut(&str),
) -> Vec<ObsEntry> {
    let sym = nso_syms::defined(img);
    let mut out = Vec::new();
    for sym_name in [
        "_ZN2nn3mem17StandardAllocator10InitializeEPvm",
        "_ZN2nn3mem17StandardAllocator10InitializeEPvmb",
    ] {
        let Some(&(off_u64, _)) = sym.get(sym_name) else {
            continue;
        };
        let off = off_u64 as usize;
        if conflicts_site_or_window(off, text_end, kinds, windows) {
            log_msg(&format!(
                "{name}: no StandardAllocator gate at {off:#x}: a rewrite site"
            ));
            continue;
        }
        let bool_suffix = if sym_name.ends_with('b') {
            ", bool"
        } else {
            ""
        };
        out.push(ObsEntry {
            offset: off,
            oid: OBS_STDALLOC_INIT,
            orig_word_hex: format!("{:08x}", rd32(img, off)),
            why: format!(
                "StandardAllocator::Initialize(void *, size_t{bool_suffix}) entry: the size in x2, capped when the address in x1 is null"
            ),
            replay: true,
        });
    }
    out
}

/// Context passed to `FRAME_STEP` / `STUBS` hooks (ready for WU-5B/5C without refactoring).
pub struct StubCtx<'a, 'e> {
    pub emitter: &'a mut PatchEmitter<'e>,
    pub img: &'a mut Vec<u8>,
    pub orig_text: &'a [u8],
    pub kinds: &'a BTreeMap<usize, SiteKind>,
    pub windows: &'a [Vec<Arm64Insn>],
    pub cuts: &'a mut Vec<(usize, String, String, String)>,
    pub state_off: usize,
    /// Optional zero-initialized writable scratch slot on `TIMING_PAGE` (e.g. HAL Basil 128 B).
    pub scratch: usize,
    pub render_scale: u32,
    pub step_max: u32,
    pub base: usize,
    /// Companion functions located by `MATCH_FRAME_STEP` / `MATCH_STUBS`.
    pub others: BTreeMap<String, Option<usize>>,
    pub capabilities: BTreeSet<String>,
    pub build_id: String,
    pub oot_patches: u32,
    pub la_patches: u32,
    pub eow_patches: u32,
    pub tr1_patches: u32,
    pub tr2_patches: u32,
    pub totk_patches: u32,
    pub fps_ready: bool,
}

impl StubCtx<'_, '_> {
    pub fn here(&self) -> i64 {
        self.emitter.here()
    }

    pub fn emit(&mut self, w: u32) {
        self.emitter.emit(w);
    }

    /// Emit a registered `cntpct` counter gate into the patch area.
    pub fn counter(&mut self, reg: u32, off: usize) -> Result<()> {
        self.emitter.emit_registered_gate("cntpct", reg, off as u64)
    }

    pub fn site(&self, off: usize, orig_hex: &str, what: &str) -> Result<()> {
        let ob = decode_hex_bytes(orig_hex)?;
        if self.img.get(off..off + ob.len()) != Some(ob.as_slice()) {
            let got = self
                .img
                .get(off..off + ob.len())
                .map(encode_hex_lower)
                .unwrap_or_default();
            return Err(PolarError::InvalidInput(format!(
                "{what} original bytes mismatch {off:#x}: {got}"
            )));
        }
        let mut o = off;
        while o < off + ob.len() {
            if self.kinds.contains_key(&o)
                || self.windows.iter().any(|seg| {
                    let lo = seg[0].address as usize;
                    let hi = seg.last().map_or(lo, |x| x.address as usize + 4);
                    lo <= o && o < hi
                })
            {
                return Err(PolarError::InvalidInput(format!(
                    "{what} site is a rewrite site {o:#x}"
                )));
            }
            o += 4;
        }
        Ok(())
    }

    pub fn put(&mut self, off: usize, words: &[u32], why: &str, kind: &str) -> Result<()> {
        let byte_len = 4 * words.len();
        let old = self
            .img
            .get(off..off + byte_len)
            .ok_or_else(|| PolarError::InvalidInput(format!("stub_put out of bounds {off:#x}")))?
            .to_vec();
        for (i, &w) in words.iter().enumerate() {
            wr32(self.img, off + 4 * i, w);
        }
        let new_bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.cuts.push((
            off,
            encode_hex_lower(&old),
            encode_hex_lower(&new_bytes),
            why.to_owned(),
        ));
        self.emitter.stat(kind);
        Ok(())
    }

    pub fn address(&self, off: usize, lo_off: Option<usize>, what: &str) -> Result<u64> {
        let lo = lo_off.unwrap_or(off + 4);
        if lo <= off || ((off | lo) & 3) != 0 || lo + 4 > self.orig_text.len() {
            return Err(PolarError::InvalidInput(format!(
                "{what}: invalid address instruction offsets"
            )));
        }
        let a = rd32(self.orig_text, off);
        let b = rd32(self.orig_text, lo);
        if (a & 0x9F00_0000) != 0x9000_0000 {
            return Err(PolarError::InvalidInput(format!(
                "{what}: no adrp at {off:#x}"
            )));
        }
        let imm = ((i64::from((a >> 5) & 0x7FFFF) << 2) | i64::from((a >> 29) & 3)) << 12;
        let simm = if (imm & (1i64 << 32)) != 0 {
            imm - (1i64 << 33)
        } else {
            imm
        };
        let page = (off as i64 & !0xFFF) + simm;
        if ((b >> 5) & 31) != (a & 31) {
            return Err(PolarError::InvalidInput(format!(
                "{what}: the low instruction at {lo:#x} does not use the adrp register"
            )));
        }
        if (b & 0xFFC0_0000) == 0x9100_0000 {
            return Ok((page + i64::from((b >> 10) & 0xFFF)) as u64);
        }
        if (b & 0x3B00_0000) != 0x3900_0000 {
            return Err(PolarError::InvalidInput(format!(
                "{what}: no add, load or store after the adrp at {off:#x}"
            )));
        }
        let scale = 1i64 << (b >> 30);
        let q_mult = if (b & 0x0480_0000) == 0x0480_0000 && (b >> 30) == 0 {
            16
        } else {
            1
        };
        Ok((page + i64::from((b >> 10) & 0xFFF) * scale * q_mult) as u64)
    }
}

pub(crate) fn decode_hex_bytes(s: &str) -> Result<Vec<u8>> {
    if (s.len() & 1) != 0 {
        return Err(PolarError::InvalidInput(format!(
            "odd-length hex string: {s}"
        )));
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let hi = (b[i] as char)
            .to_digit(16)
            .ok_or_else(|| PolarError::InvalidInput(format!("invalid hex in {s}")))?;
        let lo = (b[i + 1] as char)
            .to_digit(16)
            .ok_or_else(|| PolarError::InvalidInput(format!("invalid hex in {s}")))?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Ok(out)
}

pub(crate) fn encode_hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}
