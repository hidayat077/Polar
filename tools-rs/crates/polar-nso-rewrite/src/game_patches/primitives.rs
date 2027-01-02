//! Reusable built-in patch primitives shared by declarative `patches.toml` rules
//! and procedural game patch modules (Phase 5 — WU-5C.1 / WU-5C.2).

use std::collections::BTreeMap;
use std::sync::Arc;

use polar_core::{PolarError, Result};

use crate::asm;
use crate::engine::ue::{adrp_page, rd_u32};
use crate::loader_census::got_values;
use crate::match_ir::{CheckCutFn, MatchError, MatchImage, MatchResult};
use crate::patch_nso::emit::StubCtx;

/// Encode `cmp wn, wm` (`subs wzr, wn, wm`).
#[inline]
pub fn cmp_w_reg(rn: u32, rm: u32) -> u32 {
    0x6b00_001f | ((rm & 31) << 16) | ((rn & 31) << 5)
}

/// Encode `cmp xn, #imm12`.
#[inline]
pub fn cmp_x_imm(rn: u32, imm12: u32) -> u32 {
    0xf100_001f | ((imm12 & 0xfff) << 10) | ((rn & 31) << 5)
}

/// Encode `mov wd, #imm16` (`movz wd, #imm16`).
#[inline]
pub fn mov_w_imm(rd: u32, imm16: u32) -> u32 {
    0x5280_0000 | ((imm16 & 0xffff) << 5) | (rd & 31)
}

/// Encode `movz xd, #imm16`.
#[inline]
pub fn movz64(rd: u32, imm16: u32) -> u32 {
    0xd280_0000 | ((imm16 & 0xffff) << 5) | (rd & 31)
}

/// Encode `mov wd, wn` (`orr wd, wzr, wn`).
#[inline]
pub fn mov_w_reg(rd: u32, rn: u32) -> u32 {
    0x2a00_03e0 | ((rn & 31) << 16) | (rd & 31)
}

/// Encode `ldr wt, [xn, #imm]` (unsigned byte offset, multiple of 4).
#[inline]
pub fn ldr_w(rt: u32, rn: u32, imm: u32) -> u32 {
    0xb940_0000 | (((imm / 4) & 0xfff) << 10) | ((rn & 31) << 5) | (rt & 31)
}

/// Encode `ldr wt, [xn], #imm` (post-index signed 9-bit byte offset).
#[inline]
pub fn ldr_w_post(rt: u32, rn: u32, imm: i32) -> u32 {
    0xb840_0400 | (((imm as u32) & 0x1ff) << 12) | ((rn & 31) << 5) | (rt & 31)
}

/// Encode `ldr wt, [xn, xm, lsl #2]`.
#[inline]
pub fn ldr_w_reg(rt: u32, rn: u32, rm: u32) -> u32 {
    0xb860_0800 | ((rm & 31) << 16) | (3 << 13) | (1 << 12) | ((rn & 31) << 5) | (rt & 31)
}

/// Encode `str wt, [xn, xm, lsl #2]`.
#[inline]
pub fn str_w_reg(rt: u32, rn: u32, rm: u32) -> u32 {
    0xb820_0800 | ((rm & 31) << 16) | (3 << 13) | (1 << 12) | ((rn & 31) << 5) | (rt & 31)
}

/// Encode `ldr xt, [xn, xm, lsl #3]`.
#[inline]
pub fn ldr_x_reg3(rt: u32, rn: u32, rm: u32) -> u32 {
    0xf860_7800 | ((rm & 31) << 16) | (3 << 13) | (1 << 12) | ((rn & 31) << 5) | (rt & 31)
}

/// Encode `ldr xt, [xn], #imm`.
#[inline]
pub fn ldr_x_post(rt: u32, rn: u32, imm: i32) -> u32 {
    0xf840_0400 | (((imm as u32) & 0x1ff) << 12) | ((rn & 31) << 5) | (rt & 31)
}

