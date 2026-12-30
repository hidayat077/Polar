//! Shader reflection, Vulkan ABI binding classification/placement, variant generation,
//! binary entry packing, and exact Python-order JSON serialization
//! (port of `dm/gfx/tools/vk_android_build.py` reflection half).

use std::collections::{BTreeSet, HashSet};
use std::sync::OnceLock;

use memchr::memmem;
use polar_core::{LogSink, PolarError, Result};
use polar_spv as spv;
use regex::Regex;
use serde_json::{Map, Value};

use crate::abi::{DmshAbi, VkAbi, KIND_IMG_POOL, KIND_SAMP_DYN, KIND_SAMP_ID_UBO, KIND_TEX_DYN};
use crate::ampere;
use crate::borrowed::{
    c2_array, const_sampler, decode_tex, decode_ubo_tex, hex_decode, UboSampler,
};
use crate::delta::{pack_bind, pack_entry};

pub const POOL_SUFFIX: &str = "_cb0_40000000";

fn re_tex_cb() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]+_t\w*?_cb(\d+)_([0-9A-F]+)").ok())
        .as_ref()
}

fn re_img_cb() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]+_i\w*?_cb(\d+)_([0-9A-F]+)").ok())
        .as_ref()
}

fn re_cbuf_full() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]+_c(\d+)$").ok())
        .as_ref()
}

fn re_sbuf_full() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]+_s(\d+)$").ok())
        .as_ref()
}

fn re_dyn_full() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]+_(?:tb|s)_cb0_40000000$").ok())
        .as_ref()
}

fn re_pool_end() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"_cb0_40000000(?:_[a-z0-9]+)?_?$").ok())
        .as_ref()
}

fn re_img_prefix() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]+_i").ok()).as_ref()
}

fn re_gmem_rw_note() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"operation "(Store|Atomic\w*)" traced to no storage buffer"#).ok()
    })
    .as_ref()
}

/// Map a binding kind string (`"cbuf"`, `"tex_dyn"`, ...) to its uppercase suffix (`"CBUF"`, ...).
pub fn kind_suffix(kind: &str, abi: &DmshAbi) -> Option<&'static str> {
    if kind == abi.kind_cbuf {
        Some("CBUF")
    } else if kind == abi.kind_c1 {
        Some("C1")
    } else if kind == abi.kind_drvcb {
        Some("DRVCB")
    } else if kind == abi.kind_support {
        Some("SUPPORT")
    } else if kind == abi.kind_sbuf {
        Some("SBUF")
    } else if kind == abi.kind_sbuf_ubo {
        Some("SBUF_UBO")
    } else if kind == abi.kind_ubo_ptr {
        Some("UBO_PTR")
    } else if kind == abi.kind_tex {
        Some("TEX")
    } else if kind == abi.kind_tbuf {
        Some("TBUF")
    } else if kind == abi.kind_img {
        Some("IMG")
    } else if kind == abi.kind_samp {
        Some("SAMP")
    } else if kind == abi.kind_samp_tex {
        Some("SAMP_TEX")
    } else if kind == abi.kind_samp_id {
        Some("SAMP_ID")
    } else if kind == abi.kind_tex_ubo {
        Some("TEX_UBO")
    } else if kind == abi.kind_samp_ubo {
        Some("SAMP_UBO")
    } else if kind == abi.kind_tex_c2a {
        Some("TEX_C2A")
    } else if kind == abi.kind_samp_c2a {
        Some("SAMP_C2A")
    } else if kind == abi.kind_tex_pool {
        Some("TEX_POOL")
    } else if kind == abi.kind_samp_pool {
        Some("SAMP_POOL")
    } else if kind == abi.kind_gmem_map {
        Some("GMEM_MAP")
    } else if kind == abi.kind_gmem_log {
        Some("GMEM_LOG")
    } else if kind == abi.kind_shared_spill {
        Some("SHARED_SPILL")
    } else if kind == abi.kind_img_ubo {
        Some("IMG_UBO")
    } else if kind == abi.kind_unknown {
        Some("UNKNOWN")
    } else if kind == KIND_TEX_DYN {
        Some("TEX_DYN")
    } else if kind == KIND_SAMP_DYN {
        Some("SAMP_DYN")
    } else if kind == KIND_IMG_POOL {
        Some("IMG_POOL")
    } else if kind == KIND_SAMP_ID_UBO {
        Some("SAMP_ID_UBO")
    } else {
        None
    }
}

pub fn kind_num(kind: &str, abi: &DmshAbi, vk: &VkAbi) -> Result<u8> {
    let suffix = kind_suffix(kind, abi)
        .ok_or_else(|| PolarError::InvalidInput(format!("unknown binding kind {kind:?}")))?;
    vk.kind_num(suffix)
}

fn is_slot_kind(kind: &str, abi: &DmshAbi) -> bool {
    kind == abi.kind_cbuf
        || kind == abi.kind_samp
        || kind == abi.kind_samp_tex
        || kind == abi.kind_tex
        || kind == abi.kind_img
        || kind == abi.kind_tbuf
        || kind == abi.kind_sbuf
        || kind == abi.kind_ubo_ptr
        || kind == abi.kind_sbuf_ubo
        || kind == abi.kind_tex_ubo
        || kind == abi.kind_samp_ubo
        || kind == abi.kind_samp_id
        || kind == abi.kind_img_ubo
        || kind == KIND_SAMP_ID_UBO
}

fn is_img_kind(kind: &str, abi: &DmshAbi) -> bool {
    kind == abi.kind_img || kind == abi.kind_img_ubo || kind == KIND_IMG_POOL
}

/// `vk_android_build.py::sep_sampler_id_ubo`.
pub fn sep_sampler_id_ubo(name: &str) -> Option<(i32, u32)> {
    let caps = re_tex_cb()?.captures(name)?;
    let slots = caps.get(1)?.as_str().parse::<u64>().ok()?;
    let h = u32::from_str_radix(caps.get(2)?.as_str(), 16).ok()?;
    let sb: i64 = if (slots >> 16) != 0 {
        (slots >> 16) as i64 - 1
    } else {
        (slots & 0xffff) as i64
    };
    if (h >> 28) == 2 && (3..=16).contains(&sb) {
        Some(((sb - 3) as i32, ((h >> 14) & 0x3fff) * 4))
    } else {
        None
    }
}

/// `vk_android_build.py::sep_sampler_id_tex`.
pub fn sep_sampler_id_tex(name: &str, abi: &DmshAbi) -> Option<i32> {
    let caps = re_tex_cb()?.captures(name)?;
    let slots = caps.get(1)?.as_str().parse::<u64>().ok()?;
    let h = u32::from_str_radix(caps.get(2)?.as_str(), 16).ok()?;
    let tb = slots & 0xffff;
    let o0 = h & 0x3fff;
    let ty = h >> 28;
    if ty != 2 || tb != 2 {
        return None;
    }
    let b = o0 * 4;
    if b >= abi.c2_tex && b < abi.c2_septex && (b - abi.c2_tex).is_multiple_of(abi.c2_row) {
        return Some(((b - abi.c2_tex) / abi.c2_row) as i32);
    }
    if b >= abi.c2_septex && b < abi.c2_samp && (b - abi.c2_septex).is_multiple_of(abi.c2_row) {
        return Some((abi.septex_slot0 + (b - abi.c2_septex) / abi.c2_row) as i32);
    }
    None
}

/// `vk_android_build.py::sampler_half`.
pub fn sampler_half(name: &str, abi: &DmshAbi) -> (String, Option<i32>, u32) {
    if let Some((_, us)) = decode_ubo_tex(name) {
        return match us {
            UboSampler::ConstId(id) => (abi.kind_samp_id.clone(), Some(id), 0),
            UboSampler::UboSlot { slot, byte_off } => {
                (abi.kind_samp_ubo.clone(), Some(slot), byte_off)
            }
        };
    }
    if let Some((slot, off)) = sep_sampler_id_ubo(name) {
        return (KIND_SAMP_ID_UBO.to_owned(), Some(slot), off);
    }
    let Some((t, s, ty)) = decode_tex(name, abi) else {
        return (abi.kind_unknown.clone(), None, 0);
    };
    if ty == 3 {
        return (abi.kind_samp_id.clone(), const_sampler(name), 0);
    }
    if ty != 0 {
        (abi.kind_samp.clone(), s, 0)
    } else {
        (abi.kind_samp_tex.clone(), t, 0)
    }
}

/// `vk_android_build.py::ubo_img`.
pub fn ubo_img(nm: &str) -> Option<(i32, u32)> {
    let caps = re_img_cb()?.captures(nm)?;
    let bank = caps.get(1)?.as_str().parse::<i64>().ok()?;
    let h = u32::from_str_radix(caps.get(2)?.as_str(), 16).ok()?;
    if (3..=16).contains(&bank) && (h >> 28) == 0 {
        Some(((bank - 3) as i32, (h & 0x3fff) * 4))
    } else {
        None
    }
}

