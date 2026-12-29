// SPDX-License-Identifier: MIT
//! Unit tests for WU-7.3.3b (`Translator`, `TranslatorContext`, `FunctionMatch`).

use polar_xlate_decoders::{
    DecodedFunction, DecodedProgram, FunctionType, InstName, InstOp, InstProps, MaxwellEmitter,
};
use polar_xlate_emit::{EmitterContext, ResourceManager, GMEM_MAP_CB_SLOT};
use polar_xlate_ir::{
    attribute_consts, FeatureFlags, GpuAccessor, GpuGraphicsState, InputTopology, Instruction,
    IoVariable, IrArena, SetBindingPair, ShaderLogger, ShaderStage, StorageKind, TargetApi,
    TargetLanguage, TranslationFlags, TranslationOptions, AMPERE_HEADER_SIZE, MAXWELL_HEADER_SIZE,
};

use crate::func_match;
use crate::translator::{
    combine_functions, FunctionCode, PipelineHooks, TranslatorContext, SHARED_SPILL_CB_OFFSET,
};

struct TestAccessor {
    code: Vec<u8>,
    graphics_state: GpuGraphicsState,
    compute_local_size: [i32; 3],
    compute_shared_mem_size: i32,
    host_shared_mem_max: i32,
    mesh_layout: Option<Vec<i32>>,
    mesh_topology: i32,
    recorded_spills: Vec<(i32, i32)>,
    logs: Vec<String>,
}

impl Default for TestAccessor {
    fn default() -> Self {
        Self {
            code: Vec::new(),
            graphics_state: GpuGraphicsState::default(),
            compute_local_size: [32, 1, 1],
            compute_shared_mem_size: 4096,
            host_shared_mem_max: 0,
            mesh_layout: None,
            mesh_topology: 3,
            recorded_spills: Vec::new(),
            logs: Vec::new(),
        }
    }
}

impl ShaderLogger for TestAccessor {
    fn log(&mut self, message: &str) {
        self.logs.push(message.to_owned());
    }
}

impl GpuAccessor for TestAccessor {
    fn get_code_bytes(&self, address: u64) -> &[u8] {
        let off = address as usize;
        self.code.get(off..).unwrap_or(&[])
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

    fn query_graphics_state(&self) -> GpuGraphicsState {
        self.graphics_state
    }

    fn query_compute_local_size_x(&self) -> i32 {
        self.compute_local_size[0]
    }

    fn query_compute_local_size_y(&self) -> i32 {
        self.compute_local_size[1]
    }

    fn query_compute_local_size_z(&self) -> i32 {
        self.compute_local_size[2]
    }

    fn query_compute_shared_memory_size(&self) -> i32 {
        self.compute_shared_mem_size
    }

    fn query_host_compute_shared_memory_max(&self) -> i32 {
        self.host_shared_mem_max
    }

    fn query_mesh_shader_layout(&self) -> Option<&[i32]> {
        self.mesh_layout.as_deref()
    }

    fn query_mesh_shader_topology(&self) -> i32 {
        self.mesh_topology
    }

    fn record_shared_spill(&mut self, main_bytes: i32, kept_bytes: i32) {
        self.recorded_spills.push((main_bytes, kept_bytes));
    }
}

/// Build a minimal Maxwell SPH (`0x50` B) or Ampere SPH (`0x80` B) with configurable stage,
/// local memory low size, `omap_targets`, and `omap_depth`.
fn build_sph(
    is_ampere: bool,
    stage_bits: u32,
    lmem_low: u32,
    omap_targets: u32,
    omap_depth: bool,
) -> Vec<u8> {
    let size = if is_ampere {
        AMPERE_HEADER_SIZE
    } else {
        MAXWELL_HEADER_SIZE
    };
    let mut buf = vec![0u8; size];
    let w0: u32 = (stage_bits & 0xf) << 10; // stage at bits 10..14
    let w1: u32 = lmem_low & 0x00ff_ffff; // local memory low size
    buf[0..4].copy_from_slice(&w0.to_le_bytes());
    buf[4..8].copy_from_slice(&w1.to_le_bytes());
    // Fragment OMAP sits at word 18 (offset 0x48 = targets, offset 0x4c bit 1 = depth).
    if stage_bits == 5 {
        buf[0x48..0x4c].copy_from_slice(&omap_targets.to_le_bytes());
        let w19: u32 = if omap_depth { 1 << 1 } else { 0 };
        buf[0x4c..0x50].copy_from_slice(&w19.to_le_bytes());
    }
    buf
}

#[test]
fn translator_create_context_maxwell_fragment_and_mesh_nx186() {
    // 1) Maxwell fragment shader: 0x50 SPH (omap_targets=0x100, omap_depth=true) + EXIT.
    // Maxwell EXIT encoding (pred=PT=7, ccc=T=15): 0xe300_0000_0007_000f
    let mut code = build_sph(false, 5, 64, 0x100, true);
    // 8-byte Maxwell schedule control word at 0x50, followed by EXIT at 0x58.
    code.extend_from_slice(&0u64.to_le_bytes());
    code.extend_from_slice(&0xe300_0000_0007_000f_u64.to_le_bytes());

    let mut acc = TestAccessor {
        code,
        ..Default::default()
    };
    let opts = TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::NONE,
    );
    let ctx = match TranslatorContext::create(0, &mut acc, opts) {
        Ok(c) => c,
        Err(e) => panic!("failed to decode maxwell fragment: {e}"),
    };
    assert_eq!(ctx.stage(), ShaderStage::Fragment);
    assert!(ctx.definitions.omap_depth);
    assert_eq!(ctx.definitions.omap_targets, 0x100);
    // Polar GetDepthRegister fix: 1 enabled target (RT2) -> R5 (NOT R2!).
    assert_eq!(ctx.get_depth_register(), 5);
    assert!(ctx.size >= MAXWELL_HEADER_SIZE as i32 + 16);

