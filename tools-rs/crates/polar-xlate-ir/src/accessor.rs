// SPDX-License-Identifier: MIT
//! GPU accessor trait (`IGpuAccessor.cs`) and Polar offline translator accessor
//! (`dm/gfx/tools/dmsh_xlate/Program.cs::Accessor`).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use crate::flags::{AttributeType, SamplerType};
use crate::handle::{TextureHandle, TextureHandleType};
use crate::state::GpuGraphicsState;
use crate::types::{
    AlphaTestOp, InputTopology, SetBindingPair, ShaderLogger, ShaderProgramInfo, TessPatchType,
    TessSpacing, TextureFormat,
};
use crate::{XlateError, XlateResult};

/// NVN handle table byte offsets in `c[2]` (`Program.cs`).
pub mod nvn_c2 {
    pub const TEX_BASE: i32 = 0x20;
    pub const IMG_BASE: i32 = 0x120;
    pub const IMG_SLOTS: i32 = 8;
    pub const SEP_TEX_BASE: i32 = 0x168;
    pub const SEP_TEX_SLOT0: i32 = 128;
    pub const SAMP_BASE: i32 = 0x568;
    /// Handle words in `c[2]` up to the end of the 128-slot separate sampler table (`301`).
    pub const C2_HANDLE_WORDS: i32 = (SAMP_BASE + 8 * 128) / 8;
}

/// GPU state access interface ported 1:1 from `IGpuAccessor.cs`.
pub trait GpuAccessor: ShaderLogger {
    /// Fixed VS capture ABI used by the offline Metal geometry path.
    fn query_geometry_input_fixed(&self) -> bool {
        false
    }

    /// Read a 32-bit word from constant buffer 1 at byte `offset`.
    fn constant_buffer1_read(&mut self, _offset: i32) -> u32 {
        0
    }

    /// Size in bytes of known constant buffer 1 data (Ampere BRX jump tables end here).
    fn query_constant_buffer1_size(&self) -> i32 {
        0
    }

    /// NVN2 (Switch 2) compute shaders: c[0] driver constant layout counts from control section.
    fn query_ampere_compute_c0_layout(&self) -> Option<&[i32]> {
        None
    }

    /// `nxnative:` whether the host binds storage buffers from addresses read in non-c[0] banks /
    /// push constants `c[24]` (Apple Metal jobs: `true`; Android Vulkan jobs: `false`).
    fn query_host_storage_handles(&self) -> bool {
        false
    }

    /// NVN2 (Switch 2) graphics stages: stage push bank `c[25 + stage_index]`, or `-1`.
    fn query_ampere_stage_bank(&self) -> i32 {
        -1
    }

    /// NVN2 (Switch 2) task/mesh compute fallback shared memory offsets (`dmsh_meshstage.py`).
    fn query_ampere_stage_memory(&self) -> Option<&[i32]> {
        None
    }

    /// `nxnative:` Switch 2 native task/mesh program layout (`TranslationFlags::TASK_SHADER` /
    /// `MESH_SHADER`, `StructuredIr/MeshShaderInfo.cs`).
    fn query_mesh_shader_layout(&self) -> Option<&[i32]> {
        None
    }

    /// `nxnative:` vertices per output primitive of a Switch 2 mesh program (`3` triangles, `1` points).
    fn query_mesh_shader_topology(&self) -> i32 {
        3
    }

    /// `nxnative:` SpecId of bool specialization constant gating GL depth rewrite in mesh shaders, or `-1`.
    fn query_mesh_shader_gl_depth_spec_id(&self) -> i32 {
        -1
    }

    /// Return the shader bytecode slice starting at byte `address` (empty if past end of code).
    fn get_code_bytes(&self, address: u64) -> &[u8];

    /// Read a little-endian 64-bit instruction word at byte `address`, or `None` if out of bounds.
    #[inline]
    fn read_code_u64(&self, address: u64) -> Option<u64> {
        let slice = self.get_code_bytes(address);
        let bytes: [u8; 8] = slice.get(..8)?.try_into().ok()?;
        Some(u64::from_le_bytes(bytes))
    }

    /// Read a little-endian 128-bit instruction pair `(lo, hi)` at byte `address`, or `None` if out of bounds.
    #[inline]
    fn read_code_u64_pair(&self, address: u64) -> Option<(u64, u64)> {
        let slice = self.get_code_bytes(address);
        let lo_bytes: [u8; 8] = slice.get(..8)?.try_into().ok()?;
        let hi_bytes: [u8; 8] = slice.get(8..16)?.try_into().ok()?;
        Some((u64::from_le_bytes(lo_bytes), u64::from_le_bytes(hi_bytes)))
    }

    /// Allocate a descriptor set/binding for a constant buffer.
    fn create_constant_buffer_binding(&mut self, index: i32) -> SetBindingPair;

    /// Allocate a descriptor set/binding for an image (or array of `count` images).
    fn create_image_binding(&mut self, count: i32, is_buffer: bool) -> SetBindingPair;

    /// Allocate a descriptor set/binding for a storage buffer.
    fn create_storage_buffer_binding(&mut self, index: i32) -> SetBindingPair;

    /// Allocate a descriptor set/binding for a texture (or array of `count` textures).
    fn create_texture_binding(&mut self, count: i32, is_buffer: bool) -> SetBindingPair;

    /// Allocate an additional descriptor set index, or `-1` when unavailable.
    fn create_extra_set(&mut self) -> i32 {
        -1
    }

    fn query_compute_local_size_x(&self) -> i32 {
        1
    }

    fn query_compute_local_size_y(&self) -> i32 {
        1
    }

    fn query_compute_local_size_z(&self) -> i32 {
        1
    }

    fn query_compute_local_memory_size(&self) -> i32 {
        0x1000
    }

    fn query_compute_shared_memory_size(&self) -> i32 {
        0xc000
    }

    /// `nxnative:` host `maxComputeSharedMemorySize` in bytes (`0` = no limit).
    fn query_host_compute_shared_memory_max(&self) -> i32 {
        0
    }

    /// `nxnative:` record when compute shared memory spilled to a storage buffer.
    fn record_shared_spill(&mut self, _slice_bytes: i32, _workgroup_bytes: i32) {}

    fn query_constant_buffer_use(&self) -> u32 {
        0
    }