/// `vk_android_build.py::ubo_tex_c2_sampler`.
pub fn ubo_tex_c2_sampler(name: &str, abi: &DmshAbi) -> Option<((i32, u32), Option<i32>)> {
    let caps = re_tex_cb()?.captures(name)?;
    let slots = caps.get(1)?.as_str().parse::<u64>().ok()?;
    let h = u32::from_str_radix(caps.get(2)?.as_str(), 16).ok()?;
    let tb = (slots & 0xffff) as i64;
    if !((3..=16).contains(&tb) && (slots >> 16) == 3 && (h >> 28) == 1) {
        return None;
    }
    let d = decode_tex(name, abi);
    Some((((tb - 3) as i32, (h & 0x3fff) * 4), d.and_then(|x| x.1)))
}

/// One reflected binding record (matching `vk_android_build.py::classify` / `place`).
#[derive(Debug, Clone)]
pub struct BindingRecord {
    pub name: String,
    pub desc: u32,
    pub count: u32,
    pub reg: Option<i32>,
    pub off: u32,
    pub skind: Option<String>,
    pub sreg: Option<i32>,
    pub soff: Option<u32>,
    pub flags: u8,
    pub dim: Option<spv::ImageDimInfo>,
    pub id: u32,
    pub tbind: u32,
    pub kind: String,
    pub index: Option<usize>,
    pub set: u8,
    pub binding: u16,
    pub bytes: Option<u32>,
}

/// `vk_android_build.py::classify`.
pub fn classify(
    r: &spv::ResourceInfo,
    res: &Map<String, Value>,
    abi: &DmshAbi,
    vk: &VkAbi,
) -> BindingRecord {
    let nm = &r.name;
    let desc = r.desc;
    let mut e = BindingRecord {
        name: nm.clone(),
        desc,
        count: r.count,
        reg: None,
        off: 0,
        skind: None,
        sreg: None,
        soff: None,
        flags: 0,
        dim: r.dim.clone(),
        id: r.id,
        tbind: r.binding,
        kind: abi.kind_unknown.clone(),
        index: None,
        set: 0,
        binding: 0,
        bytes: None,
    };

    let texlike = matches!(
        desc,
        spv::VK_COMBINED
            | spv::VK_SAMPLED_IMAGE
            | spv::VK_UNIFORM_TEXEL
            | spv::VK_STORAGE_IMAGE
            | spv::VK_STORAGE_TEXEL
            | spv::VK_SAMPLER
    );

    if nm == "support_buffer" {
        e.kind = abi.kind_support.clone();
    } else if desc == spv::VK_UNIFORM_BUFFER && re_cbuf_full().is_some_and(|re| re.is_match(nm)) {
        let n = re_cbuf_full()
            .and_then(|re| re.captures(nm))
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<i32>().ok())
            .unwrap_or(0);
        if (3..=16).contains(&n) {
            e.kind = abi.kind_cbuf.clone();
            e.reg = Some(n - 3);
        } else {
            e.kind = if n == 1 {
                abi.kind_c1.clone()
            } else {
                abi.kind_drvcb.clone()
            };
            e.reg = Some(n);
        }
    } else if desc == spv::VK_STORAGE_BUFFER && re_sbuf_full().is_some_and(|re| re.is_match(nm)) {
        let idx = re_sbuf_full()
            .and_then(|re| re.captures(nm))
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<usize>().ok());
        e.kind = abi.kind_sbuf.clone();
        e.index = idx;
    } else if texlike
        && nm.ends_with(POOL_SUFFIX)
        && r.count == 32
        && re_dyn_full().is_some_and(|re| re.is_match(nm))
        && matches!(desc, spv::VK_UNIFORM_TEXEL | spv::VK_SAMPLER)
    {
        e.kind = if desc == spv::VK_SAMPLER {
            KIND_SAMP_DYN.to_owned()
        } else {
            KIND_TEX_DYN.to_owned()
        };
    } else if texlike
        && re_pool_end().is_some_and(|re| re.is_match(nm))
        && (r.count >= 33
            || (r.count == 32
                && matches!(desc, spv::VK_STORAGE_IMAGE | spv::VK_STORAGE_TEXEL)
                && decode_tex(nm, abi).is_some_and(|d| d.0.is_none())))
    {
        if desc == spv::VK_SAMPLER {
            e.kind = abi.kind_samp_pool.clone();
        } else if desc == spv::VK_SAMPLED_IMAGE {
            e.kind = abi.kind_tex_pool.clone();
        } else if matches!(desc, spv::VK_STORAGE_IMAGE | spv::VK_STORAGE_TEXEL) {
            e.kind = KIND_IMG_POOL.to_owned();
        } else {
            e.kind = abi.kind_unknown.clone();
        }
    } else if texlike && decode_ubo_tex(nm).is_some() {
        if let Some((ut, us)) = decode_ubo_tex(nm) {
            if desc == spv::VK_SAMPLER {
                match us {
                    UboSampler::ConstId(id) => {
                        e.kind = abi.kind_samp_id.clone();
                        e.reg = Some(id);
                    }
                    UboSampler::UboSlot { slot, byte_off } => {
                        e.kind = abi.kind_samp_ubo.clone();
                        e.reg = Some(slot);
                        e.off = byte_off;
                    }
                }
            } else if desc == spv::VK_UNIFORM_TEXEL {
                e.kind = abi.kind_unknown.clone();
            } else {
                e.kind = abi.kind_tex_ubo.clone();
                e.reg = Some(ut.0);
                e.off = ut.1;
            }
        }
    } else if matches!(desc, spv::VK_STORAGE_IMAGE | spv::VK_STORAGE_TEXEL) && ubo_img(nm).is_some()
    {
        if let Some((slot, off)) = ubo_img(nm) {
            e.kind = abi.kind_img_ubo.clone();
            e.reg = Some(slot);
            e.off = off;
        }
    } else if texlike && r.count > 1 && c2_array(nm, "array<").is_some() {
        if let Some((off, soff)) = c2_array(nm, "array<") {
            e.kind = if desc == spv::VK_SAMPLER {
                abi.kind_samp_c2a.clone()
            } else {
                abi.kind_tex_c2a.clone()
            };
            e.off = off;
            if desc == spv::VK_COMBINED {
                e.skind = Some(abi.kind_samp_c2a.clone());
                e.soff = Some(soff.unwrap_or(0xFFFF));
            } else if let Some(sf) = soff {
                e.soff = Some(sf);
            }
        }
    } else if texlike && desc != spv::VK_UNIFORM_TEXEL && ubo_tex_c2_sampler(nm, abi).is_some() {
        if let Some(((treg, toff), s)) = ubo_tex_c2_sampler(nm, abi) {
            if desc == spv::VK_SAMPLER {
                e.kind = abi.kind_samp.clone();
                e.reg = s;
            } else {
                e.kind = abi.kind_tex_ubo.clone();
                e.reg = Some(treg);
                e.off = toff;
            }
        }
    } else if texlike && desc == spv::VK_SAMPLER && sep_sampler_id_ubo(nm).is_some() {
        if let Some((slot, off)) = sep_sampler_id_ubo(nm) {
            e.kind = KIND_SAMP_ID_UBO.to_owned();
            e.reg = Some(slot);
            e.off = off;
        }
    } else if texlike {
        if let Some((t_orig, s, ty)) = decode_tex(nm, abi) {
            if desc == spv::VK_SAMPLER {
                if ty == 3 {
                    e.kind = abi.kind_samp_id.clone();
                    e.reg = const_sampler(nm);
                } else if ty != 0 {
                    e.kind = abi.kind_samp.clone();
                    e.reg = s;
                } else {
                    e.kind = abi.kind_samp_tex.clone();
                    e.reg = t_orig;
                }
            } else {
                let img = re_img_prefix().is_some_and(|re| re.is_match(nm));
                let t = if ty == 2 && !img {
                    sep_sampler_id_tex(nm, abi)
                } else {
                    t_orig
                };
                e.kind = if img {
                    abi.kind_img.clone()
                } else if desc == spv::VK_UNIFORM_TEXEL {
                    abi.kind_tbuf.clone()
                } else {
                    abi.kind_tex.clone()
                };
                e.reg = t;
                if e.kind == abi.kind_tex {
                    if let (Some(reg), Some(Value::Array(fetch1d))) = (e.reg, res.get("fetch1d")) {
                        if fetch1d.iter().any(|v| v.as_i64() == Some(i64::from(reg))) {
                            e.flags |= vk.bf_fetch1d;
                        }
                    }
                }
            }
        } else {
            e.kind = abi.kind_unknown.clone();
        }
    } else {
        e.kind = abi.kind_unknown.clone();
    }

    if desc == spv::VK_COMBINED && (e.kind == abi.kind_tex || e.kind == abi.kind_tex_ubo) {
        let (sk, sr, so) = sampler_half(nm, abi);
        e.skind = Some(sk);
        e.sreg = sr;
        e.soff = Some(so);
    }
    e
}

