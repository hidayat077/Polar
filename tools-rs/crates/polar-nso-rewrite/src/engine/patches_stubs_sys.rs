//! System/CPU/movie `MATCH_STUBS['main']` rules ported from `dm/tools/engine_patches.py`.
//!
//! Covers:
//! - Unreal movie end marker timing
//! - id Tech 6 adaptive gameplay present interval & immediate adaptive tick scale
//! - gsys `ModelResource::create` command pool rounding
//! - KTGL compressed stream parallel inflate batching
//! - HAL Basil `BaseSystem` initialization ordering (when scratch slot is supplied)

use std::collections::{BTreeMap, BTreeSet};

use crate::asm;
use crate::engine::ue::{adrp_page, rd_u32};
use crate::game_patches::primitives::LabelAsm;
use crate::loader_census::got_values;
use crate::match_ir::{
    adrp_add_target, is_pc_relative, relative_branch, signed, MatchError, MatchImage,
};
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

fn is_branch_or_ret(w: u32) -> bool {
    (w & 0x7c00_0000) == 0x1400_0000
        || (w & 0xff00_0010) == 0x5400_0000
        || matches!(w & 0x7e00_0000, 0x3400_0000 | 0x3600_0000)
        || RET_WORDS.contains(&w)
        || matches!(w & 0xffff_fc1f, 0xd61f_0000 | 0xd63f_0000)
}

fn is_flag_only(mnem: &str) -> bool {
    matches!(
        mnem,
        "cmp" | "cmn" | "tst" | "fcmp" | "fcmpe" | "ccmp" | "ccmn"
    )
}

fn is_flag_reader(mnem: &str) -> bool {
    matches!(
        mnem,
        "b.eq"
            | "b.ne"
            | "b.cs"
            | "b.hs"
            | "b.cc"
            | "b.lo"
            | "b.mi"
            | "b.pl"
            | "b.vs"
            | "b.vc"
            | "b.hi"
            | "b.ls"
            | "b.ge"
            | "b.lt"
            | "b.gt"
            | "b.le"
            | "csel"
            | "csinc"
            | "csinv"
            | "csneg"
            | "cset"
            | "csetm"
            | "cinc"
            | "cinv"
            | "cneg"
            | "ccmp"
            | "ccmn"
            | "fcsel"
            | "fccmp"
            | "fccmpe"
            | "adc"
            | "adcs"
            | "sbc"
            | "sbcs"
            | "ngc"
            | "ngcs"
            | "mrs"
    )
}

fn gpr_num(name: &str) -> Option<u32> {
    if name.len() >= 2 && matches!(name.as_bytes()[0], b'x' | b'w') {
        name[1..].parse::<u32>().ok()
    } else {
        None
    }
}

fn reg_dead_at(
    module: &mut MatchImage<'_>,
    fn_start: usize,
    fn_end: usize,
    start_idx: usize,
    reg_num: u32,
) -> bool {
    let n = (fn_end - fn_start) / 4;
    let mut seen = BTreeSet::new();
    let mut stack = vec![start_idx];
    while let Some(i) = stack.pop() {
        if i >= n || !seen.insert(i) {
            continue;
        }
        let pc = fn_start + 4 * i;
        let w = rd_u32(module.image, pc);
        let Some(op) = module.md.disasm_word(w, pc as u64) else {
            return false;
        };
        if op
            .regs_read
            .iter()
            .any(|&r| gpr_num(module.md.reg_name(r)) == Some(reg_num))
        {
            return false;
        }
        if !is_flag_only(&op.mnemonic)
            && op
                .regs_write
                .iter()
                .any(|&r| gpr_num(module.md.reg_name(r)) == Some(reg_num))
        {
            continue;
        }
        match op.mnemonic.as_str() {
            "ret" | "retaa" | "retab" => continue,
            "br" => return false,
            "bl" | "blr" if reg_num < 19 => continue,
            _ => {}
        }
        if let Some((_, d)) = relative_branch(w) {
            let tgt_i = (pc as i64 + d - fn_start as i64) / 4;
            if op.mnemonic == "b" {
                if !(0 <= tgt_i && (tgt_i as usize) < n) {
                    return false;
                }
                stack.push(tgt_i as usize);
            } else {
                if 0 <= tgt_i && (tgt_i as usize) < n {
                    stack.push(tgt_i as usize);
                }
                stack.push(i + 1);
            }
        } else {
            stack.push(i + 1);
        }
    }
    true
}

// =========================================================================
// 7. Unreal movie end marker timing
// =========================================================================

pub struct UnrealMovieEndMarker {
    pub base: usize,
    pub site_off: usize,
    pub raw_off: usize,
    pub flags_sp: u32,
    pub scratch_reg: u32,
    pub site_word: u32,
}

pub fn locate_unreal_movie_end_marker(
    module: &mut MatchImage<'_>,
) -> std::result::Result<UnrealMovieEndMarker, MatchError> {
    let img = module.image;
    if memchr::memmem::find(img, b"_ZN5movie7Decoder").is_none() {
        return Err(MatchError(
            "module does not reference movie::Decoder".to_owned(),
        ));
    }
    let mut hits = Vec::new();
    for (&fn_s, &fn_e) in &module.functions {
        if !(0xa0..=0x400).contains(&(fn_e - fn_s)) {
            continue;
        }
        let n_fw = (fn_e - fn_s) / 4;
        let fw = |k: usize| rd_u32(img, fn_s + 4 * k);
        if !(0..n_fw).any(|k| fw(k) == 0xd503_3bbf)
            || !(0..n_fw).any(|k| (fw(k) & 0xffff_fc00) == 0xf940_3000)
        {
            continue;
        }
        let mut call_info = None;
        for k in 6..n_fw.saturating_sub(4) {
            let w = fw(k);
            if (w & 0xffff_fc1f) != 0xd63f_0000 {
                continue;
            }
            let treg = (w >> 5) & 31;
            if treg == 31 || (fw(k + 1) & 0xff00_001f) != 0x3500_0000 {
                continue;
            }
            let mut sp_args: BTreeMap<u32, u32> = BTreeMap::new();
            let mut vt_src = None;
            let mut vt_60 = None;
            let mut x0_src = None;
            for j in (k.saturating_sub(12)..k).rev() {
                let wj = fw(j);
                if is_pc_relative(wj)
                    || matches!(wj & 0xffff_fc1f, 0xd63f_0000 | 0xd61f_0000)
                    || RET_WORDS.contains(&wj)
                {
                    break;
                }
                if (wj & 0xffc0_03e0) == 0x9100_03e0 && (1..=4).contains(&(wj & 31)) {
                    sp_args.entry(wj & 31).or_insert((wj >> 10) & 0xfff);
                } else if vt_60.is_none() && (wj & 0xffff_fc00) == 0xf940_3000 && (wj & 31) == treg
                {
                    vt_60 = Some((wj >> 5) & 31);
                } else if let Some(v60) = vt_60 {
                    if vt_src.is_none() && (wj & 0xffff_fc00) == 0xf940_0000 && (wj & 31) == v60 {
                        vt_src = Some((wj >> 5) & 31);
                    }
                } else if x0_src.is_none() && (wj & 0xffe0_ffff) == 0xaa00_03e0 {
                    x0_src = Some((wj >> 16) & 31);
                }
            }
            if sp_args.len() == 4 {
                let vals: BTreeSet<u32> = sp_args.values().copied().collect();
                if vals.len() == 4 {
                    if let Some(vs) = vt_src {
                        if x0_src == Some(vs) || (x0_src.is_none() && vs == 0) {
                            let (s2, s3, s4) = (sp_args[&2], sp_args[&3], sp_args[&4]);
                            if (s2 & 7) == 0 && (s3 & 3) == 0 && (s4 & 3) == 0 {
                                call_info = Some((k, vs, s2, s3, s4));
                                break;
                            }
                        }
                    }
                }
            }
        }
        let Some((call_k, dec_reg, ts_sp, flags_sp, rem_sp)) = call_info else {
            continue;
        };
        let mut br_k = None;
        for k in (call_k + 2)..n_fw.saturating_sub(2).min(call_k + 8) {
            let w = fw(k);
            if (w & 0xff00_001e) == 0x5400_0000
                && k >= call_k + 4
                && (fw(k - 1) & 0xffe0_fc1f) == 0xeb00_001f
            {
                let rn = (fw(k - 1) >> 5) & 31;
                let rm = (fw(k - 1) >> 16) & 31;
                if rn == dec_reg || rm == dec_reg {
                    let other = if rn == dec_reg { rm } else { rn };
                    if (fw(k - 2) & 0xffc0_001f) == (0xf940_0000 | other)
                        && ((fw(k - 2) >> 5) & 31) != 31
                    {
                        br_k = Some(k);
                        break;
                    }
                }
            }
        }
        let Some(br_k) = br_k else { continue };
        let br_w = fw(br_k);
        let br_tgt = (fn_s + br_k * 4) as i64 + signed((br_w >> 5) & 0x7ffff, 19) * 4;
        if !((fn_s as i64) < br_tgt && br_tgt < fn_e as i64) {
            continue;
        }
        let (raw_k, video_k) = if (br_w & 1) == 0 {
            (br_k + 1, ((br_tgt as usize) - fn_s) / 4)
        } else {
            (((br_tgt as usize) - fn_s) / 4, br_k + 1)
        };
        if raw_k + 1 >= n_fw || video_k >= n_fw {
            continue;
        }
        let (raw_ldr, raw_b) = (fw(raw_k), fw(raw_k + 1));
        let ldr_ts_sp = 0xf940_03e0 | ((ts_sp / 8) << 10);
        if (raw_ldr & 0xffff_ffe0) != ldr_ts_sp || (raw_b & 0xfc00_0000) != 0x1400_0000 {
            continue;
        }
        let ts_out_reg = raw_ldr & 31;
        if ts_out_reg == 31 {
            continue;
        }
        let enq_addr = (fn_s + (raw_k + 1) * 4) as i64 + signed(raw_b & 0x03ff_ffff, 26) * 4;
        if !(((fn_s + video_k * 4) as i64) < enq_addr && enq_addr < fn_e as i64) {
            continue;
        }
        let enq_u = enq_addr as usize;
        let enq_k = (enq_u - fn_s) / 4;
        let ldr_flags_sp = 0xb940_03e0 | ((flags_sp / 4) << 10);
        let ldr_rem_sp = 0xb940_03e0 | ((rem_sp / 4) << 10);
        if (video_k..enq_k).any(|k| (fw(k) & 0xffff_ffe0) == ldr_flags_sp)
            || !(video_k..enq_k).any(|k| (fw(k) & 0xffff_ffe0) == ldr_ts_sp)
            || !(video_k..enq_k).any(|k| (fw(k) & 0xff20_fc00) == 0xcb00_0000)
        {
            continue;
        }
        let mut adrp_pg = BTreeMap::new();
        for j in 0..enq_k {
            if let Some((r, pg)) = adrp_of(fw(j), fn_s + 4 * j) {
                adrp_pg.insert(r, pg);
            }
        }
        let mut g_stores = BTreeSet::new();
        let mut g_loads = BTreeSet::new();
        for k in video_k..enq_k {
            let w = fw(k);
            if (w & 0xffc0_0000) == 0xf900_0000 {
                if let Some(&pg) = adrp_pg.get(&((w >> 5) & 31)) {
                    g_stores.insert(pg + (((w >> 10) & 0xfff) * 8) as usize);
                }
            } else if let Some((_, rn, off)) = ldr64_of(w) {
                if let Some(&pg) = adrp_pg.get(&rn) {
                    g_loads.insert(pg + off);
                }
            }
        }
        if g_stores.is_disjoint(&g_loads) {
            continue;
        }
        if !(enq_k..n_fw).any(|k| fw(k) == 0xd503_3bbf) {
            continue;
        }
        let eos_ok = (enq_k..n_fw.saturating_sub(1)).any(|j| {
            if (fw(j) & 0xffff_ffe0) == ldr_flags_sp {
                let freg = fw(j) & 31;
                ((j + 1)..n_fw.min(j + 4)).any(|m| fw(m) == (0x7100_101f | (freg << 5)))
            } else {
                false
            }
        });
        if !eos_ok {
            continue;
        }
        let loop_ok = (enq_k..n_fw.saturating_sub(2)).any(|j| {
            if (fw(j) & 0xffff_ffe0) == ldr_rem_sp {
                let rreg = fw(j) & 31;
                if fw(j + 1) == (0x7100_001f | (rreg << 5))
                    && (fw(j + 2) & 0xff00_001f) == 0x5400_000c
                {
                    let tgt =
                        (fn_s + (j + 2) * 4) as i64 + signed((fw(j + 2) >> 5) & 0x7ffff, 19) * 4;
                    return (fn_s as i64) < tgt && tgt <= (fn_s + call_k * 4) as i64;
                }
            }
            false
        });
        if !loop_ok {
            continue;
        }
        let site_word = fw(video_k);
        if is_pc_relative(site_word) || (site_word & 0x3fc0_0000) != 0x3940_0000 {
            continue;
        }
        let scratch_reg = site_word & 31;
        let base_rn = (site_word >> 5) & 31;
        if scratch_reg > 17 || scratch_reg == base_rn || scratch_reg == ts_out_reg {
            continue;
        }
        let mut dead = false;
        for pc in (enq_u..fn_e).step_by(4) {
            let Some(op) = module.md.disasm_word(rd_u32(img, pc), pc as u64) else {
                break;
            };
            if op.mnemonic == "bl" {
                dead = true;
                break;
            }
            if op
                .regs_read
                .iter()
                .any(|&r| gpr_num(module.md.reg_name(r)) == Some(scratch_reg))
            {
                dead = false;
                break;
            }
            if op
                .regs_write
                .iter()
                .any(|&r| gpr_num(module.md.reg_name(r)) == Some(scratch_reg))
            {
                dead = true;
                break;
            }
            if op.mnemonic.starts_with('b')
                || op.mnemonic.starts_with("cb")
                || op.mnemonic.starts_with("tb")
                || op.mnemonic == "ret"
            {
                break;
            }
        }
        if !dead {
            continue;
        }
        hits.push(UnrealMovieEndMarker {
            base: fn_s,
            site_off: video_k * 4,
            raw_off: raw_k * 4,
            flags_sp,
            scratch_reg,
            site_word,
        });
    }
    if hits.len() != 1 {
        return Err(MatchError(
            "expected 1 Unreal movie end marker handler".to_owned(),
        ));
    }
    Ok(hits.remove(0))
}

