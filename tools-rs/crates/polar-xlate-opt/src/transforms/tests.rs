// SPDX-License-Identifier: MIT
//! Unit tests for WU-7.6.4a IR transform passes (`DrawParametersReplace`, `ForcePreciseEnable`,
//! `VectorComponentSelect`, `TexturePass`, `SharedMemoryFence`, `TransformPasses`).

use polar_xlate_emit::{ResourceManager, ShaderDefinitions};
use polar_xlate_ir::{
    constants, FeatureFlags, FuncId, GpuAccessor, GpuGraphicsState, Instruction, IoVariable,
    IrArena, IrFunction, OperandId, OutputTopology, SamplerType, SetBindingPair, ShaderLogger,
    ShaderStage, StorageKind, TargetApi, TargetLanguage, TextureFlags, TextureFormat,
    TranslationFlags, TranslationOptions,
};

use crate::helpers::{HelperFunctionManager, SHARED_FENCE_NAME};
use crate::transforms::{
    draw_params, force_precise, run_node_pass, run_pass, run_pass_with_hooks, shared_fence,
    texture_pass, vector_select, TransformContext, TransformExtraPasses,
};
use crate::translator::LoweringPassContext;

struct TransformTestGpu {
    cb_draw_params: bool,
    reduced_precision: bool,
    vector_indexing_bug: bool,
    gather_bias_precision: i32,
    supports_non_const_offset: bool,
    supports_gather_offsets: bool,
    supports_snorm_buf: bool,
    coord_normalized: bool,
    tex_format: TextureFormat,
    next_binding: i32,
}

impl Default for TransformTestGpu {
    fn default() -> Self {
        Self {
            cb_draw_params: false,
            reduced_precision: false,
            vector_indexing_bug: false,
            gather_bias_precision: 0,
            supports_non_const_offset: true,
            supports_gather_offsets: true,
            supports_snorm_buf: true,
            coord_normalized: true,
            tex_format: TextureFormat::Unknown,
            next_binding: 1,
        }
    }
}

impl ShaderLogger for TransformTestGpu {
    fn log(&mut self, _message: &str) {}
}

impl GpuAccessor for TransformTestGpu {
    fn get_code_bytes(&self, _address: u64) -> &[u8] {
        &[]
    }

    fn create_constant_buffer_binding(&mut self, index: i32) -> SetBindingPair {
        SetBindingPair::new(0, index)
    }

    fn create_storage_buffer_binding(&mut self, index: i32) -> SetBindingPair {
        SetBindingPair::new(1, index)
    }

    fn create_texture_binding(&mut self, _index: i32, _is_buffer: bool) -> SetBindingPair {
        let b = self.next_binding;
        self.next_binding += 1;
        SetBindingPair::new(2, b)
    }

