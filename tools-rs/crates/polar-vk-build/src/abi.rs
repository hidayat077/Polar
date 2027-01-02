//! Strict readers for `dm/gfx/nvn/dmsh_abi.h` and `dm/gfx/nvn/dmsh_abi_vk.h`
//! (port of `dm/gfx/tools/dmsh_abi.py` and `dm/gfx/tools/vk_android_delta.py::vk_values`).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use polar_core::{PolarError, Result};
use regex::Regex;

/// Parsed `#define` scalar value from an ABI header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbiValue {
    Int(i64),
    Str(String),
}

impl AbiValue {
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(v) => Some(*v),
            Self::Str(_) => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        self.as_i64().and_then(|v| u64::try_from(v).ok())
    }

    pub fn as_u32(&self) -> Option<u32> {
        self.as_i64().and_then(|v| u32::try_from(v).ok())
    }

    pub fn as_u16(&self) -> Option<u16> {
        self.as_i64().and_then(|v| u16::try_from(v).ok())
    }

    pub fn as_u8(&self) -> Option<u8> {
        self.as_i64().and_then(|v| u8::try_from(v).ok())
    }

    pub fn as_usize(&self) -> Option<usize> {
        self.as_i64().and_then(|v| usize::try_from(v).ok())
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            Self::Int(_) => None,
        }
    }
}

fn dmsh_define_re() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"^#define DMSH_([A-Z][A-Z0-9_]*)[ \t]+(0x[0-9A-Fa-f]+|[1-9][0-9]*|0|"[^"\\]*")(?:[ \t]+//.*)?$"#,
        )
        .ok()
    })
    .as_ref()
}

fn vk_define_re() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"^#define DMSH_VK_([A-Z][A-Z0-9_]*)[ \t]+(0x[0-9A-Fa-f]+|[1-9][0-9]*|0|"[^"\\]*")(?:[ \t]+//.*)?$"#,
        )
        .ok()
    })
    .as_ref()
}

fn parse_c_literal(raw: &str) -> Result<AbiValue> {
    if raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2 {
        return Ok(AbiValue::Str(raw[1..raw.len() - 1].to_owned()));
    }
    let v = if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16)
    } else {
        raw.parse::<i64>()
    }
    .map_err(|e| PolarError::InvalidInput(format!("invalid ABI integer literal {raw:?}: {e}")))?;
    Ok(AbiValue::Int(v))
}

/// Strictly parse `dm/gfx/nvn/dmsh_abi.h` text (matches `dmsh_abi.py::parse`).
pub fn parse_dmsh_abi(text: &str, path_label: &str) -> Result<BTreeMap<String, AbiValue>> {
    let re = dmsh_define_re().ok_or_else(|| {
        PolarError::InvalidInput("internal error compiling dmsh_abi regex".to_owned())
    })?;
    let mut values = BTreeMap::new();
    for (idx, line) in text.lines().enumerate() {
        let n = idx + 1;
        let s = line.trim();
        if s.is_empty() || s.starts_with("//") || s == "#pragma once" {
            continue;
        }
        let caps = re.captures(s).ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "{path_label}:{n}: not a line dmsh_abi.py can read: {s}"
            ))
        })?;
        let name = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let raw = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        if values.contains_key(name) {
            return Err(PolarError::InvalidInput(format!(
                "{path_label}:{n}: DMSH_{name} is defined twice"
            )));
        }
        values.insert(name.to_owned(), parse_c_literal(raw)?);
    }
    if values.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "{path_label}: no definitions"
        )));
    }
    Ok(values)
}

/// Parse `#define DMSH_VK_<NAME> <value>` lines from `dm/gfx/nvn/dmsh_abi_vk.h`
/// (matches `vk_android_delta.py::vk_values`).
pub fn parse_vk_abi(text: &str, path_label: &str) -> Result<BTreeMap<String, AbiValue>> {
    let re = vk_define_re().ok_or_else(|| {
        PolarError::InvalidInput("internal error compiling dmsh_abi_vk regex".to_owned())
    })?;
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let s = line.trim();
        if !s.starts_with("#define DMSH_VK_") {
            continue;
        }
        let caps = re.captures(s).ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "{path_label}: not a definition this tool can read: {s}"
            ))
        })?;
        let name = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let raw = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        out.insert(name.to_owned(), parse_c_literal(raw)?);
    }
    if out.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "{path_label}: no DMSH_VK_* definitions"
        )));
    }
    Ok(out)
}