pub fn emit_unreal_movie_end_marker(
    ctx: &mut StubCtx<'_, '_>,
    m: &UnrealMovieEndMarker,
) -> Result<()> {
    let site = m.base + m.site_off;
    let raw = m.base + m.raw_off;
    ctx.site(site, &hex_le(m.site_word), "stub")?;
    let start = ctx.here();
    ctx.emit(0xb940_03e0 | ((m.flags_sp / 4) << 10) | m.scratch_reg);
    ctx.emit(0x3710_0060 | m.scratch_reg);
    ctx.emit(m.site_word);
    let b1 = asm::b(ctx.here(), (site + 4) as i64)?;
    ctx.emit(b1);
    let b2 = asm::b(ctx.here(), raw as i64)?;
    ctx.emit(b2);
    let bs = asm::b(site as i64, start)?;
    ctx.put(
        site,
        &[bs],
        "Unreal movie player: exclude end markers from video frame timing [function match]",
        "stub",
    )
}

// =========================================================================
// 8. id Tech 6 adaptive gameplay present interval + immediate tick scale
// =========================================================================

fn idtech_all_cstrs(img: &[u8], text_end: usize, text: &[u8]) -> Vec<usize> {
    let mut needle = Vec::with_capacity(text.len() + 2);
    needle.push(0);
    needle.extend_from_slice(text);
    needle.push(0);
    let mut out = Vec::new();
    let mut pos = text_end;
    while let Some(r) = memchr::memmem::find(&img[pos..], &needle) {
        let idx = pos + r;
        out.push(idx + 1);
        pos = idx + 1;
    }
    out
}

fn idtech_adrp_add_refs(
    img: &[u8],
    n_words: usize,
    target_vas: &[usize],
) -> Vec<(usize, usize, u32, usize)> {
    let mut pages: BTreeMap<usize, BTreeSet<u32>> = BTreeMap::new();
    for &va in target_vas {
        pages
            .entry(va & !0xfff)
            .or_default()
            .insert((va & 0xfff) as u32);
    }
    let mut hits = Vec::new();
    for i in 0..n_words {
        let w = rd_u32(img, 4 * i);
        let Some((rd, pg)) = adrp_of(w, 4 * i) else {
            continue;
        };
        let Some(los) = pages.get(&pg) else { continue };
        for j in (i + 1)..n_words.min(i + 10) {
            let u = rd_u32(img, 4 * j);
            if (u & 0xffc0_0000) == 0x9100_0000 && ((u >> 5) & 31) == rd {
                let lo = (u >> 10) & 0xfff;
                if los.contains(&lo) {
                    hits.push((i, j, u & 31, pg + lo as usize));
                }
                break;
            }
            if is_pc_relative(u) || RET_WORDS.contains(&u) {
                break;
            }
        }
    }
    hits
}

fn idtech_cvar_got(
    img: &[u8],
    text_end: usize,
    name: &[u8],
) -> std::result::Result<usize, MatchError> {
    let vas = idtech_all_cstrs(img, text_end, name);
    if vas.is_empty() {
        return Err(MatchError("id Tech CVar missing".to_owned()));
    }
    let n_words = text_end / 4;
    let mut gots = BTreeSet::new();
    for (adrp_i, add_i, name_reg, _) in idtech_adrp_add_refs(img, n_words, &vas) {
        if name_reg != 1 {
            continue;
        }
        let mut lo_i = adrp_i.saturating_sub(8);
        for k in (lo_i..adrp_i).rev() {
            if (rd_u32(img, 4 * k) & 0xfc00_0000) == 0x9400_0000 {
                lo_i = k + 1;
                break;
            }
        }
        let mut hi_i = n_words.min(add_i + 14);
        for k in (add_i + 1)..hi_i {
            if (rd_u32(img, 4 * k) & 0xfc00_0000) == 0x9400_0000 {
                hi_i = k;
                break;
            }
        }
        let mut obj_reg = 0u32;
        for k in (add_i + 1)..hi_i {
            let u = rd_u32(img, 4 * k);
            if (u & 0xffe0_ffe0) == 0xaa00_03e0 && (u & 31) == 0 {
                obj_reg = (u >> 16) & 31;
                break;
            }
        }
        for k in lo_i..hi_i {
            if let Some((rp, pg)) = adrp_of(rd_u32(img, 4 * k), 4 * k) {
                for m in (k + 1)..hi_i.min(k + 8) {
                    let um = rd_u32(img, 4 * m);
                    if (um & 0xffc0_03ff) == (0xf940_0000 | (rp << 5) | obj_reg) {
                        gots.insert(pg + (((um >> 10) & 0xfff) * 8) as usize);
                        break;
                    }
                }
            }
        }
    }
    if gots.len() != 1 {
        return Err(MatchError("id Tech CVar GOT non-unique".to_owned()));
    }
    Ok(gots.into_iter().next().unwrap_or(0))
}

fn idtech_got_users(
    module: &MatchImage<'_>,
    got_va: usize,
) -> BTreeMap<usize, Vec<(usize, usize, u32)>> {
    let img = module.image;
    let n_words = module.text_end / 4;
    let page = got_va & !0xfff;
    let lo = got_va & 0xfff;
    let mut out: BTreeMap<usize, Vec<(usize, usize, u32)>> = BTreeMap::new();
    if (lo & 7) != 0 {
        return out;
    }
    let imm_bits = ((lo / 8) as u32) << 10;
    for i in 0..n_words {
        let Some((rp, pg)) = adrp_of(rd_u32(img, 4 * i), 4 * i) else {
            continue;
        };
        if pg != page {
            continue;
        }
        for j in (i + 1)..n_words.min(i + 8) {
            let u = rd_u32(img, 4 * j);
            if (u & 0xffff_ffe0) == (0xf940_0000 | imm_bits | (rp << 5)) {
                if let Some((fs, _)) = module.fn_of(4 * i) {
                    out.entry(fs).or_default().push((i, j, u & 31));
                }
                break;
            }
            if is_pc_relative(u) || RET_WORDS.contains(&u) {
                break;
            }
        }
    }
    out
}

fn idtech_parse_got_load(
    img: &[u8],
    fn_start: usize,
    start_k: usize,
    end_k: usize,
) -> Option<(usize, usize, u32, usize)> {
    for k in start_k..end_k {
        if let Some((rp, pg)) = adrp_of(rd_u32(img, fn_start + 4 * k), fn_start + 4 * k) {
            for m in (k + 1)..end_k.min(k + 6) {
                let um = rd_u32(img, fn_start + 4 * m);
                if (um & 0xffc0_03e0) == (0xf940_0000 | (rp << 5)) {
                    return Some((k, m, um & 31, pg + (((um >> 10) & 0xfff) * 8) as usize));
                }
            }
        }
    }
    None
}

pub struct IdTechAdaptivePresent {
    pub base: usize,
    pub getter: usize,
    pub site_off: usize,
    pub orig_word: u32,
    pub tst_word: u32,
    pub r_floor: u32,
    pub r_req: u32,
    pub scratch: [u32; 3],
    pub fixed_tic: usize,
    pub adaptive_tick: usize,
    pub session: usize,
    pub timing: usize,
    pub cvar_val_off: usize,
    pub timing_flag_off: usize,
    pub vtable_off: usize,
    pub state_off: usize,
    pub live_play: u32,
}

