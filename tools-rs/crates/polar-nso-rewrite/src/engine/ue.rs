//! Unreal Engine 4/5 structural detectors (`ue_cvar`, `ue_fixed_rate`, `ue_region`,
//! `ue_ring`, and `ue_malloc` ports).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use polar_core::nso_syms;

use crate::capstone::{Arm64Disasm, Arm64OpKind};
use crate::loader_census;

/// All console variable names recognized by `dm/tools/ue_cvar.py`.
pub const UE_CVAR_NAMES: &[&str] = &[
    "t.MaxFPS",
    "rhi.SyncInterval",
    "nvn.SyncInterval",
    "r.Streaming.PoolSize",
    "Project.FrameRateLimit",
    "r.ScreenPercentage",
    "r.DynamicRes.OperationMode",
    "r.DynamicRes.MinScreenPercentage",
    "r.DynamicRes.MaxScreenPercentage",
    "r.ShadowQuality",
    "r.Shadow.MaxResolution",
    "r.Shadow.CSM.MaxCascades",
    "r.Shadow.DistanceScale",
    "r.AmbientOcclusionLevels",
    "r.BloomQuality",
    "r.DepthOfFieldQuality",
    "r.MotionBlurQuality",
    "r.AntiAliasingMethod",
    "r.Fog",
    "r.ViewDistanceScale",
    "foliage.LODDistanceScale",
    "r.StaticMeshLODDistanceScale",
    "r.SecondaryScreenPercentage.GameViewport",
    "r.Upscale.Quality",
    "r.PostProcessAAQuality",
    "r.LensFlareQuality",
    "r.FastBlurThreshold",
    "r.EyeAdaptationQuality",
    "r.SceneColorFringeQuality",
    "r.Tonemapper.Quality",
    "r.TonemapperGamma",
    "r.Tonemapper.GrainQuantization",
    "r.AmbientOcclusionRadiusScale",
    "r.SSR.Quality",
    "r.SSS.Scale",
    "r.SSS.SampleSet",
    "r.SSS.Filter",
    "r.SeparateTranslucency",
    "r.RefractionQuality",
    "r.ReflectionEnvironment",
    "r.DoTiledReflections",
    "r.Water.SingleLayer.Reflection",
    "r.LightFunctionQuality",
    "r.ParticleLightQuality",
    "r.EmitterSpawnRateScale",
    "r.DetailMode",
    "r.MaxAnisotropy",
    "r.MipMapLODBias",
    "r.Streaming.MipBias",
    "r.Streaming.Boost",
    "r.Shadow.MaxCSMResolution",
    "r.Shadow.CSM.TransitionScale",
    "r.Shadow.FadeExponent",
    "r.Shadow.PreshadowExpand",
    "r.Shadow.Preshadows",
    "r.Shadow.SpotLightTransitionScale",
    "r.Shadow.SpotLightDepthBias",
    "r.Shadow.TexelsPerPixel",
    "r.Shadow.PerObject",
    "r.Shadow.PerObjectCastDistanceRadiusScale",
    "r.ParallelShadows",
    "r.ContactShadows",
    "r.CompileShadersForDevelopment",
    "r.UniformBufferPooling",
    "r.RayTracing",
    "r.AllowStaticLighting",
    "fx.Niagara.QualityLevel",
    "fx.NiagaraGlobalSpawnCountScale",
    "fx.MaxNiagaraGPUParticlesSpawnPerFrame",
    "fx.NiagaraAllowGPUParticles",
    "fx.NiagaraAllowComputeShaders",
];

const RET: u32 = 0xd65f_03c0;
const NOP: u32 = 0xd503_201f;

#[inline]
pub(crate) fn rd_u32(img: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([img[off], img[off + 1], img[off + 2], img[off + 3]])
}

#[inline]
pub(crate) fn rd_i32(img: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([img[off], img[off + 1], img[off + 2], img[off + 3]])
}

#[inline]
pub(crate) fn rd_u64(img: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        img[off],
        img[off + 1],
        img[off + 2],
        img[off + 3],
        img[off + 4],
        img[off + 5],
        img[off + 6],
        img[off + 7],
    ])
}

#[inline]
pub(crate) fn adrp_page(w: u32, pc: usize) -> i64 {
    let imm = (i64::from((w >> 5) & 0x7ffff) << 2) | i64::from((w >> 29) & 3);
    let imm = imm << 12;
    let simm = if (imm & (1i64 << 32)) != 0 {
        imm - (1i64 << 33)
    } else {
        imm
    };
    ((pc & !0xfff) as i64) + simm
}

#[inline]
pub(crate) fn is_adrp(w: u32) -> bool {
    (w & 0x9f00_0000) == 0x9000_0000
}

#[inline]
pub(crate) fn add_imm(w: u32) -> Option<(u32, u32, u32)> {
    if (w & 0xff80_0000) != 0x9100_0000 {
        return None;
    }
    let sh = 12 * ((w >> 22) & 1);
    Some((w & 31, (w >> 5) & 31, ((w >> 10) & 0xfff) << sh))
}

/// Conservative register-write test matching `ue_cvar.writes(u, r)`.
pub(crate) fn cvar_writes(u: u32, r: u32) -> bool {
    let d = u & 31;
    let n = (u >> 5) & 31;
    let t2 = (u >> 10) & 31;
    if (u & 0x7c00_0000) == 0x1400_0000 {
        return ((u >> 31) != 0) && r == 30;
    }
    if (u & 0x1c00_0000) == 0x1000_0000 {
        return d == r;
    }
    if (u & 0x0e00_0000) == 0x0a00_0000 {
        return d == r;
    }
    if (u & 0x0a00_0000) == 0x0800_0000 {
        if (u & 0x3f00_0000) == 0x0800_0000 {
            return r == d || r == t2 || r == ((u >> 16) & 31);
        }
        if (u & 0x3a00_0000) == 0x2800_0000 {
            let load_pair = ((u >> 22) & 1) != 0 && ((u >> 26) & 1) == 0 && (r == d || r == t2);
            let wb = matches!((u >> 23) & 3, 1 | 3) && r == n;
            return load_pair || wb;
        }
        if (u & 0x3b00_0000) == 0x1800_0000 {
            return d == r;
        }
        if (u & 0x3b00_0000) == 0x3800_0000 {
            if ((u >> 21) & 1) != 0 && ((u >> 10) & 3) == 0 {
                return d == r;
            }
            if ((u >> 21) & 1) == 0 && ((u >> 10) & 1) != 0 && r == n {
                return true;
            }
            return ((u >> 22) & 3) != 0 && d == r && ((u >> 26) & 1) == 0;
        }
        if (u & 0x3b00_0000) == 0x3900_0000 {
            return ((u >> 22) & 3) != 0 && d == r && ((u >> 26) & 1) == 0;
        }
        return false;
    }
    if (u & 0x0e00_0000) == 0x0e00_0000 {
        return (u & 0x5f20_fc00) == 0x1e20_0000 && d == r;
    }
    if (u & 0xfff0_0000) == 0xd530_0000 {
        return d == r;
    }
    false
}

fn branch_target(u: u32, s: usize) -> Option<i64> {
    let sx = |v: u32, bits: u32| -> i64 {
        let sign = 1u32 << (bits - 1);
        if (v & sign) != 0 {
            i64::from(v) - (1i64 << bits)
        } else {
            i64::from(v)
        }
    };
    if (u & 0x7c00_0000) == 0x1400_0000 {
        return Some(s as i64 + 4 * sx(u & 0x03ff_ffff, 26));
    }
    if (u & 0xff00_0010) == 0x5400_0000 || (u & 0x7e00_0000) == 0x3400_0000 {
        return Some(s as i64 + 4 * sx((u >> 5) & 0x7ffff, 19));
    }
    if (u & 0x7e00_0000) == 0x3600_0000 {
        return Some(s as i64 + 4 * sx((u >> 5) & 0x3fff, 14));
    }
    None
}