    // 2) NX-186: TASK_SHADER without AMPERE | COMPUTE must fail.
    let bad_opts = TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::TASK_SHADER,
    );
    assert!(TranslatorContext::create(0, &mut acc, bad_opts).is_err());

    // 3) NX-186: MESH_SHADER | AMPERE | COMPUTE parses 0x80 graphics SPH and decodes Ampere at +0x80.
    // Ampere EXIT: opcode 0x94d, pred=PT(7) at bits 12..15 -> 0x0000_0000_0000_794d
    let mut mesh_code = build_sph(true, 1, 128, 0, false);
    mesh_code.extend_from_slice(&0x0000_0000_0000_794d_u64.to_le_bytes());
    mesh_code.extend_from_slice(&0u64.to_le_bytes());

    let mut mesh_acc = TestAccessor {
        code: mesh_code,
        mesh_layout: Some(vec![32, 16, 64, 0, 1, 2, 3]),
        mesh_topology: 3,
        ..Default::default()
    };
    let mesh_opts = TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::COMPUTE
            | TranslationFlags::AMPERE
            | TranslationFlags::MESH_SHADER
            | TranslationFlags::METAL_UNIFORM_BOUNDS
            | TranslationFlags::METAL_BUFFER_IMAGE_BIAS
            | TranslationFlags::METAL_STORAGE_BOUNDS,
    );
    let mut mesh_ctx = match TranslatorContext::create(0, &mut mesh_acc, mesh_opts) {
        Ok(c) => c,
        Err(e) => panic!("failed to decode ampere mesh shader: {e}"),
    };
    assert_eq!(mesh_ctx.stage(), ShaderStage::Compute);
    assert_eq!(mesh_ctx.size, AMPERE_HEADER_SIZE as i32 + 16);

    // NX-191..NX-193: Metal* flags propagate into ResourceManager before any binding allocation.
    let rm = mesh_ctx.create_resource_manager(&mesh_acc, false);
    assert!(rm.uniform_bounds);
    assert!(rm.buffer_image_bias);
    assert!(rm.storage_bounds);

    // NX-188 + NX-190: emit_and_lower declares MeshShaderInfo stage memories and runs fence hook.
    let mut fence_called = false;
    let mut emitter = |ctx: &mut EmitterContext<'_>, op: InstOp| {
        if op.name == InstName::Exit {
            ctx.return_void();
        }
    };
    let mut fence_hook = |_arena: &mut IrArena,
                          num_funcs: usize,
                          _hfm: &mut crate::HelperFunctionManager,
                          stage: ShaderStage,
                          _feats: FeatureFlags| {
        assert_eq!(num_funcs, 1);
        assert_eq!(stage, ShaderStage::Compute);
        fence_called = true;
    };
    let mut hooks = PipelineHooks {
        emit_inst: &mut emitter,
        run_opt_and_transforms: None,
        run_shared_memory_fence: Some(&mut fence_hook),
    };
    let translated = match mesh_ctx.emit_and_lower(&mut mesh_acc, false, &mut hooks) {
        Ok(t) => t,
        Err(e) => panic!("emit_and_lower failed: {e}"),
    };
    assert!(fence_called);
    let mesh_info = translated.resource_manager.properties.mesh.as_ref();
    assert!(mesh_info.is_some());
    assert!(mesh_info.is_some_and(|m| m.plane_memory_id >= 0 && m.primitive_memory_id >= 0));
}

