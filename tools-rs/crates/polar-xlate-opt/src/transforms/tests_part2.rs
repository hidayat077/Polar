// SPDX-License-Identifier: MIT
//! Unit tests for WU-7.6.4b IR transform passes (`SharedStoreSmallIntCas`,
//! `SharedAtomicSignedCas`, `ShufflePass`, `TensorPass` `NX-184`, `VertexToCompute`,
//! `GeometryToCompute`) and full Stage 7.6 `run_opt_and_transforms`.

use polar_xlate_emit::{ResourceManager, ResourceReservations, ShaderDefinitions};
use polar_xlate_ir::{
    FeatureFlags, FuncId, GpuAccessor, GpuGraphicsState, InputTopology, Instruction, IoUsage,
    IoVariable, IrArena, OperandId, OutputTopology, SetBindingPair, ShaderLogger, ShaderStage,
    StorageKind, TargetApi, TargetLanguage, TranslationFlags, TranslationOptions,
};

use crate::helpers::{HelperFunctionManager, HMMA_IN_ARGUMENTS};
use crate::run_opt_and_transforms;
use crate::transforms::{
    geometry_to_compute, run_node_pass, run_pass, shared_atomic_cas, shared_store_cas,
    shuffle_pass, tensor_pass, vertex_to_compute, TransformContext,
};
use crate::translator::LoweringPassContext;

struct Part2TestGpu {
    subgroup_size: i32,
    reduced_precision: bool,
    logs: Vec<String>,
}

impl Default for Part2TestGpu {
    fn default() -> Self {
        Self {
            subgroup_size: 32,
            reduced_precision: false,
            logs: Vec::new(),
        }
    }
}

impl ShaderLogger for Part2TestGpu {
    fn log(&mut self, message: &str) {
        self.logs.push(message.to_owned());
    }
}

impl GpuAccessor for Part2TestGpu {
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

    fn query_host_subgroup_size(&self) -> i32 {
        self.subgroup_size
    }

    fn query_host_reduced_precision(&self) -> bool {
        self.reduced_precision
    }
}

fn make_graphics_defs(stage: ShaderStage) -> ShaderDefinitions {
    ShaderDefinitions::new_graphics(
        stage,
        GpuGraphicsState {
            topology: InputTopology::Triangles,
            ..Default::default()
        },
        false,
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
    )
}

#[test]
fn shared_store_and_atomic_cas_and_shuffle_pass() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut blocks = vec![blk];
    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 32, 1, 1);
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Compute);
    let mut gpu = Part2TestGpu {
        subgroup_size: 64,
        ..Default::default()
    };
    let mut features = FeatureFlags::SHARED_MEMORY | FeatureFlags::SHUFFLE;

    let mem_id = arena.const_i32(0);
    let off = arena.argument(0);
    let val = arena.argument(1);
    let st8 = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::SharedMemory8,
        OperandId::NONE,
        &[mem_id, off, val],
    );
    arena.push_back(blk, st8);

    let amax_dst = arena.local();
    let amax = arena.alloc_storage_op(
        Instruction::ATOMIC_MAX_S32,
        StorageKind::SharedMemory,
        amax_dst,
        &[mem_id, off, val],
    );
    arena.push_back(blk, amax);

    let sh_res = arena.local();
    let sh_valid = arena.local();
    let mask = arena.const_i32(0x1f);
    let shfl = arena.alloc_multi_op(
        Instruction::SHUFFLE_XOR,
        0,
        &[sh_res, sh_valid],
        &[val, off, mask],
    );
    arena.push_back(blk, shfl);

    // GLSL target enables SharedAtomicSignedCas as well as SharedStoreSmallIntCas & ShufflePass.
    let mut ctx = TransformContext {
        arena: &mut arena,
        hfm: &mut hfm,
        blocks: &mut blocks,
        definitions: &defs,
        resource_manager: &mut rm,
        gpu_accessor: &mut gpu,
        target_api: TargetApi::OpenGL,
        target_language: TargetLanguage::Glsl,
        stage: ShaderStage::Compute,
        ampere: true,
        used_features: &mut features,
    };

    assert!(!shared_atomic_cas::is_enabled(
        ctx.gpu_accessor,
        ShaderStage::Compute,
        TargetLanguage::Spirv,
        FeatureFlags::SHARED_MEMORY
    ));

    run_node_pass(
        &mut ctx,
        shared_store_cas::is_enabled,
        shared_store_cas::run_pass,
    );
    run_node_pass(
        &mut ctx,
        shared_atomic_cas::is_enabled,
        shared_atomic_cas::run_pass,
    );
    run_node_pass(&mut ctx, shuffle_pass::is_enabled, shuffle_pass::run_pass);

    let insts: Vec<Instruction> = arena
        .block_nodes(blk)
        .into_iter()
        .filter_map(|nid| arena.op(nid).map(|o| o.inst))
        .collect();
    assert_eq!(
        insts,
        vec![Instruction::CALL, Instruction::CALL, Instruction::CALL]
    );
    // Shuffle call has 5 sources: [fn_id, value, index, mask, valid].
    let sh_call = arena.block_nodes(blk)[2];
    assert_eq!(arena.op(sh_call).map(|o| o.sources.len()), Some(5));
    assert_eq!(arena.op(sh_call).map(|o| o.dest()), Some(sh_res));
    assert_eq!(
        arena.op(sh_call).and_then(|o| o.get_source(4)),
        Some(sh_valid)
    );
}