fn base_of(img: &[u8], text_end: usize, r: u32, t: usize) -> Option<i64> {
    let mut lo: Option<u32> = None;
    let floor = t.saturating_sub(4 * 4096);
    let mut s = t;
    let mut found_adrp = None;
    while s >= 4 && s - 4 >= floor {
        s -= 4;
        let u = rd_u32(img, s);
        if u == RET || (u & 0xffff_fc1f) == 0xd61f_0000 {
            return None;
        }
        if (u & 0xfc00_0000) == 0x1400_0000 {
            let target = branch_target(u, s)?;
            if !(target > s as i64 && target <= t as i64) {
                return None;
            }
        }
        if r < 19 && ((u & 0xfc00_0000) == 0x9400_0000 || (u & 0xffff_fc1f) == 0xd63f_0000) {
            return None;
        }
        if !cvar_writes(u, r) {
            continue;
        }
        if is_adrp(u) && (u & 31) == r {
            found_adrp = Some((s, u));
            break;
        }
        if lo.is_none() {
            if let Some((d, n, imm)) = add_imm(u) {
                if d == r && n == r {
                    lo = Some(imm);
                    continue;
                }
            }
        }
        return None;
    }
    let (s_adrp, u_adrp) = found_adrp?;
    let b_lo = s_adrp.saturating_sub(0x10_0000);
    let b_hi = (t + 0x10_0000).min(text_end);
    let mut b = b_lo;
    while b + 4 <= b_hi {
        if !(s_adrp <= b && b < t) {
            if let Some(x) = branch_target(rd_u32(img, b), b) {
                if x > s_adrp as i64 && x <= t as i64 {
                    return None;
                }
            }
        }
        b += 4;
    }
    Some(adrp_page(u_adrp, s_adrp) + i64::from(lo.unwrap_or(0)))
}

fn is_cvar_ctor(img: &[u8], text_end: usize, fn_off: Option<i64>) -> bool {
    let Some(f) = fn_off else { return false };
    if f < 0 || (f as usize) >= text_end || (f & 3) != 0 {
        return false;
    }
    let mut saved = BTreeSet::new();
    let mut blrs = 0usize;
    let end = ((f as usize) + 0x100).min(text_end);
    let mut p = f as usize;
    while p + 4 <= end {
        let u = rd_u32(img, p);
        if u == RET {
            break;
        }
        if (u & 0xffe0_ffe0) == 0xaa00_03e0 {
            let d = u & 31;
            let s = (u >> 16) & 31;
            if s == 0 && (19..=28).contains(&d) && blrs == 0 {
                saved.insert(d);
            }
        } else if (u & 0xffff_fc1f) == 0xd63f_0000 {
            blrs += 1;
        } else if blrs >= 2 && (u & 0xffff_fc1f) == 0xf900_0800 && saved.contains(&((u >> 5) & 31))
        {
            return true;
        }
        p += 4;
    }
    false
}

fn registered_at(img: &[u8], text_end: usize, j: usize, data_off: usize) -> Option<(usize, bool)> {
    let name_add = add_imm(rd_u32(img, j))?;
    if !matches!(name_add.0, 1 | 2) {
        return None;
    }
    let name_reg = name_add.0;
    let mut val: HashMap<u32, i64> = HashMap::new();
    let mut name = false;
    let mut registered = false;
    let mut ref_addr: Option<i64> = None;
    let mut stored: HashSet<(u32, u32)> = HashSet::new();
    let mut after = 0usize;
    let lo = j.saturating_sub(64);
    let hi = (j + 192).min(text_end);
    let mut t = lo;
    while t + 4 <= hi {
        let u = rd_u32(img, t);
        let call = (u & 0xfc00_0000) == 0x9400_0000 || (u & 0xffff_fc1f) == 0xd63f_0000;
        if t < j && (call || (u & 0xfc00_0000) == 0x1400_0000 || u == RET) {
            val.clear();
            t += 4;
            continue;
        }
        if call {
            if !registered {
                if !name {
                    return None;
                }
                if (u >> 26) == 0x25 {
                    if name_reg == 2 && !is_cvar_ctor(img, text_end, branch_target(u, t)) {
                        return None;
                    }
                    return val.get(&0).map(|&v| (v as usize, false));
                }
                if name_reg != 1 {
                    return None;
                }
                ref_addr = val.get(&2).copied();
                registered = true;
            } else {
                after += 1;
            }
            for r in 0..19 {
                val.remove(&r);
            }
            stored.retain(|&(n, _)| n >= 19);
            name = false;
            t += 4;
            continue;
        }
        if (u & 0xfc00_0000) == 0x1400_0000 || u == RET {
            break;
        }
        if registered && (u & 0xffc0_0000) == 0xf900_0000 {
            let n = (u >> 5) & 31;
            let k = ((u >> 10) & 0xfff) * 8;
            if (u & 31) == 0 && k == 0x10 {
                if let Some(&v) = val.get(&n) {
                    return Some((v as usize, false));
                }
            }
            if (u & 31) == 0
                && after > 0
                && !val.contains_key(&n)
                && k >= 0x10
                && stored.contains(&(n, k - 0x10))
            {
                let b = base_of(img, text_end, n, t)?;
                return Some(((b + i64::from(k) - 0x10) as usize, false));
            }
            stored.insert((n, k));
            t += 4;
            continue;
        }
        let a = add_imm(u);
        let d = u & 31;
        let mut v: Option<i64> = None;
        if is_adrp(u) {
            if registered && d == 1 {
                break;
            }
            v = Some(adrp_page(u, t));
        } else if let Some((ad, an, aimm)) = a {
            if let Some(&base) = val.get(&an) {
                v = Some(base + i64::from(aimm));
            } else if !registered && ad == 0 && (19..=28).contains(&an) {
                if let Some(b) = base_of(img, text_end, an, t) {
                    v = Some(b + i64::from(aimm));
                }
            }
        } else if (u & 0xffe0_ffe0) == 0xaa00_03e0 {
            v = val.get(&((u >> 16) & 31)).copied();
        } else if (u & 0x0a00_0000) == 0x0800_0000 {
            if ((u >> 22) & 1) == 0 {
                t += 4;
                continue;
            }
            if (u & 0x3a00_0000) == 0x2800_0000 {
                val.remove(&((u >> 10) & 31));
            }
        } else if (u & 0x1c00_0000) == 0x1400_0000 {
            t += 4;
            continue;
        }
        if d == name_reg {
            name = t == j;
        }
        match v {
            Some(vv) => {
                val.insert(d, vv);
            }
            None => {
                val.remove(&d);
            }
        }
        t += 4;
    }
    if registered && data_off != 0 {
        if let Some(ra) = ref_addr {
            if ra >= data_off as i64 {
                return Some((ra as usize, true));
            }
        }
    }
    None
}

fn encode_utf16le_nul(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2 + 2);
    for c in s.encode_utf16() {
        out.extend_from_slice(&c.to_le_bytes());
    }
    out.extend_from_slice(&[0, 0]);
    out
}

fn encode_utf32le_nul(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 4 + 4);
    for c in s.chars() {
        out.extend_from_slice(&(c as u32).to_le_bytes());
    }
    out.extend_from_slice(&[0, 0, 0, 0]);
    out
}

