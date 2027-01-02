// SPDX-License-Identifier: MIT
//! Unit tests for `EmitterContext`, `EmitterContextInsts`, and `AmpereWriteDeferrer`.

use polar_xlate_decoders::{DecodedFunction, DecodedProgram, SyncLocalId};
use polar_xlate_ir::{
    AlphaTestOp, AttributeUsage, FeatureFlags, GpuAccessor, GpuGraphicsState, InputTopology,
    Instruction, IoUsage, IoVariable, IrArena, OperandId, OperandType, OutputTopology, Register,
    RegisterType, SamplerType, SetBindingPair, ShaderLogger, ShaderStage, StorageKind, TargetApi,
    TargetLanguage, TextureFlags, TextureFormat, TranslationFlags, TranslationOptions,
};

use super::{AmpereWriteDeferrer, EmitEnv, EmitterContext};
use crate::context::ampere_defer::AMPERE_GUARD_TRUE_BITS;
use crate::definitions::{ResourceReservations, ShaderDefinitions};
use crate::resources::ResourceManager;

struct MockAccessor {
    supports_bgra: bool,
    supports_depth_clip_control: bool,
    supports_gs_passthrough: bool,
    supports_viewport_mask: bool,
    geometry_input_fixed: bool,
    supports_tfb: bool,
    tfb_enabled: bool,
    logs: Vec<String>,
}

impl Default for MockAccessor {
    fn default() -> Self {
        Self {
            supports_bgra: true,
            supports_depth_clip_control: true,
            supports_gs_passthrough: false,
            supports_viewport_mask: true,
            geometry_input_fixed: false,
            supports_tfb: true,
            tfb_enabled: false,
            logs: Vec::new(),
        }
    }
}

impl ShaderLogger for MockAccessor {
    fn log(&mut self, message: &str) {
        self.logs.push(message.to_owned());
    }
}

impl GpuAccessor for MockAccessor {
    fn get_code_bytes(&self, _address: u64) -> &[u8] {
        &[]
    }

    fn create_constant_buffer_binding(&mut self, index: i32) -> SetBindingPair {
        SetBindingPair::new(0, index)
    }

    fn create_storage_buffer_binding(&mut self, index: i32) -> SetBindingPair {
        SetBindingPair::new(1, index)
    }

    fn create_texture_binding(&mut self, index: i32, _is_buffer: bool) -> SetBindingPair {
        SetBindingPair::new(2, index)
    }

    fn create_image_binding(&mut self, index: i32, _is_buffer: bool) -> SetBindingPair {
        SetBindingPair::new(3, index)
    }

    fn query_sampler_array_length_from_pool(&self) -> i32 {
        0
    }

    fn query_texture_array_length_from_buffer(&self, _slot: i32) -> i32 {
        0
    }

    fn query_texture_array_length_from_pool(&self) -> i32 {
        0
    }

    fn query_host_supports_bgra_format(&self) -> bool {
        self.supports_bgra
    }

    fn query_host_supports_depth_clip_control(&self) -> bool {
        self.supports_depth_clip_control
    }

    fn query_host_supports_geometry_shader_passthrough(&self) -> bool {
        self.supports_gs_passthrough
    }

    fn query_host_supports_viewport_mask(&self) -> bool {
        self.supports_viewport_mask
    }

    fn query_geometry_input_fixed(&self) -> bool {
        self.geometry_input_fixed
    }

    fn query_host_supports_transform_feedback(&self) -> bool {
        self.supports_tfb
    }

    fn query_transform_feedback_enabled(&self) -> bool {
        self.tfb_enabled
    }

    fn query_transform_feedback_varying_locations(&self, buffer_index: i32) -> &[u8] {
        if buffer_index == 0 {
            &[0x1c, 0xff, 0x20]
        } else {
            &[]
        }
    }

    fn query_transform_feedback_stride(&self, buffer_index: i32) -> i32 {
        if buffer_index == 0 {
            16
        } else {
            0
        }
    }
}

