//! Graphics-barrier `MATCH_STUBS['main']` rules ported from `dm/tools/engine_patches.py`.
//!
//! Covers:
//! - REDengine 3 4.04 & 3.x luminance histogram clear barriers
//! - Anvil indirect culling count barrier
//! - Snowdrop luminance histogram clear barrier
//! - Saber visibility barrier
//! - Unity 2019.3 SRP renderer cleanup after culling

use std::collections::{BTreeMap, BTreeSet};

use crate::asm;
use crate::engine::ue::{adrp_page, rd_u32};
use crate::match_ir::{adrp_add_target, is_pc_relative, signed, MatchError, MatchImage};
use crate::patch_nso::emit::StubCtx;
use polar_core::Result;

const RET_WORDS: [u32; 3] = [0xd65f_03c0, 0xd65f_0bff, 0xd65f_0fff];

fn hex_le(w: u32) -> String {
    let b = w.to_le_bytes();
    format!("{:02x}{:02x}{:02x}{:02x}", b[0], b[1], b[2], b[3])
}

fn adrp_of(w: u32, pc: usize) -> Option<(u32, usize)> {
    if (w & 0x9f00_0000) == 0x9000_0000 {
        Some((w & 31, adrp_page(w, pc) as usize))
    } else {
        None
    }
}

fn ldr64_of(w: u32) -> Option<(u32, u32, usize)> {
    if (w & 0xffc0_0000) == 0xf940_0000 {
        Some((w & 31, (w >> 5) & 31, (((w >> 10) & 0xfff) * 8) as usize))
    } else {
        None
    }
}

fn bl_target(w: u32, pc: usize) -> Option<usize> {
    if (w & 0xfc00_0000) != 0x9400_0000 {
        return None;
    }
    let t = pc as i64 + signed(w & 0x03ff_ffff, 26) * 4;
    if t >= 0 {
        Some(t as usize)
    } else {
        None
    }
}

fn b_or_bl_target(w: u32, pc: usize) -> Option<(usize, bool)> {
    if (w & 0x7c00_0000) != 0x1400_0000 {
        return None;
    }
    let t = pc as i64 + signed(w & 0x03ff_ffff, 26) * 4;
    if t >= 0 {
        Some((t as usize, (w >> 31) != 0))
    } else {
        None
    }
}

fn words_bytes(ws: &[u32]) -> Vec<u8> {
    let mut b = Vec::with_capacity(ws.len() * 4);
    for &w in ws {
        b.extend_from_slice(&w.to_le_bytes());
    }
    b
}

fn unique_cstr_after(
    img: &[u8],
    text_end: usize,
    sym: &[u8],
) -> std::result::Result<usize, MatchError> {
    let mut needle = Vec::with_capacity(sym.len() + 1);
    needle.extend_from_slice(sym);
    needle.push(0);
    let pos = memchr::memmem::find(&img[text_end..], &needle)
        .map(|r| text_end + r)
        .ok_or_else(|| MatchError(format!("missing {} string", String::from_utf8_lossy(sym))))?;
    if memchr::memmem::find(&img[pos + 1..], &needle).is_some() {
        return Err(MatchError(format!(
            "non-unique {} string",
            String::from_utf8_lossy(sym)
        )));
    }
    Ok(pos)
}

// =========================================================================
// 1. REDengine 3 4.04 luminance histogram clear barrier
// =========================================================================

pub struct RedEngineHist404 {
    pub clear_fn: usize,
    pub ret_off: usize,
    pub barrier_fn: usize,
}

pub fn locate_redengine_hist_404(
    module: &MatchImage<'_>,
) -> std::result::Result<RedEngineHist404, MatchError> {
    let img = module.image;
    let text_end = module.text_end;
    let n_words = text_end / 4;
    let s_off = unique_cstr_after(img, text_end, b"nvnCommandBufferBarrier")?;
    let lo = (s_off & 0xfff) as u32;
    let add_pat = (0x9100_0021 | (lo << 10)).to_le_bytes();
    let mut refs = Vec::new();
    let mut pos = 4usize;
    while let Some(r) = memchr::memmem::find(&img[pos..text_end], &add_pat) {
        let p = pos + r;
        pos = p + 1;
        if (p & 3) == 0 {
            let i = (p - 4) / 4;
            if (rd_u32(img, i * 4) & 0x9f00_001f) == 0x9000_0001
                && adrp_add_target(img, i * 4) == Some(s_off as u64)
            {
                refs.push(i);
            }
        }
    }
    if refs.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 nvnCommandBufferBarrier ref, got {}",
            refs.len()
        )));
    }
    let ref_i = refs[0];
    let mut call_i = None;
    for k in (ref_i + 2)..n_words.min(ref_i + 14) {
        let w = rd_u32(img, k * 4);
        if (w & 0xffff_fc1f) == 0xd63f_0000 || (w & 0xfc00_0000) == 0x9400_0000 {
            call_i = Some(k);
            break;
        }
        if is_pc_relative(w) || RET_WORDS.contains(&w) || (w & 0xffff_fc1f) == 0xd61f_0000 {
            break;
        }
    }
    let call_i = call_i
        .ok_or_else(|| MatchError("no GetProcAddress call after barrier string".to_owned()))?;
    let mut bar_slot = None;
    let mut is_got = false;
    let mut adrp_pg: BTreeMap<u32, usize> = BTreeMap::new();
    let mut got_addr: BTreeMap<u32, usize> = BTreeMap::new();
    for k in (call_i + 1)..n_words.min(call_i + 18) {
        let w = rd_u32(img, k * 4);
        if is_pc_relative(w)
            || matches!(w & 0xffff_fc1f, 0xd63f_0000 | 0xd61f_0000)
            || RET_WORDS.contains(&w)
        {
            break;
        }
        if let Some((r, pg)) = adrp_of(w, k * 4) {
            adrp_pg.insert(r, pg);
            got_addr.remove(&r);
        } else if let Some((rd, rn, off)) = ldr64_of(w) {
            if let Some(&pg) = adrp_pg.get(&rn) {
                got_addr.insert(rd, pg + off);
            } else {
                got_addr.remove(&rd);
            }
            adrp_pg.remove(&rd);
        } else if (w & 0xffc0_001f) == 0xf900_0000 {
            let rn = (w >> 5) & 31;
            let off = (((w >> 10) & 0xfff) * 8) as usize;
            if off == 0 {
                if let Some(&ga) = got_addr.get(&rn) {
                    bar_slot = Some(ga);
                    is_got = true;
                    break;
                }
            }
            if let Some(&pg) = adrp_pg.get(&rn) {
                bar_slot = Some(pg + off);
                is_got = false;
                break;
            }
        }
    }
    let bar_slot =
        bar_slot.ok_or_else(|| MatchError("cannot locate barrier proc slot".to_owned()))?;
    let mut barriers = Vec::new();
    for (&fn_s, &fn_e) in &module.functions {
        if !(0x18..=0x50).contains(&(fn_e - fn_s)) {
            continue;
        }
        let n_fw = (fn_e - fn_s) / 4;
        let fw = |k: usize| rd_u32(img, fn_s + 4 * k);
        let last = fw(n_fw - 1);
        if (last & 0xffff_fc1f) != 0xd61f_0000 {
            continue;
        }
        let tail_reg = (last >> 5) & 31;
        if tail_reg == 31 || !(0..n_fw).any(|k| fw(k) == 0x5280_0421) {
            continue;
        }
        if !(0..n_fw - 1).any(|k| (fw(k) & 0xffff_fc1f) == 0x9101_0000 && ((fw(k) >> 5) & 31) != 31)
        {
            continue;
        }
        let mut bl_count = 0usize;
        let mut bad = false;
        let mut b_adrp: BTreeMap<u32, usize> = BTreeMap::new();
        let mut b_got: BTreeSet<u32> = BTreeSet::new();
        let mut b_fn: BTreeSet<u32> = BTreeSet::new();
        for k in 0..(n_fw - 1) {
            let w = fw(k);
            if (w & 0xfc00_0000) == 0x9400_0000 {
                bl_count += 1;
                for r in 0..19 {
                    b_adrp.remove(&r);
                    b_got.remove(&r);
                    b_fn.remove(&r);
                }
                continue;
            }
            if is_pc_relative(w)
                || matches!(w & 0xffff_fc1f, 0xd63f_0000 | 0xd61f_0000)
                || RET_WORDS.contains(&w)
            {
                bad = true;
                break;
            }
            if let Some((r, pg)) = adrp_of(w, fn_s + 4 * k) {
                b_adrp.insert(r, pg);
                b_got.remove(&r);
                b_fn.remove(&r);
            } else if let Some((rd, rn, off)) = ldr64_of(w) {
                if is_got {
                    if off == 0 && b_got.contains(&rn) {
                        b_fn.insert(rd);
                        b_got.remove(&rd);
                    } else if b_adrp.get(&rn).is_some_and(|&pg| pg + off == bar_slot) {
                        b_got.insert(rd);
                        b_fn.remove(&rd);
                    } else {
                        b_got.remove(&rd);
                        b_fn.remove(&rd);
                    }
                } else if b_adrp.get(&rn).is_some_and(|&pg| pg + off == bar_slot) {
                    b_fn.insert(rd);
                } else {
                    b_fn.remove(&rd);
                }
                b_adrp.remove(&rd);
            }
        }
        if !bad && bl_count == 1 && b_fn.contains(&tail_reg) {
            barriers.push(fn_s);
        }
    }
    if barriers.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 Barrier0x21 wrapper, got {}",
            barriers.len()
        )));
    }
    let barrier_fn = barriers[0];
    let has_vtable68_1d = |start_pc: usize, end_pc: usize| -> bool {
        let mut has2 = false;
        let mut has3 = false;
        let mut p = start_pc;
        while p + 4 <= end_pc {
            let w = rd_u32(img, p);
            if matches!(w, 0x5280_0022 | 0x3200_03e2) {
                has2 = true;
            }
            if matches!(w, 0x5280_0023 | 0x3200_03e3) {
                has3 = true;
            }
            p += 4;
        }
        if !(has2 && has3) {
            return false;
        }
        let mut p = start_pc;
        while p + 12 <= end_pc {
            let w0 = rd_u32(img, p);
            if (w0 & 0xffff_ffe0) == 0xf940_0000 {
                let d = w0 & 31;
                if d != 31
                    && rd_u32(img, p + 4) == (0xf940_3400 | (d << 5) | d)
                    && rd_u32(img, p + 8) == (0xd63f_0000 | (d << 5))
                {
                    return true;
                }
            }
            p += 4;
        }
        false
    };
    let is_clear_buffer = |fn_s: usize| -> bool {
        let Some(&fn_e) = module.functions.get(&fn_s) else {
            return false;
        };
        if !(0x40..=0x200).contains(&(fn_e - fn_s)) || rd_u32(img, fn_e - 4) != 0xd65f_03c0 {
            return false;
        }
        for pc in (fn_s..fn_e - 4).step_by(4) {
            let w = rd_u32(img, pc);
            if RET_WORDS.contains(&w) || (w & 0xffff_fc1f) == 0xd61f_0000 {
                return false;
            }
            if (w & 0xfc00_0000) == 0x9400_0000 {
                continue;
            }
            if let Some((_, d)) = crate::match_ir::relative_branch(w) {
                let t = pc as i64 + d;
                if !(fn_s as i64 <= t && t < fn_e as i64) {
                    return false;
                }
            }
        }
        if !has_vtable68_1d(fn_s, fn_e) {
            return false;
        }
        let n_fw = (fn_e - fn_s) / 4;
        for i in 0..n_fw {
            let w = rd_u32(img, fn_s + 4 * i);
            if (w & 0xffff_fc00) != 0x5302_7c00 {
                continue;
            }
            let ra = w & 31;
            for j in (i + 1)..n_fw.min(i + 6) {
                let wj = rd_u32(img, fn_s + 4 * j);
                if (wj & 0xffff_fc00) == 0x1100_fc00 && ((wj >> 5) & 31) == ra {
                    let rc = wj & 31;
                    for m in (j + 1)..n_fw.min(j + 6) {
                        let wm = rd_u32(img, fn_s + 4 * m);
                        if (wm & 0xffff_fc1f) == 0x5306_7c01 && ((wm >> 5) & 31) == rc {
                            return true;
                        }
                    }
                }
            }
        }
        false
    };
    let mut clear_hits = BTreeSet::new();
    for i in 0..n_words {
        let pc = i * 4;
        if bl_target(rd_u32(img, pc), pc) == Some(barrier_fn) {
            if let Some((cfn, _)) = module.fn_of(pc) {
                for p in (cfn..pc).step_by(4) {
                    if let Some(callee) = bl_target(rd_u32(img, p), p) {
                        if is_clear_buffer(callee) && has_vtable68_1d(p + 4, pc) {
                            clear_hits.insert(callee);
                        }
                    }
                }
            }
        }
    }
    if clear_hits.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 ClearBuffer helper, got {}",
            clear_hits.len()
        )));
    }
    let clear_fn = clear_hits.into_iter().next().unwrap_or(0);
    let ret_off = (module.functions[&clear_fn] - 4) - clear_fn;
    if (barrier_fn as i64 - (clear_fn + ret_off) as i64).abs() >= 0x800_0000 {
        return Err(MatchError(
            "Barrier0x21 out of range from ClearBuffer".to_owned(),
        ));
    }
    Ok(RedEngineHist404 {
        clear_fn,
        ret_off,
        barrier_fn,
    })
}

