//! Engine-wide `MATCH_CUTS['main']` rules ported from `dm/tools/engine_patches.py`.
//!
//! Includes:
//! 1. `Atelier Lydie & Suelle boot system-load banner deadlock`
//! 2. `Unity 2018 ThreadedStreamBuffer: load-acquires after its store-releases`
//! 3. `REDengine 3 virtual address reservation: 48 GiB -> 2.75 GiB for iOS alias region`
//! 4. `Snowdrop unused 272-byte slot pool: 4,194,304 -> 65,536 slots for iOS alias region`
//! 5. `Monolith ml::Memory::Region: enable recursive mutex` (Switch 1)
//! 6. `Monolith ml::Memory::Region: enable recursive mutex` (Switch 2)

use std::collections::{BTreeMap, BTreeSet};

use crate::engine::re_snowdrop;
use crate::engine::ue::{adrp_page, rd_u32};
use crate::match_ir::{is_pc_relative, signed, Cut, MatchError, MatchImage};

pub const BOOT_SYSLOAD_NAME: &str = "Atelier Lydie & Suelle boot system-load banner deadlock";
pub const UNITY_TSB_NAME: &str =
    "Unity 2018 ThreadedStreamBuffer: load-acquires after its store-releases";
pub const REDENGINE_VA_NAME: &str =
    "REDengine 3 virtual address reservation: 48 GiB \u{2192} 2.75 GiB for iOS alias region";
pub const SNOWDROP_UNUSED_SLOT_NAME: &str =
    "Snowdrop unused 272-byte slot pool: 4,194,304 \u{2192} 65,536 slots for iOS alias region";
pub const MONOLITH_LOCK_NAME: &str =
    "Monolith ml::Memory::Region: enable recursive mutex for concurrent DevFileThread loads";

const RET_WORDS: [u32; 3] = [0xd65f_03c0, 0xd65f_0bff, 0xd65f_0fff];

fn hex_le(w: u32) -> String {
    let b = w.to_le_bytes();
    format!("{:02x}{:02x}{:02x}{:02x}", b[0], b[1], b[2], b[3])
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if (s.len() & 1) != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let hi = (b[i] as char).to_digit(16)?;
        let lo = (b[i + 1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Some(out)
}

#[inline]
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

#[inline]
fn is_branch_or_ret(w: u32) -> bool {
    (w & 0x7c00_0000) == 0x1400_0000
        || (w & 0xff00_0010) == 0x5400_0000
        || matches!(w & 0x7e00_0000, 0x3400_0000 | 0x3600_0000)
        || RET_WORDS.contains(&w)
        || matches!(w & 0xffff_fc1f, 0xd61f_0000 | 0xd63f_0000)
}

fn find_unique_cstr(img: &[u8], text_end: usize, needle_text: &[u8]) -> Result<usize, MatchError> {
    let mut needle = Vec::with_capacity(needle_text.len() + 1);
    needle.extend_from_slice(needle_text);
    needle.push(0);
    let mut hits = Vec::new();
    let mut pos = text_end;
    while pos < img.len() {
        let Some(r) = memchr::memmem::find(&img[pos..], &needle) else {
            break;
        };
        let idx = pos + r;
        if idx == text_end || img[idx - 1] == 0 {
            hits.push(idx);
        }
        pos = idx + 1;
    }
    if hits.len() != 1 {
        return Err(MatchError(format!(
            "{} {:?} strings (need exactly one)",
            hits.len(),
            String::from_utf8_lossy(needle_text)
        )));
    }
    Ok(hits[0])
}

fn find_string_refs(
    img: &[u8],
    start_word: usize,
    end_word: usize,
    target_va: usize,
    dst_reg: Option<u32>,
) -> Vec<(usize, usize)> {
    let page = (target_va & !0xfff) as i64;
    let lo = (target_va & 0xfff) as u32;
    let mut refs = Vec::new();
    for i in start_word..end_word {
        let pc = i * 4;
        if pc + 4 > img.len() {
            break;
        }
        let w = rd_u32(img, pc);
        if (w & 0x9f00_0000) == 0x1000_0000 {
            let immlo = (w >> 29) & 3;
            let immhi = (w >> 5) & 0x7ffff;
            let imm = signed((immhi << 2) | immlo, 21);
            if pc as i64 + imm == target_va as i64 && dst_reg.is_none_or(|d| (w & 31) == d) {
                refs.push((pc, pc));
            }
            continue;
        }
        if (w & 0x9f00_0000) != 0x9000_0000 || adrp_page(w, pc) != page {
            continue;
        }
        let rd = w & 31;
        let hi = (i + 9).min(end_word);
        for j in (i + 1)..hi {
            let jpc = j * 4;
            if jpc + 4 > img.len() {
                break;
            }
            let u = rd_u32(img, jpc);
            if (u & 0xffc0_0000) == 0x9100_0000
                && ((u >> 5) & 31) == rd
                && ((u >> 10) & 0xfff) == lo
                && dst_reg.is_none_or(|d| (u & 31) == d)
            {
                refs.push((pc, jpc));
                break;
            }
            if is_branch_or_ret(u) {
                break;
            }
            if (u & 0x9f00_0000) == 0x9000_0000 && (u & 31) == rd {
                break;
            }
        }
    }
    refs
}

/// 1. `Atelier Lydie & Suelle boot system-load banner deadlock`.
pub fn locate_boot_sysload_hold(module: &MatchImage<'_>) -> Result<Vec<Cut>, MatchError> {
    let img = module.image;
    let mut matches = Vec::new();
    for pc in module.scan_words(&[0x710f_9c1f]) {
        let Some((fn_start, fn_end)) = module.fn_of(pc) else {
            continue;
        };
        if pc + 52 > fn_end || pc + 52 > img.len() {
            continue;
        }
        let w = |i: usize| rd_u32(img, pc + 4 * i);
        let (w1, w2, w3, w4, w5, w6, w7, w8, w9, w10, w11, w12) = (
            w(1),
            w(2),
            w(3),
            w(4),
            w(5),
            w(6),
            w(7),
            w(8),
            w(9),
            w(10),
            w(11),
            w(12),
        );
        if (w1 & 0xff00_001f) != 0x5400_0001 || (w2 & 0xffc0_0000) != 0xbd40_0000 {
            continue;
        }
        let s_a = w2 & 31;
        let x_b = (w2 >> 5) & 31;
        if (w3 & 0xffff_ffe0) != 0x1e2e_1000 {
            continue;
        }
        let s_c = w3 & 31;
        if w4 != (0x1e20_2000 | (s_c << 16) | (s_a << 5)) || w5 != 0x5400_00a5 {
            continue;
        }
        if (w6 & 0x9f00_0000) != 0x9000_0000 {
            continue;
        }
        let x_g = w6 & 31;
        if (w7 & 0xffc0_03ff) != (0xf940_0000 | (x_g << 5) | x_g)
            || w8 != (0x3940_0000 | (x_g << 5) | x_g)
            || (w9 & 0xff00_001f) != (0x3500_0000 | x_g)
            || (w10 & 0xffc0_03ff) != (0xf940_0000 | (x_b << 5))
            || !matches!(w11 & 0xffff_ffe0, 0x3200_07e0 | 0x5280_0060)
        {
            continue;
        }
        let w_s = w11 & 31;
        if (w12 & 0xffc0_03ff) != (0xb900_0000 | (x_b << 5) | w_s) {
            continue;
        }
        let _ = fn_start;
        matches.push(Cut {
            offset: pc + 36,
            old_hex: hex_le(w9),
            new_hex: "1f2003d5".to_owned(),
            reason: BOOT_SYSLOAD_NAME.to_owned(),
        });
    }
    if matches.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 boot system-load banner wait, found {}",
            matches.len()
        )));
    }
    Ok(matches)
}