/// Discovered Unreal console variable: `(offset, is_ref)`.
pub type UeCvarEntry = (usize, bool);

/// Port of `ue_cvar.find_all(img, text_end, ro_off, data_off)`.
pub fn find_cvars_all(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
) -> (BTreeMap<String, UeCvarEntry>, Vec<String>) {
    let ro_hi = data_off.min(img.len());
    let ro_lo = ro_off.min(ro_hi);
    let ro = &img[ro_lo..ro_hi];

    // lo -> page -> list of name indices
    let mut by_lo: HashMap<u32, HashMap<i64, Vec<usize>>> = HashMap::new();
    let mut objs: Vec<BTreeSet<(usize, bool)>> = vec![BTreeSet::new(); UE_CVAR_NAMES.len()];
    for (ni, &name) in UE_CVAR_NAMES.iter().enumerate() {
        for (z, pat) in [
            (2usize, encode_utf16le_nul(name)),
            (4usize, encode_utf32le_nul(name)),
        ] {
            let mut pos = 0usize;
            while pos < ro.len() {
                let Some(rel) = memchr::memmem::find(&ro[pos..], &pat) else {
                    break;
                };
                let s = ro_lo + pos + rel;
                if s.is_multiple_of(z) {
                    by_lo
                        .entry((s & 0xfff) as u32)
                        .or_default()
                        .entry((s & !0xfff) as i64)
                        .or_default()
                        .push(ni);
                }
                pos = (s - ro_lo) + z;
            }
        }
    }

    if !by_lo.is_empty() {
        let mut j = 0usize;
        while j + 4 <= text_end.min(img.len()) {
            if img[j + 3] == 0x91 {
                let w = rd_u32(img, j);
                if (w & 0xff80_0000) == 0x9100_0000 {
                    let lo = (w >> 10) & 0xfff;
                    if let Some(pages) = by_lo.get(&lo) {
                        let rn = (w >> 5) & 31;
                        let mut checked = false;
                        let mut o: Option<(usize, bool)> = None;
                        let mut i = j.saturating_sub(20);
                        while i < j {
                            let wi = rd_u32(img, i);
                            if is_adrp(wi) && (wi & 31) == rn {
                                if let Some(names) = pages.get(&adrp_page(wi, i)) {
                                    if !checked {
                                        o = registered_at(img, text_end, j, data_off);
                                        checked = true;
                                    }
                                    if let Some(obj) = o {
                                        for &ni in names {
                                            objs[ni].insert(obj);
                                        }
                                    }
                                }
                            }
                            i += 4;
                        }
                    }
                }
            }
            j += 4;
        }
    }

    let mut found = BTreeMap::new();
    let mut why_red = Vec::new();
    let mut why_other = Vec::new();
    for (ni, &name) in UE_CVAR_NAMES.iter().enumerate() {
        let s_objs = &objs[ni];
        if s_objs.is_empty() {
            why_other.push(format!("{name}: not registered"));
        } else if s_objs.len() > 1 {
            let list = s_objs
                .iter()
                .map(|&(o, _)| format!("{o:#x}"))
                .collect::<Vec<_>>()
                .join(", ");
            why_red.push(format!(
                "[RED] {name}: registered at {} objects ({list})",
                s_objs.len()
            ));
        } else if let Some(&entry) = s_objs.iter().next() {
            found.insert(name.to_owned(), entry);
        }
    }
    why_red.extend(why_other);
    (found, why_red)
}

/// Port of `fps_target.writes(u)`: rough general-register destination of `u`.
pub(crate) fn approx_writes(u: u32) -> Option<u32> {
    if (u & 0x0a00_0000) == 0x0800_0000 {
        if ((u >> 22) & 1) == 0 || ((u >> 26) & 1) != 0 {
            return None;
        }
        return Some(u & 31);
    }
    if (u & 0x1c00_0000) == 0x1400_0000 {
        return None;
    }
    if (u & 0x1f00_0000) == 0x1e00_0000
        && ((u >> 29) & 1) == 0
        && !matches!(u & 0xffff_fc00, 0x1e26_0000 | 0x9e66_0000)
    {
        return None;
    }
    Some(u & 31)
}

/// Result of `ue_fixed_rate.find`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UeFixedRate {
    pub ptr: usize,
    pub field: usize,
    pub flag: usize,
    pub why: String,
}