    fn create_image_binding(&mut self, _index: i32, _is_buffer: bool) -> SetBindingPair {
        let b = self.next_binding;
        self.next_binding += 1;
        SetBindingPair::new(3, b)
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

    fn query_has_constant_buffer_draw_parameters(&self) -> bool {
        self.cb_draw_params
    }

    fn query_host_reduced_precision(&self) -> bool {
        self.reduced_precision
    }

    fn query_host_has_vector_indexing_bug(&self) -> bool {
        self.vector_indexing_bug
    }

    fn query_host_gather_bias_precision(&self) -> i32 {
        self.gather_bias_precision
    }

    fn query_host_supports_non_constant_texture_offset(&self) -> bool {
        self.supports_non_const_offset
    }

    fn query_host_supports_texture_gather_offsets(&self) -> bool {
        self.supports_gather_offsets
    }

    fn query_host_supports_snorm_buffer_texture_format(&self) -> bool {
        self.supports_snorm_buf
    }

    fn query_texture_coord_normalized(&self, _handle: i32, _cbuf_slot: i32) -> bool {
        self.coord_normalized
    }

    fn query_texture_format(&mut self, _handle: i32, _cbuf_slot: i32) -> TextureFormat {
        self.tex_format
    }
}

fn make_defs(stage: ShaderStage) -> ShaderDefinitions {
    if stage == ShaderStage::Compute {
        ShaderDefinitions::new_compute(ShaderStage::Compute, 32, 1, 1)
    } else {
        ShaderDefinitions::new_graphics(
            stage,
            GpuGraphicsState::default(),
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
}

#[test]
fn draw_params_replaces_base_instance_only_and_sets_feature_flag() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut blocks = vec![blk];
    let defs = make_defs(ShaderStage::Vertex);
    let mut rm = ResourceManager::new(ShaderStage::Vertex, None);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Vertex);
    let mut gpu = TransformTestGpu {
        cb_draw_params: true,
        ..Default::default()
    };
    let mut features = FeatureFlags::NONE;

    let base_vtx = arena.cbuf(0, constants::NVN_BASE_VERTEX_BYTE_OFFSET / 4);
    let base_inst = arena.cbuf(0, constants::NVN_BASE_INSTANCE_BYTE_OFFSET / 4);
    let dst = arena.local();
    let add = arena.alloc_op(Instruction::ADD, dst, &[base_vtx, base_inst]);
    arena.push_back(blk, add);

    let mut ctx = TransformContext {
        arena: &mut arena,
        hfm: &mut hfm,
        blocks: &mut blocks,
        definitions: &defs,
        resource_manager: &mut rm,
        gpu_accessor: &mut gpu,
        target_api: TargetApi::Vulkan,
        target_language: TargetLanguage::Spirv,
        stage: ShaderStage::Vertex,
        ampere: false,
        used_features: &mut features,
    };
    run_node_pass(&mut ctx, draw_params::is_enabled, draw_params::run_pass);

    assert!(features.contains(FeatureFlags::DRAW_PARAMETERS));
    // Source 0 (BaseVertex) remains c[0][0x640/4]; source 1 (BaseInstance) replaced by Load(Input, BaseInstance).
    assert_eq!(arena.op(add).and_then(|o| o.get_source(0)), Some(base_vtx));
    let new_src1 = arena
        .op(add)
        .and_then(|o| o.get_source(1))
        .unwrap_or(OperandId::NONE);
    assert_ne!(new_src1, base_inst);
    let load_node = arena.operand(new_src1).map(|o| o.asg_op);
    assert_eq!(
        load_node
            .and_then(|nid| arena.op(nid))
            .and_then(|o| o.get_source(0))
            .and_then(|s| arena.operand(s))
            .map(|o| o.value),
        Some(IoVariable::BaseInstance as i32)
    );
}

#[test]
fn force_precise_marks_position_chain_and_fragment_bias_nx182() {
    // Vertex shader: Position output chain marked force_precise under reduced precision (NX-182).
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut blocks = vec![blk];
    let defs = make_defs(ShaderStage::Vertex);
    let mut rm = ResourceManager::new(ShaderStage::Vertex, None);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Vertex);
    let mut gpu = TransformTestGpu {
        reduced_precision: true,
        ..Default::default()
    };
    let mut features = FeatureFlags::NONE;

    let a = arena.argument(0);
    let b = arena.argument(1);
    let c = arena.argument(2);
    let prod = arena.local();
    let n_mul = arena.alloc_op(Instruction::FP32 | Instruction::MULTIPLY, prod, &[a, b]);
    arena.push_back(blk, n_mul);
    let sum = arena.local();
    let n_add = arena.alloc_op(Instruction::FP32 | Instruction::ADD, sum, &[prod, c]);
    arena.push_back(blk, n_add);

    let unrelated = arena.local();
    let n_unrel = arena.alloc_op(Instruction::FP32 | Instruction::ADD, unrelated, &[a, c]);
    arena.push_back(blk, n_unrel);