/// 2. `Unity 2018 ThreadedStreamBuffer: load-acquires after its store-releases`.
pub fn locate_unity_2018_tsb(module: &MatchImage<'_>) -> Result<Vec<Cut>, MatchError> {
    let img = module.image;
    let lim = module.text_end.min(img.len());
    let mut direct: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();
    let mut tail: BTreeMap<u32, Vec<usize>> = BTreeMap::new();

    let mut pos = 0usize;
    while let Some(r) = memchr::memmem::find(&img[pos..lim], &[0x9f, 0x88]) {
        let m_at = pos + r;
        pos = m_at + 1;
        if m_at < 6 {
            continue;
        }
        let p = m_at - 6;
        if (p & 3) != 0 || p + 28 > lim {
            continue;
        }
        let add = rd_u32(img, p);
        let stlr = rd_u32(img, p + 4);
        if (add & 0xffc0_0000) != 0x9100_0000
            || (stlr & 0xffff_fc00) != 0x889f_fc00
            || ((stlr >> 5) & 31) != (add & 31)
        {
            continue;
        }
        let base = (add >> 5) & 31;
        let off = (add >> 10) & 0xfff;
        if !matches!(off, 0x40 | 0x80 | 0xd8 | 0x118) {
            continue;
        }
        let w2 = rd_u32(img, p + 8);
        let w3 = rd_u32(img, p + 12);
        let w4 = rd_u32(img, p + 16);
        let w5 = rd_u32(img, p + 20);
        let w6 = rd_u32(img, p + 24);
        if (w2 & 0xffc0_03e0) == (0x9100_0000 | (base << 5))
            && (w3 & 0xffff_fc00) == 0xb940_0000
            && ((w3 >> 5) & 31) == (w2 & 31)
        {
            direct
                .entry((off, (w2 >> 10) & 0xfff))
                .or_default()
                .push(p + 12);
        } else if (w2 & 0xffff_fc1f) == 0x7100_041f
            && (w3 & 0xff00_001f) == 0x5400_0000
            && (w4 & 0xffc0_03e0) == 0xf940_03e0
            && (w5 & 0xffff_fc00) == 0xb940_0000
            && ((w5 >> 5) & 31) == (w4 & 31)
            && (w6 & 0xff00_001f) == (0x3400_0000 | (w5 & 31))
        {
            tail.entry(off).or_default().push(p + 20);
        }
    }

    let sleep = |name: &str, stored: u32, loaded: u32| -> Result<Vec<usize>, MatchError> {
        let hits = direct.get(&(stored, loaded)).cloned().unwrap_or_default();
        if hits.len() != 1 {
            return Err(MatchError(format!(
                "expected 1 Unity 2018 ThreadedStreamBuffer {name} sleep site, found {}",
                hits.len()
            )));
        }
        let Some((fn_s, _)) = module.fn_of(hits[0]) else {
            return Err(MatchError(format!(
                "expected 1 Unity 2018 ThreadedStreamBuffer {name} sleep site, found 1"
            )));
        };
        let has_spin = (fn_s..hits[0])
            .step_by(4)
            .any(|q| matches!(rd_u32(img, q) & 0xffff_fc1f, 0x710f_9c1f | 0x710f_a01f));
        if !has_spin {
            return Err(MatchError(format!(
                "ThreadedStreamBuffer {name} sleep missing spin limit check"
            )));
        }
        Ok(hits)
    };

    let wake = |name: &str, stored: u32, loaded: u32| -> Result<Vec<usize>, MatchError> {
        let mut by_fn: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
        if let Some(hits) = direct.get(&(stored, loaded)) {
            for &at in hits {
                if let Some(b) = module.fn_of(at) {
                    by_fn.entry(b).or_default().push(at);
                }
            }
        }
        let tails = tail.get(&stored).cloned().unwrap_or_default();
        let mut cands = Vec::new();
        for ((fs, fe), sites) in by_fn {
            let fn_tails: Vec<usize> = tails
                .iter()
                .copied()
                .filter(|&at| fs <= at && at < fe)
                .collect();
            if sites.len() == 2 && fn_tails.len() == 1 {
                let mut all = sites;
                all.extend(fn_tails);
                all.sort_unstable();
                cands.push(all);
            }
        }
        if cands.len() != 1 {
            return Err(MatchError(format!(
                "expected 1 Unity 2018 ThreadedStreamBuffer {name}, found {}",
                cands.len()
            )));
        }
        Ok(cands.remove(0))
    };

    let mut out = Vec::new();
    let specs = [
        (
            sleep("reader", 0x118, 0x80)?,
            "stream reader going to sleep",
            "write position after the store-release of \"reader sleeping\"",
        ),
        (
            wake("reader", 0x40, 0xd8)?,
            "stream reader",
            "\"writer sleeping\" after the store-release of the read position",
        ),
        (
            wake("writer", 0x80, 0x118)?,
            "stream writer",
            "\"reader sleeping\" after the store-release of the write position",
        ),
        (
            sleep("writer", 0xd8, 0x40)?,
            "stream writer going to sleep",
            "read position after the store-release of \"writer sleeping\"",
        ),
    ];
    for (sites, w0, w1) in specs {
        for at in sites {
            let ldr = rd_u32(img, at);
            let ldar = 0x88df_fc00 | (ldr & 0x3ff);
            out.push(Cut {
                offset: at,
                old_hex: hex_le(ldr),
                new_hex: hex_le(ldar),
                reason: format!(
                    "{w0}: ldr w{},[x{}] \u{2192} ldar ({w1})",
                    ldr & 31,
                    (ldr >> 5) & 31
                ),
            });
        }
    }
    Ok(out)
}