pub fn emit_redengine_hist_404(ctx: &mut StubCtx<'_, '_>, m: &RedEngineHist404) -> Result<()> {
    let ret_off = m.clear_fn + m.ret_off;
    ctx.site(ret_off, "c0035fd6", "stub")?;
    let b = asm::b(ret_off as i64, m.barrier_fn as i64)?;
    ctx.put(
        ret_off,
        &[b],
        "REDengine 3 ClearBuffer: tail-call nvnCommandBufferBarrier(0x21) after compute clear [function match]",
        "stub",
    )
}

// =========================================================================
// 2. REDengine 3.x luminance histogram clear barrier
// =========================================================================

pub struct RedEngineHist3x {
    pub fn_start: usize,
    pub fill_off: usize,
    pub dev_off: usize,
    pub lookup_off: usize,
    pub barrier_off: usize,
    pub lookup: [u32; 9],
}

pub fn locate_redengine_hist_3x(
    module: &MatchImage<'_>,
) -> std::result::Result<RedEngineHist3x, MatchError> {
    let img = module.image;
    let text_end = module.text_end;
    let pat = [0x21u8, 0x04, 0x80, 0x52, 0x00, 0x01, 0x3f, 0xd6];
    let mut hits = Vec::new();
    let mut pos = 0usize;
    while let Some(r) = memchr::memmem::find(&img[pos..text_end], &pat) {
        let idx = pos + r;
        pos = idx + 4;
        if idx < 48 {
            continue;
        }
        let Some((fn_s, fn_e)) = module.fn_of(idx) else {
            continue;
        };
        if fn_e - fn_s < 0x4000 || idx - fn_s < 0x80 {
            continue;
        }
        let w_add = rd_u32(img, idx - 12);
        let w_bar_adrp = rd_u32(img, idx - 8);
        let w_bar_ldr = rd_u32(img, idx - 4);
        if w_add != 0x9101_0100
            || (w_bar_adrp & 0x9f00_001f) != 0x9000_0008
            || (w_bar_ldr & 0xffc0_03ff) != 0xf940_0108
        {
            continue;
        }
        let mut lu = [0u32; 9];
        for (i, slot) in lu.iter_mut().enumerate() {
            *slot = rd_u32(img, idx - 48 + 4 * i);
        }
        if !((lu[0] & 0xffe0_001f) == 0x5280_0009
            && lu[1] == 0x72a0_0029
            && lu[2] == 0x5284_5e0a
            && lu[3] == 0xb869_6909
            && lu[4] == 0x5100_0529
            && lu[5] == 0x9baa_2128
            && (lu[6] & 0xffe0_001f) == 0x5280_0009
            && lu[7] == 0x72a0_0ec9
            && lu[8] == 0xf869_6908)
        {
            continue;
        }
        let lo = fn_s.max(idx.saturating_sub(0x160));
        let mut fill_hits = Vec::new();
        let mut off = idx - 48 - 28;
        while off >= lo {
            if rd_u32(img, off) == 0xd63f_0100 {
                let p0 = rd_u32(img, off + 4);
                let p1 = rd_u32(img, off + 8);
                let p2 = rd_u32(img, off + 12);
                let p3 = rd_u32(img, off + 16);
                let p4 = rd_u32(img, off + 20);
                let p5 = rd_u32(img, off + 24);
                if (p0 & 0xffc0_03ff) == 0x9100_03e0
                    && p1 == 0x2a1f_03e1
                    && (p2 & 0xffc0_03ff) == 0xb900_03ff
                    && (p3 & 0xfc00_0000) == 0x9400_0000
                    && (p4 & 0x9f00_001f) == 0x9000_0008
                    && (p5 & 0xffc0_03ff) == 0xf940_0108
                {
                    let pre_lo = fn_s.max(off.saturating_sub(40));
                    let n_pre = (off - pre_lo) / 4;
                    let mut last_vt = None;
                    for k in 0..n_pre.saturating_sub(1) {
                        if rd_u32(img, pre_lo + 4 * k) == 0xf940_0008
                            && rd_u32(img, pre_lo + 4 * k + 4) == 0xf940_3508
                        {
                            last_vt = Some(k);
                        }
                    }
                    if let Some(vt) = last_vt {
                        let tail_start = vt + 2;
                        let bad = (tail_start..n_pre).any(|k| {
                            let u = rd_u32(img, pre_lo + 4 * k);
                            is_pc_relative(u) || RET_WORDS.contains(&u)
                        });
                        if !bad
                            && (tail_start..n_pre)
                                .any(|k| rd_u32(img, pre_lo + 4 * k) == 0x3200_03e2)
                            && (tail_start..n_pre)
                                .any(|k| rd_u32(img, pre_lo + 4 * k) == 0x3200_03e3)
                            && (tail_start..n_pre)
                                .any(|k| (rd_u32(img, pre_lo + 4 * k) & 0xffe0_ffff) == 0x2a00_03e1)
                        {
                            fill_hits.push(off);
                        }
                    }
                }
            }
            if off < 4 {
                break;
            }
            off -= 4;
        }
        if fill_hits.len() == 1 {
            hits.push(RedEngineHist3x {
                fn_start: fn_s,
                fill_off: fill_hits[0] - fn_s,
                dev_off: fill_hits[0] + 20 - fn_s,
                lookup_off: idx - 48 - fn_s,
                barrier_off: idx - 8 - fn_s,
                lookup: lu,
            });
        }
    }
    if hits.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 REDengine 3.x histogram site, got {}",
            hits.len()
        )));
    }
    Ok(hits.remove(0))
}