    fn query_graphics_state(&self) -> GpuGraphicsState {
        GpuGraphicsState {
            early_z_force: false,
            topology: InputTopology::Points,
            tess_cw: false,
            tess_patch_type: TessPatchType::Triangles,
            tess_spacing: TessSpacing::EqualSpacing,
            alpha_to_coverage_enable: false,
            alpha_to_coverage_dither_enable: false,
            viewport_transform_disable: false,
            depth_mode: false,
            program_point_size_enable: false,
            point_size: 1.0,
            alpha_test_compare: AlphaTestOp::Always,
            alpha_test_reference: 0.0,
            attribute_types: [AttributeType::FLOAT; 32],
            has_constant_buffer_draw_parameters: true,
            fragment_output_types: [AttributeType::FLOAT; 8],
            dual_source_blend_enable: false,
            y_negate_enabled: false,
            origin_upper_left: false,
            halve_primitive_id: false,
        }
    }

    fn query_has_constant_buffer_draw_parameters(&self) -> bool {
        false
    }

    fn query_has_unaligned_storage_buffer(&self) -> bool {
        false
    }

    fn query_host_gather_bias_precision(&self) -> i32 {
        0
    }

    fn query_host_reduced_precision(&self) -> bool {
        false
    }

    fn query_host_has_front_facing_bug(&self) -> bool {
        false
    }

    fn query_host_has_vector_indexing_bug(&self) -> bool {
        false
    }

    fn query_host_storage_buffer_offset_alignment(&self) -> i32 {
        16
    }

    fn query_host_subgroup_size(&self) -> i32 {
        32
    }

    fn query_host_supports_bgra_format(&self) -> bool {
        true
    }

    fn query_host_supports_fragment_shader_interlock(&self) -> bool {
        true
    }

    fn query_host_supports_fragment_shader_ordering_intel(&self) -> bool {
        false
    }

    fn query_host_supports_geometry_shader(&self) -> bool {
        true
    }

    fn query_host_supports_geometry_shader_passthrough(&self) -> bool {
        true
    }

    fn query_host_supports_image_load_formatted(&self) -> bool {
        true
    }

    fn query_host_supports_layer_vertex_tessellation(&self) -> bool {
        true
    }

    fn query_host_supports_non_constant_texture_offset(&self) -> bool {
        true
    }

    fn query_host_supports_scaled_vertex_formats(&self) -> bool {
        true
    }

    fn query_host_supports_separate_sampler(&self) -> bool {
        true
    }

    fn query_host_supports_shader_ballot(&self) -> bool {
        true
    }

    fn query_host_supports_shader_barrier_divergence(&self) -> bool {
        true
    }

    fn query_host_supports_shader_float64(&self) -> bool {
        true
    }

    fn query_host_supports_shader_non_uniform_indexing(&self) -> bool {
        false
    }

    fn query_host_supports_snorm_buffer_texture_format(&self) -> bool {
        true
    }

    fn query_host_supports_texture_gather_offsets(&self) -> bool {
        true
    }

    fn query_host_supports_texture_shadow_lod(&self) -> bool {
        true
    }

    fn query_host_supports_transform_feedback(&self) -> bool {
        true
    }

    fn query_host_supports_viewport_index_vertex_tessellation(&self) -> bool {
        true
    }

    fn query_host_supports_viewport_mask(&self) -> bool {
        true
    }

    fn query_host_supports_depth_clip_control(&self) -> bool {
        true
    }

    fn query_sampler_array_length_from_pool(&self) -> i32;

    fn query_sampler_type(&mut self, _handle: i32, _cbuf_slot: i32) -> SamplerType {
        SamplerType::TEXTURE_2D
    }

    /// `nxnative:` record a 1D integer fetch lowered to a wrapped 2D read `(x & 0x3FFF, x >> 14)`.
    fn record_texel_fetch_1d(&mut self, _handle: i32) {}

    fn query_texture_array_length_from_buffer(&self, slot: i32) -> i32;

    fn query_texture_array_length_from_pool(&self) -> i32;

    fn query_texture_coord_normalized(&self, _handle: i32, _cbuf_slot: i32) -> bool {
        true
    }

    fn query_texture_format(&mut self, _handle: i32, _cbuf_slot: i32) -> TextureFormat {
        TextureFormat::R8G8B8A8Unorm
    }

    fn query_transform_feedback_enabled(&self) -> bool {
        false
    }

    fn query_transform_feedback_varying_locations(&self, _buffer_index: i32) -> &[u8] {
        &[]
    }

    fn query_transform_feedback_stride(&self, _buffer_index: i32) -> i32 {
        0
    }

    fn register_texture(&mut self, _handle: i32, _cbuf_slot: i32) {}
}

/// Image slot answer from `jobs.json["img"][slot]`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ImageSlotFact {
    pub ty: Option<String>,
    pub fmt: Option<String>,
}

/// Parsed shader job parameters matching `dm/gfx/tools/dmsh_xlate/Program.cs` JSON schema.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct XlateJob {
    pub key: String,
    pub stage: String,
    pub arch: Option<String>,
    pub c1: Vec<u8>,
    pub tex: BTreeMap<i32, String>,
    pub img: BTreeMap<i32, ImageSlotFact>,
    pub attr: BTreeMap<usize, String>,
    pub fout: BTreeMap<usize, String>,
    pub local: Vec<i32>,
    pub shared: Option<i32>,
    pub shared_max: Option<i32>,
    pub subgroup_size: Option<i32>,
    pub gather_bias: Option<i32>,
    pub ssbo_align: Option<i32>,
    pub gs_passthrough: Option<bool>,
    pub geometry_topology: Option<i32>,
    pub early_fragment_tests: bool,
    pub debug: bool,
    pub reduced: bool,
    pub softfloat64: bool,
    pub nvn2_cs: Option<Vec<i32>>,
    pub mesh: Option<Vec<i32>>,
    pub mesh_topology: Option<i32>,
    pub gl_depth_spec: Option<i32>,
    pub stage_bank: Option<i32>,
    pub stage_memory: Option<Vec<i32>>,
}