    let pos_var = arena.const_i32(IoVariable::Position as i32);
    let comp0 = arena.const_i32(0);
    let n_st = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::Output,
        OperandId::NONE,
        &[pos_var, comp0, sum],
    );
    arena.push_back(blk, n_st);

    let mut ctx = TransformContext {
        arena: &mut arena,
        hfm: &mut hfm,
        blocks: &mut blocks,
        definitions: &defs,
        resource_manager: &mut rm,
        gpu_accessor: &mut gpu,
        target_api: TargetApi::Vulkan,
        target_language: TargetLanguage::Spirv,
        stage: ShaderStage::Vertex,
        ampere: false,
        used_features: &mut features,
    };
    run_node_pass(&mut ctx, force_precise::is_enabled, force_precise::run_pass);

    assert!(arena.op(n_mul).is_some_and(|o| o.force_precise));
    assert!(arena.op(n_add).is_some_and(|o| o.force_precise));
    assert!(arena.op(n_unrel).is_some_and(|o| !o.force_precise));

    // Fragment shader: 1.0 / (x + eps) marks bias add precise; Depth store marks chain precise.
    let mut f_arena = IrArena::new();
    let f_blk = f_arena.alloc_block(0);
    let mut f_blocks = vec![f_blk];
    let f_defs = make_defs(ShaderStage::Fragment);
    let mut f_rm = ResourceManager::new(ShaderStage::Fragment, None);
    let mut f_hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Fragment);
    let x = f_arena.argument(0);
    let eps = f_arena.const_f32(1e-6);
    let denom = f_arena.local();
    let n_bias = f_arena.alloc_op(Instruction::FP32 | Instruction::ADD, denom, &[x, eps]);
    f_arena.push_back(f_blk, n_bias);
    let one = f_arena.const_f32(1.0);
    let inv = f_arena.local();
    let n_div = f_arena.alloc_op(Instruction::FP32 | Instruction::DIVIDE, inv, &[one, denom]);
    f_arena.push_back(f_blk, n_div);
    let d_var = f_arena.const_i32(IoVariable::FragmentOutputDepth as i32);
    let n_dst = f_arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::Output,
        OperandId::NONE,
        &[d_var, inv],
    );
    f_arena.push_back(f_blk, n_dst);

    let mut f_ctx = TransformContext {
        arena: &mut f_arena,
        hfm: &mut f_hfm,
        blocks: &mut f_blocks,
        definitions: &f_defs,
        resource_manager: &mut f_rm,
        gpu_accessor: &mut gpu,
        target_api: TargetApi::Vulkan,
        target_language: TargetLanguage::Spirv,
        stage: ShaderStage::Fragment,
        ampere: false,
        used_features: &mut features,
    };
    run_node_pass(
        &mut f_ctx,
        force_precise::is_enabled,
        force_precise::run_pass,
    );
    assert!(f_arena.op(n_bias).is_some_and(|o| o.force_precise));
    assert!(f_arena.op(n_div).is_some_and(|o| o.force_precise));
}

#[test]
fn vector_component_select_expands_dynamic_cbuf_vec4() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut blocks = vec![blk];
    let defs = make_defs(ShaderStage::Fragment);
    let mut rm = ResourceManager::new(ShaderStage::Fragment, None);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Fragment);
    let mut gpu = TransformTestGpu {
        vector_indexing_bug: true,
        ..Default::default()
    };
    let mut features = FeatureFlags::NONE;

    // Register constant buffer 2 (whose field 0 is an array of Vector4<U32>).
    let binding = rm.get_constant_buffer_binding(&mut gpu, 2);
    let b_c = arena.const_i32(binding);
    let f_c = arena.const_i32(0);
    let v_c = arena.const_i32(3);
    let dyn_elem = arena.argument(0);
    let dst = arena.local();
    let ld = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        dst,
        &[b_c, f_c, v_c, dyn_elem],
    );
    arena.push_back(blk, ld);

    let mut ctx = TransformContext {
        arena: &mut arena,
        hfm: &mut hfm,
        blocks: &mut blocks,
        definitions: &defs,
        resource_manager: &mut rm,
        gpu_accessor: &mut gpu,
        target_api: TargetApi::Vulkan,
        target_language: TargetLanguage::Spirv,
        stage: ShaderStage::Fragment,
        ampere: false,
        used_features: &mut features,
    };
    run_node_pass(&mut ctx, vector_select::is_enabled, vector_select::run_pass);

    // Original load turned into Copy; 4 constant-indexed loads + 3 CompareEqual + 3 ConditionalSelect inserted.
    assert_eq!(arena.op(ld).map(|o| o.inst), Some(Instruction::COPY));
    let insts: Vec<Instruction> = arena
        .block_nodes(blk)
        .into_iter()
        .filter_map(|nid| arena.op(nid).map(|o| o.inst))
        .collect();
    assert_eq!(insts.iter().filter(|&&i| i == Instruction::LOAD).count(), 4);
    assert_eq!(
        insts
            .iter()
            .filter(|&&i| i == Instruction::COMPARE_EQUAL)
            .count(),
        3
    );
    assert_eq!(
        insts
            .iter()
            .filter(|&&i| i == Instruction::CONDITIONAL_SELECT)
            .count(),
        3
    );
}

