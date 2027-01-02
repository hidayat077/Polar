//! Switch 2 RE Engine (`re_engine_region`) and Snowdrop (`snowdrop_pools`) detectors.

use std::collections::BTreeSet;

use crate::engine::ue::rd_u32;
use crate::match_ir::{is_pc_relative, MatchImage};

const ALLOC_REGION: &str = "_ZN2nn2os21AllocateAddressRegionEPmm";
const ALLOC_PAGES: &str = "_ZN2nn2os19AllocateMemoryPagesEmm";
const QUERY_MEM: &str = "_ZN2nn2os15QueryMemoryInfoEPNS0_10MemoryInfoE";

fn is_ret(w: u32) -> bool {
    matches!(w, 0xd65f_03c0 | 0xd65f_0bff | 0xd65f_0fff)
}

fn valid_gate_reg(r: u32) -> bool {
    r <= 28 && r != 18
}

/// Discovered RE Engine Switch 2 reservation/budget observation sites.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReEngineSites {
    pub va: (usize, u32),
    pub qmi_pre: (usize, u32),
    pub qmi_ret: (usize, u32),
}

fn signed_26(w: u32) -> i64 {
    let imm = (w & 0x03ff_ffff) as i64;
    if (imm & (1 << 25)) != 0 {
        imm - (1 << 26)
    } else {
        imm
    }
}