/// 3. `REDengine 3 virtual address reservation: 48 GiB -> 2.75 GiB for iOS alias region`.
pub fn locate_redengine_va_reserve(module: &mut MatchImage<'_>) -> Result<Vec<Cut>, MatchError> {
    let img = module.image;
    let lim = module.text_end.min(img.len());
    let mut va1_hits = Vec::new();
    for (fn_off, sites) in module.callers("_ZN2nn2os21AllocateAddressRegionEPmm") {
        let end = module.functions[&fn_off];
        if sites.len() != 1 || end.saturating_sub(fn_off) > 128 {
            continue;
        }
        let n_w = (end - fn_off) / 4;
        let fw = |k: usize| rd_u32(img, fn_off + 4 * k);
        let bl_k = sites[0] / 4;
        let win_lo = bl_k.saturating_sub(6);
        let mov48: Vec<usize> = (win_lo..bl_k)
            .filter(|&k| matches!(fw(k), 0xd2c0_0181 | 0xb25e_07e1))
            .collect();
        if mov48.len() != 1 {
            continue;
        }
        let k48 = mov48[0];
        if (k48..bl_k).any(|k| is_pc_relative(fw(k)) || RET_WORDS.contains(&fw(k))) {
            continue;
        }
        if ((k48 + 1)..bl_k).any(|k| {
            let u = fw(k);
            (u & 31) == 1 && !matches!(u & 0xffc0_0000, 0xb900_0000 | 0xf900_0000 | 0x3900_0000)
        }) {
            continue;
        }
        let has_x0_addr = (win_lo..bl_k).any(|k| {
            let u = fw(k);
            if (u & 0xffc0_001f) == 0x9100_0000 {
                let r = (u >> 5) & 31;
                (win_lo..k).any(|j| (fw(j) & 0x9f00_001f) == (0x9000_0000 | r))
            } else {
                false
            }
        });
        if !has_x0_addr {
            continue;
        }
        let has_4k = ((bl_k + 1)..n_w).any(|k| matches!(fw(k) & !0x1f, 0x3214_03e0 | 0x5282_0000));
        if !has_4k {
            continue;
        }
        va1_hits.push(Cut {
            offset: fn_off + k48 * 4,
            old_hex: hex_le(fw(k48)),
            new_hex: "0100b6d2".to_owned(),
            reason: "REDengine 3 VA reservation: mov x1,#0xc00000000 (48 GiB) \u{2192} #0xb0000000 (2.75 GiB)".to_owned(),
        });
    }
    if va1_hits.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 REDengine 3 48 GiB VA reservation wrapper, found {}",
            va1_hits.len()
        )));
    }

    let mut seen_fns = BTreeSet::new();
    let mut va2_hits = Vec::new();
    for idx_abs in 0..(lim / 4) {
        let w = rd_u32(img, idx_abs * 4);
        if !matches!(w & !0x1f, 0xd2c0_0040 | 0xb25f_03e0) {
            continue;
        }
        let Some((fn_off, end)) = module.fn_of(idx_abs * 4) else {
            continue;
        };
        if !seen_fns.insert(fn_off) || end.saturating_sub(fn_off) > 256 {
            continue;
        }
        let n_w = (end - fn_off) / 4;
        let fw = |k: usize| rd_u32(img, fn_off + 4 * k);
        let i8: Vec<usize> = (0..n_w)
            .filter(|&k| matches!(fw(k) & !0x1f, 0xd2c0_0040 | 0xb25f_03e0))
            .collect();
        let i32_: Vec<usize> = (0..n_w)
            .filter(|&k| matches!(fw(k) & !0x1f, 0xd2c0_0100 | 0xb25d_03e0))
            .collect();
        if i8.len() != 1 || i32_.len() != 1 || i8[0] >= i32_[0] {
            continue;
        }
        let (k8, k32) = (i8[0], i32_[0]);
        let (r8, r32) = (fw(k8) & 31, fw(k32) & 31);
        if r8 > 28 || r32 > 28 {
            continue;
        }
        let bls_mid: Vec<usize> = ((k8 + 1)..k32)
            .filter(|&k| (fw(k) & 0xfc00_0000) == 0x9400_0000)
            .collect();
        let bls_end: Vec<usize> = ((k32 + 1)..n_w)
            .filter(|&k| (fw(k) & 0xfc00_0000) == 0x9400_0000)
            .collect();
        if bls_mid.is_empty() || bls_end.is_empty() {
            continue;
        }
        let has_3 = ((bls_mid[bls_mid.len() - 1] + 1)..bls_end[bls_end.len() - 1]).any(|k| {
            matches!(
                fw(k) & !0x1f,
                0x3200_07e0 | 0x5280_0060 | 0xb240_07e0 | 0xd280_0060
            )
        });
        if !has_3 {
            continue;
        }
        va2_hits.push(vec![
            Cut {
                offset: fn_off + k8 * 4,
                old_hex: hex_le(fw(k8)),
                new_hex: hex_le(0xd2a3_0000 | r8),
                reason: format!(
                    "REDengine 3 small-block VA range: mov x{r8},#0x200000000 (8 GiB) \u{2192} #0x18000000 (384 MiB)"
                ),
            },
            Cut {
                offset: fn_off + k32 * 4,
                old_hex: hex_le(fw(k32)),
                new_hex: hex_le(0xd2b2_0000 | r32),
                reason: format!(
                    "REDengine 3 TLSF heap VA range: mov x{r32},#0x800000000 (32 GiB) \u{2192} #0x90000000 (2.25 GiB)"
                ),
            },
        ]);
    }
    if va2_hits.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 REDengine 3 sub-range VA initializer, found {}",
            va2_hits.len()
        )));
    }
    let mut out = va1_hits;
    out.extend(va2_hits.remove(0));
    Ok(out)
}