#[test]
fn translator_spill_shared_memory_nx189() {
    let mut acc = TestAccessor {
        host_shared_mem_max: 32768,
        ..Default::default()
    };
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    // Main shared memory 49152 bytes (> 32768 limit) + HMMA scratch (1 subgroup = 256 words = 1024 B).
    rm.set_current_shared_memory(49152, true);
    let _scratch_id = rm.get_hmma_scratch_memory_id(1);

    let res = TranslatorContext::spill_shared_memory(&mut rm, &mut acc);
    assert!(res.is_ok());

    let spill = rm.properties.shared_spill;
    assert!(spill.is_some());
    if let Some(info) = spill {
        assert_eq!(info.memory_id, rm.shared_memory_id);
        assert_eq!(info.words, 49152 / 4);
        let expected_binding = rm.try_get_storage_buffer_binding(
            &mut acc,
            GMEM_MAP_CB_SLOT,
            SHARED_SPILL_CB_OFFSET,
            true,
        );
        assert_eq!(Some(info.binding), expected_binding);
    }
    assert_eq!(acc.recorded_spills, vec![(49152, 1024)]);
    assert!(!acc.logs.is_empty());
}

#[test]
fn translator_combine_vertex_a_and_b_wires_user_attributes_and_return() {
    let mut arena = IrArena::new();

    // Shader A: Store(Output, UserDefined, loc=2, comp=1, Const(77)); Return
    let code_a = {
        let mut ctx = EmitterContext::new_standalone(&mut arena);
        let c_loc = ctx.const_i32(2);
        let c_comp = ctx.const_i32(1);
        let c_val = ctx.const_i32(77);
        ctx.store_io_array(
            StorageKind::Output,
            IoVariable::UserDefined,
            None,
            c_loc,
            c_comp,
            c_val,
        );
        ctx.return_void();
        vec![FunctionCode {
            code: ctx.into_operations(),
        }]
    };

    // Shader B: Load(Input, UserDefined, loc=2, comp=1); Return
    let code_b = {
        let mut ctx = EmitterContext::new_standalone(&mut arena);
        let c_loc = ctx.const_i32(2);
        let c_comp = ctx.const_i32(1);
        let _loaded = ctx.load_io_array(
            StorageKind::Input,
            IoVariable::UserDefined,
            None,
            c_loc,
            c_comp,
        );
        ctx.return_void();
        vec![FunctionCode {
            code: ctx.into_operations(),
        }]
    };

    let combined = combine_functions(&mut arena, &code_a, &code_b, 0);
    assert_eq!(combined.len(), 1);
    let ops = &combined[0].code;
    // Expected: Copy(temp, 77), Branch(lbl_b), MarkLabel(lbl_b), Copy(load_dest, temp), Return
    assert_eq!(ops.len(), 5);
    assert_eq!(arena.op(ops[0]).map(|o| o.inst), Some(Instruction::COPY));
    assert_eq!(arena.op(ops[1]).map(|o| o.inst), Some(Instruction::BRANCH));
    assert_eq!(
        arena.op(ops[2]).map(|o| o.inst),
        Some(Instruction::MARK_LABEL)
    );
    assert_eq!(arena.op(ops[3]).map(|o| o.inst), Some(Instruction::COPY));
    assert_eq!(arena.op(ops[4]).map(|o| o.inst), Some(Instruction::RETURN));

    // Temp written by ops[0] is the exact source read by ops[3].
    let temp = arena.op(ops[0]).map(|o| o.dest());
    let read_src = arena.op(ops[3]).and_then(|o| o.sources.first().copied());
    assert_eq!(temp, read_src);
    // Branch target equals MarkLabel dest.
    assert_eq!(
        arena.op(ops[1]).map(|o| o.dest()),
        arena.op(ops[2]).map(|o| o.dest())
    );
}

