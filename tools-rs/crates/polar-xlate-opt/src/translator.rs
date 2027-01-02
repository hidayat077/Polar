// SPDX-License-Identifier: MIT
//! Shader translation driver, `TranslatorContext`, and `HostCapabilities`.
//!
//! Ported 1:1 from:
//! - `Ryujinx.Graphics.Shader/Translation/Translator.cs` (`NX-186`)
//! - `Ryujinx.Graphics.Shader/Translation/TranslatorContext.cs` (`NX-187`..`NX-193`)
//! - `Ryujinx.Graphics.Shader/Translation/HostCapabilities.cs`

use std::time::Instant;

use polar_xlate_decoders::inst_decoders::InstConditional;
use polar_xlate_decoders::{
    decode_ampere, decode_maxwell, is_pop_branch, AmpereOp, AmpereTable, DecodedBlock,
    DecodedFunction, DecodedProgram, InstName, InstOp, InstProps,
};
use polar_xlate_emit::{
    AmpereWriteDeferrer, EmitEnv, EmitterContext, ResourceManager, ResourceReservations,
    ShaderDefinitions, GMEM_MAP_CB_SLOT,
};
use polar_xlate_ir::{
    attribute_consts, register_consts, AggregateType, AttributeUsage, BlockId, BufferDefinition,
    BufferLayout, FeatureFlags, FuncId, GpuAccessor, InputTopology, Instruction, IoUsage,
    IoVariable, IrArena, IrFunction, MeshShaderInfo, NodeId, OutputTopology, RegisterType,
    SamplerType, ShaderHeader, ShaderProgramInfo, ShaderStage, SharedSpillInfo, StorageKind,
    StructureField, StructureType, TargetApi, TextureDefinition, TransformFeedbackOutput,
    TranslationFlags, TranslationOptions, VertexInfoBuffer, VertexInfoBufferField, XlateError,
    XlatePhaseTimes, XlateResult, AMPERE_HEADER_SIZE, MAXWELL_HEADER_SIZE,
};

use crate::func_match;
use crate::helpers::HelperFunctionManager;
use crate::ssa::{
    find_dominance_frontiers, find_dominators, fixup_calls, rename_ssa, run_register_usage,
    ControlFlowGraph, FunctionRegisterUsage,
};

/// Number of threads per NVIDIA warp (used for CRS local-memory sizing).
const THREADS_PER_WARP: i32 = 32;

/// Ampere `DEPBAR` opcode (commits all pending deferred scoreboard writes).
const AMPERE_OPCODE_DEPBAR: i32 = 0x91a;

/// Ampere `BRA` opcode (`Instructions/AmpereOpcodes.Bra`).
const AMPERE_OPCODE_BRA: i32 = 0x947;

/// Constant-buffer word offset reserved under [`GMEM_MAP_CB_SLOT`] for spilled compute shared
/// memory (`GlobalToStorage.SharedSpillCbOffset`, `NX-189`).
pub const SHARED_SPILL_CB_OFFSET: i32 = 2;

/// Host capability snapshot passed to backend code generators (`HostCapabilities.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HostCapabilities {
    pub metal_image_atomics: bool,
    pub reduced_precision: bool,
    pub supports_fragment_shader_interlock: bool,
    pub supports_fragment_shader_ordering_intel: bool,
    pub supports_geometry_shader_passthrough: bool,
    pub supports_shader_ballot: bool,
    pub supports_shader_barrier_divergence: bool,
    pub supports_shader_float64: bool,
    pub supports_shader_non_uniform_indexing: bool,
    pub supports_texture_shadow_lod: bool,
    pub supports_viewport_mask: bool,
}

impl HostCapabilities {
    pub fn from_accessor(gpu_accessor: &dyn GpuAccessor, flags: TranslationFlags) -> Self {
        Self {
            reduced_precision: gpu_accessor.query_host_reduced_precision(),
            supports_fragment_shader_interlock: gpu_accessor
                .query_host_supports_fragment_shader_interlock(),
            supports_fragment_shader_ordering_intel: gpu_accessor
                .query_host_supports_fragment_shader_ordering_intel(),
            supports_geometry_shader_passthrough: gpu_accessor
                .query_host_supports_geometry_shader_passthrough(),
            supports_shader_ballot: gpu_accessor.query_host_supports_shader_ballot(),
            supports_shader_barrier_divergence: gpu_accessor
                .query_host_supports_shader_barrier_divergence(),
            supports_shader_float64: gpu_accessor.query_host_supports_shader_float64(),
            supports_shader_non_uniform_indexing: gpu_accessor
                .query_host_supports_shader_non_uniform_indexing(),
            supports_texture_shadow_lod: gpu_accessor.query_host_supports_texture_shadow_lod(),
            supports_viewport_mask: gpu_accessor.query_host_supports_viewport_mask(),
            metal_image_atomics: flags.contains(TranslationFlags::METAL_IMAGE_ATOMICS),
        }
    }
}

/// Emitted linear IR node sequence for a single decoded function (`Translator.FunctionCode`).
#[derive(Debug, Clone)]
pub struct FunctionCode {
    pub code: Vec<NodeId>,
}

/// Context passed into optimization / transform pipeline hooks during per-function lowering.
pub struct LoweringPassContext<'a> {
    pub arena: &'a mut IrArena,
    pub blocks: &'a mut Vec<BlockId>,
    pub hfm: &'a mut HelperFunctionManager,
    pub definitions: &'a ShaderDefinitions,
    pub resource_manager: &'a mut ResourceManager,
    pub gpu_accessor: &'a mut dyn GpuAccessor,
    pub options: &'a TranslationOptions,
    pub used_features: &'a mut FeatureFlags,
}

/// Instruction emitter callback (`op.Emitter?.Invoke(context)`).
pub type EmitInstHook<'a> = &'a mut dyn FnMut(&mut EmitterContext<'_>, InstOp);

/// Per-function optimization and transform pass callback (`Optimizer.RunPass` + `TransformPasses.RunPass`).
pub type OptTransformsHook<'a> = &'a mut dyn FnMut(&mut LoweringPassContext<'_>) -> XlateResult<()>;

/// Post-lowering shared memory fence pass callback (`SharedMemoryFence.RunPass`, `NX-190`).
pub type SharedMemoryFenceHook<'a> =
    &'a mut dyn FnMut(&mut IrArena, usize, &mut HelperFunctionManager, ShaderStage, FeatureFlags);

/// Pluggable instruction emitter and optimization/lowering pass hooks.
///
/// Allows WU-7.3.4 (vertical slice), WU-7.4/7.5 (Maxwell/Ampere emitters), and WU-7.6/7.7
/// (optimizer, transforms, `SharedMemoryFence`) to plug directly into [`TranslatorContext`]
/// without circular crate dependencies.
pub struct PipelineHooks<'a> {
    /// Emit IR for one decoded guest instruction (`op.Emitter?.Invoke(context)`).
    pub emit_inst: EmitInstHook<'a>,
    /// Per-function IR optimization and transform passes (`Optimizer.RunPass` +
    /// `TransformPasses.RunPass`).
    pub run_opt_and_transforms: Option<OptTransformsHook<'a>>,
    /// Post-lowering shared memory fence pass (`SharedMemoryFence.RunPass`, `NX-190`).
    pub run_shared_memory_fence: Option<SharedMemoryFenceHook<'a>>,
}

impl<'a> PipelineHooks<'a> {
    pub fn with_emitter(emit_inst: &'a mut dyn FnMut(&mut EmitterContext<'_>, InstOp)) -> Self {
        Self {
            emit_inst,
            run_opt_and_transforms: None,
            run_shared_memory_fence: None,
        }
    }
}

/// Fully emitted, SSA-renamed, lowered IR bundle ready for structuring and SPIR-V codegen.
pub struct TranslatedIr {
    pub arena: IrArena,
    pub functions: Vec<FuncId>,
    pub attribute_usage: AttributeUsage,
    pub definitions: ShaderDefinitions,
    pub original_definitions: ShaderDefinitions,
    pub resource_manager: ResourceManager,
    pub used_features: FeatureFlags,
    pub clip_distances_written: u8,
    pub program_info: ShaderProgramInfo,
    pub host_capabilities: HostCapabilities,
}

