//! Unity engine structural detectors (`unity_fps` and `unity_bucket` ports).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::engine::ue::{add_imm, adrp_page, cvar_writes, is_adrp, rd_i32, rd_u32};
use crate::loader_census;

const TFR: &str = "UnityEngine.Application::set_targetFrameRate";
const VSYNC: &str = "UnityEngine.QualitySettings::get_vSyncCount";
const RET: u32 = 0xd65f_03c0;

#[inline]
fn branch_tgt(w: u32, pc: usize) -> i64 {
    let off = i64::from(w & 0x03ff_ffff) << 2;
    pc as i64
        + if (off & (1i64 << 27)) != 0 {
            off - (1i64 << 28)
        } else {
            off
        }
}

fn name_at(img: &[u8], ro_off: usize, data_off: usize, v: usize) -> Option<String> {
    if !(ro_off <= v && v < data_off) {
        return None;
    }
    let hi = (v + 256).min(img.len());
    let rel = memchr::memchr(0, &img[v..hi])?;
    if rel == 0 {
        return None;
    }
    let s = &img[v..v + rel];
    if s.is_ascii() && memchr::memmem::find(s, b"::").is_some() {
        String::from_utf8(s.to_vec()).ok()
    } else {
        None
    }
}

fn icall_table(
    img: &[u8],
    rel: &BTreeMap<usize, usize>,
    ro_off: usize,
    data_off: usize,
) -> BTreeMap<String, usize> {
    let mut pat = Vec::with_capacity(TFR.len() + 2);
    pat.push(0);
    pat.extend_from_slice(TFR.as_bytes());
    pat.push(0);
    let Some(key) = memchr::memmem::find(img, &pat) else {
        return BTreeMap::new();
    };
    let Some(&slot) = rel
        .iter()
        .find_map(|(a, &v)| if v == key + 1 { Some(a) } else { None })
    else {
        return BTreeMap::new();
    };
    let mut start = slot;
    let mut end = slot;
    while start >= 8
        && rel
            .get(&(start - 8))
            .is_some_and(|&v| name_at(img, ro_off, data_off, v).is_some())
    {
        start -= 8;
    }
    while rel
        .get(&end)
        .is_some_and(|&v| name_at(img, ro_off, data_off, v).is_some())
    {
        end += 8;
    }
    let n = (end - start) / 8;
    for i in 0..n {
        let v = rel.get(&(end + 8 * i)).copied().unwrap_or(0);
        if v == 0 || v >= ro_off {
            return BTreeMap::new();
        }
    }
    let mut out = BTreeMap::new();
    for i in 0..n {
        if let (Some(&nv), Some(&fv)) = (rel.get(&(start + 8 * i)), rel.get(&(end + 8 * i))) {
            if let Some(nm) = name_at(img, ro_off, data_off, nv) {
                out.insert(nm, fv);
            }
        }
    }
    out
}