#[test]
fn translator_generate_vertex_passthrough_for_compute_and_geometry_passthrough() {
    // Minimal Maxwell Vertex shader (0x50 SPH + schedule word + EXIT).
    let mut code = build_sph(false, 1, 0, 0, false);
    code.extend_from_slice(&0u64.to_le_bytes());
    code.extend_from_slice(&0xe300_0000_0007_000f_u64.to_le_bytes());

    let mut acc = TestAccessor {
        code,
        graphics_state: GpuGraphicsState {
            topology: InputTopology::Triangles,
            ..Default::default()
        },
        ..Default::default()
    };
    let opts = TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::NONE,
    );
    let mut ctx = match TranslatorContext::create(0, &mut acc, opts) {
        Ok(c) => c,
        Err(e) => panic!("failed to create vertex context: {e}"),
    };

    // 1) GenerateVertexPassthroughForCompute produces vb_info CB, vb_input SB, and main fn.
    let vp = ctx.generate_vertex_passthrough_for_compute_ir(&acc);
    assert_eq!(vp.functions.len(), 1);
    assert!(vp.definitions.last_in_vertex_pipeline);
    assert_eq!(vp.definitions.stage, ShaderStage::Vertex);
    assert!(!vp.resource_manager.properties.constant_buffers.is_empty());
    assert!(!vp.resource_manager.properties.storage_buffers.is_empty());

    // 2) GenerateGeometryPassthrough with layer output attribute emits 3 EmitVertex + 1 EndPrimitive.
    ctx.set_layer_output_attribute(attribute_consts::USER_ATTRIBUTE_BASE + 16);
    let gp = ctx.generate_geometry_passthrough_ir(&acc);
    assert_eq!(gp.functions.len(), 1);
    assert_eq!(gp.definitions.stage, ShaderStage::Geometry);
    assert_eq!(gp.definitions.max_output_vertices, 3);
    assert_eq!(gp.used_features, FeatureFlags::RT_LAYER);

    let main_fn = gp.arena.function(gp.functions[0]);
    assert!(main_fn.is_some());
    let mut emit_vtx = 0usize;
    let mut end_prim = 0usize;
    let mut layer_stores = 0usize;
    if let Some(f) = main_fn {
        for &bb in &f.blocks {
            for node in gp.arena.block_nodes(bb) {
                if let Some(op) = gp.arena.op(node) {
                    if op.inst == Instruction::EMIT_VERTEX {
                        emit_vtx += 1;
                    } else if op.inst == Instruction::END_PRIMITIVE {
                        end_prim += 1;
                    } else if op.inst == Instruction::STORE
                        && op.storage_kind == StorageKind::Output
                        && op
                            .sources
                            .first()
                            .and_then(|&s| gp.arena.operand(s))
                            .is_some_and(|o| o.value == IoVariable::Layer as i32)
                    {
                        layer_stores += 1;
                    }
                }
            }
        }
    }
    assert_eq!(emit_vtx, 3);
    assert_eq!(end_prim, 1);
    assert_eq!(layer_stores, 3);
}