/// 4. `Snowdrop unused 272-byte slot pool: 4,194,304 -> 65,536 slots for iOS alias region`.
pub fn locate_snowdrop_unused_slot_pool(
    module: &mut MatchImage<'_>,
) -> Result<Vec<Cut>, MatchError> {
    let img = module.image;
    let lim = module.text_end.min(img.len());
    if re_snowdrop::find_snowdrop_pools(img, module.text_end)
        .0
        .is_none()
    {
        return Err(MatchError(
            "not a Snowdrop three-pool engine binary".to_owned(),
        ));
    }
    let mut cand_idxs = BTreeSet::new();
    for pat in [[0x01u8, 0x08, 0xa0, 0x52], [0xe1, 0x03, 0x0a, 0x32]] {
        let mut pos = 0usize;
        while let Some(r) = memchr::memmem::find(&img[pos..lim], &pat) {
            let q = pos + r;
            if (q & 3) == 0 {
                cand_idxs.insert(q / 4);
            }
            pos = q + 1;
        }
    }
    let mut hits = Vec::new();
    for idx_abs in cand_idxs {
        let w_cnt = rd_u32(img, idx_abs * 4);
        let Some((fn_start, fn_end)) = module.fn_of(idx_abs * 4) else {
            continue;
        };
        let base_i = fn_start / 4;
        let n_w = (fn_end - fn_start) / 4;
        let fw = |k: usize| rd_u32(img, fn_start + 4 * k);
        let w1_k = idx_abs - base_i;
        let mut bl_k = None;
        for k in (w1_k + 1)..n_w.min(w1_k + 8) {
            let u = fw(k);
            if (u & 0xfc00_0000) == 0x9400_0000 {
                bl_k = Some(k);
                break;
            }
            if is_pc_relative(u) || RET_WORDS.contains(&u) {
                break;
            }
            if (u & 31) == 1 && !matches!(u & 0xffc0_0000, 0xb900_0000 | 0xf900_0000 | 0x3900_0000)
            {
                break;
            }
        }
        let Some(bl_k) = bl_k else { continue };
        let arg_lo = bl_k.saturating_sub(7);
        let w2_ks: Vec<usize> = (arg_lo..bl_k).filter(|&k| fw(k) == 0x5280_2202).collect();
        let w3_ks: Vec<usize> = (arg_lo..bl_k)
            .filter(|&k| matches!(fw(k), 0x2a1f_03e3 | 0xaa1f_03e3 | 0x5280_0003))
            .collect();
        let w4_ks: Vec<usize> = (arg_lo..bl_k)
            .filter(|&k| matches!(fw(k), 0x2a1f_03e4 | 0xaa1f_03e4 | 0x5280_0004))
            .collect();
        let x0_ks: Vec<usize> = (arg_lo..bl_k)
            .filter(|&k| {
                let u = fw(k);
                (u & 0xffe0_ffff) == 0xaa00_03e0 && (19..=28).contains(&((u >> 16) & 31))
            })
            .collect();
        if w2_ks.is_empty() || w3_ks.is_empty() || w4_ks.is_empty() || x0_ks.len() != 1 {
            continue;
        }
        let r_pool = (fw(x0_ks[0]) >> 16) & 31;
        let setup_lo = w1_k
            .min(w2_ks[w2_ks.len() - 1])
            .min(w3_ks[w3_ks.len() - 1])
            .min(w4_ks[w4_ks.len() - 1])
            .min(x0_ks[0]);
        if (setup_lo..bl_k).any(|k| is_pc_relative(fw(k)) || RET_WORDS.contains(&fw(k))) {
            continue;
        }
        let targets = module.function_branch_targets(fn_start);
        if ((setup_lo + 1)..=bl_k).any(|j| targets.contains(&(fn_start + j * 4))) {
            continue;
        }
        let mut got_ok = false;
        for m in (0..bl_k).rev() {
            let um = fw(m);
            let is_ldr = (um & 0xffc0_001f) == (0xf940_0000 | r_pool);
            let is_add = (um & 0xffc0_001f) == (0x9100_0000 | r_pool);
            if !(is_ldr || is_add) {
                continue;
            }
            let rp = (um >> 5) & 31;
            if (m.saturating_sub(5)..m).any(|k| (fw(k) & 0x9f00_001f) == (0x9000_0000 | rp)) {
                got_ok = true;
                break;
            }
        }
        if !got_ok {
            continue;
        }
        let Some(callee) = bl_target(fw(bl_k), (base_i + bl_k) * 4) else {
            continue;
        };
        let Some(&callee_end) = module.functions.get(&callee) else {
            continue;
        };
        let c_hi = callee_end.min(callee + 40);
        if !(callee..c_hi)
            .step_by(4)
            .any(|p| matches!(rd_u32(img, p), 0x9ba1_7c43 | 0x9ba2_7c23))
        {
            continue;
        }
        if bl_k + 3 >= n_w {
            continue;
        }
        let (w_chk, w_ld, w_st) = (fw(bl_k + 1), fw(bl_k + 2), fw(bl_k + 3));
        if (w_chk & 0xfff8_001f) != 0x3600_0000 && (w_chk & 0xff00_001f) != 0x3400_0000 {
            continue;
        }
        if (w_ld & 0xffc0_03e0) != (0xf940_0000 | (r_pool << 5)) {
            continue;
        }
        let r_tmp = w_ld & 31;
        let off1 = ((w_ld >> 10) & 0xfff) * 8;
        if (w_st & 0xffc0_03ff) != (0xf900_0000 | (r_pool << 5) | r_tmp) {
            continue;
        }
        let off2 = ((w_st >> 10) & 0xfff) * 8;
        if off1 == off2 {
            continue;
        }
        let mut imports = BTreeSet::new();
        for k in 0..n_w {
            let u = fw(k);
            if (u & 0x7c00_0000) == 0x1400_0000 {
                let tgt = (base_i + k) as i64 * 4 + signed(u & 0x03ff_ffff, 26) * 4;
                if tgt >= 0 {
                    if let Some(sym) = module.plt_import(tgt as usize) {
                        imports.insert(sym);
                    }
                }
            }
        }
        if !imports.contains("__cxa_guard_acquire")
            || !imports.contains("__cxa_guard_release")
            || !imports.contains("memset")
        {
            continue;
        }
        hits.push(Cut {
            offset: fn_start + w1_k * 4,
            old_hex: hex_le(w_cnt),
            new_hex: "2100a052".to_owned(),
            reason: "Snowdrop unused 272-byte slot pool: 4,194,304 \u{2192} 65,536 slots, 1.06 GiB \u{2192} 17 MiB (mov w1,#0x10000)".to_owned(),
        });
    }
    if hits.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 Snowdrop unused 272-byte slot pool initializer, found {}",
            hits.len()
        )));
    }
    Ok(hits)
}

