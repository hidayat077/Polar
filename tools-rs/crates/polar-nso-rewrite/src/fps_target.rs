//! Engine-agnostic and engine-specific target frame-rate detectors (`dm/tools/fps_target.py` port).
//!
//! Operates directly on flat `&[u8]` slices with zero per-instruction heap allocations.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use polar_core::nso_syms;

use crate::code;
use crate::engine::ue::{adrp_page, approx_writes, is_adrp, rd_u32};
use crate::loader_census;
use crate::match_ir::{adrp_add_target, MatchImage};

pub const MIN_READERS: usize = 8;
pub const SIXTY: u32 = 0x4270_0000; // 60.0f

#[inline]
fn movz_w(w: u32) -> Option<(u32, u32)> {
    if (w & 0xff80_0000) != 0x5280_0000 {
        return None;
    }
    Some((w & 31, ((w >> 5) & 0xffff) << (16 * ((w >> 21) & 1))))
}

#[inline]
fn rd_f32(img: &[u8], off: usize) -> f32 {
    f32::from_bits(rd_u32(img, off))
}

#[inline]
fn words_le_bytes(ws: &[u32]) -> Vec<u8> {
    let mut b = Vec::with_capacity(ws.len() * 4);
    for &w in ws {
        b.extend_from_slice(&w.to_le_bytes());
    }
    b
}

#[inline]
fn sites_aligned(img: &[u8], pat: &[u8], end: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let lim = end.min(img.len());
    let mut pos = 0usize;
    while pos < lim {
        let Some(r) = memchr::memmem::find(&img[pos..lim], pat) else {
            break;
        };
        let at = pos + r;
        if (at & 3) == 0 {
            out.push(at);
        }
        pos = at + 1;
    }
    out
}

#[inline]
fn bl_targets(img: &[u8], text_end: usize) -> HashMap<usize, Vec<usize>> {
    let mut out: HashMap<usize, Vec<usize>> = HashMap::new();
    let lim = text_end.min(img.len());
    let mut at = 0usize;
    while at + 4 <= lim {
        let w = rd_u32(img, at);
        if (w >> 26) == 0x25 {
            let imm = (w & 0x03ff_ffff) as i64;
            let delta = if (imm & (1 << 25)) != 0 {
                imm - (1 << 26)
            } else {
                imm
            };
            let t = at as i64 + delta * 4;
            if t >= 0 {
                out.entry(t as usize).or_default().push(at);
            }
        }
        at += 4;
    }
    out
}

fn relocated(img: &[u8]) -> BTreeMap<usize, usize> {
    loader_census::got_values(img)
        .into_iter()
        .map(|(k, v)| (k as usize, v as usize))
        .collect()
}

/// Closure wrapper mirroring `fps_target.globals_of(img)`.
pub struct GlobalResolver<'a> {
    img: &'a [u8],
    rel: Option<BTreeMap<usize, usize>>,
}

impl<'a> GlobalResolver<'a> {
    pub fn new(img: &'a [u8]) -> Self {
        Self { img, rel: None }
    }

    fn page_of(&self, i: usize, a: u32) -> Option<i64> {
        let lo = i.saturating_sub(24);
        let mut k = i;
        while k >= lo + 4 {
            k -= 4;
            let u = rd_u32(self.img, k);
            if is_adrp(u) && (u & 31) == a {
                return Some(adrp_page(u, k));
            }
            if approx_writes(u) == Some(a) {
                return None;
            }
        }
        None
    }

    pub fn global_of(&mut self, i: usize, b: u32) -> Option<usize> {
        let lo = i.saturating_sub(40);
        let mut k = i;
        while k >= lo + 4 {
            k -= 4;
            let u = rd_u32(self.img, k);
            if (u & 31) == b && (u & 0xffc0_0000) == 0xf940_0000 {
                if ((u >> 10) & 0xfff) != 0 {
                    return None;
                }
                let a = (u >> 5) & 31;
                let lo2 = k.saturating_sub(32);
                let mut k2 = k;
                while k2 >= lo2 + 4 {
                    k2 -= 4;
                    let v = rd_u32(self.img, k2);
                    if (v & 31) != a {
                        continue;
                    }
                    if (v & 0xffc0_0000) == 0x9100_0000 && ((v >> 5) & 31) == a {
                        let page = self.page_of(k2, a)?;
                        return Some((page + i64::from((v >> 10) & 0xfff)) as usize);
                    }
                    if (v & 0xffc0_0000) == 0xf940_0000 && ((v >> 5) & 31) == a {
                        let page = self.page_of(k2, a)?;
                        let slot = (page + i64::from(((v >> 10) & 0xfff) * 8)) as usize;
                        let rel = self.rel.get_or_insert_with(|| relocated(self.img));
                        return rel.get(&slot).copied();
                    }
                    return None;
                }
                return None;
            }
            if approx_writes(u) == Some(b) {
                return None;
            }
        }
        None
    }
}