pub fn emit_redengine_hist_3x(ctx: &mut StubCtx<'_, '_>, m: &RedEngineHist3x) -> Result<()> {
    let base = m.fn_start;
    let fill_call = base + m.fill_off;
    let lookup_off = base + m.lookup_off;
    let barrier_off = base + m.barrier_off;
    let mut lu_hex = String::new();
    for b in words_bytes(&m.lookup) {
        lu_hex.push_str(&format!("{b:02x}"));
    }
    lu_hex.push_str("00010191");
    ctx.site(fill_call, "00013fd6", "stub")?;
    ctx.site(lookup_off, &lu_hex, "stub")?;
    ctx.site(barrier_off + 8, "2104805200013fd6", "stub")?;
    let device_state = ctx.address(base + m.dev_off, None, "stub")? as i64;
    let barrier = ctx.address(barrier_off, None, "stub")? as i64;
    let start = ctx.here();
    ctx.emit(asm::stp_pre(0, 1, 31, -0x30));
    ctx.emit(asm::stp(2, 3, 31, 0x10));
    ctx.emit(asm::stp(8, 30, 31, 0x20));
    let adrp1 = asm::adrp(8, ctx.here(), device_state)?;
    ctx.emit(adrp1);
    ctx.emit(asm::ldrx(8, 8, ((device_state & 0xfff) / 8) as u32));
    for w in m.lookup {
        ctx.emit(w);
    }
    ctx.emit(asm::addi(0, 8, 0x40, 0));
    let adrp2 = asm::adrp(8, ctx.here(), barrier)?;
    ctx.emit(adrp2);
    ctx.emit(asm::ldrx(8, 8, ((barrier & 0xfff) / 8) as u32));
    ctx.emit(0x5280_0421);
    ctx.emit(asm::blr(8));
    ctx.emit(asm::ldp(8, 30, 31, 0x20));
    ctx.emit(asm::ldp(2, 3, 31, 0x10));
    ctx.emit(asm::ldp_post(0, 1, 31, 0x30));
    ctx.emit(asm::br(8));
    let bl = asm::bl(fill_call as i64, start)?;
    ctx.put(
        fill_call,
        &[bl],
        "REDengine 3 histogram: wait for luminance histogram clear before dispatching fill [function match]",
        "stub",
    )
}

// =========================================================================
// 3. Anvil indirect culling count barrier
// =========================================================================

pub struct AnvilCullBarrier {
    pub caller_start: usize,
    pub clear_call: usize,
    pub cull_call: usize,
    pub ctx_reg: u32,
    pub cmd_off: usize,
    pub cbuf_off: usize,
    pub barrier: usize,
    pub clear: usize,
    pub cull: usize,
}

fn anvil_nvn_global(
    img: &[u8],
    text_end: usize,
    sym: &[u8],
) -> std::result::Result<usize, MatchError> {
    let pos = unique_cstr_after(img, text_end, sym)?;
    let n_words = text_end / 4;
    let mut refs = Vec::new();
    for i in 0..n_words.saturating_sub(1) {
        if (rd_u32(img, 4 * i) & 0x9f00_0000) == 0x9000_0000
            && adrp_add_target(img, 4 * i) == Some(pos as u64)
        {
            refs.push(i);
        }
    }
    if refs.len() != 1 {
        return Err(MatchError("Anvil: non-unique sym ref".to_owned()));
    }
    let ri = refs[0];
    let call_i = ((ri + 1)..n_words.saturating_sub(2).min(ri + 10))
        .find(|&j| {
            let w = rd_u32(img, 4 * j);
            (w & 0xfc00_0000) == 0x9400_0000 || (w & 0xffff_fc1f) == 0xd63f_0000
        })
        .ok_or_else(|| MatchError("Anvil: no GetProcAddress call".to_owned()))?;
    let mut stores = Vec::new();
    for j in (call_i + 1)..n_words.saturating_sub(1).min(call_i + 10) {
        let w = rd_u32(img, 4 * j);
        if (w & 0xfc00_0000) == 0x9400_0000 || (w & 0xffff_fc1f) == 0xd63f_0000 {
            break;
        }
        if let Some((rd, page)) = adrp_of(w, 4 * j) {
            for k in (j + 1)..n_words.min(j + 6) {
                let u = rd_u32(img, 4 * k);
                if (u & 0xffc0_001f) == 0xf900_0000 && ((u >> 5) & 31) == rd {
                    stores.push(page + (((u >> 10) & 0xfff) * 8) as usize);
                    break;
                }
            }
        }
    }
    if stores.len() != 1 {
        return Err(MatchError("Anvil: non-unique global store".to_owned()));
    }
    Ok(stores[0])
}

fn anvil_loads_global(
    img: &[u8],
    fn_start: usize,
    n_fw: usize,
    target_addr: usize,
    idx: usize,
) -> Option<(usize, u32)> {
    let (rd, pg) = adrp_of(rd_u32(img, fn_start + 4 * idx), fn_start + 4 * idx)?;
    if pg != (target_addr & !0xfff) {
        return None;
    }
    let lo = (target_addr & 0xfff) / 8;
    for j in (idx + 1)..n_fw.min(idx + 6) {
        let u = rd_u32(img, fn_start + 4 * j);
        if (u & 0xffc0_0000) == 0xf940_0000
            && ((u >> 5) & 31) == rd
            && (((u >> 10) & 0xfff) as usize) == lo
        {
            return Some((j, u & 31));
        }
        if (u & 0x7c00_0000) == 0x1400_0000 || (u & 0xfe00_0000) == 0xd600_0000 {
            break;
        }
    }
    None
}

fn anvil_1d_dispatch_info(
    img: &[u8],
    fn_start: usize,
    fn_end: usize,
    disp_g: usize,
    bar_g: usize,
) -> Option<(u32, usize, usize)> {
    let n_fw = (fn_end - fn_start) / 4;
    let fw = |k: usize| rd_u32(img, fn_start + 4 * k);
    let mut hits = Vec::new();
    for i in 6..n_fw.saturating_sub(6) {
        let Some((lo_j, fn_reg)) = anvil_loads_global(img, fn_start, n_fw, disp_g, i) else {
            continue;
        };
        let win_hi = n_fw.min(lo_j + 6);
        let win = |p: &dyn Fn(u32) -> bool| (i..win_hi).any(|k| p(fw(k)));
        if !win(&|u| matches!(u, 0x3200_03e2 | 0x5280_0022))
            || !win(&|u| matches!(u, 0x3200_03e3 | 0x5280_0023))
            || !win(&|u| u == (0xd63f_0000 | (fn_reg << 5)))
        {
            continue;
        }
        let cbuf_loads: Vec<u32> = (i..win_hi)
            .filter_map(|k| {
                let u = fw(k);
                if (u & 0xffc0_001f) == 0xf940_0000 && ((u >> 5) & 31) != fn_reg {
                    Some(u)
                } else {
                    None
                }
            })
            .collect();
        if cbuf_loads.len() != 1 {
            continue;
        }
        let wrap_reg = (cbuf_loads[0] >> 5) & 31;
        let cbuf_off = (((cbuf_loads[0] >> 10) & 0xfff) * 8) as usize;
        if fw(i - 1) != (0xf900_101f | (wrap_reg << 5)) {
            continue;
        }
        let cbnz_w = fw(i - 2);
        if (cbnz_w & 0xff00_001f) != 0x3500_0001 {
            continue;
        }
        let bar_i_s = (i - 2) as i64 + signed((cbnz_w >> 5) & 0x7ffff, 19);
        if !(0 <= bar_i_s && (bar_i_s as usize) + 4 <= n_fw) {
            continue;
        }
        let bar_i = bar_i_s as usize;
        let Some((bar_lo, bar_reg)) = anvil_loads_global(img, fn_start, n_fw, bar_g, bar_i) else {
            continue;
        };
        let bwin_hi = n_fw.min(bar_lo + 3);
        let want_cbuf = 0xf940_0000 | (((cbuf_off / 8) as u32) << 10) | (wrap_reg << 5);
        if !(bar_i..bwin_hi).any(|k| fw(k) == want_cbuf)
            || !(bar_i..bwin_hi).any(|k| fw(k) == (0xd63f_0000 | (bar_reg << 5)))
        {
            continue;
        }
        let pre_lo = i.saturating_sub(9);
        let pre_hi = i - 3;
        let Some(wrap_k) =
            (pre_lo..pre_hi).find(|&k| (fw(k) & 0xffff_fc1f) == (0xf940_0000 | wrap_reg))
        else {
            continue;
        };
        if wrap_k == pre_lo {
            continue;
        }
        let t_reg = (fw(wrap_k) >> 5) & 31;
        let cmd_ldr = fw(wrap_k - 1);
        if (cmd_ldr & 0xffc0_001f) != (0xf940_0000 | t_reg) {
            continue;
        }
        hits.push((
            (cmd_ldr >> 5) & 31,
            (((cmd_ldr >> 10) & 0xfff) * 8) as usize,
            cbuf_off,
        ));
    }
    if hits.len() == 1 {
        Some(hits[0])
    } else {
        None
    }
}