/// 5. `Monolith ml::Memory::Region` (Switch 1).
pub fn locate_monolith_region_lock(module: &mut MatchImage<'_>) -> Result<Vec<Cut>, MatchError> {
    let img = module.image;
    let text_end = module.text_end;
    let data_va = find_unique_cstr(img, text_end, b"CloudData")?;
    let top_va = find_unique_cstr(img, text_end, b"CloudTop")?;
    let work_va = find_unique_cstr(img, text_end, b"CloudWork")?;
    let data_refs = find_string_refs(img, 0, text_end / 4, data_va, Some(2));
    if data_refs.len() != 1 {
        return Err(MatchError(format!(
            "{} x2 references to CloudData (need exactly one)",
            data_refs.len()
        )));
    }
    let (data_adrp, data_add) = data_refs[0];
    let owners: Vec<(usize, usize)> = module
        .functions
        .iter()
        .filter_map(|(&s, &e)| {
            if s <= data_adrp && data_add < e {
                Some((s, e))
            } else {
                None
            }
        })
        .collect();
    if owners.len() != 1 {
        return Err(MatchError(format!(
            "{} unwind functions own CloudData reference at {data_adrp:#x}",
            owners.len()
        )));
    }
    let (start, end) = owners[0];
    let top_refs = find_string_refs(img, start / 4, end / 4, top_va, Some(2));
    let work_refs = find_string_refs(img, start / 4, end / 4, work_va, Some(2));
    if top_refs.len() != 1 || work_refs.len() != 1 {
        return Err(MatchError(format!(
            "expected unique CloudTop/CloudWork refs in {start:#x}"
        )));
    }
    if !(top_refs[0].1 < data_adrp && data_add < work_refs[0].0) {
        return Err(MatchError(format!(
            "CloudTop/CloudData/CloudWork order mismatch in {start:#x}"
        )));
    }
    let next_bl_after = |add_pc: usize| -> Result<usize, MatchError> {
        for pc in ((add_pc + 4)..(add_pc + 68).min(end)).step_by(4) {
            let w = rd_u32(img, pc);
            if let Some(t) = bl_target(w, pc) {
                return Ok(t);
            }
            if (w & 0xfc00_0000) == 0x1400_0000
                || (w & 0xff00_0010) == 0x5400_0000
                || matches!(w & 0x7e00_0000, 0x3400_0000 | 0x3600_0000)
                || w == 0xd65f_03c0
            {
                break;
            }
        }
        Err(MatchError(format!(
            "no straight-line bl after string load at {add_pc:#x}"
        )))
    };
    let top_callee = next_bl_after(top_refs[0].1)?;
    let wrap = next_bl_after(data_add)?;
    let work_callee = next_bl_after(work_refs[0].1)?;
    if !(top_callee == wrap && wrap == work_callee) {
        return Err(MatchError(
            "CloudTop/CloudData/CloudWork call different functions".to_owned(),
        ));
    }
    let Some(&wrap_end) = module.functions.get(&wrap) else {
        return Err(MatchError(format!(
            "Region::create wrapper at {wrap:#x} has no unwind entry"
        )));
    };
    let wrap_size = wrap_end - wrap;
    if !(0x20..=0x80).contains(&wrap_size) {
        return Err(MatchError(format!(
            "Region::create wrapper at {wrap:#x} has unexpected size {wrap_size:#x}"
        )));
    }
    let and_pcs: Vec<usize> = (wrap..wrap_end)
        .step_by(4)
        .filter(|&pc| rd_u32(img, pc) == 0x1200_0063)
        .collect();
    if and_pcs.len() != 1 {
        return Err(MatchError(format!(
            "Region::create wrapper at {wrap:#x} has {} `and w3, w3, #1` instructions",
            and_pcs.len()
        )));
    }
    if !(wrap..wrap_end)
        .step_by(4)
        .any(|pc| matches!(rd_u32(img, pc), 0x3200_03e4 | 0x5280_0024))
        || !(wrap..wrap_end)
            .step_by(4)
            .any(|pc| matches!(rd_u32(img, pc), 0x321c_03e5 | 0x5280_0205))
    {
        return Err(MatchError(format!(
            "Region::create wrapper at {wrap:#x} missing w4=#1 or w5=#0x10"
        )));
    }
    let bls: Vec<(usize, usize)> = (wrap..wrap_end)
        .step_by(4)
        .filter_map(|pc| bl_target(rd_u32(img, pc), pc).map(|t| (pc, t)))
        .collect();
    if bls.len() != 1 || !module.functions.contains_key(&bls[0].1) {
        return Err(MatchError(format!(
            "Region::create wrapper at {wrap:#x} does not call a single unwind function"
        )));
    }
    let (and_pc, bl_pc) = (and_pcs[0], bls[0].0);
    if and_pc >= bl_pc {
        return Err(MatchError(format!(
            "Region::create wrapper `and w3, w3, #1` at {and_pc:#x} is not before bl"
        )));
    }
    for pc in ((and_pc + 4)..bl_pc).step_by(4) {
        let Some(op) = module.md.disasm_word(rd_u32(img, pc), pc as u64) else {
            return Err(MatchError(format!(
                "undecodable instruction in Region::create wrapper at {wrap:#x}"
            )));
        };
        if matches!(
            op.mnemonic.as_str(),
            "b" | "bl" | "br" | "blr" | "ret" | "cbz" | "cbnz" | "tbz" | "tbnz"
        ) || op.mnemonic.starts_with("b.")
        {
            return Err(MatchError(format!(
                "branch {} inside Region::create wrapper at {pc:#x}",
                op.mnemonic
            )));
        }
        if op.regs_write.iter().any(|&r| {
            let n = module.md.reg_name(r);
            n == "x3" || n == "w3"
        }) {
            return Err(MatchError(format!(
                "w3 overwritten at {pc:#x} before Region::create bl"
            )));
        }
    }
    Ok(vec![Cut {
        offset: and_pc,
        old_hex: "63000012".to_owned(),
        new_hex: "23008052".to_owned(),
        reason: "Monolith ml::Memory::Region: enable recursive mutex (and w3, w3, #1 \u{2192} mov w3, #1) for concurrent DevFileThread loads".to_owned(),
    }])
}