#[test]
fn texture_pass_gather_bias_non_const_offset_and_snorm() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut blocks = vec![blk];
    let defs = make_defs(ShaderStage::Fragment);
    let mut rm = ResourceManager::new(ShaderStage::Fragment, None);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Fragment);
    let mut gpu = TransformTestGpu {
        gather_bias_precision: 8,
        supports_non_const_offset: false,
        supports_snorm_buf: false,
        tex_format: TextureFormat::R8G8B8A8Snorm,
        ..Default::default()
    };
    let mut features = FeatureFlags::NONE;

    // 1. Gather 2D with dynamic offset -> gather bias (scale = 512.0) + non-const offset lowering.
    let pair_2d = rm.get_texture_or_image_binding(
        &mut gpu,
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_2D,
        TextureFormat::Unknown,
        TextureFlags::GATHER | TextureFlags::OFFSET,
        2,
        0x20 / 4,
        1,
        false,
    );
    let u = arena.argument(0);
    let v = arena.argument(1);
    let off_x = arena.argument(2);
    let off_y = arena.argument(3);
    let comp = arena.const_i32(0);
    let g_dst = arena.local();
    let gather_op = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_2D,
        TextureFormat::Unknown,
        TextureFlags::GATHER | TextureFlags::OFFSET,
        pair_2d.set_index,
        pair_2d.binding,
        0,
        &[g_dst],
        &[u, v, off_x, off_y, comp],
    );
    arena.push_back(blk, gather_op);

    // 2. SNORM TextureBuffer -> software ConvertS32ToFP32 * (1/127.0) normalization.
    let pair_buf = rm.get_texture_or_image_binding(
        &mut gpu,
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_BUFFER,
        TextureFormat::Unknown,
        TextureFlags::INT_COORDS,
        2,
        0x28 / 4,
        1,
        false,
    );
    let idx = arena.const_i32(0);
    let s_dst = arena.local();
    let snorm_op = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_BUFFER,
        TextureFormat::Unknown,
        TextureFlags::INT_COORDS,
        pair_buf.set_index,
        pair_buf.binding,
        0,
        &[s_dst],
        &[idx],
    );
    arena.push_back(blk, snorm_op);
    let ret = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[s_dst]);
    arena.push_back(blk, ret);

    let mut ctx = TransformContext {
        arena: &mut arena,
        hfm: &mut hfm,
        blocks: &mut blocks,
        definitions: &defs,
        resource_manager: &mut rm,
        gpu_accessor: &mut gpu,
        target_api: TargetApi::Vulkan,
        target_language: TargetLanguage::Spirv,
        stage: ShaderStage::Fragment,
        ampere: false,
        used_features: &mut features,
    };
    run_node_pass(&mut ctx, texture_pass::is_enabled, texture_pass::run_pass);

    let nodes = arena.block_nodes(blk);
    // Gather bias scale constant 512.0 (1 << (8 + 1)) must be present, and OFFSET flag stripped.
    let has_512 = nodes.iter().any(|&nid| {
        arena.op(nid).is_some_and(|op| {
            op.inst == (Instruction::FP32 | Instruction::MULTIPLY)
                && op
                    .get_source(1)
                    .and_then(|s| arena.operand(s))
                    .is_some_and(|o| o.as_f32() == 512.0f32)
        })
    });
    assert!(has_512, "gather bias precision=8 must scale by 512.0");

    let has_stripped_gather = nodes.iter().any(|&nid| {
        arena
            .op(nid)
            .and_then(|o| o.texture.as_deref())
            .is_some_and(|m| {
                m.ty == SamplerType::TEXTURE_2D
                    && m.flags.contains(TextureFlags::GATHER)
                    && !m.flags.intersects(TextureFlags::OFFSET)
            })
    });
    assert!(
        has_stripped_gather,
        "non-constant OFFSET must be lowered and flag stripped"
    );

    // Return must now consume the SNORM-normalized float instead of raw `s_dst`.
    let ret_src = arena
        .op(ret)
        .and_then(|o| o.get_source(0))
        .unwrap_or(OperandId::NONE);
    assert_ne!(ret_src, s_dst);
    let norm_op = arena.operand(ret_src).and_then(|o| arena.op(o.asg_op));
    assert_eq!(
        norm_op.map(|o| o.inst),
        Some(Instruction::FP32 | Instruction::MULTIPLY)
    );
}