/// `vk_android_build.py::storage_slots`.
pub fn storage_slots(
    stage: &str,
    binds: &mut [BindingRecord],
    res: &Map<String, Value>,
    abi: &DmshAbi,
    vk: &VkAbi,
) {
    let base = abi.ssbo_base(stage);
    let sbufs: Vec<&Map<String, Value>> = res
        .get("sbufs")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default();
    let mut sb_sorted = sbufs.clone();
    sb_sorted.sort_by_key(|b| b.get("binding").and_then(Value::as_i64).unwrap_or(0));

    let notes_have_gmem_rw = res
        .get("notes")
        .and_then(Value::as_array)
        .is_some_and(|notes| {
            notes.iter().any(|n| {
                n.as_str()
                    .is_some_and(|s| re_gmem_rw_note().is_some_and(|re| re.is_match(s)))
            })
        });

    for e in binds.iter_mut() {
        if e.kind != abi.kind_sbuf {
            continue;
        }
        let b = sbufs
            .iter()
            .copied()
            .find(|x| x.get("binding").and_then(Value::as_u64) == Some(u64::from(e.tbind)))
            .or_else(|| e.index.and_then(|idx| sb_sorted.get(idx).copied()));

        let cb_slot = b.and_then(|x| x.get("cb_slot").and_then(Value::as_i64));
        let cb_offset = b.and_then(|x| x.get("cb_offset").and_then(Value::as_i64));
        let b_flags = b
            .and_then(|x| x.get("flags").and_then(Value::as_u64))
            .unwrap_or(0);
        let off: Option<i64> = match (cb_slot, cb_offset) {
            (Some(0), Some(co)) => Some(co * 4),
            _ => None,
        };

        if cb_slot == Some(abi.gmem_map_cb_slot) && cb_offset == Some(abi.shared_spill_cb_offset) {
            e.kind = abi.kind_shared_spill.clone();
            e.flags |= vk.bf_rw;
            continue;
        }
        if cb_slot == Some(abi.gmem_map_cb_slot) {
            e.kind = if cb_offset == Some(abi.gmem_log_cb_offset) {
                abi.kind_gmem_log.clone()
            } else {
                abi.kind_gmem_map.clone()
            };
            if e.kind == abi.kind_gmem_log || notes_have_gmem_rw {
                e.flags |= vk.bf_rw;
            }
            continue;
        }
        if stage == "cs" {
            if let Some(o) = off {
                let cs_ubo = i64::from(abi.c0_cs_ubo);
                let cs_end = cs_ubo + i64::from(abi.c0_row) * i64::from(abi.c0_cs_ubo_slots);
                if o >= cs_ubo && o < cs_end && (o - cs_ubo) % i64::from(abi.c0_row) == 0 {
                    e.kind = abi.kind_ubo_ptr.clone();
                    e.reg = Some(((o - cs_ubo) / i64::from(abi.c0_row)) as i32);
                    if (b_flags & 1) != 0 {
                        e.flags |= vk.bf_rw;
                    }
                    continue;
                }
            }
        }
        if let (Some(slot), Some(co)) = (cb_slot, cb_offset) {
            if slot >= 3 {
                e.kind = abi.kind_sbuf_ubo.clone();
                e.reg = Some((slot - 3) as i32);
                e.off = (co * 4) as u32;
                if (b_flags & 1) != 0 {
                    e.flags |= vk.bf_rw;
                }
                continue;
            }
        }
        e.reg = match (off, base) {
            (Some(o), Some(bs)) => {
                let diff = o - i64::from(bs);
                let span = i64::from(abi.c0_row) * i64::from(abi.c0_ssbo_slots);
                if diff >= 0 && diff < span && diff % i64::from(abi.c0_row) == 0 {
                    Some((diff / i64::from(abi.c0_row)) as i32)
                } else {
                    None
                }
            }
            _ => None,
        };
        if (b_flags & 1) != 0 {
            e.flags |= vk.bf_rw;
        }
    }
}

/// `vk_android_build.py::dim_byte`.
pub fn dim_byte(d: Option<&spv::ImageDimInfo>, vk: &VkAbi) -> u8 {
    let Some(d) = d else {
        return 0;
    };
    let mut v = (d.dim as u8) & vk.dim_mask;
    if d.array {
        v |= vk.dim_array;
    }
    if d.ms {
        v |= vk.dim_ms;
    }
    if d.depth {
        v |= vk.dim_depth;
    }
    if let Some((_, signed)) = d.int_type {
        v |= if signed != 0 {
            vk.dim_sint
        } else {
            vk.dim_uint
        };
    }
    v
}

pub fn dim_byte_from_json(d: Option<&Value>, vk: &VkAbi) -> u8 {
    let Some(obj) = d.and_then(Value::as_object) else {
        return 0;
    };
    let dim = obj.get("dim").and_then(Value::as_u64).unwrap_or(0) as u8;
    let mut v = dim & vk.dim_mask;
    if obj.get("array").and_then(Value::as_bool).unwrap_or(false) {
        v |= vk.dim_array;
    }
    if obj.get("ms").and_then(Value::as_bool).unwrap_or(false) {
        v |= vk.dim_ms;
    }
    if obj.get("depth").and_then(Value::as_bool).unwrap_or(false) {
        v |= vk.dim_depth;
    }
    if let Some(arr) = obj.get("type").and_then(Value::as_array) {
        let signed = arr.get(1).and_then(Value::as_u64).unwrap_or(0);
        v |= if signed != 0 {
            vk.dim_sint
        } else {
            vk.dim_uint
        };
    }
    v
}

/// Assign Vulkan ABI sets & bindings in `tbind` order (without reordering `binds`)
/// and rewrite decorations in `m` (`vk_android_build.py::place`).
pub fn place(
    stage: &str,
    binds: &mut [BindingRecord],
    m: &mut spv::SpvModule,
    abi: &DmshAbi,
    vk: &VkAbi,
) -> Result<()> {
    let range_stage = vk
        .bind_range_stage(stage)
        .ok_or_else(|| PolarError::InvalidInput(format!("unknown stage {stage:?}")))?;
    let base = u16::from(range_stage) * vk.stage_bindings;
    let mut n: u16 = 0;

    let (atomic, writes): (HashSet<u32>, HashSet<u32>) =
        if binds.iter().any(|e| is_img_kind(&e.kind, abi)) {
            spv::img_usage(m)
        } else {
            (HashSet::new(), HashSet::new())
        };

    // Stable sort indices by `tbind` (matching Python `sorted(binds, key=lambda e: e['tbind'])`).
    let mut order: Vec<usize> = (0..binds.len()).collect();
    order.sort_by_key(|&i| binds[i].tbind);

    for idx in order {
        let e = &mut binds[idx];
        if e.kind == abi.kind_tex_pool || e.kind == abi.kind_samp_pool || e.kind == KIND_IMG_POOL {
            e.set = vk.set_pool;
            e.binding = if e.kind == abi.kind_tex_pool {
                vk.pool_tex_binding
            } else if e.kind == abi.kind_samp_pool {
                vk.pool_samp_binding
            } else if e.desc == spv::VK_STORAGE_IMAGE {
                vk.pool_img_binding
            } else {
                vk.pool_texel_binding
            };
            e.count = if e.kind == abi.kind_tex_pool {
                vk.pool_tex_count
            } else if e.kind == abi.kind_samp_pool {
                vk.pool_samp_count
            } else {
                vk.pool_img_count
            };
        } else {
            if n >= vk.stage_bindings {
                return Err(PolarError::InvalidInput(format!(
                    "more than {} bindings in one stage",
                    vk.stage_bindings
                )));
            }
            e.set = vk.set_draw;
            e.binding = base + n;
            n += 1;
        }
        m.set_binding(e.id, u32::from(e.set), u32::from(e.binding));
        if is_slot_kind(&e.kind, abi) && e.reg.is_none() {
            e.flags |= vk.bf_noslot;
        }
        if is_img_kind(&e.kind, abi) {
            if atomic.contains(&e.id) {
                e.flags |= vk.bf_atomic;
            }
            if writes.contains(&e.id) {
                e.flags |= vk.bf_rw;
            }
        }
    }
    Ok(())
}

/// Ordered entry-point IO locations matching Python `m.io(sc)` insertion order.
pub fn io_ordered(m: &spv::SpvModule, sc: u32) -> Vec<(u32, u32, u32)> {
    let mut out: Vec<(u32, u32, u32)> = Vec::new();
    for vid in m.interface() {
        let Some(&(ptr, c)) = m.vars.get(&vid) else {
            continue;
        };
        if c != sc {
            continue;
        }
        let Some(d) = m.decos.get(&vid) else {
            continue;
        };
        if let Some(loc_vals) = d.get(&spv::DEC_LOCATION) {
            if let (Some(&loc), Ok((_, val_ty))) = (loc_vals.first(), m.pointee(ptr)) {
                if let Some(slot) = out.iter_mut().find(|x| x.0 == loc) {
                    slot.1 = vid;
                    slot.2 = val_ty;
                } else {
                    out.push((loc, vid, val_ty));
                }
            }
        }
    }
    out
}

/// Reflected shader facts (`vk_android_build.py::facts_of`).
#[derive(Debug, Clone)]
pub struct ShaderFacts {
    pub flags: u16,
    pub caps: Vec<String>,
    pub exts: Vec<String>,
    pub vin: Vec<(u32, u8)>,
    pub fout: Vec<(u32, u8)>,
    pub hmma_fns: Vec<String>,
    pub uint_mask: u8,
    pub variants: Vec<u8>,
}