impl XlateJob {
    /// Parse a single job JSON object matching `Program.cs`.
    pub fn from_json_object(obj: &Map<String, Value>) -> XlateResult<Self> {
        let key = obj
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let stage = obj
            .get("stage")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let arch = obj.get("arch").and_then(Value::as_str).map(str::to_owned);

        let c1 = match obj.get("c1").and_then(Value::as_str) {
            Some(hex) if !hex.is_empty() => decode_hex(hex)?,
            _ => Vec::new(),
        };

        let mut tex = BTreeMap::new();
        if let Some(map) = obj.get("tex").and_then(Value::as_object) {
            for (k, v) in map {
                if let Ok(slot) = k.parse::<i32>() {
                    let s = v
                        .as_str()
                        .or_else(|| v.as_object().and_then(|o| o.get("type")?.as_str()));
                    if let Some(ty) = s {
                        tex.insert(slot, ty.to_owned());
                    }
                }
            }
        }

        let mut img = BTreeMap::new();
        if let Some(map) = obj.get("img").and_then(Value::as_object) {
            for (k, v) in map {
                if let Ok(slot) = k.parse::<i32>() {
                    let fact = if let Some(o) = v.as_object() {
                        ImageSlotFact {
                            ty: o.get("type").and_then(Value::as_str).map(str::to_owned),
                            fmt: o.get("fmt").and_then(Value::as_str).map(str::to_owned),
                        }
                    } else if let Some(ty) = v.as_str() {
                        ImageSlotFact {
                            ty: Some(ty.to_owned()),
                            fmt: None,
                        }
                    } else {
                        ImageSlotFact::default()
                    };
                    img.insert(slot, fact);
                }
            }
        }

        let mut attr = BTreeMap::new();
        if let Some(map) = obj.get("attr").and_then(Value::as_object) {
            for (k, v) in map {
                if let (Ok(loc), Some(s)) = (k.parse::<usize>(), v.as_str()) {
                    attr.insert(loc, s.to_owned());
                }
            }
        }

        let mut fout = BTreeMap::new();
        if let Some(map) = obj.get("fout").and_then(Value::as_object) {
            for (k, v) in map {
                if let (Ok(loc), Some(s)) = (k.parse::<usize>(), v.as_str()) {
                    fout.insert(loc, s.to_owned());
                }
            }
        }

        let local = parse_i32_array(obj.get("local")).unwrap_or_default();
        let shared = obj.get("shared").and_then(Value::as_i64).map(|v| v as i32);
        let shared_max = obj
            .get("shared_max")
            .and_then(Value::as_i64)
            .map(|v| v as i32);
        let subgroup_size = obj
            .get("subgroup_size")
            .and_then(Value::as_i64)
            .map(|v| v as i32);
        let gather_bias = obj
            .get("gather_bias")
            .and_then(Value::as_i64)
            .map(|v| v as i32);
        let ssbo_align = obj
            .get("ssbo_align")
            .and_then(Value::as_i64)
            .map(|v| v as i32);
        let gs_passthrough = obj.get("gs_passthrough").and_then(Value::as_bool);
        let geometry_topology = obj
            .get("geometry_topology")
            .and_then(Value::as_i64)
            .map(|v| v as i32);
        let early_fragment_tests = obj
            .get("early_fragment_tests")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        // Program.cs: `job["debug"] is JsonNode dbg && !(bool)dbg ? 0 : TranslationFlags.DebugMode`
        let debug = obj.get("debug").and_then(Value::as_bool).unwrap_or(true);
        let reduced = obj.get("reduced").and_then(Value::as_bool).unwrap_or(false);
        let softfloat64 = obj
            .get("softfloat64")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let nvn2_cs = parse_i32_array(obj.get("nvn2_cs"));
        let mesh = parse_i32_array(obj.get("mesh"));
        let mesh_topology = obj
            .get("mesh_topology")
            .and_then(Value::as_i64)
            .map(|v| v as i32);
        let gl_depth_spec = obj
            .get("gl_depth_spec")
            .and_then(Value::as_i64)
            .map(|v| v as i32);
        let stage_bank = obj
            .get("stage_bank")
            .and_then(Value::as_i64)
            .map(|v| v as i32);
        let stage_memory = parse_i32_array(obj.get("stage_memory"));

        Ok(Self {
            key,
            stage,
            arch,
            c1,
            tex,
            img,
            attr,
            fout,
            local,
            shared,
            shared_max,
            subgroup_size,
            gather_bias,
            ssbo_align,
            gs_passthrough,
            geometry_topology,
            early_fragment_tests,
            debug,
            reduced,
            softfloat64,
            nvn2_cs,
            mesh,
            mesh_topology,
            gl_depth_spec,
            stage_bank,
            stage_memory,
        })
    }

    /// Parse a single job JSON string.
    pub fn from_json_str(text: &str) -> XlateResult<Self> {
        let val: Value = serde_json::from_str(text)
            .map_err(|e| XlateError::InvalidInput(format!("parsing job json: {e}")))?;
        let obj = val
            .as_object()
            .ok_or_else(|| XlateError::InvalidInput("job json must be an object".to_owned()))?;
        Self::from_json_object(obj)
    }
}

fn parse_i32_array(val: Option<&Value>) -> Option<Vec<i32>> {
    let arr = val?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(item.as_i64()? as i32);
    }
    Some(out)
}

fn decode_hex(s: &str) -> XlateResult<Vec<u8>> {
    let bytes = s.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(XlateError::InvalidInput(format!(
            "odd-length hex string ({} chars)",
            bytes.len()
        )));
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for &[hi_b, lo_b] in bytes.as_chunks::<2>().0 {
        let hi = hex_nibble(hi_b)?;
        let lo = hex_nibble(lo_b)?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

#[inline]
fn hex_nibble(b: u8) -> XlateResult<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(XlateError::InvalidInput(format!(
            "invalid hex character 0x{b:02x}"
        ))),
    }
}

/// Format a [`SamplerType`] matching C#'s `[Flags] enum SamplerType.ToString()` for exact
/// `res.json["notes"]` parity.
pub fn format_sampler_type_csharp(ty: SamplerType) -> String {
    let base = match ty.intersection(SamplerType::MASK) {
        SamplerType::NONE => None,
        SamplerType::TEXTURE_1D => Some("Texture1D"),
        SamplerType::TEXTURE_BUFFER => Some("TextureBuffer"),
        SamplerType::TEXTURE_2D => Some("Texture2D"),
        SamplerType::TEXTURE_3D => Some("Texture3D"),
        SamplerType::TEXTURE_CUBE => Some("TextureCube"),
        _ => return ty.bits().to_string(),
    };

    let mut parts: Vec<&'static str> = Vec::with_capacity(4);
    if let Some(b) = base {
        parts.push(b);
    }
    if ty.intersects(SamplerType::ARRAY) {
        parts.push("Array");
    }
    if ty.intersects(SamplerType::MULTISAMPLE) {
        parts.push("Multisample");
    }
    if ty.intersects(SamplerType::SHADOW) {
        parts.push("Shadow");
    }
    if parts.is_empty() {
        "None".to_owned()
    } else {
        parts.join(", ")
    }
}