/// Typed constants parsed from `dm/gfx/nvn/dmsh_abi.h`.
#[derive(Debug, Clone)]
pub struct DmshAbi {
    pub values: BTreeMap<String, AbiValue>,
    pub c2_row: u32,
    pub c2_tex: u32,
    pub c2_img: u32,
    pub c2_img_slots: u32,
    pub c2_septex: u32,
    pub c2_samp: u32,
    pub septex_slot0: u32,
    pub c0_row: u32,
    pub c0_ssbo_slots: u32,
    pub c0_ssbo_vs: u32,
    pub c0_ssbo_cs: u32,
    pub c0_ssbo_gs: u32,
    pub c0_ssbo_ps: u32,
    pub c0_ssbo_ts: u32,
    pub c0_ssbo_ms: u32,
    pub c0_cs_ubo: u32,
    pub c0_cs_ubo_slots: u32,
    pub c0_base_instance: u32,
    pub gmem_map_cb_slot: i64,
    pub gmem_log_cb_offset: i64,
    pub shared_spill_cb_offset: i64,
    pub kind_cbuf: String,
    pub kind_c1: String,
    pub kind_drvcb: String,
    pub kind_support: String,
    pub kind_sbuf: String,
    pub kind_sbuf_ubo: String,
    pub kind_ubo_ptr: String,
    pub kind_tex: String,
    pub kind_tbuf: String,
    pub kind_img: String,
    pub kind_samp: String,
    pub kind_samp_tex: String,
    pub kind_samp_id: String,
    pub kind_tex_ubo: String,
    pub kind_img_ubo: String,
    pub kind_samp_ubo: String,
    pub kind_tex_c2a: String,
    pub kind_samp_c2a: String,
    pub kind_tex_pool: String,
    pub kind_samp_pool: String,
    pub kind_gmem_map: String,
    pub kind_gmem_log: String,
    pub kind_shared_spill: String,
    pub kind_unknown: String,
}

impl DmshAbi {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let p = path.as_ref();
        let text = fs::read_to_string(p)
            .map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
        let label = p.display().to_string();
        let values = parse_dmsh_abi(&text, &label)?;
        Self::from_map(values, &label)
    }

    pub fn from_map(values: BTreeMap<String, AbiValue>, label: &str) -> Result<Self> {
        let req_u32 = |k: &str| -> Result<u32> {
            values
                .get(k)
                .and_then(AbiValue::as_u32)
                .ok_or_else(|| PolarError::InvalidInput(format!("{label}: missing u32 DMSH_{k}")))
        };
        let req_i64 = |k: &str| -> Result<i64> {
            values
                .get(k)
                .and_then(AbiValue::as_i64)
                .ok_or_else(|| PolarError::InvalidInput(format!("{label}: missing int DMSH_{k}")))
        };
        let req_str = |k: &str| -> Result<String> {
            values
                .get(k)
                .and_then(AbiValue::as_str)
                .map(str::to_owned)
                .ok_or_else(|| {
                    PolarError::InvalidInput(format!("{label}: missing string DMSH_{k}"))
                })
        };
        Ok(Self {
            c2_row: req_u32("C2_ROW")?,
            c2_tex: req_u32("C2_TEX")?,
            c2_img: req_u32("C2_IMG")?,
            c2_img_slots: req_u32("C2_IMG_SLOTS")?,
            c2_septex: req_u32("C2_SEPTEX")?,
            c2_samp: req_u32("C2_SAMP")?,
            septex_slot0: req_u32("SEPTEX_SLOT0")?,
            c0_row: req_u32("C0_ROW")?,
            c0_ssbo_slots: req_u32("C0_SSBO_SLOTS")?,
            c0_ssbo_vs: req_u32("C0_SSBO_VS")?,
            c0_ssbo_cs: req_u32("C0_SSBO_CS")?,
            c0_ssbo_gs: req_u32("C0_SSBO_GS")?,
            c0_ssbo_ps: req_u32("C0_SSBO_PS")?,
            c0_ssbo_ts: req_u32("C0_SSBO_TS")?,
            c0_ssbo_ms: req_u32("C0_SSBO_MS")?,
            c0_cs_ubo: req_u32("C0_CS_UBO")?,
            c0_cs_ubo_slots: req_u32("C0_CS_UBO_SLOTS")?,
            c0_base_instance: req_u32("C0_BASE_INSTANCE")?,
            gmem_map_cb_slot: req_i64("GMEM_MAP_CB_SLOT")?,
            gmem_log_cb_offset: req_i64("GMEM_LOG_CB_OFFSET")?,
            shared_spill_cb_offset: req_i64("SHARED_SPILL_CB_OFFSET")?,
            kind_cbuf: req_str("KIND_CBUF")?,
            kind_c1: req_str("KIND_C1")?,
            kind_drvcb: req_str("KIND_DRVCB")?,
            kind_support: req_str("KIND_SUPPORT")?,
            kind_sbuf: req_str("KIND_SBUF")?,
            kind_sbuf_ubo: req_str("KIND_SBUF_UBO")?,
            kind_ubo_ptr: req_str("KIND_UBO_PTR")?,
            kind_tex: req_str("KIND_TEX")?,
            kind_tbuf: req_str("KIND_TBUF")?,
            kind_img: req_str("KIND_IMG")?,
            kind_samp: req_str("KIND_SAMP")?,
            kind_samp_tex: req_str("KIND_SAMP_TEX")?,
            kind_samp_id: req_str("KIND_SAMP_ID")?,
            kind_tex_ubo: req_str("KIND_TEX_UBO")?,
            kind_img_ubo: req_str("KIND_IMG_UBO")?,
            kind_samp_ubo: req_str("KIND_SAMP_UBO")?,
            kind_tex_c2a: req_str("KIND_TEX_C2A")?,
            kind_samp_c2a: req_str("KIND_SAMP_C2A")?,
            kind_tex_pool: req_str("KIND_TEX_POOL")?,
            kind_samp_pool: req_str("KIND_SAMP_POOL")?,
            kind_gmem_map: req_str("KIND_GMEM_MAP")?,
            kind_gmem_log: req_str("KIND_GMEM_LOG")?,
            kind_shared_spill: req_str("KIND_SHARED_SPILL")?,
            kind_unknown: req_str("KIND_UNKNOWN")?,
            values,
        })
    }

    pub fn ssbo_base(&self, stage: &str) -> Option<u32> {
        match stage {
            "vs" => Some(self.c0_ssbo_vs),
            "cs" => Some(self.c0_ssbo_cs),
            "gs" => Some(self.c0_ssbo_gs),
            "ps" => Some(self.c0_ssbo_ps),
            "ts" => Some(self.c0_ssbo_ts),
            "ms" => Some(self.c0_ssbo_ms),
            _ => None,
        }
    }
}