/// `vk_android_build.py::facts_of`.
pub fn facts_of(
    stage: &str,
    m: &spv::SpvModule,
    job: &Map<String, Value>,
    res: &Map<String, Value>,
    iout_opt: Option<&BTreeSet<u32>>,
    vk: &VkAbi,
) -> ShaderFacts {
    let mut caps: Vec<String> = m
        .caps
        .iter()
        .copied()
        .collect::<BTreeSet<u32>>()
        .into_iter()
        .map(spv::cap_name_or_id)
        .collect();
    caps.sort();

    let mut f: u16 = 0;
    if job
        .get("early_fragment_tests")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        f |= vk.f_early_z;
    }
    if res
        .get("notes")
        .and_then(Value::as_array)
        .is_some_and(|notes| {
            notes
                .iter()
                .any(|n| n.as_str().is_some_and(|s| s.contains("FP64 lowered")))
        })
    {
        f |= vk.f_softfloat64;
    }
    if spv::subgroup_used(m) {
        f |= vk.f_subgroup;
    }
    if job.get("tf").is_some_and(|v| !v.is_null()) {
        f |= vk.f_tf;
    }
    for c in &caps {
        match c.as_str() {
            "GeometryShaderPassthroughNV" => f |= vk.f_nv_passthrough,
            "ShaderViewportMaskNV" => f |= vk.f_nv_viewport,
            "FragmentShaderPixelInterlockEXT"
            | "FragmentShaderSampleInterlockEXT"
            | "FragmentShaderShadingRateInterlockEXT" => f |= vk.f_interlock,
            _ => {}
        }
    }
    let fn_map = spv::functions_named(m);
    let mut fn_names: Vec<String> = fn_map.values().cloned().collect();
    if fn_names.iter().any(|n| n == spv::HMMA_NAME) {
        f |= vk.f_hmma;
    }
    if job
        .get("no_facts")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        f |= vk.f_no_facts;
    }

    let ty_class = |t: u32| -> u8 {
        match m.int_type(m.scalar_of(t)) {
            None => vk.type_float,
            Some((_, signed)) => {
                if signed != 0 {
                    vk.type_sint
                } else {
                    vk.type_uint
                }
            }
        }
    };

    let vin: Vec<(u32, u8)> = if stage == "vs" {
        io_ordered(m, spv::SC_INPUT)
            .into_iter()
            .map(|(loc, _, t)| (loc, ty_class(t)))
            .collect()
    } else {
        Vec::new()
    };
    let fout: Vec<(u32, u8)> = if stage == "ps" {
        io_ordered(m, spv::SC_OUTPUT)
            .into_iter()
            .map(|(loc, _, t)| (loc, ty_class(t)))
            .collect()
    } else {
        Vec::new()
    };

    let computed_iout: BTreeSet<u32>;
    let iout: &BTreeSet<u32> = match iout_opt {
        Some(s) => s,
        None => {
            computed_iout = if stage == "ps" {
                spv::int_outputs(m)
            } else {
                BTreeSet::new()
            };
            &computed_iout
        }
    };
    let non_float_fout: BTreeSet<u32> = fout
        .iter()
        .filter(|&&(_, tc)| tc != vk.type_float)
        .map(|&(loc, _)| loc)
        .collect();
    if iout.iter().any(|l| !non_float_fout.contains(l)) {
        f |= vk.f_int_out;
    }

    let exts: Vec<String> = m
        .exts
        .iter()
        .cloned()
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect();
    fn_names.retain(|n| n.to_ascii_lowercase().contains("mma"));
    fn_names.sort();

    ShaderFacts {
        flags: f,
        caps,
        exts,
        vin,
        fout,
        hmma_fns: fn_names,
        uint_mask: 0,
        variants: Vec::new(),
    }
}

/// `vk_android_build.py::drv_reads` (preserving `binds` order).
pub fn drv_reads(
    binds: &[BindingRecord],
    m: &spv::SpvModule,
    abi: &DmshAbi,
) -> Vec<(String, Vec<u32>, bool)> {
    let mut out: Vec<(String, Vec<u32>, bool)> = Vec::new();
    for e in binds {
        if e.kind == abi.kind_drvcb {
            let key = match e.reg {
                Some(r) => r.to_string(),
                None => "None".to_owned(),
            };
            let (rows, dyn_idx) = spv::block_rows(m, e.id);
            if let Some(slot) = out.iter_mut().find(|x| x.0 == key) {
                slot.1 = rows;
                slot.2 = dyn_idx;
            } else {
                out.push((key, rows, dyn_idx));
            }
        }
    }
    out
}

/// GLSLC domain shader tessellation mode (`vk_android_build.py::tess_mode_of`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TessMode {
    pub prim: &'static str,
    pub spacing: &'static str,
    pub cw: bool,
    pub point: bool,
}

/// `vk_android_build.py::tess_mode_of`.
pub fn tess_mode_of(stage: &str, rec: &[u8], log: Option<&LogSink>) -> Option<TessMode> {
    if stage != "ds" {
        return None;
    }
    let ci = memmem::find(rec, &[0x34, 0x12, 0x76, 0x98])?;
    let ctl = &rec[ci..];
    if ampere::is_nvn2(ctl) || ctl.len() < 0x748 {
        return None;
    }
    let u32_at =
        |o: usize| -> u32 { u32::from_le_bytes([ctl[o], ctl[o + 1], ctl[o + 2], ctl[o + 3]]) };
    let prim_v = u32_at(0x738);
    let spac_v = u32_at(0x73c);
    let pt_v = u32_at(0x740);
    let ord_v = u32_at(0x744);
    if prim_v == 0 && spac_v == 0 && ord_v == 0 {
        return None;
    }
    let prim = match prim_v {
        0x0004 => Some("triangles"),
        0x0007 => Some("quads"),
        0x8E7A => Some("isolines"),
        _ => None,
    };
    let spacing = match spac_v {
        0x0202 => Some("equal"),
        0x8E7B => Some("fractional_odd"),
        0x8E7C => Some("fractional_even"),
        _ => None,
    };
    let cw = match ord_v {
        0x0900 => Some(true),
        0x0901 => Some(false),
        _ => None,
    };
    match (prim, spacing, cw) {
        (Some(p), Some(s), Some(c)) => Some(TessMode {
            prim: p,
            spacing: s,
            cw: c,
            point: pt_v != 0,
        }),
        _ => {
            if let Some(sink) = log {
                let _ = sink.emit_red(&format!(
                    "unknown GLSLC tess mode: prim={prim_v:#x} spacing={spac_v:#x} point={pt_v:#x} order={ord_v:#x}"
                ));
            }
            None
        }
    }
}

/// Output of [`ps_variants`]: `(extra_modules, uint_mask, int_outputs)`.
pub type PsVariantsResult = (Vec<(u8, Vec<u8>)>, u8, BTreeSet<u32>);

/// Generate extra pixel shader variants (`MOD_UINT`, `MOD_UINT_MIXED`, `MOD_DUAL`)
/// matching `vk_android_build.py::ps_variants`.
pub fn ps_variants(
    key: &str,
    m: &spv::SpvModule,
    dual_want: &HashSet<String>,
    vk: &VkAbi,
) -> Result<PsVariantsResult> {
    let mut out = Vec::new();
    let mut mask: u8 = 0;
    let fl: BTreeSet<u32> = spv::io(m, spv::SC_OUTPUT)
        .into_iter()
        .filter(|&(_, (_, t))| m.int_type(m.scalar_of(t)).is_none())
        .map(|(loc, _)| loc)
        .collect();
    let iout = spv::int_outputs(m);
    let from_int: BTreeSet<u32> = iout.intersection(&fl).copied().collect();
    if !from_int.is_empty() || !spv::const_written_outputs(m).is_empty() {
        let mut u = m.clone();
        let fl_vec: Vec<u32> = fl.iter().copied().collect();
        let done = spv::retype_outputs(&mut u, &fl_vec)
            .map_err(|e| PolarError::InvalidInput(format!("retype_outputs: {e}")))?;
        if !done.is_empty() {
            out.push((vk.mod_uint, u.to_bytes()));
        }
        if !from_int.is_empty() && fl.difference(&from_int).next().is_some() {
            let mut u2 = m.clone();
            let fi_vec: Vec<u32> = from_int.iter().copied().collect();
            let done2 = spv::retype_outputs(&mut u2, &fi_vec)
                .map_err(|e| PolarError::InvalidInput(format!("retype_outputs mixed: {e}")))?;
            if !done2.is_empty() {
                out.push((vk.mod_uint_mixed, u2.to_bytes()));
                mask = done2
                    .iter()
                    .filter(|&&l| l < 8)
                    .fold(0u8, |acc, &l| acc | (1u8 << l));
            }
        }
    }
    if dual_want.contains(key) {
        let mut d = m.clone();
        if spv::dual_source(&mut d) {
            out.push((vk.mod_dual, d.to_bytes()));
        }
    }
    Ok((out, mask, iout))
}