/// Offline translator GPU accessor ported 1:1 from `dm/gfx/tools/dmsh_xlate/Program.cs::Accessor`.
#[derive(Debug, Clone)]
pub struct PolarAccessor<'a> {
    code: &'a [u8],
    job: &'a XlateJob,
    binding: i32,
    pub notes: Vec<String>,
    image_types: Option<BTreeMap<i32, SamplerType>>,
    texture_types: Option<BTreeMap<i32, SamplerType>>,
    pub image_query_guessed: bool,
    guessed_handles: BTreeSet<i32>,
    pub fetch1d: BTreeSet<i32>,
    pub shared_spill: Option<(i32, i32)>,
}

impl<'a> PolarAccessor<'a> {
    /// Construct a new accessor for one translation pass.
    pub fn new(
        code: &'a [u8],
        job: &'a XlateJob,
        image_types: Option<BTreeMap<i32, SamplerType>>,
        texture_types: Option<BTreeMap<i32, SamplerType>>,
    ) -> Self {
        let binding = if job.geometry_topology.is_some() {
            40
        } else {
            1
        };
        Self {
            code,
            job,
            binding,
            notes: Vec::new(),
            image_types,
            texture_types,
            image_query_guessed: false,
            guessed_handles: BTreeSet::new(),
            fetch1d: BTreeSet::new(),
            shared_spill: None,
        }
    }

    /// Infer image handle types discovered during pass 1 (`Accessor.ImageTypesOf`).
    pub fn image_types_of(info: &ShaderProgramInfo) -> BTreeMap<i32, SamplerType> {
        let mut types = BTreeMap::new();
        for im in &info.images {
            if im.cbuf_slot == 2 || im.cbuf_slot < 0 {
                types.insert(
                    im.handle_index,
                    im.ty.intersection(SamplerType::MASK | SamplerType::ARRAY),
                );
            }
        }
        types
    }

    /// Infer texture slot types discovered during pass 1 for guessed query handles
    /// (`Accessor.TextureTypesOf`).
    pub fn texture_types_of(&self, info: &ShaderProgramInfo) -> BTreeMap<i32, SamplerType> {
        let mut types: BTreeMap<i32, SamplerType> = BTreeMap::new();
        let mut mixed: BTreeSet<i32> = BTreeSet::new();
        let mask = SamplerType::MASK | SamplerType::ARRAY | SamplerType::MULTISAMPLE;

        for t in &info.textures {
            if t.array_length != 1 {
                continue;
            }
            let ty = t.ty.intersection(mask);
            let slot = Self::slot_of(t.handle_index, t.cbuf_slot, false);
            if slot < 0
                || (ty == SamplerType::TEXTURE_2D && self.guessed_handles.contains(&t.handle_index))
            {
                continue;
            }
            match types.get(&slot) {
                Some(&seen) if seen != ty => {
                    mixed.insert(slot);
                }
                _ => {
                    types.insert(slot, ty);
                }
            }
        }

        let guessed_slots: BTreeSet<i32> = self
            .guessed_handles
            .iter()
            .map(|&h| Self::slot_of(h, -1, false))
            .collect();

        types
            .into_iter()
            .filter(|&(slot, ty)| {
                !mixed.contains(&slot)
                    && guessed_slots.contains(&slot)
                    && ty != SamplerType::TEXTURE_2D
            })
            .collect()
    }

    /// Map a `c[2]` texture/image handle to its NVN reflection slot, or `-1` (`Accessor.Slot`).
    pub fn slot_of(handle: i32, cbuf_slot: i32, image: bool) -> i32 {
        if cbuf_slot >= 0 && (cbuf_slot & 0xffff) != 2 {
            return -1;
        }
        let (w0, w1, ty) = TextureHandle::unpack_offsets(handle);
        let words: &[i32] = if matches!(
            ty,
            TextureHandleType::CombinedSampler | TextureHandleType::SeparateConstantSamplerHandle
        ) {
            &[w0]
        } else {
            &[w0, w1]
        };

        for &w in words {
            let b = w.wrapping_mul(4);
            if b % 8 != 0 {
                continue;
            }
            if image && (nvn_c2::IMG_BASE..nvn_c2::IMG_BASE + 8 * nvn_c2::IMG_SLOTS).contains(&b) {
                return (b - nvn_c2::IMG_BASE) / 8;
            }
            if !image && (nvn_c2::TEX_BASE..nvn_c2::SEP_TEX_BASE).contains(&b) {
                return (b - nvn_c2::TEX_BASE) / 8;
            }
            if !image && (nvn_c2::SEP_TEX_BASE..nvn_c2::SAMP_BASE).contains(&b) {
                return nvn_c2::SEP_TEX_SLOT0 + (b - nvn_c2::SEP_TEX_BASE) / 8;
            }
        }
        -1
    }

    fn parse_sampler_type_str(s: &str) -> SamplerType {
        match s {
            "1d" => SamplerType::TEXTURE_1D,
            "1darray" => SamplerType::TEXTURE_1D | SamplerType::ARRAY,
            "buffer" => SamplerType::TEXTURE_BUFFER,
            "2d" => SamplerType::TEXTURE_2D,
            "2darray" => SamplerType::TEXTURE_2D | SamplerType::ARRAY,
            "2dms" => SamplerType::TEXTURE_2D | SamplerType::MULTISAMPLE,
            "2dmsarray" => SamplerType::TEXTURE_2D | SamplerType::MULTISAMPLE | SamplerType::ARRAY,
            "3d" => SamplerType::TEXTURE_3D,
            "cube" => SamplerType::TEXTURE_CUBE,
            "cubearray" => SamplerType::TEXTURE_CUBE | SamplerType::ARRAY,
            _ => SamplerType::TEXTURE_2D,
        }
    }

    fn parse_attr_str(s: &str) -> AttributeType {
        match s {
            "sint" => AttributeType::SINT,
            "uint" => AttributeType::UINT,
            _ => AttributeType::FLOAT,
        }
    }

    fn local_dim(&self, idx: usize) -> i32 {
        self.job.local.get(idx).copied().unwrap_or(1)
    }
}

impl ShaderLogger for PolarAccessor<'_> {
    fn log(&mut self, message: &str) {
        self.notes.push(format!("translator: {message}"));
    }
}