impl TranslatedIr {
    /// Refresh `program_info` descriptors from `resource_manager` after structuring
    /// (`TranslatorContext.Generate` builds `ShaderProgramInfo` after `MakeStructuredProgram`).
    pub fn refresh_program_info(&mut self) {
        self.program_info.cbuffers = self.resource_manager.get_constant_buffer_descriptors();
        self.program_info.sbuffers = self.resource_manager.get_storage_buffer_descriptors();
        self.program_info.textures = self.resource_manager.get_texture_descriptors(true);
        self.program_info.images = self.resource_manager.get_image_descriptors(true);
    }
}

/// Decoded shader and translation orchestrator (`TranslatorContext.cs`).
///
/// Intentionally does not borrow `GpuAccessor` across its lifetime so two contexts
/// (e.g. VertexA + VertexB or adjacent pipeline stages) can coexist and share one accessor.
pub struct TranslatorContext {
    program: DecodedProgram,
    local_memory_size: i32,
    vertex_output: IoUsage,

    pub address: u64,
    pub size: i32,
    pub definitions: ShaderDefinitions,
    pub options: TranslationOptions,

    pub layer_output_written: bool,
    pub layer_output_attribute: i32,
}

impl TranslatorContext {
    /// Decode a Maxwell or Ampere SM86 shader starting at `address` (`Translator.CreateContext`).
    ///
    /// Implements `NX-186`: Switch 2 task/mesh shaders (`TASK_SHADER` | `MESH_SHADER`) require
    /// `AMPERE | COMPUTE`, parse a graphics SPH at `address` for local memory sizing, use compute
    /// definitions, and decode Ampere instructions from `address + 0x80`.
    pub fn create(
        address: u64,
        gpu_accessor: &mut dyn GpuAccessor,
        options: TranslationOptions,
    ) -> XlateResult<Self> {
        let ampere = options.flags.contains(TranslationFlags::AMPERE);
        let header_size = if ampere {
            AMPERE_HEADER_SIZE
        } else {
            MAXWELL_HEADER_SIZE
        };
        let is_compute = options.flags.contains(TranslationFlags::COMPUTE);

        // NX-186: Switch 2 task/mesh programs run as compute, but start with a graphics SPH.
        let mesh_stage = options
            .flags
            .intersects(TranslationFlags::TASK_SHADER | TranslationFlags::MESH_SHADER);

        let (local_memory_size, mut definitions, program) = if mesh_stage {
            if !ampere || !is_compute {
                return Err(XlateError::UnsupportedOpcode(
                    "task / mesh programs are translated as Ampere compute (TranslationFlags.Compute | Ampere)"
                        .to_owned(),
                ));
            }

            let header = ShaderHeader::parse_accessor(gpu_accessor, address, true)?;
            let mut defs = create_compute_definitions(gpu_accessor);
            let lmem = get_local_memory_size(&header);
            let mut stage_info = defs.to_decode_stage_info();
            let prog = decode_ampere(&mut stage_info, gpu_accessor, address + header_size as u64)?;
            defs.apply_decode_stage_info(&stage_info);
            (lmem, defs, prog)
        } else if is_compute {
            let mut defs = create_compute_definitions(gpu_accessor);
            let lmem = gpu_accessor.query_compute_local_memory_size();
            let mut stage_info = defs.to_decode_stage_info();
            let prog = if ampere {
                decode_ampere(&mut stage_info, gpu_accessor, address)?
            } else {
                decode_maxwell(&mut stage_info, gpu_accessor, address)?
            };
            defs.apply_decode_stage_info(&stage_info);
            (lmem, defs, prog)
        } else {
            let header = ShaderHeader::parse_accessor(gpu_accessor, address, ampere)?;
            let mut defs = create_graphics_definitions(gpu_accessor, &header);
            let lmem = get_local_memory_size(&header);
            let mut stage_info = defs.to_decode_stage_info();
            let code_start = address + header_size as u64;
            let prog = if ampere {
                decode_ampere(&mut stage_info, gpu_accessor, code_start)?
            } else {
                decode_maxwell(&mut stage_info, gpu_accessor, code_start)?
            };
            defs.apply_decode_stage_info(&stage_info);
            (lmem, defs, prog)
        };

        let mut max_end_address = 0u64;
        for function in program.functions() {
            for block in function.iter_blocks() {
                if max_end_address < block.end_address {
                    max_end_address = block.end_address;
                }
            }
        }

        let header_pad = if is_compute && !mesh_stage {
            0
        } else {
            header_size as i32
        };
        let size = (max_end_address as i32).wrapping_add(header_pad);

        // Ensure definitions matches any indexing flags updated during decoding.
        let _ = &mut definitions;

        Ok(Self {
            program,
            local_memory_size,
            vertex_output: IoUsage::new(FeatureFlags::NONE, 0, -1),
            address,
            size,
            definitions,
            options,
            layer_output_written: false,
            layer_output_attribute: 0,
        })
    }

    #[inline]
    pub const fn stage(&self) -> ShaderStage {
        self.definitions.stage
    }

    #[inline]
    pub const fn cb1_data_size(&self) -> i32 {
        self.program.cb1_data_size
    }

    #[inline]
    pub fn program(&self) -> &DecodedProgram {
        &self.program
    }

    #[inline]
    pub fn attribute_usage(&self) -> &AttributeUsage {
        &self.program.attribute_usage
    }

    #[inline]
    pub fn is_transform_feedback_emulated(&self, gpu_accessor: &dyn GpuAccessor) -> bool {
        !gpu_accessor.query_host_supports_transform_feedback()
            && gpu_accessor.query_transform_feedback_enabled()
    }

    #[inline]
    pub fn has_store(&self, gpu_accessor: &dyn GpuAccessor) -> bool {
        self.program.used_features.contains(FeatureFlags::STORE)
            || (self.is_transform_feedback_emulated(gpu_accessor)
                && self.definitions.last_in_vertex_pipeline)
    }

    #[inline]
    pub const fn uses_viewport_mask(&self) -> bool {
        self.program
            .used_features
            .contains(FeatureFlags::VIEWPORT_MASK)
    }

    /// Whether the decoded shader uses direct CBE attribute writes (`NX-187`).
    #[inline]
    pub const fn uses_direct_cbe(&self) -> bool {
        self.program
            .used_features
            .contains(FeatureFlags::DIRECT_CBE)
    }

    /// Return the fragment depth output GPR index (`TranslatorContext.GetDepthRegister`).
    ///
    /// Polar fix: 4 registers per render target with any enabled component, then +1 (`4 * targets + 1`).
    pub fn get_depth_register(&self) -> i32 {
        let mut targets = 0i32;
        for rt in 0..8 {
            if (self.definitions.omap_targets & (0xf << (rt * 4))) != 0 {
                targets += 1;
            }
        }
        targets * 4 + 1
    }

    pub fn set_layer_output_attribute(&mut self, attr: i32) {
        self.layer_output_written = true;
        self.layer_output_attribute = attr;
    }

    pub fn set_last_in_vertex_pipeline(&mut self) {
        self.definitions.last_in_vertex_pipeline = true;
    }

    /// Propagate attribute usage and last-in-vertex-pipeline status from `next_stage`.
    pub fn set_next_stage(
        &mut self,
        next_stage: &mut TranslatorContext,
        gpu_accessor: &mut dyn GpuAccessor,
    ) {
        let next_uses_ff = next_stage
            .program
            .used_features
            .contains(FeatureFlags::FIXED_FUNC_ATTR);
        self.program.attribute_usage.merge_from_next_stage(
            self.definitions.gp_passthrough,
            next_uses_ff,
            &mut next_stage.program.attribute_usage,
            gpu_accessor,
        );

        if next_stage.definitions.stage != ShaderStage::Fragment
            && (next_stage.definitions.stage != ShaderStage::Geometry
                || !next_stage.definitions.gp_passthrough)
        {
            self.definitions.last_in_vertex_pipeline = false;
        }
    }