fn empty_program() -> DecodedProgram {
    let main_fn = DecodedFunction::new(0);
    match DecodedProgram::new(
        0,
        vec![main_fn],
        AttributeUsage::default(),
        FeatureFlags::NONE,
        0,
        0,
    ) {
        Ok(p) => p,
        Err(e) => panic!("failed to build empty program: {e}"),
    }
}

fn default_options() -> TranslationOptions {
    TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::NONE,
    )
}

#[test]
fn emitter_insts_nxnative_and_core_builders() {
    let mut arena = IrArena::new();
    let mut ctx = EmitterContext::new_standalone(&mut arena);

    // NX-100: global_vector_groups starts at 0 and increments per vector load.
    assert_eq!(ctx.global_vector_groups, 0);
    ctx.global_vector_groups += 1;
    assert_eq!(ctx.global_vector_groups, 1);

    // NX-101: subgroup_barrier emits Instruction::SUBGROUP_BARRIER.
    let sb = ctx.subgroup_barrier();
    assert_eq!(
        ctx.arena.op(sb).map(|o| o.inst),
        Some(Instruction::SUBGROUP_BARRIER)
    );

    // NX-102: fp_hyperbolic_tangent emits Instruction::FP32 | Instruction::HYPERBOLIC_TANGENT.
    let x = ctx.register_parts(1, RegisterType::Gpr);
    let th = ctx.fp_hyperbolic_tangent(x);
    assert_eq!(
        ctx.arena.operand(th).map(|o| o.ty),
        Some(OperandType::LocalVariable)
    );
    let th_node = ctx
        .get_operation(ctx.operations_count() - 1)
        .unwrap_or_default();
    assert_eq!(
        ctx.arena.op(th_node).map(|o| o.inst),
        Some(Instruction::FP32 | Instruction::HYPERBOLIC_TANGENT)
    );

    // Copy to RZ (folded to Constant 0) is a no-op; copy to R2 emits Instruction::COPY.
    let count_before = ctx.operations_count();
    let rz = ctx.register_parts(255, RegisterType::Gpr);
    let r2 = ctx.register_parts(2, RegisterType::Gpr);
    ctx.copy(rz, x);
    assert_eq!(ctx.operations_count(), count_before);
    ctx.copy(r2, x);
    assert_eq!(ctx.operations_count(), count_before + 1);

    // FP64 PackDouble2x32, Reciprocal, and Saturate emit exact bit constants + FP64 ops.
    let rec64 = ctx.fp_reciprocal_t(x, Instruction::FP64);
    assert!(rec64.is_some());
    let pack_node = ctx
        .get_operation(ctx.operations_count() - 2)
        .unwrap_or_default();
    let div_node = ctx
        .get_operation(ctx.operations_count() - 1)
        .unwrap_or_default();
    assert_eq!(
        ctx.arena.op(pack_node).map(|o| o.inst),
        Some(Instruction::PACK_DOUBLE_2X32)
    );
    let pack_srcs = ctx
        .arena
        .op(pack_node)
        .map(|o| o.sources.clone())
        .unwrap_or_default();
    assert_eq!(pack_srcs.len(), 2);
    assert_eq!(ctx.arena.operand(pack_srcs[0]).map(|o| o.value), Some(0));
    assert_eq!(
        ctx.arena.operand(pack_srcs[1]).map(|o| o.value),
        Some(0x3ff0_0000_u32 as i32)
    );
    assert_eq!(
        ctx.arena.op(div_node).map(|o| o.inst),
        Some(Instruction::FP64 | Instruction::DIVIDE)
    );

    let sat64 = ctx.fp_saturate_t(x, Instruction::FP64);
    assert!(sat64.is_some());
    let clamp_node = ctx
        .get_operation(ctx.operations_count() - 1)
        .unwrap_or_default();
    assert_eq!(
        ctx.arena.op(clamp_node).map(|o| o.inst),
        Some(Instruction::FP64 | Instruction::CLAMP)
    );

    // Multi-dest shuffle_pair and indexed ballot / unpack ops.
    let c0 = ctx.const_i32(0);
    let c1 = ctx.const_i32(1);
    let (sh0, sh1) = ctx.shuffle_pair(x, c0, c1);
    let sh_node = ctx
        .get_operation(ctx.operations_count() - 1)
        .unwrap_or_default();
    assert_eq!(
        ctx.arena.op(sh_node).map(|o| o.dests.as_slice()),
        Some([sh0, sh1].as_slice())
    );

    let _ = ctx.ballot(x, 2);
    let b_node = ctx
        .get_operation(ctx.operations_count() - 1)
        .unwrap_or_default();
    assert_eq!(ctx.arena.op(b_node).map(|o| o.index), Some(2));

    let _ = ctx.unpack_double_2x32_high(x);
    let uh_node = ctx
        .get_operation(ctx.operations_count() - 1)
        .unwrap_or_default();
    assert_eq!(ctx.arena.op(uh_node).map(|o| o.index), Some(1));

    // Call with/without return value prepends func_id constant.
    let ret_val = ctx.call(7, true, &[x]);
    assert!(ret_val.is_some());
    let void_val = ctx.call(8, false, &[x]);
    assert!(void_val.is_none());

    // SyncLocalId memoization.
    let sl_a = ctx.get_sync_local(SyncLocalId(3));
    let sl_b = ctx.get_sync_local(SyncLocalId(3));
    let sl_c = ctx.get_sync_local(SyncLocalId(4));
    assert_eq!(sl_a, sl_b);
    assert_ne!(sl_a, sl_c);

    // Texture & image builders preserve set/binding/format/mask.
    let tex_res = ctx.image_atomic(
        SamplerType::TEXTURE_2D,
        TextureFormat::R32Uint,
        TextureFlags::ADD,
        SetBindingPair::new(3, 5),
        &[c0, c1],
    );
    assert!(tex_res.is_some());
    let tex_node = ctx
        .get_operation(ctx.operations_count() - 1)
        .unwrap_or_default();
    let tex = ctx.arena.op(tex_node).and_then(|o| o.texture.as_ref());
    assert_eq!(
        tex.map(|t| (t.set, t.binding, t.format)),
        Some((3, 5, TextureFormat::R32Uint))
    );
}