impl GpuAccessor for PolarAccessor<'_> {
    fn query_geometry_input_fixed(&self) -> bool {
        self.job.geometry_topology.is_some()
    }

    fn constant_buffer1_read(&mut self, offset: i32) -> u32 {
        if offset >= 0 {
            let start = offset as usize;
            if let Some(bytes) = self.job.c1.get(start..start.saturating_add(4)) {
                if let Ok(arr) = <[u8; 4]>::try_from(bytes) {
                    return u32::from_le_bytes(arr);
                }
            }
        }
        self.notes.push(format!(
            "c1 read out of bounds +{:X} (c1 length {})",
            offset as u32,
            self.job.c1.len()
        ));
        0
    }

    fn query_constant_buffer1_size(&self) -> i32 {
        self.job.c1.len() as i32
    }

    fn query_ampere_compute_c0_layout(&self) -> Option<&[i32]> {
        self.job.nvn2_cs.as_deref()
    }

    fn query_host_storage_handles(&self) -> bool {
        self.job.ssbo_align.is_none()
    }

    fn query_ampere_stage_bank(&self) -> i32 {
        self.job.stage_bank.unwrap_or(-1)
    }

    fn query_ampere_stage_memory(&self) -> Option<&[i32]> {
        self.job.stage_memory.as_deref()
    }

    fn query_mesh_shader_layout(&self) -> Option<&[i32]> {
        self.job.mesh.as_deref()
    }

    fn query_mesh_shader_topology(&self) -> i32 {
        self.job.mesh_topology.unwrap_or(3)
    }

    fn query_mesh_shader_gl_depth_spec_id(&self) -> i32 {
        self.job.gl_depth_spec.unwrap_or(-1)
    }

    fn get_code_bytes(&self, address: u64) -> &[u8] {
        if address >= self.code.len() as u64 {
            &[]
        } else {
            &self.code[address as usize..]
        }
    }

    fn create_constant_buffer_binding(&mut self, _index: i32) -> SetBindingPair {
        let b = self.binding;
        self.binding += 1;
        SetBindingPair::new(0, b)
    }

    fn create_image_binding(&mut self, count: i32, _is_buffer: bool) -> SetBindingPair {
        let b = self.binding;
        self.binding += count;
        SetBindingPair::new(0, b)
    }

    fn create_storage_buffer_binding(&mut self, _index: i32) -> SetBindingPair {
        let b = self.binding;
        self.binding += 1;
        SetBindingPair::new(0, b)
    }

    fn create_texture_binding(&mut self, count: i32, _is_buffer: bool) -> SetBindingPair {
        let b = self.binding;
        self.binding += count;
        SetBindingPair::new(0, b)
    }

    fn query_compute_local_size_x(&self) -> i32 {
        self.local_dim(0)
    }

    fn query_compute_local_size_y(&self) -> i32 {
        self.local_dim(1)
    }

    fn query_compute_local_size_z(&self) -> i32 {
        self.local_dim(2)
    }

    fn query_compute_shared_memory_size(&self) -> i32 {
        self.job.shared.unwrap_or(0)
    }

    fn query_host_compute_shared_memory_max(&self) -> i32 {
        self.job.shared_max.unwrap_or(0)
    }

    fn record_shared_spill(&mut self, slice_bytes: i32, workgroup_bytes: i32) {
        self.shared_spill = Some((slice_bytes, workgroup_bytes));
    }

    fn query_graphics_state(&self) -> GpuGraphicsState {
        let mut attr = [AttributeType::FLOAT; 32];
        for (&loc, ty) in &self.job.attr {
            if let Some(dst) = attr.get_mut(loc) {
                *dst = Self::parse_attr_str(ty);
            }
        }
        let mut fout = [AttributeType::FLOAT; 8];
        for (&loc, ty) in &self.job.fout {
            if let Some(dst) = fout.get_mut(loc) {
                *dst = Self::parse_attr_str(ty);
            }
        }
        let topology = self
            .job
            .geometry_topology
            .and_then(|v| u8::try_from(v).ok())
            .and_then(InputTopology::from_u8)
            .unwrap_or(InputTopology::Triangles);

        GpuGraphicsState {
            early_z_force: self.job.early_fragment_tests,
            topology,
            tess_cw: false,
            tess_patch_type: TessPatchType::Triangles,
            tess_spacing: TessSpacing::EqualSpacing,
            alpha_to_coverage_enable: false,
            alpha_to_coverage_dither_enable: false,
            viewport_transform_disable: false,
            depth_mode: false,
            program_point_size_enable: false,
            point_size: 1.0,
            alpha_test_compare: AlphaTestOp::Always,
            alpha_test_reference: 0.0,
            attribute_types: attr,
            has_constant_buffer_draw_parameters: false,
            fragment_output_types: fout,
            dual_source_blend_enable: false,
            y_negate_enabled: false,
            origin_upper_left: true,
            halve_primitive_id: false,
        }
    }

    fn query_has_constant_buffer_draw_parameters(&self) -> bool {
        self.job.ssbo_align.is_some()
    }

    fn query_has_unaligned_storage_buffer(&self) -> bool {
        self.job.ssbo_align.is_some()
    }

    fn query_host_gather_bias_precision(&self) -> i32 {
        self.job.gather_bias.unwrap_or(0)
    }

    fn query_host_reduced_precision(&self) -> bool {
        self.job.reduced
    }

    fn query_host_storage_buffer_offset_alignment(&self) -> i32 {
        self.job.ssbo_align.unwrap_or(16)
    }

    fn query_host_subgroup_size(&self) -> i32 {
        self.job.subgroup_size.unwrap_or(32)
    }

    fn query_host_supports_geometry_shader_passthrough(&self) -> bool {
        self.job.geometry_topology.is_none() && self.job.gs_passthrough.unwrap_or(true)
    }

    fn query_host_supports_shader_float64(&self) -> bool {
        !self.job.softfloat64
    }

    fn query_host_supports_texture_shadow_lod(&self) -> bool {
        true
    }

    fn query_host_supports_depth_clip_control(&self) -> bool {
        false
    }

    fn query_sampler_array_length_from_pool(&self) -> i32 {
        1 << 12
    }

    fn query_texture_array_length_from_buffer(&self, slot: i32) -> i32 {
        if slot == 2 {
            nvn_c2::C2_HANDLE_WORDS
        } else {
            32
        }
    }

    fn query_texture_array_length_from_pool(&self) -> i32 {
        1 << 20
    }

    fn query_sampler_type(&mut self, handle: i32, cbuf_slot: i32) -> SamplerType {
        let slot = Self::slot_of(handle, cbuf_slot, false);
        let islot = Self::slot_of(handle, cbuf_slot, true);

        let found = if slot >= 0 {
            self.job.tex.get(&slot).map(String::as_str)
        } else {
            None
        }
        .or_else(|| {
            if islot >= 0 {
                self.job.img.get(&islot).and_then(|f| f.ty.as_deref())
            } else {
                None
            }
        });

        if found.is_none() && islot >= 0 && cbuf_slot < 0 {
            if let Some(&it) = self.image_types.as_ref().and_then(|map| map.get(&handle)) {
                self.notes.push(format!(
                    "texture handle {:X} is image slot {islot}: type {} from the shader's image instructions",
                    handle as u32,
                    format_sampler_type_csharp(it)
                ));
                return it;
            }
            self.image_query_guessed = true;
        }

        if found.is_none() && slot >= 0 && islot < 0 {
            if let Some(&tt) = self.texture_types.as_ref().and_then(|map| map.get(&slot)) {
                self.notes.push(format!(
                    "texture handle {:X} is texture slot {slot}: type {} from the shader's other instructions",
                    handle as u32,
                    format_sampler_type_csharp(tt)
                ));
                return tt;
            }
            self.guessed_handles.insert(handle);
        }

        match found {
            Some(t) => Self::parse_sampler_type_str(t),
            None => {
                self.notes.push(format!(
                    "texture handle {:X} (constant buffer {cbuf_slot}, slot {slot}) has no type in the answer table, using 2D",
                    handle as u32
                ));
                SamplerType::TEXTURE_2D
            }
        }
    }

    fn record_texel_fetch_1d(&mut self, handle: i32) {
        let slot = Self::slot_of(handle, -1, false);
        if slot >= 0 {
            self.fetch1d.insert(slot);
        }
    }

    fn query_texture_format(&mut self, handle: i32, cbuf_slot: i32) -> TextureFormat {
        let slot = Self::slot_of(handle, cbuf_slot, true);
        let fmt_str = if slot >= 0 {
            self.job.img.get(&slot).and_then(|f| f.fmt.as_deref())
        } else {
            None
        };
        match fmt_str {
            Some(f) => {
                TextureFormat::from_name_ignore_case(f).unwrap_or(TextureFormat::R8G8B8A8Unorm)
            }
            None => {
                self.notes.push(format!(
                    "image handle {:X} slot {slot} has no format in the answer table, using R8G8B8A8Unorm",
                    handle as u32
                ));
                TextureFormat::R8G8B8A8Unorm
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flags::TextureUsageFlags;
    use crate::types::{ShaderStage, TextureDescriptor};

    struct DefaultTestAccessor;

    impl ShaderLogger for DefaultTestAccessor {}

    impl GpuAccessor for DefaultTestAccessor {
        fn get_code_bytes(&self, _address: u64) -> &[u8] {
            &[]
        }

        fn create_constant_buffer_binding(&mut self, index: i32) -> SetBindingPair {
            SetBindingPair::new(0, index)
        }

        fn create_image_binding(&mut self, _count: i32, _is_buffer: bool) -> SetBindingPair {
            SetBindingPair::new(0, 0)
        }

        fn create_storage_buffer_binding(&mut self, index: i32) -> SetBindingPair {
            SetBindingPair::new(0, index)
        }

        fn create_texture_binding(&mut self, _count: i32, _is_buffer: bool) -> SetBindingPair {
            SetBindingPair::new(0, 0)
        }

        fn query_sampler_array_length_from_pool(&self) -> i32 {
            1 << 12
        }

        fn query_texture_array_length_from_buffer(&self, _slot: i32) -> i32 {
            32
        }

        fn query_texture_array_length_from_pool(&self) -> i32 {
            1 << 20
        }
    }

    #[test]
    fn default_gpu_accessor_queries_match_igpuaccessor_cs() {
        let mut acc = DefaultTestAccessor;
        assert!(!acc.query_geometry_input_fixed());
        assert_eq!(acc.constant_buffer1_read(0), 0);
        assert_eq!(acc.query_constant_buffer1_size(), 0);
        assert!(acc.query_ampere_compute_c0_layout().is_none());
        assert!(!acc.query_host_storage_handles());
        assert_eq!(acc.query_ampere_stage_bank(), -1);
        assert!(acc.query_ampere_stage_memory().is_none());
        assert!(acc.query_mesh_shader_layout().is_none());
        assert_eq!(acc.query_mesh_shader_topology(), 3);
        assert_eq!(acc.query_mesh_shader_gl_depth_spec_id(), -1);
        assert_eq!(acc.create_extra_set(), -1);
        assert_eq!(acc.query_compute_local_size_x(), 1);
        assert_eq!(acc.query_compute_local_size_y(), 1);
        assert_eq!(acc.query_compute_local_size_z(), 1);
        assert_eq!(acc.query_compute_local_memory_size(), 0x1000);
        assert_eq!(acc.query_compute_shared_memory_size(), 0xc000);
        assert_eq!(acc.query_host_compute_shared_memory_max(), 0);
        assert_eq!(acc.query_constant_buffer_use(), 0);
        assert!(!acc.query_has_constant_buffer_draw_parameters());
        assert!(!acc.query_has_unaligned_storage_buffer());
        assert_eq!(acc.query_host_gather_bias_precision(), 0);
        assert!(!acc.query_host_reduced_precision());
        assert!(!acc.query_host_has_front_facing_bug());
        assert!(!acc.query_host_has_vector_indexing_bug());
        assert_eq!(acc.query_host_storage_buffer_offset_alignment(), 16);
        assert_eq!(acc.query_host_subgroup_size(), 32);
        assert!(acc.query_host_supports_bgra_format());
        assert!(acc.query_host_supports_fragment_shader_interlock());
        assert!(!acc.query_host_supports_fragment_shader_ordering_intel());
        assert!(acc.query_host_supports_geometry_shader());
        assert!(acc.query_host_supports_geometry_shader_passthrough());
        assert!(acc.query_host_supports_image_load_formatted());
        assert!(acc.query_host_supports_layer_vertex_tessellation());
        assert!(acc.query_host_supports_non_constant_texture_offset());
        assert!(acc.query_host_supports_scaled_vertex_formats());
        assert!(acc.query_host_supports_separate_sampler());
        assert!(acc.query_host_supports_shader_ballot());
        assert!(acc.query_host_supports_shader_barrier_divergence());
        assert!(acc.query_host_supports_shader_float64());
        assert!(!acc.query_host_supports_shader_non_uniform_indexing());
        assert!(acc.query_host_supports_snorm_buffer_texture_format());
        assert!(acc.query_host_supports_texture_gather_offsets());
        assert!(acc.query_host_supports_texture_shadow_lod());
        assert!(acc.query_host_supports_transform_feedback());
        assert!(acc.query_host_supports_viewport_index_vertex_tessellation());
        assert!(acc.query_host_supports_viewport_mask());
        assert!(acc.query_host_supports_depth_clip_control());
        assert_eq!(acc.query_sampler_type(0, -1), SamplerType::TEXTURE_2D);
        assert!(acc.query_texture_coord_normalized(0, -1));
        assert_eq!(
            acc.query_texture_format(0, -1),
            TextureFormat::R8G8B8A8Unorm
        );
        assert!(!acc.query_transform_feedback_enabled());
        assert!(acc.query_transform_feedback_varying_locations(0).is_empty());
        assert_eq!(acc.query_transform_feedback_stride(0), 0);

        let gs = acc.query_graphics_state();
        assert_eq!(gs.topology, InputTopology::Points);
        assert!(gs.has_constant_buffer_draw_parameters);
        assert!(!gs.origin_upper_left);
    }

    #[test]
    fn polar_accessor_handles_android_and_apple_queries_and_c1_oob_notes() {
        let job_json = r#"{
            "key": "0000000000001234",
            "stage": "cs",
            "arch": "sm86",
            "c1": "78563412efcdab89",
            "tex": {"0": "2darray", "128": "3d"},
            "img": {"0": {"type": "2d", "fmt": "r32uint"}},
            "attr": {"0": "uint", "2": "sint"},
            "fout": {"1": "uint"},
            "local": [64, 2, 1],
            "shared": 4096,
            "shared_max": 32768,
            "subgroup_size": 64,
            "gather_bias": 8,
            "ssbo_align": 64,
            "gs_passthrough": false,
            "early_fragment_tests": true,
            "reduced": true,
            "softfloat64": true,
            "nvn2_cs": [1, 2, 3, 256, 16, 4, 5],
            "mesh": [64, 32, 128, 0, 1, 2, 3],
            "mesh_topology": 1,
            "gl_depth_spec": 7,
            "stage_bank": 29
        }"#;
        let job = XlateJob::from_json_str(job_json).unwrap_or_default();
        let code = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        let mut acc = PolarAccessor::new(&code, &job, None, None);

        // Code reads & OOB safety (Yoshi / FindBrxTargetsAmpere guard).
        assert_eq!(acc.read_code_u64(0), Some(0x8877_6655_4433_2211));
        assert!(acc.get_code_bytes(8).is_empty());
        assert!(acc.get_code_bytes(999).is_empty());

        // c1 in-bounds & OOB notes (exact uppercase hex format).
        assert_eq!(acc.query_constant_buffer1_size(), 8);
        assert_eq!(acc.constant_buffer1_read(0), 0x1234_5678);
        assert_eq!(acc.constant_buffer1_read(4), 0x89AB_CDEF);
        assert!(acc.notes.is_empty());

        assert_eq!(acc.constant_buffer1_read(6), 0);
        assert_eq!(acc.constant_buffer1_read(0x20), 0);
        assert_eq!(acc.constant_buffer1_read(-4), 0);
        assert_eq!(
            acc.notes,
            vec![
                "c1 read out of bounds +6 (c1 length 8)",
                "c1 read out of bounds +20 (c1 length 8)",
                "c1 read out of bounds +FFFFFFFC (c1 length 8)",
            ]
        );

        // Translator log prefix.
        acc.log("bindless removed");
        assert_eq!(
            acc.notes.last().map(String::as_str),
            Some("translator: bindless removed")
        );

        // Android vs Apple host queries.
        assert!(!acc.query_host_storage_handles());
        assert!(acc.query_has_unaligned_storage_buffer());
        assert!(acc.query_has_constant_buffer_draw_parameters());
        assert_eq!(acc.query_host_storage_buffer_offset_alignment(), 64);
        assert_eq!(acc.query_host_subgroup_size(), 64);
        assert_eq!(acc.query_host_gather_bias_precision(), 8);
        assert_eq!(acc.query_host_compute_shared_memory_max(), 32768);
        assert_eq!(acc.query_compute_shared_memory_size(), 4096);
        assert_eq!(
            (
                acc.query_compute_local_size_x(),
                acc.query_compute_local_size_y(),
                acc.query_compute_local_size_z()
            ),
            (64, 2, 1)
        );
        assert!(!acc.query_host_supports_geometry_shader_passthrough());
        assert!(acc.query_host_reduced_precision());
        assert!(!acc.query_host_supports_shader_float64());
        assert!(!acc.query_host_supports_depth_clip_control());
        assert_eq!(
            acc.query_ampere_compute_c0_layout(),
            Some(&[1, 2, 3, 256, 16, 4, 5][..])
        );
        assert_eq!(
            acc.query_mesh_shader_layout(),
            Some(&[64, 32, 128, 0, 1, 2, 3][..])
        );
        assert_eq!(acc.query_mesh_shader_topology(), 1);
        assert_eq!(acc.query_mesh_shader_gl_depth_spec_id(), 7);
        assert_eq!(acc.query_ampere_stage_bank(), 29);

        // Array lengths.
        assert_eq!(acc.query_sampler_array_length_from_pool(), 4096);
        assert_eq!(acc.query_texture_array_length_from_pool(), 1 << 20);
        assert_eq!(acc.query_texture_array_length_from_buffer(2), 301);
        assert_eq!(acc.query_texture_array_length_from_buffer(3), 32);

        // Sequential set-0 binding allocation (starting at 1 for non-geometry).
        assert_eq!(
            acc.create_constant_buffer_binding(0),
            SetBindingPair::new(0, 1)
        );
        assert_eq!(
            acc.create_storage_buffer_binding(0),
            SetBindingPair::new(0, 2)
        );
        assert_eq!(
            acc.create_texture_binding(4, false),
            SetBindingPair::new(0, 3)
        );
        assert_eq!(acc.create_image_binding(2, true), SetBindingPair::new(0, 7));
        assert_eq!(
            acc.create_constant_buffer_binding(2),
            SetBindingPair::new(0, 9)
        );

        // Shared spill & fetch1d recording.
        acc.record_shared_spill(49152, 8192);
        assert_eq!(acc.shared_spill, Some((49152, 8192)));
        let tex0_handle = nvn_c2::TEX_BASE / 4; // word offset 8 -> slot 0
        let sep_tex0_handle = nvn_c2::SEP_TEX_BASE / 4; // word offset 90 (0x5A) -> slot 128
        let img0_handle = nvn_c2::IMG_BASE / 4; // word offset 72 (0x48) -> image slot 0
        acc.record_texel_fetch_1d(sep_tex0_handle);
        assert!(acc.fetch1d.contains(&128));

        // Answer table queries.
        assert_eq!(
            acc.query_sampler_type(tex0_handle, -1),
            SamplerType::TEXTURE_2D | SamplerType::ARRAY
        );
        assert_eq!(
            acc.query_sampler_type(sep_tex0_handle, 2),
            SamplerType::TEXTURE_3D
        );
        assert_eq!(
            acc.query_texture_format(img0_handle, -1),
            TextureFormat::R32Uint
        );

        // Missing image slot emits exact fallback note.
        let img1_handle = (nvn_c2::IMG_BASE + 8) / 4;
        assert_eq!(
            acc.query_texture_format(img1_handle, -1),
            TextureFormat::R8G8B8A8Unorm
        );
        assert!(acc.notes.last().is_some_and(
            |n| n.contains("slot 1 has no format in the answer table, using R8G8B8A8Unorm")
        ));

        // Graphics state attributes & fragment outputs.
        let gs = acc.query_graphics_state();
        assert!(gs.early_z_force);
        assert!(gs.origin_upper_left);
        assert_eq!(gs.attribute_types[0], AttributeType::UINT);
        assert_eq!(gs.attribute_types[2], AttributeType::SINT);
        assert_eq!(gs.fragment_output_types[1], AttributeType::UINT);
    }

    #[test]
    fn polar_accessor_two_pass_image_and_texture_type_inference() {
        let job = XlateJob::default();
        let img0_handle = nvn_c2::IMG_BASE / 4;
        let tex_word = nvn_c2::SEP_TEX_BASE / 4; // slot 128
        let samp1_word = (nvn_c2::SAMP_BASE + 8) / 4;
        let samp6_word = (nvn_c2::SAMP_BASE + 48) / 4;
        let h_query = TextureHandle::pack_offsets(
            tex_word,
            samp6_word,
            TextureHandleType::SeparateSamplerHandle,
        );
        let h_sample = TextureHandle::pack_offsets(
            tex_word,
            samp1_word,
            TextureHandleType::SeparateSamplerHandle,
        );

        // Pass 1: unanswered TXQ on image slot 0 and separate texture slot 128.
        let mut pass1 = PolarAccessor::new(&[], &job, None, None);
        assert_eq!(
            pass1.query_sampler_type(img0_handle, -1),
            SamplerType::TEXTURE_2D
        );
        assert!(pass1.image_query_guessed);
        assert_eq!(
            pass1.query_sampler_type(h_query, -1),
            SamplerType::TEXTURE_2D
        );

        // Simulated pass 1 output: image instruction typed img0 as 3D; sample typed slot 128 as CubeArray.
        let info = ShaderProgramInfo {
            cbuffers: Vec::new(),
            sbuffers: Vec::new(),
            textures: vec![
                TextureDescriptor::new(
                    0,
                    1,
                    SamplerType::TEXTURE_2D,
                    TextureFormat::Unknown,
                    2,
                    h_query,
                    1,
                    true,
                    TextureUsageFlags::NONE,
                    -1,
                ),
                TextureDescriptor::new(
                    0,
                    2,
                    SamplerType::TEXTURE_CUBE | SamplerType::ARRAY,
                    TextureFormat::Unknown,
                    2,
                    h_sample,
                    1,
                    true,
                    TextureUsageFlags::NONE,
                    -1,
                ),
            ],
            images: vec![TextureDescriptor::new(
                0,
                3,
                SamplerType::TEXTURE_3D,
                TextureFormat::R32Float,
                2,
                img0_handle,
                1,
                false,
                TextureUsageFlags::IMAGE_STORE,
                -1,
            )],
            stage: ShaderStage::Compute,
            geometry_vertices_per_primitive: 0,
            geometry_max_output_vertices: 0,
            threads_per_input_primitive: 0,
            uses_frag_coord: false,
            uses_instance_id: false,
            uses_draw_parameters: false,
            uses_rt_layer: false,
            clip_distances_written: 0,
            fragment_output_map: 0,
        };

        let img_types = PolarAccessor::image_types_of(&info);
        let tex_types = pass1.texture_types_of(&info);
        assert_eq!(img_types.get(&img0_handle), Some(&SamplerType::TEXTURE_3D));
        assert_eq!(
            tex_types.get(&128),
            Some(&(SamplerType::TEXTURE_CUBE | SamplerType::ARRAY))
        );

        // Pass 2: answers inferred types with exact Program.cs diagnostic notes.
        let mut pass2 = PolarAccessor::new(&[], &job, Some(img_types), Some(tex_types));
        assert_eq!(
            pass2.query_sampler_type(img0_handle, -1),
            SamplerType::TEXTURE_3D
        );
        assert_eq!(
            pass2.query_sampler_type(h_query, -1),
            SamplerType::TEXTURE_CUBE | SamplerType::ARRAY
        );
        assert_eq!(
            pass2.notes,
            vec![
                format!("texture handle {:X} is image slot 0: type Texture3D from the shader's image instructions", img0_handle as u32),
                format!("texture handle {:X} is texture slot 128: type TextureCube, Array from the shader's other instructions", h_query as u32),
            ]
        );
    }

    #[test]
    fn geometry_job_starts_bindings_at_40_and_apple_enables_storage_handles() {
        let job = XlateJob {
            geometry_topology: Some(3),
            ..XlateJob::default()
        };
        let mut acc = PolarAccessor::new(&[], &job, None, None);
        assert!(acc.query_geometry_input_fixed());
        assert!(acc.query_host_storage_handles()); // ssbo_align is None -> Apple job
        assert!(!acc.query_host_supports_geometry_shader_passthrough());
        assert_eq!(
            acc.create_constant_buffer_binding(0),
            SetBindingPair::new(0, 40)
        );
        assert_eq!(
            acc.query_graphics_state().topology,
            InputTopology::Triangles
        );
    }
}