pub fn locate_idtech_adaptive_present(
    module: &mut MatchImage<'_>,
) -> std::result::Result<IdTechAdaptivePresent, MatchError> {
    let img = module.image;
    let text_end = module.text_end;
    let n_words = text_end / 4;
    let vas = idtech_all_cstrs(img, text_end, b"GetState: Unknown state in idSessionLocal");
    if vas.len() != 1 {
        return Err(MatchError(
            "idSessionLocal::GetState string missing".to_owned(),
        ));
    }
    let refs = idtech_adrp_add_refs(img, n_words, &vas);
    if refs.len() != 1 {
        return Err(MatchError(
            "idSessionLocal::GetState ref non-unique".to_owned(),
        ));
    }
    let (g_s, g_e) = module
        .fn_of(refs[0].0 * 4)
        .ok_or_else(|| MatchError("GetState outside fn".to_owned()))?;
    let gn = (g_e - g_s) / 4;
    if !(7..=32).contains(&gn) {
        return Err(MatchError("GetState size mismatch".to_owned()));
    }
    let gw = |k: usize| rd_u32(img, g_s + 4 * k);
    let w0 = gw(0);
    if (w0 & 0xffc0_03e0) != 0xb940_0000 && (w0 & 0xffc0_03e0) != 0xb980_0000 {
        return Err(MatchError("GetState load mismatch".to_owned()));
    }
    let r_idx = w0 & 31;
    let state_off = (((w0 >> 10) & 0xfff) * 4) as usize;
    if (gw(1) & 0xffc0_03ff) != (0x7100_001f | (r_idx << 5)) {
        return Err(MatchError("GetState cmp mismatch".to_owned()));
    }
    let table_len = ((gw(1) >> 10) & 0xfff) as usize;
    if table_len < 7 || (gw(2) & 0xff00_001f) != 0x5400_0002 {
        return Err(MatchError("GetState bounds mismatch".to_owned()));
    }
    let (pr, pg) = adrp_of(gw(3), g_s + 12)
        .ok_or_else(|| MatchError("GetState table adrp mismatch".to_owned()))?;
    if (gw(4) & 0xffc0_03e0) != (0x9100_0000 | (pr << 5)) {
        return Err(MatchError("GetState table add mismatch".to_owned()));
    }
    let r_tbl = gw(4) & 31;
    let table = pg + ((gw(4) >> 10) & 0xfff) as usize;
    if gw(5) != (0xb860_7800 | (r_idx << 16) | (r_tbl << 5))
        || gw(6) != 0xd65f_03c0
        || !(text_end <= table && table + table_len * 4 <= img.len())
    {
        return Err(MatchError("GetState table mismatch".to_owned()));
    }
    let live_hits: Vec<usize> = (0..table_len)
        .filter(|&i| rd_u32(img, table + 4 * i) == 6)
        .collect();
    if live_hits.len() != 1 {
        return Err(MatchError("GetState live state non-unique".to_owned()));
    }
    let live_play = live_hits[0] as u32;
    let getter = g_s;

    let swap_got = idtech_cvar_got(img, text_end, b"r_swapInterval")?;
    let fixed_got = idtech_cvar_got(img, text_end, b"com_fixedTic")?;
    let adapt_got = idtech_cvar_got(img, text_end, b"com_adaptiveTick")?;
    let imm_got = idtech_cvar_got(img, text_end, b"com_adaptiveTickImmediateMode")?;
    let fixed_u = idtech_got_users(module, fixed_got);
    let adapt_u = idtech_got_users(module, adapt_got);
    let imm_u = idtech_got_users(module, imm_got);
    let mut contracts: BTreeMap<(usize, usize, usize, usize, usize), Vec<usize>> = BTreeMap::new();
    for (&fs, f_sites) in &fixed_u {
        if !adapt_u.contains_key(&fs) || !imm_u.contains_key(&fs) {
            continue;
        }
        let fe = module.functions[&fs];
        let base_i = fs / 4;
        let n_fw = (fe - fs) / 4;
        let fw = |k: usize| rd_u32(img, fs + 4 * k);
        for &(_, ldr_abs, r_fix) in f_sites {
            let k0 = ldr_abs - base_i;
            let mut cbz1 = None;
            for k in (k0 + 1)..n_fw.saturating_sub(1).min(k0 + 5) {
                let u = fw(k);
                if (u & 0xffc0_03e0) == (0xb940_0000 | (r_fix << 5)) {
                    let rv = u & 31;
                    if (fw(k + 1) & 0xff00_001f) == (0x3400_0000 | rv) {
                        cbz1 = Some(((((u >> 10) & 0xfff) * 4) as usize, k + 1));
                        break;
                    }
                }
            }
            let Some((cvar_val_off, cbz1_k)) = cbz1 else {
                continue;
            };
            let Some((_, ad_k, r_ad, ad_g)) =
                idtech_parse_got_load(img, fs, cbz1_k + 1, n_fw.min(cbz1_k + 6))
            else {
                continue;
            };
            if ad_g != adapt_got || ad_k + 2 >= n_fw {
                continue;
            }
            let u_ad = fw(ad_k + 1);
            if (u_ad & 0xffff_ffe0)
                != (0xb940_0000 | (((cvar_val_off / 4) as u32) << 10) | (r_ad << 5))
                || (fw(ad_k + 2) & 0xff00_001f) != (0x3400_0000 | (u_ad & 31))
            {
                continue;
            }
            let cbz2_k = ad_k + 2;
            let Some((_, s_k, r_s, session_got)) =
                idtech_parse_got_load(img, fs, cbz2_k + 1, n_fw.min(cbz2_k + 6))
            else {
                continue;
            };
            if s_k + 6 >= n_fw || fw(s_k + 1) != (0xf940_0000 | (r_s << 5)) {
                continue;
            }
            let (w_vt, w_fn, w_blr, w_cmp, w_bne) = (
                fw(s_k + 2),
                fw(s_k + 3),
                fw(s_k + 4),
                fw(s_k + 5),
                fw(s_k + 6),
            );
            if (w_vt & 0xffff_ffe0) != 0xf940_0000 {
                continue;
            }
            let r_vt = w_vt & 31;
            if (w_fn & 0xffc0_03e0) != (0xf940_0000 | (r_vt << 5)) {
                continue;
            }
            let r_fn = w_fn & 31;
            let vtable_off = (((w_fn >> 10) & 0xfff) * 8) as usize;
            if w_blr != (0xd63f_0000 | (r_fn << 5))
                || w_cmp != 0x7100_181f
                || (w_bne & 0xff00_001f) != 0x5400_0001
            {
                continue;
            }
            let Some((_, t_k, r_tm, timing_got)) =
                idtech_parse_got_load(img, fs, s_k + 7, n_fw.min(s_k + 12))
            else {
                continue;
            };
            if t_k + 3 >= n_fw {
                continue;
            }
            let (w_tptr, w_tflg, w_tcbz) = (fw(t_k + 1), fw(t_k + 2), fw(t_k + 3));
            if (w_tptr & 0xffff_ffe0) != (0xf940_0000 | (r_tm << 5)) {
                continue;
            }
            let r_tptr = w_tptr & 31;
            if (w_tflg & 0xffc0_03e0) != (0x3940_0000 | (r_tptr << 5)) {
                continue;
            }
            let timing_flag_off = ((w_tflg >> 10) & 0xfff) as usize;
            if (w_tcbz & 0xff00_001f) != (0x3400_0000 | (w_tflg & 31)) {
                continue;
            }
            contracts
                .entry((
                    session_got,
                    timing_got,
                    vtable_off,
                    timing_flag_off,
                    cvar_val_off,
                ))
                .or_default()
                .push(fs);
        }
    }
    if contracts.len() != 1 {
        return Err(MatchError("expected 1 id Tech clock contract".to_owned()));
    }
    let ((session_got, timing_got, vtable_off, timing_flag_off, cvar_val_off), _) = contracts
        .into_iter()
        .next()
        .unwrap_or_else(|| unreachable!());

    let swap_u = idtech_got_users(module, swap_got);
    let mut pres_hits = Vec::new();
    for (fs, sites) in swap_u {
        let fe = module.functions[&fs];
        let base_i = fs / 4;
        let n_fw = (fe - fs) / 4;
        let fw = |k: usize| rd_u32(img, fs + 4 * k);
        let targets = module.function_branch_targets(fs);
        for (_, ldr_abs, r_cvar) in sites {
            let k = ldr_abs - base_i;
            if k + 6 >= n_fw {
                continue;
            }
            let w_req = fw(k + 1);
            if (w_req & 0xffff_ffe0)
                != (0xb940_0000 | (((cvar_val_off / 4) as u32) << 10) | (r_cvar << 5))
            {
                continue;
            }
            let r_req = w_req & 31;
            let (w_tst, w_mov2, w_csel1, w_cmp, w_csel2) =
                (fw(k + 2), fw(k + 3), fw(k + 4), fw(k + 5), fw(k + 6));
            if (w_tst & 0xffff_fc1f) != 0x7200_001f {
                continue;
            }
            let r_flag = (w_tst >> 5) & 31;
            if r_flag == r_req || r_flag == 31 {
                continue;
            }
            if !matches!(w_mov2 & 0xffff_ffe0, 0x321f_03e0 | 0x5280_0040) {
                continue;
            }
            let r_floor = w_mov2 & 31;
            if r_floor == r_req || r_floor == r_flag || r_floor == 31 {
                continue;
            }
            if w_csel1 != (0x1a9f_1000 | (r_floor << 5) | r_floor)
                || w_cmp != (0x6b00_001f | (r_req << 16) | (r_floor << 5))
                || (w_csel2 & 0xffff_ffe0) != (0x1a80_c000 | (r_req << 16) | (r_floor << 5))
            {
                continue;
            }
            let r_out = w_csel2 & 31;
            let site_k = k + 3;
            if ((k + 2)..(k + 7)).any(|j| targets.contains(&(fs + 4 * j))) {
                continue;
            }
            let t_lo = k + 7;
            let t_hi = n_fw.min(k + 26);
            let blr_idxs: Vec<usize> = (t_lo..t_hi)
                .filter(|&j| (fw(j) & 0xffff_fc1f) == 0xd63f_0000)
                .collect();
            if blr_idxs.len() < 2 {
                continue;
            }
            let (b1, b2) = (blr_idxs[0], blr_idxs[1]);
            if b1 + 2 >= b2
                || fw(b1 + 1) != (0x6b00_001f | (r_out << 16))
                || (fw(b1 + 2) & 0xff00_001f) != 0x5400_0000
                || !((b1 + 3)..b2).any(|j| fw(j) == (0x2a00_03e1 | (r_out << 16)))
            {
                continue;
            }
            let mut scratch = Vec::with_capacity(3);
            for r in [10u32, 11, 12, 13, 14, 15, 16, 17, 8, 9] {
                if r != r_floor
                    && r != r_req
                    && r != r_flag
                    && reg_dead_at(module, fs, fe, site_k, r)
                {
                    scratch.push(r);
                    if scratch.len() == 3 {
                        break;
                    }
                }
            }
            if scratch.len() < 3 {
                continue;
            }
            pres_hits.push(IdTechAdaptivePresent {
                base: fs,
                getter,
                site_off: site_k * 4,
                orig_word: w_mov2,
                tst_word: w_tst,
                r_floor,
                r_req,
                scratch: [scratch[0], scratch[1], scratch[2]],
                fixed_tic: fixed_got,
                adaptive_tick: adapt_got,
                session: session_got,
                timing: timing_got,
                cvar_val_off,
                timing_flag_off,
                vtable_off,
                state_off,
                live_play,
            });
        }
    }
    if pres_hits.len() != 1 {
        return Err(MatchError(
            "expected 1 id Tech adaptive present site".to_owned(),
        ));
    }
    Ok(pres_hits.remove(0))
}