/// `vk_android_build.py::tf_strides`.
pub fn tf_strides(refl: &Value, vk: &VkAbi) -> u32 {
    let Some(tf_arr) = refl.get("tf").and_then(Value::as_array) else {
        return 0;
    };
    let has_tf_mod = refl
        .get("variants")
        .and_then(Value::as_array)
        .is_some_and(|vs| vs.iter().any(|v| v.as_u64() == Some(u64::from(vk.mod_tf))));
    if !has_tf_mod {
        return 0;
    }
    let mut acc: u32 = 0;
    for (b, item) in tf_arr.iter().enumerate() {
        if let Some(stride) = item
            .as_object()
            .and_then(|o| o.get("stride"))
            .and_then(Value::as_u64)
        {
            acc |= ((stride as u32) / 4) << (8 * b);
        }
    }
    acc
}

/// Pack `(entry_64B, binds_bytes, c1_bytes)` from a JSON reflection (`vk_android_build.py::entry_parts`).
pub fn entry_parts(
    key: &str,
    refl: &Value,
    nmods: u8,
    abi: &DmshAbi,
    vk: &VkAbi,
) -> Result<([u8; 64], Vec<u8>, Vec<u8>)> {
    if refl.get("reused").is_some_and(|v| !v.is_null()) {
        let lib_obj = refl.get("lib").and_then(Value::as_object).ok_or_else(|| {
            PolarError::InvalidInput(format!("{key}: reused reflection missing lib object"))
        })?;
        let e_vec = hex_decode(lib_obj.get("entry").and_then(Value::as_str).unwrap_or(""))?;
        if e_vec.len() != 64 {
            return Err(PolarError::InvalidInput(format!(
                "{key}: reused entry length {} != 64",
                e_vec.len()
            )));
        }
        let mut entry = [0u8; 64];
        entry.copy_from_slice(&e_vec);
        let binds = hex_decode(lib_obj.get("binds").and_then(Value::as_str).unwrap_or(""))?;
        let c1 = hex_decode(lib_obj.get("c1").and_then(Value::as_str).unwrap_or(""))?;
        return Ok((entry, binds, c1));
    }

    let mut binds = Vec::new();
    let bind_list = refl
        .get("bindings")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    binds.reserve(bind_list.len() * vk.bind_size);
    for b in bind_list {
        let kind_s = b.get("kind").and_then(Value::as_str).unwrap_or("?");
        let kn = kind_num(kind_s, abi, vk)?;
        let desc = b.get("desc").and_then(Value::as_u64).unwrap_or(0) as u8;
        let binding = b.get("binding").and_then(Value::as_u64).unwrap_or(0) as u16;
        let set = b.get("set").and_then(Value::as_u64).unwrap_or(0) as u8;
        let flags = b.get("flags").and_then(Value::as_u64).unwrap_or(0) as u8;
        let raw_count = b.get("count").and_then(Value::as_u64).unwrap_or(0);
        let count = if set == vk.set_pool {
            0u16
        } else {
            raw_count.min(0xFFFF) as u16
        };
        let reg = b
            .get("reg")
            .and_then(Value::as_i64)
            .map_or(-1i16, |v| v as i16);
        let off = b.get("off").and_then(Value::as_u64).unwrap_or(0) as u16;
        let skind = match b.get("skind").and_then(Value::as_str) {
            Some(sk) if !sk.is_empty() => kind_num(sk, abi, vk)?,
            _ => 0,
        };
        let dim = dim_byte_from_json(b.get("dim"), vk);
        let sreg = b
            .get("sreg")
            .and_then(Value::as_i64)
            .map_or(-1i16, |v| v as i16);
        let soff = b
            .get("soff")
            .and_then(Value::as_u64)
            .map_or(0xFFFFu16, |v| v as u16);
        let bytes = b.get("bytes").and_then(Value::as_u64).unwrap_or(0) as u32;
        binds.extend_from_slice(&pack_bind(
            kn, desc, binding, set, flags, count, reg, off, skind, dim, sreg, soff, bytes,
        ));
    }

    let c1 = hex_decode(refl.get("c1").and_then(Value::as_str).unwrap_or(""))?;
    let mut vin_mask: u32 = 0;
    let mut vin_types: u64 = 0;
    if let Some(vin_obj) = refl.get("vin").and_then(Value::as_object) {
        for (k, v) in vin_obj {
            if let (Ok(loc), Some(t)) = (k.parse::<u32>(), v.as_u64()) {
                if loc < 32 {
                    vin_mask |= 1u32 << loc;
                    vin_types |= t << (2 * loc);
                }
            }
        }
    }
    let mut fout_mask: u8 = 0;
    let mut fout_types: u16 = 0;
    if let Some(fout_obj) = refl.get("fout").and_then(Value::as_object) {
        for (k, v) in fout_obj {
            if let (Ok(loc), Some(t)) = (k.parse::<u32>(), v.as_u64()) {
                if loc < 8 {
                    fout_mask |= 1u8 << loc;
                    fout_types |= (t as u16) << (2 * loc);
                }
            }
        }
    }
    let mut local = [1u16; 3];
    if let Some(loc_arr) = refl.get("local").and_then(Value::as_array) {
        for (i, v) in loc_arr.iter().take(3).enumerate() {
            local[i] = v.as_u64().unwrap_or(1) as u16;
        }
    }
    let stage_s = refl.get("stage").and_then(Value::as_str).unwrap_or("");
    let stage = vk
        .stage_num(stage_s)
        .ok_or_else(|| PolarError::InvalidInput(format!("{key}: unknown stage {stage_s:?}")))?;
    let flags = refl.get("flags").and_then(Value::as_u64).unwrap_or(0) as u16;
    let uint_mask = refl.get("uint_mask").and_then(Value::as_u64).unwrap_or(0) as u8;
    let shared = if stage_s == "vs" {
        tf_strides(refl, vk)
    } else {
        refl.get("shared").and_then(Value::as_u64).unwrap_or(0) as u32
    };
    let key_u = u64::from_str_radix(key, 16)
        .map_err(|_| PolarError::InvalidInput(format!("invalid hex shader key {key:?}")))?;
    let entry = pack_entry(
        key_u,
        vin_types,
        stage,
        nmods,
        flags,
        0,
        0,
        bind_list.len() as u16,
        fout_types,
        local,
        fout_mask,
        uint_mask,
        shared,
        0,
        c1.len() as u32,
        vin_mask,
    );
    Ok((entry, binds, c1))
}

fn tf_strides_from_val(tf_val: Option<&Value>, variants: &[u8], vk: &VkAbi) -> u32 {
    let Some(tf_arr) = tf_val.and_then(Value::as_array) else {
        return 0;
    };
    if !variants.contains(&vk.mod_tf) {
        return 0;
    }
    let mut acc: u32 = 0;
    for (b, item) in tf_arr.iter().enumerate() {
        if let Some(stride) = item
            .as_object()
            .and_then(|o| o.get("stride"))
            .and_then(Value::as_u64)
        {
            acc |= ((stride as u32) / 4) << (8 * b);
        }
    }
    acc
}

/// Pack `(entry_64B, binds_bytes, c1_bytes)` directly from in-memory Rust reflection structs,
/// avoiding the `format_fresh_refl_json` -> `serde_json::from_str` round-trip in `finish_one`.
///
/// Guaranteed bit-identical to [`entry_parts`] on the JSON produced by [`format_fresh_refl_json`].
#[allow(clippy::too_many_arguments)]
pub fn entry_parts_direct(
    key: &str,
    stage_s: &str,
    bind_list: &[BindingRecord],
    fa: &ShaderFacts,
    c1: &[u8],
    local_in: &[u64],
    shared_in: u64,
    tf_val: Option<&Value>,
    nmods: u8,
    abi: &DmshAbi,
    vk: &VkAbi,
) -> Result<([u8; 64], Vec<u8>, Vec<u8>)> {
    let mut binds = Vec::with_capacity(bind_list.len() * vk.bind_size);
    for b in bind_list {
        let kn = kind_num(&b.kind, abi, vk)?;
        let desc = b.desc as u8;
        let count = if b.set == vk.set_pool {
            0u16
        } else {
            b.count.min(0xFFFF) as u16
        };
        let reg = b.reg.map_or(-1i16, |v| v as i16);
        let off = b.off as u16;
        let skind = match b.skind.as_deref() {
            Some(sk) if !sk.is_empty() => kind_num(sk, abi, vk)?,
            _ => 0,
        };
        let dim = dim_byte(b.dim.as_ref(), vk);
        let sreg = b.sreg.map_or(-1i16, |v| v as i16);
        let soff = b.soff.map_or(0xFFFFu16, |v| v as u16);
        let bytes = b.bytes.unwrap_or(0);
        binds.extend_from_slice(&pack_bind(
            kn, desc, b.binding, b.set, b.flags, count, reg, off, skind, dim, sreg, soff, bytes,
        ));
    }

    let mut vin_mask: u32 = 0;
    let mut vin_types: u64 = 0;
    for &(loc, t) in &fa.vin {
        if loc < 32 {
            vin_mask |= 1u32 << loc;
            vin_types |= u64::from(t) << (2 * loc);
        }
    }
    let mut fout_mask: u8 = 0;
    let mut fout_types: u16 = 0;
    for &(loc, t) in &fa.fout {
        if loc < 8 {
            fout_mask |= 1u8 << loc;
            fout_types |= u16::from(t) << (2 * loc);
        }
    }
    let mut local = [1u16; 3];
    for (i, &v) in local_in.iter().take(3).enumerate() {
        local[i] = v as u16;
    }
    let stage = vk
        .stage_num(stage_s)
        .ok_or_else(|| PolarError::InvalidInput(format!("{key}: unknown stage {stage_s:?}")))?;
    let shared = if stage_s == "vs" {
        tf_strides_from_val(tf_val, &fa.variants, vk)
    } else {
        shared_in as u32
    };
    let key_u = u64::from_str_radix(key, 16)
        .map_err(|_| PolarError::InvalidInput(format!("invalid hex shader key {key:?}")))?;
    let entry = pack_entry(
        key_u,
        vin_types,
        stage,
        nmods,
        fa.flags,
        0,
        0,
        bind_list.len() as u16,
        fout_types,
        local,
        fout_mask,
        fa.uint_mask,
        shared,
        0,
        c1.len() as u32,
        vin_mask,
    );
    Ok((entry, binds, c1.to_vec()))
}