#[test]
fn labels_and_brx_dispatch_chain() {
    let mut arena = IrArena::new();
    let mut ctx = EmitterContext::new_standalone(&mut arena);

    let lbl_a = ctx.get_label(0x100);
    assert_eq!(ctx.get_label(0x100), lbl_a);

    let sel = ctx.local();
    ctx.set_brx_target(0x100, sel, 2, 0x120);
    ctx.enter_block(0x100);

    // Expected: MarkLabel(lbl_a), CompareEqual(sel, 2), BranchIfFalse(lbl_next, cmp)
    assert_eq!(ctx.operations_count(), 3);
    let n0 = ctx.get_operation(0).unwrap_or_default();
    let n1 = ctx.get_operation(1).unwrap_or_default();
    let n2 = ctx.get_operation(2).unwrap_or_default();

    assert_eq!(
        ctx.arena.op(n0).map(|o| (o.inst, o.dest())),
        Some((Instruction::MARK_LABEL, lbl_a))
    );
    assert_eq!(
        ctx.arena.op(n1).map(|o| o.inst),
        Some(Instruction::COMPARE_EQUAL)
    );
    let lbl_next = ctx.get_label(0x120);
    assert_eq!(
        ctx.arena.op(n2).map(|o| (o.inst, o.dest())),
        Some((Instruction::BRANCH_IF_FALSE, lbl_next))
    );
}