pub fn emit_idtech_adaptive_present(
    ctx: &mut StubCtx<'_, '_>,
    m: &IdTechAdaptivePresent,
) -> Result<()> {
    let site = m.base + m.site_off;
    ctx.site(site, &hex_le(m.orig_word), "stub")?;
    let start = ctx.here();
    let [s0, s1, s2] = m.scratch;
    let mut words: Vec<u32> = Vec::new();
    let mut branches: Vec<(usize, u32)> = Vec::new();
    let mut keep_if = |words: &mut Vec<u32>, cond: u32| {
        branches.push((words.len(), cond));
        words.push(0);
    };
    let load_got = |words: &mut Vec<u32>, addr: usize| -> Result<()> {
        let a = asm::adrp(s0, start + 4 * words.len() as i64, addr as i64)?;
        words.push(a);
        words.push(asm::ldrx(s0, s0, ((addr & 0xfff) / 8) as u32));
        Ok(())
    };
    words.push(0x5280_0040 | m.r_floor);
    keep_if(&mut words, 0);
    words.push(0x7100_041f | (m.r_req << 5));
    keep_if(&mut words, 1);
    for setting in [m.fixed_tic, m.adaptive_tick] {
        load_got(&mut words, setting)?;
        words.push(0xb940_0000 | (((m.cvar_val_off / 4) as u32) << 10) | (s0 << 5) | s0);
        words.push(0x7100_001f | (s0 << 5));
        keep_if(&mut words, 0);
    }
    load_got(&mut words, m.timing)?;
    words.push(asm::ldrx(s0, s0, 0));
    words.push(0x3940_0000 | ((m.timing_flag_off as u32) << 10) | (s0 << 5) | s0);
    words.push(0x7100_001f | (s0 << 5));
    keep_if(&mut words, 0);
    load_got(&mut words, m.session)?;
    words.push(asm::ldrx(s0, s0, 0));
    words.push(0xf100_001f | (s0 << 5));
    keep_if(&mut words, 0);
    words.push(asm::ldrx(s1, s0, 0));
    words.push(asm::ldrx(s1, s1, (m.vtable_off / 8) as u32));
    let ag = asm::adrp(s2, start + 4 * words.len() as i64, m.getter as i64)?;
    words.push(ag);
    words.push(asm::addi(s2, s2, (m.getter & 0xfff) as u32, 0));
    words.push(asm::cmpr(s1, s2));
    keep_if(&mut words, 1);
    words.push(0xb940_0000 | (((m.state_off / 4) as u32) << 10) | (s0 << 5) | s0);
    words.push(0x7100_001f | (m.live_play << 10) | (s0 << 5));
    keep_if(&mut words, 1);
    words.push(0x5280_0000 | m.r_floor);
    let done = start + 4 * words.len() as i64;
    words.push(m.tst_word);
    words.push(asm::b(done + 4, (site + 4) as i64)?);
    for (idx, cond) in branches {
        words[idx] = asm::beq(start + 4 * idx as i64, done)? | cond;
    }
    for w in words {
        ctx.emit(w);
    }
    let bs = asm::b(site as i64, start)?;
    ctx.put(
        site,
        &[bs],
        "id Tech: honor one refresh only while the gameplay clock is adaptive [function match]",
        "stub",
    )
}

pub struct IdTechTickScale {
    pub base: usize,
    pub site_off: usize,
    pub orig_word: u32,
    pub s_reg: u32,
}

pub fn locate_idtech_tick_scale(
    module: &MatchImage<'_>,
) -> std::result::Result<IdTechTickScale, MatchError> {
    let img = module.image;
    let max_hz_got = idtech_cvar_got(img, module.text_end, b"com_adaptiveTickMaxHz")?;
    let users = idtech_got_users(module, max_hz_got);
    let mut hits = Vec::new();
    for fs in users.into_keys() {
        let fe = module.functions[&fs];
        if fe - fs > 0x400 {
            continue;
        }
        let n_fw = (fe - fs) / 4;
        let fw = |k: usize| rd_u32(img, fs + 4 * k);
        let mut us_regs = BTreeSet::new();
        for k in 0..n_fw {
            let u = fw(k);
            if (u & 0xffff_ffe0) == 0x5288_4800 {
                let r = u & 31;
                if ((k + 1)..n_fw.min(k + 6)).any(|j| fw(j) == (0x72a0_01e0 | r)) {
                    us_regs.insert(r);
                }
            } else if (u & 0xffff_ffe0) == 0x52a0_01e0 {
                let r = u & 31;
                if ((k + 1)..n_fw.min(k + 6)).any(|j| fw(j) == (0x7288_4800 | r)) {
                    us_regs.insert(r);
                }
            }
        }
        if !(0..n_fw)
            .any(|k| (fw(k) & 0xffe0_fc00) == 0x9ac0_0800 && us_regs.contains(&((fw(k) >> 5) & 31)))
        {
            continue;
        }
        let targets = module.function_branch_targets(fs);
        let mut fn_hits = Vec::new();
        let mut pages = BTreeMap::new();
        for k in 0..n_fw {
            if targets.contains(&(fs + 4 * k)) {
                pages.clear();
            }
            let u = fw(k);
            if let Some((rd, pg)) = adrp_of(u, fs + 4 * k) {
                pages.insert(rd, pg);
                continue;
            }
            if (u & 0xffc0_0000) == 0xbd40_0000 {
                let rn = (u >> 5) & 31;
                if let Some(&pg) = pages.get(&rn) {
                    let lit = pg + (((u >> 10) & 0xfff) * 4) as usize;
                    if module.text_end <= lit
                        && lit + 4 <= img.len()
                        && rd_u32(img, lit) == 0x3f75_c290
                    {
                        let s_reg = u & 31;
                        let has_ucvtf =
                            (k.saturating_sub(8)..k).any(|j| (fw(j) & 0xffff_fc00) == 0x9e23_0000);
                        let fmadd_k = ((k + 1)..n_fw.min(k + 8)).find(|&m| {
                            let wm = fw(m);
                            (wm & 0xffe0_8000) == 0x1f00_0000
                                && (((wm >> 5) & 31) == s_reg || ((wm >> 16) & 31) == s_reg)
                        });
                        if has_ucvtf {
                            if let Some(fk) = fmadd_k {
                                let s_out = fw(fk) & 31;
                                let has_fcvtzu = ((fk + 1)..n_fw.min(fk + 6))
                                    .any(|j| (fw(j) & 0xffff_fce0) == (0x9e39_0000 | (s_out << 5)));
                                if has_fcvtzu && !targets.contains(&(fs + 4 * k)) {
                                    fn_hits.push((k * 4, u, s_reg));
                                }
                            }
                        }
                    }
                }
            }
            if pages.contains_key(&(u & 31)) && (u & 0xffc0_0000) != 0xbd40_0000 {
                pages.remove(&(u & 31));
            }
        }
        if fn_hits.len() == 1 {
            hits.push(IdTechTickScale {
                base: fs,
                site_off: fn_hits[0].0,
                orig_word: fn_hits[0].1,
                s_reg: fn_hits[0].2,
            });
        }
    }
    if hits.len() != 1 {
        return Err(MatchError("expected 1 id Tech tick scale site".to_owned()));
    }
    Ok(hits.remove(0))
}

pub fn emit_idtech_tick_scale(ctx: &mut StubCtx<'_, '_>, m: &IdTechTickScale) -> Result<()> {
    let site = m.base + m.site_off;
    ctx.site(site, &hex_le(m.orig_word), "stub")?;
    ctx.put(
        site,
        &[0x1e2e_1000 | m.s_reg],
        "id Tech: replace 0.96f scale with 1.0f in immediate adaptive tick [function match]",
        "stub",
    )
}

// =========================================================================
// 9. gsys ModelResource::create command pool rounding
// =========================================================================

pub struct GsysModelCmdPool {
    pub base: usize,
    pub site_off: usize,
    pub src_reg: u32,
    pub alloc_impl: usize,
    pub adrp_off: usize,
    pub ldr_off: usize,
    pub flags_off: usize,
    pub min_pool_off: usize,
}