/// Port of `ue_fixed_rate.find(img, text_end, ro_off, data_off)`.
pub fn find_fixed_rate(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
) -> (Option<UeFixedRate>, String) {
    let rel: BTreeMap<usize, usize> = loader_census::got_values(img)
        .into_iter()
        .map(|(k, v)| (k as usize, v as usize))
        .collect();
    let ro_hi = data_off.min(img.len());
    let ro_lo = ro_off.min(ro_hi);
    let mut names = BTreeSet::new();
    let mut pos = 0usize;
    while let Some(r) = memchr::memmem::find(&img[ro_lo + pos..ro_hi], b"FixedFrameRate\0") {
        let s = ro_lo + pos + r;
        names.insert(s);
        pos = (s - ro_lo) + 1;
    }
    let mut fs: BTreeMap<usize, usize> = BTreeMap::new();
    for (&o, &v) in &rel {
        if !names.contains(&v) || o < data_off || o + 64 > img.len() {
            continue;
        }
        let kind = img[o + 24];
        let dim = rd_i32(img, o + 32);
        if kind != 0x0a || dim != 1 {
            continue;
        }
        let mut f = rd_u32(img, o + 36) as usize;
        if f == 0 {
            f = rd_u32(img, o + 56) as usize;
        }
        if f != 0 && (f & 3) == 0 && f < 0x4000 {
            fs.insert(o, f);
        }
    }
    if fs.is_empty() {
        return (None, "no UEngine::FixedFrameRate".to_owned());
    }
    let offs: Vec<usize> = fs
        .values()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if offs.len() > 1 {
        let l = offs
            .iter()
            .map(|x| format!("+{x:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        return (
            None,
            format!("[RED] UEngine::FixedFrameRate: float properties of that name at {l}"),
        );
    }
    let f = offs[0];
    let fl = find_fixed_flag(img, text_end, ro_off, data_off, &rel);
    let Some((fl_off, fl_mask)) = fl else {
        return (
            None,
            format!("[RED] UEngine::FixedFrameRate at +{f:#x}: no set-bit function of bUseFixedFrameRate of the known form"),
        );
    };
    let gs = find_engine_global(img, text_end, ro_off, data_off, &rel);
    if gs.is_empty() {
        return (
            None,
            format!("UEngine::FixedFrameRate at +{f:#x}: no engine creation (the \"GameEngine\" key, a store, its reload and a virtual call) names GEngine"),
        );
    }
    if gs.len() > 1 {
        let list = gs
            .iter()
            .map(|(g, at)| {
                let ats = at
                    .iter()
                    .map(|a| format!("{a:#x}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{g:#x} (at {ats})")
            })
            .collect::<Vec<_>>()
            .join(", ");
        return (
            None,
            format!("[RED] UEngine::FixedFrameRate: the engine creation names {list}: more than one global"),
        );
    }
    let Some((g, at)) = gs.into_iter().next() else {
        return (None, "no UEngine::FixedFrameRate".to_owned());
    };
    let first_refl = fs.keys().next().copied().unwrap_or(0);
    let ats = at
        .iter()
        .map(|a| format!("{a:#x}"))
        .collect::<Vec<_>>()
        .join(", ");
    let why = format!(
        "UEngine::FixedFrameRate at [{g:#x}]+{f:#x}, used while bit {fl_mask:#x} of +{fl_off:#x} is set (GEngine, stored where the engine is made at {ats}; reflection entry {first_refl:#x})"
    );
    (
        Some(UeFixedRate {
            ptr: g,
            field: f,
            flag: (fl_off << 8) | fl_mask,
            why: why.clone(),
        }),
        why,
    )
}

fn find_fixed_flag(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
    rel: &BTreeMap<usize, usize>,
) -> Option<(usize, usize)> {
    let ro_hi = data_off.min(img.len());
    let ro_lo = ro_off.min(ro_hi);
    let s = ro_lo + memchr::memmem::find(&img[ro_lo..ro_hi], b"bUseFixedFrameRate\0")?;
    for (&o, &v) in rel {
        if v != s || o < data_off || o + 0x50 > img.len() || img[o + 24] != 0x0c {
            continue;
        }
        let mut fn_off = None;
        let mut k = o + 8;
        while k < o + 0x50 {
            if let Some(&t) = rel.get(&k) {
                if t > 0 && t < text_end {
                    fn_off = Some(t);
                    break;
                }
            }
            k += 8;
        }
        let Some(f) = fn_off else { continue };
        if f + 16 > img.len() {
            continue;
        }
        let ld = rd_u32(img, f);
        let orr = rd_u32(img, f + 4);
        let st = rd_u32(img, f + 8);
        let ret = rd_u32(img, f + 12);
        if (ld & 0xffc0_03e0) != 0x3940_0000 || st != (ld & !0x0040_0000) || ret != RET {
            continue;
        }
        let a = ld & 31;
        if (orr & 0xffc0_03ff) != (0x3200_0000 | (a << 5) | a) || ((orr >> 10) & 0x3f) != 0 {
            continue;
        }
        let immr = (orr >> 16) & 0x3f;
        let mask = 1usize << ((32 - immr) % 32);
        if mask < 0x100 {
            return Some((((ld >> 10) & 0xfff) as usize, mask));
        }
    }
    None
}

fn find_engine_global(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
    rel: &BTreeMap<usize, usize>,
) -> BTreeMap<usize, Vec<usize>> {
    let key = encode_utf16le_nul("GameEngine");
    let ro_hi = data_off.min(img.len());
    let ro_lo = ro_off.min(ro_hi);
    let mut refs = BTreeSet::new();
    let mut pos = 0usize;
    while let Some(r) = memchr::memmem::find(&img[ro_lo + pos..ro_hi], &key) {
        let s = ro_lo + pos + r;
        if (s & 1) == 0 {
            let lo = (s & 0xfff) as u32;
            let page = (s & !0xfff) as i64;
            let mut j = 0usize;
            while j + 4 <= text_end.min(img.len()) {
                if img[j + 3] == 0x91 {
                    let w = rd_u32(img, j);
                    if (w & 0xffc0_0000) == 0x9100_0000 && ((w >> 10) & 0xfff) == lo {
                        let n = (w >> 5) & 31;
                        let mut i = j.saturating_sub(20);
                        while i < j {
                            let wi = rd_u32(img, i);
                            if is_adrp(wi) && (wi & 31) == n && adrp_page(wi, i) == page {
                                refs.insert(j);
                                break;
                            }
                            i += 4;
                        }
                    }
                }
                j += 4;
            }
        }
        pos = (s - ro_lo) + 2;
    }

    fn value_back(
        img: &[u8],
        rel: &BTreeMap<usize, usize>,
        i: usize,
        r: u32,
        depth: usize,
    ) -> Option<i64> {
        if depth > 3 {
            return None;
        }
        let lo = i.saturating_sub(0x4000);
        let mut k = i;
        while k >= lo + 4 {
            k -= 4;
            let u = rd_u32(img, k);
            if is_adrp(u) && (u & 31) == r {
                return Some(adrp_page(u, k));
            }
            if approx_writes(u) != Some(r) {
                continue;
            }
            let n = (u >> 5) & 31;
            if (u & 0xffc0_0000) == 0x9100_0000 {
                let b = value_back(img, rel, k, n, depth + 1)?;
                return Some(b + i64::from((u >> 10) & 0xfff));
            }
            if (u & 0xffc0_0000) == 0xf940_0000 {
                let b = value_back(img, rel, k, n, depth + 1)?;
                let slot = (b + i64::from(((u >> 10) & 0xfff) * 8)) as usize;
                return rel.get(&slot).map(|&v| v as i64);
            }
            if (u & 0xffe0_ffe0) == 0xaa00_03e0 {
                return value_back(img, rel, k, (u >> 16) & 31, depth + 1);
            }
            return None;
        }
        None
    }

    fn same_slot_page(img: &[u8], i: usize, r: u32, lo_off: u32) -> Option<i64> {
        let lo = i.saturating_sub(0x4000);
        let mut k = i;
        while k >= lo + 4 {
            k -= 4;
            let u = rd_u32(img, k);
            if !is_adrp(u) || (u & 31) != r {
                continue;
            }
            if k + 8 > img.len() {
                continue;
            }
            let n = rd_u32(img, k + 4);
            let op = n & 0xffc0_0000;
            if matches!(op, 0xf940_0000 | 0xf900_0000)
                && (op == 0xf900_0000 || (n & 31) != r)
                && ((n >> 5) & 31) == r
                && ((n >> 10) & 0xfff) * 8 == lo_off
            {
                return Some(adrp_page(u, k));
            }
        }
        None
    }

    let mut found: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for r in refs {
        let hi = (r + 0x100).min(text_end);
        let mut k = r + 4;
        while k + 4 <= hi {
            let u = rd_u32(img, k);
            if (u & 0xffc0_0000) != 0xf900_0000 {
                k += 4;
                continue;
            }
            let reg = (u >> 5) & 31;
            let lo_imm = (u >> 10) & 0xfff;
            let lo_bytes = lo_imm * 8;
            let reload = 0xf940_0000 | (lo_imm << 10) | (reg << 5);
            let rhi = (k + 4 * 8).min(text_end);
            let mut at = None;
            let mut q = k + 4;
            while q + 4 <= rhi {
                if rd_u32(img, q) == reload {
                    at = Some(q);
                    break;
                }
                q += 4;
            }
            let Some(at) = at else {
                k += 4;
                continue;
            };
            let overwritten = {
                let mut hit = false;
                let mut q = k + 4;
                while q < at {
                    if approx_writes(rd_u32(img, q)) == Some(reg) {
                        hit = true;
                        break;
                    }
                    q += 4;
                }
                hit
            };
            if overwritten {
                k += 4;
                continue;
            }
            let chi = (at + 4 * 6).min(text_end);
            let mut has_blr = false;
            let mut q = at + 4;
            while q + 4 <= chi {
                if (rd_u32(img, q) & 0xffff_fc1f) == 0xd63f_0000 {
                    has_blr = true;
                    break;
                }
                q += 4;
            }
            if !has_blr {
                k += 4;
                continue;
            }
            let b =
                value_back(img, rel, k, reg, 0).or_else(|| same_slot_page(img, k, reg, lo_bytes));
            if let Some(base) = b {
                let addr = (base + i64::from(lo_bytes)) as usize;
                if addr >= data_off && (addr & 7) == 0 {
                    found.entry(addr).or_default().push(k);
                }
            }
            break;
        }
    }
    found
}

/// Result of `ue_malloc.find`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UeMalloc {
    pub calls: Vec<usize>,
    pub vtable: usize,
    pub slot: usize,
    pub why: String,
}

fn malloc_layout_name(slot: usize) -> Option<&'static str> {
    match slot {
        17 => Some("Unreal Engine 4.24"),
        19 => Some("Unreal Engine 4.26 / 4.27"),
        22 => Some("Unreal Engine 5"),
        26 => Some("Unreal Engine 5.6"),
        _ => None,
    }
}