/// Typed constants parsed from `dm/gfx/nvn/dmsh_abi_vk.h`.
#[derive(Debug, Clone)]
pub struct VkAbi {
    pub values: BTreeMap<String, AbiValue>,
    pub lib_file: String,
    pub lib_magic: u32,
    pub lib_version: u32,
    pub dir_prefix: String,
    pub subgroup_size: u16,
    pub ssbo_align: u16,
    pub shared_max: u32,
    pub set_draw: u8,
    pub set_pool: u8,
    pub stage_bindings: u16,
    pub stage_vs: u8,
    pub stage_tcs: u8,
    pub stage_tes: u8,
    pub stage_gs: u8,
    pub stage_fs: u8,
    pub stage_cs: u8,
    pub stage_ts: u8,
    pub stage_ms: u8,
    pub pool_tex_binding: u16,
    pub pool_tex_count: u32,
    pub pool_samp_binding: u16,
    pub pool_samp_count: u32,
    pub pool_img_binding: u16,
    pub pool_texel_binding: u16,
    pub pool_img_count: u32,
    pub bf_rw: u8,
    pub bf_atomic: u8,
    pub bf_fetch1d: u8,
    pub bf_noslot: u8,
    pub dim_mask: u8,
    pub dim_array: u8,
    pub dim_ms: u8,
    pub dim_depth: u8,
    pub dim_sint: u8,
    pub dim_uint: u8,
    pub mod_base: u8,
    pub mod_uint: u8,
    pub mod_uint_mixed: u8,
    pub mod_dual: u8,
    pub mod_shuffle_lds: u8,
    pub mod_tf: u8,
    pub codec_raw: u8,
    pub codec_zstd: u8,
    pub spec_gl_depth: u32,
    pub spec_alpha_func: u32,
    pub f_early_z: u16,
    pub f_softfloat64: u16,
    pub f_subgroup: u16,
    pub f_tf: u16,
    pub f_nv_passthrough: u16,
    pub f_nv_viewport: u16,
    pub f_interlock: u16,
    pub f_hmma: u16,
    pub f_no_facts: u16,
    pub f_int_out: u16,
    pub f_gl_depth: u16,
    pub f_alpha_test: u16,
    pub f_viewport_cull: u16,
    pub f_mesh_prim: u16,
    pub type_float: u8,
    pub type_sint: u8,
    pub type_uint: u8,
    pub header_size: usize,
    pub entry_size: usize,
    pub bind_size: usize,
    pub mod_size: usize,
}