/// Port of `re_engine_region.locate(module)`.
pub fn locate_re_engine(module: &mut MatchImage<'_>) -> (Option<ReEngineSites>, String) {
    let ws: Vec<u32> = (0..(module.text_end / 4))
        .map(|i| rd_u32(module.image, i * 4))
        .collect();
    let alloc_callers = module.callers(ALLOC_REGION);
    let map_callers = module.callers(ALLOC_PAGES);
    let qmi_callers = module.callers(QUERY_MEM);
    if alloc_callers.is_empty() || map_callers.is_empty() {
        return (
            None,
            "no Switch 2 RE Engine virtual allocator imports".to_owned(),
        );
    }
    let starts: Vec<usize> = module.functions.keys().copied().collect();
    let fn_of = |addr: usize| -> Option<usize> {
        let i = starts.partition_point(|&s| s <= addr);
        if i > 0 {
            let s = starts[i - 1];
            if s <= addr && addr < module.functions[&s] {
                return Some(s);
            }
        }
        None
    };
    let find_direct_branches = |target: usize| -> Vec<(usize, bool)> {
        let mut hits = Vec::new();
        for (idx, &w) in ws.iter().enumerate() {
            if (w & 0x7c00_0000) == 0x1400_0000
                && (idx as i64 * 4 + signed_26(w) * 4) == target as i64
            {
                hits.push((idx * 4, (w >> 31) != 0));
            }
        }
        hits
    };

    let mut va_init_hits = Vec::new();
    for (&fn_off, sites) in &alloc_callers {
        if sites.len() != 2 {
            continue;
        }
        let Some(map_sites) = map_callers.get(&fn_off) else {
            continue;
        };
        let end = module.functions[&fn_off];
        let fws = &ws[(fn_off / 4)..(end / 4).min(ws.len())];
        let fn_w = fn_off / 4;
        let s1_abs = sites[0] / 4;
        let s2_abs = sites[1] / 4;
        let Some(ms1_abs) = map_sites
            .iter()
            .map(|&ms| ms / 4)
            .filter(|&m| m > s1_abs && m <= s1_abs + 6)
            .min()
        else {
            continue;
        };
        let (s1, s2, ms1) = (
            s1_abs.saturating_sub(fn_w),
            s2_abs.saturating_sub(fn_w),
            ms1_abs.saturating_sub(fn_w),
        );
        if s2 > fws.len() || ms1 >= s2 {
            continue;
        }
        let has_pre = fws[s1.saturating_sub(4)..s1].contains(&0x52a0_0c21);
        let has_mid = fws[(s1 + 1)..ms1].contains(&0x52a0_0c21);
        if !(has_pre && has_mid) {
            continue;
        }
        if !fws[(ms1 + 1)..s2].contains(&0x5280_5d02) {
            continue;
        }
        let al_regs: Vec<u32> = fws[s2.saturating_sub(8).max(ms1 + 1)..s2]
            .iter()
            .filter_map(|&w| {
                if (w & 0xffe0_ffff) == 0xaa00_03e1 {
                    Some((w >> 16) & 31)
                } else {
                    None
                }
            })
            .collect();
        let Some(&r_al) = al_regs.last() else {
            continue;
        };
        let and_hits: Vec<usize> = ((ms1 + 1)..s2)
            .filter(|&k| (fws[k] & 0xffff_fc1f) == (0x9270_bc00 | r_al))
            .collect();
        if and_hits.len() != 1 {
            continue;
        }
        let k_and = and_hits[0];
        let r_tmp = (fws[k_and] >> 5) & 31;
        let ffff_regs: BTreeSet<u32> = fws[(ms1 + 1)..k_and]
            .iter()
            .filter_map(|&w| {
                if (w & !0x1f) == 0x529f_ffe0 {
                    Some(w & 31)
                } else {
                    None
                }
            })
            .collect();
        let mut r_saved = None;
        for k in ((ms1 + 1)..k_and).rev() {
            let w = fws[k];
            if (w & 0xffe0_fc1f) == (0x8b00_0000 | r_tmp) {
                let rn = (w >> 5) & 31;
                let rm = (w >> 16) & 31;
                if ffff_regs.contains(&rm) && !ffff_regs.contains(&rn) {
                    r_saved = Some(rn);
                    break;
                }
                if ffff_regs.contains(&rn) && !ffff_regs.contains(&rm) {
                    r_saved = Some(rm);
                    break;
                }
            }
        }
        let Some(r_saved) = r_saved else {
            continue;
        };
        let arg_opt = fws[..s1].iter().find_map(|&w| {
            let src = (w >> 16) & 31;
            if (w & 0xffe0_ffff) == (0xaa00_03e0 | r_saved) && src <= 7 {
                Some(src)
            } else {
                None
            }
        });
        if let Some(arg) = arg_opt {
            va_init_hits.push((fn_off, arg));
        }
    }

    if va_init_hits.is_empty() {
        return (None, "no Switch 2 RE Engine virtual allocator".to_owned());
    }
    if va_init_hits.len() != 1 {
        return (
            None,
            format!(
                "[RED] expected 1 RE Engine 0x610000 virtual-allocator initializer, found {}",
                va_init_hits.len()
            ),
        );
    }

    let (mut cur_target, mut arg_reg) = va_init_hits[0];
    let mut va_site = None;
    let mut va_err = None;
    for _ in 0..4 {
        let callers = find_direct_branches(cur_target);
        if callers.len() != 1 {
            va_err = Some(format!(
                "expected 1 caller of RE Engine VA init {cur_target:#x}, found {}",
                callers.len()
            ));
            break;
        }
        let (csite, is_bl) = callers[0];
        if !is_bl && csite >= 4 {
            let prev_w = ws[(csite - 4) / 4];
            let src = (prev_w >> 16) & 31;
            if (prev_w & 0xffe0_ffe0) == 0xaa00_03e0 && (prev_w & 31) == arg_reg && src <= 7 {
                arg_reg = src;
                cur_target = csite - 4;
                continue;
            }
        }
        let Some(cfn) = fn_of(csite) else {
            va_err = Some(format!(
                "RE Engine VA caller at {csite:#x} is outside unwind functions"
            ));
            break;
        };
        let cend = module.functions[&cfn];
        let cfws = &ws[(cfn / 4)..(cend / 4).min(ws.len())];
        let ci = (csite - cfn) / 4;
        let win_lo = ci.saturating_sub(16);
        let mut found_next = false;
        for k in (win_lo..ci).rev() {
            let w = cfws[k];
            if is_pc_relative(w) || is_ret(w) {
                break;
            }
            if matches!(w & !0x1f, 0xd2c0_0100 | 0xb25d_03e0) && (w & 31) == arg_reg {
                va_site = Some((cfn + k * 4, arg_reg));
                break;
            }
            let src = (w >> 16) & 31;
            if (w & 0xffe0_ffe0) == 0xaa00_03e0 && (w & 31) == arg_reg && src <= 7 {
                arg_reg = src;
                cur_target = cfn;
                found_next = true;
                break;
            }
        }
        if va_site.is_some() {
            break;
        }
        if !found_next {
            va_err = Some(format!(
                "RE Engine VA caller {cfn:#x} does not load 32 GiB or forward x{arg_reg}"
            ));
            break;
        }
    }
    if va_site.is_none() && va_err.is_none() {
        va_err =
            Some("RE Engine 32 GiB virtual-allocator caller not found within 4 hops".to_owned());
    }

    let mut qmi_pre_hits = Vec::new();
    let mut qmi_ret_hits = Vec::new();
    for &fn_off in qmi_callers.keys() {
        let end = module.functions[&fn_off];
        let fws = &ws[(fn_off / 4)..(end / 4).min(ws.len())];
        for (k, &w) in fws.iter().enumerate() {
            if (w & 0xffff_fc00) != 0x926a_3000 {
                continue;
            }
            let r_dst = w & 31;
            let r_val = (w >> 5) & 31;
            let Some(j_csel) = (k.saturating_sub(4)..k).rev().find(|&j| {
                (fws[j] & 0xffe0_fc1f) == (0x9a80_3000 | r_val) && ((fws[j] >> 5) & 31) == r_val
            }) else {
                continue;
            };
            let r_cap = (fws[j_csel] >> 16) & 31;
            if !valid_gate_reg(r_cap) {
                continue;
            }
            let cmp_word = 0xeb00_001f | (r_val << 5) | (r_cap << 16);
            let Some(j_cmp) = (j_csel.saturating_sub(4)..j_csel)
                .rev()
                .find(|&j| fws[j] == cmp_word)
            else {
                continue;
            };
            let mut k16 = None;
            for j in (j_cmp.saturating_sub(16)..j_cmp).rev() {
                let u = fws[j];
                if is_pc_relative(u) || is_ret(u) {
                    break;
                }
                if matches!(u & !0x1f, 0xd2c0_0080 | 0xb25e_03e0) && (u & 31) == r_cap {
                    k16 = Some(j);
                    break;
                }
            }
            let Some(k16) = k16 else { continue };
            if r_dst == 0
                && fws[(k + 1)..(k + 4).min(fws.len())]
                    .iter()
                    .any(|&u| matches!(u, 0xd65f_03c0 | 0xd65f_0fff))
            {
                qmi_ret_hits.push((fn_off + k16 * 4, r_cap));
            } else if fws[(k + 1)..(k + 3).min(fws.len())].iter().any(|&u| {
                (u & 0xffc0_001f) == (0xf900_0000 | r_dst)
                    || (u & 0xffc0_001f) == (0xa900_0000 | r_dst)
            }) && fws[k.saturating_sub(10)..(k + 6).min(fws.len())]
                .iter()
                .any(|&u| (u & !0x1f) == 0x52a2_0000)
            {
                qmi_pre_hits.push((fn_off + k16 * 4, r_cap));
            }
        }
    }

    if va_site.is_none() && qmi_pre_hits.is_empty() && qmi_ret_hits.is_empty() {
        return (
            None,
            "no Switch 2 RE Engine 32 GiB / 16 GiB layout".to_owned(),
        );
    }
    let Some((va_off, va_reg)) = va_site else {
        return (None, format!("[RED] {}", va_err.unwrap_or_default()));
    };
    if qmi_pre_hits.len() != 1 || qmi_ret_hits.len() != 1 {
        return (
            None,
            format!(
                "[RED] expected 1 RE Engine startup GPU budget and 1 GPU pool sizer, found {} and {}",
                qmi_pre_hits.len(),
                qmi_ret_hits.len()
            ),
        );
    }
    let (pre_off, pre_reg) = qmi_pre_hits[0];
    let (ret_off, ret_reg) = qmi_ret_hits[0];
    if va_off == pre_off
        || va_off == ret_off
        || pre_off == ret_off
        || !valid_gate_reg(va_reg)
        || !valid_gate_reg(pre_reg)
        || !valid_gate_reg(ret_reg)
    {
        return (
            None,
            format!(
                "[RED] RE Engine Switch 2 sites invalid: VA {va_off:#x} (x{va_reg}), QMI pre {pre_off:#x} (x{pre_reg}), QMI ret {ret_off:#x} (x{ret_reg})"
            ),
        );
    }
    let msg = format!(
        "RE Engine Switch 2 allocator: VA 32 GiB at {va_off:#x} (x{va_reg}), GPU budget 16 GiB at {pre_off:#x} (x{pre_reg}) and {ret_off:#x} (x{ret_reg})"
    );
    (
        Some(ReEngineSites {
            va: (va_off, va_reg),
            qmi_pre: (pre_off, pre_reg),
            qmi_ret: (ret_off, ret_reg),
        }),
        msg,
    )
}

