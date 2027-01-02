// SPDX-License-Identifier: MIT
//! IR emitter context (`EmitterContext.cs`) and translation environment bridge.
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Translation/EmitterContext.cs`,
//! `EmitterContextInsts.cs`, and the Ampere scoreboard write-deferral model in
//! `Translator.cs` (`DeferAmpereWrites`).

pub mod ampere_defer;
pub mod insts;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use polar_xlate_decoders::{
    DecodedBlock, DecodedBlockId, DecodedFunction, DecodedProgram, InstOp, SyncLocalId,
};
use polar_xlate_ir::{
    AlphaTestOp, AttributeUsage, GpuAccessor, InputTopology, Instruction, IoVariable, IrArena,
    NodeId, OperandId, Register, RegisterType, SamplerType, SetBindingPair, ShaderStage,
    StorageKind, SupportBuffer, SupportBufferField, TextureFlags, TextureFormat, TranslationFlags,
    TranslationOptions, VertexInfoBufferField,
};

use crate::definitions::{ResourceReservations, ShaderDefinitions};
use crate::resources::ResourceManager;

pub use ampere_defer::{AmpereWriteDeferrer, DeferredWrite};

/// Read-only translation environment supplied by `TranslatorContext` during shader emission.
///
/// Replaces `context.TranslatorContext` accesses across `EmitterContext` and all instruction
/// emitters while keeping `polar-xlate-emit` acyclic below `polar-xlate-opt`.
pub struct EmitEnv<'a> {
    pub gpu_accessor: &'a mut dyn GpuAccessor,
    pub definitions: &'a ShaderDefinitions,
    pub options: &'a TranslationOptions,
    pub attribute_usage: &'a AttributeUsage,
    pub uses_direct_cbe: bool,
    pub uses_viewport_mask: bool,
}

impl<'a> EmitEnv<'a> {
    #[inline]
    pub const fn stage(&self) -> ShaderStage {
        self.definitions.stage
    }

    /// Return the fragment depth output register index (`TranslatorContext.GetDepthRegister`).
    ///
    /// Polar fix: color outputs take 4 registers per render target with any enabled component,
    /// and depth is two registers after the last of them (`4 * enabled_targets + 1`), rather
    /// than upstream's `popcount(omap_targets) + 1`.
    pub fn get_depth_register(&self) -> i32 {
        let mut targets = 0i32;
        for rt in 0..8 {
            if (self.definitions.omap_targets & (0xf << (rt * 4))) != 0 {
                targets += 1;
            }
        }
        targets * 4 + 1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BrxTarget {
    selector: OperandId,
    expected_value: i32,
    next_target_address: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BlockLabel {
    label: OperandId,
    brx_target: Option<BrxTarget>,
}

/// Mutable IR emission buffer and shader-stage lifecycle context (`EmitterContext.cs`).
///
/// Supports two modes matching C#:
/// - **Standalone mode** ([`EmitterContext::new_standalone`]): lightweight IR builder backed only
///   by `&mut IrArena`, used by helper functions, optimization passes, and unit tests.
/// - **Full translation mode** ([`EmitterContext::new`]): bound to [`EmitEnv`],
///   [`ResourceManager`], and [`DecodedProgram`]; automatically emits stage prologues via
///   `emit_start()` upon construction.
pub struct EmitterContext<'a> {
    pub arena: &'a mut IrArena,
    env: Option<EmitEnv<'a>>,
    resource_manager: Option<&'a mut ResourceManager>,
    program: Option<&'a DecodedProgram>,

    pub vertex_as_compute: bool,
    pub is_non_main: bool,

    pub curr_function_index: Option<usize>,
    pub curr_block_id: Option<DecodedBlockId>,
    pub curr_op: Option<InstOp>,

    /// Last `Operation.global_vector_group` handed out (`InstEmitAmpereMem.ALdg`,
    /// `InstEmitMemory.EmitLoad`); `0` means no vector access (`NX-100`).
    pub global_vector_groups: i32,
    /// Layer output attribute offset recorded when host lacks vertex/tess layer support
    /// (`TranslatorContext.SetLayerOutputAttribute`).
    pub layer_output_attribute: i32,

    operations: Vec<NodeId>,
    labels: BTreeMap<u64, BlockLabel>,
    sync_locals: BTreeMap<SyncLocalId, OperandId>,
}

impl<'a> EmitterContext<'a> {
    /// Construct a lightweight standalone `EmitterContext` (`new EmitterContext()`).
    pub fn new_standalone(arena: &'a mut IrArena) -> Self {
        Self {
            arena,
            env: None,
            resource_manager: None,
            program: None,
            vertex_as_compute: false,
            is_non_main: false,
            curr_function_index: None,
            curr_block_id: None,
            curr_op: None,
            global_vector_groups: 0,
            layer_output_attribute: 0,
            operations: Vec::new(),
            labels: BTreeMap::new(),
            sync_locals: BTreeMap::new(),
        }
    }

    /// Construct a full shader translation `EmitterContext` and emit the stage prologue
    /// (`EmitterContext(TranslatorContext, ResourceManager, DecodedProgram, bool, bool)`).
    pub fn new(
        arena: &'a mut IrArena,
        env: EmitEnv<'a>,
        resource_manager: &'a mut ResourceManager,
        program: &'a DecodedProgram,
        vertex_as_compute: bool,
        is_non_main: bool,
    ) -> Self {
        let mut ctx = Self {
            arena,
            env: Some(env),
            resource_manager: Some(resource_manager),
            program: Some(program),
            vertex_as_compute,
            is_non_main,
            curr_function_index: None,
            curr_block_id: None,
            curr_op: None,
            global_vector_groups: 0,
            layer_output_attribute: 0,
            operations: Vec::new(),
            labels: BTreeMap::new(),
            sync_locals: BTreeMap::new(),
        };
        ctx.emit_start();
        ctx
    }

    #[inline]
    pub fn env(&self) -> Option<&EmitEnv<'a>> {
        self.env.as_ref()
    }

    #[inline]
    pub fn env_mut(&mut self) -> Option<&mut EmitEnv<'a>> {
        self.env.as_mut()
    }

    /// Forward a diagnostic log message to the bound [`GpuAccessor`], if present.
    #[inline]
    pub fn log(&mut self, message: &str) {
        if let Some(env) = self.env.as_mut() {
            env.gpu_accessor.log(message);
        }
    }

    /// Record a remapped vertex/tessellation layer output attribute offset
    /// (`TranslatorContext.SetLayerOutputAttribute`).
    #[inline]
    pub fn set_layer_output_attribute(&mut self, attr: i32) {
        self.layer_output_attribute = attr;
    }

    #[inline]
    pub fn resource_manager(&self) -> Option<&ResourceManager> {
        self.resource_manager.as_deref()
    }

    #[inline]
    pub fn resource_manager_mut(&mut self) -> Option<&mut ResourceManager> {
        self.resource_manager.as_deref_mut()
    }

    /// Allocate or return the binding for constant buffer `slot` using the bound
    /// `ResourceManager` and `GpuAccessor`.
    pub fn get_constant_buffer_binding(&mut self, slot: i32) -> i32 {
        if let (Some(rm), Some(env)) = (self.resource_manager.as_deref_mut(), self.env.as_mut()) {
            rm.get_constant_buffer_binding(env.gpu_accessor, slot)
        } else {
            slot
        }
    }

    /// Allocate or return the set/binding pair for a texture or image handle using the bound
    /// `ResourceManager` and `GpuAccessor`.
    #[allow(clippy::too_many_arguments)]
    pub fn get_texture_or_image_binding(
        &mut self,
        inst: Instruction,
        ty: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        cbuf_slot: i32,
        handle: i32,
        array_length: i32,
        separate: bool,
    ) -> SetBindingPair {
        if let (Some(rm), Some(env)) = (self.resource_manager.as_deref_mut(), self.env.as_mut()) {
            rm.get_texture_or_image_binding(
                env.gpu_accessor,
                inst,
                ty,
                format,
                flags,
                cbuf_slot,
                handle,
                array_length,
                separate,
            )
        } else {
            SetBindingPair::default()
        }
    }

    #[inline]
    pub fn program(&self) -> Option<&'a DecodedProgram> {
        self.program
    }

    #[inline]
    pub fn curr_function(&self) -> Option<&'a DecodedFunction> {
        let idx = self.curr_function_index?;
        self.program?.functions().get(idx)
    }

    #[inline]
    pub fn curr_block(&self) -> Option<&'a DecodedBlock> {
        let block_id = self.curr_block_id?;
        Some(self.curr_function()?.block(block_id))
    }

    /// Return the current instruction's low 64-bit raw opcode word (safe replacement for C#
    /// `GetOp<T>()`).
    #[inline]
    pub fn raw_opcode(&self) -> u64 {
        self.curr_op.map_or(0, |op| op.raw_opcode)
    }

    /// Return the current instruction's high 64-bit raw opcode word (Ampere SM86; 0 on Maxwell).
    #[inline]
    pub fn raw_opcode_hi(&self) -> u64 {
        self.curr_op.map_or(0, |op| op.raw_opcode_hi)
    }

    /// Decode the current instruction's raw 64-bit opcode word via a constructor/decoder closure.
    #[inline]
    pub fn decode_op<T>(&self, decoder: impl FnOnce(u64) -> T) -> T {
        decoder(self.raw_opcode())
    }

    /// Number of emitted IR nodes currently buffered.
    #[inline]
    pub fn operations_count(&self) -> usize {
        self.operations.len()
    }

    /// View the emitted IR node buffer.
    #[inline]
    pub fn operations(&self) -> &[NodeId] {
        &self.operations
    }

    /// Fetch the emitted IR node at `index` (used by Ampere scoreboard write deferral).
    #[inline]
    pub fn get_operation(&self, index: usize) -> Option<NodeId> {
        self.operations.get(index).copied()
    }

    /// Insert an emitted IR node at `index` (used by Ampere scoreboard write deferral).
    #[inline]
    pub fn insert_operation(&mut self, index: usize, node: NodeId) {
        let clamped = index.min(self.operations.len());
        self.operations.insert(clamped, node);
    }

    /// Consume the context and return the linear list of emitted IR nodes (`GetOperations()`).
    #[inline]
    pub fn into_operations(self) -> Vec<NodeId> {
        self.operations
    }

    /// Clone the emitted IR nodes without consuming the context.
    #[inline]
    pub fn get_operations(&self) -> Vec<NodeId> {
        self.operations.clone()
    }

    /// Resolve or lazily allocate the local operand for a decoder-assigned [`SyncLocalId`].
    pub fn get_sync_local(&mut self, id: SyncLocalId) -> OperandId {
        if let Some(&op) = self.sync_locals.get(&id) {
            return op;
        }
        let op = self.arena.local();
        self.sync_locals.insert(id, op);
        op
    }

    // ---- Arena operand constructors ----

    #[inline]
    pub fn argument(&mut self, value: i32) -> OperandId {
        self.arena.argument(value)
    }

    #[inline]
    pub fn cbuf(&mut self, slot: i32, offset: i32) -> OperandId {
        self.arena.cbuf(slot, offset)
    }

    #[inline]
    pub fn const_i32(&mut self, value: i32) -> OperandId {
        self.arena.const_i32(value)
    }

    #[inline]
    pub fn const_f32(&mut self, value: f32) -> OperandId {
        self.arena.const_f32(value)
    }

    #[inline]
    pub fn label(&mut self) -> OperandId {
        self.arena.label()
    }

    #[inline]
    pub fn local(&mut self) -> OperandId {
        self.arena.local()
    }

    #[inline]
    pub fn register(&mut self, reg: Register) -> OperandId {
        self.arena.register(reg)
    }

    #[inline]
    pub fn register_parts(&mut self, index: i32, ty: RegisterType) -> OperandId {
        self.arena.register_parts(index, ty)
    }

    #[inline]
    pub fn undef(&mut self) -> OperandId {
        self.arena.undef()
    }

    // ---- Core IR emission primitives ----

    /// Append an operation with an optional single destination and return `dest`.
    pub fn add(&mut self, inst: Instruction, dest: OperandId, sources: &[OperandId]) -> OperandId {
        let node = self.arena.alloc_op(inst, dest, sources);
        self.operations.push(node);
        dest
    }

    /// Append an operation with no destination and return its [`NodeId`].
    pub fn add_void(&mut self, inst: Instruction, sources: &[OperandId]) -> NodeId {
        let node = self.arena.alloc_op(inst, OperandId::NONE, sources);
        self.operations.push(node);
        node
    }

    /// Append a storage-tagged operation (`Load`/`Store`/`Atomic*`) and return `dest`.
    pub fn add_storage(
        &mut self,
        inst: Instruction,
        storage_kind: StorageKind,
        dest: OperandId,
        sources: &[OperandId],
    ) -> OperandId {
        let node = self
            .arena
            .alloc_storage_op(inst, storage_kind, dest, sources);
        self.operations.push(node);
        dest
    }

    /// Append an indexed operation (`Ballot`/`Unpack*`) and return `dest`.
    pub fn add_indexed(
        &mut self,
        inst: Instruction,
        index: i32,
        dest: OperandId,
        sources: &[OperandId],
    ) -> OperandId {
        let node = self.arena.alloc_indexed_op(inst, index, dest, sources);
        self.operations.push(node);
        dest
    }

    /// Append a two-destination operation (`Shuffle*` pair overloads) and return `dests`.
    pub fn add_pair(
        &mut self,
        inst: Instruction,
        dests: (OperandId, OperandId),
        sources: &[OperandId],
    ) -> (OperandId, OperandId) {
        let node = self
            .arena
            .alloc_multi_op(inst, 0, &[dests.0, dests.1], sources);
        self.operations.push(node);
        dests
    }

    /// Append a texture/image operation and return its [`NodeId`].
    #[allow(clippy::too_many_arguments)]
    pub fn add_texture(
        &mut self,
        inst: Instruction,
        ty: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        comp_index: i32,
        dests: &[OperandId],
        sources: &[OperandId],
    ) -> NodeId {
        let node = self.arena.alloc_texture_op(
            inst,
            ty,
            format,
            flags,
            set_and_binding.set_index,
            set_and_binding.binding,
            comp_index,
            dests,
            sources,
        );
        self.operations.push(node);
        node
    }

    /// Append a pre-allocated IR node (`Operation`, `TextureOperation`, or `Comment`).
    #[inline]
    pub fn add_node(&mut self, node: NodeId) {
        self.operations.push(node);
    }

    /// Append a debug comment node (`new CommentNode(...)`).
    pub fn add_comment(&mut self, comment: impl Into<String>) -> NodeId {
        let node = self.arena.alloc_comment(comment);
        self.operations.push(node);
        node
    }

    // ---- Block labels & BRX dispatch chains ----

    pub fn mark_label(&mut self, label: OperandId) {
        self.add(Instruction::MARK_LABEL, label, &[]);
    }

    pub fn get_label(&mut self, address: u64) -> OperandId {
        self.ensure_block_label(address).label
    }

    pub fn set_brx_target(
        &mut self,
        address: u64,
        selector: OperandId,
        expected_value: i32,
        next_target_address: u64,
    ) {
        let _ = self.ensure_block_label(address);
        if let Some(entry) = self.labels.get_mut(&address) {
            debug_assert!(entry.brx_target.is_none());
            entry.brx_target = Some(BrxTarget {
                selector,
                expected_value,
                next_target_address,
            });
        }
    }

    pub fn enter_block(&mut self, address: u64) {
        let block_label = self.ensure_block_label(address);
        self.mark_label(block_label.label);

        if let Some(brx) = block_label.brx_target {
            let next_lbl = self.get_label(brx.next_target_address);
            let expected = self.const_i32(brx.expected_value);
            let cmp = self.icompare_equal(brx.selector, expected);
            self.branch_if_false(next_lbl, cmp);
        }
    }

    fn ensure_block_label(&mut self, address: u64) -> BlockLabel {
        if let Some(&existing) = self.labels.get(&address) {
            return existing;
        }
        let created = BlockLabel {
            label: self.arena.label(),
            brx_target: None,
        };
        self.labels.insert(address, created);
        created
    }

    // ---- Stage prologue & return epilogues ----

    fn emit_start(&mut self) {
        let (flags, stage, point_size, input_vertices) = match self.env.as_ref() {
            Some(env) => (
                env.options.flags,
                env.definitions.stage,
                env.definitions.point_size(),
                env.definitions.input_topology().input_vertex_count(),
            ),
            None => return,
        };

        if flags.contains(TranslationFlags::VERTEX_A) {
            return;
        }

        // Vulkan requires PointSize to be written on vertex shaders when topology is points.
        if stage == ShaderStage::Vertex {
            let ps = self.const_f32(point_size);
            self.store_io(StorageKind::Output, IoVariable::PointSize, None, ps);
        }

        if !self.vertex_as_compute {
            return;
        }

        let (
            vertex_info_cb_binding,
            index_buf_pair,
            topo_remap_pair,
            geometry_input_fixed,
            output_size_per_invocation,
            local_vertex_index_vr_id,
            local_vertex_index_ir_id,
            local_topo_remap_id,
            local_gs_out_vtx_cnt_id,
            local_gs_out_idx_cnt_id,
            local_gs_prim_open_id,
            local_vertex_data_id,
        ) = {
            let Some(rm) = self.resource_manager.as_deref() else {
                return;
            };
            let Some(res) = rm.reservations.as_ref() else {
                return;
            };
            (
                res.vertex_info_constant_buffer_binding,
                res.get_index_buffer_texture_set_and_binding(),
                res.get_topology_remap_buffer_texture_set_and_binding(),
                res.geometry_input_fixed,
                res.output_size_per_invocation,
                rm.local_vertex_index_vertex_rate_memory_id,
                rm.local_vertex_index_instance_rate_memory_id,
                rm.local_topology_remap_memory_id,
                rm.local_geometry_output_vertex_count_memory_id,
                rm.local_geometry_output_index_count_memory_id,
                rm.local_geometry_primitive_open_memory_id,
                rm.local_vertex_data_memory_id,
            )
        };

        let count_field_index = if stage == ShaderStage::Vertex {
            VertexInfoBufferField::VertexCounts as i32
        } else {
            VertexInfoBufferField::GeometryCounts as i32
        };

        let c0 = self.const_i32(0);
        let output_vertex_offset =
            self.load_io_elem(StorageKind::Input, IoVariable::GlobalId, None, c0);
        let c_cnt = self.const_i32(count_field_index);
        let c0 = self.const_i32(0);
        let vertex_count = self.load_binding_2(
            StorageKind::ConstantBuffer,
            vertex_info_cb_binding,
            c_cnt,
            c0,
        );
        let is_vertex_oob =
            self.icompare_greater_or_equal_unsigned(output_vertex_offset, vertex_count);

        let lbl_vertex_in_bounds = self.label();
        self.branch_if_false(lbl_vertex_in_bounds, is_vertex_oob);
        self.return_void();
        self.mark_label(lbl_vertex_in_bounds);

        let c1 = self.const_i32(1);
        let output_instance_offset =
            self.load_io_elem(StorageKind::Input, IoVariable::GlobalId, None, c1);
        let c_vc = self.const_i32(VertexInfoBufferField::VertexCounts as i32);
        let c1 = self.const_i32(1);
        let instance_count = self.load_binding_2(
            StorageKind::ConstantBuffer,
            vertex_info_cb_binding,
            c_vc,
            c1,
        );
        let c_vc = self.const_i32(VertexInfoBufferField::VertexCounts as i32);
        let c2 = self.const_i32(2);
        let first_vertex = self.load_binding_2(
            StorageKind::ConstantBuffer,
            vertex_info_cb_binding,
            c_vc,
            c2,
        );
        let c_vc = self.const_i32(VertexInfoBufferField::VertexCounts as i32);
        let c3 = self.const_i32(3);
        let first_instance = self.load_binding_2(
            StorageKind::ConstantBuffer,
            vertex_info_cb_binding,
            c_vc,
            c3,
        );
        let c_gc = self.const_i32(VertexInfoBufferField::GeometryCounts as i32);
        let c3 = self.const_i32(3);
        let ib_base_offset = self.load_binding_2(
            StorageKind::ConstantBuffer,
            vertex_info_cb_binding,
            c_gc,
            c3,
        );
        let is_instance_oob =
            self.icompare_greater_or_equal_unsigned(output_instance_offset, instance_count);

        let lbl_instance_in_bounds = self.label();
        self.branch_if_false(lbl_instance_in_bounds, is_instance_oob);
        self.return_void();
        self.mark_label(lbl_instance_in_bounds);

        if stage == ShaderStage::Vertex {
            let vertex_index_vr = self.local();
            let idx_coord = self.iadd(ib_base_offset, output_vertex_offset);
            self.texture_sample(
                SamplerType::TEXTURE_BUFFER,
                TextureFlags::INT_COORDS,
                index_buf_pair,
                1,
                &[vertex_index_vr],
                &[idx_coord],
            );

            let vr = self.iadd(first_vertex, vertex_index_vr);
            self.store_binding(StorageKind::LocalMemory, local_vertex_index_vr_id, vr);
            let ir = self.iadd(first_instance, output_instance_offset);
            self.store_binding(StorageKind::LocalMemory, local_vertex_index_ir_id, ir);
        } else if stage == ShaderStage::Geometry {
            let c_in_verts = self.const_i32(input_vertices);
            let base_vertex = self.imultiply(output_vertex_offset, c_in_verts);

            for index in 0..input_vertices {
                let vertex_index = self.local();
                let c_idx = self.const_i32(index);
                let coord = self.iadd(base_vertex, c_idx);
                self.texture_sample(
                    SamplerType::TEXTURE_BUFFER,
                    TextureFlags::INT_COORDS,
                    topo_remap_pair,
                    1,
                    &[vertex_index],
                    &[coord],
                );
                let c_idx = self.const_i32(index);
                self.store_binding_1(
                    StorageKind::LocalMemory,
                    local_topo_remap_id,
                    c_idx,
                    vertex_index,
                );
            }

            let c0 = self.const_i32(0);
            self.store_binding(StorageKind::LocalMemory, local_gs_out_vtx_cnt_id, c0);
            let c0 = self.const_i32(0);
            self.store_binding(StorageKind::LocalMemory, local_gs_out_idx_cnt_id, c0);

            if geometry_input_fixed {
                let c0 = self.const_i32(0);
                self.store_binding(StorageKind::LocalMemory, local_gs_prim_open_id, c0);

                for i in 0..output_size_per_invocation {
                    let ci = self.const_i32(i);
                    let zero_f = self.const_f32(0.0);
                    self.store_binding_1(
                        StorageKind::LocalMemory,
                        local_vertex_data_id,
                        ci,
                        zero_f,
                    );
                }

                // Collect default-1.0 output offsets before mutably emitting stores.
                let mut default_one_offsets = Vec::with_capacity(34);
                if let Some(res) = self
                    .resource_manager
                    .as_deref()
                    .and_then(|rm| rm.reservations.as_ref())
                {
                    if let Some(off) =
                        res.try_get_offset(StorageKind::Output, IoVariable::Position, 0, 3)
                    {
                        default_one_offsets.push(off);
                    }
                    if let Some(off) =
                        res.try_get_offset(StorageKind::Output, IoVariable::PointSize, 0, 0)
                    {
                        default_one_offsets.push(off);
                    }
                    for i in 0..32 {
                        if let Some(off) =
                            res.try_get_offset(StorageKind::Output, IoVariable::UserDefined, i, 3)
                        {
                            default_one_offsets.push(off);
                        }
                    }
                }
                for offset in default_one_offsets {
                    let c_off = self.const_i32(offset);
                    let one_f = self.const_f32(1.0);
                    self.store_binding_1(
                        StorageKind::LocalMemory,
                        local_vertex_data_id,
                        c_off,
                        one_f,
                    );
                }
            }
        }
    }

    /// Emit vertex-stage return adjustments (emulated transform feedback, viewport inverse,
    /// depth clip control), delegating TFE output attribute loading to `load_output_attr`.
    ///
    /// Once WU-7.4.3 ports `AttributeMap::generate_attribute_load`, [`Self::prepare_for_vertex_return`]
    /// will wire directly into it.
    pub fn prepare_for_vertex_return_with<F>(&mut self, mut load_output_attr: F)
    where
        F: FnMut(&mut Self, i32) -> OperandId,
    {
        let (do_tfe, viewport_transform_disable, do_depth_remap) = match self.env.as_ref() {
            Some(env) => (
                !env.gpu_accessor.query_host_supports_transform_feedback()
                    && env.gpu_accessor.query_transform_feedback_enabled()
                    && env.stage() == ShaderStage::Vertex,
                env.definitions.viewport_transform_disable(),
                env.definitions.depth_mode()
                    && !env.gpu_accessor.query_host_supports_depth_clip_control(),
            ),
            None => return,
        };

        if do_tfe {
            let c_tfe_vc = self.const_i32(SupportBufferField::TfeVertexCount as i32);
            let vertex_count = self.load_binding_1(
                StorageKind::ConstantBuffer,
                SupportBuffer::BINDING,
                c_tfe_vc,
            );

            for tfb_index in 0..ResourceReservations::TFE_BUFFERS_COUNT {
                let (locations, stride, binding) = {
                    let Some(env) = self.env.as_ref() else {
                        break;
                    };
                    let Some(res) = self
                        .resource_manager
                        .as_deref()
                        .and_then(|rm| rm.reservations.as_ref())
                    else {
                        break;
                    };
                    (
                        env.gpu_accessor
                            .query_transform_feedback_varying_locations(tfb_index)
                            .to_vec(),
                        env.gpu_accessor.query_transform_feedback_stride(tfb_index),
                        res.get_tfe_buffer_storage_buffer_binding(tfb_index),
                    )
                };

                let c_tfe_off = self.const_i32(SupportBufferField::TfeOffset as i32);
                let c_tfb_idx = self.const_i32(tfb_index);
                let mut base_offset = self.load_binding_2(
                    StorageKind::ConstantBuffer,
                    SupportBuffer::BINDING,
                    c_tfe_off,
                    c_tfb_idx,
                );
                let base_vertex = self.load_io(StorageKind::Input, IoVariable::BaseVertex, None);
                let base_instance =
                    self.load_io(StorageKind::Input, IoVariable::BaseInstance, None);
                let vertex_index = self.load_io(StorageKind::Input, IoVariable::VertexIndex, None);
                let instance_index =
                    self.load_io(StorageKind::Input, IoVariable::InstanceIndex, None);

                let output_vertex_offset = self.isubtract(vertex_index, base_vertex);
                let output_instance_offset = self.isubtract(instance_index, base_instance);

                let output_base_vertex = self.imultiply(output_instance_offset, vertex_count);
                let combined_vertex = self.iadd(output_base_vertex, output_vertex_offset);
                let c_stride_words = self.const_i32(stride / 4);
                let vertex_offset = self.imultiply(combined_vertex, c_stride_words);
                base_offset = self.iadd(base_offset, vertex_offset);

                for (j, &location) in locations.iter().enumerate() {
                    if location == 0xff {
                        continue;
                    }

                    let cj = self.const_i32(j as i32);
                    let offset = self.iadd(base_offset, cj);
                    let value = load_output_attr(self, i32::from(location) * 4);
                    let c0 = self.const_i32(0);
                    self.store_binding_2(StorageKind::StorageBuffer, binding, c0, offset, value);
                }
            }
        }

        if viewport_transform_disable {
            let c0 = self.const_i32(0);
            let x = self.load_io_elem(StorageKind::Output, IoVariable::Position, None, c0);
            let c1 = self.const_i32(1);
            let y = self.load_io_elem(StorageKind::Output, IoVariable::Position, None, c1);
            let c_vp = self.const_i32(SupportBufferField::ViewportInverse as i32);
            let c0 = self.const_i32(0);
            let x_scale = self.load_binding_2(
                StorageKind::ConstantBuffer,
                SupportBuffer::BINDING,
                c_vp,
                c0,
            );
            let c_vp = self.const_i32(SupportBufferField::ViewportInverse as i32);
            let c1 = self.const_i32(1);
            let y_scale = self.load_binding_2(
                StorageKind::ConstantBuffer,
                SupportBuffer::BINDING,
                c_vp,
                c1,
            );
            let neg_one = self.const_f32(-1.0);

            let new_x = self.fp_fused_multiply_add(x, x_scale, neg_one);
            let c0 = self.const_i32(0);
            self.store_io_elem(StorageKind::Output, IoVariable::Position, None, c0, new_x);

            let new_y = self.fp_fused_multiply_add(y, y_scale, neg_one);
            let c1 = self.const_i32(1);
            self.store_io_elem(StorageKind::Output, IoVariable::Position, None, c1, new_y);
        }

        if do_depth_remap {
            let c2 = self.const_i32(2);
            let z = self.load_io_elem(StorageKind::Output, IoVariable::Position, None, c2);
            let c3 = self.const_i32(3);
            let w = self.load_io_elem(StorageKind::Output, IoVariable::Position, None, c3);
            let half_1 = self.const_f32(0.5);
            let half_w = self.fp_multiply(w, half_1);
            let half_2 = self.const_f32(0.5);
            let new_z = self.fp_fused_multiply_add(z, half_2, half_w);
            let c2 = self.const_i32(2);
            self.store_io_elem(StorageKind::Output, IoVariable::Position, None, c2, new_z);
        }
    }

    /// Emit vertex-stage return adjustments using [`crate::maxwell::attr::generate_attribute_load`].
    pub fn prepare_for_vertex_return(&mut self) {
        self.prepare_for_vertex_return_with(|ctx, offset| {
            crate::maxwell::attr::generate_attribute_load(ctx, None, offset, true, false)
        });
    }

    /// Save pre-transformed `Position.{x, y, z}` into locals (or `OperandId::NONE` when unused)
    /// and apply [`Self::prepare_for_vertex_return_with`].
    pub fn prepare_for_vertex_return_saving_xyz_with<F>(
        &mut self,
        load_output_attr: F,
    ) -> (OperandId, OperandId, OperandId)
    where
        F: FnMut(&mut Self, i32) -> OperandId,
    {
        let (viewport_transform_disable, do_depth_remap) = match self.env.as_ref() {
            Some(env) => (
                env.definitions.viewport_transform_disable(),
                env.definitions.depth_mode()
                    && !env.gpu_accessor.query_host_supports_depth_clip_control(),
            ),
            None => return (OperandId::NONE, OperandId::NONE, OperandId::NONE),
        };

        let (old_x_local, old_y_local) = if viewport_transform_disable {
            let ox = self.local();
            let c0 = self.const_i32(0);
            let px = self.load_io_elem(StorageKind::Output, IoVariable::Position, None, c0);
            self.copy(ox, px);

            let oy = self.local();
            let c1 = self.const_i32(1);
            let py = self.load_io_elem(StorageKind::Output, IoVariable::Position, None, c1);
            self.copy(oy, py);
            (ox, oy)
        } else {
            (OperandId::NONE, OperandId::NONE)
        };

        let old_z_local = if do_depth_remap {
            let oz = self.local();
            let c2 = self.const_i32(2);
            let pz = self.load_io_elem(StorageKind::Output, IoVariable::Position, None, c2);
            self.copy(oz, pz);
            oz
        } else {
            OperandId::NONE
        };

        self.prepare_for_vertex_return_with(load_output_attr);
        (old_x_local, old_y_local, old_z_local)
    }

    /// Save pre-transformed `Position.{x, y, z}` and apply [`Self::prepare_for_vertex_return`].
    pub fn prepare_for_vertex_return_saving_xyz(&mut self) -> (OperandId, OperandId, OperandId) {
        self.prepare_for_vertex_return_saving_xyz_with(|ctx, offset| {
            crate::maxwell::attr::generate_attribute_load(ctx, None, offset, true, false)
        })
    }

    /// Emit stage-specific return epilogue (`EmitterContext.PrepareForReturn`).
    ///
    /// Returns `false` if the fragment shader unconditionally discards via `AlphaTestOp::Never`
    /// and therefore needs no subsequent return instruction.
    pub fn prepare_for_return(&mut self) -> bool {
        self.prepare_for_return_with(|ctx, offset| {
            crate::maxwell::attr::generate_attribute_load(ctx, None, offset, true, false)
        })
    }

    /// Emit stage-specific return epilogue with an explicit TFE output attribute loader.
    pub fn prepare_for_return_with<F>(&mut self, load_output_attr: F) -> bool
    where
        F: FnMut(&mut Self, i32) -> OperandId,
    {
        if self.is_non_main {
            return true;
        }

        let (
            stage,
            last_in_vertex_pipeline,
            is_vertex_a,
            gp_passthrough,
            supports_gp_passthrough,
            topology,
            uses_viewport_mask,
            supports_viewport_mask,
            geometry_input_fixed_query,
            used_output_attributes,
            passthrough_attributes,
            omap_depth,
            depth_reg,
            supports_bgra,
            alpha_test_op,
            alpha_test_ref,
            omap_targets,
            threads_per_input_primitive,
        ) = match self.env.as_ref() {
            Some(env) => (
                env.definitions.stage,
                env.definitions.last_in_vertex_pipeline,
                env.options.flags.contains(TranslationFlags::VERTEX_A),
                env.definitions.gp_passthrough,
                env.gpu_accessor
                    .query_host_supports_geometry_shader_passthrough(),
                env.definitions.input_topology(),
                env.uses_viewport_mask,
                env.gpu_accessor.query_host_supports_viewport_mask(),
                env.gpu_accessor.query_geometry_input_fixed(),
                env.attribute_usage.used_output_attributes,
                env.attribute_usage.passthrough_attributes,
                env.definitions.omap_depth,
                env.get_depth_register(),
                env.gpu_accessor.query_host_supports_bgra_format(),
                env.definitions.alpha_test_compare(),
                env.definitions.alpha_test_reference(),
                env.definitions.omap_targets,
                env.definitions.threads_per_input_primitive,
            ),
            None => return true,
        };

        if last_in_vertex_pipeline
            && matches!(
                stage,
                ShaderStage::Vertex | ShaderStage::TessellationEvaluation
            )
            && !is_vertex_a
        {
            self.prepare_for_vertex_return_with(load_output_attr);
        } else if stage == ShaderStage::Geometry {
            if gp_passthrough && !supports_gp_passthrough {
                let (input_start, input_end, input_step) = match topology {
                    InputTopology::LinesAdjacency => (1, 3, 1),
                    InputTopology::TrianglesAdjacency => (0, 6, 2),
                    _ => (0, topology.input_vertex_count_no_adjacency(), 1),
                };

                // Polar fix (NieR:Automata): a primitive with viewport mask == 0 is culled.
                let lbl_culled = if uses_viewport_mask && supports_viewport_mask {
                    let lbl = self.label();
                    let c0 = self.const_i32(0);
                    let mask =
                        self.load_io_elem(StorageKind::Output, IoVariable::ViewportMask, None, c0);
                    let zero = self.const_i32(0);
                    let is_zero = self.icompare_equal(mask, zero);
                    self.branch_if_true(lbl, is_zero);
                    Some(lbl)
                } else {
                    None
                };

                let mut prim_index = input_start;
                while prim_index < input_end {
                    self.write_gs_passthrough_position(prim_index);

                    let mut passthrough_mask = if geometry_input_fixed_query {
                        (!used_output_attributes) as u32
                    } else {
                        passthrough_attributes as u32
                    };
                    while passthrough_mask != 0 {
                        let index = passthrough_mask.trailing_zeros() as i32;
                        self.write_gs_passthrough_user_defined(index, prim_index);
                        passthrough_mask &= !(1u32 << (index as u32));
                    }

                    self.emit_vertex();
                    prim_index += input_step;
                }

                self.end_primitive();

                if let Some(lbl) = lbl_culled {
                    self.mark_label(lbl);
                }
            }
        } else if stage == ShaderStage::Fragment {
            self.generate_alpha_to_coverage_dither_discard();

            if omap_depth {
                let src = self.register_parts(depth_reg, RegisterType::Gpr);
                self.store_io(
                    StorageKind::Output,
                    IoVariable::FragmentOutputDepth,
                    None,
                    src,
                );
            }

            if alpha_test_op != AlphaTestOp::Always {
                if alpha_test_op == AlphaTestOp::Never {
                    self.discard();
                } else if (omap_targets & 8) != 0 {
                    let comparator = match alpha_test_op {
                        AlphaTestOp::Equal => Some(Instruction::COMPARE_EQUAL),
                        AlphaTestOp::Greater => Some(Instruction::COMPARE_GREATER),
                        AlphaTestOp::GreaterOrEqual => Some(Instruction::COMPARE_GREATER_OR_EQUAL),
                        AlphaTestOp::Less => Some(Instruction::COMPARE_LESS),
                        AlphaTestOp::LessOrEqual => Some(Instruction::COMPARE_LESS_OR_EQUAL),
                        AlphaTestOp::NotEqual => Some(Instruction::COMPARE_NOT_EQUAL),
                        AlphaTestOp::Never | AlphaTestOp::Always => None,
                    };
                    debug_assert!(comparator.is_some());

                    if let Some(comparator) = comparator {
                        let alpha = self.register_parts(3, RegisterType::Gpr);
                        let alpha_ref = self.const_f32(alpha_test_ref);
                        let pass_dest = self.local();
                        let alpha_pass = self.add(
                            Instruction::FP32 | comparator,
                            pass_dest,
                            &[alpha, alpha_ref],
                        );
                        let alpha_pass_label = self.label();

                        self.branch_if_true(alpha_pass_label, alpha_pass);
                        self.discard();
                        self.mark_label(alpha_pass_label);
                    }
                }
            }

            if alpha_test_op == AlphaTestOp::Never {
                return false;
            }

            let mut reg_index_base = 0i32;
            for rt_index in 0..8 {
                for component in 0..4 {
                    let component_enabled = (omap_targets & (1 << (rt_index * 4 + component))) != 0;
                    if !component_enabled {
                        continue;
                    }

                    let src = self.register_parts(reg_index_base + component, RegisterType::Gpr);

                    if !supports_bgra && (component == 0 || component == 2) {
                        let c_bgra = self.const_i32(SupportBufferField::FragmentIsBgra as i32);
                        let c_rt = self.const_i32(rt_index);
                        let is_bgra = self.load_binding_2(
                            StorageKind::ConstantBuffer,
                            SupportBuffer::BINDING,
                            c_bgra,
                            c_rt,
                        );

                        let lbl_is_bgra = self.label();
                        let lbl_end = self.label();

                        self.branch_if_true(lbl_is_bgra, is_bgra);

                        let c_rt = self.const_i32(rt_index);
                        let c_comp = self.const_i32(component);
                        self.store_io_array(
                            StorageKind::Output,
                            IoVariable::FragmentOutputColor,
                            None,
                            c_rt,
                            c_comp,
                            src,
                        );
                        self.branch(lbl_end);

                        self.mark_label(lbl_is_bgra);

                        let c_rt = self.const_i32(rt_index);
                        let c_swap = self.const_i32(2 - component);
                        self.store_io_array(
                            StorageKind::Output,
                            IoVariable::FragmentOutputColor,
                            None,
                            c_rt,
                            c_swap,
                            src,
                        );

                        self.mark_label(lbl_end);
                    } else {
                        let c_rt = self.const_i32(rt_index);
                        let c_comp = self.const_i32(component);
                        self.store_io_array(
                            StorageKind::Output,
                            IoVariable::FragmentOutputColor,
                            None,
                            c_rt,
                            c_comp,
                            src,
                        );
                    }
                }

                let target_enabled = (omap_targets & (0xf << (rt_index * 4))) != 0;
                if target_enabled {
                    reg_index_base += 4;
                }
            }
        }

        if self.vertex_as_compute {
            if stage == ShaderStage::Vertex {
                let Some((
                    vertex_info_cb_binding,
                    vertex_output_sb_binding,
                    stride,
                    local_vdata_id,
                )) = self.resource_manager.as_deref().and_then(|rm| {
                    let res = rm.reservations.as_ref()?;
                    Some((
                        res.vertex_info_constant_buffer_binding,
                        res.vertex_output_storage_buffer_binding,
                        res.output_size_per_invocation,
                        rm.local_vertex_data_memory_id,
                    ))
                })
                else {
                    return true;
                };

                let c_vc = self.const_i32(VertexInfoBufferField::VertexCounts as i32);
                let c0 = self.const_i32(0);
                let vertex_count = self.load_binding_2(
                    StorageKind::ConstantBuffer,
                    vertex_info_cb_binding,
                    c_vc,
                    c0,
                );

                let c0 = self.const_i32(0);
                let output_vertex_offset =
                    self.load_io_elem(StorageKind::Input, IoVariable::GlobalId, None, c0);
                let c1 = self.const_i32(1);
                let output_instance_offset =
                    self.load_io_elem(StorageKind::Input, IoVariable::GlobalId, None, c1);

                let output_base_vertex = self.imultiply(output_instance_offset, vertex_count);
                let combined = self.iadd(output_base_vertex, output_vertex_offset);
                let c_stride = self.const_i32(stride);
                let base_offset = self.imultiply(combined, c_stride);

                for offset in 0..stride {
                    let c_off = self.const_i32(offset);
                    let vertex_offset = self.iadd(base_offset, c_off);
                    let c_off = self.const_i32(offset);
                    let value =
                        self.load_binding_1(StorageKind::LocalMemory, local_vdata_id, c_off);
                    let c0 = self.const_i32(0);
                    self.store_binding_2(
                        StorageKind::StorageBuffer,
                        vertex_output_sb_binding,
                        c0,
                        vertex_offset,
                        value,
                    );
                }
            } else if stage == ShaderStage::Geometry {
                let Some((
                    vertex_info_cb_binding,
                    gs_idx_out_sb_binding,
                    geometry_input_fixed,
                    local_gs_out_idx_cnt_id,
                    max_indices_per_prim_inv,
                )) = self.resource_manager.as_deref().and_then(|rm| {
                    let res = rm.reservations.as_ref()?;
                    let defs = self.env.as_ref()?.definitions;
                    Some((
                        res.vertex_info_constant_buffer_binding,
                        res.geometry_index_output_storage_buffer_binding,
                        res.geometry_input_fixed,
                        rm.local_geometry_output_index_count_memory_id,
                        defs.get_geometry_output_index_buffer_stride_per_instance(
                            res.geometry_input_fixed,
                        ),
                    ))
                })
                else {
                    return true;
                };

                let lbl_loop_head = self.label();
                let lbl_exit = self.label();

                self.mark_label(lbl_loop_head);

                let written_indices =
                    self.load_binding(StorageKind::LocalMemory, local_gs_out_idx_cnt_id);
                let max_indices_per_prim =
                    max_indices_per_prim_inv.wrapping_mul(threads_per_input_primitive);

                let c_max_inv = self.const_i32(max_indices_per_prim_inv);
                let done = self.icompare_greater_or_equal_unsigned(written_indices, c_max_inv);
                self.branch_if_true(lbl_exit, done);

                let c0 = self.const_i32(0);
                let primitive_index =
                    self.load_io_elem(StorageKind::Input, IoVariable::GlobalId, None, c0);
                let c1 = self.const_i32(1);
                let instance_index =
                    self.load_io_elem(StorageKind::Input, IoVariable::GlobalId, None, c1);
                let c2 = self.const_i32(2);
                let invocation_id =
                    self.load_io_elem(StorageKind::Input, IoVariable::GlobalId, None, c2);

                let count_field = if geometry_input_fixed {
                    VertexInfoBufferField::GeometryCounts as i32
                } else {
                    VertexInfoBufferField::VertexCounts as i32
                };
                let c_field = self.const_i32(count_field);
                let c0 = self.const_i32(0);
                let vertex_count = self.load_binding_2(
                    StorageKind::ConstantBuffer,
                    vertex_info_cb_binding,
                    c_field,
                    c0,
                );

                let inst_vtx = self.imultiply(instance_index, vertex_count);
                let primitive_id = self.iadd(inst_vtx, primitive_index);
                let c_max_prim = self.const_i32(max_indices_per_prim);
                let mut ib_offset = self.imultiply(primitive_id, c_max_prim);
                let c_max_inv = self.const_i32(max_indices_per_prim_inv);
                let inv_off = self.imultiply(invocation_id, c_max_inv);
                ib_offset = self.iadd(ib_offset, inv_off);
                ib_offset = self.iadd(ib_offset, written_indices);

                let c0 = self.const_i32(0);
                let c_neg1 = self.const_i32(-1);
                self.store_binding_2(
                    StorageKind::StorageBuffer,
                    gs_idx_out_sb_binding,
                    c0,
                    ib_offset,
                    c_neg1,
                );
                let c1 = self.const_i32(1);
                let next_written = self.iadd(written_indices, c1);
                self.store_binding(
                    StorageKind::LocalMemory,
                    local_gs_out_idx_cnt_id,
                    next_written,
                );

                self.branch(lbl_loop_head);
                self.mark_label(lbl_exit);
            }
        }

        true
    }

    fn write_gs_passthrough_position(&mut self, prim_index: i32) {
        let mut comps = [OperandId::NONE; 4];
        for (c, slot) in comps.iter_mut().enumerate() {
            let p = self.const_i32(prim_index);
            let ci = self.const_i32(c as i32);
            *slot = self.load_io_elem(StorageKind::Input, IoVariable::Position, Some(p), ci);
        }
        for (c, &val) in comps.iter().enumerate() {
            let ci = self.const_i32(c as i32);
            self.store_io_elem(StorageKind::Output, IoVariable::Position, None, ci, val);
        }
    }

    fn write_gs_passthrough_user_defined(&mut self, index: i32, prim_index: i32) {
        let mut comps = [OperandId::NONE; 4];
        for (c, slot) in comps.iter_mut().enumerate() {
            let c_idx = self.const_i32(index);
            let c_prim = self.const_i32(prim_index);
            let ci = self.const_i32(c as i32);
            *slot = self.load_io_array(
                StorageKind::Input,
                IoVariable::UserDefined,
                Some(c_idx),
                c_prim,
                ci,
            );
        }
        for (c, &val) in comps.iter().enumerate() {
            let c_idx = self.const_i32(index);
            let ci = self.const_i32(c as i32);
            self.store_io_array(
                StorageKind::Output,
                IoVariable::UserDefined,
                None,
                c_idx,
                ci,
                val,
            );
        }
    }

    fn generate_alpha_to_coverage_dither_discard(&mut self) {
        let enabled = self.env.as_ref().is_some_and(|env| {
            env.definitions.alpha_to_coverage_dither_enable()
                && (env.definitions.omap_targets & 8) != 0
        });
        if !enabled {
            return;
        }

        // 11 11 11 10 10 10 10 00
        // 11 01 01 01 01 00 00 00
        let dither_mask = self.const_i32(0xfbb9_9110_u32 as i32);

        let c0 = self.const_i32(0);
        let frag_coord_x =
            self.load_io_elem(StorageKind::Input, IoVariable::FragmentCoord, None, c0);
        let c1 = self.const_i32(1);
        let frag_coord_y =
            self.load_io_elem(StorageKind::Input, IoVariable::FragmentCoord, None, c1);

        let fx_u32 = self.fp32_convert_to_u32(frag_coord_x);
        let c1 = self.const_i32(1);
        let x = self.bitwise_and(fx_u32, c1);

        let fy_u32 = self.fp32_convert_to_u32(frag_coord_y);
        let c1 = self.const_i32(1);
        let y = self.bitwise_and(fy_u32, c1);

        let c1 = self.const_i32(1);
        let y_shl = self.shift_left(y, c1);
        let xy = self.bitwise_or(x, y_shl);

        let alpha = self.register_parts(3, RegisterType::Gpr);
        let sat_alpha = self.fp_saturate(alpha);
        let c8_f = self.const_f32(8.0);
        let scaled_alpha = self.fp_multiply(sat_alpha, c8_f);
        let u_alpha = self.fp32_convert_to_u32(scaled_alpha);
        let c7 = self.const_i32(7);
        let quantized_alpha = self.iminimum_u32(u_alpha, c7);
        let c2 = self.const_i32(2);
        let q_shl = self.shift_left(quantized_alpha, c2);
        let shift = self.bitwise_or(q_shl, xy);
        let shifted = self.shift_right_u32(dither_mask, shift);
        let c1 = self.const_i32(1);
        let opaque = self.bitwise_and(shifted, c1);

        let a2c_dither_end_label = self.label();
        self.branch_if_true(a2c_dither_end_label, opaque);
        self.discard();
        self.mark_label(a2c_dither_end_label);
    }
}