#[test]
fn vertex_emit_start_and_prepare_for_vertex_return_saving_xyz() {
    let mut arena = IrArena::new();
    let mut acc = MockAccessor {
        supports_depth_clip_control: false,
        ..Default::default()
    };
    let gs = GpuGraphicsState {
        point_size: 2.5,
        viewport_transform_disable: true,
        depth_mode: true,
        ..Default::default()
    };
    let defs = ShaderDefinitions::new_graphics(
        ShaderStage::Vertex,
        gs,
        false,
        1,
        OutputTopology::PointList,
        0,
        Vec::new(),
        0,
        false,
        false,
        false,
        0,
        None,
    );
    let attr = AttributeUsage::default();
    let opts = default_options();
    let program = empty_program();
    let mut rm = ResourceManager::new(ShaderStage::Vertex, None);

    let env = EmitEnv {
        gpu_accessor: &mut acc,
        definitions: &defs,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &program, false, false);

    // emit_start stores PointSize on Vertex stage.
    assert_eq!(ctx.operations_count(), 1);
    let ps_node = ctx.get_operation(0).unwrap_or_default();
    assert_eq!(
        ctx.arena.op(ps_node).map(|o| (o.inst, o.storage_kind)),
        Some((Instruction::STORE, StorageKind::Output))
    );

    // prepare_for_vertex_return_saving_xyz saves X, Y, Z locals and emits FMA transforms.
    let (ox, oy, oz) = ctx.prepare_for_vertex_return_saving_xyz();
    assert!(ox.is_some());
    assert!(oy.is_some());
    assert!(oz.is_some());

    let fma_count = ctx
        .operations()
        .iter()
        .filter(|&&n| {
            ctx.arena.op(n).map(|o| o.inst)
                == Some(Instruction::FP32 | Instruction::FUSED_MULTIPLY_ADD)
        })
        .count();
    // 2 for ViewportTransformDisable (X, Y) + 1 for DepthMode (Z)
    assert_eq!(fma_count, 3);
}

