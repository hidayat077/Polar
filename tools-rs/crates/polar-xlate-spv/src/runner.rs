// SPDX-License-Identifier: MIT
//! In-memory shader translation orchestrator (`dm/gfx/tools/dmsh_xlate/Program.cs`).
//!
//! Ported 1:1 from `Program.cs` (`SwshXlate.Main`, `UsesFloat64`, `MeshOutputs`, and
//! `VertexCounterLowering`):
//! - 2-pass `PolarAccessor` image/texture type inference (`ImageQueryGuessed`, `ImageTypesOf`,
//!   `TextureTypesOf`)
//! - Automatic FP64 detection (`OpTypeFloat 64`) and `softfloat64` retry (`DoubleToFloat`)
//! - Geometry-as-compute companion `.reader.spv` (`GenerateVertexPassthroughForCompute`)
//! - Tears of the Kingdom 1.4.3 visibility counter lowering (`VertexCounterLowering`)
//! - Exact `<key>.res.json` reflection serializer

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use polar_xlate_decoders::InstOp;
use polar_xlate_emit::EmitterContext;
use polar_xlate_ir::{
    AstArena, GpuAccessor, IrArena, PolarAccessor, SamplerType, TargetApi, TargetLanguage,
    TranslationFlags, TranslationOptions, XlateError, XlateJob, XlatePhaseTimes, XlateResult,
};
use polar_xlate_opt::{
    make_structured_program, make_structured_program_profiled, make_structured_program_with_arena,
    run_opt_and_transforms, run_opt_and_transforms_profiled, transforms::shared_fence,
    PipelineHooks, TranslatedIr, TranslatorContext,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::ctx::CodeGenParameters;
use crate::gen;
use crate::writer::{ModuleBuilder, SPV_VERSION_1_3};
use crate::XlateOutput;

/// Maximum retained backing capacity for per-thread `XlateScratch` arenas (8 GB RAM safe).
pub const SCRATCH_MAX_IR_NODES: usize = 65_536;
pub const SCRATCH_MAX_IR_OPERANDS: usize = 131_072;
pub const SCRATCH_MAX_AST_NODES: usize = 65_536;
pub const SCRATCH_MAX_SPV_INSTS: usize = 131_072;

/// Reusable per-worker translation scratch buffers (`IrArena`, `AstArena`, `ModuleBuilder`).
///
/// Every buffer is cleared and capacity-capped between shaders so no state can leak across
/// translations and one unusually large shader cannot pin heap memory on 8 GB devices.
#[derive(Debug, Clone)]
pub struct XlateScratch {
    pub ir_arena: IrArena,
    pub ast_arena: AstArena,
    pub spv_module: ModuleBuilder,
}

impl Default for XlateScratch {
    fn default() -> Self {
        Self::new()
    }
}

impl XlateScratch {
    /// Allocate an empty scratch bundle.
    pub fn new() -> Self {
        Self {
            ir_arena: IrArena::new(),
            ast_arena: AstArena::new(),
            spv_module: ModuleBuilder::new(SPV_VERSION_1_3),
        }
    }

    /// Clear all scratch buffers and shrink any capacity that exceeded the retention caps.
    pub fn clear_capped(&mut self) {
        self.ir_arena
            .clear_capped(SCRATCH_MAX_IR_NODES, SCRATCH_MAX_IR_OPERANDS);
        self.ast_arena.clear_capped(SCRATCH_MAX_AST_NODES);
        self.spv_module
            .reset_capped(SPV_VERSION_1_3, SCRATCH_MAX_SPV_INSTS);
    }
}

/// Compute `TranslationFlags` for a shader job matching `dm/gfx/tools/dmsh_xlate/Program.cs`.
pub fn translation_flags_for_job(job: &XlateJob) -> TranslationFlags {
    let mut flags = TranslationFlags::METAL_IMAGE_ATOMICS;
    if job.ssbo_align.is_none() {
        flags |= TranslationFlags::METAL_UNIFORM_BOUNDS
            | TranslationFlags::METAL_BUFFER_IMAGE_BIAS
            | TranslationFlags::METAL_STORAGE_BOUNDS;
    }
    if job.debug {
        flags |= TranslationFlags::DEBUG_MODE;
    }
    match job.stage.as_str() {
        "cs" => flags |= TranslationFlags::COMPUTE,
        "ts" => flags |= TranslationFlags::COMPUTE | TranslationFlags::TASK_SHADER,
        "ms" => flags |= TranslationFlags::COMPUTE | TranslationFlags::MESH_SHADER,
        _ => {}
    }
    if job.arch.as_deref() == Some("sm86") {
        flags |= TranslationFlags::AMPERE;
    }
    flags
}

/// Structure a lowered [`TranslatedIr`] and generate SPIR-V words via [`crate::gen`].
///
/// Matches `TranslatorContext.Generate`: runs `make_structured_program`, refreshes
/// `translated.program_info` from `resource_manager`, then runs `SpirvGenerator::generate_words`.
pub fn generate_spirv_from_ir(
    translated: &mut TranslatedIr,
    gpu_accessor: &mut dyn GpuAccessor,
    target_language: TargetLanguage,
    target_api: TargetApi,
    debug_mode: bool,
) -> XlateResult<Vec<u32>> {
    generate_spirv_from_ir_impl(
        translated,
        gpu_accessor,
        target_language,
        target_api,
        debug_mode,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn generate_spirv_from_ir_impl(
    translated: &mut TranslatedIr,
    gpu_accessor: &mut dyn GpuAccessor,
    target_language: TargetLanguage,
    target_api: TargetApi,
    debug_mode: bool,
    mut scratch: Option<&mut XlateScratch>,
    mut profile: Option<&mut XlatePhaseTimes>,
) -> XlateResult<Vec<u32>> {
    let mut structured = if let Some(sc) = scratch.as_deref_mut() {
        sc.ast_arena.clear_capped(SCRATCH_MAX_AST_NODES);
        let ast_in = std::mem::take(&mut sc.ast_arena);
        make_structured_program_with_arena(
            &mut translated.arena,
            ast_in,
            &translated.functions,
            &translated.attribute_usage,
            &translated.definitions,
            &mut translated.resource_manager,
            gpu_accessor,
            target_language,
            debug_mode,
            profile.as_deref_mut(),
        )?
    } else if let Some(p) = profile.as_deref_mut() {
        make_structured_program_profiled(
            &mut translated.arena,
            &translated.functions,
            &translated.attribute_usage,
            &translated.definitions,
            &mut translated.resource_manager,
            gpu_accessor,
            target_language,
            debug_mode,
            p,
        )?
    } else {
        make_structured_program(
            &mut translated.arena,
            &translated.functions,
            &translated.attribute_usage,
            &translated.definitions,
            &mut translated.resource_manager,
            gpu_accessor,
            target_language,
            debug_mode,
        )?
    };

    translated.refresh_program_info();

    let params = CodeGenParameters {
        attribute_usage: &translated.attribute_usage,
        definitions: &translated.definitions,
        properties: &translated.resource_manager.properties,
        host_capabilities: translated.host_capabilities,
        logger: gpu_accessor,
        target_api,
    };
    let words_res = if let Some(sc) = scratch.as_deref_mut() {
        gen::generate_words_with_module(
            &mut structured,
            params,
            &mut sc.spv_module,
            SCRATCH_MAX_SPV_INSTS,
            profile,
        )
    } else if let Some(p) = profile {
        gen::generate_words_profiled(&mut structured, params, p)
    } else {
        gen::generate_words(&mut structured, params)
    };
    if let Some(sc) = scratch {
        sc.ast_arena = std::mem::take(&mut structured.arena);
        sc.ast_arena.clear_capped(SCRATCH_MAX_AST_NODES);
    }
    words_res
}

/// Return `true` when the SPIR-V module declares a 64-bit float type (`OpTypeFloat 64`)
/// (`Program.cs::UsesFloat64`).
pub fn uses_float64(words: &[u32]) -> bool {
    let mut i = 5usize;
    while i + 3 <= words.len() {
        let word = words[i];
        let op = word & 0xffff;
        let count = (word >> 16) as usize;
        if op == 22 && count == 3 && words[i + 2] == 64 {
            return true;
        }
        i += count.max(1);
    }
    false
}

/// Execute the full `Program.cs` translation pipeline in-memory for one shader job:
/// 1. Pass 1 (`PolarAccessor` with answer table)
/// 2. Optional Pass 2 (inferred image/texture types from pass 1)
/// 3. Optional `softfloat64` retry when SPIR-V declares `OpTypeFloat 64`
/// 4. Optional `.reader.spv` passthrough generation when `geometry_topology` is set
/// 5. TotK 1.4.3 `VertexCounterLowering`
/// 6. Exact `<key>.res.json` construction
pub fn run_job(
    code: &[u8],
    job: &XlateJob,
    emit_inst: &mut dyn FnMut(&mut EmitterContext<'_>, InstOp),
) -> XlateResult<XlateOutput> {
    run_job_impl(code, job, emit_inst, None, None)
}

/// Same as [`run_job`], reusing a per-worker [`XlateScratch`] across calls.
pub fn run_job_with_scratch(
    code: &[u8],
    job: &XlateJob,
    emit_inst: &mut dyn FnMut(&mut EmitterContext<'_>, InstOp),
    scratch: &mut XlateScratch,
) -> XlateResult<XlateOutput> {
    run_job_impl(code, job, emit_inst, Some(scratch), None)
}

/// Same as [`run_job`], accumulating opt-in per-phase timings into `profile`.
pub fn run_job_profiled(
    code: &[u8],
    job: &XlateJob,
    emit_inst: &mut dyn FnMut(&mut EmitterContext<'_>, InstOp),
    profile: &mut XlatePhaseTimes,
) -> XlateResult<XlateOutput> {
    run_job_impl(code, job, emit_inst, None, Some(profile))
}

/// Same as [`run_job`], combining reusable [`XlateScratch`] with opt-in phase profiling.
pub fn run_job_profiled_with_scratch(
    code: &[u8],
    job: &XlateJob,
    emit_inst: &mut dyn FnMut(&mut EmitterContext<'_>, InstOp),
    scratch: &mut XlateScratch,
    profile: &mut XlatePhaseTimes,
) -> XlateResult<XlateOutput> {
    run_job_impl(code, job, emit_inst, Some(scratch), Some(profile))
}

fn reclaim_ir_arena(scratch: Option<&mut XlateScratch>, translated: &mut TranslatedIr) {
    if let Some(sc) = scratch {
        sc.ir_arena = std::mem::take(&mut translated.arena);
        sc.ir_arena
            .clear_capped(SCRATCH_MAX_IR_NODES, SCRATCH_MAX_IR_OPERANDS);
    }
}

fn run_job_impl(
    code: &[u8],
    job: &XlateJob,
    emit_inst: &mut dyn FnMut(&mut EmitterContext<'_>, InstOp),
    mut scratch: Option<&mut XlateScratch>,
    mut profile: Option<&mut XlatePhaseTimes>,
) -> XlateResult<XlateOutput> {
    let t_job = profile.as_ref().map(|_| Instant::now());
    let flags = translation_flags_for_job(job);
    let options = TranslationOptions::new(TargetLanguage::Spirv, TargetApi::Vulkan, flags);
    let debug_mode = flags.contains(TranslationFlags::DEBUG_MODE);
    let geometry = job.geometry_topology.is_some();

    let (mut ctx, mut acc, mut translated, mut spv_words) = run_single_pass(
        code,
        job,
        None,
        None,
        options,
        geometry,
        debug_mode,
        emit_inst,
        scratch.as_deref_mut(),
        profile.as_deref_mut(),
    )?;

    // 2-pass inference: re-translate if an image/texture query went unanswered and the shader's
    // own instructions revealed non-default types (`Program.cs:294-305`).
    let image_types = if acc.image_query_guessed {
        let types = PolarAccessor::image_types_of(&translated.program_info);
        if types.is_empty() {
            None
        } else {
            Some(types)
        }
    } else {
        None
    };
    let texture_types = {
        let types = acc.texture_types_of(&translated.program_info);
        if types.is_empty() {
            None
        } else {
            Some(types)
        }
    };

    if image_types.is_some() || texture_types.is_some() {
        reclaim_ir_arena(scratch.as_deref_mut(), &mut translated);
        let t_p2 = profile.as_ref().map(|_| Instant::now());
        let pass2 = run_single_pass(
            code,
            job,
            image_types.clone(),
            texture_types.clone(),
            options,
            geometry,
            debug_mode,
            emit_inst,
            scratch.as_deref_mut(),
            profile.as_deref_mut(),
        )?;
        if let (Some(t), Some(p)) = (t_p2, profile.as_deref_mut()) {
            p.pass2_ns += t.elapsed().as_nanos() as u64;
            p.pass2_count += 1;
        }
        ctx = pass2.0;
        acc = pass2.1;
        translated = pass2.2;
        spv_words = pass2.3;
    }

    // Automatic FP64 -> FP32 retry (`Program.cs:306-311`).
    let mut effective_job = job.clone();
    let t_f64 = profile.as_ref().map(|_| Instant::now());
    let has_f64 = uses_float64(&spv_words);
    if let (Some(t), Some(p)) = (t_f64, profile.as_deref_mut()) {
        p.post_pass_ns += t.elapsed().as_nanos() as u64;
    }
    if has_f64 {
        reclaim_ir_arena(scratch.as_deref_mut(), &mut translated);
        let t_retry = profile.as_ref().map(|_| Instant::now());
        effective_job.softfloat64 = true;
        let retry = run_single_pass(
            code,
            &effective_job,
            image_types.clone(),
            texture_types.clone(),
            options,
            geometry,
            debug_mode,
            emit_inst,
            scratch.as_deref_mut(),
            profile.as_deref_mut(),
        )?;
        if let (Some(t), Some(p)) = (t_retry, profile.as_deref_mut()) {
            p.softfloat64_retry_ns += t.elapsed().as_nanos() as u64;
            p.softfloat64_count += 1;
        }
        ctx = retry.0;
        acc = retry.1;
        translated = retry.2;
        spv_words = retry.3;
        acc.notes
            .push("FP64 lowered to FP32 (DoubleToFloat)".to_owned());
    }

    // Geometry-as-compute companion `.reader.spv` (`Program.cs:312-317`).
    let reader_spirv_words = if geometry {
        let t_reader = profile.as_ref().map(|_| Instant::now());
        let mut reader_acc = PolarAccessor::new(code, &effective_job, image_types, texture_types);
        let reader_ctx = TranslatorContext::create(0, &mut reader_acc, options)?;
        let mut reader_ir = reader_ctx.generate_vertex_passthrough_for_compute_ir(&reader_acc);
        let words = generate_spirv_from_ir_impl(
            &mut reader_ir,
            &mut reader_acc,
            TargetLanguage::Spirv,
            TargetApi::Vulkan,
            debug_mode,
            scratch.as_deref_mut(),
            None,
        )?;
        if let (Some(t), Some(p)) = (t_reader, profile.as_deref_mut()) {
            p.reader_spv_ns += t.elapsed().as_nanos() as u64;
            p.reader_count += 1;
        }
        Some(words)
    } else {
        None
    };

    // TotK 1.4.3 visibility counter lowering (`Program.cs:318`).
    let t_post = profile.as_ref().map(|_| Instant::now());
    let spv_words = vertex_counter_lowering::apply(code, &job.stage, spv_words, &mut acc.notes)?;

    let geometry_stride = if geometry {
        ctx.get_resource_reservations(&acc)
            .output_size_per_invocation
    } else {
        0
    };
    let fetch1d: Vec<i32> = acc.fetch1d.iter().copied().collect();
    let shared_spill = acc.shared_spill;
    let notes = std::mem::take(&mut acc.notes);
    if let (Some(t), Some(p)) = (t_post, profile.as_deref_mut()) {
        p.post_pass_ns += t.elapsed().as_nanos() as u64;
    }

    let t_res = profile.as_ref().map(|_| Instant::now());
    let res_json = build_res_json(
        &translated,
        job,
        &notes,
        shared_spill,
        &fetch1d,
        geometry_stride,
    );
    reclaim_ir_arena(scratch, &mut translated);
    if let (Some(t), Some(p)) = (t_res, profile.as_deref_mut()) {
        p.res_json_build_ns += t.elapsed().as_nanos() as u64;
    }

    if let (Some(t), Some(p)) = (t_job, profile) {
        p.total_ns += t.elapsed().as_nanos() as u64;
        p.shader_count += 1;
    }

    Ok(XlateOutput {
        spirv_words: spv_words,
        reader_spirv_words,
        notes,
        res_json,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_single_pass<'a>(
    code: &'a [u8],
    job: &'a XlateJob,
    image_types: Option<BTreeMap<i32, SamplerType>>,
    texture_types: Option<BTreeMap<i32, SamplerType>>,
    options: TranslationOptions,
    geometry: bool,
    debug_mode: bool,
    emit_inst: &mut dyn FnMut(&mut EmitterContext<'_>, InstOp),
    mut scratch: Option<&mut XlateScratch>,
    mut profile: Option<&mut XlatePhaseTimes>,
) -> XlateResult<(TranslatorContext, PolarAccessor<'a>, TranslatedIr, Vec<u32>)> {
    let t_dec = profile.as_ref().map(|_| Instant::now());
    let mut acc = PolarAccessor::new(code, job, image_types, texture_types);
    let mut ctx = TranslatorContext::create(0, &mut acc, options)?;
    if let (Some(t), Some(p)) = (t_dec, profile.as_deref_mut()) {
        p.decode_cfg_ns += t.elapsed().as_nanos() as u64;
    }

    let ir_in = if let Some(sc) = scratch.as_deref_mut() {
        sc.ir_arena
            .clear_capped(SCRATCH_MAX_IR_NODES, SCRATCH_MAX_IR_OPERANDS);
        std::mem::take(&mut sc.ir_arena)
    } else {
        IrArena::new()
    };

    let mut fence_hook = shared_fence::run_pass;
    let mut translated = if let Some(p) = profile.as_deref_mut() {
        let mut opt_times = XlatePhaseTimes::default();
        let mut opt_hook = |lowering: &mut polar_xlate_opt::LoweringPassContext<'_>| {
            run_opt_and_transforms_profiled(lowering, &mut opt_times)
        };
        let mut hooks = PipelineHooks {
            emit_inst,
            run_opt_and_transforms: Some(&mut opt_hook),
            run_shared_memory_fence: Some(&mut fence_hook),
        };
        let ir = ctx.emit_and_lower_with_arena(ir_in, &mut acc, geometry, &mut hooks, Some(p))?;
        p.opt_fixpoint_ns += opt_times.opt_fixpoint_ns;
        p.global_to_storage_ns += opt_times.global_to_storage_ns;
        p.bindless_ns += opt_times.bindless_ns;
        p.transforms_ns += opt_times.transforms_ns;
        ir
    } else {
        let mut opt_hook = run_opt_and_transforms;
        let mut hooks = PipelineHooks {
            emit_inst,
            run_opt_and_transforms: Some(&mut opt_hook),
            run_shared_memory_fence: Some(&mut fence_hook),
        };
        ctx.emit_and_lower_with_arena(ir_in, &mut acc, geometry, &mut hooks, None)?
    };
    let words = generate_spirv_from_ir_impl(
        &mut translated,
        &mut acc,
        options.target_language,
        options.target_api,
        debug_mode,
        scratch,
        profile,
    )?;

    Ok((ctx, acc, translated, words))
}

/// Build the exact `<key>.res.json` payload emitted by `dm/gfx/tools/dmsh_xlate/Program.cs`.
pub fn build_res_json(
    translated: &TranslatedIr,
    job: &XlateJob,
    notes: &[String],
    shared_spill: Option<(i32, i32)>,
    fetch1d: &[i32],
    geometry_stride: i32,
) -> Value {
    let info = &translated.program_info;
    let mut res = Map::new();
    res.insert("key".to_owned(), Value::String(job.key.clone()));
    res.insert("stage".to_owned(), Value::String(job.stage.clone()));
    res.insert(
        "notes".to_owned(),
        Value::Array(notes.iter().cloned().map(Value::String).collect()),
    );

    let cbufs: Vec<Value> = info
        .cbuffers
        .iter()
        .map(|b| {
            json!({
                "binding": b.binding,
                "slot": b.slot,
                "fixed": b.fixed_size,
            })
        })
        .collect();
    res.insert("cbufs".to_owned(), Value::Array(cbufs));

    let sbufs: Vec<Value> = info
        .sbuffers
        .iter()
        .map(|b| {
            json!({
                "binding": b.binding,
                "slot": b.slot,
                "cb_slot": b.sb_cb_slot,
                "cb_offset": b.sb_cb_offset,
                "flags": b.flags.bits(),
            })
        })
        .collect();
    res.insert("sbufs".to_owned(), Value::Array(sbufs));

    let encode_tex = |list: &[polar_xlate_ir::TextureDescriptor]| -> Value {
        Value::Array(
            list.iter()
                .map(|t| {
                    let mut o = Map::new();
                    o.insert("binding".to_owned(), json!(t.binding));
                    o.insert("type".to_owned(), json!(t.ty.bits()));
                    o.insert("format".to_owned(), json!(format!("{:?}", t.format)));
                    o.insert("cbuf_slot".to_owned(), json!(t.cbuf_slot));
                    o.insert("handle".to_owned(), json!(t.handle_index));
                    o.insert("array".to_owned(), json!(t.array_length));
                    o.insert("separate".to_owned(), json!(t.separate));
                    o.insert("flags".to_owned(), json!(t.flags.bits()));
                    if t.buffer_bias >= 0 {
                        o.insert("tbx".to_owned(), json!(t.buffer_bias));
                    }
                    Value::Object(o)
                })
                .collect(),
        )
    };

    res.insert("textures".to_owned(), encode_tex(&info.textures));
    res.insert("images".to_owned(), encode_tex(&info.images));
    res.insert("geometry_stride".to_owned(), json!(geometry_stride));
    res.insert("uses_frag_coord".to_owned(), json!(info.uses_frag_coord));
    res.insert("frag_out_map".to_owned(), json!(info.fragment_output_map));

    if job.stage == "ms" {
        if let Some(layout) = job.mesh.as_deref() {
            if let Some(mesh_obj) = mesh_outputs_json(layout) {
                res.insert("mesh".to_owned(), mesh_obj);
            }
        }
    }

    if let Some((slice_bytes, wg_bytes)) = shared_spill {
        res.insert(
            "shared_spill".to_owned(),
            json!({
                "bytes": slice_bytes,
                "workgroup": wg_bytes,
            }),
        );
    }

    if !fetch1d.is_empty() {
        res.insert("fetch1d".to_owned(), json!(fetch1d));
    }

    Value::Object(res)
}

/// Mirror `Program.cs::MeshOutputs(int[] layout)`.
fn mesh_outputs_json(layout: &[i32]) -> Option<Value> {
    if layout.len() < 3 {
        return None;
    }
    let prim = layout[3..].iter().position(|&v| v == -1).map(|i| i + 3);
    let pad = layout[3..].iter().position(|&v| v == -2).map(|i| i + 3);
    let plane_end = prim.or(pad).unwrap_or(layout.len());
    let prim_end = pad.unwrap_or(layout.len());

    let mut vertex_locs: BTreeSet<i32> = layout[3..plane_end]
        .iter()
        .copied()
        .filter(|&c| (4..132).contains(&c))
        .map(|c| (c - 4) >> 2)
        .collect();
    if let Some(p) = pad {
        for &g in &layout[p + 1..] {
            vertex_locs.insert(g);
        }
    }

    let prim_locs: BTreeSet<i32> = match prim {
        Some(p) if p < prim_end => layout[p + 1..prim_end]
            .iter()
            .copied()
            .filter(|&c| c >= 4)
            .map(|c| (c - 4) >> 2)
            .collect(),
        _ => BTreeSet::new(),
    };

    Some(json!({
        "max_vertices": layout[0],
        "max_primitives": layout[1],
        "vertex_locations": vertex_locs.into_iter().collect::<Vec<i32>>(),
        "primitive_locations": prim_locs.into_iter().collect::<Vec<i32>>(),
    }))
}

/// Tears of the Kingdom 1.4.3 visibility counter lowering (`Program.cs::VertexCounterLowering`).
///
/// Lowers a single hash-gated vertex shader's subgroup ballot reduction into singleton groups
/// (`lane_id = 0`, `ballot(true) = uvec4(1, 0, 0, 0)`) so SPIRV-Cross Metal vertex functions build.
pub mod vertex_counter_lowering {
    use super::*;

    /// Exact SHA-256 of the TotK 1.4.3 visibility counter vertex shader bytes.
    pub const INSTANCE_CODE_HASH: &str =
        "F5F4D23149565ACD852F6B7091F64CC8CB3AA019CCB33BA3F88CED62C6D1FF7B";

    /// Apply lowering if `stage == "vs"` and `SHA-256(code)` matches [`INSTANCE_CODE_HASH`].
    pub fn apply(
        code: &[u8],
        stage: &str,
        spirv: Vec<u32>,
        notes: &mut Vec<String>,
    ) -> XlateResult<Vec<u32>> {
        if stage != "vs" {
            return Ok(spirv);
        }
        let digest = Sha256::digest(code);
        let mut hex = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{b:02X}");
        }
        if hex != INSTANCE_CODE_HASH {
            return Ok(spirv);
        }
        rewrite_spirv(spirv, notes)
    }

    /// Perform the SPIR-V word rewrite unconditionally (factored out for unit testing).
    pub(crate) fn rewrite_spirv(mut w: Vec<u32>, notes: &mut Vec<String>) -> XlateResult<Vec<u32>> {
        if w.len() < 5 {
            return Err(XlateError::Internal(
                "visibility counter: truncated SPIR-V header".to_owned(),
            ));
        }

        let mut lane = 0u32;
        let mut uint_type = 0u32;
        let mut vector_type = 0u32;
        let mut true_id = 0u32;
        let mut ballots = 0usize;
        let mut loads = 0usize;

        let mut i = 5usize;
        while i < w.len() {
            let wc = (w[i] >> 16) as usize;
            if wc == 0 || i + wc > w.len() {
                break;
            }
            let op = w[i] & 0xffff;
            // OpDecorate BuiltIn SubgroupLocalInvocationId (71, target, 11, 41)
            if op == 71 && wc >= 4 && w[i + 2] == 11 && w[i + 3] == 41 {
                lane = w[i + 1];
            }
            // OpTypeInt 32 unsigned (21, id, 32, 0)
            if op == 21 && wc >= 4 && w[i + 2] == 32 && w[i + 3] == 0 {
                uint_type = w[i + 1];
            }
            // OpConstantTrue (41, type, id)
            if op == 41 && wc >= 3 {
                true_id = w[i + 2];
            }
            // OpGroupNonUniformBallot (339, res_type, res_id, scope, predicate)
            if op == 339 && wc >= 5 {
                vector_type = w[i + 1];
                ballots += 1;
                if w[i + 4] != true_id {
                    return Err(XlateError::Internal(
                        "visibility counter: ballot predicate changed".to_owned(),
                    ));
                }
            }
            i += wc;
        }

        if lane == 0 || uint_type == 0 || vector_type == 0 || ballots == 0 {
            return Err(XlateError::Internal(format!(
                "visibility counter: SPIR-V shape changed (lane id {lane}, uint {uint_type}, uvec4 {vector_type}, {ballots} ballots)"
            )));
        }

        let zero = w[3];
        w[3] += 1;
        let one = w[3];
        w[3] += 1;
        let mask = w[3];
        w[3] += 1;

        let mut result = Vec::with_capacity(w.len() + 16);
        result.extend_from_slice(&w[..5]);

        let mut constants = false;
        i = 5;
        while i < w.len() {
            let wc = (w[i] >> 16) as usize;
            if wc == 0 || i + wc > w.len() {
                break;
            }
            let op = w[i] & 0xffff;

            // Insert uint 0, uint 1, uvec4(1, 0, 0, 0) right before the first OpFunction (54).
            if op == 54 && !constants {
                result.extend_from_slice(&[
                    (4u32 << 16) | 43,
                    uint_type,
                    zero,
                    0,
                    (4u32 << 16) | 43,
                    uint_type,
                    one,
                    1,
                    (7u32 << 16) | 44,
                    vector_type,
                    mask,
                    one,
                    zero,
                    zero,
                    zero,
                ]);
                constants = true;
            }

            if op == 61 && wc >= 4 && w[i + 3] == lane {
                // OpLoad lane id -> OpCopyObject 0
                result.extend_from_slice(&[(4u32 << 16) | 83, w[i + 1], w[i + 2], zero]);
                loads += 1;
            } else if op == 339 && wc >= 3 {
                // OpGroupNonUniformBallot -> OpCopyObject (1, 0, 0, 0)
                result.extend_from_slice(&[(4u32 << 16) | 83, w[i + 1], w[i + 2], mask]);
            } else {
                result.extend_from_slice(&w[i..i + wc]);
            }
            i += wc;
        }

        if loads == 0 || !constants {
            return Err(XlateError::Internal(
                "visibility counter: lane id use changed".to_owned(),
            ));
        }

        notes.push(
            "visibility counter lowered to singleton groups (one atomic add per passing vertex)"
                .to_owned(),
        );
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writer::{
        AddressingModel, BuiltIn, Capability, Decoration, ExecutionMode, ExecutionModel,
        FunctionControlMask, MemoryModel, ModuleBuilder, Scope, SpvOperand, StorageClass,
        SPV_VERSION_1_3,
    };

    #[test]
    fn uses_float64_detects_op_type_float_64_only() {
        let mut m32 = ModuleBuilder::new(SPV_VERSION_1_3);
        m32.add_capability(Capability::Shader);
        m32.set_memory_model(AddressingModel::Logical, MemoryModel::Glsl450);
        let _ = m32.type_float(32);
        let w32 = m32
            .generate_words()
            .unwrap_or_else(|e| panic!("generate_words failed: {e}"));
        assert!(!uses_float64(&w32));

        let mut m64 = ModuleBuilder::new(SPV_VERSION_1_3);
        m64.add_capability(Capability::Shader);
        m64.add_capability(Capability::Float64);
        m64.set_memory_model(AddressingModel::Logical, MemoryModel::Glsl450);
        let _ = m64.type_float(64);
        let w64 = m64
            .generate_words()
            .unwrap_or_else(|e| panic!("generate_words failed: {e}"));
        assert!(uses_float64(&w64));
    }

    #[test]
    fn vertex_counter_lowering_rewrites_ballot_and_lane_load_to_valid_spirv() {
        let mut m = ModuleBuilder::new(SPV_VERSION_1_3);
        m.add_capability(Capability::Shader);
        m.add_capability(Capability::GroupNonUniformBallot);
        m.set_memory_model(AddressingModel::Logical, MemoryModel::Glsl450);

        let t_void = m.type_void();
        let t_bool = m.type_bool();
        let t_u32 = m.type_int(32, false);
        let t_uvec4 = m.type_vector(t_u32, 4);
        let p_in_u32 = m.type_pointer(StorageClass::Input, t_u32);
        let lane_var = m.variable(p_in_u32, StorageClass::Input, None);
        m.decorate(
            lane_var,
            Decoration::BuiltIn,
            &[SpvOperand::U32(BuiltIn::SubgroupLocalInvocationId as u32)],
        );
        assert!(m.add_global_variable(lane_var).is_ok());

        let c_true = m.constant_true(t_bool);
        let c_sub = m.constant_u32(t_u32, Scope::Subgroup as u32);

        let t_fn = m.type_function(t_void, &[]);
        let main_fn = m.function(t_void, FunctionControlMask::MASK_NONE, t_fn);
        assert!(m.add_function(main_fn).is_ok());
        let entry = m.new_label();
        assert!(m.add_label(entry).is_ok());
        let _lane = m.load(t_u32, lane_var, None, &[]);
        let _ballot = m.group_non_uniform_ballot(t_uvec4, c_sub, c_true);
        m.ret();
        m.function_end();

        m.add_entry_point(ExecutionModel::GLCompute, main_fn, "main", &[lane_var]);
        m.add_execution_mode(
            main_fn,
            ExecutionMode::LocalSize,
            &[SpvOperand::U32(1), SpvOperand::U32(1), SpvOperand::U32(1)],
        );

        let words = m
            .generate_words()
            .unwrap_or_else(|e| panic!("generate_words failed: {e}"));
        let mut notes = Vec::new();
        let lowered = vertex_counter_lowering::rewrite_spirv(words, &mut notes)
            .unwrap_or_else(|e| panic!("rewrite_spirv failed: {e}"));
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("visibility counter lowered"));

        // Verify OpGroupNonUniformBallot (339) was eliminated and result passes spirv-val.
        let mut i = 5;
        while i < lowered.len() {
            let wc = (lowered[i] >> 16) as usize;
            assert_ne!(lowered[i] & 0xffff, 339);
            i += wc.max(1);
        }

        let bytes: Vec<u8> = lowered.iter().flat_map(|w| w.to_le_bytes()).collect();
        let Ok(mut child) = std::process::Command::new("spirv-val")
            .arg("--target-env")
            .arg("vulkan1.3")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
        else {
            return;
        };
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write as _;
            let _ = stdin.write_all(&bytes);
        }
        let out = child
            .wait_with_output()
            .unwrap_or_else(|e| panic!("failed waiting on spirv-val: {e}"));
        assert!(
            out.status.success(),
            "lowered SPIR-V failed spirv-val: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn mesh_outputs_json_matches_program_cs_format() {
        let layout = [64, 64, 32, 0, 1, 2, 3, 4, 5, 132, -1, 8, -3, -2, 2];
        let val = mesh_outputs_json(&layout).unwrap_or_else(|| panic!("expected Some"));
        assert_eq!(val["max_vertices"], 64);
        assert_eq!(val["max_primitives"], 64);
        assert_eq!(val["vertex_locations"], json!([0, 2]));
        assert_eq!(val["primitive_locations"], json!([1]));
    }
}