#[test]
fn function_match_tags_fsi_get_address_unused() {
    // Helper to build a Maxwell InstOp with PT guard (bits 16..19 = 7).
    let pt = 7u64 << 16;
    let mk_op = |addr: u64, name: InstName, props: InstProps, raw: u64| {
        InstOp::new_maxwell(addr, raw, name, MaxwellEmitter::Invalid, props)
    };

    // Build FsiGetAddress writing externalRegs: [1]=R4, [2]=R6, [3]=R7, reg4=R5 (R4+1).
    let mut get_addr_fn = DecodedFunction::new(0x100);
    let blk_id = get_addr_fn.alloc_block(0x100);
    let blk = get_addr_fn.block_mut(blk_id);

    // S2R R10, SR_AFFINITY (28 << 20)
    blk.opcodes.push(mk_op(
        0x100,
        InstName::S2r,
        InstProps::RD,
        pt | 10 | (28u64 << 20),
    ));
    // S2R R11, SR_ORDERING_TICKET (15 << 20)
    blk.opcodes.push(mk_op(
        0x108,
        InstName::S2r,
        InstProps::RD,
        pt | 11 | (15u64 << 20),
    ));
    // LOP32I.AND R12, R10, 0xff (LogicOp::AND=0, imm32 at bits 20..52)
    blk.opcodes.push(mk_op(
        0x110,
        InstName::Lop32i,
        InstProps::RD | InstProps::RA,
        pt | 12 | (10u64 << 8) | (0xffu64 << 20),
    ));
    // LOP32I.AND R13, R11, 0xff
    blk.opcodes.push(mk_op(
        0x118,
        InstName::Lop32i,
        InstProps::RD | InstProps::RA,
        pt | 13 | (11u64 << 8) | (0xffu64 << 20),
    ));
    // ISCADD R14, R12, R13, 8 (imm5 at bits 39..44)
    blk.opcodes.push(mk_op(
        0x120,
        InstName::Iscadd,
        InstProps::RD | InstProps::RA | InstProps::RB,
        pt | 14 | (12u64 << 8) | (13u64 << 20) | (8u64 << 39),
    ));
    // ISCADD.CC R4, R14, c[0][404], 2 (cbuf_offset at bits 20..34, cbuf_slot at 34..39, imm5 at 39..44, write_cc bit 47)
    blk.opcodes.push(mk_op(
        0x128,
        InstName::Iscadd,
        InstProps::RD | InstProps::RA,
        pt | 4 | (14u64 << 8) | (404u64 << 20) | (2u64 << 39) | (1u64 << 47),
    ));
    // SHR.U32.W R7, R11, 16 (imm20 at 20..39, m bit 39, IB prop)
    blk.opcodes.push(mk_op(
        0x130,
        InstName::Shr,
        InstProps::RD | InstProps::RA | InstProps::IB,
        pt | 7 | (11u64 << 8) | (16u64 << 20) | (1u64 << 39),
    ));
    // LOP32I.AND R15, R11, 0xfe00
    blk.opcodes.push(mk_op(
        0x138,
        InstName::Lop32i,
        InstProps::RD | InstProps::RA,
        pt | 15 | (11u64 << 8) | (0xfe00u64 << 20),
    ));
    // IADD32I R6, R15, 0x200
    blk.opcodes.push(mk_op(
        0x140,
        InstName::Iadd32i,
        InstProps::RD | InstProps::RA,
        pt | 6 | (15u64 << 8) | (0x200u64 << 20),
    ));
    // IADD.X R5, RZ, c[0][405] (ra=255, cbuf_offset=405 at 20..34, x bit 43)
    blk.opcodes.push(mk_op(
        0x148,
        InstName::Iadd,
        InstProps::RD | InstProps::RA,
        pt | 5 | (255u64 << 8) | (405u64 << 20) | (1u64 << 43),
    ));
    // RET (ccc=T=15 at bits 0..5)
    blk.opcodes
        .push(mk_op(0x150, InstName::Ret, InstProps::NONE, pt | 15));

    get_addr_fn.set_ordered_blocks(vec![blk_id]);

    let main_fn = DecodedFunction::new(0);
    let mut program = match DecodedProgram::new(
        0,
        vec![main_fn, get_addr_fn],
        Default::default(),
        FeatureFlags::NONE,
        0,
        0,
    ) {
        Ok(p) => p,
        Err(e) => panic!("failed to construct program: {e}"),
    };

    func_match::run_pass(&mut program);
    assert_eq!(
        program
            .get_function_by_address(0x100)
            .map(|f| f.function_type),
        Some(FunctionType::Unused)
    );
}