pub fn locate_gsys_model_cmd_pool(
    module: &mut MatchImage<'_>,
) -> std::result::Result<GsysModelCmdPool, MatchError> {
    let img = module.image;
    let lim = module.text_end.min(img.len());
    let parse_alloc_impl = |fn_s: usize| -> Option<(usize, usize, usize, usize)> {
        let fn_e = *module.functions.get(&fn_s)?;
        if fn_e - fn_s > 0x100 {
            return None;
        }
        let n_fw = (fn_e - fn_s) / 4;
        let fw = |k: usize| rd_u32(img, fn_s + 4 * k);
        if !(0..n_fw).any(|k| (fw(k) & 0xffff_ffe0) == 0x3940_a000)
            || !(0..n_fw).any(|k| fw(k) == 0x7900_541f)
            || !(0..n_fw).any(|k| fw(k) == 0xf900_181f)
        {
            return None;
        }
        let mut adrps = BTreeMap::new();
        let mut got_pair = None;
        let mut mgr_alloc = None;
        for idx in 0..n_fw {
            let u = fw(idx);
            let pc = fn_s + 4 * idx;
            if let Some((r, _)) = adrp_of(u, pc) {
                adrps.insert(r, pc);
                continue;
            }
            if got_pair.is_none() {
                if let Some((rd, rn, _)) = ldr64_of(u) {
                    if let Some(ap) = adrps.remove(&rn) {
                        got_pair = Some((ap - fn_s, pc - fn_s, rd));
                        continue;
                    }
                }
            }
            if let Some(t2) = bl_target(u, pc) {
                if module.functions.contains_key(&t2) {
                    mgr_alloc = Some(t2);
                }
            }
        }
        let (ao, lo, gr) = got_pair?;
        let ma = mgr_alloc?;
        if !((lo / 4 + 1)..n_fw).any(|k| fw(k) == (0xf940_0000 | (gr << 5))) {
            return None;
        }
        Some((fn_s, ao, lo, ma))
    };

    let mut hits = Vec::new();
    let mut pos = 2usize;
    while let Some(r) = memchr::memmem::find(&img[pos..lim], &[0x08, 0x91]) {
        let p = pos + r;
        pos = p + 1;
        if (p & 3) != 2 {
            continue;
        }
        let k_abs = (p - 2) / 4;
        let w = rd_u32(img, 4 * k_abs);
        if (w & 0xffff_fc00) != 0x9108_0c00 {
            continue;
        }
        let r_tmp = w & 31;
        let r_size = (w >> 5) & 31;
        if r_tmp == 31 || r_size == 31 || r_tmp == r_size {
            continue;
        }
        let Some((s, s_end)) = module.fn_of(4 * k_abs) else {
            continue;
        };
        let end_k = s_end / 4;
        let mut and_k = None;
        let mut bl_k = None;
        let mut has_w3 = false;
        let mut has_w4 = false;
        let mut alloc_fn = None;
        for j in (k_abs + 1)..end_k.min(k_abs + 12) {
            let u = rd_u32(img, 4 * j);
            if u == (0x927e_f401 | (r_tmp << 5)) {
                and_k = Some(j);
            } else if matches!(u, 0x5280_0083 | 0x321e_03e3) {
                has_w3 = true;
            } else if matches!(u, 0x5280_0024 | 0x3200_03e4) {
                has_w4 = true;
            } else if let Some(t) = bl_target(u, 4 * j) {
                bl_k = Some(j);
                alloc_fn = Some(t);
                break;
            } else if is_branch_or_ret(u) {
                break;
            }
        }
        let (Some(and_k), Some(bl_k), Some(alloc_fn)) = (and_k, bl_k, alloc_fn) else {
            continue;
        };
        if !(has_w3 && has_w4) || !module.functions.contains_key(&alloc_fn) {
            continue;
        }
        if !((bl_k + 1)..end_k.min(bl_k + 28))
            .any(|j| rd_u32(img, 4 * j) == (0x9108_0000 | (r_size << 5) | r_size))
        {
            continue;
        }
        let targets = module.function_branch_targets(s);
        if ((k_abs + 1)..=bl_k).any(|j| targets.contains(&(4 * j))) {
            continue;
        }
        let mut mid_ok = true;
        for j in (and_k + 1)..bl_k {
            let Some(op) = module.md.disasm_word(rd_u32(img, 4 * j), (4 * j) as u64) else {
                mid_ok = false;
                break;
            };
            let bad_r = op.regs_read.iter().any(|&r| {
                matches!(
                    module.md.reg_name(r),
                    "x8" | "w8" | "x9" | "w9" | "x10" | "w10" | "nzcv"
                )
            });
            let bad_w = op
                .regs_write
                .iter()
                .any(|&r| matches!(module.md.reg_name(r), "x1" | "w1"));
            if bad_r || bad_w {
                mid_ok = false;
                break;
            }
        }
        if !mid_ok {
            continue;
        }
        let mut impl_info = parse_alloc_impl(alloc_fn);
        if impl_info.is_none() && module.functions[&alloc_fn] - alloc_fn <= 0xa0 {
            for p_a in (alloc_fn..module.functions[&alloc_fn]).step_by(4) {
                if let Some(t2) = bl_target(rd_u32(img, p_a), p_a) {
                    if module.functions.contains_key(&t2) {
                        impl_info = parse_alloc_impl(t2);
                        if impl_info.is_some() {
                            break;
                        }
                    }
                }
            }
        }
        let Some((alloc_impl, adrp_off, ldr_off, mgr_alloc)) = impl_info else {
            continue;
        };
        let me = module.functions[&mgr_alloc];
        let n_m = (me - mgr_alloc) / 4;
        let mw = |i: usize| rd_u32(img, mgr_alloc + 4 * i);
        if !(0..n_m).any(|i| (mw(i) & 0xffff_ffe0) == 0x913f_fc60)
            || !(0..n_m).any(|i| (mw(i) & 0xffff_ffe0) == 0x5280_2100)
        {
            continue;
        }
        let mut flags_cands = BTreeSet::new();
        for i in 0..n_m.saturating_sub(1) {
            let (u, u1) = (mw(i), mw(i + 1));
            if (u & 0xffc0_0000) == 0x3940_0000 {
                let rd = u & 31;
                let rn = (u >> 5) & 31;
                let off = (u >> 10) & 0xfff;
                if (19..=28).contains(&rn) && u1 == (0x5301_0400 | (rd << 5) | rd) {
                    let has_tbz = (0..i).any(|j| {
                        let wj = mw(j);
                        (wj & 0xffff_ffe0) == (0x3940_0000 | (off << 10) | (rn << 5))
                            && ((j + 1)..n_m.min(j + 4))
                                .any(|j2| (mw(j2) & 0xfff8_001f) == (0x3600_0000 | (wj & 31)))
                    });
                    if has_tbz {
                        flags_cands.insert((rn, off as usize));
                    }
                }
            }
        }
        if flags_cands.len() != 1 {
            continue;
        }
        let (mgr_reg, flags_off) = flags_cands.into_iter().next().unwrap_or((0, 0));
        let mut pool_cands = BTreeSet::new();
        for i in 0..n_m {
            let u = mw(i);
            if (u & 0xffc0_03e0) == (0xf940_0000 | (mgr_reg << 5)) {
                let rp = u & 31;
                let poff = (((u >> 10) & 0xfff) * 8) as usize;
                for j in (i + 1)..n_m.saturating_sub(1).min(i + 12) {
                    if mw(j) == (0x913f_fc00 | (rp << 5) | rp)
                        && mw(j + 1) == (0x9274_cc06 | (rp << 5))
                    {
                        pool_cands.insert(poff);
                    }
                }
            }
        }
        if pool_cands.len() != 1 {
            continue;
        }
        let min_pool_off = pool_cands.into_iter().next().unwrap_or(0);
        if (min_pool_off & 7) != 0 || min_pool_off >= 0x8000 || flags_off >= 0x1000 {
            continue;
        }
        hits.push(GsysModelCmdPool {
            base: s,
            site_off: and_k * 4 - s,
            src_reg: r_tmp,
            alloc_impl,
            adrp_off,
            ldr_off,
            flags_off,
            min_pool_off,
        });
    }
    if hits.len() != 1 {
        return Err(MatchError(
            "expected 1 gsys ModelResource cmd pool site".to_owned(),
        ));
    }
    Ok(hits.remove(0))
}

pub fn emit_gsys_model_cmd_pool(ctx: &mut StubCtx<'_, '_>, m: &GsysModelCmdPool) -> Result<()> {
    let gpumem_got = ctx.address(
        m.alloc_impl + m.adrp_off,
        Some(m.alloc_impl + m.ldr_off),
        "stub",
    )? as i64;
    if (gpumem_got & 7) != 0 {
        return Err(polar_core::PolarError::InvalidInput(
            "gsys gpumem_got unaligned".to_owned(),
        ));
    }
    let site = m.base + m.site_off;
    let orig_word = 0x927e_f401 | (m.src_reg << 5);
    ctx.site(site, &hex_le(orig_word), "stub")?;
    let start = ctx.here();
    ctx.emit(orig_word);
    ctx.emit(0x913f_fc28);
    ctx.emit(0x9274_cd08);
    let a = asm::adrp(9, ctx.here(), gpumem_got)?;
    ctx.emit(a);
    ctx.emit(asm::ldrx(9, 9, ((gpumem_got & 0xfff) / 8) as u32));
    ctx.emit(0xf940_0129);
    ctx.emit(0xb400_0109);
    ctx.emit(0x3940_012a | ((m.flags_off as u32) << 10));
    ctx.emit(0x3700_00ca);
    ctx.emit(0xf940_0129 | (((m.min_pool_off / 8) as u32) << 10));
    ctx.emit(0x913f_fd29);
    ctx.emit(0x9274_cd29);
    ctx.emit(0xeb09_011f);
    ctx.emit(0x9a89_8101);
    let b = asm::b(ctx.here(), (site + 4) as i64)?;
    ctx.emit(b);
    let bs = asm::b(site as i64, start)?;
    ctx.put(
        site,
        &[bs],
        "gsys::ModelResource::create: round one-shot command pool request to pool size to avoid unused GPUMemMgr free-list metadata [function match]",
        "stub",
    )
}

// =========================================================================
// 10. KTGL compressed stream parallel inflate batching
// =========================================================================

pub struct KtglBatchInflate {
    pub base: usize,
    pub cap_off: usize,
    pub loop_off: usize,
    pub next_off: usize,
    pub r_chunks: u32,
    pub r_rem: u32,
    pub r_total: u32,
    pub r_done: u32,
    pub loop_word: u32,
}