#[test]
fn tensor_pass_nx184_prepare_chains_uniform_ldsm_and_lower() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut blocks = vec![blk];
    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 64, 1, 1);
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Compute);
    let mut gpu = Part2TestGpu {
        subgroup_size: 64,
        ..Default::default()
    };
    let mut features = FeatureFlags::SHARED_MEMORY;

    // Row address = uniform_base (CtaId) + lane * 16 (strided by 16 bytes across 32 lanes).
    let cta_var = arena.const_i32(IoVariable::CtaId as i32);
    let base_u = arena.local();
    let n_cta = arena.alloc_storage_op(Instruction::LOAD, StorageKind::Input, base_u, &[cta_var]);
    arena.push_back(blk, n_cta);
    let lane_var = arena.const_i32(IoVariable::SubgroupLaneId as i32);
    let lane = arena.local();
    let n_lane = arena.alloc_storage_op(Instruction::LOAD, StorageKind::Input, lane, &[lane_var]);
    arena.push_back(blk, n_lane);
    let c16 = arena.const_i32(16);
    let lane_off = arena.local();
    let n_mul = arena.alloc_op(Instruction::MULTIPLY, lane_off, &[lane, c16]);
    arena.push_back(blk, n_mul);
    let row_addr = arena.local();
    let n_add = arena.alloc_op(Instruction::ADD, row_addr, &[base_u, lane_off]);
    arena.push_back(blk, n_add);

    // 4 MatrixLoad ops from one LDSM (mode=0, matrices 0..4).
    let mem0 = arena.const_i32(0);
    let mode0 = arena.const_i32(0);
    let mut a_regs = [OperandId::NONE; 4];
    for (m, slot) in a_regs.iter_mut().enumerate() {
        let d = arena.local();
        let cm = arena.const_i32(m as i32);
        let ml = arena.alloc_op(Instruction::MATRIX_LOAD, d, &[mem0, mode0, row_addr, cm]);
        arena.push_back(blk, ml);
        *slot = d;
    }

    let blk_off = arena.const_i32(0);
    let b0 = arena.argument(0);
    let b1 = arena.argument(1);
    let zero_a = arena.const_i32(0);
    let zero_b = arena.const_i32(0);

    // HMMA 0: C = (0, 0), D = (d0, d1).
    let d0 = arena.local();
    let d1 = arena.local();
    let hmma0 = arena.alloc_multi_op(
        Instruction::MATRIX_MULTIPLY_ADD,
        0,
        &[d0, d1],
        &[
            mem0, lane, blk_off, a_regs[0], a_regs[1], a_regs[2], a_regs[3], b0, b1, zero_a, zero_b,
        ],
    );
    arena.push_back(blk, hmma0);

    // HMMA 1: C = (d0, d1) [chained!], reuses same A, D = (e0, e1).
    let e0 = arena.local();
    let e1 = arena.local();
    let hmma1 = arena.alloc_multi_op(
        Instruction::MATRIX_MULTIPLY_ADD,
        0,
        &[e0, e1],
        &[
            mem0, lane, blk_off, a_regs[0], a_regs[1], a_regs[2], a_regs[3], b0, b1, d0, d1,
        ],
    );
    arena.push_back(blk, hmma1);

    let mut ctx = TransformContext {
        arena: &mut arena,
        hfm: &mut hfm,
        blocks: &mut blocks,
        definitions: &defs,
        resource_manager: &mut rm,
        gpu_accessor: &mut gpu,
        target_api: TargetApi::Vulkan,
        target_language: TargetLanguage::Spirv,
        stage: ShaderStage::Compute,
        ampere: true,
        used_features: &mut features,
    };

    // 1. Prepare step appends 7 metadata operands and computes exact flags.
    tensor_pass::prepare(&mut ctx);

    let h0_sources = ctx
        .arena
        .op(hmma0)
        .map(|o| o.sources.clone())
        .unwrap_or_default();
    let h1_sources = ctx
        .arena
        .op(hmma1)
        .map(|o| o.sources.clone())
        .unwrap_or_default();
    let hmma_in = HMMA_IN_ARGUMENTS as usize;
    assert_eq!(h0_sources.len(), 1 + hmma_in);
    assert_eq!(h1_sources.len(), 1 + hmma_in);

    let flags0 = ctx
        .arena
        .operand(h0_sources[11])
        .map(|o| o.value)
        .unwrap_or(0);
    let flags1 = ctx
        .arena
        .operand(h1_sources[11])
        .map(|o| o.value)
        .unwrap_or(0);
    assert_eq!(
        flags0,
        tensor_pass::FLAG_D_SLOT | tensor_pass::FLAG_C_ZERO | tensor_pass::FLAG_A_DIRECT
    );
    assert_eq!(
        flags1,
        tensor_pass::FLAG_C_SLOT | tensor_pass::FLAG_A_REUSE | tensor_pass::FLAG_A_DIRECT
    );
    // Stride = 16, offsets = [0, 128, 256, 384].
    assert_eq!(ctx.arena.operand(h0_sources[13]).map(|o| o.value), Some(0));
    assert_eq!(
        ctx.arena.operand(h0_sources[14]).map(|o| o.value),
        Some(128)
    );
    assert_eq!(
        ctx.arena.operand(h0_sources[15]).map(|o| o.value),
        Some(256)
    );
    assert_eq!(
        ctx.arena.operand(h0_sources[16]).map(|o| o.value),
        Some(384)
    );
    assert_eq!(ctx.arena.operand(h0_sources[17]).map(|o| o.value), Some(16));

    // 2. Lower step turns MatrixLoads into ldsm_lane and MatrixMultiplyAdds into dmsh_hmma calls.
    run_node_pass(&mut ctx, tensor_pass::is_enabled, tensor_pass::run_pass);

    let nodes = arena.block_nodes(blk);
    assert!(
        !nodes.iter().any(|&n| arena.op(n).is_some_and(|o| matches!(
            o.inst,
            Instruction::MATRIX_LOAD | Instruction::MATRIX_MULTIPLY_ADD
        ))),
        "all MatrixLoad and MatrixMultiplyAdd must be lowered"
    );
    let hmma_calls: Vec<_> = nodes
        .iter()
        .filter(|&&n| {
            arena
                .op(n)
                .is_some_and(|o| o.inst == Instruction::CALL && o.sources.len() == hmma_in + 2)
        })
        .collect();
    assert_eq!(hmma_calls.len(), 2);
}