/// Encode `str xt, [xn], #imm`.
#[inline]
pub fn str_x_post(rt: u32, rn: u32, imm: i32) -> u32 {
    0xf800_0400 | (((imm as u32) & 0x1ff) << 12) | ((rn & 31) << 5) | (rt & 31)
}

/// Encode `cmp wn, #imm12`.
#[inline]
pub fn cmp_w_imm(rn: u32, imm12: u32) -> u32 {
    0x7100_001f | ((imm12 & 0xfff) << 10) | ((rn & 31) << 5)
}

/// Encode `subs wd, wn, #imm12`.
#[inline]
pub fn subs_w_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
    0x7100_0000 | ((imm12 & 0xfff) << 10) | ((rn & 31) << 5) | (rd & 31)
}

/// Encode `subs xd, xn, #imm12`.
#[inline]
pub fn subs_x_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
    0xf100_0000 | ((imm12 & 0xfff) << 10) | ((rn & 31) << 5) | (rd & 31)
}

/// Encode `madd xd, xn, xm, xa`.
#[inline]
pub fn madd(rd: u32, rn: u32, rm: u32, ra: u32) -> u32 {
    0x9b00_0000 | ((rm & 31) << 16) | ((ra & 31) << 10) | ((rn & 31) << 5) | (rd & 31)
}

/// Encode `cbz wt, to` from `frm`.
pub fn cbz_w(rt: u32, frm: i64, to: i64) -> Result<u32> {
    let off = to - frm;
    if !(-(1i64 << 20)..(1i64 << 20)).contains(&off) || (off & 3) != 0 {
        return Err(PolarError::InvalidInput(format!(
            "CBZ W out of range: frm={frm:#x} to={to:#x} off={off:#x}"
        )));
    }
    Ok(0x3400_0000 | ((((off >> 2) as u32) & 0x7ffff) << 5) | (rt & 31))
}

/// Encode `tbz wt, #0, to` from `frm`.
pub fn tbz0(rt: u32, frm: i64, to: i64) -> Result<u32> {
    let off = to - frm;
    if !(-(1i64 << 15)..(1i64 << 15)).contains(&off) || (off & 3) != 0 {
        return Err(PolarError::InvalidInput(format!(
            "TBZ0 out of range: frm={frm:#x} to={to:#x} off={off:#x}"
        )));
    }
    Ok(0x3600_0000 | ((((off >> 2) as u32) & 0x3fff) << 5) | (rt & 31))
}

/// Word width after relocating an AArch64 instruction (ADR / short conditional branches expand to 2).
#[inline]
pub fn instr_width_a64(w: u32) -> usize {
    if (w & 0x9f00_0000) == 0x1000_0000
        || (w & 0xff00_0010) == 0x5400_0000
        || matches!(w & 0x7e00_0000, 0x3400_0000 | 0x3600_0000)
    {
        2
    } else {
        1
    }
}