/// Port of `ue_malloc.find(img, text_end, ro_off, data_off)`.
pub fn find_malloc(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
) -> (Option<UeMalloc>, String) {
    let needle = encode_utf16le_nul("Binned3");
    let ro_hi = data_off.min(img.len());
    let ro_lo = ro_off.min(ro_hi);
    let mut names = Vec::new();
    let mut pos = 0usize;
    while let Some(r) = memchr::memmem::find(&img[ro_lo + pos..ro_hi], &needle) {
        let s = ro_lo + pos + r;
        if (s & 1) == 0 && (s == ro_lo || img[s - 2..s] == [0, 0]) {
            names.push(s);
        }
        pos = (s - ro_lo) + 1;
    }
    if names.is_empty() {
        return (None, "no FMallocBinned3 name".to_owned());
    }
    if names.len() > 1 {
        let l = names
            .iter()
            .map(|x| format!("{x:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        return (
            None,
            format!("[RED] {} FMallocBinned3 names: {l}", names.len()),
        );
    }
    let s = names[0];
    let mut tail = [0u8; 8];
    tail[..4].copy_from_slice(&(0x9100_0000 | (((s & 0xfff) as u32) << 10)).to_le_bytes());
    tail[4..].copy_from_slice(&RET.to_le_bytes());
    let mut getters = Vec::new();
    let mut pos = 0usize;
    while let Some(r) = memchr::memmem::find(&img[pos..text_end.min(img.len())], &tail) {
        let a = pos + r;
        if (a & 3) == 0 && a >= 4 {
            let w0 = rd_u32(img, a - 4);
            if is_adrp(w0) && (w0 & 31) == 0 && adrp_page(w0, a - 4) == (s & !0xfff) as i64 {
                getters.push(a - 4);
            }
        }
        pos = a + 1;
    }
    if getters.len() != 1 {
        return (
            None,
            format!(
                "[RED] FMallocBinned3 name at {s:#x}: {} getters",
                getters.len()
            ),
        );
    }
    let g = getters[0];
    let rel: BTreeMap<usize, usize> = loader_census::got_values(img)
        .into_iter()
        .map(|(k, v)| (k as usize, v as usize))
        .collect();
    let value = |a: usize| -> usize {
        rel.get(&a).copied().unwrap_or_else(|| {
            if a + 8 <= img.len() {
                rd_u64(img, a) as usize
            } else {
                0
            }
        })
    };
    let mut slots: Vec<usize> = rel
        .iter()
        .filter_map(|(&o, &v)| {
            if v == g && o >= data_off {
                Some(o)
            } else {
                None
            }
        })
        .collect();
    let g_bytes = (g as u64).to_le_bytes();
    let mut pos = data_off;
    while pos + 8 <= img.len() {
        let Some(r) = memchr::memmem::find(&img[pos..], &g_bytes) else {
            break;
        };
        let a = pos + r;
        if (a & 7) == 0 && !slots.contains(&a) {
            slots.push(a);
        }
        pos = a + 1;
    }
    if slots.len() != 1 {
        return (
            None,
            format!(
                "[RED] FMallocBinned3 getter at {g:#x}: {} vtable slots",
                slots.len()
            ),
        );
    }
    let is_code = |v: usize| v > 0 && v < text_end && (v & 3) == 0;
    let mut vt = slots[0];
    while vt >= data_off + 8 && is_code(value(vt - 8)) {
        vt -= 8;
    }
    let slot = (slots[0] - vt) / 8;
    if vt < 16 || value(vt - 16) != 0 || value(vt - 8) != 0 {
        return (
            None,
            format!("[RED] FMallocBinned3 vtable at {vt:#x}: no offset to top and RTTI words of 0 before it"),
        );
    }
    let Some(layout_name) = malloc_layout_name(slot) else {
        return (
            None,
            format!(
                "[RED] FMallocBinned3 vtable at {vt:#x}: the name getter is slot {slot}, a slot layout the host does not know"
            ),
        );
    };
    let dtors = [value(vt), value(vt + 8)];
    let mut bl: HashMap<i64, Vec<usize>> = HashMap::new();
    let mut b_map: HashMap<i64, Vec<usize>> = HashMap::new();
    let mut starts_set: BTreeSet<i64> = BTreeSet::new();
    starts_set.insert(dtors[0] as i64);
    starts_set.insert(dtors[1] as i64);
    let mut a = 0usize;
    while a + 4 <= text_end.min(img.len()) {
        let hi = img[a + 3];
        if (0x94..=0x97).contains(&hi) || (0x14..=0x17).contains(&hi) {
            let w = rd_u32(img, a);
            let imm = (w & 0x03ff_ffff) as i64;
            let t = a as i64
                + (if (imm & (1 << 25)) != 0 {
                    imm - (1 << 26)
                } else {
                    imm
                }) * 4;
            if (w >> 26) == 0x25 {
                bl.entry(t).or_default().push(a);
            } else {
                b_map.entry(t).or_default().push(a);
            }
            starts_set.insert(t);
        }
        a += 4;
    }
    let starts: Vec<i64> = starts_set.into_iter().collect();
    let lo = (vt & 0xfff) as u32;
    let vt_page = (vt & !0xfff) as i64;
    let mut ctors = BTreeSet::new();
    let mut a = 0usize;
    while a + 4 <= text_end.min(img.len()) {
        if img[a + 3] == 0x91 {
            let w = rd_u32(img, a);
            if (w & 0xff80_0000) == 0x9100_0000 && ((w >> 10) & 0xfff) == lo {
                let n = (w >> 5) & 31;
                let d = w & 31;
                let mut has_adrp = false;
                let mut p = a.saturating_sub(32);
                while p < a {
                    let wp = rd_u32(img, p);
                    if is_adrp(wp) && (wp & 31) == n && adrp_page(wp, p) == vt_page {
                        has_adrp = true;
                        break;
                    }
                    p += 4;
                }
                if has_adrp {
                    let mut stored = false;
                    let mut q = a + 4;
                    let qhi = (a + 128).min(text_end);
                    while q + 4 <= qhi {
                        let wq = rd_u32(img, q);
                        if (wq & 0xffff_fc1f) == (0xf900_0000 | d) {
                            stored = true;
                            break;
                        }
                        if matches!(wq, RET | 0xd65f_0bff | 0xd65f_0fff) {
                            break;
                        }
                        q += 4;
                    }
                    if stored {
                        let si = starts.partition_point(|&st| st <= a as i64);
                        if si == 0 {
                            return (
                                None,
                                format!(
                                    "[RED] FMallocBinned3 vtable at {vt:#x}: no function start for its store at {a:#x}"
                                ),
                            );
                        }
                        let st = starts[si - 1] as usize;
                        let mut saw_ret = false;
                        let mut q = st;
                        while q < a {
                            if rd_u32(img, q) == RET {
                                saw_ret = true;
                                break;
                            }
                            q += 4;
                        }
                        if saw_ret {
                            return (
                                None,
                                format!(
                                    "[RED] FMallocBinned3 vtable at {vt:#x}: no function start for its store at {a:#x}"
                                ),
                            );
                        }
                        if st != dtors[0] && st != dtors[1] {
                            ctors.insert(st);
                        }
                    }
                }
            }
        }
        a += 4;
    }
    if ctors.len() != 1 {
        let l = ctors
            .iter()
            .map(|x| format!("{x:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        return (
            None,
            format!(
                "[RED] FMallocBinned3 vtable at {vt:#x}: {} constructors ({l})",
                ctors.len()
            ),
        );
    }
    let c = ctors.into_iter().next().unwrap_or(0);
    let mut calls = bl.remove(&(c as i64)).unwrap_or_default();
    calls.sort_unstable();
    let jmps = b_map.remove(&(c as i64)).unwrap_or_default();
    if calls.is_empty() || !jmps.is_empty() {
        return (
            None,
            format!(
                "[RED] FMallocBinned3 constructor at {c:#x}: {} calls and {} jumps, not calls alone",
                calls.len(),
                jmps.len()
            ),
        );
    }
    let cs = calls
        .iter()
        .map(|x| format!("{x:#x}"))
        .collect::<Vec<_>>()
        .join(", ");
    let why = format!(
        "FMallocBinned3 ({layout_name}): its constructor at {c:#x}, called at {cs}; its vtable {vt:#x}, the name getter slot {slot}"
    );
    (
        Some(UeMalloc {
            calls,
            vtable: vt,
            slot,
            why: why.clone(),
        }),
        why,
    )
}

/// NOP constant helper for `ue_malloc` cut emission.
pub const fn nop_word() -> u32 {
    NOP
}

/// Result of `ue_ring.find`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UeRing {
    pub offset: usize,
    pub old_word: u32,
    pub new_word: u32,
    pub why: String,
}

/// Port of `ue_ring.find(img, text_end, ro_off, data_off)`.
pub fn find_ring(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
) -> (Option<UeRing>, String) {
    let needle = encode_utf16le_nul("nvn.NumBufferedFrames");
    let ro_hi = data_off.min(img.len());
    let ro_lo = ro_off.min(ro_hi);
    let Some(rel) = memchr::memmem::find(&img[ro_lo..ro_hi], &needle) else {
        return (None, "no nvn.NumBufferedFrames".to_owned());
    };
    let name = ro_lo + rel;
    let add_w = 0x9100_0021 | (((name & 0xfff) as u32) << 10);
    let add_b = add_w.to_le_bytes();
    let mut found_vars = BTreeSet::new();
    let mut pos = 0usize;
    while let Some(r) = memchr::memmem::find(&img[pos..text_end.min(img.len())], &add_b) {
        let a = pos + r;
        if (a & 3) == 0 && a >= 4 {
            let p0 = rd_u32(img, a - 4);
            if is_adrp(p0) && adrp_page(p0, a - 4) == (name & !0xfff) as i64 {
                let hi = (a + 36).min(text_end.saturating_sub(4));
                let mut k = a + 4;
                while k < hi {
                    let w = rd_u32(img, k);
                    let x = rd_u32(img, k + 4);
                    if is_adrp(w) && (w & 31) == 2 && (x & 0xffc0_03ff) == 0x9100_0042 {
                        let addr = (adrp_page(w, k) + i64::from((x >> 10) & 0xfff)) as usize;
                        found_vars.insert(addr);
                        break;
                    }
                    k += 4;
                }
            }
        }
        pos = a + 1;
    }
    if found_vars.len() != 1 {
        return (
            None,
            "[RED] Unreal's nvn.NumBufferedFrames but not one registration of it".to_owned(),
        );
    }
    let var = found_vars.into_iter().next().unwrap_or(0);
    if var + 4 > img.len() {
        return (
            None,
            format!("[RED] Unreal's nvn.NumBufferedFrames at {var:#x}, outside the image"),
        );
    }
    let val = rd_u32(img, var);
    if val != 3 {
        return (
            None,
            format!("Unreal's nvn.NumBufferedFrames is {val}: no ring of 3"),
        );
    }
    // Rotations
    let mut rots = Vec::new();
    let mut a = 32usize;
    while a + 12 <= text_end.min(img.len()) {
        if img[a + 3] == 0xb9 && img[a + 2] == 0x00 && (0x60..=0x63).contains(&img[a + 1]) {
            let s = a - 28;
            let c = rd_u32(img, s);
            let cmp = rd_u32(img, s + 4);
            let blo = rd_u32(img, s + 8);
            let i0 = rd_u32(img, s + 12);
            let inc = rd_u32(img, s + 16);
            let div = rd_u32(img, s + 20);
            let msub = rd_u32(img, s + 24);
            let st = rd_u32(img, s + 28);
            let ad = rd_u32(img, s + 32);
            let ld = rd_u32(img, s + 36);
            let b = (st >> 5) & 31;
            let ri = st & 31;
            if (c & 0xffff_fc00) == 0xb940_5c00
                && ((c >> 5) & 31) == b
                && cmp == (0x7100_081f | ((c & 31) << 5))
                && (blo & 0xff00_001f) == 0x5400_0003
                && (i0 & 0xffff_fc00) == 0xb940_6000
                && ((i0 >> 5) & 31) == b
                && (inc & 0xffff_fc00) == 0x1100_0400
                && (div & 0xffe0_fc00) == 0x1ac0_0800
                && (msub & 0xffe0_8000) == 0x1b00_8000
                && (msub & 31) == ri
                && (ad & 0xffe0_fc00) == 0x8b20_4c00
                && ((ad >> 5) & 31) == b
                && ((ad >> 16) & 31) == ri
                && (ld & 0xffc0_0000) == 0xf940_0000
                && ((ld >> 5) & 31) == (ad & 31)
                && ((ld >> 10) & 0xfff) == 1
            {
                rots.push(a);
            }
        }
        a += 4;
    }
    if rots.is_empty() {
        return (
            None,
            "[RED] Unreal's nvn.NumBufferedFrames is 3 but no lock rotates over a buffer's slots"
                .to_owned(),
        );
    }

    let layout_holds = |load: usize, base: Option<u32>| -> bool {
        let mut q18 = false;
        let mut loc = false;
        let mut kept = false;
        let mut p = load.saturating_sub(0x200);
        while p < load {
            let w = rd_u32(img, p);
            if (w & 0xffff_ffe0) == 0x3c81_8000 {
                q18 = true;
            }
            if (w & 0xffff_fc1f) == 0xf802_8c1f || (w & 0xffff_fc00) == 0x3c82_8c00 {
                loc = true;
            }
            if let Some(b) = base {
                if w == (0xf805_cc1f | (b << 5)) {
                    kept = true;
                }
            }
            p += 4;
        }
        q18 && loc && (base.is_none() || kept)
    };

    let mut got: Option<BTreeMap<usize, usize>> = None;
    let mut loads_found = Vec::new();
    let mut a = 0usize;
    while a + 20 <= text_end.min(img.len()) {
        if img[a + 3] == 0x36 && (0x08..=0x0f).contains(&img[a + 2]) {
            let adrp_w = rd_u32(img, a + 4);
            let w2 = rd_u32(img, a + 8);
            let w3 = rd_u32(img, a + 12);
            let w4 = rd_u32(img, a + 16);
            if is_adrp(adrp_w) {
                let page = adrp_page(adrp_w, a + 4);
                let n = adrp_w & 31;
                let picked: Option<(usize, u32)> = if (w2 & 0xffc0_0000) == 0xb940_0000
                    && ((w2 >> 5) & 31) == n
                    && (page + i64::from(((w2 >> 10) & 0xfff) * 4)) as usize == var
                {
                    Some((a + 8, w3))
                } else if (w2 & 0xffc0_0000) == 0xf940_0000
                    && ((w2 >> 5) & 31) == n
                    && (w2 & 31) == n
                    && (w3 & 0xffff_fc00) == 0xb940_0000
                    && ((w3 >> 5) & 31) == n
                {
                    let map = got.get_or_insert_with(|| {
                        loader_census::got_values(img)
                            .into_iter()
                            .map(|(k, v)| (k as usize, v as usize))
                            .collect()
                    });
                    let slot = (page + i64::from(((w2 >> 10) & 0xfff) * 8)) as usize;
                    if map.get(&slot) == Some(&var) {
                        Some((a + 12, w4))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some((load, st)) = picked {
                    let rm = rd_u32(img, load) & 31;
                    if (st & 0xffc0_001f) == (0xb900_0000 | rm) {
                        let field = ((st >> 10) & 0xfff) * 4;
                        let base = (st >> 5) & 31;
                        if (field == 0x5c && layout_holds(load, None))
                            || (field == 0 && layout_holds(load, Some(base)))
                        {
                            loads_found.push((load, rm));
                        }
                    }
                }
            }
        }
        a += 4;
    }
    if loads_found.len() != 1 {
        let l = loads_found
            .iter()
            .map(|&(x, _)| format!("{x:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        return (
            None,
            format!(
                "[RED] Unreal's nvn.NumBufferedFrames is 3 but {} loads of a dynamic buffer's copy count ({l})",
                loads_found.len()
            ),
        );
    }
    let (load, rm) = loads_found[0];
    let old_word = rd_u32(img, load);
    let new_word = 0x5280_0000 | (4 << 5) | rm;
    let why = format!(
        "Unreal's dynamic buffers: nvn.NumBufferedFrames at {var:#x} loaded at {load:#x}, {} lock rotations ({:#x}): 4 copies",
        rots.len(),
        rots[0]
    );
    (
        Some(UeRing {
            offset: load,
            old_word,
            new_word,
            why: why.clone(),
        }),
        why,
    )
}

/// Result of `ue_region.find`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UeRegion {
    pub off: usize,
    pub reg: u32,
    pub x1_mov: Option<usize>,
    pub why: String,
}

pub(crate) fn plt_stubs(img: &[u8], text_end: usize, name: &str) -> BTreeSet<usize> {
    let mut slots = BTreeSet::new();
    let mod_off = if img.len() >= 8 {
        rd_u32(img, 4) as usize
    } else {
        return slots;
    };
    if img.get(mod_off..mod_off + 4) != Some(b"MOD0") {
        return slots;
    }
    let dyn_off = (mod_off as i64 + i64::from(rd_i32(img, mod_off + 4))) as usize;
    let mut tags: BTreeMap<i64, usize> = BTreeMap::new();
    for k in 0..4096usize {
        let o = dyn_off + 16 * k;
        if o + 16 > img.len() {
            break;
        }
        let t = i64::from_le_bytes([
            img[o],
            img[o + 1],
            img[o + 2],
            img[o + 3],
            img[o + 4],
            img[o + 5],
            img[o + 6],
            img[o + 7],
        ]);
        if t == 0 {
            break;
        }
        let v = rd_u64(img, o + 8) as usize;
        tags.entry(t).or_insert(v);
    }
    if tags.get(&20) != Some(&7) {
        return slots;
    }
    let (Some(&jmprel), Some(&jmprelsz), Some(&strtab), Some(&symtab)) =
        (tags.get(&23), tags.get(&2), tags.get(&5), tags.get(&6))
    else {
        return slots;
    };
    let mut r = jmprel;
    while r + 24 <= (jmprel + jmprelsz).min(img.len()) {
        let slot = rd_u64(img, r) as usize;
        let info = rd_u64(img, r + 8);
        if (info & 0xffff_ffff) == 1026 {
            let sym_idx = (info >> 32) as usize;
            let sym_off = symtab + sym_idx * 24;
            if sym_off + 4 <= img.len() {
                let n = strtab + rd_u32(img, sym_off) as usize;
                if let Some(z) = memchr::memchr(0, img.get(n..).unwrap_or(&[])) {
                    if &img[n..n + z] == name.as_bytes() {
                        slots.insert(slot);
                    }
                }
            }
        }
        r += 24;
    }
    if slots.is_empty() {
        return slots;
    }
    let br_x17 = 0xd61f_0220u32.to_le_bytes();
    let mut out = BTreeSet::new();
    let mut pos = 0usize;
    while let Some(rel) = memchr::memmem::find(&img[pos..text_end.min(img.len())], &br_x17) {
        let a = pos + rel;
        if (a & 3) == 0 && a >= 12 {
            let p = rd_u32(img, a - 12);
            let l = rd_u32(img, a - 8);
            let d = rd_u32(img, a - 4);
            if (p & 0x9f00_001f) == 0x9000_0010
                && (l & 0xffc0_03ff) == 0xf940_0211
                && (d & 0xffc0_03ff) == 0x9100_0210
            {
                let page = ((i64::from((p >> 5) & 0x7ffff) << 2) | i64::from((p >> 29) & 3)) << 12;
                let spage = if (page & (1i64 << 32)) != 0 {
                    page - (1i64 << 33)
                } else {
                    page
                };
                let lo = ((l >> 10) & 0xfff) * 8;
                if ((d >> 10) & 0xfff) == lo {
                    let tgt = (((a - 12) & !0xfff) as i64 + spage + i64::from(lo)) as usize;
                    if slots.contains(&tgt) {
                        out.insert(a - 12);
                    }
                }
            }
        }
        pos = a + 1;
    }
    out
}

fn is_branch_mnem(m: &str) -> bool {
    matches!(
        m,
        "b" | "bl" | "br" | "blr" | "ret" | "cbz" | "cbnz" | "tbz" | "tbnz"
    ) || m.starts_with("b.")
}

fn size_store(
    img: &[u8],
    call: usize,
    start: usize,
    md: &mut Arm64Disasm,
) -> std::result::Result<(usize, u32, Option<usize>), String> {
    let mut a = call;
    while a >= start + 4 && (call as isize - a as isize) < 64 {
        let ins = md.disasm_word(rd_u32(img, a - 4), (a - 4) as u64);
        if ins.is_some_and(|x| is_branch_mnem(&x.mnemonic)) {
            break;
        }
        a -= 4;
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Val {
        Const(u64),
        Page,
        Lo(i64),
    }
    let mut vals: HashMap<String, Val> = HashMap::new();
    let mut stores: Vec<(usize, Option<u32>, i64, Option<Val>)> = Vec::new();
    let mut last: HashMap<String, usize> = HashMap::new();

    let mut pc = a;
    while pc < call {
        let Some(ins) = md.disasm_word(rd_u32(img, pc), pc as u64) else {
            pc += 4;
            continue;
        };
        let m = ins.mnemonic.as_str();
        let ops = &ins.operands;
        if m == "str" && ops.len() >= 2 {
            if let (Some(r0), Some(mem)) = (ops[0].reg(), ops[1].mem()) {
                let rn = md.reg_name(r0);
                if rn.starts_with('x') && !ins.writeback && mem.index == 0 {
                    let snum = if rn == "xzr" {
                        None
                    } else {
                        rn[1..].parse::<u32>().ok()
                    };
                    stores.push((
                        ins.address as usize,
                        snum,
                        i64::from(mem.disp),
                        vals.get(rn).copied(),
                    ));
                    pc += 4;
                    continue;
                }
            }
        }
        let d = ops
            .first()
            .and_then(|o| match o.kind {
                Arm64OpKind::Reg(r) => Some(md.reg_name(r).to_owned()),
                _ => None,
            })
            .unwrap_or_default();
        let mut v = None;
        if d.starts_with('x') {
            if m == "mov" && ops.len() >= 2 {
                if let Some(imm) = ops[1].imm() {
                    v = Some(Val::Const(imm as u64));
                } else if let Some(sr) = ops[1].reg() {
                    v = vals.get(md.reg_name(sr)).copied();
                }
            } else if m == "adrp" {
                v = Some(Val::Page);
            } else if m == "add" && ops.len() == 3 {
                if let (Some(sr), Some(imm)) = (ops[1].reg(), ops[2].imm()) {
                    if vals.get(md.reg_name(sr)) == Some(&Val::Page) {
                        v = Some(Val::Lo(imm));
                    }
                }
            }
        }
        let written: Vec<String> = ins
            .regs_write
            .iter()
            .map(|&r| {
                let n = md.reg_name(r);
                if let Some(rest) = n.strip_prefix('w') {
                    format!("x{rest}")
                } else {
                    n.to_owned()
                }
            })
            .collect();
        for x in written {
            vals.remove(&x);
            last.insert(x, ins.address as usize);
        }
        if let Some(vv) = v {
            vals.insert(d, vv);
        }
        pc += 4;
    }

    let Some(Val::Lo(x0_lo)) = vals.get("x0").copied() else {
        return Err("x0 is no base variable".to_owned());
    };
    let matching: Vec<_> = stores
        .into_iter()
        .filter(|&(_, _, disp, _)| disp == x0_lo + 8)
        .collect();
    let Some(&(off, s_opt, _, val)) = matching.last() else {
        return Err("no store of the size beside the base variable".to_owned());
    };
    let Some(s) = s_opt else {
        return Err("the size stored is xzr".to_owned());
    };
    if let Some(&x1_at) = last.get("x1") {
        if x1_at > off {
            let s_name = format!("x{s}");
            if matches!(val, Some(Val::Const(_)))
                && vals.get("x1").copied() == val
                && last.get(&s_name).copied().unwrap_or(off) <= off
            {
                return Ok((off, s, Some(x1_at)));
            }
            return Err(format!("x1 written after the size store at {off:#x}"));
        }
    }
    if s != 1 && (!matches!(val, Some(Val::Const(_))) || vals.get("x1").copied() != val) {
        return Err(format!("x1 is not the x{s} stored at {off:#x}"));
    }
    Ok((off, s, None))
}

/// Port of `ue_region.find(img, text_end, ro_off, data_off)`.
pub fn find_region(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
) -> (Option<UeRegion>, String) {
    let ro_hi = data_off.min(img.len());
    let ro_lo = ro_off.min(ro_hi);
    if memchr::memmem::find(&img[ro_lo..ro_hi], b"SwitchVirtualAddressSpaceSize").is_none() {
        return (None, "no engine region option".to_owned());
    }
    let Ok(mut md) = Arm64Disasm::new(true) else {
        return (
            None,
            "[RED] Unreal's engine region: capstone init failed".to_owned(),
        );
    };
    let syms = nso_syms::defined(img);
    let Some(&(entry_u64, size_u64)) = syms.get("nninitStartup") else {
        return (
            None,
            "[RED] Unreal's engine region option but no nninitStartup symbol".to_owned(),
        );
    };
    let stubs = plt_stubs(img, text_end, "_ZN2nn2os21AllocateAddressRegionEPmm");
    if stubs.is_empty() {
        return (
            None,
            "[RED] Unreal's engine region option but no nn::os::AllocateAddressRegion import"
                .to_owned(),
        );
    }
    let target = |a: usize| -> i64 {
        let w = rd_u32(img, a);
        let imm = (w & 0x03ff_ffff) as i64;
        let d = if (imm & (1 << 25)) != 0 {
            imm - (1 << 26)
        } else {
            imm
        };
        a as i64 + d * 4
    };
    let follow_b = |mut a: i64| -> i64 {
        let mut trail = BTreeSet::new();
        while a >= 0 && (a as usize) + 4 <= text_end && trail.insert(a) {
            if (rd_u32(img, a as usize) >> 26) == 0x05 {
                a = target(a as usize);
            } else {
                break;
            }
        }
        a
    };
    let mut starts_set: BTreeSet<usize> = syms
        .values()
        .filter_map(|&(o, n)| {
            if n != 0 && (o as usize) < text_end {
                Some(o as usize)
            } else {
                None
            }
        })
        .collect();
    let mut a = 0usize;
    while a + 4 <= text_end.min(img.len()) {
        if (0x94..=0x97).contains(&img[a + 3]) {
            let t = target(a);
            if t >= 0 {
                starts_set.insert(t as usize);
            }
        }
        a += 4;
    }
    let starts: Vec<usize> = starts_set.into_iter().collect();
    let end_of = |x: usize| -> usize {
        let idx = starts.partition_point(|&s| s <= x);
        if idx < starts.len() {
            starts[idx]
        } else {
            text_end
        }
    };
    let entry = entry_u64 as usize;
    let entry_size = size_u64 as usize;
    let mut roots = Vec::new();
    if entry + 4 <= img.len() && (rd_u32(img, entry) >> 26) == 0x05 {
        roots.push(follow_b(entry as i64));
    } else {
        roots.push(entry as i64);
        let mut p = entry;
        while p + 4 <= (entry + entry_size).min(text_end) {
            if (rd_u32(img, p) >> 26) == 0x25 {
                roots.push(follow_b(target(p)));
            }
            p += 4;
        }
    }
    let mut fns = Vec::new();
    let mut seen = BTreeSet::new();
    for r in roots {
        if r < 0 || (r as usize) >= text_end {
            continue;
        }
        let ru = r as usize;
        if seen.insert(ru) {
            fns.push(ru);
        }
        let e = end_of(ru);
        let mut p = ru;
        while p + 4 <= e {
            if (rd_u32(img, p) >> 26) == 0x25 {
                let t = follow_b(target(p));
                if t >= 0 && (t as usize) < text_end {
                    let tu = t as usize;
                    if !stubs.contains(&tu) && seen.insert(tu) {
                        fns.push(tu);
                    }
                }
            }
            p += 4;
        }
    }
    let mut found = Vec::new();
    let mut why = Vec::new();
    for &start in &fns {
        let e = end_of(start);
        let mut p = start;
        while p + 4 <= e {
            if (rd_u32(img, p) >> 26) == 0x25 {
                let t = follow_b(target(p));
                if t >= 0 && stubs.contains(&(t as usize)) {
                    match size_store(img, p, start, &mut md) {
                        Ok((off, s, x1_mov)) => found.push((p, start, off, s, x1_mov)),
                        Err(no) => why.push(format!("{p:#x}: {no}")),
                    }
                }
            }
            p += 4;
        }
    }
    if found.len() != 1 {
        let fl = fns
            .iter()
            .map(|f| format!("{f:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        let tail = if why.is_empty() {
            String::new()
        } else {
            format!("; {}", why.join("; "))
        };
        return (
            None,
            format!(
                "[RED] Unreal's engine region: {} reservations in nninitStartup ({fl}){tail}",
                found.len()
            ),
        );
    }
    let (call, start, off, s, x1_mov) = found[0];
    let x1_s = x1_mov
        .map(|x| format!(", x1 set from it at {x:#x}"))
        .unwrap_or_default();
    let msg = format!(
        "Unreal's engine region: reserved at {call:#x} in nninitStartup's {start:#x}, its size stored from x{s} at {off:#x}{x1_s}"
    );
    (
        Some(UeRegion {
            off,
            reg: s,
            x1_mov,
            why: msg.clone(),
        }),
        msg,
    )
}