pub fn locate_ktgl_batch_inflate(
    module: &mut MatchImage<'_>,
) -> std::result::Result<KtglBatchInflate, MatchError> {
    let img = module.image;
    let lim = module.text_end.min(img.len());
    let mut hits = Vec::new();
    let mut seen_fns = BTreeSet::new();
    let mut pos = 2usize;
    while let Some(r) = memchr::memmem::find(&img[pos..lim], &[0x4e, 0xd3]) {
        let p = pos + r;
        pos = p + 1;
        if (p & 3) != 2 {
            continue;
        }
        let idx_abs = (p - 2) / 4;
        let w_cap = rd_u32(img, 4 * idx_abs);
        if (w_cap & 0xffff_fc00) != 0xd34e_fc00 {
            continue;
        }
        let r_chunks = w_cap & 31;
        let r_rem = (w_cap >> 5) & 31;
        if !(19..=28).contains(&r_chunks) || r_rem == 31 || r_chunks == r_rem {
            continue;
        }
        let Some((fn_s, fn_e)) = module.fn_of(4 * idx_abs) else {
            continue;
        };
        if !seen_fns.insert(fn_s) {
            continue;
        }
        let n_fw = (fn_e - fn_s) / 4;
        let fw = |k: usize| rd_u32(img, fn_s + 4 * k);
        let has_sync_off = (0..n_fw).any(|k| {
            let u = fw(k);
            (u & 0xffc0_0000) == 0xf940_0000 && {
                let off = ((u >> 10) & 0xfff) * 8;
                (0x4000..0x4100).contains(&off)
            }
        });
        if !has_sync_off {
            continue;
        }
        let targets = module.function_branch_targets(fn_s);
        let cap_idx = idx_abs - fn_s / 4;
        let mut zero_idx = None;
        let mut cmp_idx = None;
        let mut loop_idx = None;
        let mut cap_ok = true;
        for j in (cap_idx + 1)..n_fw.saturating_sub(1).min(cap_idx + 10) {
            if targets.contains(&(fn_s + 4 * j)) {
                cap_ok = false;
                break;
            }
            let u = fw(j);
            if zero_idx.is_none() && (u & 0x7f00_001f) == (0x3400_0000 | r_chunks) {
                let z = j as i64 + signed((u >> 5) & 0x7ffff, 19);
                if z >= 0 {
                    zero_idx = Some(z as usize);
                }
                continue;
            }
            if u == (0x7100_041f | (r_chunks << 5)) {
                let nxt = fw(j + 1);
                if (nxt & 0xff00_001f) == 0x5400_0001 && !targets.contains(&(fn_s + 4 * (j + 1))) {
                    cmp_idx = Some(j);
                    let l = (j + 1) as i64 + signed((nxt >> 5) & 0x7ffff, 19);
                    if l >= 0 {
                        loop_idx = Some(l as usize);
                    }
                }
                break;
            }
            if is_pc_relative(u) {
                cap_ok = false;
                break;
            }
            if let Some(op) = module.md.disasm_word(u, (fn_s + 4 * j) as u64) {
                if is_flag_reader(&op.mnemonic)
                    || matches!(
                        op.mnemonic.as_str(),
                        "bl" | "br" | "blr" | "ret" | "retaa" | "retab"
                    )
                {
                    cap_ok = false;
                    break;
                }
            }
        }
        let (Some(zero_idx), Some(_), Some(loop_idx)) = (zero_idx, cmp_idx, loop_idx) else {
            continue;
        };
        if !cap_ok || !(cap_idx < loop_idx && loop_idx < n_fw) {
            continue;
        }
        let (mut r_self, mut r_sync, mut cnt_off, mut add1_reg, mut pub_idx) =
            (None, None, None, None, None);
        for j in loop_idx..n_fw.min(loop_idx + 14) {
            let u = fw(j);
            if r_sync.is_none() && (u & 0xffc0_0000) == 0xf940_0000 {
                let off = ((u >> 10) & 0xfff) * 8;
                let rs = u & 31;
                let rb = (u >> 5) & 31;
                if (0x4000..0x4100).contains(&off) && (19..=28).contains(&rb) && rs != 31 {
                    r_sync = Some(rs);
                    r_self = Some(rb);
                }
            }
            if add1_reg.is_none() && (u & 0xffff_ffe0) == (0x1100_0400 | (r_chunks << 5)) {
                add1_reg = Some(u & 31);
            }
            if let Some(rs) = r_sync {
                if cnt_off.is_none() && (u & 0xffc0_03e0) == (0x9100_0000 | (rs << 5)) {
                    let cand_off = (u >> 10) & 0xfff;
                    let r_cnt = u & 31;
                    if cand_off > 0 {
                        for k in (j + 1)..n_fw.min(j + 6) {
                            let uk = fw(k);
                            let is_swpal =
                                (uk & 0xffe0_fc00) == 0xb8e0_8000 && ((uk >> 5) & 31) == r_cnt;
                            let is_stlxr =
                                (uk & 0xffe0_fc00) == 0x8800_fc00 && ((uk >> 5) & 31) == r_cnt;
                            if is_swpal || is_stlxr {
                                cnt_off = Some(cand_off);
                                pub_idx = Some(k);
                                break;
                            }
                        }
                    }
                }
            }
        }
        let (Some(r_self), Some(r_sync), Some(cnt_off), Some(_), Some(pub_idx)) =
            (r_self, r_sync, cnt_off, add1_reg, pub_idx)
        else {
            continue;
        };
        let mut disp_info = None;
        for j in (pub_idx + 1)..n_fw {
            let u = fw(j);
            if (u & 0xff00_001f) != 0x5400_0001 {
                continue;
            }
            let db_i = j as i64 + signed((u >> 5) & 0x7ffff, 19);
            if !((pub_idx as i64) < db_i && db_i < j as i64) {
                continue;
            }
            let db = db_i as usize;
            let vt_regs: BTreeSet<u32> = (db..j)
                .filter_map(|k| {
                    let s = fw(k);
                    if (s & 0xffff_ffe0) == (0xf940_0000 | (r_self << 5)) {
                        Some(s & 31)
                    } else {
                        None
                    }
                })
                .collect();
            let fn_regs: BTreeSet<u32> = (db..j)
                .filter_map(|k| {
                    let s = fw(k);
                    if (s & 0xffff_fc00) == 0xf940_2000 && vt_regs.contains(&((s >> 5) & 31)) {
                        Some(s & 31)
                    } else {
                        None
                    }
                })
                .collect();
            if !(db..j).any(|k| fn_regs.iter().any(|&r| fw(k) == (0xd63f_0000 | (r << 5)))) {
                continue;
            }
            let done_hits: Vec<(usize, u32)> = (db..j)
                .filter_map(|k| {
                    let s = fw(k);
                    let rd = s & 31;
                    if (s & 0xffff_fc00) == 0x9140_1000
                        && rd == ((s >> 5) & 31)
                        && (19..=28).contains(&rd)
                        && rd != r_self
                    {
                        Some((k, rd))
                    } else {
                        None
                    }
                })
                .collect();
            if done_hits.len() != 1 || j < 2 {
                continue;
            }
            let w_cmp = fw(j - 1);
            let r_idx = if (w_cmp & 0xffe0_fc1f) == 0x6b00_001f {
                let a = (w_cmp >> 5) & 31;
                let b = (w_cmp >> 16) & 31;
                if a == r_chunks {
                    Some(b)
                } else if b == r_chunks {
                    Some(a)
                } else {
                    None
                }
            } else {
                None
            };
            let Some(r_idx) = r_idx else { continue };
            if !((j.saturating_sub(6))..j).any(|k| fw(k) == (0x1100_0400 | (r_idx << 5) | r_idx)) {
                continue;
            }
            disp_info = Some((j, done_hits[0].1, done_hits[0].0));
            break;
        }
        let Some((disp_back_idx, r_done, add_done_idx)) = disp_info else {
            continue;
        };
        let mut next_info = None;
        for j in (disp_back_idx + 1)..n_fw.saturating_sub(1).min(disp_back_idx + 48) {
            let u = fw(j);
            if (u & 0xffe0_fc00) != 0xeb00_0000 {
                continue;
            }
            let rd = u & 31;
            let rn = (u >> 5) & 31;
            let rm = (u >> 16) & 31;
            if rd != rn
                || rm != r_done
                || !(19..=28).contains(&rd)
                || rd == r_self
                || rd == r_done
                || rd == r_chunks
                || rd == r_rem
            {
                continue;
            }
            let nxt = fw(j + 1);
            if (nxt & 0xff00_001f) != 0x5400_0008 {
                continue;
            }
            let tail_i = (j + 1) as i64 + signed((nxt >> 5) & 0x7ffff, 19);
            if (j + 1) as i64 >= tail_i || tail_i >= n_fw as i64 {
                continue;
            }
            next_info = Some((j, rd));
            break;
        }
        let Some((next_idx, r_total)) = next_info else {
            continue;
        };
        if zero_idx < next_idx || (loop_idx..next_idx).any(|k| (fw(k) & 0xffe0_fc00) == 0x1ac0_0800)
        {
            continue;
        }
        let has_drain_cnt = ((disp_back_idx + 1)..next_idx)
            .any(|k| (fw(k) & 0xffff_ffe0) == (0x9100_0000 | (cnt_off << 10) | (r_sync << 5)));
        let has_drain_bl =
            ((disp_back_idx + 1)..next_idx).any(|k| (fw(k) & 0xfc00_0000) == 0x9400_0000);
        if !(has_drain_cnt && has_drain_bl) {
            continue;
        }
        let has_mov_x3 = (0..cap_idx).any(|k| fw(k) == (0xaa03_03e0 | r_total));
        let has_sub = (cap_idx.saturating_sub(24)..cap_idx).any(|k| {
            let u = fw(k);
            let src = (u >> 5) & 31;
            (u & 0xdfe0_fc00) == 0xcb00_0000
                && (u & 31) == r_rem
                && ((u >> 16) & 31) == r_done
                && (src == r_total || (has_mov_x3 && src == 3))
        });
        if !has_sub {
            continue;
        }
        let mut preserved = true;
        for j in loop_idx..next_idx {
            let pc = fn_s + 4 * j;
            let Some(op) = module.md.disasm_word(fw(j), pc as u64) else {
                preserved = false;
                break;
            };
            if op.regs_write.iter().any(|&r| module.md.reg_name(r) == "sp") {
                preserved = false;
                break;
            }
            if !is_flag_only(&op.mnemonic) {
                for &r in &op.regs_write {
                    if let Some(rn) = gpr_num(module.md.reg_name(r)) {
                        if rn == r_self || rn == r_total || (rn == r_done && j != add_done_idx) {
                            preserved = false;
                            break;
                        }
                    }
                }
            }
            if !preserved {
                break;
            }
        }
        if !preserved
            || !reg_dead_at(module, fn_s, fn_e, loop_idx, r_rem)
            || !reg_dead_at(module, fn_s, fn_e, next_idx + 1, r_rem)
            || !reg_dead_at(module, fn_s, fn_e, next_idx + 1, r_chunks)
        {
            continue;
        }
        hits.push(KtglBatchInflate {
            base: fn_s,
            cap_off: cap_idx * 4,
            loop_off: loop_idx * 4,
            next_off: next_idx * 4,
            r_chunks,
            r_rem,
            r_total,
            r_done,
            loop_word: fw(loop_idx),
        });
    }
    if hits.len() != 1 {
        return Err(MatchError("expected 1 KTGL inflate reader".to_owned()));
    }
    Ok(hits.remove(0))
}

pub fn emit_ktgl_batch_inflate(ctx: &mut StubCtx<'_, '_>, m: &KtglBatchInflate) -> Result<()> {
    let cap_site = m.base + m.cap_off;
    let loop_entry = m.base + m.loop_off;
    let next_site = m.base + m.next_off;
    let batch = 512u32;
    let lsr_chunks = 0xd34e_fc00 | (m.r_rem << 5) | m.r_chunks;
    let cmp_batch = 0xf100_001f | (batch << 10) | (m.r_chunks << 5);
    let bls_skip_mov = 0x5400_0049u32;
    let mov_batch = 0x5280_0000 | (batch << 5) | m.r_chunks;
    let sub_rem = 0xcb00_0000 | (m.r_done << 16) | (m.r_total << 5) | m.r_rem;
    let subs_total = 0xeb00_0000 | (m.r_done << 16) | (m.r_total << 5) | m.r_total;
    ctx.site(cap_site, &hex_le(lsr_chunks), "stub")?;
    ctx.site(loop_entry, &hex_le(m.loop_word), "stub")?;
    ctx.site(next_site, &hex_le(subs_total), "stub")?;

    let cap_stub = ctx.here();
    ctx.emit(lsr_chunks);
    ctx.emit(cmp_batch);
    ctx.emit(bls_skip_mov);
    ctx.emit(mov_batch);
    let b_cap = asm::b(ctx.here(), (cap_site + 4) as i64)?;
    ctx.emit(b_cap);

    let next_stub = ctx.here();
    ctx.emit(sub_rem);
    ctx.emit(lsr_chunks);
    ctx.emit(0xb400_0000 | (5 << 5) | m.r_chunks);
    ctx.emit(cmp_batch);
    ctx.emit(bls_skip_mov);
    ctx.emit(mov_batch);
    let b_loop = asm::b(ctx.here(), loop_entry as i64)?;
    ctx.emit(b_loop);
    ctx.emit(subs_total);
    let b_next = asm::b(ctx.here(), (next_site + 4) as i64)?;
    ctx.emit(b_next);

    let bc = asm::b(cap_site as i64, cap_stub)?;
    ctx.put(
        cap_site,
        &[bc],
        "KTGL: cap parallel CInflateTask batch to 512 chunks [function match]",
        "stub",
    )?;
    let bn = asm::b(next_site as i64, next_stub)?;
    ctx.put(
        next_site,
        &[bn],
        "KTGL: loop remaining 16 KiB chunks after draining CInflateTask batch [function match]",
        "stub",
    )
}

// =========================================================================
// 11. HAL Basil BaseSystem initialization ordering (TIMING_PAGE 128 B scratch)
// =========================================================================

pub const HAL_BASIL_SCRATCH_BYTES: usize = 128;

const HAL_BASIL_ADD_HASH: u32 = 0x8d9b_cd82;
const HAL_BASIL_EXEC_HASH: u32 = 0x0b8e_a035;
const HAL_BASIL_CREATE_MASTER_HASH: u32 = 0xf5f9_771c;
const HAL_BASIL_ONSETUP_FMT: &[u8] = b"%s.OnSetup(UiSys.Master)\0";
const HAL_BASIL_DEFER_CAP: u32 = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HalBasilInit {
    pub add_fn: usize,
    pub execute_fn: usize,
    pub runner_fn: usize,
    pub create_master_fn: usize,
    pub onsetup_fn: usize,
    pub args_offset: usize,
    pub add_prologue: u32,
    pub execute_prologue: u32,
    pub runner_prologue: u32,
    pub onsetup_call_off: usize,
}