/// Relocate one AArch64 instruction from `old` to `new` using optional `targets` remapping.
pub fn relocate_a64_word(
    w: u32,
    old: u64,
    new: i64,
    targets: &BTreeMap<u64, i64>,
) -> Result<Vec<u32>> {
    use crate::match_ir::signed;
    let dest = |a: u64| targets.get(&a).copied().unwrap_or(a as i64);
    if (w & 0x7c00_0000) == 0x1400_0000 {
        let a = (old as i64 + signed(w & 0x03ff_ffff, 26) * 4) as u64;
        return Ok(vec![asm::b(new, dest(a))? | (w & 0x8000_0000)]);
    }
    if matches!(w & 0x9f00_0000, 0x1000_0000 | 0x9000_0000) {
        let imm = signed((((w >> 5) & 0x7ffff) << 2) | ((w >> 29) & 3), 21);
        if (w & 0x8000_0000) != 0 {
            let tgt = ((old & !0xfff) as i64) + (imm << 12);
            return Ok(vec![asm::adrp(w & 31, new, tgt)?]);
        }
        let a = (old as i64 + imm) as u64;
        let t = dest(a);
        return Ok(vec![
            asm::adrp(w & 31, new, t)?,
            asm::addi(w & 31, w & 31, (t & 0xfff) as u32, 0),
        ]);
    }
    if (w & 0xff00_0010) == 0x5400_0000 || matches!(w & 0x7e00_0000, 0x3400_0000 | 0x3600_0000) {
        let bits = if (w & 0x7e00_0000) == 0x3600_0000 {
            14u32
        } else {
            19u32
        };
        let mask = ((1u32 << bits) - 1) << 5;
        let a = (old as i64 + signed((w >> 5) & ((1u32 << bits) - 1), bits) * 4) as u64;
        let invert = if (w & 0xff00_0010) == 0x5400_0000 {
            1u32
        } else {
            0x0100_0000u32
        };
        return Ok(vec![
            ((w ^ invert) & !mask) | (2 << 5),
            asm::b(new + 4, dest(a))?,
        ]);
    }
    if (w & 0x3b00_0000) == 0x1800_0000 {
        return Err(PolarError::InvalidInput(format!(
            "unexpected literal load {w:#x} at {old:#x}"
        )));
    }
    Ok(vec![w])
}

/// Detect `movz xN, #0x500; movk xN, #0x2d0, lsl #32` (1280x720 packed size pair).
#[inline]
pub fn is_1280x720_size_pair(words: &[u32], i: usize) -> Option<u32> {
    let w = *words.get(i)?;
    let rd = w & 31;
    if (w & 0xffff_ffe0) == 0xd280_a000 && words.get(i + 1) == Some(&(0xf2c0_5a00 | rd)) {
        Some(rd)
    } else {
        None
    }
}

/// Encode `mov xd, #val` using `movz` plus up to three `movk` instructions.
pub fn mov_x_imm64(rd: u32, val: u64) -> Vec<u32> {
    let r = rd & 31;
    let mut out = vec![0xd280_0000 | (((val & 0xffff) as u32) << 5) | r];
    for shift in 1..4u32 {
        let half = ((val >> (shift * 16)) & 0xffff) as u32;
        if half != 0 {
            out.push(0xf280_0000 | (shift << 21) | (half << 5) | r);
        }
    }
    out
}

/// Encode `cbz xt, to` from `frm`.
pub fn cbz_x(rt: u32, frm: i64, to: i64) -> Result<u32> {
    let off = to - frm;
    if !(-(1i64 << 20)..(1i64 << 20)).contains(&off) || (off & 3) != 0 {
        return Err(PolarError::InvalidInput(format!(
            "CBZ X out of range: frm={frm:#x} to={to:#x} off={off:#x}"
        )));
    }
    Ok(0xb400_0000 | ((((off >> 2) as u32) & 0x7ffff) << 5) | (rt & 31))
}

/// Encode `cbnz xt, to` from `frm`.
pub fn cbnz_x(rt: u32, frm: i64, to: i64) -> Result<u32> {
    Ok(cbz_x(rt, frm, to)? | 0x0100_0000)
}

/// Encode `b.<cond> to` from `frm` (`cond` is the 4-bit ARM64 condition code).
pub fn b_cond(cond: u32, frm: i64, to: i64) -> Result<u32> {
    Ok(asm::beq(frm, to)? | (cond & 0xf))
}

/// Format a 32-bit word as 8 lowercase little-endian hex characters.
pub fn hex_word_le(w: u32) -> String {
    hex_bytes(&w.to_le_bytes())
}

/// Format bytes as lowercase hex.
pub fn hex_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// Decode an even-length hex string.
pub fn decode_hex(s: &str) -> Result<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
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

/// Tiny label-aware AArch64 assembler for patch-area stubs (`FRAME_STEP`, `STUBS`, HAL Basil).
///
/// Mirrors the `start, words, labels` closure pattern common to procedural `patches.py` files
/// while staying 100% deterministic and zero-unsafe.
pub struct LabelAsm {
    start: i64,
    items: Vec<AsmItem>,
    labels: BTreeMap<String, i64>,
}