/// Port of `fps_target.find(img, text_end, ro_off, data_off)`.
pub fn find_int(
    img: &[u8],
    text_end: usize,
    _ro_off: usize,
    data_off: usize,
) -> (Option<(usize, usize)>, String) {
    let mut resolver = GlobalResolver::new(img);
    let mut readers: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    let mut stores: BTreeMap<(usize, usize), Vec<(usize, u32)>> = BTreeMap::new();
    let lim = text_end.min(img.len());
    let mut i = 0usize;
    while i + 4 <= lim {
        let hi = img[i + 3];
        if hi == 0xbd || hi == 0xb9 {
            let u = rd_u32(img, i);
            if (u & 0xffc0_0000) == 0xbd40_0000 {
                let t = u & 31;
                let b = (u >> 5) & 31;
                let f = (((u >> 10) & 0xfff) * 4) as usize;
                let conv_hi = (i + 24).min(lim);
                let mut conv = None;
                let mut k = i + 4;
                while k + 4 <= conv_hi {
                    if (rd_u32(img, k) & 0xffff_ffe0) == (0x5e21_d800 | (t << 5)) {
                        conv = Some(k);
                        break;
                    }
                    k += 4;
                }
                if let Some(conv_pc) = conv {
                    let c = rd_u32(img, conv_pc) & 31;
                    let div_hi = (conv_pc + 20).min(lim);
                    let mut div = None;
                    let mut k = conv_pc + 4;
                    while k + 4 <= div_hi {
                        let w = rd_u32(img, k);
                        if (w & 0xffe0_fc00) == 0x1e20_1800 && ((w >> 16) & 31) == c {
                            div = Some(k);
                            break;
                        }
                        k += 4;
                    }
                    if let Some(div_pc) = div {
                        let m = (rd_u32(img, div_pc) >> 5) & 31;
                        let fm_lo = div_pc.saturating_sub(48);
                        let mut fm = None;
                        let mut k = div_pc;
                        while k >= fm_lo + 4 {
                            k -= 4;
                            if (rd_u32(img, k) & 0xffff_fc1f) == (0x1e27_0000 | m) {
                                fm = Some(k);
                                break;
                            }
                        }
                        if let Some(fm_pc) = fm {
                            let wk = (rd_u32(img, fm_pc) >> 5) & 31;
                            let z_lo = fm_pc.saturating_sub(32);
                            let mut ok60 = false;
                            let mut k = fm_pc;
                            while k >= z_lo + 4 {
                                k -= 4;
                                if movz_w(rd_u32(img, k)) == Some((wk, SIXTY)) {
                                    ok60 = true;
                                    break;
                                }
                            }
                            if ok60 {
                                if let Some(g) = resolver.global_of(i, b) {
                                    if g >= data_off {
                                        readers.entry((g, f)).or_default().push(i);
                                    }
                                }
                            }
                        }
                    }
                }
            } else if (u & 0xffc0_0000) == 0xb900_0000 {
                let k_reg = u & 31;
                let b = (u >> 5) & 31;
                let f = (((u >> 10) & 0xfff) * 4) as usize;
                let v_lo = i.saturating_sub(32);
                let mut val = None;
                let mut k = i;
                while k >= v_lo + 4 {
                    k -= 4;
                    if let Some((d, v)) = movz_w(rd_u32(img, k)) {
                        if d == k_reg {
                            val = Some(v);
                            break;
                        }
                    }
                }
                if let Some(v) = val {
                    if v == 30 || v == 60 {
                        if let Some(g) = resolver.global_of(i, b) {
                            if g >= data_off {
                                stores.entry((g, f)).or_default().push((i, v));
                            }
                        }
                    }
                }
            }
        }
        i += 4;
    }

    let found: Vec<(usize, usize)> = readers
        .iter()
        .filter_map(|(&(g, f), r)| {
            if r.len() >= MIN_READERS
                && stores
                    .get(&(g, f))
                    .is_some_and(|st| st.iter().any(|&(_, v)| v == 30))
            {
                Some((g, f))
            } else {
                None
            }
        })
        .collect();
    if found.is_empty() {
        let extra = readers
            .iter()
            .max_by_key(|(_, r)| r.len())
            .map(|(&(g, f), r)| {
                let st: Vec<u32> = stores
                    .get(&(g, f))
                    .map(|v| v.iter().map(|&(_, x)| x).collect())
                    .unwrap_or_default();
                format!(
                    " (most readers: {} of [{g:#x}]+{f:#x}, stores {st:?})",
                    r.len()
                )
            })
            .unwrap_or_default();
        return (None, format!("no target frame rate{extra}"));
    }
    if found.len() > 1 {
        let l = found
            .iter()
            .map(|(g, f)| format!("[{g:#x}]+{f:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        return (None, format!("[RED] target frame rate: {l} qualify"));
    }
    let (g, f) = found[0];
    let st = stores
        .get(&(g, f))
        .map(|v| {
            v.iter()
                .map(|&(a, x)| format!("{x} at {a:#x}"))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    (
        Some((g, f)),
        format!(
            "target frame rate at [{g:#x}]+{f:#x}: {} readers of 60 / target, set to {st}",
            readers[&(g, f)].len()
        ),
    )
}

/// Port of `fps_target.find_re_engine(img, text_end, data_off)`.
pub fn find_re_engine(
    img: &[u8],
    text_end: usize,
    data_off: usize,
) -> (Option<(usize, usize)>, String) {
    if memchr::memmem::find(img, b"via.Application\0").is_none()
        || memchr::memmem::find(img, b"get_MaxFps\0").is_none()
        || memchr::memmem::find(img, b"set_MaxFps\0").is_none()
    {
        return (None, String::new());
    }
    let ranges = code::fde_ranges(img).unwrap_or_default();
    let starts: Vec<usize> = ranges.iter().map(|&(s, _)| s).collect();
    let elapsed_store = 0xbd04_1e60u32;
    let store_bytes = elapsed_store.to_le_bytes();
    let mut fields = BTreeSet::new();
    for at in sites_aligned(img, &store_bytes, text_end) {
        for (pos_opt, store_first) in [(at.checked_sub(8), true), (at.checked_sub(12), false)] {
            let Some(pos) = pos_opt else { continue };
            if pos < 4 || pos + 16 > text_end {
                continue;
            }
            let cap = rd_u32(img, pos);
            let div_w = rd_u32(img, pos + 4);
            let w2 = rd_u32(img, pos + 8);
            let w3 = rd_u32(img, pos + 12);
            if (cap & 0xffc0_03ff) != 0xbd40_0261 {
                continue;
            }
            if (div_w & 0xffe0_fc00) != 0x1e20_1800 || ((div_w >> 16) & 31) != 1 {
                continue;
            }
            let d = div_w & 31;
            let b = (div_w >> 5) & 31;
            let fcmp = 0x1e20_2000 | (d << 5);
            let want = if store_first {
                (elapsed_store, fcmp)
            } else {
                (fcmp, elapsed_store)
            };
            if (w2, w3) != want {
                continue;
            }
            let limit = (((cap >> 10) & 0xfff) * 4) as usize;
            if limit < 4 {
                continue;
            }
            let idx = starts.partition_point(|&s| s <= pos);
            if idx == 0 {
                continue;
            }
            let (start, end) = ranges[idx - 1];
            if pos < start || pos + 16 > end {
                continue;
            }
            let base_load = ((cap & 0x003f_fc00) - 0x400) | 0xbd40_0260 | b;
            let mut has_base = false;
            let mut k = start;
            while k < pos {
                if rd_u32(img, k) == base_load {
                    has_base = true;
                    break;
                }
                k += 4;
            }
            if !has_base {
                continue;
            }
            let fixed_load = cap - 1;
            let fdiv0 = 0x1e20_1800 | (b << 5);
            let fdiv1 = 0x1e20_1801 | (b << 5);
            let mut matched = false;
            let mut k = pos + 16;
            while k + 12 <= end {
                if rd_u32(img, k) == fixed_load {
                    let n0 = rd_u32(img, k + 4);
                    let n1 = rd_u32(img, k + 8);
                    let n2 = if k + 16 <= end {
                        Some(rd_u32(img, k + 12))
                    } else {
                        None
                    };
                    if (n0 == 0xf900_0bf9 && n1 == fdiv1)
                        || (n0 == fdiv0 && (n1 == elapsed_store || n2 == Some(elapsed_store)))
                    {
                        matched = true;
                        break;
                    }
                }
                k += 4;
            }
            if matched {
                fields.insert(limit);
            }
        }
    }
    if fields.is_empty() {
        return (None, String::new());
    }
    let rel = relocated(img);
    let mut cands = BTreeSet::new();
    for limit in fields {
        let base = limit - 4;
        let pat = words_le_bytes(&[0xf940_0108, 0xbd40_0100 | ((base as u32) << 8), 0xd65f_03c0]);
        for at in sites_aligned(img, &pat, text_end) {
            if at < 8 {
                continue;
            }
            let first = at - 8;
            if first + 80 > text_end {
                continue;
            }
            let mut slots = BTreeSet::new();
            let mut ok = true;
            for (j, field) in [base, base, limit, limit].into_iter().enumerate() {
                let pc = first + j * 20;
                let page = rd_u32(img, pc);
                let got = rd_u32(img, pc + 4);
                let obj = rd_u32(img, pc + 8);
                let access = rd_u32(img, pc + 12);
                let ret = rd_u32(img, pc + 16);
                let op = if (j & 1) == 0 {
                    0xbd40_0100u32
                } else {
                    0xbd00_0100u32
                };
                if (page & 0x9f00_001f) != 0x9000_0008
                    || (got & 0xffc0_03ff) != 0xf940_0108
                    || obj != 0xf940_0108
                    || access != (op | ((field as u32) << 8))
                    || ret != 0xd65f_03c0
                {
                    ok = false;
                    break;
                }
                let slot = (adrp_page(page, pc) + i64::from(((got >> 10) & 0xfff) * 8)) as usize;
                slots.insert(rel.get(&slot).copied());
            }
            if ok && slots.len() == 1 {
                if let Some(Some(ptr)) = slots.into_iter().next() {
                    if data_off <= ptr && (ptr & 7) == 0 {
                        cands.insert((ptr, limit));
                    }
                }
            }
        }
    }
    if cands.len() > 1 {
        return (
            None,
            "[RED] multiple via.Application MaxFps candidates".to_owned(),
        );
    }
    let Some((ptr, field)) = cands.into_iter().next() else {
        return (None, String::new());
    };
    (
        Some((ptr, field)),
        format!("RE Engine MaxFps at [{ptr:#x}]+{field:#x}"),
    )
}

/// Port of `fps_target.find_hedgehog_engine(img, text_end, data_off, data_end)`.
pub fn find_hedgehog_engine(
    img: &[u8],
    text_end: usize,
    data_off: usize,
    data_end: usize,
) -> (Option<(usize, usize)>, String) {
    let mut resolver = GlobalResolver::new(img);
    let r0 = words_le_bytes(&[0x3940_7008, 0x3900_4268, 0xb940_1808]);
    let r1 = words_le_bytes(&[0x3940_7268, 0x3900_4288, 0xbd40_1a60]);
    let mut settings = BTreeSet::new();
    for (reset, base, store_fps, store_sample) in [
        (&r0, 19u32, 0xb900_0268u32, 0xb901_4668u32),
        (&r1, 20u32, 0xbd00_0280u32, 0xbd01_4680u32),
    ] {
        for at in sites_aligned(img, reset, text_end) {
            let store = at + reset.len();
            if store + 8 > text_end {
                continue;
            }
            let rate = rd_u32(img, store);
            let measured = rd_u32(img, store + 4);
            if (rate & 0xffc0_03ff) != store_fps || measured != store_sample {
                continue;
            }
            if let Some(ptr) = resolver.global_of(store, base) {
                if data_off <= ptr && ptr + 8 <= data_end && (ptr & 7) == 0 {
                    settings.insert((ptr, (((rate >> 10) & 0xfff) * 4) as usize));
                }
            }
        }
    }
    let b0 = words_le_bytes(&[
        0x1e2e_1002,
        0x1e23_1844,
        0x52a8_8f48,
        0x1e27_0105,
        0x528a_aac8,
        0x72a8_30a8,
        0x1e25_0884,
        0x1e20_2068,
    ]);
    let b1 = words_le_bytes(&[
        0x52a8_8f48,
        0x1e27_0105,
        0x528a_aac8,
        0x72a8_30a8,
        0x1e23_1844,
        0x1e20_2068,
        0x1e27_0103,
        0x1e25_0884,
        0x1e23_cc83,
    ]);
    let mut cands = BTreeSet::new();
    if !settings.is_empty() {
        for budget in [&b0, &b1] {
            for at in sites_aligned(img, budget, text_end) {
                if at < 4 {
                    continue;
                }
                let load_at = at - 4;
                let load = rd_u32(img, load_at);
                if (load & 0xffc0_03ff) != 0xbd40_0103 {
                    continue;
                }
                if let Some(ptr) = resolver.global_of(load_at, 8) {
                    let key = (ptr, (((load >> 10) & 0xfff) * 4) as usize);
                    if settings.contains(&key) {
                        cands.insert(key);
                    }
                }
            }
        }
    }
    if cands.len() > 1 {
        return (
            None,
            "[RED] multiple Hedgehog Engine 2 frame clocks".to_owned(),
        );
    }
    let Some((ptr, field)) = cands.into_iter().next() else {
        return (None, String::new());
    };
    (
        Some((ptr, field)),
        format!("Hedgehog Engine 2 frame clock at [{ptr:#x}]+{field:#x}"),
    )
}

/// Port of `fps_target.find_mt_framework(img, text_end, data_off, data_end)`.
pub fn find_mt_framework(
    img: &[u8],
    text_end: usize,
    data_off: usize,
    data_end: usize,
) -> (Option<(usize, usize)>, String) {
    let inst = "_ZN5sMain10mpInstanceE";
    let mv = "_ZN5sMain4moveEv";
    if memchr::memmem::find(img, b"_ZN5sMain10mpInstanceE\0").is_none()
        || memchr::memmem::find(img, b"_ZN5sMain4moveEv\0").is_none()
    {
        return (None, String::new());
    }
    let syms = nso_syms::defined(img);
    let (ptr, width) = syms
        .get(inst)
        .map(|&(p, w)| (p as usize, w as usize))
        .unwrap_or((0, 0));
    let (start, size) = syms
        .get(mv)
        .map(|&(p, w)| (p as usize, w as usize))
        .unwrap_or((0, 0));
    if width != 8
        || (ptr & 7) != 0
        || !(data_off <= ptr && ptr + 8 <= data_end)
        || (start & 3) != 0
        || (size & 3) != 0
        || size == 0
        || start + size > text_end
    {
        return (None, String::new());
    }
    let n = size / 4;
    let code = |i: usize| rd_u32(img, start + 4 * i);
    let mut cands = Vec::new();
    for i in 2..n.saturating_sub(8) {
        if code(i) != 0x1e21_180a {
            continue;
        }
        let load = code(i - 2);
        if (load & 0xffc0_03ff) != 0xbd40_0261 {
            continue;
        }
        let cap = (((load >> 10) & 0xfff) * 4) as usize;
        if cap < 12 {
            continue;
        }
        let base_load = 0xbd40_0260 | (((cap - 4) as u32) << 8);
        if !(0..i - 2).any(|k| code(k) == base_load) {
            continue;
        }
        if code(i + 4) != 0x1e28_3942 {
            continue;
        }
        let step = code(i + 7);
        if (step & 0xffc0_03ff) != 0xbd00_0268 {
            continue;
        }
        if (((step >> 10) & 0xfff) * 4) as usize <= cap {
            continue;
        }
        let Some(check) = ((i + 8)..n).find(|&k| code(k) == 0x1e2a_2100) else {
            continue;
        };
        let Some(reload) = ((check + 1)..n).find(|&k| code(k) == base_load + 1) else {
            continue;
        };
        let Some(retry) = ((reload + 1)..n).find(|&k| code(k) == 0x1e28_2140) else {
            continue;
        };
        if retry + 3 >= n || code(retry + 2) != step {
            continue;
        }
        let branch = code(retry + 3);
        if (branch & 0xff80_001f) != 0x5480_000c {
            continue;
        }
        let loop_idx = (retry + 3) as i64 + i64::from((branch >> 5) & 0x7ffff) - 0x8_0000;
        if (check as i64) < loop_idx && loop_idx <= (reload as i64) {
            cands.push(cap);
        }
    }
    if cands.is_empty() {
        return (None, String::new());
    }
    if cands.len() != 1 {
        return (None, "[RED] multiple MT Framework frame caps".to_owned());
    }
    let field = cands[0];
    (
        Some((ptr, field)),
        format!("MT Framework sMain frame cap at [{ptr:#x}]+{field:#x}"),
    )
}

/// Port of `fps_target.find_float(img, text_end, data_off, data_end)`.
pub fn find_float(
    img: &[u8],
    text_end: usize,
    data_off: usize,
    data_end: usize,
) -> (Option<(usize, usize)>, String) {
    let (v, why) = find_re_engine(img, text_end, data_off);
    if !why.is_empty() {
        return (v, why);
    }
    let (v, why) = find_mt_framework(img, text_end, data_off, data_end);
    if !why.is_empty() {
        return (v, why);
    }
    find_hedgehog_engine(img, text_end, data_off, data_end)
}

/// Port of `fps_target.lanoire_clock(img, text_end, data_off, data_end)`.
pub fn lanoire_clock(
    img: &[u8],
    text_end: usize,
    data_off: usize,
    data_end: usize,
) -> (Option<(usize, usize, usize)>, String) {
    if memchr::memmem::find(img, b"g_LANoireEnableRenderSkip\0").is_none()
        || memchr::memmem::find(img, b"_ZN9SingletonI9I3DEngineE10m_InstanceE\0").is_none()
    {
        return (None, String::new());
    }
    let syms = nso_syms::defined(img);
    let (skip, skip_sz) = syms
        .get("g_LANoireEnableRenderSkip")
        .map(|&(p, s)| (p as usize, s as usize))
        .unwrap_or((0, 0));
    let (clock, clock_sz) = syms
        .get("_ZN9SingletonI9I3DEngineE10m_InstanceE")
        .map(|&(p, s)| (p as usize, s as usize))
        .unwrap_or((0, 0));
    if skip_sz != 1
        || !(data_off <= skip && skip < data_end)
        || clock_sz != 8
        || (clock & 7) != 0
        || !(data_off <= clock && clock + 8 <= data_end)
    {
        return (
            None,
            "[RED] L.A. Noire timing globals do not have the reviewed layout".to_owned(),
        );
    }
    let rel = relocated(img);
    let x8_address = |at: usize, load: u32, scale: usize| -> Option<usize> {
        if at + 8 > img.len() {
            return None;
        }
        let page = rd_u32(img, at);
        let lo = rd_u32(img, at + 4);
        if (page & 0x9f00_001f) == 0x9000_0008 && (lo & 0xffc0_03ff) == load {
            Some((adrp_page(page, at) + i64::from((lo >> 10) & 0xfff) * scale as i64) as usize)
        } else {
            None
        }
    };
    let check = words_le_bytes(&[
        0x3940_0108,
        0x3400_01a8,
        0x3940_6668,
        0x3500_0168,
        0xbd40_a268,
        0xaa13_03e0,
    ]);
    let mut rates = Vec::new();
    for at in sites_aligned(img, &check, text_end) {
        if at < 8 || at + 32 > text_end {
            continue;
        }
        if x8_address(at - 8, 0xf940_0108, 8).and_then(|s| rel.get(&s).copied()) != Some(skip) {
            continue;
        }
        let call = at + check.len();
        let branch = rd_u32(img, call);
        let compare = rd_u32(img, call + 4);
        if (branch & 0xfc00_0000) != 0x9400_0000 || compare != 0x1e20_2100 {
            continue;
        }
        let delta = ((branch & 0x01ff_ffff) as i64) - ((branch & 0x0200_0000) as i64);
        let getter_i = call as i64 + 4 * delta;
        if getter_i < 0 || (getter_i as usize) + 56 > text_end {
            continue;
        }
        let getter = getter_i as usize;
        if x8_address(getter, 0xf940_0108, 8).and_then(|s| rel.get(&s).copied()) != Some(clock) {
            continue;
        }
        let deref = rd_u32(img, getter + 8);
        let null = rd_u32(img, getter + 12);
        let load = rd_u32(img, getter + 16);
        let one = rd_u32(img, getter + 20);
        let div = rd_u32(img, getter + 24);
        let done = rd_u32(img, getter + 28);
        if (deref, null, one, div, done)
            != (
                0xf940_0108,
                0xb400_00a8,
                0x1e2e_1001,
                0x1e20_1820,
                0x1400_0003,
            )
            || (load & 0xffc0_03ff) != 0xbd40_0100
        {
            continue;
        }
        let Some(fallback) = x8_address(getter + 32, 0xbd40_0100, 4) else {
            continue;
        };
        if !(text_end <= fallback && fallback + 4 <= data_off) {
            continue;
        }
        if rd_u32(img, fallback) != 0x3c88_ab86 {
            continue;
        }
        if (
            rd_u32(img, getter + 40),
            rd_u32(img, getter + 44),
            rd_u32(img, getter + 48),
            rd_u32(img, getter + 52),
        ) == (0xbd40_0801, 0x7e21_d821, 0x1e21_0800, 0xd65f_03c0)
        {
            rates.push((((load >> 10) & 0xfff) * 4) as usize);
        }
    }
    if rates.len() != 1 {
        return (
            None,
            format!(
                "[RED] L.A. Noire timing: {} matching render-debt checks (need exactly one)",
                rates.len()
            ),
        );
    }
    let field = rates[0];
    (
        Some((clock, field, skip)),
        format!("L.A. Noire clock at [{clock:#x}]+{field:#x}, render skip at {skip:#x}"),
    )
}

/// Port of `fps_target.liquid_render_limit(img, text_end)`.
pub fn liquid_render_limit(img: &[u8], text_end: usize) -> Option<(usize, usize)> {
    let wait = words_le_bytes(&[
        0x528a_aaa8,
        0x72a8_40a8,
        0x1e62_4000,
        0x1e21_0800,
        0x1e27_0101,
        0x1e21_2000,
        0x5400_012a,
        0x528a_aaa9,
        0x72a8_40a9,
        0x1e27_0121,
        0x5280_7d08,
        0x1e20_3820,
        0x1e39_0009,
        0x1b08_7d20,
    ]);
    memchr::memmem::find(&img[..text_end.min(img.len())], &wait)?;
    let syms = nso_syms::defined(img);
    let (start, size) = syms
        .get("_ZN14LiquidRenderer17_OnProcessMessageEP13MessageHeader")
        .map(|&(p, s)| (p as usize, s as usize))
        .unwrap_or((0, 0));
    let (present, psize) = syms
        .get("_ZN18RenderingDeviceNvn7PresentEP8RDWindow")
        .map(|&(p, s)| (p as usize, s as usize))
        .unwrap_or((0, 0));
    if ((start | present) & 3) != 0
        || !(start > 0 && start + size <= text_end && present > 0 && present + psize <= text_end)
    {
        return None;
    }
    let found = sites_aligned(&img[start..start + size], &wait, size);
    if found.len() != 1 {
        return None;
    }
    let at = start + found[0];
    let sleep = at + wait.len();
    if sleep + 12 > start + size {
        return None;
    }
    let sleep_call = rd_u32(img, sleep);
    let load_window = rd_u32(img, sleep + 4);
    let present_call = rd_u32(img, sleep + 8);
    let called_from = |pc: usize, w: u32| -> Option<usize> {
        if (w & 0xfc00_0000) == 0x9400_0000 {
            let d = ((w & 0x01ff_ffff) as i64) - ((w & 0x0200_0000) as i64);
            let t = pc as i64 + 4 * d;
            if t >= 0 {
                return Some(t as usize);
            }
        }
        None
    };
    let sleep_target = called_from(sleep, sleep_call)?;
    if (load_window & 0xffc0_001f) != 0xf940_0000
        || called_from(sleep + 8, present_call) != Some(present)
    {
        return None;
    }
    let mut module = MatchImage::new(img, text_end).ok()?;
    if module.plt_import(sleep_target).as_deref() == Some("usleep") {
        Some((at, at + 0x1c))
    } else {
        None
    }
}

/// Port of `fps_target.level5_live_interval(img, text_end, ro_off, data_off, image_end)`.
pub fn level5_live_interval(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
    image_end: usize,
) -> Option<usize> {
    let wait = words_le_bytes(&[
        0xb900_8fe9,
        0x3400_0448,
        0x4eac_1d8a,
        0x3400_0409,
        0x5100_0528,
        0x1e23_0100,
        0x2d4d_07e2,
        0x1e21_0801,
        0x1e2b_3920,
        0x1e22_2821,
        0x1e21_2000,
        0x4eac_1d8a,
        0x5400_02e5,
        0x1e20_3820,
        0x1e22_c00a,
        0xfd40_13e0,
        0x1e60_0940,
        0x1e79_0008,
        0x3400_00c8,
        0x2a08_03e8,
        0x5288_4809,
        0x72a0_01e9,
        0x9b09_7d00,
        0x1400_0002,
        0xaa16_03e0,
    ]);
    memchr::memmem::find(&img[..text_end.min(img.len())], &wait)?;
    let (start, size) = nso_syms::defined(img)
        .get("nnMain")
        .map(|&(p, s)| (p as usize, s as usize))
        .unwrap_or((0, 0));
    let end = start + size;
    if !(start > 0 && start < end && end <= text_end) {
        return None;
    }
    let address = |at: usize, low: usize, op: u32, scale: usize| -> Option<usize> {
        let hi = rd_u32(img, at);
        let lo = rd_u32(img, low);
        if (hi & 0x9f00_001f) == 0x9000_0008 && (lo & 0xffc0_03ff) == op {
            Some((adrp_page(hi, at) + i64::from((lo >> 10) & 0xfff) * scale as i64) as usize)
        } else {
            None
        }
    };
    let found = sites_aligned(&img[start..end], &wait, size);
    if found.len() != 1 {
        return None;
    }
    let site0 = start + found[0];
    let live = site0.checked_sub(0x3c)?;
    if live < start || site0 + 0x8c > end {
        return None;
    }
    let interval = address(live, live + 4, 0x9100_0108, 1)?;
    if !(data_off <= interval && interval < (image_end.saturating_sub(1)).min(1usize << 32)) {
        return None;
    }
    let w5 = [
        0x1e62_4009u32,
        0xfd00_0920,
        0xaa08_03e9,
        0x3940_0508,
        0x3940_0129,
    ];
    if !(0..5).all(|i| rd_u32(img, live + 8 + 4 * i) == w5[i]) {
        return None;
    }
    let masks = [
        0xffff_ffffu32,
        0x9f00_001f,
        0x9f00_001f,
        0xffc0_03ff,
        0xffff_ffff,
        0x9f00_001f,
        0x9f00_001f,
        0xffc0_03ff,
    ];
    let exp = [
        0x4eac_1d8au32,
        0x9000_0013,
        0x9000_0015,
        0x9100_02b5,
        0x1280_0017,
        0x9000_0018,
        0x9000_001b,
        0x9100_037b,
    ];
    if !(0..8).all(|i| (rd_u32(img, live + 0x1c + 4 * i) & masks[i]) == exp[i]) {
        return None;
    }
    let offsets = |ops: &[u32]| -> Vec<usize> {
        let p = words_le_bytes(ops);
        sites_aligned(&img[start..live], &p, live - start)
            .into_iter()
            .map(|x| start + x)
            .collect()
    };
    let initial = offsets(&[0xb900_8fe8]);
    let present = offsets(&[0xf940_4508, 0x2a13_03e1, 0xd63f_0100]);
    if initial.len() != 1
        || initial[0] < start + 8
        || address(initial[0] - 8, initial[0] - 4, 0x3940_0108, 1) != Some(interval)
        || present.len() != 1
        || present[0] < start + 0x38
    {
        return None;
    }
    let bmasks = [
        0xffff_ffffu32,
        0xffc0_03ff,
        0xffff_ffff,
        0xfc00_0000,
        0xffc0_03ff,
        0xffff_ffff,
        0xffc0_03ff,
        0xffff_ffff,
        0xffc0_03ff,
        0xffff_ffff,
        0xffc0_03ff,
        0xffc0_03ff,
        0xffff_ffff,
        0xffc0_03ff,
    ];
    let bexp = [
        0xb940_8fe8u32,
        0xf940_02d5,
        0x1200_1d13,
        0x9400_0000,
        0xf940_02a8,
        0xcb08_0008,
        0xf900_02a0,
        0x9e63_0100,
        0xfd40_0301,
        0x1e60_0820,
        0xfd00_02a0,
        0xf940_02c0,
        0xf940_0008,
        0xfd00_0000,
    ];
    if !(0..14).all(|i| (rd_u32(img, present[0] - 0x38 + 4 * i) & bmasks[i]) == bexp[i]) {
        return None;
    }
    for (store, back, load, lit) in [
        (0xbd00_6be0u32, 12usize, 0xbd40_0100u32, 0x3c75_c290u32),
        (0xbd00_6fe9u32, 0xa4usize, 0xbd40_0109u32, 0x3c88_8889u32),
    ] {
        let loc = offsets(&[store]);
        if loc.len() != 1 || loc[0] < start + back {
            return None;
        }
        let addr = address(loc[0] - back, loc[0] - back + 4, load, 4)?;
        if !(ro_off <= addr && addr + 4 <= data_off && rd_u32(img, addr) == lit) {
            return None;
        }
    }
    let sleep = site0 + wait.len();
    let mut module = MatchImage::new(img, text_end).ok()?;
    let tick = "_ZN2nn2os13GetSystemTickEv";
    for (at, name) in [
        (sleep, "_ZN2nn2os11SleepThreadENS_8TimeSpanE"),
        (sleep + 4, tick),
        (present[0] - 0x2c, tick),
    ] {
        let inst = rd_u32(img, at);
        if (inst & 0xfc00_0000) != 0x9400_0000 {
            return None;
        }
        let tgt = (at as i64 + 4 * (((inst & 0x01ff_ffff) as i64) - ((inst & 0x0200_0000) as i64)))
            as usize;
        if module.plt_import(tgt).as_deref() != Some(name) {
            return None;
        }
    }
    Some(interval)
}

/// Port of `fps_target.level5_startup_interval(img, text_end, ro_off, data_off, image_end)`.
pub fn level5_startup_interval(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
    image_end: usize,
) -> Option<(usize, usize)> {
    let (start, size) = nso_syms::defined(img)
        .get("nnMain")
        .map(|&(p, s)| (p as usize, s as usize))
        .unwrap_or((0, 0));
    let end = start + size;
    if !(start > 0 && start < end && end <= text_end) {
        return None;
    }
    let addr = |at: usize, reg: u32, load_at: usize, op: u32, scale: usize| -> Option<usize> {
        let hi = rd_u32(img, at);
        let lo = rd_u32(img, load_at);
        if (hi & 0x9f00_001f) == (0x9000_0000 | reg) && (lo & 0xffc0_03ff) == op {
            Some((adrp_page(hi, at) + i64::from((lo >> 10) & 0xfff) * scale as i64) as usize)
        } else {
            None
        }
    };
    let target = |at: usize, bits: u32, shift: u32| -> i64 {
        let imm = ((rd_u32(img, at) >> shift) & ((1u32 << bits) - 1)) as i64;
        let simm = imm - ((imm << 1) & (1i64 << bits));
        at as i64 + 4 * simm
    };
    let find_sites = |ws: &[u32], lo: usize, hi: usize| -> Vec<usize> {
        let p = words_le_bytes(ws);
        sites_aligned(&img[lo..hi], &p, hi - lo)
            .into_iter()
            .map(|x| lo + x)
            .collect()
    };
    let lit_ok = |a: usize, reg: u32, l: usize, op: u32, val: u32| -> bool {
        addr(a, reg, l, op, 4)
            .is_some_and(|x| ro_off <= x && x + 4 <= data_off && rd_u32(img, x) == val)
    };
    let arith = find_sites(&[0x5100_0688, 0x1e23_0100], start, end);
    if arith.len() != 1 {
        return None;
    }
    let calc = arith[0];
    let load = calc.checked_sub(0x20)?;
    let cache = calc + 0xc8;
    if load < start + 12 || cache + 8 > end {
        return None;
    }
    let interval = addr(load, 8, load + 4, 0x3940_0114, 1)?;
    if !(data_off <= interval && interval + 1 < image_end) {
        return None;
    }
    if (rd_u32(img, load + 8) & 0x9f00_001f) != 0x9000_0008
        || (rd_u32(img, load + 12) & 0xffc0_03ff) != 0xf940_0100
        || (
            rd_u32(img, load + 16),
            rd_u32(img, load + 20),
            rd_u32(img, load + 24),
        ) != (0xf940_0008, 0xf940_2508, 0xd63f_0100)
        || (rd_u32(img, calc + 16), rd_u32(img, calc + 20)) != (0x3400_00b4, 0x1e23_0281)
        || (rd_u32(img, calc + 28), rd_u32(img, calc + 32)) != (0x1e21_1841, 0x1400_0002)
        || !lit_ok(calc + 12, 9, calc + 24, 0xbd40_0122, SIXTY)
        || !lit_ok(calc + 12, 9, calc + 36, 0xbd40_0121, SIXTY)
        || !lit_ok(calc + 48, 8, calc + 64, 0xbd40_0108, 0x3c88_8889)
        || !lit_ok(calc + 60, 9, calc + 80, 0xbd40_0121, 0x3c75_c290)
        || rd_u32(img, calc + 72) != 0x1e28_0800
    {
        return None;
    }
    let add = rd_u32(img, calc + 84);
    let store = rd_u32(img, cache);
    let jump = rd_u32(img, cache + 4);
    let budget = add & 31;
    if (add & 0xffff_ffe0) != 0x1e21_2800
        || !matches!(budget, 11 | 12)
        || (store & 0xffc0_03ff) != 0xb900_03f4
        || (jump & 0xfc00_0000) != 0x1400_0000
    {
        return None;
    }
    let loop_i = target(cache + 4, 26, 0);
    if !(loop_i >= (cache + 8) as i64 && (loop_i as usize) < end) {
        return None;
    }
    let loop_pc = loop_i as usize;
    let waits = find_sites(&[0x1e2d_3900, 0x1e20_2000 | (budget << 16)], loop_pc, end);
    if waits.len() != 1 {
        return None;
    }
    let wait = waits[0];
    let sleep = wait + 0x3c;
    if wait < loop_pc + 0x14
        || sleep + 8 > end
        || addr(wait - 16, 8, wait - 12, 0x3940_0108, 1) != Some(interval + 1)
        || (rd_u32(img, wait - 20) & 0xff00_0000) != 0x3400_0000
        || rd_u32(img, wait + 16) != (0x1e20_3800 | (budget << 5))
        || (
            rd_u32(img, sleep - 20),
            rd_u32(img, sleep - 16),
            rd_u32(img, sleep - 12),
        ) != (0x5288_4809, 0x72a0_01e9, 0x9ba9_7d00)
    {
        return None;
    }
    let mut back_cnt = 0usize;
    let mut at = sleep + 8;
    while at < end {
        if (rd_u32(img, at) & 0xfff8_001f) == 0x3700_0000 && target(at, 14, 5) == loop_pc as i64 {
            back_cnt += 1;
        }
        at += 4;
    }
    if back_cnt != 1 {
        return None;
    }
    let present = find_sites(&[0xf940_0008, 0xfd00_3800, 0xf940_4508], loop_pc, wait);
    if present.len() != 1 {
        return None;
    }
    let call = present[0];
    let mv = rd_u32(img, call + 12);
    let reg = (mv >> 16) & 31;
    let stack_load = 0xb940_0000 | (store & 0x003f_ffe0);
    let wait_reg = rd_u32(img, wait - 20) & 31;
    if call < loop_pc + 36
        || (mv & 0xffe0_ffff) != 0x2a00_03e1
        || !(19..=28).contains(&reg)
        || rd_u32(img, call + 16) != 0xd63f_0100
        || find_sites(&[stack_load | reg], loop_pc, call).is_empty()
        || (wait_reg != reg && find_sites(&[stack_load | wait_reg], call, wait - 20).is_empty())
        || (loop_pc..end)
            .step_by(4)
            .any(|p| (rd_u32(img, p) & !31) == (store & !31))
    {
        return None;
    }
    let mut module = MatchImage::new(img, text_end).ok()?;
    let get_tick = "_ZN2nn2os13GetSystemTickEv";
    for (at, name) in [
        (load - 12, get_tick),
        (call - 36, get_tick),
        (sleep, "_ZN2nn2os11SleepThreadENS_8TimeSpanE"),
        (sleep + 4, get_tick),
    ] {
        let t = target(at, 26, 0);
        if (rd_u32(img, at) & 0xfc00_0000) != 0x9400_0000
            || t < 0
            || module.plt_import(t as usize).as_deref() != Some(name)
        {
            return None;
        }
    }
    Some((load, interval))
}

/// Port of `fps_target.fromsoft_flipper_table(img, text_end, ro_off, data_off)`.
pub fn fromsoft_flipper_table(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
) -> (Option<(usize, usize)>, String) {
    let f16 = |s: &str| -> Vec<u8> {
        let mut v = Vec::with_capacity(s.len() * 2 + 2);
        for c in s.encode_utf16() {
            v.extend_from_slice(&c.to_le_bytes());
        }
        v.extend_from_slice(&[0, 0]);
        v
    };
    if memchr::memmem::find(img, b"CSFlipper\0").is_none()
        || memchr::memmem::find(img, &f16("Game.FlipMode")).is_none()
        || memchr::memmem::find(img, &f16("Game.IsVFRMode")).is_none()
    {
        return (None, String::new());
    }
    const COUNT: usize = 10;
    const SPAN: usize = COUNT * 4;
    let head = words_le_bytes(&[0x3d08_8889, 0x3c88_8889]);
    let mut cands = Vec::new();
    let mut pos = ro_off;
    while pos + SPAN <= data_off {
        let Some(r) = memchr::memmem::find(&img[pos..data_off - SPAN + head.len()], &head) else {
            break;
        };
        let at = pos + r;
        pos = at + 1;
        if (at & 3) != 0 {
            continue;
        }
        let w8 = rd_u32(img, at + 8 * 4);
        let ok_f = (0..COUNT).all(|k| {
            let f = rd_f32(img, at + 4 * k);
            (0.008..=0.05).contains(&f)
        });
        if w8 == 0x3c08_8889 && ok_f {
            cands.push(at);
        }
    }
    if cands.is_empty() {
        return (None, String::new());
    }
    let cand_set: BTreeSet<usize> = cands.iter().copied().collect();
    let cand_pages: BTreeSet<i64> = cands.iter().map(|&c| (c & !0xfff) as i64).collect();
    let n_words = text_end / 4;
    let resolve_adrp_add = |start_pc: usize, end_pc: usize, reg: u32| -> Option<usize> {
        let mut k = end_pc;
        while k >= start_pc + 4 {
            k -= 4;
            let u = rd_u32(img, k);
            if (u & 0xffc0_0000) == 0x9100_0000 && (u & 31) == reg {
                let rn = (u >> 5) & 31;
                let lo = (u >> 10) & 0xfff;
                let mut k2 = k;
                while k2 >= start_pc + 4 {
                    k2 -= 4;
                    let v = rd_u32(img, k2);
                    if is_adrp(v) && (v & 31) == rn {
                        return Some((adrp_page(v, k2) + i64::from(lo)) as usize);
                    }
                    if approx_writes(v) == Some(rn) {
                        return None;
                    }
                }
                return None;
            }
            if approx_writes(u) == Some(reg) {
                return None;
            }
        }
        None
    };
    let mut refs: BTreeMap<usize, Vec<(usize, u32)>> =
        cands.iter().map(|&c| (c, Vec::new())).collect();
    for idx in 0..n_words {
        let u = rd_u32(img, idx * 4);
        if !is_adrp(u) {
            continue;
        }
        let pc = idx * 4;
        let page = adrp_page(u, pc);
        if !cand_pages.contains(&page) {
            continue;
        }
        let rd = u & 31;
        for j in 1..8 {
            if idx + j >= n_words {
                break;
            }
            let v = rd_u32(img, (idx + j) * 4);
            if (v & 0xffc0_0000) == 0x9100_0000 && ((v >> 5) & 31) == rd {
                let tgt = (page + i64::from((v >> 10) & 0xfff)) as usize;
                if cand_set.contains(&tgt) {
                    if let Some(vec) = refs.get_mut(&tgt) {
                        vec.push((pc + j * 4, v & 31));
                    }
                    break;
                }
            }
            if approx_writes(v) == Some(rd) {
                break;
            }
        }
    }
    let ranges = code::fde_ranges(img).unwrap_or_default();
    let starts: Vec<usize> = ranges.iter().map(|&(s, _)| s).collect();
    let Ok(mut module) = MatchImage::new(img, text_end) else {
        return (None, String::new());
    };
    let mut verified = Vec::new();
    for tbl in cands {
        let Some(sites) = refs.get(&tbl) else {
            continue;
        };
        if sites.is_empty() {
            continue;
        }
        let mut ok_sites = Vec::new();
        let mut bad = false;
        for &(add_pc, reg_a) in sites {
            let mut ldr_s = None;
            let mut pc = add_pc + 4;
            while pc + 4 <= (add_pc + 36).min(text_end) {
                let u = rd_u32(img, pc);
                if (u & 0xffe0_cc00) == 0xbc60_4800
                    && ((u >> 5) & 31) == reg_a
                    && ((u >> 12) & 1) != 0
                {
                    ldr_s = Some((pc, u & 31, (u >> 16) & 31));
                    break;
                }
                if approx_writes(u) == Some(reg_a) {
                    break;
                }
                pc += 4;
            }
            let Some((ldr_pc, sreg, mreg)) = ldr_s else {
                bad = true;
                break;
            };
            let has_store = ((ldr_pc + 4)..(ldr_pc + 36).min(text_end))
                .step_by(4)
                .any(|p| (rd_u32(img, p) & 0xffc0_001f) == (0xbd00_0000 | sreg));
            let mut has_itv = false;
            let mut pc = ldr_pc.saturating_sub(24);
            while pc + 4 <= (ldr_pc + 28).min(text_end) {
                let u = rd_u32(img, pc);
                if (u & 0xffe0_cc00) == 0xb860_4800
                    && ((u >> 16) & 31) == mreg
                    && ((u >> 12) & 1) != 0
                {
                    let reg_b = (u >> 5) & 31;
                    if let Some(itv_tbl) = resolve_adrp_add(pc.saturating_sub(40), pc, reg_b) {
                        if ro_off <= itv_tbl && itv_tbl + SPAN <= data_off && (itv_tbl & 3) == 0 {
                            let ok_i = (0..COUNT).all(|k| rd_u32(img, itv_tbl + 4 * k) <= 4);
                            if ok_i
                                && rd_u32(img, itv_tbl) >= 1
                                && rd_u32(img, itv_tbl + 8 * 4) == 0
                            {
                                has_itv = true;
                                break;
                            }
                        }
                    }
                }
                pc += 4;
            }
            if !(has_store && has_itv) {
                bad = true;
                break;
            }
            let fi = starts.partition_point(|&s| s <= ldr_pc);
            if fi == 0 {
                bad = true;
                break;
            }
            let (fstart, fend) = ranges[fi - 1];
            if !(fstart <= ldr_pc && ldr_pc < fend) {
                bad = true;
                break;
            }
            let mut has_tick = false;
            let mut pc = fstart;
            while pc + 4 <= fend {
                let u = rd_u32(img, pc);
                if (u & 0xfc00_0000) == 0x9400_0000 {
                    let mut imm = (u & 0x03ff_ffff) as i64;
                    if (imm & 0x0200_0000) != 0 {
                        imm -= 0x0400_0000;
                    }
                    let t = pc as i64 + imm * 4;
                    if t >= 0
                        && module.plt_import(t as usize).as_deref()
                            == Some("_ZN2nn2os13GetSystemTickEv")
                    {
                        has_tick = true;
                        break;
                    }
                }
                pc += 4;
            }
            if !has_tick {
                bad = true;
                break;
            }
            ok_sites.push(ldr_pc);
        }
        if !bad && !ok_sites.is_empty() {
            verified.push((tbl, ok_sites[0]));
        }
    }
    if verified.is_empty() {
        return (None, String::new());
    }
    if verified.len() > 1 {
        let desc = verified
            .iter()
            .map(|(t, _)| format!("main+{t:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        return (
            None,
            format!("[RED] FromSoftware CSFlipper frame-time tables {desc} qualify"),
        );
    }
    let (tbl, site) = verified[0];
    (
        Some((tbl, COUNT)),
        format!(
            "FromSoftware CSFlipper frame-time table at main+{tbl:#x} ({COUNT} slots, reader at main+{site:#x})"
        ),
    )
}

/// Port of `fps_target.find_nlg_limiter(img, text_end, ro_off, data_off)`.
pub fn find_nlg_limiter(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
) -> (Option<usize>, String) {
    let need = [
        b"_ZN2nn2os11SleepThreadENS_8TimeSpanE\0".as_slice(),
        b"_ZN2nn2os13GetSystemTickEv\0".as_slice(),
        b"_ZN2nn2os11GetTlsValueENS0_7TlsSlotE\0".as_slice(),
    ];
    if !need.iter().all(|s| memchr::memmem::find(img, s).is_some()) {
        return (None, String::new());
    }
    let Ok(mut module) = MatchImage::new(img, text_end) else {
        return (None, String::new());
    };
    let c1: BTreeSet<usize> = module
        .callers("_ZN2nn2os11SleepThreadENS_8TimeSpanE")
        .into_keys()
        .collect();
    let c2: BTreeSet<usize> = module
        .callers("_ZN2nn2os13GetSystemTickEv")
        .into_keys()
        .collect();
    let c3: BTreeSet<usize> = module
        .callers("_ZN2nn2os11GetTlsValueENS0_7TlsSlotE")
        .into_keys()
        .collect();
    let cands: Vec<usize> = c1
        .intersection(&c2)
        .copied()
        .filter(|x| c3.contains(x))
        .collect();
    if cands.is_empty() {
        return (None, String::new());
    }
    let mut hits: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
    for start in cands {
        let end = module.functions[&start];
        if !(start..end)
            .step_by(4)
            .any(|pc| (rd_u32(img, pc) & 0xffff_fc1f) == 0x7101_041f)
        {
            continue;
        }
        let mut pages: HashMap<u32, i64> = HashMap::new();
        let mut addrs = BTreeSet::new();
        let mut pc = start;
        while pc + 4 <= end {
            let w = rd_u32(img, pc);
            if is_adrp(w) {
                pages.insert(w & 31, adrp_page(w, pc));
                pc += 4;
                continue;
            }
            if (w & 0xffc0_0000) == 0xbd40_0000 {
                if let Some(&pg) = pages.get(&((w >> 5) & 31)) {
                    let addr = (pg + i64::from(((w >> 10) & 0xfff) * 4)) as usize;
                    if ro_off <= addr && addr + 4 <= data_off && (addr & 3) == 0 {
                        let fval = rd_f32(img, addr);
                        if (fval - 1000.0 / 30.0).abs() < 0.001 {
                            addrs.insert(addr);
                        }
                    }
                }
            }
            if let Some(r) = approx_writes(w) {
                pages.remove(&r);
            }
            pc += 4;
        }
        if addrs.len() == 1 {
            if let Some(a) = addrs.into_iter().next() {
                hits.insert(a, (start, end));
            }
        } else if addrs.len() > 1 {
            return (
                None,
                format!(
                    "[RED] NLG frame limiter: {} targets inside {start:#x}",
                    addrs.len()
                ),
            );
        }
    }
    if hits.is_empty() {
        return (None, String::new());
    }
    if hits.len() != 1 {
        let desc = hits
            .keys()
            .map(|a| format!("main+{a:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        return (
            None,
            format!("[RED] NLG frame limiter: ambiguous targets {desc}"),
        );
    }
    let Some((&target, &(fn_start, fn_end))) = hits.iter().next() else {
        return (None, String::new());
    };
    let mut pages: HashMap<u32, i64> = HashMap::new();
    let mut pc = 0usize;
    while pc + 4 <= text_end {
        let w = rd_u32(img, pc);
        if is_adrp(w) {
            pages.insert(w & 31, adrp_page(w, pc));
            pc += 4;
            continue;
        }
        if (w & 0xffc0_0000) == 0xbd40_0000 {
            if let Some(&pg) = pages.get(&((w >> 5) & 31)) {
                let addr = (pg + i64::from(((w >> 10) & 0xfff) * 4)) as usize;
                if addr == target && !(fn_start <= pc && pc < fn_end) {
                    return (
                        None,
                        format!("[RED] NLG frame limiter: main+{target:#x} is also read at main+{pc:#x}"),
                    );
                }
            }
        }
        if let Some(r) = approx_writes(w) {
            pages.remove(&r);
        }
        pc += 4;
    }
    (
        Some(target),
        format!("NLG frame limiter target at main+{target:#x} (in main+{fn_start:#x})"),
    )
}

/// Port of `fps_target.find_criterion_timing(img, text_end, data_off, data_end)`.
pub fn find_criterion_timing(
    img: &[u8],
    text_end: usize,
    data_off: usize,
    data_end: usize,
) -> (Option<(usize, usize, usize)>, String) {
    if memchr::memmem::find(img, b"_ZN2nn2os13GetSystemTickEv\0").is_none() {
        return (None, String::new());
    }
    let Ok(mut module) = MatchImage::new(img, text_end) else {
        return (None, String::new());
    };
    let gt_callers = module.callers("_ZN2nn2os13GetSystemTickEv");
    if gt_callers.is_empty() {
        return (None, String::new());
    }
    let starts: Vec<usize> = module.functions.keys().copied().collect();
    let fn_of = |pc: usize| -> Option<usize> {
        if module.functions.contains_key(&pc) {
            return Some(pc);
        }
        let i = starts.partition_point(|&s| s <= pc);
        if i > 0 {
            let s = starts[i - 1];
            if s <= pc && pc < module.functions[&s] {
                return Some(s);
            }
        }
        None
    };
    let mov_imm32 = |lo: u32, hi: u32, reg: u32| -> Option<usize> {
        if (hi & 0xffe0_001f) == (0x72a0_0000 | reg) && (lo & 0xffe0_001f) == (0x5280_0000 | reg) {
            Some((((lo >> 5) & 0xffff) | (((hi >> 5) & 0xffff) << 16)) as usize)
        } else if (hi & 0xffe0_001f) == (0x5280_0000 | reg) {
            Some(((hi >> 5) & 0xffff) as usize)
        } else {
            None
        }
    };
    let reg_plus_offset = |call_pc: usize, base_reg: u32| -> Option<usize> {
        let mut back = 4usize;
        while back < 48 && call_pc >= back {
            let pc = call_pc - back;
            let w = rd_u32(img, pc);
            if (w & 0xff80_03ff) == (0x9100_0000 | (base_reg << 5)) {
                let sh = if ((w >> 22) & 1) != 0 { 12 } else { 0 };
                return Some((((w >> 10) & 0xfff) << sh) as usize);
            }
            if (w & 0xffe0_ffff) == (0x8b20_6000 | (base_reg << 5))
                || (w & 0xffe0_ffff) == (0x8b00_0000 | (base_reg << 5))
            {
                let mreg = (w >> 16) & 31;
                if pc >= 8 {
                    if let Some(v) = mov_imm32(rd_u32(img, pc - 8), rd_u32(img, pc - 4), mreg) {
                        return Some(v);
                    }
                }
            }
            back += 4;
        }
        None
    };

    let mut spin_cands = Vec::new();
    for (&f, offs) in &gt_callers {
        if offs.len() < 2 {
            continue;
        }
        let end = module.functions[&f];
        let mut base_reg = None;
        for pc in (f..(f + 64).min(end)).step_by(4) {
            let w = rd_u32(img, pc);
            if (w & 0xffff_ffe0) == 0xaa00_03e0 {
                base_reg = Some(w & 31);
            }
        }
        let Some(br) = base_reg else { continue };
        let has_20 = (f..end).step_by(4).any(|pc| {
            let w = rd_u32(img, pc);
            (w & 0xffc0_03e0) == (0xf940_0000 | (br << 5)) && ((w >> 10) & 0xfff) * 8 == 0x20
        });
        let has_28 = (f..end).step_by(4).any(|pc| {
            let w = rd_u32(img, pc);
            (w & 0xffc0_03e0) == (0x6940_0000 | (br << 5)) && ((w >> 15) & 0x7f) * 4 == 0x28
        });
        let mut has_back = false;
        for &off in offs {
            let bl_pc = f + off;
            for pc in ((bl_pc + 4)..(bl_pc + 48).min(end)).step_by(4) {
                let w = rd_u32(img, pc);
                if (w & 0xff00_0010) == 0x5400_0000 {
                    let mut imm = ((w >> 5) & 0x7ffff) as i64;
                    if (imm & 0x40000) != 0 {
                        imm -= 0x80000;
                    }
                    let tgt = pc as i64 + imm * 4;
                    if f as i64 <= tgt && tgt <= bl_pc as i64 {
                        has_back = true;
                        break;
                    }
                }
            }
        }
        if has_20 && has_28 && has_back {
            spin_cands.push(f);
        }
    }
    if spin_cands.is_empty() {
        return (None, String::new());
    }
    if spin_cands.len() != 1 {
        return (
            None,
            format!(
                "[RED] Criterion timing: expected 1 spin waiter, found {}",
                spin_cands.len()
            ),
        );
    }
    let spin_fn = spin_cands[0];
    let bls = bl_targets(img, text_end);
    let tick_sites = bls.get(&spin_fn).cloned().unwrap_or_default();
    let tick_fns: Vec<usize> = tick_sites
        .iter()
        .filter_map(|&pc| fn_of(pc))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if tick_fns.len() != 1 || tick_sites.len() != 1 {
        return (
            None,
            format!(
                "[RED] Criterion timing: expected 1 tick caller of {spin_fn:#x}, found {}",
                tick_fns.len()
            ),
        );
    }
    let tick_fn = tick_fns[0];
    let spin_call = tick_sites[0];
    let tick_end = module.functions[&tick_fn];
    let self_regs: Vec<u32> = (tick_fn..(tick_fn + 48).min(tick_end))
        .step_by(4)
        .filter_map(|pc| {
            let w = rd_u32(img, pc);
            if (w & 0xffff_ffe0) == 0xaa00_03e0 {
                Some(w & 31)
            } else {
                None
            }
        })
        .collect();
    if self_regs.is_empty() {
        return (
            None,
            format!("[RED] Criterion timing: no self register in {tick_fn:#x}"),
        );
    }
    let mut resolved = None;
    for &sr in self_regs.iter().rev() {
        if let Some(off) = reg_plus_offset(spin_call, sr) {
            resolved = Some((sr, off));
            break;
        }
    }
    let Some((self_reg, timer_off)) = resolved else {
        return (
            None,
            format!("[RED] Criterion timing: cannot decode timer offset before {spin_call:#x}"),
        );
    };
    let has_step_read = ((spin_call + 4)..tick_end).step_by(4).any(|pc| {
        let w = rd_u32(img, pc);
        (w & 0xffc0_03e0) == (0x2d40_0000 | (self_reg << 5)) && ((w >> 15) & 0x7f) * 4 == 0x50
    });
    if !has_step_read {
        return (
            None,
            format!("[RED] Criterion timing: missing step pair load in {tick_fn:#x}"),
        );
    }
    let mut mode_fields = BTreeSet::new();
    for pc in (tick_fn..spin_call).step_by(4) {
        let w = rd_u32(img, pc);
        if (w >> 26) != 0x25 {
            continue;
        }
        let d = ((w & 0x01ff_ffff) as i64) - ((w & 0x0200_0000) as i64);
        let callee_i = pc as i64 + d * 4;
        if callee_i < 0 || (callee_i as usize) + 12 > text_end {
            continue;
        }
        let callee = callee_i as usize;
        let g0 = rd_u32(img, callee);
        let g1 = rd_u32(img, callee + 4);
        let g2 = rd_u32(img, callee + 8);
        if g2 != 0xd65f_03c0 || g0 != 0xf940_0408 || (g1 & 0xffc0_03ff) != 0xf940_0100 {
            continue;
        }
        for q in ((pc + 4)..(pc + 32).min(spin_call)).step_by(4) {
            let u = rd_u32(img, q);
            if (u & 0xffc0_03e0) == 0xb940_0000 {
                let mreg = u & 31;
                let foff = (((u >> 10) & 0xfff) * 4) as usize;
                if ((q + 4)..(q + 24).min(spin_call))
                    .step_by(4)
                    .any(|r| rd_u32(img, r) == (0x7100_041f | (mreg << 5)))
                {
                    mode_fields.insert(foff);
                }
                break;
            }
        }
    }
    if mode_fields.len() != 1 {
        return (
            None,
            format!(
                "[RED] Criterion timing: expected 1 mode field in {tick_fn:#x}, found {}",
                mode_fields.len()
            ),
        );
    }
    let mode_field = mode_fields.into_iter().next().unwrap_or(0);
    let main_calls = bls.get(&tick_fn).cloned().unwrap_or_default();
    let main_fns: Vec<usize> = main_calls
        .iter()
        .filter_map(|&pc| fn_of(pc))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if main_fns.len() != 1 {
        return (
            None,
            format!(
                "[RED] Criterion timing: expected 1 caller of {tick_fn:#x}, found {}",
                main_fns.len()
            ),
        );
    }
    let fn_main = main_fns[0];
    let first_tick_call = main_calls.iter().copied().min().unwrap_or(0);
    let mut env_bases = BTreeSet::new();
    for pc in (fn_main..first_tick_call.saturating_sub(12)).step_by(4) {
        let Some(tgt_u64) = adrp_add_target(img, pc) else {
            continue;
        };
        let tgt = tgt_u64 as usize;
        if tgt < data_off || pc + 24 > img.len() {
            continue;
        }
        let reg = rd_u32(img, pc) & 31;
        let u0 = rd_u32(img, pc + 8);
        let b0 = rd_u32(img, pc + 12);
        let u1 = rd_u32(img, pc + 16);
        let b1 = rd_u32(img, pc + 20);
        if u0 == (0xaa00_03e0 | (reg << 16)) && (b0 >> 26) == 0x25 && u1 == u0 && (b1 >> 26) == 0x25
        {
            env_bases.insert(tgt);
        }
    }
    if env_bases.len() != 1 {
        return (
            None,
            format!(
                "[RED] Criterion timing: expected 1 env base in {fn_main:#x}, found {}",
                env_bases.len()
            ),
        );
    }
    let env_base = env_bases.into_iter().next().unwrap_or(0);
    let mut step_ptrs = BTreeSet::new();
    for pc in (fn_main.max(first_tick_call.saturating_sub(32))..first_tick_call).step_by(4) {
        let w = rd_u32(img, pc);
        if (w >> 26) != 0x25 {
            continue;
        }
        let d = ((w & 0x01ff_ffff) as i64) - ((w & 0x0200_0000) as i64);
        let setup_i = pc as i64 + d * 4;
        if setup_i < 0 || (setup_i as usize) >= text_end {
            continue;
        }
        let setup_fn = setup_i as usize;
        let Some(&setup_end) = module.functions.get(&setup_fn) else {
            continue;
        };
        let mut load_targets = BTreeSet::new();
        for q in ((pc + 4)..first_tick_call).step_by(4) {
            let wq = rd_u32(img, q);
            if (wq & 0xffc0_001f) == 0xf940_0000 {
                let breg = (wq >> 5) & 31;
                let imm8 = (((wq >> 10) & 0xfff) * 8) as i64;
                let mut k = q;
                let lo = fn_main.max(q.saturating_sub(32));
                while k >= lo + 4 {
                    k -= 4;
                    let wk = rd_u32(img, k);
                    if is_adrp(wk) && (wk & 31) == breg {
                        load_targets.insert((adrp_page(wk, k) + imm8) as usize);
                        break;
                    }
                    if approx_writes(wk) == Some(breg) {
                        break;
                    }
                }
            }
        }
        for q in (setup_fn..setup_end.saturating_sub(8)).step_by(4) {
            let Some(cand_u64) = adrp_add_target(img, q) else {
                continue;
            };
            let cand = cand_u64 as usize;
            if cand < data_off || !load_targets.contains(&(cand + 8)) {
                continue;
            }
            let r_ptr = rd_u32(img, q) & 31;
            let has_st0 = ((q + 8)..setup_end)
                .step_by(4)
                .any(|r| (rd_u32(img, r) & 0xffff_ffe0) == (0xf900_0000 | (r_ptr << 5)));
            let has_st8 = ((q + 8)..setup_end)
                .step_by(4)
                .any(|r| (rd_u32(img, r) & 0xffff_ffe0) == (0xf900_0400 | (r_ptr << 5)));
            let has_env = ((q + 8)..(q + 24).min(setup_end)).step_by(4).any(|r| {
                let wr = rd_u32(img, r);
                (wr & 0xffc0_03e0) == (0x9100_0000 | (r_ptr << 5))
                    && cand + ((wr >> 10) & 0xfff) as usize == env_base
            });
            if has_st0 && has_st8 && has_env {
                step_ptrs.insert(cand);
            }
        }
    }
    if step_ptrs.len() != 1 {
        return (
            None,
            format!(
                "[RED] Criterion timing: expected 1 step pointer via {fn_main:#x}, found {}",
                step_ptrs.len()
            ),
        );
    }
    let step_ptr = step_ptrs.into_iter().next().unwrap_or(0);
    let mode_off = env_base + mode_field;
    let ticks_off = timer_off + 0x18;
    if !(data_off <= mode_off
        && mode_off + 4 <= data_end
        && data_off <= step_ptr
        && step_ptr + 16 <= data_end)
    {
        return (
            None,
            format!("[RED] Criterion timing: mode {mode_off:#x} or step_ptr {step_ptr:#x} outside writable data"),
        );
    }
    (
        Some((mode_off, step_ptr, ticks_off)),
        format!("Criterion timing: mode main+{mode_off:#x}, step [main+{step_ptr:#x}], ticks +{ticks_off:#x}"),
    )
}

/// Port of `fps_target.find_anvil_limiter(img, text_end, ro_off, data_off, data_end)`.
pub fn find_anvil_limiter(
    img: &[u8],
    text_end: usize,
    _ro_off: usize,
    data_off: usize,
    data_end: usize,
) -> (Option<(usize, usize, usize, usize)>, String) {
    if memchr::memmem::find(img, b"FrameRateTarget\0").is_none()
        || memchr::memmem::find(img, b"UseFrameRateLimiterInCutscene\0").is_none()
    {
        return (None, String::new());
    }
    let mut resolver = GlobalResolver::new(img);
    let resolve_adrp_off = |start: usize, end: usize, reg: u32, lo_off: i64| -> Option<usize> {
        let mut k = end;
        while k >= start + 4 {
            k -= 4;
            let u = rd_u32(img, k);
            if is_adrp(u) && (u & 31) == reg {
                return Some((adrp_page(u, k) + lo_off) as usize);
            }
            if approx_writes(u) == Some(reg) {
                return None;
            }
        }
        None
    };
    let mut resolve_ptr_load = |start: usize, at: usize, reg: u32| -> Option<usize> {
        let lo = start.max(at.saturating_sub(40));
        let mut j = at;
        while j >= lo + 4 {
            j -= 4;
            let v = rd_u32(img, j);
            if (v & 0xffc0_001f) == (0xf940_0000 | reg) {
                let lo8 = i64::from(((v >> 10) & 0xfff) * 8);
                if lo8 != 0 {
                    return resolve_adrp_off(start, j, (v >> 5) & 31, lo8);
                }
                return resolver.global_of(at, reg);
            }
            if approx_writes(v) == Some(reg) {
                return None;
            }
        }
        None
    };

    let mut sites40 = Vec::new();
    let mut pos = 0usize;
    let lim = text_end.min(img.len());
    while pos < lim {
        let Some(r) = memchr::memmem::find(&img[pos..lim], &[0x44, 0xa8, 0x52]) else {
            break;
        };
        let at = pos + r;
        pos = at + 1;
        if at >= 1 {
            let pc = at - 1;
            if (pc & 3) == 0 && pc + 4 <= lim && (rd_u32(img, pc) & 0xffff_ffe0) == 0x52a8_4400 {
                sites40.push(pc);
            }
        }
    }
    if sites40.is_empty() {
        return (None, String::new());
    }

    let mut cands: BTreeMap<(usize, usize, usize), usize> = BTreeMap::new();
    for &pc in &sites40 {
        let mut f_end = None;
        for k in ((pc + 4)..(pc + 64).min(lim)).step_by(4) {
            let w = rd_u32(img, k);
            if w == 0xd65f_03c0 {
                f_end = Some(k);
                break;
            }
            if (w >> 26) == 0x25 {
                break;
            }
        }
        let Some(f_end) = f_end else { continue };
        let f_start = pc.saturating_sub(8);
        let k_reg = rd_u32(img, pc) & 31;
        let mut s_40 = None;
        let mut has_cmp = false;
        let mut has_fccmp = false;
        let mut cset_reg = None;
        let mut low_flag = None;
        let mut lim_ptr = None;
        let mut field = None;
        for k in (f_start..f_end).step_by(4) {
            let w = rd_u32(img, k);
            if (w & 0xffff_ffe0) == (0x1e27_0000 | (k_reg << 5)) {
                s_40 = Some(w & 31);
            } else if s_40.is_some_and(|s| w == (0x1e20_2000 | (s << 16))) {
                has_cmp = true;
            } else if (w & 0xffe0_fc1f) == 0x1e20_4404 && ((w >> 5) & 31) == 0 {
                has_fccmp = true;
            } else if (w & 0xffff_ffe0) == 0x1a9f_d7e0 {
                cset_reg = Some(w & 31);
            } else if cset_reg.is_some_and(|c| (w & 0xffc0_001f) == (0x3900_0000 | c)) {
                if let Some(addr) =
                    resolve_adrp_off(f_start, k, (w >> 5) & 31, i64::from((w >> 10) & 0xfff))
                {
                    if data_off <= addr && addr < data_end {
                        low_flag = Some(addr);
                    }
                }
            } else if (w & 0xffc0_001f) == 0xbd00_0000 {
                let q = (w >> 5) & 31;
                let foff = (((w >> 10) & 0xfff) * 4) as usize;
                if let Some(addr) = resolve_ptr_load(f_start, k, q) {
                    if data_off <= addr && addr + 8 <= data_end && (addr & 7) == 0 {
                        lim_ptr = Some(addr);
                        field = Some(foff);
                    }
                }
            }
        }
        if has_cmp && has_fccmp {
            if let (Some(lp), Some(f), Some(lf)) = (lim_ptr, field, low_flag) {
                cands.insert((lp, f, lf), pc);
            }
        }
    }
    if cands.is_empty() {
        return (None, String::new());
    }
    let ret_bytes = 0xd65f_03c0u32.to_le_bytes();
    let rets = sites_aligned(img, &ret_bytes, lim);
    let mut verified = Vec::new();
    for ((lim_ptr, field, low_flag), setter_pc) in cands {
        let imm_w = ((field / 4) as u32) << 10;
        let mut has_getter = false;
        for &at in &rets {
            if at < 12 {
                continue;
            }
            let w_s0 = rd_u32(img, at - 4);
            if (w_s0 & 0xffff_fc1f) != (0xbd40_0000 | imm_w) {
                continue;
            }
            let r = (w_s0 >> 5) & 31;
            if resolve_ptr_load(at.saturating_sub(24), at - 4, r) == Some(lim_ptr) {
                has_getter = true;
                break;
            }
        }
        if !has_getter {
            continue;
        }
        let mut copies = 1usize;
        for &pc in &sites40 {
            if pc.abs_diff(setter_pc) < 64 {
                continue;
            }
            let win_lo = pc.saturating_sub(32);
            let win_hi = (pc + 96).min(lim);
            let mut has_ld_bak = false;
            let mut has_st_cur = false;
            let mut has_flag = false;
            for k in (win_lo..win_hi).step_by(4) {
                let w = rd_u32(img, k);
                if (w & 0xffff_fc1f) == (0xbd40_0000 | ((((field + 4) / 4) as u32) << 10)) {
                    has_ld_bak = true;
                } else if (w & 0xffff_fc1f) == (0xbd00_0000 | (((field / 4) as u32) << 10)) {
                    has_st_cur = true;
                } else if (w & 0xffc0_0000) == 0x3900_0000
                    && ((w >> 10) & 0xfff) == (low_flag & 0xfff) as u32
                    && resolve_adrp_off(win_lo, k, (w >> 5) & 31, (low_flag & 0xfff) as i64)
                        == Some(low_flag)
                {
                    has_flag = true;
                }
            }
            if has_ld_bak && has_st_cur && has_flag {
                copies = 2;
                break;
            }
        }
        verified.push((lim_ptr, field, low_flag, copies, setter_pc));
    }
    if verified.len() > 1 {
        return (
            None,
            "[RED] multiple Anvil frame-rate limiters qualify".to_owned(),
        );
    }
    let Some((lim_ptr, field, low_flag, copies, setter_pc)) = verified.into_iter().next() else {
        return (None, String::new());
    };
    (
        Some((lim_ptr, field, low_flag, copies)),
        format!(
            "Anvil FrameRateTarget at [{lim_ptr:#x}]+{field:#x} ({copies} copies), low-FPS flag at {low_flag:#x} (setter {setter_pc:#x})"
        ),
    )
}

/// Port of `fps_target.find_katana_fps_mode(img, text_end, ro_off, data_off, data_end)`.
pub fn find_katana_fps_mode(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
    data_end: usize,
) -> (Option<usize>, String) {
    let lim = text_end.min(img.len());
    let pat30 = 0x7100_781fu32.to_le_bytes();
    let resolve_adrp_off = |lo: usize, k: usize, mut r: u32, mut off: i64| -> Option<usize> {
        let mut j = k;
        while j >= lo + 4 {
            j -= 4;
            let u = rd_u32(img, j);
            if is_adrp(u) && (u & 31) == r {
                return Some((adrp_page(u, j) + off) as usize);
            }
            if (u & 0xffc0_0000) == 0x9100_0000 && (u & 31) == r && off == 0 {
                off = i64::from((u >> 10) & 0xfff);
                r = (u >> 5) & 31;
                continue;
            }
            if approx_writes(u) == Some(r) {
                return None;
            }
        }
        None
    };
    let mut cands: BTreeMap<usize, usize> = BTreeMap::new();
    for pc in sites_aligned(img, &pat30, lim) {
        let mut f_start = pc;
        let lo = pc.saturating_sub(36);
        let mut k = pc;
        while k >= lo + 4 {
            k -= 4;
            let w = rd_u32(img, k);
            if matches!(w, 0xd65f_03c0 | 0xd65f_0fff) || (w >> 26) == 0x25 {
                break;
            }
            f_start = k;
        }
        let mut f_end = None;
        for k in ((pc + 4)..(pc + 96).min(lim)).step_by(4) {
            let w = rd_u32(img, k);
            if matches!(w, 0xd65f_03c0 | 0xd65f_0fff) {
                f_end = Some(k);
                break;
            }
            if (w >> 26) == 0x25 {
                break;
            }
        }
        let Some(f_end) = f_end else { continue };
        let (mut has60, mut has120, mut has_m0, mut has_m1, mut has_m2) =
            (false, false, false, false, false);
        let mut strb_addrs = BTreeSet::new();
        for k in (f_start..f_end).step_by(4) {
            let w = rd_u32(img, k);
            if w == 0x7100_f01f {
                has60 = true;
            } else if w == 0x7101_e01f {
                has120 = true;
            } else if matches!(w & 0xffff_ffe0, 0x2a1f_03e0 | 0x5280_0000) {
                has_m0 = true;
            } else if (w & 0xffff_ffe0) == 0x5280_0020 {
                has_m1 = true;
            } else if (w & 0xffff_ffe0) == 0x5280_0040 {
                has_m2 = true;
            } else if (w & 0xffc0_0000) == 0x3900_0000 {
                if let Some(addr) =
                    resolve_adrp_off(f_start, k, (w >> 5) & 31, i64::from((w >> 10) & 0xfff))
                {
                    if data_off <= addr && addr < data_end {
                        strb_addrs.insert(addr);
                    }
                }
            }
        }
        if has60 && has120 && has_m0 && has_m1 && has_m2 && strb_addrs.len() == 1 {
            if let Some(a) = strb_addrs.into_iter().next() {
                cands.insert(a, pc);
            }
        }
    }
    if cands.is_empty() {
        return (None, String::new());
    }
    let mut verified = Vec::new();
    for (addr, setter_pc) in cands {
        let page = (addr & !0xfff) as i64;
        let off = (addr & 0xfff) as u32;
        let ldrb_hi = 0x3940_0000 | (off << 10);
        let add_hi = 0x9100_0000 | (off << 10);
        let mut ok = false;
        let mut pc = 0usize;
        while pc + 4 < lim {
            let w = rd_u32(img, pc);
            let masked = w & 0xffff_fc00;
            if masked != ldrb_hi && masked != add_hi {
                pc += 4;
                continue;
            }
            let b = (w >> 5) & 31;
            let mut matched_adrp = false;
            let j_lo = pc.saturating_sub(28);
            let mut j = pc;
            while j >= j_lo + 4 {
                j -= 4;
                let u = rd_u32(img, j);
                if is_adrp(u) && (u & 31) == b {
                    matched_adrp = adrp_page(u, j) == page;
                    break;
                }
                if approx_writes(u) == Some(b) {
                    break;
                }
            }
            if !matched_adrp {
                pc += 4;
                continue;
            }
            for k in ((pc + 4)..(pc + 84).min(lim.saturating_sub(4))).step_by(4) {
                let u = rd_u32(img, k);
                if !is_adrp(u) {
                    continue;
                }
                let tp = adrp_page(u, k);
                let tr = u & 31;
                for k2 in ((k + 4)..(k + 24).min(lim)).step_by(4) {
                    let v = rd_u32(img, k2);
                    if (v & 0xffc0_0000) == 0x9100_0000 && ((v >> 5) & 31) == tr {
                        let taddr = (tp + i64::from((v >> 10) & 0xfff)) as usize;
                        if ro_off <= taddr
                            && taddr + 36 <= data_off
                            && ((
                                rd_u32(img, taddr),
                                rd_u32(img, taddr + 4),
                                rd_u32(img, taddr + 8),
                            ) == (30, 60, 120)
                                || (
                                    rd_u32(img, taddr + 8),
                                    rd_u32(img, taddr + 20),
                                    rd_u32(img, taddr + 32),
                                ) == (30, 60, 120))
                        {
                            ok = true;
                            break;
                        }
                        break;
                    }
                    if approx_writes(v) == Some(tr) {
                        break;
                    }
                }
                if ok {
                    break;
                }
            }
            if ok {
                break;
            }
            pc += 4;
        }
        if ok {
            verified.push((addr, setter_pc));
        }
    }
    if verified.len() > 1 {
        return (
            None,
            "[RED] multiple Katana MaxFPSType globals qualify".to_owned(),
        );
    }
    let Some((addr, setter_pc)) = verified.into_iter().next() else {
        return (None, String::new());
    };
    (
        Some(addr),
        format!("Katana MaxFPSType enum at main+{addr:#x} (setter {setter_pc:#x})"),
    )
}

/// Port of `fps_target.find_katana_fps_table_mode(img, text_end, ro_off, data_off, data_end)`.
pub fn find_katana_fps_table_mode(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
    data_end: usize,
) -> (Option<usize>, String) {
    let mut pat = Vec::with_capacity(80);
    for (fps, dt, itv, u3, mdt) in [
        (60u32, 1.0f32 / 60.0, 1u32, 1u32, 1.0f32 / 15.0),
        (30, 1.0 / 30.0, 2, 2, 1.0 / 15.0),
        (60, 1.0 / 60.0, 1, 1, 1.0 / 15.0),
        (120, 1.0 / 120.0, 1, 1, 1.0 / 15.0),
    ] {
        pat.extend_from_slice(&fps.to_le_bytes());
        pat.extend_from_slice(&dt.to_le_bytes());
        pat.extend_from_slice(&itv.to_le_bytes());
        pat.extend_from_slice(&u3.to_le_bytes());
        pat.extend_from_slice(&mdt.to_le_bytes());
    }
    let ro_hi = data_off.min(img.len());
    let ro_lo = ro_off.min(ro_hi);
    let Some(rel) = memchr::memmem::find(&img[ro_lo..ro_hi], &pat) else {
        return (None, String::new());
    };
    let tpos = ro_lo + rel;
    if memchr::memmem::find(&img[tpos + 1..ro_hi], &pat).is_some() {
        return (
            None,
            "[RED] multiple Katana 20-byte FPS tables qualify".to_owned(),
        );
    }
    let relocs = relocated(img);
    let resolve_global = |lo: usize, k: usize, mut r: u32, off: i64| -> Option<usize> {
        let mut extra = off;
        let mut j = k;
        while j >= lo + 4 {
            j -= 4;
            let u = rd_u32(img, j);
            if is_adrp(u) && (u & 31) == r {
                return Some((adrp_page(u, j) + extra) as usize);
            }
            if (u & 0xffc0_0000) == 0x9100_0000 && (u & 31) == r && extra == off {
                extra += i64::from((u >> 10) & 0xfff);
                r = (u >> 5) & 31;
                continue;
            }
            if (u & 0xffc0_0000) == 0xf940_0000 && (u & 31) == r && extra == 0 {
                let got_off = i64::from(((u >> 10) & 0xfff) * 8);
                let b = (u >> 5) & 31;
                let mut j2 = j;
                while j2 >= lo + 4 {
                    j2 -= 4;
                    let v = rd_u32(img, j2);
                    if is_adrp(v) && (v & 31) == b {
                        let slot = (adrp_page(v, j2) + got_off) as usize;
                        return relocs.get(&slot).copied();
                    }
                    if approx_writes(v) == Some(b) {
                        return None;
                    }
                }
                return None;
            }
            if approx_writes(u) == Some(r) {
                return None;
            }
        }
        None
    };
    let tpage = (tpos & !0xfff) as i64;
    let tlo = (tpos & 0xfff) as u32;
    let lim = text_end.min(img.len());
    let mut readers: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut writers: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut pc = 0usize;
    while pc + 4 < lim {
        let w = rd_u32(img, pc);
        if !is_adrp(w) || adrp_page(w, pc) != tpage {
            pc += 4;
            continue;
        }
        let tr = w & 31;
        let mut add_pc = None;
        for k in ((pc + 4)..(pc + 24).min(lim)).step_by(4) {
            let u = rd_u32(img, k);
            if (u & 0xffc0_0000) == 0x9100_0000
                && ((u >> 5) & 31) == tr
                && ((u >> 10) & 0xfff) == tlo
            {
                add_pc = Some(k);
                break;
            }
            if approx_writes(u) == Some(tr) {
                break;
            }
        }
        let Some(add_pc) = add_pc else {
            pc += 4;
            continue;
        };
        let win_lo = pc.saturating_sub(0x30);
        let win_hi = (add_pc + 0x30).min(lim);
        let has_20 = (win_lo..win_hi)
            .step_by(4)
            .any(|k| movz_w(rd_u32(img, k)).is_some_and(|(_, v)| v == 20));
        let has_mul = (win_lo..win_hi)
            .step_by(4)
            .any(|k| (rd_u32(img, k) & 0xffe0_0000) == 0x9b20_0000);
        if has_20 && has_mul {
            for k in (win_lo..win_hi).step_by(4) {
                let u = rd_u32(img, k);
                if (u & 0xffc0_0000) == 0xb980_0000 {
                    let imm = i64::from(((u >> 10) & 0xfff) * 4);
                    if let Some(g) = resolve_global(k.saturating_sub(0x30), k, (u >> 5) & 31, imm) {
                        if data_off <= g && g + 4 <= data_end && (g & 3) == 0 {
                            readers.entry(g).or_default().insert(pc);
                        }
                    }
                } else if (u & 0xffc0_0000) == 0xb900_0000 {
                    let imm = i64::from(((u >> 10) & 0xfff) * 4);
                    if let Some(g) = resolve_global(k.saturating_sub(0x30), k, (u >> 5) & 31, imm) {
                        if data_off <= g && g + 4 <= data_end && (g & 3) == 0 {
                            writers.entry(g).or_default().insert(pc);
                        }
                    }
                }
            }
        }
        pc += 4;
    }
    let cands: Vec<usize> = readers
        .iter()
        .filter_map(|(&g, rs)| {
            if rs.len() >= 4 && writers.contains_key(&g) {
                Some(g)
            } else {
                None
            }
        })
        .collect();
    if cands.len() > 1 {
        return (
            None,
            "[RED] multiple Katana int32 FPS mode globals qualify".to_owned(),
        );
    }
    let Some(&g) = cands.first() else {
        return (None, String::new());
    };
    (
        Some(g),
        format!(
            "Katana int32 FPS mode at main+{g:#x} ({} readers, {} writers of table main+{tpos:#x})",
            readers[&g].len(),
            writers[&g].len()
        ),
    )
}

/// Port of `fps_target.find_cryengine_fps(img, text_end, ro_off, data_off, data_end)`.
pub fn find_cryengine_fps(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
    data_end: usize,
) -> (Option<(usize, Option<usize>)>, String) {
    let ro_hi = data_off.min(img.len());
    let ro_lo = ro_off.min(ro_hi);
    if memchr::memmem::find(&img[ro_lo..ro_hi], b"sys_MaxFPS\0").is_none() {
        return (None, String::new());
    }
    let lim = text_end.min(img.len());
    let resolve_adrp_add =
        |lo: usize, k: usize, mut r: u32, extra: i64, allow_bl: bool| -> Option<usize> {
            let mut off = extra;
            let mut j = k;
            while j >= lo + 4 {
                j -= 4;
                let u = rd_u32(img, j);
                if matches!(u, 0xd65f_03c0 | 0xd65f_0fff) || (u & 0xffff_fc1f) == 0xd61f_0000 {
                    return None;
                }
                if !allow_bl && ((u >> 26) == 0x25 || (u & 0xffff_fc1f) == 0xd63f_0000) {
                    return None;
                }
                if is_adrp(u) && (u & 31) == r {
                    return Some((adrp_page(u, j) + off) as usize);
                }
                if (u & 0xff80_0000) == 0x9100_0000 && (u & 31) == r && off == extra {
                    off += i64::from(((u >> 10) & 0xfff) << (12 * ((u >> 22) & 1)));
                    r = (u >> 5) & 31;
                    continue;
                }
                if approx_writes(u) == Some(r) {
                    return None;
                }
            }
            None
        };

    let mut str_vas = Vec::new();
    let mut pos = ro_lo;
    while let Some(r) = memchr::memmem::find(&img[pos..ro_hi], b"sys_MaxFPS\0") {
        let idx = pos + r;
        if idx == ro_lo || img[idx - 1] == 0 {
            str_vas.push(idx);
        }
        pos = idx + 1;
    }

    let mut maxfps_cands: BTreeMap<usize, usize> = BTreeMap::new();
    for str_va in str_vas {
        let tlo = (str_va & 0xfff) as u32;
        for rn in 0u32..31 {
            let pat = (0x9100_0001 | (tlo << 10) | (rn << 5)).to_le_bytes();
            for pc in sites_aligned(img, &pat, lim) {
                if resolve_adrp_add(pc.saturating_sub(32), pc, rn, i64::from(tlo), false)
                    != Some(str_va)
                {
                    continue;
                }
                let mut blr_info = None;
                for k in ((pc + 4)..(pc + 64).min(lim)).step_by(4) {
                    let u = rd_u32(img, k);
                    if (u & 0xffff_fc1f) == 0xd63f_0000 {
                        blr_info = Some((k, (u >> 5) & 31));
                        break;
                    }
                    if matches!(u, 0xd65f_03c0 | 0xd65f_0fff)
                        || (u & 0x7c00_0000) == 0x1400_0000
                        || (u & 0xffff_fc1f) == 0xd61f_0000
                    {
                        break;
                    }
                }
                let Some((blr_pc, blr_reg)) = blr_info else {
                    continue;
                };
                let mut blk_lo = pc.saturating_sub(40);
                let mut k = pc;
                while k >= blk_lo + 4 {
                    k -= 4;
                    let u = rd_u32(img, k);
                    if matches!(u, 0xd65f_03c0 | 0xd65f_0fff)
                        || (u & 0x7c00_0000) == 0x1400_0000
                        || matches!(u & 0xffff_fc1f, 0xd61f_0000 | 0xd63f_0000)
                        || (u & 0x7e00_0000) == 0x3400_0000
                        || (u & 0x7e00_0000) == 0x3600_0000
                        || (u & 0xff00_0010) == 0x5400_0000
                    {
                        blk_lo = k + 4;
                        break;
                    }
                }
                let mut vt_base = None;
                let mut has_vtable = false;
                let mut has_w3_imm = false;
                let mut x2_va = None;
                let mut k = blr_pc;
                while k >= blk_lo + 4 {
                    k -= 4;
                    let u = rd_u32(img, k);
                    if vt_base.is_none() && (u & 0xffc0_001f) == (0xf940_0000 | blr_reg) {
                        vt_base = Some((u >> 5) & 31);
                    } else if let Some(vb) = vt_base {
                        if !has_vtable && u == (0xf940_0000 | vb) {
                            has_vtable = true;
                        }
                    }
                    if !has_w3_imm
                        && (u == 0x2a1f_03e3
                            || matches!(u & 0xff80_001f, 0x5280_0003 | 0x1280_0003))
                    {
                        has_w3_imm = true;
                    }
                    if x2_va.is_none() && (u & 0xff80_001f) == 0x9100_0002 {
                        let lo = i64::from(((u >> 10) & 0xfff) << (12 * ((u >> 22) & 1)));
                        if let Some(va) = resolve_adrp_add(blk_lo, k, (u >> 5) & 31, lo, false) {
                            if data_off <= va && va + 4 <= data_end && (va & 3) == 0 {
                                x2_va = Some(va);
                            }
                        }
                    }
                }
                if has_vtable && has_w3_imm {
                    if let Some(va) = x2_va {
                        maxfps_cands.insert(va, pc);
                    }
                }
            }
        }
    }
    if maxfps_cands.len() > 1 {
        return (
            None,
            "[RED] multiple CryEngine sys_MaxFPS globals qualify".to_owned(),
        );
    }
    let Some((maxfps_va, maxfps_site)) = maxfps_cands.into_iter().next() else {
        return (None, String::new());
    };

    let mut period_cands: BTreeMap<usize, usize> = BTreeMap::new();
    if memchr::memmem::find(img, b"_ZN2nn2os11SleepThreadENS_8TimeSpanE\0").is_some() {
        if let Ok(mut module) = MatchImage::new(img, text_end) {
            let mut pos = 0usize;
            while let Some(r) = memchr::memmem::find(&img[pos..lim], &[0x38, 0x9e]) {
                let idx = pos + r;
                pos = idx + 2;
                if (idx & 3) != 2 || idx < 2 {
                    continue;
                }
                let pc = idx - 2;
                let w = rd_u32(img, pc);
                if (w & 0xffff_fc00) != 0x9e38_0000 {
                    continue;
                }
                let xd = w & 31;
                let sn = (w >> 5) & 31;
                let mut sleep_pc = None;
                let mut mul_reg = None;
                for k in ((pc + 4)..(pc + 24).min(lim)).step_by(4) {
                    let u = rd_u32(img, k);
                    if (u & 0xffe0_fc1f) == 0x9b00_7c00 {
                        let ra = (u >> 5) & 31;
                        let rb = (u >> 16) & 31;
                        if ra == xd {
                            mul_reg = Some(rb);
                        } else if rb == xd {
                            mul_reg = Some(ra);
                        }
                    } else if (u >> 26) == 0x25 {
                        let d = ((u & 0x01ff_ffff) as i64) - ((u & 0x0200_0000) as i64);
                        let t = k as i64 + d * 4;
                        if t >= 0
                            && module.plt_import(t as usize).as_deref()
                                == Some("_ZN2nn2os11SleepThreadENS_8TimeSpanE")
                        {
                            sleep_pc = Some(k);
                        }
                        break;
                    } else if matches!(u, 0xd65f_03c0 | 0xd65f_0fff)
                        || (u & 0x7c00_0000) == 0x1400_0000
                        || (u & 0xffff_fc1f) == 0xd61f_0000
                    {
                        break;
                    }
                }
                let (Some(sleep_pc), Some(mul_reg)) = (sleep_pc, mul_reg) else {
                    continue;
                };
                let has_1000 = (pc.saturating_sub(24)..sleep_pc).step_by(4).any(|k| {
                    let u = rd_u32(img, k);
                    (u & 0xffe0_001f) == (0x5280_0000 | mul_reg) && ((u >> 5) & 0xffff) == 1000
                });
                if !has_1000 {
                    continue;
                }
                let mut fmul_info = None;
                let mut k = pc;
                let win_lo = pc.saturating_sub(64);
                while k >= win_lo + 4 {
                    k -= 4;
                    let u = rd_u32(img, k);
                    if (u & 0xffe0_fc1f) == (0x1e20_0800 | sn) {
                        let sa = (u >> 5) & 31;
                        let sb = (u >> 16) & 31;
                        let mut found_s = None;
                        for (cand_scale, cand_diff) in [(sb, sa), (sa, sb)] {
                            let mut m = k;
                            let mlo = k.saturating_sub(36);
                            while m >= mlo + 4 {
                                m -= 4;
                                let um = rd_u32(img, m);
                                if (um & 0xffff_fc1f) == (0x1e27_0000 | cand_scale) {
                                    let wt = (um >> 5) & 31;
                                    let mut lo16 = None;
                                    let mut hi16 = None;
                                    let mut c = m;
                                    let clo = m.saturating_sub(24);
                                    while c >= clo + 4 {
                                        c -= 4;
                                        let uc = rd_u32(img, c);
                                        if (uc & 0xffe0_001f) == (0x72a0_0000 | wt) {
                                            hi16 = Some((uc >> 5) & 0xffff);
                                        } else if (uc & 0xffe0_001f) == (0x5280_0000 | wt) {
                                            lo16 = Some((uc >> 5) & 0xffff);
                                        }
                                    }
                                    if hi16 == Some(0x4974) && lo16 == Some(0x2400) {
                                        found_s = Some(cand_diff);
                                    }
                                    break;
                                }
                                if (um & 0xffc0_001f) == (0xbd40_0000 | cand_scale) {
                                    let imm_f = i64::from(((um >> 10) & 0xfff) * 4);
                                    if let Some(va) = resolve_adrp_add(
                                        m.saturating_sub(24),
                                        m,
                                        (um >> 5) & 31,
                                        imm_f,
                                        false,
                                    ) {
                                        if ro_off <= va
                                            && va + 4 <= data_off
                                            && rd_u32(img, va) == 0x4974_2400
                                        {
                                            found_s = Some(cand_diff);
                                        }
                                    }
                                    break;
                                }
                            }
                            if found_s.is_some() {
                                break;
                            }
                        }
                        if let Some(s_diff) = found_s {
                            fmul_info = Some((k, s_diff));
                        }
                        break;
                    }
                }
                let Some((fmul_pc, s_diff)) = fmul_info else {
                    continue;
                };
                let mut fsub_info = None;
                let mut k = fmul_pc;
                let slo = fmul_pc.saturating_sub(24);
                while k >= slo + 4 {
                    k -= 4;
                    let u = rd_u32(img, k);
                    if (u & 0xffe0_fc1f) == (0x1e20_3800 | s_diff) {
                        fsub_info = Some((k, (u >> 5) & 31, (u >> 16) & 31));
                        break;
                    }
                }
                let Some((fsub_pc, s_per, s_elap)) = fsub_info else {
                    continue;
                };
                let mut ble_pc = None;
                let mut k = fsub_pc;
                let blo = fsub_pc.saturating_sub(24);
                while k >= blo + 4 {
                    k -= 4;
                    let u = rd_u32(img, k);
                    if (u & 0xff00_001f) == 0x5400_000d {
                        let mut imm19 = ((u >> 5) & 0x7ffff) as i64;
                        if (imm19 & 0x40000) != 0 {
                            imm19 -= 0x80000;
                        }
                        let tgt = k as i64 + imm19 * 4;
                        if (sleep_pc + 4) as i64 <= tgt && tgt <= (sleep_pc + 16) as i64 {
                            ble_pc = Some(k);
                        }
                        break;
                    }
                }
                let Some(ble_pc) = ble_pc else { continue };
                let mut fcmp_pc = None;
                let mut k = ble_pc;
                let fclo = ble_pc.saturating_sub(16);
                while k >= fclo + 4 {
                    k -= 4;
                    if rd_u32(img, k) == (0x1e20_2000 | (s_elap << 16) | (s_per << 5)) {
                        fcmp_pc = Some(k);
                        break;
                    }
                }
                let Some(fcmp_pc) = fcmp_pc else { continue };
                let mut k = fcmp_pc;
                let ldlo = fcmp_pc.saturating_sub(20);
                while k >= ldlo + 4 {
                    k -= 4;
                    let u = rd_u32(img, k);
                    if (u & 0xffc0_001f) == (0xbd40_0000 | s_per) {
                        let xb = (u >> 5) & 31;
                        let imm_f = i64::from(((u >> 10) & 0xfff) * 4);
                        if let Some(va) =
                            resolve_adrp_add(k.saturating_sub(96), k, xb, imm_f, xb >= 19)
                        {
                            if data_off <= va && va + 4 <= data_end && (va & 3) == 0 {
                                period_cands.insert(va, k);
                            }
                        }
                        break;
                    }
                }
            }
        }
    }
    if period_cands.len() > 1 {
        return (
            None,
            "[RED] multiple CryEngine render-period globals qualify".to_owned(),
        );
    }
    let period = period_cands.into_iter().next();
    let period_va = period.map(|(v, _)| v);
    let mut desc = format!("CryEngine sys_MaxFPS at main+{maxfps_va:#x} (reg {maxfps_site:#x})");
    if let Some((va, site)) = period {
        desc.push_str(&format!(
            ", render period at main+{va:#x} (sleep {site:#x})"
        ));
    }
    (Some((maxfps_va, period_va)), desc)
}