    pub fn set_vertex_output_map_for_geometry_as_compute(
        &mut self,
        vertex_context: &TranslatorContext,
    ) {
        self.vertex_output = vertex_context.program.get_io_usage();
    }

    pub fn get_resource_reservations(
        &self,
        gpu_accessor: &dyn GpuAccessor,
    ) -> ResourceReservations {
        let mut io_usage = self.program.get_io_usage();
        if self.definitions.gp_passthrough {
            io_usage = io_usage.combine(self.vertex_output);
        }

        ResourceReservations::with_io_usage(
            gpu_accessor,
            self.is_transform_feedback_emulated(gpu_accessor),
            true,
            Some(self.vertex_output),
            io_usage,
        )
    }

    /// Create and initialize the [`ResourceManager`] for this stage (`CreateResourceManager`).
    ///
    /// Implements `NX-191` (`UniformBounds`), `NX-192` (`BufferImageBias`), and `NX-193`
    /// (`StorageBounds`) BEFORE any constant/storage buffer receives a binding.
    pub fn create_resource_manager(
        &self,
        gpu_accessor: &dyn GpuAccessor,
        vertex_as_compute: bool,
    ) -> ResourceManager {
        let reservations = self.get_resource_reservations(gpu_accessor);
        let mut rm = ResourceManager::new(self.definitions.stage, Some(reservations));

        // NX-191..NX-193: must be configured before any uniform or storage slot gets its binding.
        rm.uniform_bounds = self
            .options
            .flags
            .contains(TranslationFlags::METAL_UNIFORM_BOUNDS);
        rm.buffer_image_bias = self
            .options
            .flags
            .contains(TranslationFlags::METAL_BUFFER_IMAGE_BIAS);
        rm.storage_bounds = self
            .options
            .flags
            .contains(TranslationFlags::METAL_STORAGE_BOUNDS);

        let is_tfe = self.is_transform_feedback_emulated(gpu_accessor);
        if is_tfe {
            let tfe_struct = StructureType::new(vec![StructureField::new(
                AggregateType::ARRAY | AggregateType::U32,
                "data",
                0,
            )]);
            for i in 0..ResourceReservations::TFE_BUFFERS_COUNT {
                if let Some(binding) = rm
                    .reservations
                    .as_ref()
                    .map(|r| r.get_tfe_buffer_storage_buffer_binding(i))
                {
                    let buf = BufferDefinition::new(
                        BufferLayout::Std430,
                        1,
                        binding,
                        format!("tfe_data{i}"),
                        tfe_struct.clone(),
                    );
                    rm.properties.add_or_update_storage_buffer(buf);
                }
            }
        }

        if vertex_as_compute {
            if let Some(res) = rm.reservations.clone() {
                let vb_info_buf = BufferDefinition::new(
                    BufferLayout::Std140,
                    0,
                    res.vertex_info_constant_buffer_binding,
                    "vb_info",
                    VertexInfoBuffer::structure_type(),
                );
                rm.properties.add_or_update_constant_buffer(vb_info_buf);

                let vertex_output_struct = StructureType::new(vec![StructureField::new(
                    AggregateType::ARRAY | AggregateType::FP32,
                    "data",
                    0,
                )]);
                let vertex_output_buf = BufferDefinition::new(
                    BufferLayout::Std430,
                    1,
                    res.vertex_output_storage_buffer_binding,
                    "vertex_output",
                    vertex_output_struct.clone(),
                );
                rm.properties
                    .add_or_update_storage_buffer(vertex_output_buf);

                if self.stage() == ShaderStage::Vertex {
                    let ib_pair = res.get_index_buffer_texture_set_and_binding();
                    rm.properties
                        .add_or_update_texture(TextureDefinition::simple(
                            ib_pair.set_index,
                            ib_pair.binding,
                            "ib_data",
                            SamplerType::TEXTURE_BUFFER,
                        ));

                    let mut input_map = self.program.attribute_usage.used_input_attributes as u32;
                    while input_map != 0 {
                        let location = input_map.trailing_zeros() as i32;
                        let pair = res.get_vertex_buffer_texture_set_and_binding(location);
                        rm.properties
                            .add_or_update_texture(TextureDefinition::simple(
                                pair.set_index,
                                pair.binding,
                                format!("vb_data{location}"),
                                SamplerType::TEXTURE_BUFFER,
                            ));
                        input_map &= !(1u32 << (location as u32));
                    }
                } else if self.stage() == ShaderStage::Geometry {
                    let trb_pair = res.get_topology_remap_buffer_texture_set_and_binding();
                    rm.properties
                        .add_or_update_texture(TextureDefinition::simple(
                            trb_pair.set_index,
                            trb_pair.binding,
                            "trb_data",
                            SamplerType::TEXTURE_BUFFER,
                        ));

                    let gs_vb_buf = BufferDefinition::new(
                        BufferLayout::Std430,
                        1,
                        res.geometry_vertex_output_storage_buffer_binding,
                        "geometry_vb_output",
                        vertex_output_struct,
                    );
                    rm.properties.add_or_update_storage_buffer(gs_vb_buf);

                    let gs_ib_struct = StructureType::new(vec![StructureField::new(
                        AggregateType::ARRAY | AggregateType::U32,
                        "data",
                        0,
                    )]);
                    let gs_ib_buf = BufferDefinition::new(
                        BufferLayout::Std430,
                        1,
                        res.geometry_index_output_storage_buffer_binding,
                        "geometry_ib_output",
                        gs_ib_struct,
                    );
                    rm.properties.add_or_update_storage_buffer(gs_ib_buf);
                }
            }

            rm.set_vertex_as_compute_local_memories(
                self.definitions.stage,
                self.definitions.input_topology(),
            );
        }

        rm
    }

    /// Move main compute shared memory to a host storage buffer slice when total shared memory
    /// (including HMMA scratch) exceeds `query_host_compute_shared_memory_max` (`NX-189`).
    pub fn spill_shared_memory(
        resource_manager: &mut ResourceManager,
        gpu_accessor: &mut dyn GpuAccessor,
    ) -> XlateResult<()> {
        let max = gpu_accessor.query_host_compute_shared_memory_max();
        let id = resource_manager.shared_memory_id;
        if max <= 0 || id < 0 {
            return Ok(());
        }

        let Some(words) = resource_manager
            .properties
            .shared_memories
            .get(&id)
            .map(|m| m.array_length)
        else {
            return Ok(());
        };

        let mut total = 0i32;
        for mem in resource_manager.properties.shared_memories.values() {
            total = total.wrapping_add(mem.array_length.wrapping_mul(4));
        }

        if total <= max {
            return Ok(());
        }

        let Some(binding) = resource_manager.try_get_storage_buffer_binding(
            gpu_accessor,
            GMEM_MAP_CB_SLOT,
            SHARED_SPILL_CB_OFFSET,
            true,
        ) else {
            return Err(XlateError::Internal(format!(
                "Shared memory of {total} bytes is over the host's {max} and no storage buffer binding is left for it."
            )));
        };

        let spill_bytes = words.wrapping_mul(4);
        resource_manager.properties.shared_spill = Some(SharedSpillInfo::new(id, binding, words));
        gpu_accessor.record_shared_spill(spill_bytes, total.wrapping_sub(spill_bytes));
        gpu_accessor.log(&format!(
            "shared memory of {spill_bytes} bytes moved to a storage buffer slice per workgroup ({total} bytes in all, the host's limit {max})"
        ));
        Ok(())
    }

    /// Emit IR, run CFG/SSA/optimizations/lowering, and return [`TranslatedIr`] for a single
    /// shader (`TranslatorContext.Translate(bool asCompute)`).
    pub fn emit_and_lower(
        &mut self,
        gpu_accessor: &mut dyn GpuAccessor,
        as_compute: bool,
        hooks: &mut PipelineHooks<'_>,
    ) -> XlateResult<TranslatedIr> {
        self.emit_and_lower_impl(IrArena::new(), gpu_accessor, as_compute, hooks, None)
    }