// ---- Exact Python-order JSON serialization for refl, index.json, and _vk_build.json ----

/// `hmma_lds` value in `refl`: Python emits `false` for non-compute stages and an integer count
/// (`0`, `1`, ...) for compute stages (`stage == 'cs' and spv.hmma_lds(m)`).
#[derive(Debug, Clone, Copy)]
pub enum HmmaVal {
    False,
    Count(usize),
}

fn push_json_str(out: &mut String, s: &str) {
    if let Ok(q) = serde_json::to_string(s) {
        out.push_str(&q);
    }
}

fn push_json_str_slice(out: &mut String, items: &[String]) {
    out.push('[');
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_str(out, s);
    }
    out.push(']');
}

fn push_json_u32_slice(out: &mut String, items: &[u32]) {
    out.push('[');
    for (i, v) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&v.to_string());
    }
    out.push(']');
}

fn push_json_u8_slice(out: &mut String, items: &[u8]) {
    out.push('[');
    for (i, v) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&v.to_string());
    }
    out.push(']');
}

fn push_json_dim(out: &mut String, dim: Option<&spv::ImageDimInfo>) {
    let Some(d) = dim else {
        out.push_str("null");
        return;
    };
    // Exact key order from vk_android_spv.py::resources(): dim, depth, array, ms, type
    out.push_str("{\"dim\":");
    out.push_str(&d.dim.to_string());
    out.push_str(",\"depth\":");
    out.push_str(if d.depth { "true" } else { "false" });
    out.push_str(",\"array\":");
    out.push_str(if d.array { "true" } else { "false" });
    out.push_str(",\"ms\":");
    out.push_str(if d.ms { "true" } else { "false" });
    out.push_str(",\"type\":");
    match d.int_type {
        None => out.push_str("null"),
        Some((w, s)) => out.push_str(&format!("[{w},{s}]")),
    }
    out.push('}');
}

fn push_json_binding(out: &mut String, b: &BindingRecord) {
    // Exact key order from vk_android_build.py::classify() + place() + finish() (excluding id, tbind, index):
    // name, desc, count, reg, off, skind, sreg, soff, flags, dim, kind, set, binding, [bytes]
    out.push_str("{\"name\":");
    push_json_str(out, &b.name);
    out.push_str(",\"desc\":");
    out.push_str(&b.desc.to_string());
    out.push_str(",\"count\":");
    out.push_str(&b.count.to_string());
    out.push_str(",\"reg\":");
    match b.reg {
        Some(r) => out.push_str(&r.to_string()),
        None => out.push_str("null"),
    }
    out.push_str(",\"off\":");
    out.push_str(&b.off.to_string());
    out.push_str(",\"skind\":");
    match &b.skind {
        Some(sk) => push_json_str(out, sk),
        None => out.push_str("null"),
    }
    out.push_str(",\"sreg\":");
    match b.sreg {
        Some(sr) => out.push_str(&sr.to_string()),
        None => out.push_str("null"),
    }
    out.push_str(",\"soff\":");
    match b.soff {
        Some(so) => out.push_str(&so.to_string()),
        None => out.push_str("null"),
    }
    out.push_str(",\"flags\":");
    out.push_str(&b.flags.to_string());
    out.push_str(",\"dim\":");
    push_json_dim(out, b.dim.as_ref());
    out.push_str(",\"kind\":");
    push_json_str(out, &b.kind);
    out.push_str(",\"set\":");
    out.push_str(&b.set.to_string());
    out.push_str(",\"binding\":");
    out.push_str(&b.binding.to_string());
    if let Some(bytes) = b.bytes {
        out.push_str(",\"bytes\":");
        out.push_str(&bytes.to_string());
    }
    out.push('}');
}

/// Serialize a fresh shader reflection into compact JSON matching `vk_android_build.py::finish()`
/// exact key insertion order.
#[allow(clippy::too_many_arguments)]
pub fn format_fresh_refl_json(
    key: &str,
    stage: &str,
    source: &str,
    pc_paired: &str,
    c1_hex: &str,
    local: &[u64],
    shared: u64,
    notes: &[String],
    vs_pad: &[u32],
    mesh_raw: Option<&str>,
    ps_prim: &[u32],
    caps_dropped: &[String],
    caps_added: &[String],
    precise: usize,
    hmma: HmmaVal,
    drv: &[(String, Vec<u32>, bool)],
    tf_raw: Option<&str>,
    tess_mode: Option<&TessMode>,
    fa: &ShaderFacts,
    binds: &[BindingRecord],
) -> String {
    let mut out = String::with_capacity(1024);
    out.push_str("{\"key\":");
    push_json_str(&mut out, key);
    out.push_str(",\"stage\":");
    push_json_str(&mut out, stage);
    out.push_str(",\"source\":");
    push_json_str(&mut out, source);
    out.push_str(",\"pc_paired\":");
    push_json_str(&mut out, pc_paired);
    out.push_str(",\"c1\":");
    push_json_str(&mut out, c1_hex);
    out.push_str(",\"local\":[");
    for (i, v) in local.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&v.to_string());
    }
    out.push_str("],\"shared\":");
    out.push_str(&shared.to_string());
    out.push_str(",\"notes\":");
    push_json_str_slice(&mut out, notes);
    out.push_str(",\"vs_pad\":");
    push_json_u32_slice(&mut out, vs_pad);
    out.push_str(",\"mesh\":");
    out.push_str(mesh_raw.unwrap_or("null"));
    out.push_str(",\"ps_prim\":");
    push_json_u32_slice(&mut out, ps_prim);
    out.push_str(",\"caps_dropped\":");
    push_json_str_slice(&mut out, caps_dropped);
    out.push_str(",\"caps_added\":");
    push_json_str_slice(&mut out, caps_added);
    out.push_str(",\"precise\":");
    out.push_str(&precise.to_string());
    out.push_str(",\"hmma_lds\":");
    match hmma {
        HmmaVal::False => out.push_str("false"),
        HmmaVal::Count(n) => out.push_str(&n.to_string()),
    }
    out.push_str(",\"drv_reads\":{");
    for (i, (bank, offs, is_dyn)) in drv.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_str(&mut out, bank);
        out.push_str(":{\"offsets\":");
        push_json_u32_slice(&mut out, offs);
        out.push_str(",\"dynamic\":");
        out.push_str(if *is_dyn { "true" } else { "false" });
        out.push('}');
    }
    out.push_str("},\"tf\":");
    out.push_str(tf_raw.unwrap_or("null"));
    if let Some(tm) = tess_mode {
        out.push_str(",\"tess_mode\":{\"prim\":");
        push_json_str(&mut out, tm.prim);
        out.push_str(",\"spacing\":");
        push_json_str(&mut out, tm.spacing);
        out.push_str(",\"cw\":");
        out.push_str(if tm.cw { "true" } else { "false" });
        out.push_str(",\"point\":");
        out.push_str(if tm.point { "true" } else { "false" });
        out.push('}');
    }
    out.push_str(",\"flags\":");
    out.push_str(&fa.flags.to_string());
    out.push_str(",\"caps\":");
    push_json_str_slice(&mut out, &fa.caps);
    out.push_str(",\"exts\":");
    push_json_str_slice(&mut out, &fa.exts);
    out.push_str(",\"vin\":{");
    for (i, &(loc, ty)) in fa.vin.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!("\"{loc}\":{ty}"));
    }
    out.push_str("},\"fout\":{");
    for (i, &(loc, ty)) in fa.fout.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!("\"{loc}\":{ty}"));
    }
    out.push_str("},\"hmma_fns\":");
    push_json_str_slice(&mut out, &fa.hmma_fns);
    out.push_str(",\"uint_mask\":");
    out.push_str(&fa.uint_mask.to_string());
    out.push_str(",\"variants\":");
    push_json_u8_slice(&mut out, &fa.variants);
    out.push_str(",\"bindings\":[");
    for (i, b) in binds.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_binding(&mut out, b);
    }
    out.push_str("]}");
    out
}