fn find_monolith_region_flag_cut(
    module: &mut MatchImage<'_>,
    start: usize,
    label: &str,
) -> Result<(usize, usize, u32), MatchError> {
    let img = module.image;
    let end = module.functions[&start];
    let targets = module.function_branch_targets(start);
    let mut matches = Vec::new();
    let touches = |names: &[&str], num: u32| -> bool {
        let wn = format!("w{num}");
        let xn = format!("x{num}");
        names.iter().any(|&n| n == wn || n == xn)
    };
    let writes_flags = |mnem: &str, written: &[&str]| -> bool {
        written.contains(&"nzcv")
            || matches!(
                mnem,
                "cmp"
                    | "cmn"
                    | "tst"
                    | "fcmp"
                    | "fcmpe"
                    | "ccmp"
                    | "ccmn"
                    | "msr"
                    | "adds"
                    | "subs"
                    | "ands"
                    | "bics"
                    | "adcs"
                    | "sbcs"
            )
    };
    for pc_38 in (start..end).step_by(4) {
        let w_38 = rd_u32(img, pc_38);
        if (w_38 & 0xffff_ffe0) != 0x5280_0700 {
            continue;
        }
        let r_false = w_38 & 31;
        let mut slot_info = None;
        let mut back = pc_38;
        let blo = start.max(pc_38.saturating_sub(48));
        while back >= blo + 4 {
            back -= 4;
            let bw = rd_u32(img, back);
            if let Some(t) = bl_target(bw, back) {
                slot_info = Some((back, t));
                break;
            }
            if is_branch_or_ret(bw) {
                break;
            }
        }
        let Some((slot_bl_pc, slot_alloc)) = slot_info else {
            continue;
        };
        if !module.functions.contains_key(&slot_alloc) {
            continue;
        }
        let blk_start = slot_bl_pc + 4;
        let mut blk_end = end.min(blk_start + 96);
        for cur in (blk_start..blk_end).step_by(4) {
            if is_branch_or_ret(rd_u32(img, cur)) {
                blk_end = cur;
                break;
            }
        }
        if pc_38 >= blk_end {
            continue;
        }
        let blk_pcs: Vec<usize> = (blk_start..blk_end).step_by(4).collect();
        let tst_pcs: Vec<usize> = blk_pcs
            .iter()
            .copied()
            .filter(|&p| (rd_u32(img, p) & 0xffff_fc1f) == 0x7200_001f)
            .collect();
        let t3a_hits: Vec<(usize, u32)> = blk_pcs
            .iter()
            .filter_map(|&p| {
                let w = rd_u32(img, p);
                if (w & 0xffff_ffe0) == 0x5280_0740 {
                    Some((p, w & 31))
                } else {
                    None
                }
            })
            .collect();
        if tst_pcs.len() != 1 || t3a_hits.len() != 1 {
            continue;
        }
        let tst_pc = tst_pcs[0];
        let (pc_3a, r_true) = t3a_hits[0];
        if r_true == r_false {
            continue;
        }
        let mut csel_hit = None;
        let after = tst_pc.max(pc_38).max(pc_3a);
        for &p in &blk_pcs {
            let w = rd_u32(img, p);
            if p <= after || (w & 0xffe0_0c00) != 0x1a80_0000 {
                continue;
            }
            let rm = (w >> 16) & 31;
            let cond = (w >> 12) & 15;
            let rn = (w >> 5) & 31;
            let rd = w & 31;
            if (cond == 1 && rn == r_true && rm == r_false)
                || (cond == 0 && rn == r_false && rm == r_true)
            {
                csel_hit = Some((p, rd));
                break;
            }
        }
        let Some((csel_pc, r_out)) = csel_hit else {
            continue;
        };
        let mut flag_tail = None;
        for (idx, &p) in blk_pcs.iter().enumerate() {
            let w = rd_u32(img, p);
            if p <= csel_pc || (w & 0xffff_fc00) != 0xb940_c800 {
                continue;
            }
            let r_slot = (w >> 5) & 31;
            let r_ldr = w & 31;
            let mut and_hit = None;
            let mut orr_hit = None;
            let mut str_hit = None;
            for &p2 in &blk_pcs[(idx + 1)..] {
                let w2 = rd_u32(img, p2);
                if and_hit.is_none() {
                    if (w2 & 0xffff_fc00) == 0x121e_7800 && ((w2 >> 5) & 31) == r_ldr {
                        and_hit = Some((p2, w2 & 31));
                    }
                } else if orr_hit.is_none() {
                    if let Some((_, r_and)) = and_hit {
                        if (w2 & 0xffe0_fc00) == 0x2a00_0000 {
                            let rn = (w2 >> 5) & 31;
                            let rm = (w2 >> 16) & 31;
                            if (rn == r_and && rm == r_out) || (rn == r_out && rm == r_and) {
                                orr_hit = Some((p2, w2 & 31));
                            }
                        }
                    }
                } else if let Some((_, r_orr)) = orr_hit {
                    if (w2 & 0xffff_fc00) == 0xb900_c800
                        && ((w2 >> 5) & 31) == r_slot
                        && (w2 & 31) == r_orr
                    {
                        str_hit = Some(p2);
                        break;
                    }
                }
            }
            if let (Some((and_pc, r_and)), Some((orr_pc, r_orr)), Some(str_pc)) =
                (and_hit, orr_hit, str_hit)
            {
                flag_tail = Some((p, r_slot, r_ldr, and_pc, r_and, orr_pc, r_orr, str_pc));
                break;
            }
        }
        let Some((ldr_pc, r_slot, r_ldr, and_pc, r_and, orr_pc, r_orr, str_pc)) = flag_tail else {
            continue;
        };
        if ((blk_start + 4)..=str_pc)
            .step_by(4)
            .any(|p| targets.contains(&p))
        {
            continue;
        }
        let mut ok = true;
        for addr in (blk_start..=str_pc).step_by(4) {
            let Some(op) = module.md.disasm_word(rd_u32(img, addr), addr as u64) else {
                ok = false;
                break;
            };
            let reads: Vec<&str> = op
                .regs_read
                .iter()
                .map(|&r| module.md.reg_name(r))
                .collect();
            let writes: Vec<&str> = op
                .regs_write
                .iter()
                .map(|&r| module.md.reg_name(r))
                .collect();
            if tst_pc < addr && addr < csel_pc && writes_flags(&op.mnemonic, &writes) {
                ok = false;
                break;
            }
            if pc_38 < addr
                && addr < csel_pc
                && (touches(&reads, r_false) || touches(&writes, r_false))
            {
                ok = false;
                break;
            }
            if pc_3a < addr && addr < csel_pc && touches(&writes, r_true) {
                ok = false;
                break;
            }
            if csel_pc < addr && addr < orr_pc && touches(&writes, r_out) {
                ok = false;
                break;
            }
            if ldr_pc < addr && addr < str_pc && touches(&writes, r_slot) {
                ok = false;
                break;
            }
            if ldr_pc < addr && addr < and_pc && touches(&writes, r_ldr) {
                ok = false;
                break;
            }
            if and_pc < addr && addr < orr_pc && touches(&writes, r_and) {
                ok = false;
                break;
            }
            if orr_pc < addr && addr < str_pc && touches(&writes, r_orr) {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }
        if r_out != r_false {
            let mut dead = false;
            for check_pc in ((csel_pc + 4)..blk_end).step_by(4) {
                let Some(op) = module
                    .md
                    .disasm_word(rd_u32(img, check_pc), check_pc as u64)
                else {
                    break;
                };
                let reads: Vec<&str> = op
                    .regs_read
                    .iter()
                    .map(|&r| module.md.reg_name(r))
                    .collect();
                let writes: Vec<&str> = op
                    .regs_write
                    .iter()
                    .map(|&r| module.md.reg_name(r))
                    .collect();
                if touches(&reads, r_false) {
                    break;
                }
                if touches(&writes, r_false) {
                    dead = true;
                    break;
                }
            }
            if !dead {
                continue;
            }
        }
        matches.push((slot_alloc, pc_38, r_false));
    }
    if matches.len() != 1 {
        return Err(MatchError(format!(
            "{label} at {start:#x}: {} verified region-flag sequences (need 1)",
            matches.len()
        )));
    }
    Ok(matches[0])
}

/// 6. `Monolith ml::Memory::Region` (Switch 2 / stripped names).
pub fn locate_monolith_region_lock_s2(module: &mut MatchImage<'_>) -> Result<Vec<Cut>, MatchError> {
    let img = module.image;
    let text_end = module.text_end;
    let shd_va = find_unique_cstr(img, text_end, b"/monolib/shader/cloud/shd_cloud.wishp")?;
    let shd_refs = find_string_refs(img, 0, text_end / 4, shd_va, None);
    if shd_refs.len() != 1 {
        return Err(MatchError(format!(
            "{} references to shd_cloud.wishp (need exactly one)",
            shd_refs.len()
        )));
    }
    let (ref_lo, ref_hi) = shd_refs[0];
    let holder_owners: Vec<usize> = module
        .functions
        .iter()
        .filter_map(|(&s, &e)| {
            if s <= ref_lo && ref_hi < e {
                Some(s)
            } else {
                None
            }
        })
        .collect();
    if holder_owners.len() != 1 {
        return Err(MatchError(format!(
            "{} unwind functions own shd_cloud.wishp reference",
            holder_owners.len()
        )));
    }
    let holder_start = holder_owners[0];
    let holder_callers: Vec<usize> = (0..(text_end / 4))
        .filter_map(|i| {
            let pc = i * 4;
            if bl_target(rd_u32(img, pc), pc) == Some(holder_start) {
                Some(pc)
            } else {
                None
            }
        })
        .collect();
    if holder_callers.len() != 1 {
        return Err(MatchError(format!(
            "{} direct callers of CloudShaderHolder",
            holder_callers.len()
        )));
    }
    let holder_call_pc = holder_callers[0];
    let Some((cloud_start, _)) = module.fn_of(holder_call_pc) else {
        return Err(MatchError(
            "no unwind function owns CloudShaderHolder call".to_owned(),
        ));
    };
    let prior_bls: Vec<usize> = (cloud_start..holder_call_pc)
        .step_by(4)
        .filter_map(|pc| bl_target(rd_u32(img, pc), pc))
        .collect();
    let triples: BTreeSet<usize> = prior_bls
        .windows(3)
        .filter_map(|w| {
            if w[0] == w[1] && w[1] == w[2] {
                Some(w[0])
            } else {
                None
            }
        })
        .collect();
    if triples.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 callee called 3 times consecutively in CloudSystem, got {}",
            triples.len()
        )));
    }
    let wrap = triples.into_iter().next().unwrap_or(0);
    let Some(&wrap_end) = module.functions.get(&wrap) else {
        return Err(MatchError(format!(
            "Region::create wrapper at {wrap:#x} has no unwind entry"
        )));
    };
    let wrap_size = wrap_end - wrap;
    if !(wrap_size > 0x80 && wrap_size <= 0x180) {
        return Err(MatchError(format!(
            "Switch 2 Region::create wrapper at {wrap:#x} has unexpected size {wrap_size:#x}"
        )));
    }
    let has_w4_3 = (wrap..wrap_end)
        .step_by(4)
        .any(|pc| matches!(rd_u32(img, pc), 0x5280_0064 | 0x3200_07e4));
    let has_w4_1 = (wrap..wrap_end)
        .step_by(4)
        .any(|pc| matches!(rd_u32(img, pc), 0x5280_0024 | 0x3200_03e4));
    let has_w5_10 = (wrap..wrap_end)
        .step_by(4)
        .any(|pc| matches!(rd_u32(img, pc), 0x321c_03e5 | 0x5280_0205));
    if !(has_w4_3 && has_w4_1 && has_w5_10) {
        return Err(MatchError(format!(
            "Switch 2 Region::create wrapper at {wrap:#x} missing expected constants"
        )));
    }
    let wrap_bls: Vec<usize> = (wrap..wrap_end)
        .step_by(4)
        .filter_map(|pc| bl_target(rd_u32(img, pc), pc))
        .collect();
    if wrap_bls.len() != 1 || !module.functions.contains_key(&wrap_bls[0]) {
        return Err(MatchError(format!(
            "Switch 2 Region::create wrapper at {wrap:#x} does not call a single unwind function"
        )));
    }
    let impl_fn = wrap_bls[0];
    let impl_end = module.functions[&impl_fn];
    let mut reg_targets = BTreeSet::new();
    for pc in (impl_fn..impl_end).step_by(4) {
        if (rd_u32(img, pc) & 0xffff_fc1f) != 0x1200_0003 {
            continue;
        }
        for nxt in ((pc + 4)..(pc + 36).min(impl_end)).step_by(4) {
            let nw = rd_u32(img, nxt);
            if let Some(t) = bl_target(nw, nxt) {
                if module.functions.contains_key(&t) && t != impl_fn {
                    reg_targets.insert(t);
                }
                break;
            }
            if is_branch_or_ret(nw) {
                break;
            }
        }
    }
    if reg_targets.len() != 1 {
        return Err(MatchError(format!(
            "Region::create_impl at {impl_fn:#x}: {} Region::register callees",
            reg_targets.len()
        )));
    }
    let reg_fn = reg_targets.into_iter().next().unwrap_or(0);
    let (impl_alloc, impl_pc, impl_rd) =
        find_monolith_region_flag_cut(module, impl_fn, "Region::create_impl")?;
    let (reg_alloc, reg_pc, reg_rd) =
        find_monolith_region_flag_cut(module, reg_fn, "Region::register")?;
    if impl_alloc != reg_alloc {
        return Err(MatchError(
            "Region::create_impl and Region::register use different slot allocators".to_owned(),
        ));
    }
    Ok(vec![
        Cut {
            offset: impl_pc,
            old_hex: hex_le(0x5280_0700 | impl_rd),
            new_hex: hex_le(0x5280_0740 | impl_rd),
            reason: format!(
                "Monolith ml::Memory::Region::create_impl: enable recursive mutex (mov w{impl_rd}, #0x38 \u{2192} #0x3a)"
            ),
        },
        Cut {
            offset: reg_pc,
            old_hex: hex_le(0x5280_0700 | reg_rd),
            new_hex: hex_le(0x5280_0740 | reg_rd),
            reason: format!(
                "Monolith ml::Memory::Region::register: enable recursive mutex (mov w{reg_rd}, #0x38 \u{2192} #0x3a)"
            ),
        },
    ])
}