fn hal_basil_hash_refs(module: &MatchImage<'_>, hash_val: u32) -> Vec<(usize, usize, usize)> {
    let lo16 = hash_val & 0xffff;
    let hi16 = (hash_val >> 16) & 0xffff;
    let w_lo = 0x5280_0000 | (lo16 << 5);
    let w_hi = 0x72a0_0000 | (hi16 << 5);
    let img = module.image;
    let te = module.text_end;
    let pat3 = [
        ((w_lo >> 8) & 0xff) as u8,
        ((w_lo >> 16) & 0xff) as u8,
        ((w_lo >> 24) & 0xff) as u8,
    ];
    let mut hits = Vec::new();
    let mut pos_b = 1usize;
    while pos_b + 3 <= te {
        let Some(rel) = memchr::memmem::find(&img[pos_b..te], &pat3) else {
            break;
        };
        let found = pos_b + rel;
        if found % 4 == 1 {
            let i = (found - 1) / 4;
            if (i + 6) * 4 <= te {
                let a = rd_u32(img, i * 4);
                let b = rd_u32(img, (i + 1) * 4);
                if (a & 0xffff_ffe0) == w_lo && (b & 0xffff_ffe0) == w_hi && (a & 31) == (b & 31) {
                    if let Some((reg_fn, reg_end)) = module.fn_of(i * 4) {
                        let hi = (reg_end / 4).saturating_sub(1).min(i + 6);
                        for j in (i + 2)..hi {
                            if let Some(tgt_u64) = adrp_add_target(img, j * 4) {
                                let tgt = tgt_u64 as usize;
                                if module.functions.contains_key(&tgt) {
                                    hits.push((reg_fn, i * 4, tgt));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        pos_b = found + 1;
    }
    hits
}

fn hal_basil_parse_add(
    module: &MatchImage<'_>,
    add_fn: usize,
    relocs: &std::collections::HashMap<u64, u64>,
) -> std::result::Result<(u32, usize, usize), MatchError> {
    let end = module.functions[&add_fn];
    if !(0x40..=0x200).contains(&(end - add_fn)) {
        return Err(MatchError(format!(
            "HAL Basil Add {add_fn:#x} has unexpected size {:#x}",
            end - add_fn
        )));
    }
    let lo = add_fn / 4;
    let hi = (end / 4).min(lo + 24);
    let add_prologue = rd_u32(module.image, lo * 4);
    if (add_prologue & 0xff80_03ff) != 0xd100_03ff {
        return Err(MatchError(format!(
            "HAL Basil Add {add_fn:#x} prologue is not sub sp, sp, #imm"
        )));
    }
    let mut ctx_reg: Option<u32> = None;
    let mut args_reg: Option<u32> = None;
    let mut args_offset: Option<usize> = None;
    let mut has_ldp = false;
    let mut has_ldr10 = false;
    let mut vtable_runners: BTreeSet<usize> = BTreeSet::new();
    for idx in (lo + 1)..hi {
        let w = rd_u32(module.image, idx * 4);
        if ctx_reg.is_none() && (w & 0xffff_ffe0) == 0xf940_0000 {
            ctx_reg = Some(w & 31);
        } else if let Some(cr) = ctx_reg {
            if args_reg.is_none() && (w & 0xffc0_03e0) == (0xf940_0000 | (cr << 5)) {
                let off = (((w >> 10) & 0xfff) * 8) as usize;
                if off > 0 && off <= 0x7ff8 {
                    args_reg = Some(w & 31);
                    args_offset = Some(off);
                }
            } else if let Some(ar) = args_reg {
                if (w & 0xffff_83e0) == (0xa940_0000 | (ar << 5)) {
                    has_ldp = true;
                } else if (w & 0xffff_ffe0) == (0xf940_0800 | (ar << 5)) {
                    has_ldr10 = true;
                }
            }
        }
        if idx + 1 < hi {
            if let Some(vt) = adrp_add_target(module.image, idx * 4) {
                if let Some(&runner_u64) = relocs.get(&(vt + 0x18)) {
                    let runner = runner_u64 as usize;
                    if module.functions.contains_key(&runner) {
                        vtable_runners.insert(runner);
                    }
                }
            }
        }
    }
    let Some(off) = args_offset else {
        return Err(MatchError(format!(
            "HAL Basil Add {add_fn:#x} missing expected VM argument-slot layout"
        )));
    };
    if !(has_ldp && has_ldr10) {
        return Err(MatchError(format!(
            "HAL Basil Add {add_fn:#x} missing expected VM argument-slot layout"
        )));
    }
    if vtable_runners.len() != 1 {
        return Err(MatchError(format!(
            "HAL Basil Add {add_fn:#x}: expected 1 task-vtable runner, found {}",
            vtable_runners.len()
        )));
    }
    let Some(runner) = vtable_runners.into_iter().next() else {
        return Err(MatchError("HAL Basil missing runner".to_owned()));
    };
    Ok((add_prologue, off, runner))
}

fn hal_basil_parse_execute(
    module: &MatchImage<'_>,
    exec_fn: usize,
    expected_args_offset: usize,
) -> std::result::Result<u32, MatchError> {
    let end = module.functions[&exec_fn];
    if !(0x40..=0x200).contains(&(end - exec_fn)) {
        return Err(MatchError(format!(
            "HAL Basil ExecuteAndWait {exec_fn:#x} has unexpected size {:#x}",
            end - exec_fn
        )));
    }
    let lo = exec_fn / 4;
    let hi = (end / 4).min(lo + 16);
    let exec_prologue = rd_u32(module.image, lo * 4);
    if (exec_prologue & 0xffc0_03e0) != 0xa980_03e0 && (exec_prologue & 0xff80_03ff) != 0xd100_03ff
    {
        return Err(MatchError(format!(
            "HAL Basil ExecuteAndWait {exec_fn:#x} has unexpected prologue {exec_prologue:#x}"
        )));
    }
    let mut ctx_reg: Option<u32> = None;
    let mut args_reg: Option<u32> = None;
    let mut has_queue_load = false;
    for idx in (lo + 1)..hi {
        let w = rd_u32(module.image, idx * 4);
        if ctx_reg.is_none() && (w & 0xffff_ffe0) == 0xf940_0000 {
            ctx_reg = Some(w & 31);
        } else if let Some(cr) = ctx_reg {
            if args_reg.is_none() && (w & 0xffc0_03e0) == (0xf940_0000 | (cr << 5)) {
                if (((w >> 10) & 0xfff) * 8) as usize != expected_args_offset {
                    return Err(MatchError(format!(
                        "HAL Basil ExecuteAndWait {exec_fn:#x} args_offset mismatch"
                    )));
                }
                args_reg = Some(w & 31);
            } else if let Some(ar) = args_reg {
                if (w & 0xffff_ffe0) == (0xf940_0000 | (ar << 5)) {
                    has_queue_load = true;
                    break;
                }
            }
        }
    }
    if !has_queue_load {
        return Err(MatchError(format!(
            "HAL Basil ExecuteAndWait {exec_fn:#x} missing VM queue argument load"
        )));
    }
    Ok(exec_prologue)
}

fn hal_basil_verify_runner(
    module: &MatchImage<'_>,
    runner_fn: usize,
) -> std::result::Result<u32, MatchError> {
    let end = module.functions[&runner_fn];
    let lo = runner_fn / 4;
    let hi = end / 4;
    let runner_prologue = rd_u32(module.image, lo * 4);
    if (runner_prologue & 0xff80_03ff) != 0xd100_03ff {
        return Err(MatchError(format!(
            "HAL Basil task runner {runner_fn:#x} prologue is not sub sp, sp, #imm"
        )));
    }
    let mut self_reg: Option<u32> = None;
    for idx in lo..hi.min(lo + 16) {
        let w = rd_u32(module.image, idx * 4);
        if (w & 0xffe0_ffe0) == 0xaa00_03e0
            && ((w >> 16) & 31) == 0
            && (19..=28).contains(&(w & 31))
        {
            self_reg = Some(w & 31);
            break;
        }
    }
    let Some(sr) = self_reg else {
        return Err(MatchError(format!(
            "HAL Basil task runner {runner_fn:#x} does not save task pointer x0"
        )));
    };
    for idx in lo..hi.saturating_sub(2) {
        let w0 = rd_u32(module.image, idx * 4);
        let w1 = rd_u32(module.image, (idx + 1) * 4);
        let w2 = rd_u32(module.image, (idx + 2) * 4);
        let inst_reg = if (w0 & 0xffff_83e0) == (0xa941_0000 | (sr << 5))
            || (w0 & 0xffff_ffe0) == (0xf940_0800 | (sr << 5))
        {
            Some(w0 & 31)
        } else {
            None
        };
        let Some(ir) = inst_reg else { continue };
        if ir == 31 {
            continue;
        }
        if (w1 & 0xffff_ffe0) == (0xf85f_8000 | (ir << 5)) {
            let tr = w1 & 31;
            if tr != 31 && (w2 & 0xffff_ffe0) == (0xf940_0400 | (tr << 5)) {
                return Ok(runner_prologue);
            }
        }
    }
    Err(MatchError(format!(
        "HAL Basil task runner {runner_fn:#x} missing [instance - 8] -> [type + 8] class-name load"
    )))
}

fn hal_basil_locate_ui_onsetup(
    module: &MatchImage<'_>,
) -> std::result::Result<(usize, usize, usize), MatchError> {
    let img = module.image;
    let Some(str_va) = memchr::memmem::find(img, HAL_BASIL_ONSETUP_FMT) else {
        return Err(MatchError(
            "HAL Basil \"%s.OnSetup(UiSys.Master)\" string not found uniquely".to_owned(),
        ));
    };
    if memchr::memmem::find(&img[str_va + 1..], HAL_BASIL_ONSETUP_FMT).is_some() {
        return Err(MatchError(
            "HAL Basil \"%s.OnSetup(UiSys.Master)\" string not found uniquely".to_owned(),
        ));
    }
    let n_words = module.text_end / 4;
    let mut onsetup_fns: BTreeSet<usize> = BTreeSet::new();
    for i in 0..n_words.saturating_sub(1) {
        if adrp_add_target(img, i * 4) == Some(str_va as u64) {
            if let Some((f, _)) = module.fn_of(i * 4) {
                onsetup_fns.insert(f);
            }
        }
    }
    if onsetup_fns.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 HAL Basil UiSys.Master OnSetup function, found {}",
            onsetup_fns.len()
        )));
    }
    let Some(onsetup_fn) = onsetup_fns.into_iter().next() else {
        return Err(MatchError("HAL Basil missing OnSetup".to_owned()));
    };

    let mut call_sites: Vec<(usize, usize)> = Vec::new();
    for i in 0..n_words {
        if let Some(tgt) = bl_target(rd_u32(img, i * 4), i * 4) {
            if tgt == onsetup_fn {
                if let Some((cfn, _)) = module.fn_of(i * 4) {
                    call_sites.push((cfn, i * 4));
                }
            }
        }
    }
    if call_sites.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 HAL Basil OnSetup call site, found {}",
            call_sites.len()
        )));
    }
    let (create_master_fn, call_site) = call_sites[0];
    let cm_targets: BTreeSet<usize> = hal_basil_hash_refs(module, HAL_BASIL_CREATE_MASTER_HASH)
        .into_iter()
        .map(|(_, _, tgt)| tgt)
        .collect();
    if cm_targets.len() != 1 || !cm_targets.contains(&create_master_fn) {
        return Err(MatchError(format!(
            "HAL Basil CreateMaster hash (0xf5f9771c) does not match OnSetup caller {create_master_fn:#x}"
        )));
    }
    Ok((create_master_fn, onsetup_fn, call_site - create_master_fn))
}