fn icall_offset_table(
    img: &[u8],
    rel: &BTreeMap<usize, usize>,
    text_end: usize,
    ro_off: usize,
    data_off: usize,
    names: &[&str],
) -> BTreeMap<String, usize> {
    let ro = &img[ro_off.min(img.len())..data_off.min(img.len())];
    let has_any = names.iter().any(|nm| {
        let mut p = Vec::with_capacity(nm.len() + 2);
        p.push(0);
        p.extend_from_slice(nm.as_bytes());
        p.push(0);
        memchr::memmem::find(ro, &p).is_some()
    });
    if !has_any {
        return BTreeMap::new();
    }
    let mut seen: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
    let mut a = 0usize;
    while a + 28 <= text_end.min(img.len()) {
        // ldrsw xO, [xT, xI, lsl #2]
        if img[a + 3] == 0xb8
            && (0x78..=0x7b).contains(&img[a + 1])
            && (0xa0..=0xbf).contains(&img[a + 2])
        {
            let u0 = rd_u32(img, a);
            let u1 = rd_u32(img, a + 4);
            let u2 = rd_u32(img, a + 8);
            let u3 = rd_u32(img, a + 12);
            let u4 = rd_u32(img, a + 16);
            let u5 = rd_u32(img, a + 20);
            let u6 = rd_u32(img, a + 24);
            let o = u0 & 31;
            let t = (u0 >> 5) & 31;
            let idx = (u0 >> 16) & 31;
            if o != 31 && t != 31 && idx != 31 {
                let f_opt = if (u1 & 0xffe0_fc1f) == 0x8b00_0000
                    && (((u1 >> 5) & 31 == t && (u1 >> 16) & 31 == o)
                        || ((u1 >> 5) & 31 == o && (u1 >> 16) & 31 == t))
                    && (u2 & 0xffe0_fc1f) == 0xf860_7801
                    && ((u2 >> 16) & 31) == idx
                {
                    Some((u2 >> 5) & 31)
                } else if (u2 & 0xffe0_fc1f) == 0x8b00_0000
                    && (((u2 >> 5) & 31 == t && (u2 >> 16) & 31 == o)
                        || ((u2 >> 5) & 31 == o && (u2 >> 16) & 31 == t))
                    && (u1 & 0xffe0_fc1f) == 0xf860_7801
                    && ((u1 >> 16) & 31) == idx
                {
                    Some((u1 >> 5) & 31)
                } else {
                    None
                };
                if let Some(f) = f_opt {
                    let off_s = {
                        let raw = ((u6 >> 5) & 0x7ffff) as i32;
                        if (raw & 0x40000) != 0 {
                            raw - 0x80000
                        } else {
                            raw
                        }
                    };
                    if f != 31
                        && (u3 & 0xfc00_0000) == 0x9400_0000
                        && u4 == (0x9100_0400 | (idx << 5) | idx)
                        && (u6 & 0xff00_001f) == 0x5400_0001
                        && off_s == -6
                    {
                        let mut pages: HashMap<u32, i64> = HashMap::new();
                        let mut addrs: HashMap<u32, i64> = HashMap::new();
                        let mut imms: HashMap<u32, u64> = HashMap::new();
                        let mut pc = a.saturating_sub(64);
                        while pc < a {
                            let u = rd_u32(img, pc);
                            if u == RET || (u & 0x7c00_0000) == 0x1400_0000 {
                                pages.clear();
                                addrs.clear();
                                imms.clear();
                                pc += 4;
                                continue;
                            }
                            let d = u & 31;
                            if is_adrp(u) {
                                let p = adrp_page(u, pc);
                                pages.insert(d, p);
                                addrs.insert(d, p);
                                imms.remove(&d);
                            } else if (u & 0xffc0_0000) == 0x9100_0000 {
                                let rn = (u >> 5) & 31;
                                if let Some(&p) = pages.get(&rn) {
                                    addrs.insert(d, p + i64::from((u >> 10) & 0xfff));
                                } else {
                                    addrs.remove(&d);
                                }
                                pages.remove(&d);
                                imms.remove(&d);
                            } else if u == (0xaa1f_03e0 | d) || u == (0x2a1f_03e0 | d) {
                                imms.insert(d, 0);
                                pages.remove(&d);
                                addrs.remove(&d);
                            } else if (u & 0x7f80_0000) == 0x5280_0000 {
                                let sh = ((u >> 21) & 3) * 16;
                                imms.insert(d, u64::from((u >> 5) & 0xffff) << sh);
                                pages.remove(&d);
                                addrs.remove(&d);
                            } else if (u & 0x7f80_0000) == 0x7280_0000 {
                                if let Some(cur) = imms.get_mut(&d) {
                                    let sh = ((u >> 21) & 3) * 16;
                                    *cur = (*cur & !(0xffffu64 << sh))
                                        | (u64::from((u >> 5) & 0xffff) << sh);
                                }
                            } else if (u & 0x0a00_0000) != 0x0800_0000 || ((u >> 22) & 1) != 0 {
                                pages.remove(&d);
                                addrs.remove(&d);
                                imms.remove(&d);
                            }
                            pc += 4;
                        }
                        if imms.get(&idx) == Some(&0) {
                            let n = if (u5 & 0xff80_03ff) == (0xf100_001f | (idx << 5)) {
                                let sh = if ((u5 >> 22) & 1) != 0 { 12 } else { 0 };
                                (((u5 >> 10) & 0xfff) << sh) as usize
                            } else if (u5 & 0xffe0_ffff) == (0xeb00_001f | (idx << 5)) {
                                imms.get(&((u5 >> 16) & 31)).copied().unwrap_or(0) as usize
                            } else {
                                0
                            };
                            if n != 0 {
                                if let (Some(&ti), Some(&fi)) = (addrs.get(&t), addrs.get(&f)) {
                                    let tu = ti as usize;
                                    let fu = fi as usize;
                                    if ti >= 0
                                        && fi >= 0
                                        && (tu & 3) == 0
                                        && (fu & 7) == 0
                                        && ro_off <= tu
                                        && tu.saturating_add(4 * n) <= data_off
                                        && data_off <= fu
                                        && fu.saturating_add(8 * n) <= img.len()
                                    {
                                        let mut entries = Vec::with_capacity(n);
                                        let mut ok = true;
                                        for i in 0..n {
                                            let sa = tu as i64 + i64::from(rd_i32(img, tu + 4 * i));
                                            let nm = if sa >= 0 {
                                                name_at(img, ro_off, data_off, sa as usize)
                                            } else {
                                                None
                                            };
                                            let fn_off =
                                                rel.get(&(fu + 8 * i)).copied().unwrap_or(0);
                                            if let Some(nm) = nm {
                                                if fn_off > 0 && fn_off < text_end {
                                                    entries.push((nm, fn_off));
                                                    continue;
                                                }
                                            }
                                            ok = false;
                                            break;
                                        }
                                        if ok {
                                            for (nm, fn_off) in entries {
                                                seen.entry(nm).or_default().insert(fn_off);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        a += 4;
    }
    seen.into_iter()
        .filter_map(|(nm, fns)| {
            if fns.len() == 1 {
                fns.into_iter().next().map(|f| (nm, f))
            } else {
                None
            }
        })
        .collect()
}

fn icall_code(
    img: &[u8],
    rel: &BTreeMap<usize, usize>,
    text_end: usize,
    ro_off: usize,
    data_off: usize,
    names: &[&str],
) -> BTreeMap<String, usize> {
    let ro_hi = data_off.min(img.len());
    let ro_lo = ro_off.min(ro_hi);
    let mut out = BTreeMap::new();
    for &name in names {
        let mut pat = Vec::with_capacity(name.len() + 2);
        pat.push(0);
        pat.extend_from_slice(name.as_bytes());
        pat.push(0);
        let Some(r) = memchr::memmem::find(&img[ro_lo..ro_hi], &pat) else {
            continue;
        };
        let s = ro_lo + r + 1;
        let lo = (s & 0xfff) as u32;
        let page = (s & !0xfff) as i64;
        let add_b = (0x9100_0000 | (lo << 10)).to_le_bytes();
        let mut fns = BTreeSet::new();
        let mut pos = 0usize;
        while let Some(rel_off) = memchr::memmem::find(&img[pos..text_end.min(img.len())], &add_b) {
            let j = pos + rel_off;
            if (j & 3) == 0 && j >= 16 && j + 8 <= text_end {
                let p_prev = rd_u32(img, j - 4);
                let bl = rd_u32(img, j + 4);
                if is_adrp(p_prev)
                    && (p_prev & 31) == 0
                    && adrp_page(p_prev, j - 4) == page
                    && (bl & 0xfc00_0000) == 0x9400_0000
                {
                    let p = rd_u32(img, j - 12);
                    let l = rd_u32(img, j - 8);
                    if is_adrp(p) && (p & 31) == 1 {
                        let f_opt = if (l & 0xffc0_03ff) == 0xf940_0021 {
                            let slot = (adrp_page(p, j - 12) + i64::from(((l >> 10) & 0xfff) * 8))
                                as usize;
                            rel.get(&slot).copied()
                        } else if (l & 0xffc0_03ff) == 0x9100_0021 {
                            Some((adrp_page(p, j - 12) + i64::from((l >> 10) & 0xfff)) as usize)
                        } else {
                            None
                        };
                        if let Some(f) = f_opt {
                            if f < text_end {
                                fns.insert(f);
                            }
                        }
                    }
                }
            }
            pos = j + 1;
        }
        if fns.len() == 1 {
            if let Some(f) = fns.into_iter().next() {
                out.insert(name.to_owned(), f);
            }
        }
    }
    out
}

fn follow_hops(img: &[u8], mut f: usize, text_end: usize, hops: usize) -> Option<usize> {
    for _ in 0..hops {
        if f + 4 > img.len() {
            return None;
        }
        let u = rd_u32(img, f);
        if (u & 0xfc00_0000) != 0x1400_0000 {
            break;
        }
        let t = branch_tgt(u, f);
        if t < 0 || (t as usize) >= text_end {
            return None;
        }
        f = t as usize;
    }
    Some(f)
}

fn target_fps(img: &[u8], f: usize, text_end: usize) -> Option<usize> {
    let f = follow_hops(img, f, text_end, 2)?;
    let mut pages: HashMap<u32, i64> = HashMap::new();
    for i in 0..8 {
        let a = f + 4 * i;
        if a + 4 > img.len() {
            return None;
        }
        let u = rd_u32(img, a);
        if is_adrp(u) {
            pages.insert(u & 31, adrp_page(u, a));
            continue;
        }
        if (u & 0xffc0_0000) == 0xb900_0000 && (u & 31) == 0 {
            let n = (u >> 5) & 31;
            return pages
                .get(&n)
                .map(|&p| (p + i64::from(((u >> 10) & 0xfff) * 4)) as usize);
        }
        if u == RET {
            return None;
        }
    }
    None
}

fn context_global(img: &[u8], mut f: usize, text_end: usize) -> Option<usize> {
    let framed = f + 24 <= text_end
        && rd_u32(img, f) == 0xa9bf_7bfd
        && rd_u32(img, f + 4) == 0x9100_03fd
        && rd_u32(img, f + 16) == 0xa8c1_7bfd
        && rd_u32(img, f + 20) == RET;
    let lr_only = !framed
        && f + 20 <= text_end
        && rd_u32(img, f) == 0xf81f_0ffe
        && rd_u32(img, f + 12) == 0xf841_07fe
        && rd_u32(img, f + 16) == RET;
    if framed {
        f += 8;
    } else if lr_only {
        f += 4;
    }
    if f + 8 > text_end {
        return None;
    }
    let u = rd_u32(img, f);
    if (u & 0xffe0_001f) != 0x5280_0000 {
        return None;
    }
    let v = rd_u32(img, f + 4);
    let want = if framed || lr_only {
        0x9400_0000
    } else {
        0x1400_0000
    };
    if (v & 0xfc00_0000) != want {
        return None;
    }
    let h_i = branch_tgt(v, f + 4);
    if h_i < 0 || (h_i as usize) + 16 > text_end {
        return None;
    }
    let h = h_i as usize;
    let a = rd_u32(img, h);
    let b = rd_u32(img, h + 4);
    let c = rd_u32(img, h + 8);
    let d = rd_u32(img, h + 12);
    if !is_adrp(a) || (b & 0xffc0_0000) != 0x9100_0000 || ((b >> 5) & 31) != (a & 31) {
        return None;
    }
    let base = (adrp_page(a, h) + i64::from((b >> 10) & 0xfff)) as usize;
    let r = b & 31;
    let k = ((u >> 5) & 0xffff) as usize;
    if (c & 0xffe0_fc00) == 0xf860_d800 && ((c >> 5) & 31) == r && ((c >> 16) & 31) == 0 {
        return Some(base + 8 * k);
    }
    if (c & 0xffe0_fc00) == 0x8b20_cc00
        && ((c >> 16) & 31) == 0
        && (c & 31) == r
        && ((c >> 5) & 31) == r
        && (d & 0xffc0_03ff) == (0xf940_0000 | (r << 5))
    {
        return Some(base + (((d >> 10) & 0xfff) as usize) * 8 + 8 * k);
    }
    None
}

fn vsync_count(
    img: &[u8],
    f: usize,
    text_end: usize,
) -> Option<(usize, usize, usize, usize, usize)> {
    let f = follow_hops(img, f, text_end, 2)?;
    #[derive(Clone, Copy)]
    enum Reg {
        Page(i64),
        Q,
        Idx,
        Arr,
        Imm(usize),
        Lvl(usize),
    }
    let mut regs: HashMap<u32, Reg> = HashMap::new();
    let mut q: Option<usize> = None;
    let mut idx: Option<usize> = None;
    let mut arr: Option<usize> = None;
    for i in 0..24 {
        let a = f + 4 * i;
        if a + 4 > img.len() {
            return None;
        }
        let u = rd_u32(img, a);
        let d = u & 31;
        let n = (u >> 5) & 31;
        let m = (u >> 16) & 31;
        if u == RET {
            return None;
        }
        if is_adrp(u) {
            regs.insert(d, Reg::Page(adrp_page(u, a)));
        } else if (u & 0xfc00_0000) == 0x9400_0000 {
            let t = branch_tgt(u, a);
            if t < 0 || (t as usize) + 8 >= text_end {
                return None;
            }
            q = context_global(img, t as usize, text_end);
            q?;
            regs.clear();
            regs.insert(0, Reg::Q);
        } else if (u & 0xffc0_0000) == 0xf940_0000 {
            let imm = (((u >> 10) & 0xfff) * 8) as usize;
            match regs.get(&n).copied() {
                Some(Reg::Page(p)) if q.is_none() => {
                    q = Some((p + imm as i64) as usize);
                    regs.insert(d, Reg::Q);
                }
                Some(Reg::Q) => {
                    arr = Some(imm);
                    regs.insert(d, Reg::Arr);
                }
                _ => {
                    regs.remove(&d);
                }
            }
        } else if (u & 0xffc0_0000) == 0xb980_0000 {
            if matches!(regs.get(&n), Some(Reg::Q)) {
                idx = Some((((u >> 10) & 0xfff) * 4) as usize);
                regs.insert(d, Reg::Idx);
            } else {
                regs.remove(&d);
            }
        } else if (u & 0x7fe0_0000) == 0x5280_0000 {
            regs.insert(d, Reg::Imm(((u >> 5) & 0xffff) as usize));
        } else if (u & 0xffe0_0000) == 0x8b00_0000 && ((u >> 22) & 3) == 0 {
            if matches!(regs.get(&n), Some(Reg::Arr)) && matches!(regs.get(&m), Some(Reg::Idx)) {
                regs.insert(d, Reg::Lvl(1usize << ((u >> 10) & 63)));
            } else {
                regs.remove(&d);
            }
        } else if matches!(u & 0xffe0_8000, 0x9b00_0000 | 0x9b20_0000) {
            let ra = regs.get(&((u >> 10) & 31)).copied();
            if let (Some(Reg::Idx), Some(Reg::Imm(sz)), Some(Reg::Arr)) =
                (regs.get(&n).copied(), regs.get(&m).copied(), ra)
            {
                regs.insert(d, Reg::Lvl(sz));
            } else {
                regs.remove(&d);
            }
        } else if (u & 0xffc0_0000) == 0xb940_0000 {
            if let (Some(Reg::Lvl(sz)), 0, Some(qv), Some(iv), Some(av)) =
                (regs.get(&n).copied(), d, q, idx, arr)
            {
                return Some((qv, iv, av, sz, (((u >> 10) & 0xfff) * 4) as usize));
            }
            return None;
        } else if (u & 0x0a00_0000) != 0x0800_0000 || ((u >> 22) & 1) != 0 {
            regs.remove(&d);
        }
    }
    None
}

fn adrp_add_addr(page: u32, add: u32, at: usize, reg: u32) -> Option<usize> {
    if (page & 0x9f00_001f) != (0x9000_0000 | reg)
        || (add & 0xffc0_03ff) != (0x9100_0000 | (reg << 5) | reg)
    {
        return None;
    }
    Some((adrp_page(page, at) + i64::from((add >> 10) & 0xfff)) as usize)
}

fn words_bytes(ws: &[u32]) -> Vec<u8> {
    let mut b = Vec::with_capacity(ws.len() * 4);
    for &w in ws {
        b.extend_from_slice(&w.to_le_bytes());
    }
    b
}

fn nvn_wait_reads(img: &[u8], wait: usize, text_end: usize, period: usize) -> Option<bool> {
    if wait == 0 || wait >= text_end || (wait & 3) != 0 {
        return None;
    }
    let pat = words_bytes(&[0xbd40_02c0, 0x1e22_c000, 0xc8df_fea8, 0x9e67_0101]);
    let cmp = words_bytes(&[0x1e62_3821, 0x1e69_0800, 0x1e60_2020]);
    let hi = (wait + 0x140).min(text_end);
    let rel = memchr::memmem::find(&img[wait..hi], &pat)?;
    let at = wait + rel;
    if at < wait + 48 || (at & 3) != 0 || at + 32 > text_end {
        return None;
    }
    let p = |i: usize| rd_u32(img, at - 48 + 4 * i);
    let consumed_load = rd_u32(img, at + 16);
    if !(adrp_add_addr(p(1), p(2), at - 44, 22) == Some(period)
        && adrp_add_addr(p(4), p(5), at - 32, 21).is_some()
        && adrp_add_addr(p(9), p(10), at - 12, 19).is_some()
        && (p(8) & 0x9f00_001f) == 0x9000_0014
        && (p(0), p(3), p(6), p(7), p(11))
            == (
                0xb202_e7e8,
                0xf299_99a8,
                0xf2e7_fd88,
                0x9e67_0109,
                0x1400_000c,
            )
        && (consumed_load & 0xffc0_03ff) == 0xfd40_0282
        && &img[at + 20..at + 32] == cmp.as_slice())
    {
        return None;
    }
    if at + 88 <= text_end {
        let consumed_imm = consumed_load & 0x003f_fc00;
        let t = |i: usize| rd_u32(img, at + 32 + 4 * i);
        let fresh = [
            0xc8df_fea8,
            0xfd40_0281 | consumed_imm,
            0x9e67_0100,
            0x1e60_2020,
            0x54ff_fe24,
            0xc8df_fea8,
            0xf240_f91f,
            0x54ff_fee1,
            0x17ff_ffed,
        ];
        let matches_fresh = (0..9).all(|i| t(3 + i) == fresh[i]);
        if t(0) == 0x5400_0185
            && t(1) == 0xaa13_03e0
            && (t(2) & 0xfc00_0000) == 0x9400_0000
            && matches_fresh
        {
            let saved = t(12) & 31;
            let write_consumed = if t(13) == 0x1e69_3900 && at + 92 <= text_end {
                rd_u32(img, at + 88)
            } else {
                t(13)
            };
            if !matches!(saved, 20 | 21 | 31)
                && t(12) == (0xc8df_fea0 | saved)
                && write_consumed == (0xf900_0280 | consumed_imm | saved)
            {
                return Some(true);
            }
        }
    }
    Some(false)
}

fn nvn_adjacent_wait_reads(img: &[u8], wait: usize, text_end: usize, period: usize) -> bool {
    let cmp_pat = words_bytes(&[0x1e62_3821, 0x1e6a_0800, 0x1e60_2020, 0x5400_0185]);
    let mut pos = wait + 60;
    let hi = (wait + 0x140).min(text_end);
    while pos < hi {
        let Some(rel) = memchr::memmem::find(&img[pos..hi], &cmp_pat) else {
            break;
        };
        let match_at = pos + rel;
        pos = match_at + 1;
        if match_at < 20 {
            continue;
        }
        let at = match_at - 20;
        if (at & 3) != 0 || at + 92 > text_end {
            continue;
        }
        let load = rd_u32(img, at);
        let convert = rd_u32(img, at + 4);
        let current = rd_u32(img, at + 8);
        let to_float = rd_u32(img, at + 12);
        let consumed = rd_u32(img, at + 16);
        let period_reg = (load >> 5) & 31;
        let stamp_reg = (current >> 5) & 31;
        if !((20..=28).contains(&stamp_reg)
            && (20..=28).contains(&period_reg)
            && stamp_reg != period_reg)
        {
            continue;
        }
        let stamp_base = stamp_reg << 5;
        let read_current = 0xc8df_fc08 | stamp_base;
        if (load & 0xffc0_001f) != 0xbd40_0000
            || (convert, current, to_float, consumed)
                != (
                    0x1e22_c000,
                    read_current,
                    0x9e67_0101,
                    0xfd40_0802 | stamp_base,
                )
        {
            continue;
        }
        let padding = if rd_u32(img, at - 4) == 0xd503_201f {
            4
        } else {
            0
        };
        if at < 40 + padding {
            continue;
        }
        let prefix = at - 40 - padding;
        if prefix < wait {
            continue;
        }
        let w = |i: usize| rd_u32(img, prefix + 4 * i);
        if (w(0), w(3), w(7), w(8)) != (0xb202_e7e8, 0xf299_99a8, 0xf2e7_fd88, 0x9e67_010a)
            || (w(9) & 0xfc00_0000) != 0x1400_0000
            || branch_tgt(w(9), prefix + 36) != (at + 44) as i64
            || adrp_add_addr(w(1), w(2), prefix + 4, stamp_reg).is_none()
            || adrp_add_addr(w(5), w(6), prefix + 20, 19).is_none()
            || (w(4) & 0x9f00_001f) != (0x9000_0000 | period_reg)
            || (adrp_page(w(4), prefix + 16) + i64::from(((load >> 10) & 0xfff) * 4)) as usize
                != period
        {
            continue;
        }
        let l = |i: usize| rd_u32(img, at + 36 + 4 * i);
        let fresh = [
            read_current,
            0xfd40_0801 | stamp_base,
            0x9e67_0100,
            0x1e60_2020,
            0x54ff_fe24,
            read_current,
            0xf240_f91f,
            0x54ff_fee1,
            0x17ff_ffed,
        ];
        if l(0) != 0xaa13_03e0
            || (l(1) & 0xfc00_0000) != 0x9400_0000
            || !(0..9).all(|i| l(2 + i) == fresh[i])
        {
            continue;
        }
        let saved = l(11) & 31;
        let write_consumed = if l(12) == 0x1e69_3900 { l(13) } else { l(12) };
        if saved != stamp_reg
            && saved != 31
            && l(11) == (0xc8df_fc00 | stamp_base | saved)
            && write_consumed == (0xf900_0800 | stamp_base | saved)
        {
            return true;
        }
    }
    false
}

fn nvn_setters(
    img: &[u8],
    rel: &BTreeMap<usize, usize>,
    text_end: usize,
) -> Vec<(usize, Option<usize>, Option<usize>)> {
    let mut out = Vec::new();
    let pat1 = words_bytes(&[0x1e22_0020, 0x52a8_4e09, 0x1e27_0121, 0xb900_0101]);
    let mut pos = 28usize;
    while pos < text_end {
        let Some(r) = memchr::memmem::find(&img[pos..text_end], &pat1) else {
            break;
        };
        let at = pos + r - 28;
        pos = pos + r + 1;
        if (at & 3) != 0 || at + 60 > text_end {
            continue;
        }
        let w = |i: usize| rd_u32(img, at + 4 * i);
        if (w(0) & 0x9f00_001f) != 0x9000_0008
            || (w(2) & 0xffc0_03ff) != 0xf940_0108
            || (w(1), w(3), w(4), w(5), w(6))
                != (
                    0x7100_043f,
                    0x1a9f_8421,
                    0xb940_0109,
                    0x6b01_013f,
                    0x5400_01a0,
                )
            || (w(13), w(14)) != (0x1e21_1800, 0xbd00_0100)
        {
            continue;
        }
        let slot = (adrp_page(w(0), at) + i64::from(((w(2) >> 10) & 0xfff) * 8)) as usize;
        let count = rel.get(&slot).copied();
        let period = adrp_add_addr(w(11), w(12), at + 44, 8);
        out.push((at, count, period));
    }
    let pat2 = words_bytes(&[0x1e22_0020, 0x52a8_4e08, 0x1e27_0101]);
    let mut pos = 28usize;
    while pos < text_end {
        let Some(r) = memchr::memmem::find(&img[pos..text_end], &pat2) else {
            break;
        };
        let at = pos + r - 28;
        pos = pos + r + 1;
        if (at & 3) != 0 || at + 84 > text_end {
            continue;
        }
        let w = |i: usize| rd_u32(img, at + 4 * i);
        if (w(0) & 0x9f00_001f) != 0x9000_0008
            || (w(2) & 0xffc0_03ff) != 0xb940_0108
            || (w(1), w(3), w(4), w(5), w(6))
                != (0x7100_043f, 0x1a9f_8421, 0x6b01_011f, 0x5400_0041, RET)
            || (w(10) & 0x9f00_001f) != 0x9000_0008
            || (w(11) & 0x9f00_001f) != 0x9000_0009
            || (w(12) & 0xffc0_03ff) != 0xf940_0108
            || (w(15) & 0xffc0_03ff) != 0xf940_0120
            || (w(16), w(17), w(18), w(19), w(20))
                != (
                    0xb900_0141,
                    0x1e21_1800,
                    0xf940_0102,
                    0xbd00_0540,
                    0xd61f_0040,
                )
        {
            continue;
        }
        let count = (adrp_page(w(0), at) + i64::from(((w(2) >> 10) & 0xfff) * 4)) as usize;
        if adrp_add_addr(w(13), w(14), at + 52, 10) == Some(count) {
            out.push((at, Some(count), Some(count + 4)));
        }
    }
    out
}

fn nvn_vblank(
    img: &[u8],
    rel: &BTreeMap<usize, usize>,
    text_end: usize,
    ro_off: usize,
    data_off: usize,
) -> Option<(usize, usize, bool)> {
    let ro_hi = data_off.min(img.len());
    let ro_lo = ro_off.min(ro_hi);
    memchr::memmem::find(&img[ro_lo..ro_hi], b"GfxDeviceNvn.GPUEndFrameThread\0")?;
    let mut matches = BTreeSet::new();
    for (at, count_opt, period_opt) in nvn_setters(img, rel, text_end) {
        let (Some(count), Some(period)) = (count_opt, period_opt) else {
            continue;
        };
        if count == period
            || (count & 3) != 0
            || (period & 3) != 0
            || count < data_off
            || period < data_off
            || count + 4 > img.len()
            || period + 4 > img.len()
        {
            continue;
        }
        for (&slot, &fn_off) in rel {
            if fn_off != at || slot < data_off + 0x58 || (slot & 7) != 0 {
                continue;
            }
            let wait = rel.get(&(slot - 0x58)).copied().unwrap_or(0);
            if wait > 0 && wait < text_end && (wait & 3) == 0 {
                if nvn_adjacent_wait_reads(img, wait, text_end, period) {
                    matches.insert((count, period, true));
                } else if let Some(single) = nvn_wait_reads(img, wait, text_end, period) {
                    matches.insert((count, period, single));
                }
            }
        }
    }
    if matches.len() == 1 {
        matches.into_iter().next()
    } else {
        None
    }
}

/// Discovered Unity frame-rate globals (`unity_fps.find`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnityFps {
    pub target: Option<usize>,
    pub qs: Option<(usize, usize, usize, usize, usize)>,
    pub nvn: Option<(usize, usize)>,
    pub nvn_single_vblank: bool,
}

impl UnityFps {
    pub fn is_empty(&self) -> bool {
        self.target.is_none() && self.qs.is_none() && self.nvn.is_none()
    }
}

/// Port of `unity_fps.find(img, text_end, ro_off, data_off)`.
pub fn find_fps(img: &[u8], text_end: usize, ro_off: usize, data_off: usize) -> (UnityFps, String) {
    let rel: BTreeMap<usize, usize> = loader_census::got_values(img)
        .into_iter()
        .map(|(k, v)| (k as usize, v as usize))
        .collect();
    let mut calls = icall_table(img, &rel, ro_off, data_off);
    if calls.is_empty() {
        calls = icall_offset_table(img, &rel, text_end, ro_off, data_off, &[TFR, VSYNC]);
    }
    if calls.is_empty() {
        calls = icall_code(img, &rel, text_end, ro_off, data_off, &[TFR, VSYNC]);
    }
    let mut out = UnityFps::default();
    let mut why = Vec::new();
    if let Some(&tfr_fn) = calls.get(TFR) {
        if let Some(g) = target_fps(img, tfr_fn, text_end) {
            if g >= data_off {
                out.target = Some(g);
                why.push(format!("targetFrameRate at {g:#x}"));
            } else {
                why.push(format!(
                    "[RED] targetFrameRate setter at {tfr_fn:#x} not read"
                ));
            }
        } else {
            why.push(format!(
                "[RED] targetFrameRate setter at {tfr_fn:#x} not read"
            ));
        }
    }
    if let Some(&vs_fn) = calls.get(VSYNC) {
        if let Some(v) = vsync_count(img, vs_fn, text_end) {
            if v.0 >= data_off {
                out.qs = Some(v);
                why.push(format!(
                    "vSyncCount at [[{:#x}]+{:#x}] + [[{:#x}]+{:#x}] * {:#x} + {:#x}",
                    v.0, v.2, v.0, v.1, v.3, v.4
                ));
            } else {
                why.push(format!("[RED] vSyncCount getter at {vs_fn:#x} not read"));
            }
        } else {
            why.push(format!("[RED] vSyncCount getter at {vs_fn:#x} not read"));
        }
    }
    if let Some((count, period, single)) = nvn_vblank(img, &rel, text_end, ro_off, data_off) {
        out.nvn = Some((count, period));
        out.nvn_single_vblank = single;
        let tail = if single {
            " with a fresh-stamp wait"
        } else {
            ""
        };
        why.push(format!(
            "NVN vblank interval at {count:#x}, period at {period:#x}{tail}"
        ));
    }
    let msg = if !calls.is_empty() {
        format!("Unity internal calls ({}): {}", calls.len(), why.join(", "))
    } else if !why.is_empty() {
        format!("Unity {}", why[0])
    } else {
        "no Unity internal-call table".to_owned()
    };
    (out, msg)
}

/// Port of `unity_bucket.find(img, text_end, ro_off, data_off)`.
pub fn find_bucket_cut(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
) -> (Option<(usize, String, String, String)>, String) {
    const CAP: u64 = 256 << 20;
    let ro_hi = data_off.min(img.len());
    let ro_lo = ro_off.min(ro_hi);
    let Some(rel) = memchr::memmem::find(&img[ro_lo..ro_hi], b"\0ALLOC_BUCKET\0") else {
        return (None, "no ALLOC_BUCKET".to_owned());
    };
    let s = ro_lo + rel + 1;
    let lo = (s & 0xfff) as u32;
    let page = (s & !0xfff) as i64;
    let pat = [((lo >> 6) & 0x3f) as u8, 0x91u8];
    let mut refs = Vec::new();
    let mut pos = 2usize;
    while pos < text_end.min(img.len()) {
        let Some(r) = memchr::memmem::find(&img[pos..text_end.min(img.len())], &pat) else {
            break;
        };
        let p_abs = pos + r;
        pos = p_abs + 1;
        if p_abs < 2 {
            continue;
        }
        let j = p_abs - 2;
        if (j & 3) == 0 && j + 4 <= text_end {
            if let Some((d, n, imm)) = add_imm(rd_u32(img, j)) {
                if imm == lo {
                    let mut i = j.saturating_sub(20);
                    while i < j {
                        let wi = rd_u32(img, i);
                        if is_adrp(wi) && (wi & 31) == n && adrp_page(wi, i) == page {
                            refs.push((j, d));
                            break;
                        }
                        i += 4;
                    }
                }
            }
        }
    }
    if refs.len() != 1 {
        return (
            None,
            format!("[RED] ALLOC_BUCKET: {} references, not one", refs.len()),
        );
    }
    let (j, d) = refs[0];
    if d != 1 {
        return (
            None,
            format!("[RED] ALLOC_BUCKET at {j:#x}: the name is not loaded into x1"),
        );
    }
    let mut last: HashMap<u32, (usize, Option<u64>)> = HashMap::new();
    let mut found_call = false;
    let hi = (j + 4 + 4 * 16).min(text_end);
    let mut t = j + 4;
    while t + 4 <= hi {
        let u = rd_u32(img, t);
        if (u & 0xfc00_0000) == 0x9400_0000 {
            found_call = true;
            break;
        }
        if (u & 0x7c00_0000) == 0x1400_0000
            || matches!(u & 0xffff_fc1f, 0xd63f_0000 | 0xd61f_0000)
            || u == RET
        {
            return (
                None,
                format!("[RED] ALLOC_BUCKET at {j:#x}: a branch before the constructor call"),
            );
        }
        let mz = if (u & 0xff80_0000) == 0x5280_0000 {
            Some((
                u & 31,
                u64::from((u >> 5) & 0xffff) << (16 * ((u >> 21) & 3)),
            ))
        } else {
            None
        };
        for r in [4u32, 5u32] {
            if cvar_writes(u, r) {
                if let Some((md_r, val)) = mz {
                    if md_r == r {
                        last.insert(r, (t, Some(val)));
                        continue;
                    }
                }
                last.insert(r, (t, None));
            }
        }
        t += 4;
    }
    if !found_call {
        return (
            None,
            format!("[RED] ALLOC_BUCKET at {j:#x}: no constructor call"),
        );
    }
    let (Some(&(_, Some(size))), Some(&(at, Some(blocks)))) = (last.get(&4), last.get(&5)) else {
        return (
            None,
            format!("ALLOC_BUCKET at {j:#x}: sizes set at run time, no cut"),
        );
    };
    if size == 0 || (size & (size - 1)) != 0 {
        return (
            None,
            format!("[RED] ALLOC_BUCKET at {j:#x}: block size {size:#x}"),
        );
    }
    let want = CAP / size - 1;
    if blocks <= want {
        return (
            None,
            format!("ALLOC_BUCKET: {blocks} blocks of {} MB, no cut", size >> 20),
        );
    }
    let old = rd_u32(img, at);
    let new = 0x5280_0005 | ((want as u32) << 5);
    let old_b = old.to_le_bytes();
    let new_b = new.to_le_bytes();
    let old_h = format!(
        "{:02x}{:02x}{:02x}{:02x}",
        old_b[0], old_b[1], old_b[2], old_b[3]
    );
    let new_h = format!(
        "{:02x}{:02x}{:02x}{:02x}",
        new_b[0], new_b[1], new_b[2], new_b[3]
    );
    let cut_why = format!(
        "Unity BucketAllocator ALLOC_BUCKET: at most {blocks} blocks of {} MB (a {} MB address region) \u{2192} {want} ({} MB) (unity_bucket.py)",
        size >> 20,
        ((blocks + 1) * size) >> 20,
        CAP >> 20
    );
    let msg = format!(
        "Unity ALLOC_BUCKET at {j:#x}: {blocks} \u{2192} {want} blocks of {} MB at {at:#x}",
        size >> 20
    );
    (Some((at, old_h, new_h, cut_why)), msg)
}