type FixupFn = Box<dyn FnOnce(i64, &BTreeMap<String, i64>) -> Result<u32>>;

enum AsmItem {
    Word(u32),
    Fixup(FixupFn),
}

impl LabelAsm {
    pub fn new(start: i64) -> Self {
        Self {
            start,
            items: Vec::new(),
            labels: BTreeMap::new(),
        }
    }

    #[inline]
    pub fn pc(&self) -> i64 {
        self.start + 4 * (self.items.len() as i64)
    }

    pub fn label(&mut self, name: &str) {
        self.labels.insert(name.to_owned(), self.pc());
    }

    pub fn label_addr(&self, name: &str) -> Result<i64> {
        self.labels
            .get(name)
            .copied()
            .ok_or_else(|| PolarError::InvalidInput(format!("unknown stub label '{name}'")))
    }

    pub fn emit(&mut self, w: u32) {
        self.items.push(AsmItem::Word(w));
    }

    pub fn emit_all(&mut self, words: &[u32]) {
        for &w in words {
            self.items.push(AsmItem::Word(w));
        }
    }

    pub fn emit_fixup<F>(&mut self, f: F)
    where
        F: FnOnce(i64, &BTreeMap<String, i64>) -> Result<u32> + 'static,
    {
        self.items.push(AsmItem::Fixup(Box::new(f)));
    }

    pub fn emit_cstr_aligned(&mut self, name: &str, bytes_with_nul: &[u8]) {
        self.label(name);
        let mut padded = bytes_with_nul.to_vec();
        let pad = (4 - (padded.len() % 4)) % 4;
        padded.extend(std::iter::repeat_n(0u8, pad));
        for &chunk in padded.as_chunks::<4>().0 {
            self.emit(u32::from_le_bytes(chunk));
        }
    }

    pub fn emit_addr_label(&mut self, rd: u32, name: &str) {
        let n1 = name.to_owned();
        let n2 = name.to_owned();
        self.emit_fixup(move |pc, labels| {
            let t = labels
                .get(&n1)
                .copied()
                .ok_or_else(|| PolarError::InvalidInput(format!("unknown stub label '{n1}'")))?;
            asm::adrp(rd, pc, t)
        });
        self.emit_fixup(move |_pc, labels| {
            let t = labels
                .get(&n2)
                .copied()
                .ok_or_else(|| PolarError::InvalidInput(format!("unknown stub label '{n2}'")))?;
            Ok(asm::addi(rd, rd, (t & 0xfff) as u32, 0))
        });
    }

    pub fn emit_addr_abs(&mut self, rd: u32, target: i64) {
        self.emit_fixup(move |pc, _| asm::adrp(rd, pc, target));
        self.emit(asm::addi(rd, rd, (target & 0xfff) as u32, 0));
    }

    pub fn emit_b_label(&mut self, name: &str) {
        let n = name.to_owned();
        self.emit_fixup(move |pc, labels| {
            let t = labels
                .get(&n)
                .copied()
                .ok_or_else(|| PolarError::InvalidInput(format!("unknown stub label '{n}'")))?;
            asm::b(pc, t)
        });
    }

    pub fn emit_bl_label(&mut self, name: &str) {
        let n = name.to_owned();
        self.emit_fixup(move |pc, labels| {
            let t = labels
                .get(&n)
                .copied()
                .ok_or_else(|| PolarError::InvalidInput(format!("unknown stub label '{n}'")))?;
            asm::bl(pc, t)
        });
    }

    pub fn emit_b_cond_label(&mut self, cond: u32, name: &str) {
        let n = name.to_owned();
        self.emit_fixup(move |pc, labels| {
            let t = labels
                .get(&n)
                .copied()
                .ok_or_else(|| PolarError::InvalidInput(format!("unknown stub label '{n}'")))?;
            b_cond(cond, pc, t)
        });
    }