/// Format a reused (delta-kept) reflection JSON matching `vk_android_build.py::_reuse`.
pub fn format_reused_refl_json(
    stage: &str,
    reused_version: &str,
    entry_hex: &str,
    binds_hex: &str,
    c1_hex: &str,
) -> String {
    let mut out = String::with_capacity(256 + entry_hex.len() + binds_hex.len() + c1_hex.len());
    out.push_str("{\"stage\":");
    push_json_str(&mut out, stage);
    out.push_str(",\"reused\":");
    push_json_str(&mut out, reused_version);
    out.push_str(",\"lib\":{\"entry\":");
    push_json_str(&mut out, entry_hex);
    out.push_str(",\"binds\":");
    push_json_str(&mut out, binds_hex);
    out.push_str(",\"c1\":");
    push_json_str(&mut out, c1_hex);
    out.push_str("}}");
    out
}

/// Order-preserving lightweight JSON AST used to inject `"kind_num"` into `index.json`
/// bindings without disturbing key order read from `<RES>/<key>.r`.
#[derive(Debug, Clone)]
enum OJson {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<OJson>),
    Obj(Vec<(String, OJson)>),
}

struct OParser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> OParser<'a> {
    fn skip_ws(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }

    fn parse_val(&mut self) -> Option<OJson> {
        self.skip_ws();
        let c = *self.b.get(self.i)?;
        match c {
            b'"' => self.parse_str().map(OJson::Str),
            b'{' => self.parse_obj(),
            b'[' => self.parse_arr(),
            b't' => {
                if self.b.get(self.i..self.i + 4) == Some(b"true") {
                    self.i += 4;
                    Some(OJson::Bool(true))
                } else {
                    None
                }
            }
            b'f' => {
                if self.b.get(self.i..self.i + 5) == Some(b"false") {
                    self.i += 5;
                    Some(OJson::Bool(false))
                } else {
                    None
                }
            }
            b'n' => {
                if self.b.get(self.i..self.i + 4) == Some(b"null") {
                    self.i += 4;
                    Some(OJson::Null)
                } else {
                    None
                }
            }
            _ => {
                let start = self.i;
                while self.i < self.b.len()
                    && !matches!(
                        self.b[self.i],
                        b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n'
                    )
                {
                    self.i += 1;
                }
                if self.i > start {
                    std::str::from_utf8(&self.b[start..self.i])
                        .ok()
                        .map(|s| OJson::Num(s.to_owned()))
                } else {
                    None
                }
            }
        }
    }

    fn parse_str(&mut self) -> Option<String> {
        if *self.b.get(self.i)? != b'"' {
            return None;
        }
        let start = self.i;
        self.i += 1;
        while self.i < self.b.len() {
            match self.b[self.i] {
                b'\\' => self.i += 2,
                b'"' => {
                    self.i += 1;
                    let raw = std::str::from_utf8(&self.b[start..self.i]).ok()?;
                    return serde_json::from_str::<String>(raw).ok();
                }
                _ => self.i += 1,
            }
        }
        None
    }

    fn parse_arr(&mut self) -> Option<OJson> {
        self.i += 1;
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            if *self.b.get(self.i)? == b']' {
                self.i += 1;
                return Some(OJson::Arr(items));
            }
            items.push(self.parse_val()?);
            self.skip_ws();
            match *self.b.get(self.i)? {
                b',' => self.i += 1,
                b']' => {
                    self.i += 1;
                    return Some(OJson::Arr(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_obj(&mut self) -> Option<OJson> {
        self.i += 1;
        let mut entries = Vec::new();
        loop {
            self.skip_ws();
            if *self.b.get(self.i)? == b'}' {
                self.i += 1;
                return Some(OJson::Obj(entries));
            }
            let k = self.parse_str()?;
            self.skip_ws();
            if *self.b.get(self.i)? != b':' {
                return None;
            }
            self.i += 1;
            let v = self.parse_val()?;
            entries.push((k, v));
            self.skip_ws();
            match *self.b.get(self.i)? {
                b',' => self.i += 1,
                b'}' => {
                    self.i += 1;
                    return Some(OJson::Obj(entries));
                }
                _ => return None,
            }
        }
    }
}

impl OJson {
    fn write_compact(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Self::Num(n) => out.push_str(n),
            Self::Str(s) => push_json_str(out, s),
            Self::Arr(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_compact(out);
                }
                out.push(']');
            }
            Self::Obj(entries) => {
                out.push('{');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    push_json_str(out, k);
                    out.push(':');
                    v.write_compact(out);
                }
                out.push('}');
            }
        }
    }
}

/// Inject `"kind_num"` into every binding in a raw reflection JSON object while preserving
/// exact key insertion order (matching `vk_android_build.py` `index.json` output).
pub fn inject_kind_num(raw_refl: &str, abi: &DmshAbi, vk: &VkAbi) -> Result<String> {
    let mut parser = OParser {
        b: raw_refl.as_bytes(),
        i: 0,
    };
    let mut root = parser
        .parse_val()
        .ok_or_else(|| PolarError::InvalidInput("invalid refl JSON for index.json".to_owned()))?;
    if let OJson::Obj(ref mut entries) = root {
        for (k, v) in entries.iter_mut() {
            if k == "bindings" {
                if let OJson::Arr(ref mut arr) = v {
                    for b in arr.iter_mut() {
                        if let OJson::Obj(ref mut bfields) = b {
                            let kind_str = bfields
                                .iter()
                                .find(|(fk, _)| fk == "kind")
                                .and_then(|(_, fv)| match fv {
                                    OJson::Str(s) => Some(s.as_str()),
                                    _ => None,
                                })
                                .unwrap_or("?");
                            let kn = kind_num(kind_str, abi, vk)?;
                            if let Some(slot) = bfields.iter_mut().find(|(fk, _)| fk == "kind_num")
                            {
                                slot.1 = OJson::Num(kn.to_string());
                            } else {
                                bfields.push(("kind_num".to_owned(), OJson::Num(kn.to_string())));
                            }
                        }
                    }
                }
            }
        }
    }
    let mut out = String::with_capacity(raw_refl.len() + 64);
    root.write_compact(&mut out);
    Ok(out)
}

/// Stream `index.json` directly into a writer (`separators=(',', ':')`, no trailing newline)
/// in exact Python key order without buffering the full document in memory.
pub fn write_index_json<W, F>(
    w: &mut W,
    chain: &str,
    vk_chain: &str,
    game: &str,
    inputs: &str,
    mut write_entries: F,
) -> Result<()>
where
    W: std::io::Write,
    F: FnMut(&mut IndexJsonWriter<'_, W>) -> Result<()>,
{
    let mut head = String::with_capacity(128);
    head.push_str("{\"chain\":");
    push_json_str(&mut head, chain);
    head.push_str(",\"vk_chain\":");
    push_json_str(&mut head, vk_chain);
    head.push_str(",\"game\":");
    push_json_str(&mut head, game);
    head.push_str(",\"inputs\":");
    push_json_str(&mut head, inputs);
    head.push_str(",\"shaders\":{");
    w.write_all(head.as_bytes())
        .map_err(|e| PolarError::io("writing index.json header", e))?;
    let mut ew = IndexJsonWriter { w, first: true };
    write_entries(&mut ew)?;
    w.write_all(b"}}")
        .map_err(|e| PolarError::io("writing index.json trailer", e))?;
    Ok(())
}

/// Streaming entry writer for [`write_index_json`].
pub struct IndexJsonWriter<'a, W: std::io::Write> {
    w: &'a mut W,
    first: bool,
}

impl<W: std::io::Write> IndexJsonWriter<'_, W> {
    pub fn write_entry(&mut self, key: &str, refl_json: &str) -> Result<()> {
        let mut prefix = String::with_capacity(key.len() + 4);
        if !self.first {
            prefix.push(',');
        }
        self.first = false;
        push_json_str(&mut prefix, key);
        prefix.push(':');
        self.w
            .write_all(prefix.as_bytes())
            .and_then(|()| self.w.write_all(refl_json.as_bytes()))
            .map_err(|e| PolarError::io("writing index.json entry", e))
    }
}

/// Format `index.json` compactly (`separators=(',', ':')`, no trailing newline) in exact
/// Python key order.
pub fn format_index_json(
    chain: &str,
    vk_chain: &str,
    game: &str,
    inputs: &str,
    shaders: &[(String, String)],
) -> String {
    let cap: usize = 128
        + shaders
            .iter()
            .map(|(k, v)| k.len() + v.len() + 4)
            .sum::<usize>();
    let mut out = String::with_capacity(cap);
    out.push_str("{\"chain\":");
    push_json_str(&mut out, chain);
    out.push_str(",\"vk_chain\":");
    push_json_str(&mut out, vk_chain);
    out.push_str(",\"game\":");
    push_json_str(&mut out, game);
    out.push_str(",\"inputs\":");
    push_json_str(&mut out, inputs);
    out.push_str(",\"shaders\":{");
    for (i, (k, refl_json)) in shaders.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_str(&mut out, k);
        out.push(':');
        out.push_str(refl_json);
    }
    out.push_str("}}");
    out
}