/// Apply all engine-wide `MATCH_CUTS['main']` rules, matching `patch_nso.py` non-red semantics.
pub fn resolve_engine_match_cuts(
    module: &mut MatchImage<'_>,
    name: &str,
    existing_touched: &BTreeSet<usize>,
) -> Vec<Cut> {
    if name != "main" {
        return Vec::new();
    }
    let mut touched = existing_touched.clone();
    let mut out = Vec::new();
    type EngineRule = fn(&mut MatchImage<'_>) -> Result<Vec<Cut>, MatchError>;
    let rules: [EngineRule; 6] = [
        |m| locate_boot_sysload_hold(m),
        |m| locate_unity_2018_tsb(m),
        locate_redengine_va_reserve,
        locate_snowdrop_unused_slot_pool,
        locate_monolith_region_lock,
        locate_monolith_region_lock_s2,
    ];
    for loc in rules {
        let Ok(cuts) = loc(module) else { continue };
        let mut ok = true;
        for c in &cuts {
            let Some(ob) = decode_hex(&c.old_hex) else {
                ok = false;
                break;
            };
            if module.image.get(c.offset..c.offset + ob.len()) != Some(ob.as_slice()) {
                ok = false;
                break;
            }
            if (c.offset..c.offset + ob.len()).any(|o| touched.contains(&o)) {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }
        for c in &cuts {
            let n = c.old_hex.len() / 2;
            for o in c.offset..c.offset + n {
                touched.insert(o);
            }
        }
        out.extend(cuts);
    }
    out
}