    pub fn emit_cbz_x_label(&mut self, rt: u32, name: &str) {
        let n = name.to_owned();
        self.emit_fixup(move |pc, labels| {
            let t = labels
                .get(&n)
                .copied()
                .ok_or_else(|| PolarError::InvalidInput(format!("unknown stub label '{n}'")))?;
            cbz_x(rt, pc, t)
        });
    }

    pub fn emit_cbnz_x_label(&mut self, rt: u32, name: &str) {
        let n = name.to_owned();
        self.emit_fixup(move |pc, labels| {
            let t = labels
                .get(&n)
                .copied()
                .ok_or_else(|| PolarError::InvalidInput(format!("unknown stub label '{n}'")))?;
            cbnz_x(rt, pc, t)
        });
    }

    pub fn emit_cbz_w_label(&mut self, rt: u32, name: &str) {
        let n = name.to_owned();
        self.emit_fixup(move |pc, labels| {
            let t = labels
                .get(&n)
                .copied()
                .ok_or_else(|| PolarError::InvalidInput(format!("unknown stub label '{n}'")))?;
            cbz_w(rt, pc, t)
        });
    }

    pub fn emit_tbz0_label(&mut self, rt: u32, name: &str) {
        let n = name.to_owned();
        self.emit_fixup(move |pc, labels| {
            let t = labels
                .get(&n)
                .copied()
                .ok_or_else(|| PolarError::InvalidInput(format!("unknown stub label '{n}'")))?;
            tbz0(rt, pc, t)
        });
    }

    pub fn emit_adrp_abs(&mut self, rd: u32, target: i64) {
        self.emit_fixup(move |pc, _| asm::adrp(rd, pc, target));
    }

    pub fn emit_cbnz_w_label(&mut self, rt: u32, name: &str) {
        let n = name.to_owned();
        self.emit_fixup(move |pc, labels| {
            let t = labels
                .get(&n)
                .copied()
                .ok_or_else(|| PolarError::InvalidInput(format!("unknown stub label '{n}'")))?;
            asm::cbnzw(rt, pc, t)
        });
    }

    /// Resolve all labels and emit words into `ctx`, returning `(resolved_labels)`.
    pub fn finish(self, ctx: &mut StubCtx<'_, '_>) -> Result<BTreeMap<String, i64>> {
        let mut pc = self.start;
        for item in self.items {
            let w = match item {
                AsmItem::Word(w) => w,
                AsmItem::Fixup(f) => f(pc, &self.labels)?,
            };
            ctx.emit(w);
            pc += 4;
        }
        Ok(self.labels)
    }
}

/// Built-in check: `engine_patches.check_lets_go_period_table`.
///
/// Verifies the relocated frame-period table behind the constructor's `ADRP`/`LDR` at
/// `start + 0xc0` begins with `(16_666_667u64, 33_333_334u64)` (1/60 s and 1/30 s in ns).
pub fn check_lets_go_period_table(module: &mut MatchImage<'_>, start: usize) -> MatchResult<()> {
    let at = start + 0xc0;
    if at + 8 > module.image.len() {
        return Err(MatchError(
            "the frame-period table load does not match".to_owned(),
        ));
    }
    let page_word = rd_u32(module.image, at);
    let load_word = rd_u32(module.image, at + 4);
    if (page_word & 0x9f00_0000) != 0x9000_0000 || (load_word & 0xffc0_0000) != 0xf940_0000 {
        return Err(MatchError(
            "the frame-period table load does not match".to_owned(),
        ));
    }
    let page_rd = page_word & 31;
    let load_rn = (load_word >> 5) & 31;
    if page_rd != load_rn {
        return Err(MatchError(
            "the frame-period table load does not match".to_owned(),
        ));
    }
    let page = adrp_page(page_word, at) as u64;
    let imm = (((load_word >> 10) & 0xfff) as u64) * 8;
    let got_addr = page + imm;
    let relocs = got_values(module.image);
    let Some(&table_u64) = relocs.get(&got_addr) else {
        return Err(MatchError(
            "the first two frame periods are not 16,666,667 and 33,333,334 ns".to_owned(),
        ));
    };
    let table = table_u64 as usize;
    let mut periods = [0u8; 16];
    periods[..8].copy_from_slice(&16_666_667u64.to_le_bytes());
    periods[8..].copy_from_slice(&33_333_334u64.to_le_bytes());
    if table < module.text_end || module.image.get(table..table + 16) != Some(&periods[..]) {
        return Err(MatchError(
            "the first two frame periods are not 16,666,667 and 33,333,334 ns".to_owned(),
        ));
    }
    Ok(())
}