pub fn locate_anvil_cull_barrier(
    module: &mut MatchImage<'_>,
) -> std::result::Result<AnvilCullBarrier, MatchError> {
    let img = module.image;
    let text_end = module.text_end;
    let n_words = text_end / 4;
    let layout_pos = unique_cstr_after(img, text_end, b"FillBatchInstanceBufferLayout")?;
    let bar_g = anvil_nvn_global(img, text_end, b"nvnCommandBufferBarrier")?;
    let disp_g = anvil_nvn_global(img, text_end, b"nvnCommandBufferDispatchCompute")?;
    let layout_refs: Vec<usize> = (0..n_words.saturating_sub(1))
        .filter_map(|i| {
            if (rd_u32(img, 4 * i) & 0x9f00_0000) == 0x9000_0000
                && adrp_add_target(img, 4 * i) == Some(layout_pos as u64)
            {
                Some(4 * i)
            } else {
                None
            }
        })
        .collect();
    if layout_refs.len() != 1 {
        return Err(MatchError("Anvil: non-unique layout ref".to_owned()));
    }
    let ctor = module
        .fn_of(layout_refs[0])
        .ok_or_else(|| MatchError("Anvil: layout ref outside fn".to_owned()))?
        .0;
    let mut ctor_callers = BTreeSet::new();
    for i in 0..n_words {
        if bl_target(rd_u32(img, 4 * i), 4 * i) == Some(ctor) {
            if let Some((s, _)) = module.fn_of(4 * i) {
                ctor_callers.insert(s);
            }
        }
    }
    let mut clear_hits = Vec::new();
    for s in ctor_callers {
        let e = module.functions[&s];
        if let Some((bctx, cmd_off, cbuf_off)) = anvil_1d_dispatch_info(img, s, e, disp_g, bar_g) {
            if (19..=28).contains(&bctx)
                && (0..24.min((e - s) / 4)).any(|k| rd_u32(img, s + 4 * k) == (0xaa01_03e0 | bctx))
            {
                clear_hits.push((s, cmd_off, cbuf_off));
            }
        }
    }
    if clear_hits.len() != 1 {
        return Err(MatchError("Anvil: expected 1 clear binder".to_owned()));
    }
    let (clear_start, cmd_off, cbuf_off) = clear_hits[0];
    let mut pass_hits = Vec::new();
    for i in 0..n_words {
        if bl_target(rd_u32(img, 4 * i), 4 * i) != Some(clear_start) {
            continue;
        }
        let Some((cs, ce)) = module.fn_of(4 * i) else {
            continue;
        };
        let n_fw = (ce - cs) / 4;
        let ci = (4 * i - cs) / 4;
        let fw = |k: usize| rd_u32(img, cs + 4 * k);
        let pre_lo = ci.saturating_sub(8);
        if !(pre_lo..ci).any(|k| fw(k) == 0xaa1f_03e5)
            || !(pre_lo..ci).any(|k| fw(k) == 0xaa1f_03e6)
        {
            continue;
        }
        let ctx_moves: Vec<u32> = (pre_lo..ci)
            .filter_map(|k| {
                let u = fw(k);
                let src = (u >> 16) & 31;
                if (u & 0xffe0_ffff) == 0xaa00_03e1 && (19..=28).contains(&src) {
                    Some(src)
                } else {
                    None
                }
            })
            .collect();
        if ctx_moves.len() != 1 || ci + 1 >= n_fw {
            continue;
        }
        let ctx_reg = ctx_moves[0];
        let post_w = fw(ci + 1);
        if matches!(post_w & 0x7e00_001f, 0x3400_0000 | 0x3600_0000) {
            continue;
        }
        let Some(post_ins) = module.md.disasm_word(post_w, (cs + 4 * (ci + 1)) as u64) else {
            continue;
        };
        let reads_bad = post_ins.regs_read.iter().any(|&r| {
            matches!(
                module.md.reg_name(r),
                "x0" | "w0" | "x1" | "w1" | "x8" | "w8"
            )
        });
        if reads_bad {
            continue;
        }
        let mut cull_matches = Vec::new();
        for k in (ci + 1)..n_fw.min(ci + 24) {
            if anvil_loads_global(img, cs, n_fw, bar_g, k).is_some() {
                break;
            }
            let Some(tgt) = bl_target(fw(k), cs + 4 * k) else {
                continue;
            };
            if tgt == clear_start {
                continue;
            }
            let Some(&te) = module.functions.get(&tgt) else {
                continue;
            };
            let has_x2 = ((ci + 1).max(k.saturating_sub(6))..k)
                .any(|j| fw(j) == (0xaa00_03e2 | (ctx_reg << 16)));
            if !has_x2 {
                continue;
            }
            if anvil_1d_dispatch_info(img, tgt, te, disp_g, bar_g)
                .is_some_and(|info| info.1 == cmd_off && info.2 == cbuf_off)
            {
                cull_matches.push((4 * k, tgt));
            }
        }
        if cull_matches.len() == 1 {
            pass_hits.push(AnvilCullBarrier {
                caller_start: cs,
                clear_call: 4 * ci,
                cull_call: cull_matches[0].0,
                ctx_reg,
                cmd_off,
                cbuf_off,
                barrier: bar_g,
                clear: clear_start,
                cull: cull_matches[0].1,
            });
        }
    }
    if pass_hits.len() != 1 {
        return Err(MatchError(
            "Anvil: expected 1 indirect culling pass".to_owned(),
        ));
    }
    Ok(pass_hits.remove(0))
}

pub fn emit_anvil_cull_barrier(ctx: &mut StubCtx<'_, '_>, m: &AnvilCullBarrier) -> Result<()> {
    let clear_call = m.caller_start + m.clear_call;
    let cull_call = m.caller_start + m.cull_call;
    ctx.site(
        clear_call,
        &hex_le(asm::bl(clear_call as i64, m.clear as i64)?),
        "stub",
    )?;
    ctx.site(
        cull_call,
        &hex_le(asm::bl(cull_call as i64, m.cull as i64)?),
        "stub",
    )?;
    let entry = ctx.here();
    ctx.emit(asm::stp_pre(31, 30, 31, -16));
    let b1 = asm::bl(ctx.here(), m.clear as i64)?;
    ctx.emit(b1);
    ctx.emit(asm::ldrx(8, m.ctx_reg, (m.cmd_off / 8) as u32));
    ctx.emit(asm::ldrx(8, 8, 0));
    ctx.emit(asm::ldrx(0, 8, (m.cbuf_off / 8) as u32));
    ctx.emit(0x5280_0221);
    let a = asm::adrp(8, ctx.here(), m.barrier as i64)?;
    ctx.emit(a);
    ctx.emit(asm::ldrx(8, 8, ((m.barrier & 0xfff) / 8) as u32));
    ctx.emit(asm::blr(8));
    ctx.emit(asm::ldp_post(31, 30, 31, 16));
    ctx.emit(asm::br(30));
    let bl = asm::bl(clear_call as i64, entry)?;
    ctx.put(
        clear_call,
        &[bl],
        "Anvil: order the indirect count clear before culling [function match]",
        "stub",
    )
}

// =========================================================================
// 4. Snowdrop luminance histogram clear barrier
// =========================================================================

pub struct SnowdropHistBarrier {
    pub comp_fn: usize,
    pub clear_call: usize,
    pub fill_call: usize,
    pub ctx_reg: u32,
    pub disp_reg: u32,
    pub fill_disp_reg: u32,
    pub cbuf_off: usize,
    pub bar_got: usize,
}