impl VkAbi {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let p = path.as_ref();
        let text = fs::read_to_string(p)
            .map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
        let label = p.display().to_string();
        let values = parse_vk_abi(&text, &label)?;
        Self::from_map(values, &label)
    }

    pub fn from_map(values: BTreeMap<String, AbiValue>, label: &str) -> Result<Self> {
        let req_u32 = |k: &str| -> Result<u32> {
            values.get(k).and_then(AbiValue::as_u32).ok_or_else(|| {
                PolarError::InvalidInput(format!("{label}: missing u32 DMSH_VK_{k}"))
            })
        };
        let req_u16 = |k: &str| -> Result<u16> {
            values.get(k).and_then(AbiValue::as_u16).ok_or_else(|| {
                PolarError::InvalidInput(format!("{label}: missing u16 DMSH_VK_{k}"))
            })
        };
        let req_u8 = |k: &str| -> Result<u8> {
            values
                .get(k)
                .and_then(AbiValue::as_u8)
                .ok_or_else(|| PolarError::InvalidInput(format!("{label}: missing u8 DMSH_VK_{k}")))
        };
        let req_usize = |k: &str| -> Result<usize> {
            values.get(k).and_then(AbiValue::as_usize).ok_or_else(|| {
                PolarError::InvalidInput(format!("{label}: missing usize DMSH_VK_{k}"))
            })
        };
        let req_str = |k: &str| -> Result<String> {
            values
                .get(k)
                .and_then(AbiValue::as_str)
                .map(str::to_owned)
                .ok_or_else(|| {
                    PolarError::InvalidInput(format!("{label}: missing string DMSH_VK_{k}"))
                })
        };
        Ok(Self {
            lib_file: req_str("LIB_FILE")?,
            lib_magic: req_u32("LIB_MAGIC")?,
            lib_version: req_u32("LIB_VERSION")?,
            dir_prefix: req_str("DIR_PREFIX")?,
            subgroup_size: req_u16("SUBGROUP_SIZE")?,
            ssbo_align: req_u16("SSBO_ALIGN")?,
            shared_max: req_u32("SHARED_MAX")?,
            set_draw: req_u8("SET_DRAW")?,
            set_pool: req_u8("SET_POOL")?,
            stage_bindings: req_u16("STAGE_BINDINGS")?,
            stage_vs: req_u8("STAGE_VS")?,
            stage_tcs: req_u8("STAGE_TCS")?,
            stage_tes: req_u8("STAGE_TES")?,
            stage_gs: req_u8("STAGE_GS")?,
            stage_fs: req_u8("STAGE_FS")?,
            stage_cs: req_u8("STAGE_CS")?,
            stage_ts: req_u8("STAGE_TS")?,
            stage_ms: req_u8("STAGE_MS")?,
            pool_tex_binding: req_u16("POOL_TEX_BINDING")?,
            pool_tex_count: req_u32("POOL_TEX_COUNT")?,
            pool_samp_binding: req_u16("POOL_SAMP_BINDING")?,
            pool_samp_count: req_u32("POOL_SAMP_COUNT")?,
            pool_img_binding: req_u16("POOL_IMG_BINDING")?,
            pool_texel_binding: req_u16("POOL_TEXEL_BINDING")?,
            pool_img_count: req_u32("POOL_IMG_COUNT")?,
            bf_rw: req_u8("BF_RW")?,
            bf_atomic: req_u8("BF_ATOMIC")?,
            bf_fetch1d: req_u8("BF_FETCH1D")?,
            bf_noslot: req_u8("BF_NOSLOT")?,
            dim_mask: req_u8("DIM_MASK")?,
            dim_array: req_u8("DIM_ARRAY")?,
            dim_ms: req_u8("DIM_MS")?,
            dim_depth: req_u8("DIM_DEPTH")?,
            dim_sint: req_u8("DIM_SINT")?,
            dim_uint: req_u8("DIM_UINT")?,
            mod_base: req_u8("MOD_BASE")?,
            mod_uint: req_u8("MOD_UINT")?,
            mod_uint_mixed: req_u8("MOD_UINT_MIXED")?,
            mod_dual: req_u8("MOD_DUAL")?,
            mod_shuffle_lds: req_u8("MOD_SHUFFLE_LDS")?,
            mod_tf: req_u8("MOD_TF")?,
            codec_raw: req_u8("CODEC_RAW")?,
            codec_zstd: req_u8("CODEC_ZSTD")?,
            spec_gl_depth: req_u32("SPEC_GL_DEPTH")?,
            spec_alpha_func: req_u32("SPEC_ALPHA_FUNC")?,
            f_early_z: req_u16("F_EARLY_Z")?,
            f_softfloat64: req_u16("F_SOFTFLOAT64")?,
            f_subgroup: req_u16("F_SUBGROUP")?,
            f_tf: req_u16("F_TF")?,
            f_nv_passthrough: req_u16("F_NV_PASSTHROUGH")?,
            f_nv_viewport: req_u16("F_NV_VIEWPORT")?,
            f_interlock: req_u16("F_INTERLOCK")?,
            f_hmma: req_u16("F_HMMA")?,
            f_no_facts: req_u16("F_NO_FACTS")?,
            f_int_out: req_u16("F_INT_OUT")?,
            f_gl_depth: req_u16("F_GL_DEPTH")?,
            f_alpha_test: req_u16("F_ALPHA_TEST")?,
            f_viewport_cull: req_u16("F_VIEWPORT_CULL")?,
            f_mesh_prim: req_u16("F_MESH_PRIM")?,
            type_float: req_u8("TYPE_FLOAT")?,
            type_sint: req_u8("TYPE_SINT")?,
            type_uint: req_u8("TYPE_UINT")?,
            header_size: req_usize("HEADER_SIZE")?,
            entry_size: req_usize("ENTRY_SIZE")?,
            bind_size: req_usize("BIND_SIZE")?,
            mod_size: req_usize("MOD_SIZE")?,
            values,
        })
    }

    pub fn kind_num(&self, suffix: &str) -> Result<u8> {
        let key = format!("KIND_{suffix}");
        self.values
            .get(&key)
            .and_then(AbiValue::as_u8)
            .ok_or_else(|| PolarError::InvalidInput(format!("missing DMSH_VK_{key}")))
    }

    pub fn stage_num(&self, stage: &str) -> Option<u8> {
        match stage {
            "vs" => Some(self.stage_vs),
            "hs" => Some(self.stage_tcs),
            "ds" => Some(self.stage_tes),
            "gs" => Some(self.stage_gs),
            "ps" => Some(self.stage_fs),
            "cs" => Some(self.stage_cs),
            "ts" => Some(self.stage_ts),
            "ms" => Some(self.stage_ms),
            _ => None,
        }
    }

    pub fn bind_range_stage(&self, stage: &str) -> Option<u8> {
        match stage {
            "cs" | "ms" => Some(self.stage_vs),
            "ts" => Some(self.stage_tcs),
            _ => self.stage_num(stage),
        }
    }

    pub fn flag_by_name(&self, name: &str) -> Option<u16> {
        self.values.get(name).and_then(AbiValue::as_u16)
    }
}