/// Resolve a named built-in `MATCH_CUTS` check predicate from `patches.toml`.
pub fn check_by_name(name: &str) -> Result<CheckCutFn> {
    match name {
        "lets_go_period_table" => Ok(Arc::new(check_lets_go_period_table)),
        other => Err(PolarError::InvalidInput(format!(
            "unknown built-in match check '{other}'"
        ))),
    }
}

/// Primitive for procedural `FRAME_STEP` / `MATCH_FRAME_STEP` emitters (WU-5C.2).
pub fn frame_step_stub(
    ctx: &mut StubCtx<'_, '_>,
    site_off: usize,
    orig_word_hex: &str,
    why: &str,
    build: impl FnOnce(&mut LabelAsm, &StubCtx<'_, '_>) -> Result<()>,
) -> Result<()> {
    ctx.site(site_off, orig_word_hex, "frame step")?;
    let start = ctx.here();
    let mut la = LabelAsm::new(start);
    build(&mut la, ctx)?;
    la.finish(ctx)?;
    let br = asm::b(site_off as i64, start)?;
    ctx.put(site_off, &[br], why, "frame_step")
}

/// Primitive for matched `MATCH_FRAME_STEP` emitters (delegates to [`frame_step_stub`]).
pub fn matched_frame_step_stub(
    ctx: &mut StubCtx<'_, '_>,
    rel_off: usize,
    orig_word_hex: &str,
    why: &str,
    build: impl FnOnce(&mut LabelAsm, &StubCtx<'_, '_>) -> Result<()>,
) -> Result<()> {
    let site_off = ctx.base + rel_off;
    let label = format!("{why} [function match]");
    frame_step_stub(ctx, site_off, orig_word_hex, &label, build)
}

/// Primitive for standalone `STUBS` / `MATCH_STUBS` emitters (no state page required).
pub fn stub_branch(
    ctx: &mut StubCtx<'_, '_>,
    site_off: usize,
    orig_word_hex: &str,
    why: &str,
    build: impl FnOnce(&mut LabelAsm, &StubCtx<'_, '_>) -> Result<()>,
) -> Result<()> {
    ctx.site(site_off, orig_word_hex, "stub")?;
    let start = ctx.here();
    let mut la = LabelAsm::new(start);
    build(&mut la, ctx)?;
    la.finish(ctx)?;
    let br = asm::b(site_off as i64, start)?;
    ctx.put(site_off, &[br], why, "stub")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoders_and_hex_helpers() {
        assert_eq!(cmp_w_reg(8, 9), 0x6b09_011f);
        assert_eq!(cmp_x_imm(10, 12), 0xf100_315f);
        assert_eq!(mov_w_imm(2, 1), 0x5280_0022);
        assert_eq!(
            mov_x_imm64(0, 0x0102_0000_0003),
            vec![0xd280_0060, 0xf2c0_2040]
        );
        assert_eq!(cbz_x(9, 0x1000, 0x1010).ok(), Some(0xb400_0089));
        assert_eq!(cbnz_x(9, 0x1000, 0x1010).ok(), Some(0xb500_0089));
        assert_eq!(b_cond(1, 0x1000, 0x1010).ok(), Some(0x5400_0081));
        assert_eq!(hex_word_le(0xd503_201f), "1f2003d5");
        assert_eq!(
            decode_hex("1f2003d5").ok(),
            Some(vec![0x1f, 0x20, 0x03, 0xd5])
        );
    }
}