#[test]
fn vertex_to_compute_and_geometry_to_compute_lower_vtg_io() {
    let mut gpu = Part2TestGpu::default();

    // --- VertexToCompute ---
    let mut v_arena = IrArena::new();
    let v_blk = v_arena.alloc_block(0);
    let mut v_blocks = vec![v_blk];
    let v_defs = make_graphics_defs(ShaderStage::Vertex);
    let usage = IoUsage::new(FeatureFlags::NONE, 0, 1); // Position + UserDefined loc 0
    let v_res = ResourceReservations::with_io_usage(&gpu, false, true, None, usage);
    let mut v_rm = ResourceManager::new(ShaderStage::Vertex, Some(v_res));
    v_rm.set_current_local_memory(0, false);
    let mut v_hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Vertex);
    let mut v_features = FeatureFlags::VTG_AS_COMPUTE;

    // Load(Input, VertexIndex), Load(Input, UserDefined, 0, 1), Store(Output, Position, 0, val)
    let vi_var = v_arena.const_i32(IoVariable::VertexIndex as i32);
    let vi_dst = v_arena.local();
    let n_vi = v_arena.alloc_storage_op(Instruction::LOAD, StorageKind::Input, vi_dst, &[vi_var]);
    v_arena.push_back(v_blk, n_vi);

    let ud_var = v_arena.const_i32(IoVariable::UserDefined as i32);
    let c0 = v_arena.const_i32(0);
    let c1 = v_arena.const_i32(1);
    let ud_dst = v_arena.local();
    let n_ud = v_arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::Input,
        ud_dst,
        &[ud_var, c0, c1],
    );
    v_arena.push_back(v_blk, n_ud);

    let pos_var = v_arena.const_i32(IoVariable::Position as i32);
    let n_st = v_arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::Output,
        OperandId::NONE,
        &[pos_var, c0, ud_dst],
    );
    v_arena.push_back(v_blk, n_st);

    let mut v_ctx = TransformContext {
        arena: &mut v_arena,
        hfm: &mut v_hfm,
        blocks: &mut v_blocks,
        definitions: &v_defs,
        resource_manager: &mut v_rm,
        gpu_accessor: &mut gpu,
        target_api: TargetApi::Vulkan,
        target_language: TargetLanguage::Spirv,
        stage: ShaderStage::Vertex,
        ampere: false,
        used_features: &mut v_features,
    };
    run_node_pass(
        &mut v_ctx,
        vertex_to_compute::is_enabled,
        vertex_to_compute::run_pass,
    );

    let v_nodes = v_arena.block_nodes(v_blk);
    assert!(v_nodes.iter().any(|&n| v_arena
        .op(n)
        .is_some_and(|o| o.inst == Instruction::TEXTURE_SAMPLE)));
    assert!(v_nodes.iter().any(|&n| v_arena.op(n).is_some_and(
        |o| o.inst == Instruction::STORE && o.storage_kind == StorageKind::LocalMemory
    )));

    // --- GeometryToCompute ---
    let mut g_arena = IrArena::new();
    let g_blk = g_arena.alloc_block(0);
    let mut g_blocks = vec![g_blk];
    let g_defs = make_graphics_defs(ShaderStage::Geometry);
    let mut g_res = ResourceReservations::with_io_usage(
        &gpu,
        false,
        true,
        Some(IoUsage::new(FeatureFlags::NONE, 0, 0)),
        IoUsage::new(FeatureFlags::NONE, 0, 0),
    );
    g_res.geometry_input_fixed = true;
    g_res.input_size_per_invocation = 5;
    g_res.output_size_per_invocation = 2;
    let mut g_rm = ResourceManager::new(ShaderStage::Geometry, Some(g_res));
    let mut g_hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Geometry);
    let mut g_features = FeatureFlags::VTG_AS_COMPUTE;

    let pid_var = g_arena.const_i32(IoVariable::PrimitiveId as i32);
    let pid_dst = g_arena.local();
    let n_pid =
        g_arena.alloc_storage_op(Instruction::LOAD, StorageKind::Input, pid_dst, &[pid_var]);
    g_arena.push_back(g_blk, n_pid);

    let n_emit = g_arena.alloc_op(Instruction::EMIT_VERTEX, OperandId::NONE, &[]);
    let n_end = g_arena.alloc_op(Instruction::END_PRIMITIVE, OperandId::NONE, &[]);
    g_arena.push_back(g_blk, n_emit);
    g_arena.push_back(g_blk, n_end);

    let mut g_ctx = TransformContext {
        arena: &mut g_arena,
        hfm: &mut g_hfm,
        blocks: &mut g_blocks,
        definitions: &g_defs,
        resource_manager: &mut g_rm,
        gpu_accessor: &mut gpu,
        target_api: TargetApi::Vulkan,
        target_language: TargetLanguage::Spirv,
        stage: ShaderStage::Geometry,
        ampere: false,
        used_features: &mut g_features,
    };
    run_node_pass(
        &mut g_ctx,
        geometry_to_compute::is_enabled,
        geometry_to_compute::run_pass,
    );

    let g_nodes = g_arena.block_nodes(g_blk);
    assert!(!g_nodes.contains(&n_emit));
    assert!(!g_nodes.contains(&n_end));
    // EndPrimitive stores -1 into index output storage buffer.
    let has_restart_store = g_nodes.iter().any(|&n| {
        g_arena.op(n).is_some_and(|o| {
            o.inst == Instruction::STORE
                && o.storage_kind == StorageKind::StorageBuffer
                && o.sources
                    .last()
                    .and_then(|&s| g_arena.operand(s))
                    .is_some_and(|v| v.value == -1)
        })
    });
    assert!(
        has_restart_store,
        "EndPrimitive must write -1 restart index"
    );
}