/// Vulkan-only binding kind string names (matching `vk_android_build.py`).
pub const KIND_TEX_DYN: &str = "tex_dyn";
pub const KIND_SAMP_DYN: &str = "samp_dyn";
pub const KIND_IMG_POOL: &str = "img_pool";
pub const KIND_SAMP_ID_UBO: &str = "samp_id_ubo";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_dmsh_abi_parser_matches_python() {
        let good =
            "// comment\n#pragma once\n\n#define DMSH_A 0x20   // a\n#define DMSH_B \"b\"\n#define DMSH_C 0\n";
        let m = parse_dmsh_abi(good, "test.h").expect("parse");
        assert_eq!(m.get("A"), Some(&AbiValue::Int(0x20)));
        assert_eq!(m.get("B"), Some(&AbiValue::Str("b".to_owned())));
        assert_eq!(m.get("C"), Some(&AbiValue::Int(0)));

        for bad in [
            "#define DMSH_A (0x20 + 8)",
            "#define DMSH_A 010",
            "#define A 1",
            "enum { DMSH_A = 1 };",
            "#define DMSH_A 1 /* a */",
            "#define DMSH_A 1\n#define DMSH_A 2",
            "// only a comment",
        ] {
            assert!(
                parse_dmsh_abi(bad, "test.h").is_err(),
                "expected err: {bad}"
            );
        }
    }
}