pub fn locate_snowdrop_hist_barrier(
    module: &mut MatchImage<'_>,
) -> std::result::Result<SnowdropHistBarrier, MatchError> {
    let img = module.image;
    let text_end = module.text_end;
    let n_words = text_end / 4;
    let syms: [&[u8]; 6] = [
        b"shaders/modules/graphics/postfx/hdr/histogram_compute_clear.mshader",
        b"shaders/modules/graphics/postfx/hdr/histogram_compute.mshader",
        b"Gfx_Histogram/ComputeBuffer",
        b"Gfx_Histogram/Staging",
        b"nvnCommandBufferBarrier",
        b"nvnCommandBufferDispatchCompute",
    ];
    let mut pos_map = [0usize; 6];
    for (i, &sym) in syms.iter().enumerate() {
        pos_map[i] = unique_cstr_after(img, text_end, sym)?;
    }
    let mut pg_targets: BTreeMap<usize, Vec<(usize, u32)>> = BTreeMap::new();
    for (idx, &p) in pos_map.iter().enumerate() {
        pg_targets
            .entry(p & !0xfff)
            .or_default()
            .push((idx, (p & 0xfff) as u32));
    }
    let mut refs: [Vec<usize>; 6] = Default::default();
    for i in 0..n_words {
        let Some((rd, pg)) = adrp_of(rd_u32(img, 4 * i), 4 * i) else {
            continue;
        };
        let Some(tlist) = pg_targets.get(&pg) else {
            continue;
        };
        for j in (i + 1)..n_words.min(i + 8) {
            let u = rd_u32(img, 4 * j);
            if (u & 0xffc0_0000) == 0x9100_0000 && ((u >> 5) & 31) == rd {
                let lo = (u >> 10) & 0xfff;
                for &(idx, tlo) in tlist {
                    if lo == tlo {
                        refs[idx].push(4 * i);
                    }
                }
                if (u & 31) == rd {
                    break;
                }
            } else if (u & 0x9f00_001f) == (0x9000_0000 | rd)
                || (u & 0xfc00_0000) == 0x9400_0000
                || (u & 0xffff_fc1f) == 0xd63f_0000
            {
                break;
            }
        }
    }
    if refs.iter().any(|v| v.len() != 1) {
        return Err(MatchError("Snowdrop: non-unique sym ref".to_owned()));
    }
    let nvn_got = |ref_pc: usize| -> std::result::Result<usize, MatchError> {
        let ri = ref_pc / 4;
        let call_i = ((ri + 1)..n_words.saturating_sub(2).min(ri + 10))
            .find(|&j| {
                let w = rd_u32(img, 4 * j);
                (w & 0xfc00_0000) == 0x9400_0000 || (w & 0xffff_fc1f) == 0xd63f_0000
            })
            .ok_or_else(|| MatchError("Snowdrop: no GetProcAddress call".to_owned()))?;
        let mut stores = Vec::new();
        for j in (call_i + 1)..n_words.saturating_sub(2).min(call_i + 10) {
            let w = rd_u32(img, 4 * j);
            if (w & 0xfc00_0000) == 0x9400_0000 || (w & 0xffff_fc1f) == 0xd63f_0000 {
                break;
            }
            if let Some((rd, pg)) = adrp_of(w, 4 * j) {
                let u1 = rd_u32(img, 4 * (j + 1));
                let u2 = rd_u32(img, 4 * (j + 2));
                if (u1 & 0xffc0_0000) == 0xf940_0000 && ((u1 >> 5) & 31) == rd {
                    let rptr = u1 & 31;
                    let got = pg + (((u1 >> 10) & 0xfff) * 8) as usize;
                    if (u2 & 0xffff_fc1f) == 0xf900_0000 && ((u2 >> 5) & 31) == rptr {
                        stores.push(got);
                    }
                }
            }
        }
        if stores.len() != 1 {
            return Err(MatchError("Snowdrop: non-unique GOT store".to_owned()));
        }
        Ok(stores[0])
    };
    let bar_got = nvn_got(refs[4][0])?;
    let disp_got = nvn_got(refs[5][0])?;
    if (bar_got & 7) != 0 {
        return Err(MatchError("Snowdrop: unaligned barrier GOT".to_owned()));
    }
    let disp_init_fn = module.fn_of(refs[5][0]).map(|x| x.0);
    let disp_pg = disp_got & !0xfff;
    let disp_lo = (disp_got & 0xfff) / 8;
    let mut disp_fns = BTreeSet::new();
    for i in 0..n_words.saturating_sub(1) {
        if let Some((r, pg)) = adrp_of(rd_u32(img, 4 * i), 4 * i) {
            if pg == disp_pg {
                let u = rd_u32(img, 4 * (i + 1));
                if (u & 0xffc0_0000) == 0xf940_0000
                    && ((u >> 5) & 31) == r
                    && (((u >> 10) & 0xfff) as usize) == disp_lo
                {
                    if let Some((fs, _)) = module.fn_of(4 * i) {
                        if Some(fs) != disp_init_fn {
                            disp_fns.insert(fs);
                        }
                    }
                }
            }
        }
    }
    if disp_fns.len() != 1 {
        return Err(MatchError(
            "Snowdrop: non-unique DispatchCompute wrapper".to_owned(),
        ));
    }
    let df_s = disp_fns.into_iter().next().unwrap_or(0);
    let df_e = module.functions[&df_s];
    let n_df = (df_e - df_s) / 4;
    let mut cbuf_offs = Vec::new();
    for k in 0..n_df.min(12) {
        let u = rd_u32(img, df_s + 4 * k);
        if (u & 0xff80_0000) == 0x5280_0000 {
            let r = u & 31;
            let imm = ((u >> 5) & 0xffff) as usize;
            for kk in (k + 1)..n_df.min(k + 5) {
                if (rd_u32(img, df_s + 4 * kk) & 0xffff_ffe0) == (0x8b00_0000 | (r << 16)) {
                    cbuf_offs.push(imm);
                }
            }
        }
    }
    if cbuf_offs.len() != 1 || cbuf_offs[0] >= 0x10000 {
        return Err(MatchError("Snowdrop: non-unique cbuf offset".to_owned()));
    }
    let cbuf_off = cbuf_offs[0];
    let clr_ref = refs[0][0];
    let fil_ref = refs[1][0];
    let buf_ref = refs[2][0];
    let (init_fn, init_end) = module
        .fn_of(clr_ref)
        .ok_or_else(|| MatchError("Snowdrop: init fn missing".to_owned()))?;
    if module.fn_of(fil_ref).map(|x| x.0) != Some(init_fn)
        || module.fn_of(buf_ref).map(|x| x.0) != Some(init_fn)
    {
        return Err(MatchError("Snowdrop: strings not in one fn".to_owned()));
    }
    let find_store_off =
        |ref_pc: usize, base_r: Option<u32>| -> std::result::Result<(u32, usize), MatchError> {
            let mut p = ref_pc;
            let hi = init_end.min(ref_pc + 45 * 4);
            while p < hi {
                let u = rd_u32(img, p);
                if (u & 0xffc0_001f) == 0xf900_0000 {
                    let rn = (u >> 5) & 31;
                    if (19..=28).contains(&rn) && base_r.is_none_or(|b| b == rn) {
                        return Ok((rn, (((u >> 10) & 0xfff) * 8) as usize));
                    }
                }
                p += 4;
            }
            Err(MatchError("Snowdrop: field store not found".to_owned()))
        };
    let (base_reg, clear_sh_off) = find_store_off(clr_ref, None)?;
    let (_, fill_sh_off) = find_store_off(fil_ref, Some(base_reg))?;
    let (_, buf_off) = find_store_off(buf_ref, Some(base_reg))?;

    let stg_ref = refs[3][0];
    let (comp_fn, _) = module
        .fn_of(stg_ref)
        .ok_or_else(|| MatchError("Snowdrop: staging fn missing".to_owned()))?;
    let stg_k = (stg_ref - comp_fn) / 4;
    let cw = |k: usize| rd_u32(img, comp_fn + 4 * k);
    let bar_pg = bar_got & !0xfff;
    let mut hits = Vec::new();
    for k in 0..stg_k {
        if (cw(k) & 0xffff_fc1f) != (0xf940_0001 | (((clear_sh_off / 8) as u32) << 10)) {
            continue;
        }
        let blrs: Vec<usize> = ((k + 1)..stg_k.min(k + 16))
            .filter(|&j| (cw(j) & 0xffff_fc1f) == 0xd63f_0000)
            .collect();
        if blrs.len() < 2 {
            continue;
        }
        let (set1, disp1) = (blrs[0], blrs[1]);
        let win1 = |p: fn(u32) -> bool| ((set1 + 1)..disp1).any(|j| p(cw(j)));
        if !win1(|w| matches!(w, 0x5280_0021 | 0x3200_03e1))
            || !win1(|w| matches!(w, 0x5280_0022 | 0x3200_03e2))
            || !win1(|w| matches!(w, 0x5280_0023 | 0x3200_03e3))
            || !win1(|w| matches!(w, 0x2a1f_03e4 | 0xaa1f_03e4 | 0x5280_0004))
        {
            continue;
        }
        let ctx_moves: Vec<u32> = ((set1 + 1)..disp1)
            .filter_map(|j| {
                let w = cw(j);
                let src = (w >> 16) & 31;
                if (w & 0xffe0_ffff) == 0xaa00_03e0 && (19..=28).contains(&src) {
                    Some(src)
                } else {
                    None
                }
            })
            .collect();
        if ctx_moves.len() != 1 {
            continue;
        }
        let ctx_reg = ctx_moves[0];
        let disp_reg = (cw(disp1) >> 5) & 31;
        if disp_reg <= 4 || disp_reg >= 16 {
            continue;
        }
        let vt_loads: Vec<usize> = ((set1 + 1)..disp1)
            .filter_map(|j| {
                let w = cw(j);
                if (w & 0xffc0_001f) == (0xf940_0000 | disp_reg) {
                    Some((((w >> 10) & 0xfff) * 8) as usize)
                } else {
                    None
                }
            })
            .collect();
        let Some(&disp_vt_off) = vt_loads.last() else {
            continue;
        };
        if disp1 + 1 >= stg_k {
            continue;
        }
        let post_w = cw(disp1 + 1);
        if matches!(post_w & 0x7e00_001f, 0x3400_0000 | 0x3600_0000) {
            continue;
        }
        let Some(post_ins) = module
            .md
            .disasm_word(post_w, (comp_fn + 4 * (disp1 + 1)) as u64)
        else {
            continue;
        };
        if post_ins.regs_read.iter().any(|&r| {
            matches!(
                module.md.reg_name(r),
                "x0" | "w0" | "x1" | "w1" | "x8" | "w8"
            )
        }) {
            continue;
        }
        let sub_lo = disp1 + 1;
        let sub_hi = stg_k.min(disp1 + 26);
        let has_buf = (sub_lo..sub_hi)
            .any(|j| (cw(j) & 0xffff_fc1f) == (0xf940_0002 | (((buf_off / 8) as u32) << 10)));
        let has_fil = (sub_lo..sub_hi)
            .any(|j| (cw(j) & 0xffff_fc1f) == (0xf940_0001 | (((fill_sh_off / 8) as u32) << 10)));
        let sub_blrs: Vec<usize> = (sub_lo..sub_hi)
            .filter(|&j| (cw(j) & 0xffff_fc1f) == 0xd63f_0000)
            .collect();
        if !(has_buf && has_fil && sub_blrs.len() >= 2) {
            continue;
        }
        let fill_disp_k = sub_blrs[1];
        let win2_lo = sub_blrs[0] + 1;
        let fill_disp_reg = (cw(fill_disp_k) >> 5) & 31;
        let same_vt = (win2_lo..fill_disp_k).any(|j| {
            let w = cw(j);
            (w & 0xffc0_001f) == (0xf940_0000 | fill_disp_reg)
                && (((w >> 10) & 0xfff) * 8) as usize == disp_vt_off
        });
        let same_ctx = (win2_lo..fill_disp_k).any(|j| cw(j) == (0xaa00_03e0 | (ctx_reg << 16)));
        if !(same_vt && same_ctx) {
            continue;
        }
        if ((disp1 + 1)..fill_disp_k)
            .any(|j| adrp_of(cw(j), comp_fn + 4 * j).is_some_and(|(_, pg)| pg == bar_pg))
        {
            continue;
        }
        hits.push(SnowdropHistBarrier {
            comp_fn,
            clear_call: 4 * disp1,
            fill_call: 4 * fill_disp_k,
            ctx_reg,
            disp_reg,
            fill_disp_reg,
            cbuf_off,
            bar_got,
        });
    }
    if hits.len() != 1 {
        return Err(MatchError(
            "Snowdrop: expected 1 histogram clear->fill site".to_owned(),
        ));
    }
    Ok(hits.remove(0))
}