/// Format `_vk_build.json` with Python's default `json.dump` separators (`", "`, `": "`),
/// exact key order (`key`, `st`, `err`), no trailing newline.
pub fn format_vk_build_json(rows: &[(String, String, String)]) -> String {
    let mut out = String::with_capacity(2 + rows.len() * 48);
    out.push('[');
    for (i, (k, st, err)) in rows.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str("{\"key\": ");
        push_json_str(&mut out, k);
        out.push_str(", \"st\": ");
        push_json_str(&mut out, st);
        out.push_str(", \"err\": ");
        push_json_str(&mut out, err);
        out.push('}');
    }
    out.push(']');
    out
}

/// Helper for formatting `mesh` or `tf` values from `serde_json::Value` compactly with exact
/// Python order (or `None` when null/absent).
pub fn compact_optional_json(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if v.is_null() {
        return None;
    }
    serde_json::to_string(v).ok()
}

/// Extract raw JSON field from a `<key>.res.json` file (e.g. `"mesh"`) preserving exact
/// translator key ordering.
pub fn raw_res_json_field(res_bytes: &[u8], field: &str) -> Option<String> {
    let text = std::str::from_utf8(res_bytes).ok()?;
    let mut p = OParser {
        b: text.as_bytes(),
        i: 0,
    };
    let OJson::Obj(entries) = p.parse_val()? else {
        return None;
    };
    for (k, v) in entries {
        if k == field {
            if matches!(v, OJson::Null) {
                return None;
            }
            let mut out = String::new();
            v.write_compact(&mut out);
            return Some(out);
        }
    }
    None
}

/// Format `tf_layout` slice directly to compact JSON preserving exact key order (`stride`, `outputs`).
pub fn format_tf_json(tf: &[Option<crate::borrowed::TfLayoutStream>]) -> String {
    let mut out = String::from("[");
    for (i, item) in tf.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        match item {
            None => out.push_str("[]"),
            Some(st) => {
                out.push_str("{\"stride\":");
                out.push_str(&st.stride.to_string());
                out.push_str(",\"outputs\":[");
                for (j, &(loc, cnt)) in st.outputs.iter().enumerate() {
                    if j > 0 {
                        out.push(',');
                    }
                    out.push_str(&format!("[{loc},{cnt}]"));
                }
                out.push_str("]}");
            }
        }
    }
    out.push(']');
    out
}

/// Parse `tf` from a JSON job object back to compact JSON preserving Python order (`stride`, `outputs`).
pub fn format_tf_value_json(val: Option<&Value>) -> Option<String> {
    let arr = val?.as_array()?;
    let mut out = String::from("[");
    for (i, item) in arr.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        if let Some(obj) = item.as_object() {
            let stride = obj.get("stride").and_then(Value::as_u64).unwrap_or(0);
            out.push_str("{\"stride\":");
            out.push_str(&stride.to_string());
            out.push_str(",\"outputs\":[");
            if let Some(outs) = obj.get("outputs").and_then(Value::as_array) {
                for (j, pair) in outs.iter().enumerate() {
                    if j > 0 {
                        out.push(',');
                    }
                    if let Some(pa) = pair.as_array() {
                        let a = pa.first().and_then(Value::as_u64).unwrap_or(0);
                        let b = pa.get(1).and_then(Value::as_u64).unwrap_or(0);
                        out.push_str(&format!("[{a},{b}]"));
                    }
                }
            }
            out.push_str("]}");
        } else {
            out.push_str("[]");
        }
    }
    out.push(']');
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::borrowed::hex_lower;
    use crate::chain;
    use serde_json::json;

    #[test]
    fn entry_parts_direct_matches_json_roundtrip_across_all_stages_and_features() {
        let repo = chain::default_repo_root();
        let abi = DmshAbi::load(repo.join("dm/gfx/nvn/dmsh_abi.h")).expect("abi");
        let vk = VkAbi::load(repo.join("dm/gfx/nvn/dmsh_abi_vk.h")).expect("vk abi");

        let make_bind = |kind: &str,
                         set: u8,
                         binding: u16,
                         count: u32,
                         skind: Option<&str>,
                         dim: Option<spv::ImageDimInfo>,
                         bytes: Option<u32>| BindingRecord {
            name: format!("b_{binding}"),
            desc: 1,
            count,
            reg: Some(binding as i32),
            off: binding as u32 * 16,
            skind: skind.map(str::to_owned),
            sreg: skind.map(|_| 3),
            soff: skind.map(|_| 32),
            flags: 0x05,
            dim,
            id: binding as u32 + 10,
            tbind: binding as u32,
            kind: kind.to_owned(),
            index: None,
            set,
            binding,
            bytes,
        };

        let dim_2d = spv::ImageDimInfo {
            dim: 1,
            array: true,
            ms: false,
            depth: true,
            int_type: Some((32, 1)),
        };
        let dim_buf = spv::ImageDimInfo {
            dim: 5,
            array: false,
            ms: true,
            depth: false,
            int_type: Some((32, 0)),
        };

        let tf_json = json!([
            {"stride": 32, "outputs": [[0, 0]]},
            {"stride": 16, "outputs": [[1, 0]]},
        ]);

        type Case<'a> = (
            &'a str,
            &'a str,
            Vec<u64>,
            u64,
            Option<Value>,
            Vec<u8>,
            u16,
            HmmaVal,
            Vec<BindingRecord>,
        );
        // Cover vs, ps, cs, gs, ds, ts, ms, tf, hmma, dual, and shared_spill.
        let cases: Vec<Case<'_>> = vec![
            (
                "0000000000000001",
                "vs",
                vec![1, 1, 1],
                0,
                Some(tf_json.clone()),
                vec![vk.mod_base, vk.mod_tf],
                vk.f_gl_depth,
                HmmaVal::False,
                vec![make_bind(
                    &abi.kind_cbuf,
                    vk.set_draw,
                    0,
                    1,
                    None,
                    None,
                    None,
                )],
            ),
            (
                "0000000000000002",
                "ps",
                vec![1, 1, 1],
                0,
                None,
                vec![vk.mod_base, vk.mod_dual, vk.mod_uint],
                vk.f_alpha_test,
                HmmaVal::False,
                vec![
                    make_bind(
                        &abi.kind_tex,
                        vk.set_pool,
                        2,
                        1000,
                        Some(&abi.kind_samp),
                        Some(dim_2d),
                        None,
                    ),
                    make_bind(&abi.kind_img, vk.set_draw, 4, 2, None, Some(dim_buf), None),
                ],
            ),
            (
                "0000000000000003",
                "cs",
                vec![64, 2, 1],
                4096,
                None,
                vec![vk.mod_base, vk.mod_shuffle_lds],
                vk.f_hmma,
                HmmaVal::Count(2),
                vec![make_bind(
                    &abi.kind_shared_spill,
                    vk.set_draw,
                    1,
                    1,
                    None,
                    None,
                    Some(8192),
                )],
            ),
            (
                "0000000000000004",
                "gs",
                vec![1, 1, 1],
                0,
                None,
                vec![vk.mod_base],
                vk.f_viewport_cull,
                HmmaVal::False,
                vec![],
            ),
            (
                "0000000000000005",
                "ds",
                vec![1, 1, 1],
                0,
                None,
                vec![vk.mod_base],
                0,
                HmmaVal::False,
                vec![],
            ),
            (
                "0000000000000006",
                "ts",
                vec![32, 1, 1],
                512,
                None,
                vec![vk.mod_base],
                0,
                HmmaVal::False,
                vec![],
            ),
            (
                "0000000000000007",
                "ms",
                vec![32, 1, 1],
                1024,
                None,
                vec![vk.mod_base],
                vk.f_mesh_prim,
                HmmaVal::False,
                vec![],
            ),
        ];

        let c1 = b"\xde\xad\xbe\xef\x01\x02\x03\x04";
        for (key, stage, local, shared, tf_val, variants, flags, hmma, binds) in cases {
            let fa = ShaderFacts {
                flags,
                caps: Vec::new(),
                exts: Vec::new(),
                vin: vec![(0, 1), (3, 2), (7, 3)],
                fout: vec![(0, 1), (2, 2)],
                hmma_fns: Vec::new(),
                uint_mask: if stage == "ps" { 0b0000_0101 } else { 0 },
                variants: variants.clone(),
            };
            let tf_raw = format_tf_value_json(tf_val.as_ref());
            let refl_json = format_fresh_refl_json(
                key,
                stage,
                "src#0",
                "",
                &hex_lower(c1),
                &local,
                shared,
                &[],
                &[],
                None,
                &[],
                &[],
                &[],
                0,
                hmma,
                &[],
                tf_raw.as_deref(),
                None,
                &fa,
                &binds,
            );
            let refl_val: Value = serde_json::from_str(&refl_json).expect("parse refl");
            let nmods = variants.len() as u8;
            let got_json = entry_parts(key, &refl_val, nmods, &abi, &vk).expect("entry_parts");
            let got_direct = entry_parts_direct(
                key,
                stage,
                &binds,
                &fa,
                c1,
                &local,
                shared,
                tf_val.as_ref(),
                nmods,
                &abi,
                &vk,
            )
            .expect("entry_parts_direct");
            assert_eq!(got_direct, got_json, "mismatch for stage {stage}");
        }
    }
}