/// Port of `re_engine_region.find(img, text_end)`.
pub fn find_re_engine(img: &[u8], text_end: usize) -> (Option<ReEngineSites>, String) {
    match MatchImage::new(img, text_end) {
        Ok(mut m) => locate_re_engine(&mut m),
        Err(e) => (None, e.0),
    }
}

/// Discovered Snowdrop three-pool allocator sites (`snowdrop_pools.find`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnowdropSites {
    pub sizes: usize,
    pub end: usize,
    pub total: usize,
    pub pages: usize,
    pub field: usize,
    pub xs: u32,
    pub xb: u32,
}

const G4: u64 = 0x1_0000_0000;
const G12: u64 = 0x3_0000_0000;
const W5_64K: [u32; 2] = [0x52a0_0025, 0x3210_03e5];
const SD_WINDOW: usize = 48;

fn sd_load_imm(w: u32) -> Option<(u32, u64)> {
    if (w & 0xffe0_0000) == 0xd2c0_0000 {
        return Some((w & 31, u64::from((w >> 5) & 0xffff) << 32));
    }
    if (w & 0xffc0_03e0) == 0xb240_03e0 {
        let immr = (w >> 16) & 63;
        let imms = (w >> 10) & 63;
        let v = if imms < 63 {
            (1u64 << (imms + 1)) - 1
        } else {
            u64::MAX
        };
        return Some((w & 31, v.rotate_right(immr)));
    }
    None
}