pub fn emit_snowdrop_hist_barrier(
    ctx: &mut StubCtx<'_, '_>,
    m: &SnowdropHistBarrier,
) -> Result<()> {
    let clear_call = m.comp_fn + m.clear_call;
    let fill_call = m.comp_fn + m.fill_call;
    ctx.site(clear_call, &hex_le(asm::blr(m.disp_reg)), "stub")?;
    ctx.site(fill_call, &hex_le(asm::blr(m.fill_disp_reg)), "stub")?;
    let entry = ctx.here();
    ctx.emit(asm::stp_pre(31, 30, 31, -16));
    ctx.emit(asm::blr(m.disp_reg));
    ctx.emit(0x5280_0008 | ((m.cbuf_off as u32) << 5));
    ctx.emit(asm::addr(0, m.ctx_reg, 8));
    ctx.emit(0x5280_0621);
    let a = asm::adrp(8, ctx.here(), m.bar_got as i64)?;
    ctx.emit(a);
    ctx.emit(asm::ldrx(8, 8, ((m.bar_got & 0xfff) / 8) as u32));
    ctx.emit(asm::ldrx(8, 8, 0));
    ctx.emit(asm::blr(8));
    ctx.emit(asm::ldp_post(31, 30, 31, 16));
    ctx.emit(asm::br(30));
    let bl = asm::bl(clear_call as i64, entry)?;
    ctx.put(
        clear_call,
        &[bl],
        "Snowdrop histogram: wait for luminance histogram clear before dispatching atomic fill [function match]",
        "stub",
    )
}

// =========================================================================
// 5. Saber visibility barrier
// =========================================================================

pub struct SaberVisBarrier {
    pub vis: usize,
    pub clear_off: usize,
    pub pass0_off: usize,
    pub test_off: usize,
    pub renderer_off: usize,
    pub barrier_fn: usize,
    pub barrier_off: usize,
    pub direct: usize,
    pub indirect: usize,
}

pub fn locate_saber_vis_barrier(
    module: &MatchImage<'_>,
) -> std::result::Result<SaberVisBarrier, MatchError> {
    let img = module.image;
    let text_end = module.text_end;
    let pat6: [u8; 12] = [
        0xe0, 0x07, 0x1f, 0x32, 0xe1, 0x03, 0x18, 0x2a, 0xe2, 0x03, 0x00, 0x32,
    ];
    let mut hits = Vec::new();
    let mut pos = 0usize;
    while let Some(r) = memchr::memmem::find(&img[pos..text_end], &pat6) {
        hits.push(pos + r);
        pos = pos + r + 4;
    }
    if hits.len() != 1 {
        return Err(MatchError("expected 1 Saber pass-6 dispatch".to_owned()));
    }
    let clear_setup = hits[0];
    let (vis, vis_end) = module
        .fn_of(clear_setup)
        .ok_or_else(|| MatchError("Saber pass outside fn".to_owned()))?;
    let clear = clear_setup + 12;
    let direct = bl_target(rd_u32(img, clear), clear)
        .filter(|t| module.functions.contains_key(t))
        .ok_or_else(|| MatchError("Saber clear target missing".to_owned()))?;
    let pass0_at = clear + 0x40;
    let pass0_pat: [u8; 12] = [
        0xe0, 0x03, 0x1f, 0x2a, 0xe1, 0x03, 0x18, 0x2a, 0xe2, 0x03, 0x15, 0x2a,
    ];
    if pass0_at + 12 > vis_end || img.get(pass0_at..pass0_at + 12) != Some(&pass0_pat) {
        return Err(MatchError("Saber pass 0 mismatch".to_owned()));
    }
    let mut test_info = None;
    let p2_pat: [u8; 8] = [0x81, 0x5a, 0x45, 0xf9, 0xe0, 0x03, 0x1f, 0x32];
    let p3_pat: [u8; 12] = [
        0xe0, 0x07, 0x00, 0x32, 0xe1, 0x03, 0x18, 0x2a, 0xe2, 0x03, 0x00, 0x32,
    ];
    for p in ((clear + 0x80)..vis_end.saturating_sub(28).min(clear + 0x100)).step_by(4) {
        if img.get(p..p + 8) != Some(&p2_pat) {
            continue;
        }
        let Some(tgt) = bl_target(rd_u32(img, p + 8), p + 8) else {
            continue;
        };
        if !module.functions.contains_key(&tgt) || img.get(p + 12..p + 24) != Some(&p3_pat) {
            continue;
        }
        let w_ren = rd_u32(img, p + 28);
        if (w_ren & 0xffc0_03ff) != 0xf940_0320 {
            continue;
        }
        test_info = Some((p + 8, tgt, (((w_ren >> 10) & 0xfff) * 8) as usize));
        break;
    }
    let (test, indirect, renderer_off) = test_info
        .filter(|x| (x.2 & 7) == 0)
        .ok_or_else(|| MatchError("Saber pass 2/3 mismatch".to_owned()))?;
    let pat_call: [u8; 8] = [0x00, 0x81, 0x02, 0x91, 0x20, 0x01, 0x3f, 0xd6];
    let mut barrier_gots = BTreeSet::new();
    let mut barrier_cand = None;
    let mut pos = 0usize;
    while let Some(r) = memchr::memmem::find(&img[pos..text_end], &pat_call) {
        let idx = pos + r;
        pos = idx + 4;
        if idx >= 16 {
            let w_ctx = rd_u32(img, idx - 16);
            let w_adrp = rd_u32(img, idx - 12);
            let w_mov = rd_u32(img, idx - 8);
            let w_ldr = rd_u32(img, idx - 4);
            if w_ctx == 0xf954_f268 && w_mov == 0x321d_03e1 {
                if let (Some((pr, pg)), Some((lr, lrn, lo))) =
                    (adrp_of(w_adrp, idx - 12), ldr64_of(w_ldr))
                {
                    if pr == 9 && lr == 9 && lrn == 9 {
                        barrier_gots.insert(pg + lo);
                        if let Some((bs, be)) = module.fn_of(idx - 16) {
                            if idx + 8 <= be && barrier_cand.is_none() {
                                barrier_cand = Some((bs, idx - 16 - bs));
                            }
                        }
                    }
                }
            }
        }
    }
    let (barrier_fn, barrier_off) = barrier_cand
        .filter(|_| barrier_gots.len() == 1)
        .ok_or_else(|| MatchError("expected 1 Saber barrier GOT".to_owned()))?;
    Ok(SaberVisBarrier {
        vis,
        clear_off: clear - vis,
        pass0_off: pass0_at - vis,
        test_off: test - vis,
        renderer_off,
        barrier_fn,
        barrier_off,
        direct,
        indirect,
    })
}

pub fn emit_saber_vis_barrier(ctx: &mut StubCtx<'_, '_>, m: &SaberVisBarrier) -> Result<()> {
    let clear = m.vis + m.clear_off;
    let test = m.vis + m.test_off;
    let pass0 = m.vis + m.pass0_off;
    let ldr_ren_hex = hex_le(0xf940_0320 | (((m.renderer_off / 8) as u32) << 10));
    ctx.site(clear - 12, "e0071f32e103182ae2030032", "stub")?;
    ctx.site(pass0, "e0031f2ae103182ae203152a", "stub")?;
    ctx.site(test - 8, "815a45f9e0031f32", "stub")?;
    ctx.site(test + 4, "e0070032e103182ae2030032", "stub")?;
    ctx.site(test + 0x14, &ldr_ren_hex, "stub")?;
    ctx.site(m.barrier_fn + m.barrier_off, "68f254f9", "stub")?;
    ctx.site(
        m.barrier_fn + m.barrier_off + 0x10,
        "0081029120013fd6",
        "stub",
    )?;
    let barrier = ctx.address(
        m.barrier_fn + m.barrier_off + 4,
        Some(m.barrier_fn + m.barrier_off + 12),
        "stub",
    )? as i64;
    for (call, target, why) in [
        (
            clear,
            m.direct,
            "order visibility clear before atomic writes",
        ),
        (
            test,
            m.indirect,
            "order visibility writes before compaction",
        ),
    ] {
        ctx.site(call, &hex_le(asm::bl(call as i64, target as i64)?), "stub")?;
        let entry = ctx.here();
        ctx.emit(asm::stp_pre(31, 30, 31, -16));
        let b1 = asm::bl(ctx.here(), target as i64)?;
        ctx.emit(b1);
        ctx.emit(asm::ldrx(8, 25, (m.renderer_off / 8) as u32));
        ctx.emit(asm::ldrx(8, 8, 0x29e0 / 8));
        ctx.emit(asm::addi(0, 8, 0xa0, 0));
        ctx.emit(0x5280_0421);
        let a = asm::adrp(9, ctx.here(), barrier)?;
        ctx.emit(a);
        ctx.emit(asm::ldrx(9, 9, ((barrier & 0xfff) / 8) as u32));
        ctx.emit(asm::ldp_post(31, 30, 31, 16));
        ctx.emit(asm::br(9));
        let bl = asm::bl(call as i64, entry)?;
        ctx.put(
            call,
            &[bl],
            &format!("Saber: {why} [function match]"),
            "stub",
        )?;
    }
    Ok(())
}