#[test]
fn shared_memory_fence_nx183_loops_barriers_and_callees() {
    let mut arena = IrArena::new();

    // Helper callee 1: `dmsh_hmma16816_f16` (reads shared memory at entry).
    let b_hmma = arena.alloc_block(0);
    let ret_h = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[]);
    arena.push_back(b_hmma, ret_h);
    let f_hmma = arena.alloc_function(IrFunction::new(
        vec![b_hmma],
        "dmsh_hmma16816_f16".to_owned(),
        false,
        0,
        0,
    ));

    // Helper callee 2: `dmsh_shared_store8` (leaves store pending on exit).
    let b_ss = arena.alloc_block(0);
    let ret_s = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[]);
    arena.push_back(b_ss, ret_s);
    let f_ss = arena.alloc_function(IrFunction::new(
        vec![b_ss],
        "dmsh_shared_store8".to_owned(),
        false,
        0,
        0,
    ));

    // Main function with:
    //  b0: Store(Shared) -> Load(Shared) [needs fence] -> Load(Shared) [no fence] -> Store(Shared) -> Barrier -> Load(Shared) [no fence]
    //  b1 (loop header): Load(Shared) [needs fence from b1 back-edge!] -> Store(Shared) -> branch back to b1
    //  b2: Call(dmsh_shared_store8) -> Call(dmsh_hmma16816_f16) [needs fence before hmma!]
    let b0 = arena.alloc_block(0);
    let b1 = arena.alloc_block(1);
    let b2 = arena.alloc_block(2);
    arena.set_block_next(b0, b1);
    arena.set_block_next(b1, b2);
    arena.set_block_branch(b1, b1);

    let sm_id = arena.const_i32(0);
    let c0 = arena.const_i32(0);
    let c1 = arena.const_i32(1);

    let st0 = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::SharedMemory,
        OperandId::NONE,
        &[sm_id, c0, c1],
    );
    let ld0_d = arena.local();
    let ld0 = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::SharedMemory,
        ld0_d,
        &[sm_id, c0],
    );
    let ld1_d = arena.local();
    let ld1 = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::SharedMemory,
        ld1_d,
        &[sm_id, c1],
    );
    let st1 = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::SharedMemory,
        OperandId::NONE,
        &[sm_id, c0, c1],
    );
    let bar = arena.alloc_op(Instruction::BARRIER, OperandId::NONE, &[]);
    let ld2_d = arena.local();
    let ld2 = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::SharedMemory,
        ld2_d,
        &[sm_id, c0],
    );
    for n in [st0, ld0, ld1, st1, bar, ld2] {
        arena.push_back(b0, n);
    }

    let ld_loop_d = arena.local();
    let ld_loop = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::SharedMemory,
        ld_loop_d,
        &[sm_id, c0],
    );
    let st_loop = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::SharedMemory,
        OperandId::NONE,
        &[sm_id, c0, c1],
    );
    arena.push_back(b1, ld_loop);
    arena.push_back(b1, st_loop);

    // Note: b2 is reached from b1 (which has pending store), plus calls dmsh_shared_store8 -> dmsh_hmma.
    let fn_ss = arena.const_i32(2);
    let call_ss = arena.alloc_indexed_op(Instruction::CALL, 0, OperandId::NONE, &[fn_ss]);
    let fn_hmma = arena.const_i32(1);
    let call_hmma = arena.alloc_indexed_op(Instruction::CALL, 0, OperandId::NONE, &[fn_hmma]);
    arena.push_back(b2, call_ss);
    arena.push_back(b2, call_hmma);

    let f_main = arena.alloc_function(IrFunction::new(
        vec![b0, b1, b2],
        "main".to_owned(),
        false,
        0,
        0,
    ));

    let mut hfm = HelperFunctionManager::new(vec![f_main, f_hmma, f_ss], ShaderStage::Compute);

    shared_fence::run_pass(
        &mut arena,
        1,
        &mut hfm,
        ShaderStage::Compute,
        FeatureFlags::SHARED_MEMORY,
    );

    // Verify `dmsh_tg_fence` helper was created.
    let fence_idx = hfm.functions().iter().position(|&fid| {
        arena
            .function(fid)
            .is_some_and(|f| f.name == SHARED_FENCE_NAME)
    });
    assert!(
        fence_idx.is_some(),
        "dmsh_tg_fence helper must be registered"
    );
    let fence_id = fence_idx.unwrap_or(0) as i32;

    let count_fences = |blk| {
        arena
            .block_nodes(blk)
            .into_iter()
            .filter(|&nid| {
                arena.op(nid).is_some_and(|op| {
                    op.inst == Instruction::CALL
                        && op
                            .get_source(0)
                            .and_then(|s| arena.operand(s))
                            .is_some_and(|o| o.value == fence_id)
                })
            })
            .count()
    };

    // b0: exactly 1 fence (before ld0; none before ld1, none before ld2 after barrier).
    assert_eq!(count_fences(b0), 1);
    // b1: exactly 1 fence (before ld_loop due to back-edge from st_loop).
    assert_eq!(count_fences(b1), 1);
    // b2: exactly 1 fence (before call_hmma after call_ss).
    assert_eq!(count_fences(b2), 1);
}

#[test]
fn transform_passes_ampere_flag_and_tensor_prepare_order_nx181_nx185() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut blocks = vec![blk];
    let defs = make_defs(ShaderStage::Compute);
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Compute);
    let mut gpu = TransformTestGpu::default();
    let options = TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::AMPERE | TranslationFlags::COMPUTE,
    );
    let mut features = FeatureFlags::NONE;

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

    let order = std::cell::RefCell::new(Vec::<&'static str>::new());
    let mut tctx = TransformContext::from_lowering(&mut lowering);
    assert!(
        tctx.ampere,
        "NX-181: Ampere flag must propagate from TranslationFlags::AMPERE"
    );

    let mut prepare = |_c: &mut TransformContext<'_>| order.borrow_mut().push("tensor_prepare");
    let mut post = |_c: &mut TransformContext<'_>| order.borrow_mut().push("post_texture");
    let mut extra = TransformExtraPasses {
        tensor_prepare: Some(&mut prepare),
        post_texture_passes: Some(&mut post),
    };
    run_pass_with_hooks(&mut tctx, &mut extra);
    assert_eq!(*order.borrow(), vec!["tensor_prepare", "post_texture"]);

    run_pass(&mut tctx);
}