    /// Same as [`Self::emit_and_lower`], recording IR emit, SSA, and optimizer/transform timings.
    pub fn emit_and_lower_profiled(
        &mut self,
        gpu_accessor: &mut dyn GpuAccessor,
        as_compute: bool,
        hooks: &mut PipelineHooks<'_>,
        profile: &mut XlatePhaseTimes,
    ) -> XlateResult<TranslatedIr> {
        self.emit_and_lower_impl(
            IrArena::new(),
            gpu_accessor,
            as_compute,
            hooks,
            Some(profile),
        )
    }

    /// Same as [`Self::emit_and_lower`], reusing a pre-cleared [`IrArena`] and optionally
    /// recording sub-phase timings.
    pub fn emit_and_lower_with_arena(
        &mut self,
        arena: IrArena,
        gpu_accessor: &mut dyn GpuAccessor,
        as_compute: bool,
        hooks: &mut PipelineHooks<'_>,
        profile: Option<&mut XlatePhaseTimes>,
    ) -> XlateResult<TranslatedIr> {
        self.emit_and_lower_impl(arena, gpu_accessor, as_compute, hooks, profile)
    }

    fn emit_and_lower_impl(
        &mut self,
        mut arena: IrArena,
        gpu_accessor: &mut dyn GpuAccessor,
        as_compute: bool,
        hooks: &mut PipelineHooks<'_>,
        mut profile: Option<&mut XlatePhaseTimes>,
    ) -> XlateResult<TranslatedIr> {
        let t_emit = profile.as_ref().map(|_| Instant::now());
        let mut resource_manager = self.create_resource_manager(gpu_accessor, as_compute);

        // NX-188: declare Switch 2 task/mesh stage memories before any instruction is emitted.
        if let Some(mut mesh) = MeshShaderInfo::create(self.options.flags, gpu_accessor)? {
            mesh.declare(&mut resource_manager.properties);
            resource_manager.properties.mesh = Some(mesh);
        }

        let uses_local_memory = self
            .program
            .used_features
            .contains(FeatureFlags::LOCAL_MEMORY);
        resource_manager.set_current_local_memory(self.local_memory_size, uses_local_memory);

        if self.stage() == ShaderStage::Compute {
            let uses_shared_memory = self
                .program
                .used_features
                .contains(FeatureFlags::SHARED_MEMORY);
            resource_manager.set_current_shared_memory(
                gpu_accessor.query_compute_shared_memory_size(),
                uses_shared_memory,
            );
        }

        let (code, _) = self.emit_shader(
            &mut arena,
            &mut resource_manager,
            gpu_accessor,
            as_compute,
            true,
            hooks.emit_inst,
        )?;

        if self.stage() == ShaderStage::Compute && resource_manager.properties.mesh.is_none() {
            Self::spill_shared_memory(&mut resource_manager, gpu_accessor)?;
        }
        if let (Some(t), Some(p)) = (t_emit, profile.as_deref_mut()) {
            p.emit_ir_ns += t.elapsed().as_nanos() as u64;
        }

        let used_features = self.program.used_features;
        let clip_distances_written = self.program.clip_distances_written;
        self.lower_functions_impl(
            arena,
            code,
            resource_manager,
            gpu_accessor,
            used_features,
            clip_distances_written,
            as_compute,
            hooks,
            profile,
        )
    }

    /// Emit and combine a VertexA (`other`) + VertexB (`self`) shader pair
    /// (`TranslatorContext.Translate(TranslatorContext other, bool asCompute)`).
    pub fn emit_and_lower_combined(
        &mut self,
        other: &mut TranslatorContext,
        gpu_accessor: &mut dyn GpuAccessor,
        as_compute: bool,
        hooks: &mut PipelineHooks<'_>,
    ) -> XlateResult<TranslatedIr> {
        let mut resource_manager = self.create_resource_manager(gpu_accessor, as_compute);

        let uses_local_memory = self
            .program
            .used_features
            .contains(FeatureFlags::LOCAL_MEMORY);
        resource_manager.set_current_local_memory(self.local_memory_size, uses_local_memory);

        let mut arena = IrArena::new();
        let (code, _) = self.emit_shader(
            &mut arena,
            &mut resource_manager,
            gpu_accessor,
            as_compute,
            false,
            hooks.emit_inst,
        )?;

        let other_uses_local_memory = other
            .program
            .used_features
            .contains(FeatureFlags::LOCAL_MEMORY);
        resource_manager.set_current_local_memory(other.local_memory_size, other_uses_local_memory);

        let (other_code, a_start) = other.emit_shader(
            &mut arena,
            &mut resource_manager,
            gpu_accessor,
            as_compute,
            true,
            hooks.emit_inst,
        )?;

        let combined = combine_functions(&mut arena, &other_code, &code, a_start);
        let used_features = self.program.used_features | other.program.used_features;
        let clip_distances_written =
            self.program.clip_distances_written | other.program.clip_distances_written;

        self.lower_functions(
            arena,
            combined,
            resource_manager,
            gpu_accessor,
            used_features,
            clip_distances_written,
            as_compute,
            hooks,
        )
    }