// =========================================================================
// 6. Unity 2019.3 SRP renderer cleanup after culling
// =========================================================================

pub struct UnityRendererCleanup {
    pub base: usize,
    pub render_call_off: usize,
    pub arr_off: usize,
    pub cnt_off: usize,
    pub render: usize,
    pub wait: usize,
}

pub fn locate_unity_renderer_cleanup(
    module: &MatchImage<'_>,
) -> std::result::Result<UnityRendererCleanup, MatchError> {
    let img = module.image;
    let needle = b"Recursive rendering is not supported in SRP";
    let pos = memchr::memmem::find(img, needle)
        .ok_or_else(|| MatchError("Unity SRP string missing".to_owned()))?;
    if memchr::memmem::find(&img[pos + 1..], needle).is_some() {
        return Err(MatchError("Unity SRP string non-unique".to_owned()));
    }
    let lo = (pos & 0xfff) as u32;
    let lim = module.text_end.min(img.len());
    let mut rc_hits = BTreeSet::new();
    let pats: Vec<[u8; 2]> = if lo == 0 {
        vec![[((lo >> 6) & 0x3f) as u8, 0x91], [0x40, 0x91]]
    } else {
        vec![[((lo >> 6) & 0x3f) as u8, 0x91]]
    };
    for pat in pats {
        let mut p = 6usize;
        while let Some(r) = memchr::memmem::find(&img[p..lim], &pat) {
            let q = p + r;
            p = q + 1;
            if q < 2 {
                continue;
            }
            let add_pc = q - 2;
            if (add_pc & 3) == 0
                && add_pc >= 4
                && adrp_add_target(img, add_pc - 4) == Some(pos as u64)
            {
                if let Some((s, e)) = module.fn_of(add_pc - 4) {
                    if add_pc < e {
                        rc_hits.insert(s);
                    }
                }
            }
        }
    }
    if rc_hits.len() != 1 {
        return Err(MatchError("expected 1 Unity SRP render_cameras".to_owned()));
    }
    let render_cameras = rc_hits.into_iter().next().unwrap_or(0);
    let direct_calls = |start: usize| -> Vec<(usize, usize, bool)> {
        let end = module.functions[&start];
        let mut out = Vec::new();
        for addr in (start..end).step_by(4) {
            if let Some((t, is_bl)) = b_or_bl_target(rd_u32(img, addr), addr) {
                out.push((addr, t, is_bl));
            }
        }
        out
    };
    let direct_callers = |tgt: usize| -> Vec<(usize, usize, bool)> {
        let mut out = Vec::new();
        for (&fs, &fe) in &module.functions {
            for addr in (fs..fe).step_by(4) {
                if let Some((t, is_bl)) = b_or_bl_target(rd_u32(img, addr), addr) {
                    if t == tgt {
                        out.push((fs, addr, is_bl));
                    }
                }
            }
        }
        out
    };
    let rc_callers = direct_callers(render_cameras);
    if rc_callers.len() != 1 || !rc_callers[0].2 {
        return Err(MatchError("expected 1 Unity SRP wrapper caller".to_owned()));
    }
    let base = rc_callers[0].0;
    let base_end = module.functions[&base];
    if !(0x20..=0xc0).contains(&(base_end - base)) {
        return Err(MatchError("Unity SRP wrapper size".to_owned()));
    }
    let bls: Vec<(usize, usize)> = direct_calls(base)
        .into_iter()
        .filter_map(|(a, t, is_bl)| if is_bl { Some((a, t)) } else { None })
        .collect();
    if bls.len() != 3 || bls[0].1 != render_cameras {
        return Err(MatchError("Unity SRP wrapper bls mismatch".to_owned()));
    }
    let (render_call, get_mgr_call, release_call) = (bls[0], bls[1], bls[2]);
    let mut saved_x1 = None;
    for pc in (base..render_call.0).step_by(4) {
        let w = rd_u32(img, pc);
        if (w & 0xffe0_ffe0) == 0xaa00_03e0 {
            let rd = w & 31;
            let rm = (w >> 16) & 31;
            if rd == 0 && rm != 0 {
                return Err(MatchError("Unity SRP wrapper clobbers x0".to_owned()));
            }
            if rm == 1 && (19..=28).contains(&rd) {
                saved_x1 = Some(rd);
            }
        } else if (w & 0x1f) == 0
            && !matches!(w & 0xffc0_03e0, 0xa900_03e0 | 0xa980_03e0 | 0xf900_03e0)
            && (w & 0xffe0_0fe0) != 0xf800_0fe0
        {
            return Err(MatchError("Unity SRP wrapper clobbers x0".to_owned()));
        }
    }
    let saved_x1 =
        saved_x1.ok_or_else(|| MatchError("Unity SRP wrapper lacks saved x1".to_owned()))?;
    let has_cnt = ((get_mgr_call.0 + 4)..release_call.0)
        .step_by(4)
        .any(|p| (rd_u32(img, p) & 0xffff_ffe0) == (0xf940_0800 | (saved_x1 << 5)));
    let has_x2_zero = (get_mgr_call.0 + 4)
        .max(release_call.0.saturating_sub(16))
        .step_by_noop(release_call.0)
        .any(|p| {
            matches!(
                rd_u32(img, p),
                0xaa1f_03e2 | 0xd280_0002 | 0x2a1f_03e2 | 0x5280_0002
            )
        });
    if !(has_cnt && has_x2_zero) {
        return Err(MatchError("Unity SRP wrapper missing trim loop".to_owned()));
    }
    let render_call_off = render_call.0 - base;
    let get_manager = get_mgr_call.1;
    let release_renderers = release_call.1;

    let base_callers = direct_callers(base);
    if base_callers.is_empty() {
        return Err(MatchError("Unity SRP wrapper has no callers".to_owned()));
    }
    let mut post_callees = BTreeSet::new();
    for (fs, call_addr, _) in base_callers {
        for (addr, tgt, is_bl) in direct_calls(fs) {
            if is_bl && addr > call_addr && module.functions.contains_key(&tgt) {
                post_callees.insert(tgt);
            }
        }
    }
    let cleanup_cands: Vec<usize> = post_callees
        .into_iter()
        .filter(|&cand| {
            let tgts: BTreeSet<usize> = direct_calls(cand)
                .into_iter()
                .filter_map(|(_, t, is_bl)| if is_bl { Some(t) } else { None })
                .collect();
            tgts.contains(&get_manager) && tgts.contains(&release_renderers)
        })
        .collect();
    if cleanup_cands.len() != 1 {
        return Err(MatchError("expected 1 Unity cleanup_frame".to_owned()));
    }
    let cleanup = cleanup_cands[0];
    let cl_end = module.functions[&cleanup];
    let mut ctx_regs: BTreeMap<u32, usize> = BTreeMap::from([(0, 0)]);
    let mut imm_vals: BTreeMap<u32, usize> = BTreeMap::new();
    let mut loaded_offs: BTreeSet<usize> = BTreeSet::new();
    let mut hits = Vec::new();
    for pc in (cleanup..cl_end).step_by(4) {
        let w = rd_u32(img, pc);
        if (w & 0xffff_fc00) == 0xf940_0000 {
            let rt = w & 31;
            let rn = (w >> 5) & 31;
            if let Some(&off) = ctx_regs.get(&rn) {
                loaded_offs.insert(off);
            }
            ctx_regs.remove(&rt);
            imm_vals.remove(&rt);
        } else if (w & 0x9f00_0000) == 0x9000_0000 {
            let rd = w & 31;
            ctx_regs.remove(&rd);
            imm_vals.remove(&rd);
        } else if (w & 0xffe0_ffe0) == 0xaa00_03e0 {
            let rd = w & 31;
            let rm = (w >> 16) & 31;
            if rd != 31 {
                if let Some(&v) = ctx_regs.get(&rm) {
                    ctx_regs.insert(rd, v);
                } else {
                    ctx_regs.remove(&rd);
                }
                imm_vals.remove(&rd);
            }
        } else if (w & 0xff80_0000) == 0x5280_0000 {
            let rd = w & 31;
            let sh = ((w >> 21) & 3) * 16;
            if rd != 31 {
                imm_vals.insert(rd, (((w >> 5) & 0xffff) << sh) as usize);
                ctx_regs.remove(&rd);
            }
        } else if (w & 0xff80_0000) == 0x7280_0000 {
            let rd = w & 31;
            let sh = ((w >> 21) & 3) * 16;
            if let Some(cur) = imm_vals.get_mut(&rd) {
                *cur = (*cur & !(0xffffusize << sh)) | ((((w >> 5) & 0xffff) as usize) << sh);
            }
        } else if (w & 0xff20_fc00) == 0x8b00_0000 {
            let rd = w & 31;
            let rn = (w >> 5) & 31;
            let rm = (w >> 16) & 31;
            if rd != 31 {
                let next_v = match (
                    ctx_regs.get(&rn),
                    imm_vals.get(&rm),
                    ctx_regs.get(&rm),
                    imm_vals.get(&rn),
                ) {
                    (Some(&a), Some(&b), _, _) | (_, _, Some(&a), Some(&b)) => Some(a + b),
                    _ => None,
                };
                if let Some(v) = next_v {
                    ctx_regs.insert(rd, v);
                } else {
                    ctx_regs.remove(&rd);
                }
                imm_vals.remove(&rd);
            }
        } else if (w & 0xff80_0000) == 0x9100_0000 {
            let rd = w & 31;
            let rn = (w >> 5) & 31;
            if rd != 31 {
                if rn != 31 {
                    if let Some(&v) = ctx_regs.get(&rn) {
                        let imm = (((w >> 10) & 0xfff) << if ((w >> 22) & 1) != 0 { 12 } else { 0 })
                            as usize;
                        ctx_regs.insert(rd, v + imm);
                    } else {
                        ctx_regs.remove(&rd);
                    }
                } else {
                    ctx_regs.remove(&rd);
                }
                imm_vals.remove(&rd);
            }
        } else if (w & 0xfc00_0000) == 0x9400_0000 {
            if bl_target(w, pc) == Some(release_renderers) {
                for jpc in ((pc + 4)..cl_end.min(pc + 32)).step_by(4) {
                    let wj = rd_u32(img, jpc);
                    if (wj & 0xfc00_0000) == 0x9400_0000 {
                        if let Some(fcr) = bl_target(wj, jpc) {
                            if module.functions.contains_key(&fcr) && jpc >= cleanup + 8 {
                                let w_arr = rd_u32(img, jpc - 8);
                                let w_elem = rd_u32(img, jpc - 4);
                                if (w_arr & 0xffff_fc00) == 0xf940_0000
                                    && (w_elem & 0xffe0_4c1f) == 0xf860_4800
                                {
                                    let arr_ptr_reg = w_arr & 31;
                                    let arr_reg = (w_arr >> 5) & 31;
                                    if ((w_elem >> 5) & 31) == arr_ptr_reg {
                                        if let Some(&ao) = ctx_regs.get(&arr_reg) {
                                            hits.push((ao, fcr));
                                        }
                                    }
                                }
                            }
                        }
                        break;
                    }
                    if matches!(wj & 0x7c00_0000, 0x1400_0000)
                        || (wj & 0xfe00_0000) == 0x5400_0000
                        || (wj & 0x7e00_0000) == 0x3400_0000
                    {
                        break;
                    }
                }
            }
            ctx_regs.retain(|&r, _| (19..=28).contains(&r));
            imm_vals.clear();
        }
    }
    if hits.len() != 1 {
        return Err(MatchError(
            "Unity cleanup_frame: non-unique free site".to_owned(),
        ));
    }
    let (arr_off, free_cull_results) = hits[0];
    let cnt_off = arr_off + 0x10;
    let page = arr_off & !0xfff;
    if !loaded_offs.contains(&cnt_off)
        || arr_off == 0
        || (arr_off & 7) != 0
        || page > 0xfff000
        || cnt_off - page > 0x7ff8
    {
        return Err(MatchError("Unity cleanup_frame: bad offsets".to_owned()));
    }
    let f_end = module.functions[&free_cull_results];
    if !(0x20..=0x100).contains(&(f_end - free_cull_results))
        || (rd_u32(img, free_cull_results) & 0xff00_001f) != 0xb400_0000
    {
        return Err(MatchError("Unity free_cull_results mismatch".to_owned()));
    }
    let saved = ((free_cull_results + 4)..f_end.min(free_cull_results + 32))
        .step_by(4)
        .find_map(|p| {
            let w = rd_u32(img, p);
            if (w & 0xffe0_ffe0) == 0xaa00_03e0
                && ((w >> 16) & 31) == 0
                && (19..=28).contains(&(w & 31))
            {
                Some(w & 31)
            } else {
                None
            }
        })
        .ok_or_else(|| MatchError("Unity free_cull_results lacks saved x0".to_owned()))?;
    let mov_x0 = 0xaa00_03e0 | (saved << 16);
    let mut destroy_hits = Vec::new();
    for p in ((free_cull_results + 4)..f_end).step_by(4) {
        if let Some(t) = bl_target(rd_u32(img, p), p) {
            let has_mv = (free_cull_results.max(p.saturating_sub(8))..p)
                .step_by(4)
                .any(|k| rd_u32(img, k) == mov_x0);
            if has_mv && module.functions.contains_key(&t) {
                destroy_hits.push(t);
            }
        }
    }
    if destroy_hits.len() != 1 {
        return Err(MatchError(
            "Unity free_cull_results destroy mismatch".to_owned(),
        ));
    }
    let destroy = destroy_hits[0];
    let d_end = module.functions[&destroy];
    let mut wait = None;
    for p in (destroy..d_end.min(destroy + 64)).step_by(4) {
        let w = rd_u32(img, p);
        if let Some(t) = bl_target(w, p) {
            if module.functions.contains_key(&t) {
                wait = Some(t);
            }
            break;
        }
        if (w & 0xffe0_ffe0) == 0xaa00_03e0 && (w & 31) == 0 && ((w >> 16) & 31) != 0 {
            break;
        }
    }
    let wait = wait.ok_or_else(|| MatchError("Unity destroy missing wait".to_owned()))?;
    let w_bls: Vec<(usize, usize)> = direct_calls(wait)
        .into_iter()
        .filter_map(|(a, t, is_bl)| if is_bl { Some((a, t)) } else { None })
        .collect();
    if w_bls.len() < 6 || (w_bls.len() & 1) != 0 || w_bls[0].1 == w_bls[1].1 {
        return Err(MatchError("Unity wait fence-drain mismatch".to_owned()));
    }
    let (sync_fn, clear_fn) = (w_bls[0].1, w_bls[1].1);
    for (k, &(addr, tgt)) in w_bls.iter().enumerate() {
        let want = if (k & 1) == 0 { sync_fn } else { clear_fn };
        if tgt != want {
            return Err(MatchError("Unity wait fence-drain broken".to_owned()));
        }
        if (k & 1) == 0 {
            let has_0 = (wait.max(addr.saturating_sub(12))..addr)
                .step_by(4)
                .any(|p| matches!(rd_u32(img, p), 0x2a1f_03e1 | 0x5280_0001));
            if !has_0 {
                return Err(MatchError("Unity wait sync missing w1=0".to_owned()));
            }
        }
    }
    Ok(UnityRendererCleanup {
        base,
        render_call_off,
        arr_off,
        cnt_off,
        render: render_cameras,
        wait,
    })
}