#[test]
fn fragment_prepare_for_return_depth_reg_alpha_test_and_bgra() {
    // 1) Partial color mask OmapTargets = 0x100 (RT2 R only) + OmapDepth:
    //    Polar GetDepthRegister must pick R5 (4 * 1 + 1), NOT R2!
    let mut arena = IrArena::new();
    let mut acc = MockAccessor {
        supports_bgra: false,
        ..Default::default()
    };
    let gs = GpuGraphicsState {
        alpha_to_coverage_enable: true,
        alpha_to_coverage_dither_enable: true,
        ..Default::default()
    };
    let defs = ShaderDefinitions::new_graphics(
        ShaderStage::Fragment,
        gs,
        false,
        1,
        OutputTopology::PointList,
        0,
        Vec::new(),
        0x100, // RT2 component 0 only (bit 8)
        false,
        true, // omap_depth
        false,
        0,
        None,
    );
    let attr = AttributeUsage::default();
    let opts = default_options();
    let program = empty_program();
    let mut rm = ResourceManager::new(ShaderStage::Fragment, None);

    let env = EmitEnv {
        gpu_accessor: &mut acc,
        definitions: &defs,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    assert_eq!(env.get_depth_register(), 5);

    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &program, false, false);
    assert!(ctx.prepare_for_return());

    // First op is depth store reading GPR 5 (since alpha bit 3 is not set in 0x100, A2C skipped).
    let depth_store = ctx.get_operation(0).unwrap_or_default();
    let depth_srcs = ctx
        .arena
        .op(depth_store)
        .map(|o| o.sources.clone())
        .unwrap_or_default();
    assert_eq!(depth_srcs.len(), 2);
    assert_eq!(
        ctx.arena.operand(depth_srcs[0]).map(|o| o.value),
        Some(IoVariable::FragmentOutputDepth as i32)
    );
    assert_eq!(
        ctx.arena.operand(depth_srcs[1]).and_then(|o| o.register()),
        Some(Register::new(5, RegisterType::Gpr))
    );

    // BGRA swap emitted a BranchIfTrue for RT2 component 0.
    assert!(ctx
        .operations()
        .iter()
        .any(|&n| ctx.arena.op(n).map(|o| o.inst) == Some(Instruction::BRANCH_IF_TRUE)));

    // 2) AlphaTestOp::Never discards and returns false without color stores.
    let mut arena2 = IrArena::new();
    let mut acc2 = MockAccessor::default();
    let gs2 = GpuGraphicsState {
        alpha_test_compare: AlphaTestOp::Never,
        ..Default::default()
    };
    let defs2 = ShaderDefinitions::new_graphics(
        ShaderStage::Fragment,
        gs2,
        false,
        1,
        OutputTopology::PointList,
        0,
        Vec::new(),
        0xf,
        false,
        false,
        false,
        0,
        None,
    );
    let mut rm2 = ResourceManager::new(ShaderStage::Fragment, None);
    let env2 = EmitEnv {
        gpu_accessor: &mut acc2,
        definitions: &defs2,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx2 = EmitterContext::new(&mut arena2, env2, &mut rm2, &program, false, false);
    assert!(!ctx2.prepare_for_return());
    assert_eq!(ctx2.operations_count(), 1);
    assert_eq!(
        ctx2.arena
            .op(ctx2.get_operation(0).unwrap_or_default())
            .map(|o| o.inst),
        Some(Instruction::DISCARD)
    );
}

#[test]
fn geometry_passthrough_viewport_mask_cull_and_vac_fixed_guards() {
    let mut arena = IrArena::new();
    let mut acc = MockAccessor {
        supports_gs_passthrough: false,
        supports_viewport_mask: true,
        geometry_input_fixed: true,
        ..Default::default()
    };
    let gs = GpuGraphicsState {
        topology: InputTopology::TrianglesAdjacency,
        ..Default::default()
    };
    let defs = ShaderDefinitions::new_graphics(
        ShaderStage::Geometry,
        gs,
        true, // gp_passthrough
        1,
        OutputTopology::TriangleStrip,
        3,
        Vec::new(),
        0,
        false,
        false,
        false,
        0,
        None,
    );
    let mut attr = AttributeUsage::default();
    attr.used_output_attributes = !0x1; // only user attr 0 passed through
    let opts = default_options();
    let program = empty_program();
    let res = ResourceReservations::with_io_usage(
        &acc,
        false,
        true,
        Some(IoUsage::default()),
        IoUsage::default(),
    );
    let mut rm = ResourceManager::new(ShaderStage::Geometry, Some(res));

    let env = EmitEnv {
        gpu_accessor: &mut acc,
        definitions: &defs,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: true,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &program, true, false);
    let start_ops = ctx.operations_count();
    assert!(start_ops > 0);
    assert!(ctx.prepare_for_return());

    let post_ops = &ctx.operations()[start_ops..];
    let emit_vtx_count = post_ops
        .iter()
        .filter(|&&n| ctx.arena.op(n).map(|o| o.inst) == Some(Instruction::EMIT_VERTEX))
        .count();
    let end_prim_count = post_ops
        .iter()
        .filter(|&&n| ctx.arena.op(n).map(|o| o.inst) == Some(Instruction::END_PRIMITIVE))
        .count();
    // TrianglesAdjacency emits indices 0, 2, 4 -> 3 EmitVertex + 1 EndPrimitive.
    assert_eq!(emit_vtx_count, 3);
    assert_eq!(end_prim_count, 1);
    // ViewportMask cull check loads Output ViewportMask before the vertex loop.
    assert!(post_ops.iter().any(|&n| {
        ctx.arena.op(n).is_some_and(|o| {
            o.inst == Instruction::LOAD
                && o.storage_kind == StorageKind::Output
                && o.sources
                    .first()
                    .and_then(|&s| ctx.arena.operand(s))
                    .map(|op| op.value)
                    == Some(IoVariable::ViewportMask as i32)
        })
    }));
}

#[test]
fn ampere_defer_unguarded_and_shadow_recycling() {
    let mut arena = IrArena::new();
    let mut ctx = EmitterContext::new_standalone(&mut arena);
    let mut deferrer = AmpereWriteDeferrer::new();

    // Emit an instruction writing R10 then R2, and reading R10 inside the same op span.
    let op_start = ctx.operations_count();
    let r10 = ctx.register_parts(10, RegisterType::Gpr);
    let r2 = ctx.register_parts(2, RegisterType::Gpr);
    let c5 = ctx.const_i32(5);
    let sum = ctx.iadd(r10, c5);
    ctx.copy(r10, sum);
    ctx.copy(r2, r10);

    deferrer.defer_writes(&mut ctx, op_start, 0, None, false);

    // Exact insertion order: R10 -> Shadow(0), R2 -> Shadow(1).
    assert_eq!(deferrer.shadows_allocated(), 2);
    assert_eq!(deferrer.pending_for(0).len(), 2);
    assert_eq!(
        deferrer.pending_for(0)[0].reg,
        Register::new(10, RegisterType::Gpr)
    );
    assert_eq!(
        deferrer.pending_for(0)[1].reg,
        Register::new(2, RegisterType::Gpr)
    );

    // First two inserted ops initialize Shadow(0) <- R10 and Shadow(1) <- R2.
    let init0 = ctx.get_operation(0).unwrap_or_default();
    let init1 = ctx.get_operation(1).unwrap_or_default();
    assert_eq!(
        ctx.arena
            .op(init0)
            .and_then(|o| ctx.arena.operand(o.dest()))
            .and_then(|op| op.register()),
        Some(Register::new(0, RegisterType::Shadow))
    );
    assert_eq!(
        ctx.arena
            .op(init1)
            .and_then(|o| ctx.arena.operand(o.dest()))
            .and_then(|op| op.register()),
        Some(Register::new(1, RegisterType::Shadow))
    );

    // The `iadd(r10, c5)` source operand must also have been rewritten to Shadow(0).
    let add_node = ctx.get_operation(2).unwrap_or_default();
    let add_src0 = ctx
        .arena
        .op(add_node)
        .and_then(|o| o.sources.first().copied())
        .unwrap_or(OperandId::NONE);
    assert_eq!(
        ctx.arena.operand(add_src0).and_then(|o| o.register()),
        Some(Register::new(0, RegisterType::Shadow))
    );

    // Commit barrier 0: copies Shadow(0)->R10 and Shadow(1)->R2 and frees both shadows.
    let pre_commit = ctx.operations_count();
    deferrer.commit(&mut ctx, 0);
    assert!(deferrer.is_empty());
    assert_eq!(ctx.operations_count(), pre_commit + 2);

    // Next defer reuses recycled Shadow(1) (LIFO) instead of allocating Shadow(2).
    let next_start = ctx.operations_count();
    let r7 = ctx.register_parts(7, RegisterType::Gpr);
    let c9 = ctx.const_i32(9);
    ctx.copy(r7, c9);
    deferrer.defer_writes(&mut ctx, next_start, 2, None, false);
    assert_eq!(deferrer.shadows_allocated(), 2);
    let reused = deferrer.pending_for(2)[0].value;
    assert_eq!(
        ctx.arena.operand(reused).and_then(|o| o.register()),
        Some(Register::new(1, RegisterType::Shadow))
    );
}

#[test]
fn ampere_defer_guarded_and_supersede_behavior() {
    let mut arena = IrArena::new();
    let mut ctx = EmitterContext::new_standalone(&mut arena);
    let mut deferrer = AmpereWriteDeferrer::new();

    // Guarded write to R4 on barrier 0 with !P1 (guard_inv = true).
    let s0 = ctx.operations_count();
    let p1 = ctx.register_parts(1, RegisterType::Predicate);
    let r4 = ctx.register_parts(4, RegisterType::Gpr);
    let c42 = ctx.const_i32(42);
    ctx.copy(r4, c42);
    deferrer.defer_writes(&mut ctx, s0, 0, Some(p1), true);

    assert_eq!(deferrer.shadows_allocated(), 2); // Shadow(0)=value, Shadow(1)=guard
    assert_eq!(deferrer.pending_for(0).len(), 1);
    assert!(deferrer.pending_for(0)[0].guard.is_some());

    // Guard init is ConditionalSelect(Shadow(1), P1, 0, 0x3f800000).
    let guard_node = ctx.get_operation(1).unwrap_or_default();
    let guard_op = ctx.arena.op(guard_node);
    assert_eq!(
        guard_op.map(|o| o.inst),
        Some(Instruction::CONDITIONAL_SELECT)
    );
    let guard_srcs = guard_op.map(|o| o.sources.clone()).unwrap_or_default();
    assert_eq!(guard_srcs.len(), 3);
    assert_eq!(ctx.arena.operand(guard_srcs[1]).map(|o| o.value), Some(0));
    assert_eq!(
        ctx.arena.operand(guard_srcs[2]).map(|o| o.value),
        Some(AMPERE_GUARD_TRUE_BITS)
    );

    // A second *guarded* write to R4 on barrier 1 must NOT supersede barrier 0's pending write.
    let s1 = ctx.operations_count();
    let r4_b = ctx.register_parts(4, RegisterType::Gpr);
    let c99 = ctx.const_i32(99);
    ctx.copy(r4_b, c99);
    deferrer.defer_writes(&mut ctx, s1, 1, Some(p1), false);
    assert_eq!(deferrer.pending_for(0).len(), 1);
    assert_eq!(deferrer.pending_for(1).len(), 1);

    // An *unguarded* write to R4 on barrier 2 supersedes BOTH earlier writes and recycles their shadows.
    let s2 = ctx.operations_count();
    let r4_c = ctx.register_parts(4, RegisterType::Gpr);
    let c7 = ctx.const_i32(7);
    ctx.copy(r4_c, c7);
    deferrer.defer_writes(&mut ctx, s2, 2, None, false);
    assert!(deferrer.pending_for(0).is_empty());
    assert!(deferrer.pending_for(1).is_empty());
    assert_eq!(deferrer.pending_for(2).len(), 1);
    assert!(deferrer.pending_for(2)[0].guard.is_none());

    // Add one guarded write on barrier 3 and verify commit_all emits conditional commit.
    let s3 = ctx.operations_count();
    let r5 = ctx.register_parts(5, RegisterType::Gpr);
    let c11 = ctx.const_i32(11);
    ctx.copy(r5, c11);
    deferrer.defer_writes(&mut ctx, s3, 3, Some(p1), false);

    let pre_commit = ctx.operations_count();
    deferrer.commit_all(&mut ctx);
    assert!(deferrer.is_empty());

    // Barrier 2 commit = 1 Copy; Barrier 3 guarded commit = CmpNE + BranchIfFalse + Copy + MarkLabel (4 ops).
    assert_eq!(ctx.operations_count(), pre_commit + 5);
    assert_eq!(
        ctx.arena
            .op(ctx.get_operation(pre_commit + 1).unwrap_or_default())
            .map(|o| o.inst),
        Some(Instruction::COMPARE_NOT_EQUAL)
    );
    assert_eq!(
        ctx.arena
            .op(ctx.get_operation(pre_commit + 2).unwrap_or_default())
            .map(|o| o.inst),
        Some(Instruction::BRANCH_IF_FALSE)
    );
    assert_eq!(
        ctx.arena
            .op(ctx.get_operation(pre_commit + 4).unwrap_or_default())
            .map(|o| o.inst),
        Some(Instruction::MARK_LABEL)
    );
}