#[test]
fn full_stage_7_6_run_opt_and_transforms_integration() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut blocks = vec![blk];
    let defs = make_graphics_defs(ShaderStage::Vertex);
    let mut rm = ResourceManager::new(ShaderStage::Vertex, None);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Vertex);
    let mut gpu = Part2TestGpu {
        reduced_precision: true,
        ..Default::default()
    };
    let options = TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::NONE,
    );
    let mut features = FeatureFlags::NONE;

    // Constant-foldable add feeding a Position output under reduced precision.
    let a = arena.argument(0);
    let c1 = arena.const_f32(2.0);
    let c2 = arena.const_f32(3.0);
    let folded_c = arena.local();
    let n_c = arena.alloc_op(Instruction::FP32 | Instruction::ADD, folded_c, &[c1, c2]);
    arena.push_back(blk, n_c);
    let pos_val = arena.local();
    let n_pos = arena.alloc_op(
        Instruction::FP32 | Instruction::MULTIPLY,
        pos_val,
        &[a, folded_c],
    );
    arena.push_back(blk, n_pos);
    let pos_var = arena.const_i32(IoVariable::Position as i32);
    let comp0 = arena.const_i32(0);
    let n_st = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::Output,
        OperandId::NONE,
        &[pos_var, comp0, pos_val],
    );
    arena.push_back(blk, n_st);

    let mut lowering = LoweringPassContext {
        arena: &mut arena,
        blocks: &mut blocks,
        hfm: &mut hfm,
        definitions: &defs,
        resource_manager: &mut rm,
        gpu_accessor: &mut gpu,
        options: &options,
        used_features: &mut features,
    };

    assert!(run_opt_and_transforms(&mut lowering).is_ok());

    // Constant 2.0 + 3.0 folded to 5.0 and propagated; n_pos marked force_precise by ForcePreciseEnable.
    let nodes = arena.block_nodes(blk);
    assert_eq!(nodes, vec![n_pos, n_st]);
    assert!(arena.op(n_pos).is_some_and(|o| o.force_precise));
    assert_eq!(
        arena
            .op(n_pos)
            .and_then(|o| o.get_source(1))
            .and_then(|s| arena.operand(s))
            .map(|o| o.as_f32()),
        Some(5.0f32)
    );
    let _ = run_pass;
}