pub fn locate_hal_basil_init(
    module: &MatchImage<'_>,
) -> std::result::Result<HalBasilInit, MatchError> {
    let add_hits = hal_basil_hash_refs(module, HAL_BASIL_ADD_HASH);
    if add_hits.is_empty() {
        return Err(MatchError(
            "HAL Basil Parallel.Manager.Add hash (0x8d9bcd82) not found".to_owned(),
        ));
    }
    let exec_hits = hal_basil_hash_refs(module, HAL_BASIL_EXEC_HASH);
    if exec_hits.is_empty() {
        return Err(MatchError(
            "HAL Basil Parallel.Manager.ExecuteAndWait hash (0x0b8ea035) not found".to_owned(),
        ));
    }
    let mut pairs: BTreeSet<(usize, usize)> = BTreeSet::new();
    for &(reg_a, _, add_fn) in &add_hits {
        for &(reg_e, _, exec_fn) in &exec_hits {
            if reg_a == reg_e && add_fn != exec_fn {
                pairs.insert((add_fn, exec_fn));
            }
        }
    }
    if pairs.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 HAL Basil Add/ExecuteAndWait pair, found {}",
            pairs.len()
        )));
    }
    let Some((add_fn, execute_fn)) = pairs.into_iter().next() else {
        return Err(MatchError("HAL Basil missing pair".to_owned()));
    };
    let relocs = got_values(module.image);
    let (add_prologue, args_offset, runner_fn) = hal_basil_parse_add(module, add_fn, &relocs)?;
    let execute_prologue = hal_basil_parse_execute(module, execute_fn, args_offset)?;
    let runner_prologue = hal_basil_verify_runner(module, runner_fn)?;
    let (create_master_fn, onsetup_fn, onsetup_call_off) = hal_basil_locate_ui_onsetup(module)?;
    Ok(HalBasilInit {
        add_fn,
        execute_fn,
        runner_fn,
        create_master_fn,
        onsetup_fn,
        args_offset,
        add_prologue,
        execute_prologue,
        runner_prologue,
        onsetup_call_off,
    })
}

/// Emit HAL Basil `BaseSystem` init ordering stubs using the 128-byte `TIMING_PAGE` scratch slot.
pub fn emit_hal_basil_init(ctx: &mut StubCtx<'_, '_>, m: &HalBasilInit) -> Result<()> {
    let scratch = ctx.scratch;
    if scratch == 0 {
        return Ok(());
    }
    let add = m.add_fn;
    let execute = m.execute_fn;
    let runner = m.runner_fn;
    let onsetup = m.onsetup_fn;
    let onsetup_call = m.create_master_fn + m.onsetup_call_off;

    ctx.site(add, &hex_le(m.add_prologue), "stub")?;
    ctx.site(execute, &hex_le(m.execute_prologue), "stub")?;
    ctx.site(runner, &hex_le(m.runner_prologue), "stub")?;
    ctx.site(
        onsetup_call,
        &hex_le(asm::bl(onsetup_call as i64, onsetup as i64)?),
        "stub",
    )?;

    let args_off_q = (m.args_offset / 8) as u32;
    let dmb_ish = 0xd503_3bbfu32;
    let start = ctx.here();
    let mut la = LabelAsm::new(start);

    // 1) Parallel.Manager.Add wrapper.
    la.label("add_wrapper");
    la.emit(asm::stp_pre(29, 30, 31, -0x20));
    la.emit(0x9100_03fd);
    la.emit(asm::strx(0, 31, 2));
    la.emit_bl_label("add_original");
    la.emit(asm::ldrx(0, 31, 2));
    la.emit(asm::ldrx(8, 0, 0));
    la.emit(asm::ldrx(8, 8, args_off_q));
    la.emit(asm::ldrx(9, 8, 2));
    la.emit_cbz_x_label(9, "add_return");
    la.emit_addr_label(10, "method");
    la.label("add_method_loop");
    la.emit_all(&[0x3840_152b, 0x3840_154c, 0x6b0c_017f]);
    la.emit_b_cond_label(1, "add_return");
    la.emit_cbnz_w_label(11, "add_method_loop");
    la.emit(asm::ldrx(9, 8, 1));
    la.emit_cbz_x_label(9, "add_return");
    la.emit(asm::ldur(9, 9, -8));
    la.emit(asm::ldrx(9, 9, 1));
    la.emit_cbz_x_label(9, "add_return");
    la.emit_addr_label(10, "class");
    la.label("add_class_loop");
    la.emit_all(&[0x3840_152b, 0x3840_154c, 0x6b0c_017f]);
    la.emit_b_cond_label(1, "add_return");
    la.emit_cbnz_w_label(11, "add_class_loop");
    la.emit_addr_abs(10, scratch as i64);
    la.emit_all(&[
        asm::strx(31, 10, 1),
        asm::strx(31, 10, 2),
        asm::strx(31, 10, 3),
        0x5280_002b,
        dmb_ish,
        asm::strx(11, 10, 0),
        dmb_ish,
        asm::ldrx(0, 31, 2),
    ]);
    la.emit_bl_label("exec_original");
    la.emit_addr_abs(10, scratch as i64);
    la.emit_all(&[
        asm::strx(31, 10, 0),
        asm::strx(31, 10, 1),
        dmb_ish,
        asm::ldrx(11, 10, 3),
    ]);
    la.emit_cbz_x_label(11, "add_return");
    la.emit_all(&[
        asm::ldrx(0, 31, 2),
        asm::ldrx(8, 0, 0),
        asm::ldrx(8, 8, args_off_q),
        asm::ldrx(8, 8, 0),
        asm::strx(8, 10, 2),
    ]);
    la.label("add_return");
    la.emit_all(&[asm::ldp_post(29, 30, 31, 0x20), 0xd65f_03c0]);
    la.label("add_original");
    la.emit(m.add_prologue);
    let add_ret_target = (add + 4) as i64;
    la.emit_fixup(move |pc, _| asm::b(pc, add_ret_target));

    // 2) Task runner wrapper.
    la.label("runner_wrapper");
    la.emit_addr_abs(16, scratch as i64);
    la.emit(asm::ldrx(17, 16, 0));
    la.emit_cbnz_x_label(17, "runner_defer");
    la.label("runner_original");
    la.emit(m.runner_prologue);
    let runner_ret_target = (runner + 4) as i64;
    la.emit_fixup(move |pc, _| asm::b(pc, runner_ret_target));
    la.label("runner_defer");
    la.emit(asm::ldrx(9, 0, 2));
    la.emit_cbz_x_label(9, "runner_original");
    la.emit_all(&[asm::ldur(9, 9, -8), asm::ldrx(9, 9, 1)]);
    la.emit_cbz_x_label(9, "runner_original");
    la.emit_addr_label(10, "class");
    la.label("runner_class_loop");
    la.emit_all(&[0x3840_152b, 0x3840_154c, 0x6b0c_017f]);
    la.emit_b_cond_label(1, "runner_original");
    la.emit_cbnz_w_label(11, "runner_class_loop");
    la.emit_all(&[
        asm::stp_pre(29, 30, 31, -0x10),
        0x9100_03fd,
        asm::addi(17, 31, 0, 0),
        asm::strx(17, 16, 1),
        dmb_ish,
    ]);
    la.emit_bl_label("runner_original");
    la.emit_addr_abs(16, scratch as i64);
    la.emit_all(&[
        asm::strx(31, 16, 1),
        dmb_ish,
        asm::ldp_post(29, 30, 31, 0x10),
        0xd65f_03c0,
    ]);

    // 3) CreateMaster -> UiSys.Master::OnSetup call wrapper.
    la.label("onsetup_wrapper");
    la.emit_addr_abs(16, scratch as i64);
    la.emit(asm::ldrx(17, 16, 1));
    la.emit_cbz_x_label(17, "onsetup_run");
    la.emit_all(&[asm::addi(9, 31, 0, 0), 0xcb09_0229, 0xf140_213f]);
    la.emit_b_cond_label(2, "onsetup_run");
    la.emit_cbz_x_label(9, "onsetup_run");
    la.emit_all(&[
        asm::ldrx(10, 16, 3),
        0xf100_001f | (HAL_BASIL_DEFER_CAP << 10) | (10 << 5),
    ]);
    la.emit_b_cond_label(2, "onsetup_run");
    la.emit_all(&[
        asm::addi(11, 16, 0x20, 0),
        0xf82a_7960,
        asm::addi(10, 10, 1, 0),
        asm::strx(10, 16, 3),
        0xd65f_03c0,
    ]);
    la.label("onsetup_run");
    la.emit_addr_abs(16, onsetup as i64);
    la.emit(asm::br(16));

    // 4) Parallel.Manager.ExecuteAndWait wrapper.
    la.label("exec_wrapper");
    la.emit_addr_abs(16, scratch as i64);
    la.emit(asm::ldrx(17, 16, 2));
    la.emit_cbnz_x_label(17, "exec_check");
    la.label("exec_original");
    la.emit(m.execute_prologue);
    let exec_ret_target = (execute + 4) as i64;
    la.emit_fixup(move |pc, _| asm::b(pc, exec_ret_target));
    la.label("exec_check");
    la.emit_all(&[
        asm::ldrx(8, 0, 0),
        asm::ldrx(8, 8, args_off_q),
        asm::ldrx(8, 8, 0),
        asm::cmpr(8, 17),
    ]);
    la.emit_b_cond_label(1, "exec_original");
    la.emit_all(&[
        asm::stp_pre(29, 30, 31, -0x30),
        0x9100_03fd,
        asm::stp(19, 20, 31, 0x10),
        asm::strx(21, 31, 4),
    ]);
    la.emit_bl_label("exec_original");
    la.emit_addr_abs(19, scratch as i64);
    la.emit_all(&[
        asm::strx(31, 19, 2),
        asm::ldrx(20, 19, 3),
        asm::strx(31, 19, 3),
        asm::movx(21, 31),
    ]);
    la.label("flush_loop");
    la.emit(asm::cmpr(21, 20));
    la.emit_b_cond_label(2, "flush_done");
    la.emit_all(&[
        asm::addi(8, 19, 0x20, 0),
        0xf875_7900,
        asm::addi(21, 21, 1, 0),
    ]);
    la.emit_addr_abs(16, onsetup as i64);
    la.emit(asm::blr(16));
    la.emit_b_label("flush_loop");
    la.label("flush_done");
    la.emit_all(&[
        asm::ldrx(21, 31, 4),
        asm::ldp(19, 20, 31, 0x10),
        asm::ldp_post(29, 30, 31, 0x30),
        0xd65f_03c0,
    ]);

    la.emit_cstr_aligned("method", b"InitializeBaseSystem\0");
    la.emit_cstr_aligned("class", b"Scn.Step.Modules\0");

    let labels = la.finish(ctx)?;
    let add_w = labels["add_wrapper"];
    let runner_w = labels["runner_wrapper"];
    let onsetup_w = labels["onsetup_wrapper"];
    let exec_w = labels["exec_wrapper"];

    ctx.put(
        add,
        &[asm::b(add as i64, add_w)?],
        "HAL Basil: complete Modules.InitializeBaseSystem before Info/Decor are added",
        "stub",
    )?;
    ctx.put(
        runner,
        &[asm::b(runner as i64, runner_w)?],
        "HAL Basil: track InitializeBaseSystem worker stack for deferred UiSys OnSetup",
        "stub",
    )?;
    ctx.put(
        onsetup_call,
        &[asm::bl(onsetup_call as i64, onsetup_w)?],
        "HAL Basil: defer UiSys.Master::OnSetup during InitializeBaseSystem until Info completes",
        "stub",
    )?;
    ctx.put(
        execute,
        &[asm::b(execute as i64, exec_w)?],
        "HAL Basil: flush deferred UiSys.Master::OnSetup after Info/Decor complete",
        "stub",
    )
}