    /// Emit all decoded functions in `self.program` into `arena` (`Translator.EmitShader`).
    pub fn emit_shader(
        &mut self,
        arena: &mut IrArena,
        resource_manager: &mut ResourceManager,
        gpu_accessor: &mut dyn GpuAccessor,
        vertex_as_compute: bool,
        initialize_outputs: bool,
        emit_inst: &mut dyn FnMut(&mut EmitterContext<'_>, InstOp),
    ) -> XlateResult<(Vec<FunctionCode>, usize)> {
        let mut initialization_operations = 0usize;
        let ampere = self.options.flags.contains(TranslationFlags::AMPERE);

        if !ampere {
            func_match::run_pass(&mut self.program);
        }

        // Assign deterministic function IDs ordered by address (skipping compiler-generated helpers).
        let mut func_addrs: Vec<u64> = self
            .program
            .functions()
            .iter()
            .filter(|f| !f.is_compiler_generated())
            .map(|f| f.address)
            .collect();
        func_addrs.sort_unstable();

        for addr in func_addrs {
            self.program.add_function_and_set_id(addr)?;
        }

        let func_count = self.program.functions_with_id_count();
        let mut functions = Vec::with_capacity(func_count);

        for index in 0..func_count {
            let func_addr = self.program.get_function_by_id(index)?.address;
            let func_vec_idx = self
                .program
                .functions()
                .iter()
                .position(|f| f.address == func_addr);

            let env = EmitEnv {
                gpu_accessor,
                definitions: &self.definitions,
                options: &self.options,
                attribute_usage: &self.program.attribute_usage,
                uses_direct_cbe: self.uses_direct_cbe(),
                uses_viewport_mask: self.uses_viewport_mask(),
            };
            let mut context = EmitterContext::new(
                arena,
                env,
                resource_manager,
                &self.program,
                vertex_as_compute,
                index != 0,
            );
            context.curr_function_index = func_vec_idx;

            if initialize_outputs && index == 0 {
                emit_outputs_initialization(&mut context);
                initialization_operations = context.operations_count();
            }

            let function = self.program.get_function_by_id(index)?;
            for block in function.iter_blocks() {
                context.curr_block_id = Some(block.id);
                context.enter_block(block.address);

                if ampere {
                    emit_ops_ampere(&mut context, function, block, emit_inst);
                } else {
                    emit_ops_maxwell(&mut context, function, block, emit_inst);
                }
            }

            functions.push(FunctionCode {
                code: context.into_operations(),
            });
        }

        Ok((functions, initialization_operations))
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_functions(
        &self,
        arena: IrArena,
        functions: Vec<FunctionCode>,
        resource_manager: ResourceManager,
        gpu_accessor: &mut dyn GpuAccessor,
        used_features: FeatureFlags,
        clip_distances_written: u8,
        as_compute: bool,
        hooks: &mut PipelineHooks<'_>,
    ) -> XlateResult<TranslatedIr> {
        self.lower_functions_impl(
            arena,
            functions,
            resource_manager,
            gpu_accessor,
            used_features,
            clip_distances_written,
            as_compute,
            hooks,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_functions_impl(
        &self,
        mut arena: IrArena,
        functions: Vec<FunctionCode>,
        mut resource_manager: ResourceManager,
        gpu_accessor: &mut dyn GpuAccessor,
        mut used_features: FeatureFlags,
        clip_distances_written: u8,
        as_compute: bool,
        hooks: &mut PipelineHooks<'_>,
        mut profile: Option<&mut XlatePhaseTimes>,
    ) -> XlateResult<TranslatedIr> {
        if as_compute {
            used_features |= FeatureFlags::VTG_AS_COMPUTE;
        }

        let num_funcs = functions.len();
        let mut cfgs: Vec<ControlFlowGraph> = Vec::with_capacity(num_funcs);
        let mut frus: Vec<FunctionRegisterUsage> = Vec::with_capacity(num_funcs);

        let t_cfg = profile.as_ref().map(|_| Instant::now());
        for (i, func_code) in functions.iter().enumerate() {
            let cfg = ControlFlowGraph::create(&mut arena, &func_code.code);
            let fru = if i != 0 {
                run_register_usage(&mut arena, &cfg)
            } else {
                FunctionRegisterUsage::default()
            };
            cfgs.push(cfg);
            frus.push(fru);
        }
        if let (Some(t), Some(p)) = (t_cfg, profile.as_deref_mut()) {
            let dt = t.elapsed().as_nanos() as u64;
            p.cfg_create_ns += dt;
            p.ssa_ns += dt;
        }

        let mut hfm =
            HelperFunctionManager::new(vec![FuncId::NONE; num_funcs], self.definitions.stage);

        for (i, mut cfg) in cfgs.into_iter().enumerate() {
            let (in_args, out_args) = if i != 0 {
                (
                    frus[i].in_arguments.len() as i32,
                    frus[i].out_arguments.len() as i32,
                )
            } else {
                (0, 0)
            };

            if !cfg.blocks.is_empty() {
                let t_dom = profile.as_ref().map(|_| Instant::now());
                fixup_calls(&mut arena, &cfg.blocks, &frus);
                find_dominators(&mut arena, &cfg);
                find_dominance_frontiers(&mut arena, &cfg.blocks);
                if let (Some(t), Some(p)) = (t_dom, profile.as_deref_mut()) {
                    let dt = t.elapsed().as_nanos() as u64;
                    p.dominators_ns += dt;
                    p.ssa_ns += dt;
                }

                let t_ren = profile.as_ref().map(|_| Instant::now());
                rename_ssa(&mut arena, &cfg.blocks);
                if let (Some(t), Some(p)) = (t_ren, profile.as_deref_mut()) {
                    let dt = t.elapsed().as_nanos() as u64;
                    p.rename_ssa_ns += dt;
                    p.ssa_ns += dt;
                }

                if let Some(run_opt) = hooks.run_opt_and_transforms.as_deref_mut() {
                    let t_opt = profile.as_ref().map(|_| Instant::now());
                    let mut pass_ctx = LoweringPassContext {
                        arena: &mut arena,
                        blocks: &mut cfg.blocks,
                        hfm: &mut hfm,
                        definitions: &self.definitions,
                        resource_manager: &mut resource_manager,
                        gpu_accessor,
                        options: &self.options,
                        used_features: &mut used_features,
                    };
                    run_opt(&mut pass_ctx)?;
                    if let (Some(t), Some(p)) = (t_opt, profile.as_deref_mut()) {
                        p.opt_transforms_ns += t.elapsed().as_nanos() as u64;
                    }
                }
            }

            let func_id = arena.alloc_function(IrFunction::new(
                cfg.blocks,
                format!("fun{i}"),
                false,
                in_args,
                out_args,
            ));
            hfm.set_function(i, func_id);
        }

        // NX-190: post-lowering shared memory fence pass across all functions.
        if let Some(run_fence) = hooks.run_shared_memory_fence.as_deref_mut() {
            let t_fence = profile.as_ref().map(|_| Instant::now());
            run_fence(
                &mut arena,
                num_funcs,
                &mut hfm,
                self.definitions.stage,
                used_features,
            );
            if let (Some(t), Some(p)) = (t_fence, profile.as_deref_mut()) {
                let dt = t.elapsed().as_nanos() as u64;
                p.shared_fence_ns += dt;
                p.opt_transforms_ns += dt;
            }
        }

        let funcs = hfm.into_functions();

        // NX-172: unify element types for array-of-textures/images (PRAGMATA).
        let t_unify = profile.as_ref().map(|_| Instant::now());
        resource_manager.unify_array_types(&mut arena, &funcs);
        if let (Some(t), Some(p)) = (t_unify, profile) {
            p.opt_transforms_ns += t.elapsed().as_nanos() as u64;
        }

        let defs = self.get_definitions(as_compute, gpu_accessor);
        Ok(build_translated_ir(
            arena,
            funcs,
            self.program.attribute_usage.clone(),
            defs,
            self.definitions.clone(),
            resource_manager,
            gpu_accessor,
            &self.options,
            used_features,
            clip_distances_written,
        ))
    }

    fn get_definitions(
        &self,
        vertex_as_compute: bool,
        gpu_accessor: &dyn GpuAccessor,
    ) -> ShaderDefinitions {
        if vertex_as_compute {
            ShaderDefinitions::new_compute(
                ShaderStage::Compute,
                32,
                if gpu_accessor.query_geometry_input_fixed() {
                    1
                } else {
                    32
                },
                1,
            )
        } else {
            self.definitions.clone()
        }
    }

    /// Generate the vertex passthrough shader that reads vertex-as-compute output storage buffer
    /// into regular vertex outputs (`TranslatorContext.GenerateVertexPassthroughForCompute`).
    pub fn generate_vertex_passthrough_for_compute_ir(
        &self,
        gpu_accessor: &dyn GpuAccessor,
    ) -> TranslatedIr {
        let mut attribute_usage = AttributeUsage::new();
        let mut resource_manager = ResourceManager::new(ShaderStage::Vertex, None);

        let reservations = self.get_resource_reservations(gpu_accessor);
        let vertex_info_cb_binding = reservations.vertex_info_constant_buffer_binding;

        if self.stage() == ShaderStage::Vertex {
            resource_manager
                .properties
                .add_or_update_constant_buffer(BufferDefinition::new(
                    BufferLayout::Std140,
                    0,
                    vertex_info_cb_binding,
                    "vb_info",
                    VertexInfoBuffer::structure_type(),
                ));
        }

        let vertex_input_struct = StructureType::new(vec![StructureField::new(
            AggregateType::ARRAY | AggregateType::FP32,
            "data",
            0,
        )]);
        let vertex_data_sb_binding = reservations.vertex_output_storage_buffer_binding;
        resource_manager
            .properties
            .add_or_update_storage_buffer(BufferDefinition::new(
                BufferLayout::Std430,
                1,
                vertex_data_sb_binding,
                "vb_input",
                vertex_input_struct,
            ));

        let mut arena = IrArena::new();
        let ops = {
            let mut context = EmitterContext::new_standalone(&mut arena);

            let mut vertex_index = if self.options.target_api == TargetApi::OpenGL {
                context.load_io(StorageKind::Input, IoVariable::VertexId, None)
            } else {
                context.load_io(StorageKind::Input, IoVariable::VertexIndex, None)
            };

            if self.stage() == ShaderStage::Vertex {
                let c_vc = context.const_i32(VertexInfoBufferField::VertexCounts as i32);
                let c0 = context.const_i32(0);
                let vertex_count = context.load_binding_2(
                    StorageKind::ConstantBuffer,
                    vertex_info_cb_binding,
                    c_vc,
                    c0,
                );

                let instance_id = if self.options.target_api == TargetApi::OpenGL {
                    context.load_io(StorageKind::Input, IoVariable::InstanceId, None)
                } else {
                    context.load_io(StorageKind::Input, IoVariable::InstanceIndex, None)
                };

                let inst_vtx = context.imultiply(instance_id, vertex_count);
                vertex_index = context.iadd(inst_vtx, vertex_index);
            }

            let c_stride = context.const_i32(reservations.output_size_per_invocation);
            let base_offset = context.imultiply(vertex_index, c_stride);

            for (io_def, &input_offset) in reservations.offsets() {
                if io_def.storage_kind != StorageKind::Output {
                    continue;
                }

                let vertex_offset = if input_offset != 0 {
                    let c_in = context.const_i32(input_offset);
                    context.iadd(base_offset, c_in)
                } else {
                    base_offset
                };
                let c0 = context.const_i32(0);
                let value = context.load_binding_2(
                    StorageKind::StorageBuffer,
                    vertex_data_sb_binding,
                    c0,
                    vertex_offset,
                );

                if io_def.io_variable == IoVariable::UserDefined {
                    let c_loc = context.const_i32(io_def.location);
                    let c_comp = context.const_i32(io_def.component);
                    context.store_io_array(
                        StorageKind::Output,
                        io_def.io_variable,
                        None,
                        c_loc,
                        c_comp,
                        value,
                    );
                    attribute_usage.set_output_user_attribute(io_def.location);
                } else if ResourceReservations::is_vector_or_array_variable(io_def.io_variable) {
                    let c_comp = context.const_i32(io_def.component);
                    context.store_io_elem(
                        StorageKind::Output,
                        io_def.io_variable,
                        None,
                        c_comp,
                        value,
                    );
                } else {
                    context.store_io(StorageKind::Output, io_def.io_variable, None, value);
                }
            }

            context.into_operations()
        };

        let cfg = ControlFlowGraph::create(&mut arena, &ops);
        let main_fn = arena.alloc_function(IrFunction::new(cfg.blocks, "main", false, 0, 0));

        let (tfb_outputs, tfb_vec_map) = get_transform_feedback_outputs(gpu_accessor);
        let mut definitions = ShaderDefinitions::new_transform_feedback(
            ShaderStage::Vertex,
            tfb_vec_map,
            tfb_outputs,
        );
        definitions.last_in_vertex_pipeline = true;

        build_translated_ir(
            arena,
            vec![main_fn],
            attribute_usage,
            definitions.clone(),
            definitions,
            resource_manager,
            gpu_accessor,
            &self.options,
            FeatureFlags::NONE,
            0,
        )
    }

    /// Generate the synthetic geometry passthrough shader used when the host lacks
    /// `VK_NV_geometry_shader_passthrough` (`TranslatorContext.GenerateGeometryPassthrough`).
    pub fn generate_geometry_passthrough_ir(&self, gpu_accessor: &dyn GpuAccessor) -> TranslatedIr {
        let mut output_attributes_mask = self.program.attribute_usage.used_output_attributes;
        let layer_output_attr = self.layer_output_attribute;

        if self.layer_output_written {
            let attr_idx = (layer_output_attr - attribute_consts::USER_ATTRIBUTE_BASE) / 16;
            if (0..32).contains(&attr_idx) {
                output_attributes_mask |= 1i32.wrapping_shl(attr_idx as u32);
            }
        }

        let (output_topology, max_output_vertices) = match self.definitions.input_topology() {
            InputTopology::Points => (OutputTopology::PointList, 1),
            InputTopology::Lines | InputTopology::LinesAdjacency => (OutputTopology::LineStrip, 2),
            _ => (OutputTopology::TriangleStrip, 3),
        };

        let attribute_usage = AttributeUsage::new();
        let resource_manager = ResourceManager::new(ShaderStage::Geometry, None);

        let mut arena = IrArena::new();
        let ops = {
            let mut context = EmitterContext::new_standalone(&mut arena);

            for v in 0..max_output_vertices {
                let mut out_attrs_mask = output_attributes_mask as u32;
                while out_attrs_mask != 0 {
                    let attr_index = out_attrs_mask.trailing_zeros() as i32;
                    out_attrs_mask &= !(1u32 << (attr_index as u32));

                    for c in 0..4 {
                        let attr = attribute_consts::USER_ATTRIBUTE_BASE + attr_index * 16 + c * 4;
                        let c_attr_idx = context.const_i32(attr_index);
                        let c_v = context.const_i32(v);
                        let c_c = context.const_i32(c);
                        let value = context.load_io_array(
                            StorageKind::Input,
                            IoVariable::UserDefined,
                            Some(c_attr_idx),
                            c_v,
                            c_c,
                        );

                        if attr == layer_output_attr && self.layer_output_written {
                            context.store_io(StorageKind::Output, IoVariable::Layer, None, value);
                        } else {
                            let c_attr_idx = context.const_i32(attr_index);
                            let c_c = context.const_i32(c);
                            context.store_io_array(
                                StorageKind::Output,
                                IoVariable::UserDefined,
                                None,
                                c_attr_idx,
                                c_c,
                                value,
                            );
                        }
                    }
                }

                for c in 0..4 {
                    let c_v = context.const_i32(v);
                    let c_c = context.const_i32(c);
                    let value = context.load_io_elem(
                        StorageKind::Input,
                        IoVariable::Position,
                        Some(c_v),
                        c_c,
                    );
                    let c_c = context.const_i32(c);
                    context.store_io_elem(
                        StorageKind::Output,
                        IoVariable::Position,
                        None,
                        c_c,
                        value,
                    );
                }

                context.emit_vertex();
            }

            context.end_primitive();
            context.into_operations()
        };

        let cfg = ControlFlowGraph::create(&mut arena, &ops);
        let main_fn = arena.alloc_function(IrFunction::new(cfg.blocks, "main", false, 0, 0));

        let definitions = ShaderDefinitions::new_graphics(
            ShaderStage::Geometry,
            gpu_accessor.query_graphics_state(),
            false,
            1,
            output_topology,
            max_output_vertices,
            Vec::new(),
            0,
            false,
            false,
            false,
            0,
            None,
        );

        build_translated_ir(
            arena,
            vec![main_fn],
            attribute_usage,
            definitions.clone(),
            definitions,
            resource_manager,
            gpu_accessor,
            &self.options,
            FeatureFlags::RT_LAYER,
            0,
        )
    }
}

// ---- Helper functions ported from Translator.cs & TranslatorContext.cs ----

fn create_compute_definitions(gpu_accessor: &dyn GpuAccessor) -> ShaderDefinitions {
    ShaderDefinitions::new_compute(
        ShaderStage::Compute,
        gpu_accessor.query_compute_local_size_x(),
        gpu_accessor.query_compute_local_size_y(),
        gpu_accessor.query_compute_local_size_z(),
    )
}

fn create_graphics_definitions(
    gpu_accessor: &dyn GpuAccessor,
    header: &ShaderHeader,
) -> ShaderDefinitions {
    let (tfb_outputs, tfb_vec_map) = get_transform_feedback_outputs(gpu_accessor);
    let mut defs = ShaderDefinitions::new_graphics(
        header.stage,
        gpu_accessor.query_graphics_state(),
        header.stage == ShaderStage::Geometry && header.gp_passthrough,
        header.threads_per_input_primitive,
        header.output_topology.unwrap_or(OutputTopology::PointList),
        header.max_output_vertex_count,
        header.imap_types.to_vec(),
        header.omap_targets,
        header.omap_sample_mask,
        header.omap_depth,
        gpu_accessor.query_host_supports_scaled_vertex_formats(),
        tfb_vec_map,
        tfb_outputs,
    );
    defs.output_words = header.output_words.clone().unwrap_or_default();
    defs.per_patch_attribute_count = header.per_patch_attribute_count;
    defs
}

/// Build the 192-word transform feedback output table and 64-bit vector map
/// (`Translator.GetTransformFeedbackOutputs`).
pub fn get_transform_feedback_outputs(
    gpu_accessor: &dyn GpuAccessor,
) -> (Option<Vec<TransformFeedbackOutput>>, u64) {
    let enabled = gpu_accessor.query_transform_feedback_enabled()
        && gpu_accessor.query_host_supports_transform_feedback();
    if !enabled {
        return (None, 0);
    }

    let mut outputs = vec![TransformFeedbackOutput::default(); 0xc0];
    let mut vec_map = 0u64;

    for tfb_index in 0..4 {
        let locations = gpu_accessor.query_transform_feedback_varying_locations(tfb_index);
        let stride = gpu_accessor.query_transform_feedback_stride(tfb_index);

        for (i, &word_offset) in locations.iter().enumerate() {
            if (word_offset as usize) < 0xc0 {
                outputs[word_offset as usize] =
                    TransformFeedbackOutput::new(tfb_index, (i as i32) * 4, stride);
                vec_map |= 1u64 << (word_offset / 4);
            }
        }
    }

    (Some(outputs), vec_map)
}

#[inline]
const fn get_local_memory_size(header: &ShaderHeader) -> i32 {
    header.shader_local_memory_low_size
        + header.shader_local_memory_high_size
        + (header.shader_local_memory_crs_size / THREADS_PER_WARP)
}

fn is_load_user_defined(arena: &IrArena, node: NodeId) -> bool {
    let Some(op) = arena.op(node) else {
        return false;
    };
    op.inst == Instruction::LOAD
        && op
            .sources
            .first()
            .and_then(|&s| arena.operand(s))
            .is_some_and(|o| o.value == IoVariable::UserDefined as i32)
}

fn is_store_user_defined(arena: &IrArena, node: NodeId) -> bool {
    let Some(op) = arena.op(node) else {
        return false;
    };
    op.inst == Instruction::STORE
        && op
            .sources
            .first()
            .and_then(|&s| arena.operand(s))
            .is_some_and(|o| o.value == IoVariable::UserDefined as i32)
}

/// Merge VertexA (`a`) and VertexB (`b`) emitted function lists (`TranslatorContext.Combine`).
pub fn combine_functions(
    arena: &mut IrArena,
    a: &[FunctionCode],
    b: &[FunctionCode],
    a_start: usize,
) -> Vec<FunctionCode> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }

    let mut ops: Vec<NodeId> = Vec::with_capacity(a[0].code.len() + b[0].code.len());
    let mut temps =
        [polar_xlate_ir::OperandId::NONE; (attribute_consts::USER_ATTRIBUTES_COUNT * 4) as usize];
    let lbl_b = arena.label();

    for &node in a[0].code.iter().skip(a_start) {
        if is_store_user_defined(arena, node) {
            let (t_index, value_src) = match arena.op(node) {
                Some(op) if op.sources.len() >= 3 => {
                    let loc = arena.operand(op.sources[1]).map_or(0, |o| o.value);
                    let comp = arena.operand(op.sources[2]).map_or(0, |o| o.value);
                    let val = op.sources[op.sources.len() - 1];
                    ((loc * 4 + comp) as usize, val)
                }
                _ => (usize::MAX, polar_xlate_ir::OperandId::NONE),
            };
            if let Some(slot) = temps.get_mut(t_index) {
                if slot.is_none() {
                    *slot = arena.local();
                }
                let temp = *slot;
                arena.set_single_dest(node, temp);
                arena.turn_into_copy(node, value_src);
            }
        }

        if arena
            .op(node)
            .is_some_and(|o| o.inst == Instruction::RETURN)
        {
            ops.push(arena.alloc_op(Instruction::BRANCH, lbl_b, &[]));
        } else {
            ops.push(node);
        }
    }

    ops.push(arena.alloc_op(Instruction::MARK_LABEL, lbl_b, &[]));

    for &node in &b[0].code {
        if is_load_user_defined(arena, node) {
            let t_index = match arena.op(node) {
                Some(op) if op.sources.len() >= 3 => {
                    let loc = arena.operand(op.sources[1]).map_or(0, |o| o.value);
                    let comp = arena.operand(op.sources[2]).map_or(0, |o| o.value);
                    (loc * 4 + comp) as usize
                }
                _ => usize::MAX,
            };
            if let Some(&temp) = temps.get(t_index) {
                if temp.is_some() {
                    arena.turn_into_copy(node, temp);
                }
            }
        }
        ops.push(node);
    }

    let mut output = Vec::with_capacity(a.len() + b.len() - 1);
    output.push(FunctionCode { code: ops });
    output.extend(a.iter().skip(1).cloned());
    output.extend(b.iter().skip(1).cloned());
    output
}

fn emit_outputs_initialization(context: &mut EmitterContext<'_>) {
    let (
        stage,
        dual_source_blend,
        gp_passthrough,
        uses_viewport_mask,
        supports_gs_passthrough,
        supports_viewport_mask,
        mut next_attr_comps,
        passthrough_attributes,
        next_per_patch,
        next_uses_fixed_func,
        supports_layer_vs_tess,
        clip_distances_written,
        free_fixed_attrs,
    ) = match context.env() {
        Some(env) => {
            let stage = env.definitions.stage;
            let supports_layer = env
                .gpu_accessor
                .query_host_supports_layer_vertex_tessellation();
            let mut fixed_attrs = Vec::new();
            if env.attribute_usage.next_uses_fixed_func_attributes {
                let start = if supports_layer { 0 } else { 1 };
                for i in start..(start + 5 + attribute_consts::TEX_COORD_COUNT) {
                    let idx = env.attribute_usage.get_free_user_attribute(true, i);
                    if idx < 0 {
                        break;
                    }
                    fixed_attrs.push(idx);
                }
            }
            (
                stage,
                env.gpu_accessor
                    .query_graphics_state()
                    .dual_source_blend_enable,
                env.definitions.gp_passthrough,
                env.uses_viewport_mask,
                env.gpu_accessor
                    .query_host_supports_geometry_shader_passthrough(),
                env.gpu_accessor.query_host_supports_viewport_mask(),
                env.attribute_usage.next_input_attributes_components,
                env.attribute_usage.passthrough_attributes,
                env.attribute_usage
                    .next_used_input_attributes_per_patch
                    .iter()
                    .copied()
                    .collect::<Vec<i32>>(),
                env.attribute_usage.next_uses_fixed_func_attributes,
                supports_layer,
                context.program().map_or(0, |p| p.clip_distances_written),
                fixed_attrs,
            )
        }
        None => return,
    };

    let _ = (next_uses_fixed_func, supports_layer_vs_tess);

    if stage == ShaderStage::Compute {
        return;
    }

    if stage == ShaderStage::Fragment {
        if dual_source_blend {
            for i in 0..4 {
                let c1 = context.const_i32(1);
                let ci = context.const_i32(i);
                let z = context.const_f32(0.0);
                context.store_io_array(
                    StorageKind::Output,
                    IoVariable::FragmentOutputColor,
                    None,
                    c1,
                    ci,
                    z,
                );
            }
        }
        return;
    }

    if stage == ShaderStage::Vertex {
        for c in 0..4 {
            let cc = context.const_i32(c);
            let val = context.const_f32(if c == 3 { 1.0 } else { 0.0 });
            context.store_io_elem(StorageKind::Output, IoVariable::Position, None, cc, val);
        }
        if clip_distances_written != 0 {
            for i in 0..8 {
                let ci = context.const_i32(i);
                let z = context.const_f32(0.0);
                context.store_io_elem(StorageKind::Output, IoVariable::ClipDistance, None, ci, z);
            }
        }
    }

    // Polar fix (NieR:Automata): emulated passthrough GS starts with all viewports enabled (-1).
    if stage == ShaderStage::Geometry
        && gp_passthrough
        && uses_viewport_mask
        && !supports_gs_passthrough
        && supports_viewport_mask
    {
        let c0 = context.const_i32(0);
        let neg1 = context.const_i32(-1);
        context.store_io_elem(
            StorageKind::Output,
            IoVariable::ViewportMask,
            None,
            c0,
            neg1,
        );
    }

    while next_attr_comps != 0 {
        let index = next_attr_comps.trailing_zeros() as i32;
        let vec_index = index / 4;
        next_attr_comps &= !(1u128 << (index as u32));

        if (passthrough_attributes & (1i32.wrapping_shl(vec_index as u32))) != 0 {
            continue;
        }

        initialize_output_component(context, vec_index, index & 3, false);
    }

    for vec_index in next_per_patch {
        for c in 0..4 {
            initialize_output_component(context, vec_index, c, true);
        }
    }

    for index in free_fixed_attrs {
        for c in 0..4 {
            initialize_output_component(context, index, c, false);
        }
    }
}

fn initialize_output_component(
    context: &mut EmitterContext<'_>,
    location: i32,
    c: i32,
    per_patch: bool,
) {
    let (oa_indexing, stage) = match context.env() {
        Some(env) => (env.definitions.oa_indexing, env.definitions.stage),
        None => return,
    };

    let storage_kind = if per_patch {
        StorageKind::OutputPerPatch
    } else {
        StorageKind::Output
    };
    let val = context.const_f32(if c == 3 { 1.0 } else { 0.0 });

    if oa_indexing {
        let invocation_id = if stage == ShaderStage::TessellationControl && !per_patch {
            Some(context.load_io(StorageKind::Input, IoVariable::InvocationId, None))
        } else {
            None
        };
        let index = context.const_i32(location * 4 + c);
        context.store_io_elem(
            storage_kind,
            IoVariable::UserDefined,
            invocation_id,
            index,
            val,
        );
    } else if stage == ShaderStage::TessellationControl && !per_patch {
        let invocation_id = context.load_io(StorageKind::Input, IoVariable::InvocationId, None);
        let c_loc = context.const_i32(location);
        let c_c = context.const_i32(c);
        context.store_io_array(
            storage_kind,
            IoVariable::UserDefined,
            Some(c_loc),
            invocation_id,
            c_c,
            val,
        );
    } else {
        let c_loc = context.const_i32(location);
        let c_c = context.const_i32(c);
        context.store_io_array(storage_kind, IoVariable::UserDefined, None, c_loc, c_c, val);
    }
}

fn emit_ops_ampere(
    context: &mut EmitterContext<'_>,
    function: &DecodedFunction,
    block: &DecodedBlock,
    emit_inst: &mut dyn FnMut(&mut EmitterContext<'_>, InstOp),
) {
    let mut deferrer = AmpereWriteDeferrer::new();
    let debug_mode = context
        .env()
        .is_some_and(|env| env.options.flags.contains(TranslationFlags::DEBUG_MODE));

    for (op_index, &op) in block.opcodes.iter().enumerate() {
        let a = AmpereOp::new(op.raw_opcode, op.raw_opcode_hi);
        let wait = a.bits(116, 122);
        let write_barrier = a.bits(110, 113);

        for b in 0..6 {
            if (wait & (1 << b)) != 0 {
                deferrer.commit(context, b);
            }
        }

        if a.opcode() == AMPERE_OPCODE_DEPBAR || op.props.contains(InstProps::BRA) {
            deferrer.commit_all(context);
        }

        if debug_mode {
            context.add_comment(format!(
                "0x{:06X}: 0x{:016X}{:016X} {:?}",
                op.address, op.raw_opcode_hi, op.raw_opcode, op.name
            ));
        }

        if a.pred() == register_consts::PREDICATE_TRUE_INDEX && a.pred_inv() {
            continue;
        }

        let op_start = context.operations_count();
        let mut pred_skip_lbl = None;
        let mut guard_pred = None;

        if a.pred() != register_consts::PREDICATE_TRUE_INDEX && a.opcode() != AMPERE_OPCODE_BRA {
            let label = if op_index == block.opcodes.len() - 1
                && block.has_next()
                && write_barrier >= 6
                && deferrer.is_empty()
            {
                let next_addr = function.block(block.successors[0]).address;
                context.get_label(next_addr)
            } else {
                let lbl = context.label();
                pred_skip_lbl = Some(lbl);
                lbl
            };

            let pred_type = if AmpereTable::has_uniform_guard(a.opcode()) {
                RegisterType::UniformPredicate
            } else {
                RegisterType::Predicate
            };
            let pred = context.register_parts(a.pred(), pred_type);
            guard_pred = Some(pred);

            if a.pred_inv() {
                context.branch_if_true(label, pred);
            } else {
                context.branch_if_false(label, pred);
            }
        }

        context.curr_op = Some(op);
        emit_inst(context, op);

        if let Some(lbl) = pred_skip_lbl {
            context.mark_label(lbl);
        }

        if (0..6).contains(&write_barrier) && !op.props.contains(InstProps::BRA) {
            deferrer.defer_writes(
                context,
                op_start,
                write_barrier as usize,
                guard_pred,
                a.pred_inv(),
            );
        }
    }

    deferrer.commit_all(context);
}

fn emit_ops_maxwell(
    context: &mut EmitterContext<'_>,
    function: &DecodedFunction,
    block: &DecodedBlock,
    emit_inst: &mut dyn FnMut(&mut EmitterContext<'_>, InstOp),
) {
    let debug_mode = context
        .env()
        .is_some_and(|env| env.options.flags.contains(TranslationFlags::DEBUG_MODE));

    for (op_index, &op) in block.opcodes.iter().enumerate() {
        if debug_mode {
            let inst_name = if op.name != InstName::Invalid {
                format!("{:?}", op.name)
            } else {
                context.log(&format!(
                    "Invalid instruction at 0x{:06X} (0x{:016X}).",
                    op.address, op.raw_opcode
                ));
                "???".to_owned()
            };
            context.add_comment(format!(
                "0x{:06X}: 0x{:016X} {inst_name}",
                op.address, op.raw_opcode
            ));
        }

        let op_cond = InstConditional(op.raw_opcode);
        let mut no_pred = op.props.contains(InstProps::NO_PRED);
        if !no_pred && op_cond.pred() == register_consts::PREDICATE_TRUE_INDEX && op_cond.pred_inv()
        {
            continue;
        }

        let mut pred_skip_lbl = None;

        if is_pop_branch(op.name) {
            no_pred = block.sync_targets.len() <= 1;
        } else if op.name == InstName::Bra {
            no_pred = true;
        }

        if !(op_cond.pred() == register_consts::PREDICATE_TRUE_INDEX || no_pred) {
            let label = if op_index == block.opcodes.len() - 1 && block.has_next() {
                let next_addr = function.block(block.successors[0]).address;
                context.get_label(next_addr)
            } else {
                let lbl = context.label();
                pred_skip_lbl = Some(lbl);
                lbl
            };

            let pred = context.register_parts(op_cond.pred(), RegisterType::Predicate);
            if op_cond.pred_inv() {
                context.branch_if_true(label, pred);
            } else {
                context.branch_if_false(label, pred);
            }
        }

        context.curr_op = Some(op);
        emit_inst(context, op);

        if let Some(lbl) = pred_skip_lbl {
            context.mark_label(lbl);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_translated_ir(
    arena: IrArena,
    functions: Vec<FuncId>,
    attribute_usage: AttributeUsage,
    definitions: ShaderDefinitions,
    original_definitions: ShaderDefinitions,
    resource_manager: ResourceManager,
    gpu_accessor: &dyn GpuAccessor,
    options: &TranslationOptions,
    used_features: FeatureFlags,
    clip_distances_written: u8,
) -> TranslatedIr {
    let geometry_vertices_per_primitive = match original_definitions.output_topology {
        OutputTopology::LineStrip => 2,
        OutputTopology::TriangleStrip => 3,
        _ => 1,
    };

    let program_info = ShaderProgramInfo {
        cbuffers: resource_manager.get_constant_buffer_descriptors(),
        sbuffers: resource_manager.get_storage_buffer_descriptors(),
        textures: resource_manager.get_texture_descriptors(true),
        images: resource_manager.get_image_descriptors(true),
        stage: original_definitions.stage,
        geometry_vertices_per_primitive,
        geometry_max_output_vertices: original_definitions.max_output_vertices,
        threads_per_input_primitive: original_definitions.threads_per_input_primitive,
        uses_frag_coord: used_features.contains(FeatureFlags::FRAG_COORD_XY),
        uses_instance_id: used_features.contains(FeatureFlags::INSTANCE_ID),
        uses_draw_parameters: used_features.contains(FeatureFlags::DRAW_PARAMETERS),
        uses_rt_layer: used_features.contains(FeatureFlags::RT_LAYER),
        clip_distances_written,
        fragment_output_map: original_definitions.omap_targets,
    };

    let host_capabilities = HostCapabilities::from_accessor(gpu_accessor, options.flags);

    TranslatedIr {
        arena,
        functions,
        attribute_usage,
        definitions,
        original_definitions,
        resource_manager,
        used_features,
        clip_distances_written,
        program_info,
        host_capabilities,
    }
}