fn sd_loaded(w: u32, value: u64) -> bool {
    sd_load_imm(w).is_some_and(|(_, v)| v == value)
}

fn sd_str_fields(w: u32, rt: u32) -> Option<(u32, [i32; 2], usize)> {
    if (w & 0xffc0_0000) == 0xf900_0000 && (w & 31) == rt {
        return Some(((w >> 5) & 31, [(((w >> 10) & 0xfff) * 8) as i32, 0], 1));
    }
    if (w & 0xffc0_0000) == 0xa900_0000 && (w & 31) == rt && ((w >> 10) & 31) == rt {
        let imm = ((w >> 15) & 0x7f) as i32;
        let o = (if (imm & 0x40) != 0 { imm - 0x80 } else { imm }) * 8;
        return Some(((w >> 5) & 31, [o, o + 8], 2));
    }
    None
}

fn sd_stores_pair_at(w: u32, rn: u32, off: i32) -> bool {
    if (w & 0xffc0_0000) != 0xa900_0000 || ((w >> 5) & 31) != rn {
        return false;
    }
    let imm = ((w >> 15) & 0x7f) as i32;
    (if (imm & 0x40) != 0 { imm - 0x80 } else { imm }) * 8 == off
}

fn sd_check(
    img: &[u8],
    n_words: usize,
    a: usize,
    k: usize,
) -> std::result::Result<SnowdropSites, String> {
    let w = |i: usize| rd_u32(img, i * 4);
    let calls: Vec<usize> = (a..(k + 8).min(n_words))
        .filter(|&j| (w(j) & 0xfc00_0000) == 0x9400_0000)
        .collect();
    if calls.len() < 4 || !(calls[2] < k && k < calls[3]) {
        return Err("not four calls with the page count before the last".to_owned());
    }
    let (b0, b1, b2, b3) = (calls[0], calls[1], calls[2], calls[3]);
    let xa = w(a) & 31;
    let g12: Vec<usize> = (b1..b2).filter(|&j| sd_loaded(w(j), G12)).collect();
    if g12.len() != 2 || (w(g12[1]) & 31) != 0 {
        return Err("the second reservation is not 12 GB from x0".to_owned());
    }
    let xb = w(g12[0]) & 31;
    if !(19..=28).contains(&xb) {
        return Err("the 12 GB end is not in a saved register".to_owned());
    }
    let movs: Vec<u32> = (a.saturating_sub(8)..b0)
        .filter_map(|j| {
            let u = w(j);
            if (u & 0xffff_ffe0) == 0xaa00_03e0 && (19..=28).contains(&(u & 31)) {
                Some(u & 31)
            } else {
                None
            }
        })
        .collect();
    if movs.len() != 1 {
        return Err(format!(
            "{} moves of the object to a saved register",
            movs.len()
        ));
    }
    let xs = movs[0];
    let mut fields = BTreeSet::new();
    for j in (a + 1)..b0 {
        if let Some((rn, offs, cnt)) = sd_str_fields(w(j), xa) {
            if rn == 0 || rn == xs {
                for &o in &offs[..cnt] {
                    fields.insert(o);
                }
            }
        }
    }
    let f = fields.iter().next().copied().unwrap_or(0);
    let want: BTreeSet<i32> = [f, f + 8, f + 0x10].into_iter().collect();
    if fields != want || !(0..0x8000).contains(&f) || (f & 7) != 0 {
        let l = fields
            .iter()
            .map(|x| format!("{x:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("the 4 GB goes to fields [{l}]"));
    }
    let t1 = b1 as i64 * 4 + signed_26(w(b1)) * 4;
    let t2 = b2 as i64 * 4 + signed_26(w(b2)) * 4;
    if t1 != t2 {
        return Err("the two reservations call different functions".to_owned());
    }
    if !(b1..b2).any(|j| sd_stores_pair_at(w(j), xs, f + 0x28)) {
        return Err("the metadata's base does not go beside the fields".to_owned());
    }
    if !(b2..b3).any(|j| sd_stores_pair_at(w(j), xs, f + 0x18)) {
        return Err("the region's base does not go beside the fields".to_owned());
    }
    if !(b2..b3).any(|j| (w(j) & 0xffe0_fc00) == 0x8b00_0000 && ((w(j) >> 16) & 31) == xb) {
        return Err("the region's end is not an add of the 12 GB register".to_owned());
    }
    Ok(SnowdropSites {
        sizes: a * 4,
        end: g12[0] * 4,
        total: g12[1] * 4,
        pages: k * 4,
        field: f as usize,
        xs,
        xb,
    })
}

/// Port of `snowdrop_pools.find(img, text_end)`.
pub fn find_snowdrop_pools(img: &[u8], text_end: usize) -> (Option<SnowdropSites>, String) {
    let n_words = text_end / 4;
    let mut cands = Vec::new();
    for pat in W5_64K {
        let needle = pat.to_le_bytes();
        let mut pos = 0usize;
        while pos < text_end.min(img.len()) {
            let Some(r) = memchr::memmem::find(&img[pos..text_end.min(img.len())], &needle) else {
                break;
            };
            let at = pos + r;
            pos = at + 1;
            if (at & 3) != 0 {
                continue;
            }
            let k = at / 4;
            let lo = k.saturating_sub(SD_WINDOW);
            for a in (lo..k).rev() {
                if sd_loaded(rd_u32(img, a * 4), G4) {
                    let g12_cnt = (a..k)
                        .filter(|&j| sd_loaded(rd_u32(img, j * 4), G12))
                        .count();
                    if g12_cnt >= 2 {
                        cands.push((a, k));
                    }
                    break;
                }
            }
        }
    }
    if cands.is_empty() {
        return (None, "no Snowdrop three-pool allocator".to_owned());
    }
    let mut good = Vec::new();
    let mut bad = Vec::new();
    for (a, k) in cands {
        match sd_check(img, n_words, a, k) {
            Ok(s) => good.push(s),
            Err(w) => bad.push((a * 4, w)),
        }
    }
    if good.len() > 1 {
        let l = good
            .iter()
            .map(|s| format!("{:#x}", s.sizes))
            .collect::<Vec<_>>()
            .join(", ");
        return (
            None,
            format!("[RED] {} Snowdrop three-pool allocators: {l}", good.len()),
        );
    }
    let Some(g) = good.into_iter().next() else {
        let l = bad
            .iter()
            .map(|(o, w)| format!("{o:#x}: {w}"))
            .collect::<Vec<_>>()
            .join("; ");
        return (
            None,
            format!("[RED] Snowdrop three-pool allocator shape, but {l}"),
        );
    };
    let msg = format!(
        "Snowdrop three-pool allocator at {:#x}, size fields at +{:#x} (x{}, end x{})",
        g.sizes, g.field, g.xs, g.xb
    );
    (Some(g), msg)
}