pub fn emit_unity_renderer_cleanup(
    ctx: &mut StubCtx<'_, '_>,
    m: &UnityRendererCleanup,
) -> Result<()> {
    let site = m.base + m.render_call_off;
    let page = m.arr_off & !0xfff;
    let arr_lo = m.arr_off - page;
    let cnt_lo = m.cnt_off - page;
    ctx.site(
        site,
        &hex_le(asm::bl(site as i64, m.render as i64)?),
        "stub",
    )?;
    let entry = ctx.here();
    ctx.emit(asm::stp_pre(21, 30, 31, -32));
    ctx.emit(asm::stp(22, 23, 31, 16));
    ctx.emit(asm::addi(21, 0, (page >> 12) as u32, 1));
    let br = asm::bl(ctx.here(), m.render as i64)?;
    ctx.emit(br);
    ctx.emit(asm::ldrx(22, 21, (arr_lo / 8) as u32));
    ctx.emit(asm::ldrx(23, 21, (cnt_lo / 8) as u32));
    ctx.emit(asm::movx(21, 0));
    let loop_pc = ctx.here();
    ctx.emit(asm::cmpr(23, 31));
    let beq = asm::beq(ctx.here(), ctx.here() + 0x18)?;
    ctx.emit(beq);
    ctx.emit(asm::ldrx(0, 22, 0));
    let bw = asm::bl(ctx.here(), m.wait as i64)?;
    ctx.emit(bw);
    ctx.emit(asm::addi(22, 22, 8, 0));
    ctx.emit(asm::subi(23, 23, 1, 0));
    let back = asm::b(ctx.here(), loop_pc)?;
    ctx.emit(back);
    ctx.emit(asm::movx(0, 21));
    ctx.emit(asm::ldp(22, 23, 31, 16));
    ctx.emit(asm::ldp_post(21, 30, 31, 32));
    ctx.emit(0xd65f_03c0);
    let bl = asm::bl(site as i64, entry)?;
    ctx.put(
        site,
        &[bl],
        "Unity: join camera culling jobs before releasing renderer caches [function match]",
        "stub",
    )
}

trait StepByNoop {
    fn step_by_noop(self, end: usize) -> std::iter::StepBy<std::ops::Range<usize>>;
}
impl StepByNoop for usize {
    fn step_by_noop(self, end: usize) -> std::iter::StepBy<std::ops::Range<usize>> {
        (self..end).step_by(4)
    }
}
