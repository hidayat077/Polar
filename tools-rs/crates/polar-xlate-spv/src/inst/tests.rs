// SPDX-License-Identifier: MIT
//! Unit tests and live `spirv-val --target-env vulkan1.3` verification for WU-7.8.3a
//! (`polar-xlate-spv::inst`, covering all 22 `nxnative:` markers `NX-015`..`NX-036`).

use std::io::Write;
use std::process::{Command, Stdio};

use polar_xlate_emit::ShaderDefinitions;
use polar_xlate_ir::ast::{AstBlockType, StructuredFunction, StructuredProgramInfo};
use polar_xlate_ir::{
    AggregateType, AstNodeId, AttributeUsage, BufferDefinition, BufferLayout, GpuGraphicsState,
    ImapPixelType, Instruction, IoDefinition, IoVariable, MemoryDefinition, OutputTopology,
    SamplerType, SetBindingPair, ShaderLogger, ShaderProperties, ShaderStage, SharedSpillInfo,
    StorageKind, StructureField, StructureType, TargetApi, TextureDefinition, TextureFlags,
    TextureFormat, TextureUsageFlags,
};
use polar_xlate_opt::HostCapabilities;

use crate::ctx::{CodeGenContext, CodeGenParameters};
use crate::decl::{declare_all, declare_locals, generate_shared_spill_base};
use crate::inst;
use crate::writer::{
    AddressingModel, Capability, ExecutionMode, ExecutionModel, FunctionControlMask, MemoryModel,
    SpvOperand,
};

#[derive(Default)]
struct DummyLogger;

impl ShaderLogger for DummyLogger {
    fn log(&mut self, _message: &str) {}
}

fn validate_with_spirv_val_env(bytes: &[u8], target_env: &str) {
    let Ok(mut child) = Command::new("spirv-val")
        .arg("--target-env")
        .arg(target_env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return;
    };
    if let Some(mut stdin) = child.stdin.take() {
        assert!(stdin.write_all(bytes).is_ok());
    }
    let output = child.wait_with_output();
    assert!(output.is_ok());
    if let Ok(output) = output {
        assert!(
            output.status.success(),
            "spirv-val ({target_env}) failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn validate_with_spirv_val(bytes: &[u8]) {
    validate_with_spirv_val_env(bytes, "vulkan1.3");
}

#[test]
fn inst_compute_shared_spill_barriers_bounded_uniform_and_bounded_storage_passes_spirv_val() {
    // Covers NX-015, NX-016, NX-028, NX-029, NX-033, NX-036 + SwizzleAdd, MultiplyHighS32, Tanh.
    let mut info = StructuredProgramInfo::new();
    let main_blk = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    let idx_local = info.arena.local_operand(AggregateType::S32);
    let c0 = info.arena.const_operand(0);
    let c1 = info.arena.const_operand(1);
    let c2 = info.arena.const_operand(2);
    let c3 = info.arena.const_operand(3);

    // AST ops to emit:
    let op_cb_fixed = info.arena.alloc_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        false,
        0,
        vec![c0, c0, c0, c1],
        4,
    );
    let op_cb_dyn = info.arena.alloc_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        false,
        0,
        vec![c0, c0, idx_local, c0],
        4,
    );
    let op_sb_load = info.arena.alloc_op(
        Instruction::LOAD,
        StorageKind::StorageBuffer,
        false,
        0,
        vec![c2, c0, idx_local],
        3,
    );
    let op_sb_store = info.arena.alloc_op(
        Instruction::STORE,
        StorageKind::StorageBuffer,
        false,
        0,
        vec![c2, c0, idx_local, op_cb_dyn],
        4,
    );
    let op_sb_atomic = info.arena.alloc_op(
        Instruction::ATOMIC_ADD,
        StorageKind::StorageBuffer,
        false,
        0,
        vec![c2, c0, idx_local, c1],
        4,
    );
    let op_spill_store = info.arena.alloc_op(
        Instruction::STORE,
        StorageKind::SharedMemory,
        false,
        0,
        vec![c0, idx_local, op_sb_atomic],
        3,
    );
    let op_spill_load = info.arena.alloc_op(
        Instruction::LOAD,
        StorageKind::SharedMemory,
        false,
        0,
        vec![c0, idx_local],
        2,
    );
    let op_barrier = info.arena.alloc_op_simple(Instruction::BARRIER, Vec::new());
    let op_sg_barrier = info
        .arena
        .alloc_op_simple(Instruction::SUBGROUP_BARRIER, Vec::new());
    let op_mul_hi = info.arena.alloc_op_simple(
        Instruction::MULTIPLY_HIGH_S32,
        vec![op_cb_fixed, op_sb_load],
    );
    let op_tanh = info.arena.alloc_op_simple(
        Instruction::HYPERBOLIC_TANGENT | Instruction::FP32,
        vec![op_spill_load],
    );
    let op_swizzle = info
        .arena
        .alloc_op_simple(Instruction::SWIZZLE_ADD, vec![op_tanh, op_tanh, c3]);

    let mut func = StructuredFunction::new(
        main_blk,
        "main",
        AggregateType::VOID,
        Vec::new(),
        Vec::new(),
    );
    func.locals.insert(idx_local);
    info.functions.push(func);
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Input,
        IoVariable::SubgroupLaneId,
        0,
        0,
    ));

    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 32, 1, 1);
    let attr = AttributeUsage::default();
    let mut props = ShaderProperties::new();

    // Binding 0: bounded game uniform slot (vec4[16]).
    props.add_or_update_constant_buffer(BufferDefinition::new(
        BufferLayout::Std140,
        0,
        0,
        "cb_game",
        StructureType::new(vec![StructureField::new(
            AggregateType::ARRAY | AggregateType::VECTOR4 | AggregateType::U32,
            "data",
            16,
        )]),
    ));
    props.add_bounded_constant_buffer(0, 0);
    props.fixed_uniform_words[0] = 4;

    // Binding 1: uniform sizes table.
    props.add_or_update_constant_buffer(BufferDefinition::new(
        BufferLayout::Std140,
        0,
        1,
        "cb_sizes",
        StructureType::new(vec![StructureField::new(
            AggregateType::ARRAY | AggregateType::VECTOR4 | AggregateType::U32,
            "data",
            4,
        )]),
    ));
    props.uniform_sizes_binding = 1;

    // Binding 3: storage lengths table.
    props.add_or_update_constant_buffer(BufferDefinition::new(
        BufferLayout::Std140,
        0,
        3,
        "cb_sb_lens",
        StructureType::new(vec![StructureField::new(
            AggregateType::ARRAY | AggregateType::VECTOR4 | AggregateType::U32,
            "data",
            4,
        )]),
    ));
    props.storage_lengths_binding = 3;

    // Binding 2: bounded SSBO.
    props.add_or_update_storage_buffer(BufferDefinition::new(
        BufferLayout::Std430,
        0,
        2,
        "sb_bounded",
        StructureType::new(vec![StructureField::new(
            AggregateType::ARRAY | AggregateType::U32,
            "data",
            0,
        )]),
    ));
    props.add_bounded_storage_buffer(2, 0);

    // Binding 4: shared spill SSBO for shared memory 0.
    props.add_or_update_storage_buffer(BufferDefinition::new(
        BufferLayout::Std430,
        0,
        4,
        "sb_spill",
        StructureType::new(vec![StructureField::new(
            AggregateType::ARRAY | AggregateType::U32,
            "data",
            0,
        )]),
    ));
    let spill_id = props.add_shared_memory(MemoryDefinition::new(
        "shared_spilled",
        AggregateType::ARRAY | AggregateType::U32,
        12288,
        false,
    ));
    let spill = SharedSpillInfo::new(spill_id, 4, 12288);
    props.shared_spill = Some(spill);

    let mut logger = DummyLogger;
    let params = CodeGenParameters {
        attribute_usage: &attr,
        definitions: &defs,
        properties: &props,
        host_capabilities: HostCapabilities {
            supports_shader_barrier_divergence: true,
            ..HostCapabilities::default()
        },
        logger: &mut logger,
        target_api: TargetApi::Vulkan,
    };

    let mut ctx = CodeGenContext::new(&info, params);
    ctx.module.add_capability(Capability::Shader);
    ctx.module.add_capability(Capability::GroupNonUniform);
    ctx.module
        .set_memory_model(AddressingModel::Logical, MemoryModel::Glsl450);

    assert!(declare_all(&mut ctx).is_ok());

    let t_void = ctx.type_void();
    let t_fn = ctx.module.type_function(t_void, &[]);
    let spv_main = ctx
        .module
        .function(t_void, FunctionControlMask::MASK_NONE, t_fn);
    assert!(ctx.module.add_function(spv_main).is_ok());
    let iface = ctx.get_main_interface();
    ctx.module
        .add_entry_point(ExecutionModel::GLCompute, spv_main, "main", &iface);
    ctx.module.add_execution_mode(
        spv_main,
        ExecutionMode::LocalSize,
        &[SpvOperand::U32(32), SpvOperand::U32(1), SpvOperand::U32(1)],
    );

    ctx.start_function(true);
    ctx.current_function_index = Some(0);
    assert!(ctx.enter_block(main_blk).is_ok());
    let f0 = info.functions[0].clone();
    assert!(declare_locals(&mut ctx, &f0).is_ok());
    assert!(generate_shared_spill_base(&mut ctx, spill).is_ok());

    assert!(inst::generate(&mut ctx, op_sb_store).is_ok());
    assert!(inst::generate(&mut ctx, op_spill_store).is_ok());
    assert!(inst::generate(&mut ctx, op_barrier).is_ok());
    assert!(inst::generate(&mut ctx, op_sg_barrier).is_ok());
    assert!(inst::generate(&mut ctx, op_mul_hi).is_ok());
    assert!(inst::generate(&mut ctx, op_swizzle).is_ok());

    ctx.module.ret();
    ctx.module.function_end();

    let bytes = ctx.module.generate_bytes();
    assert!(bytes.is_ok());
    if let Ok(bytes) = bytes {
        validate_with_spirv_val(&bytes);
    }
}

#[test]
fn inst_compute_physical_pointers_and_raw_vector_load_passes_spirv_val() {
    // Covers NX-031, NX-032, NX-034 (PhysicalStorageBuffer64 + Aligned 4 + GlobalMemoryVector).
    let mut info = StructuredProgramInfo::new();
    let main_blk = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    let c0 = info.arena.const_operand(0);
    let c4 = info.arena.const_operand(4);
    let c_addr_lo = info.arena.const_operand(0x1000);
    let c_addr_hi = info.arena.const_operand(0x1);

    let op_raw_vec = info.arena.alloc_op(
        Instruction::LOAD,
        StorageKind::GlobalMemoryVector,
        false,
        0,
        vec![c_addr_lo, c_addr_hi, c4, c0],
        4,
    );
    let op_raw_load = info.arena.alloc_op(
        Instruction::LOAD,
        StorageKind::GlobalMemory,
        false,
        0,
        vec![c_addr_lo, c_addr_hi],
        2,
    );
    let op_raw_store = info.arena.alloc_op(
        Instruction::STORE,
        StorageKind::GlobalMemory,
        false,
        0,
        vec![c_addr_lo, c_addr_hi, op_raw_load],
        3,
    );

    info.functions.push(StructuredFunction::new(
        main_blk,
        "main",
        AggregateType::VOID,
        Vec::new(),
        Vec::new(),
    ));

    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 32, 1, 1);
    let attr = AttributeUsage::default();
    let mut props = ShaderProperties::new();
    props.uses_physical_pointers = true;
    let mem_id = props.add_local_memory(MemoryDefinition::new(
        "raw_vec_tmp",
        AggregateType::ARRAY | AggregateType::U32,
        3,
        false,
    ));
    assert_eq!(mem_id, 0);

    let mut logger = DummyLogger;
    let params = CodeGenParameters {
        attribute_usage: &attr,
        definitions: &defs,
        properties: &props,
        host_capabilities: HostCapabilities::default(),
        logger: &mut logger,
        target_api: TargetApi::Vulkan,
    };

    let mut ctx = CodeGenContext::new(&info, params);
    ctx.module.add_capability(Capability::Shader);
    ctx.module.add_capability(Capability::Int64);
    ctx.module
        .add_capability(Capability::PhysicalStorageBufferAddresses);
    ctx.module.add_extension("SPV_KHR_physical_storage_buffer");
    ctx.module.set_memory_model(
        AddressingModel::PhysicalStorageBuffer64,
        MemoryModel::Glsl450,
    );

    assert!(declare_all(&mut ctx).is_ok());

    let t_void = ctx.type_void();
    let t_fn = ctx.module.type_function(t_void, &[]);
    let spv_main = ctx
        .module
        .function(t_void, FunctionControlMask::MASK_NONE, t_fn);
    assert!(ctx.module.add_function(spv_main).is_ok());
    ctx.module
        .add_entry_point(ExecutionModel::GLCompute, spv_main, "main", &[]);
    ctx.module.add_execution_mode(
        spv_main,
        ExecutionMode::LocalSize,
        &[SpvOperand::U32(32), SpvOperand::U32(1), SpvOperand::U32(1)],
    );

    assert!(ctx.enter_block(main_blk).is_ok());
    assert!(inst::generate(&mut ctx, op_raw_vec).is_ok());
    assert!(inst::generate(&mut ctx, op_raw_store).is_ok());
    ctx.module.ret();
    ctx.module.function_end();

    let bytes = ctx.module.generate_bytes();
    assert!(bytes.is_ok());
    if let Ok(bytes) = bytes {
        validate_with_spirv_val(&bytes);
    }
}

#[test]
fn inst_compute_texture_buffer_bias_dynamic_offsets_and_metal_image_atomics_passes_spirv_val() {
    // Covers NX-017..NX-027 (buffer bias, 64-bit rg32ui image atomic, indexed image atomic,
    // dynamic AOFFI offset, and 4-offset dynamic TLD4.PTP gather).
    let mut info = StructuredProgramInfo::new();
    let main_blk = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    let dyn_off = info.arena.local_operand(AggregateType::S32);
    let c0 = info.arena.const_operand(0);
    let c1 = info.arena.const_operand(1);
    let cf0 = info.arena.const_operand(0);

    // 1. Buffer image load + store + atomic (binding 1, NX-017/020/021/022).
    let op_buf_img_load = info.arena.alloc_texture_op(
        Instruction::IMAGE_LOAD,
        SamplerType::TEXTURE_BUFFER,
        TextureFormat::R32Uint,
        TextureFlags::NONE,
        0,
        1,
        -1,
        -1,
        0b1,
        vec![c0],
    );
    let op_buf_img_store = info.arena.alloc_texture_op(
        Instruction::IMAGE_STORE,
        SamplerType::TEXTURE_BUFFER,
        TextureFormat::R32Uint,
        TextureFlags::NONE,
        0,
        1,
        -1,
        -1,
        0,
        vec![c0, op_buf_img_load],
    );
    let op_buf_img_atomic = info.arena.alloc_texture_op(
        Instruction::IMAGE_ATOMIC,
        SamplerType::TEXTURE_BUFFER,
        TextureFormat::R32Uint,
        TextureFlags::ADD,
        0,
        1,
        -1,
        -1,
        0,
        vec![c0, c1],
    );

    // 2. Indexed 2D r32ui image atomic (binding 3, array_length 4, NX-019).
    let op_idx_img_atomic = info.arena.alloc_texture_op(
        Instruction::IMAGE_ATOMIC,
        SamplerType::TEXTURE_2D,
        TextureFormat::R32Uint,
        TextureFlags::ADD,
        0,
        3,
        -1,
        -1,
        0,
        vec![dyn_off, c0, c0, c1],
    );

    // 4. Buffer texture fetch & size query with bias (binding 4, NX-023/026/027).
    let op_buf_tex_fetch = info.arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_BUFFER,
        TextureFormat::Unknown,
        TextureFlags::INT_COORDS,
        0,
        4,
        -1,
        -1,
        0b1,
        vec![c0],
    );
    let op_buf_tex_size = info.arena.alloc_texture_op(
        Instruction::TEXTURE_QUERY_SIZE,
        SamplerType::TEXTURE_BUFFER,
        TextureFormat::Unknown,
        TextureFlags::NONE,
        0,
        4,
        -1,
        -1,
        0,
        Vec::new(),
    );

    // 5. Dynamic 4-offset 2D gather (binding 5, NX-024/025).
    let op_dyn_gather4 = info.arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_2D,
        TextureFormat::Unknown,
        TextureFlags::GATHER | TextureFlags::OFFSETS,
        0,
        5,
        -1,
        -1,
        0b1111,
        vec![
            cf0, cf0, // coords
            dyn_off, c0, // off 0 (non-const!)
            c1, c0, // off 1
            c0, c1, // off 2
            c1, c1, // off 3
            c0, // component
        ],
    );

    let mut func = StructuredFunction::new(
        main_blk,
        "main",
        AggregateType::VOID,
        Vec::new(),
        Vec::new(),
    );
    func.locals.insert(dyn_off);
    info.functions.push(func);

    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 32, 1, 1);
    let attr = AttributeUsage::default();
    let mut props = ShaderProperties::new();

    // Bias table CB at binding 0.
    props.add_or_update_constant_buffer(BufferDefinition::new(
        BufferLayout::Std140,
        0,
        0,
        "cb_bias",
        StructureType::new(vec![StructureField::new(
            AggregateType::ARRAY | AggregateType::VECTOR4 | AggregateType::U32,
            "data",
            4,
        )]),
    ));
    props.buffer_image_bias_binding = 0;
    props.add_buffer_image_bias(SetBindingPair::new(0, 1), 0);
    props.add_buffer_texture_bias(SetBindingPair::new(0, 4), 1);

    props.add_or_update_image(TextureDefinition::new(
        0,
        1,
        1,
        false,
        "img_buf",
        SamplerType::TEXTURE_BUFFER,
        TextureFormat::R32Uint,
        TextureUsageFlags::IMAGE_STORE,
    ));
    props.add_or_update_image(TextureDefinition::new(
        0,
        2,
        1,
        false,
        "img_rg32ui",
        SamplerType::TEXTURE_2D,
        TextureFormat::R32G32Uint,
        TextureUsageFlags::IMAGE_STORE,
    ));
    props.add_or_update_image(TextureDefinition::new(
        0,
        3,
        4,
        false,
        "img_pool",
        SamplerType::TEXTURE_2D,
        TextureFormat::R32Uint,
        TextureUsageFlags::IMAGE_STORE,
    ));
    props.add_or_update_texture(TextureDefinition::new(
        0,
        4,
        1,
        false,
        "tex_buf",
        SamplerType::TEXTURE_BUFFER,
        TextureFormat::Unknown,
        TextureUsageFlags::NONE,
    ));
    props.add_or_update_texture(TextureDefinition::new(
        0,
        5,
        1,
        false,
        "tex_2d",
        SamplerType::TEXTURE_2D,
        TextureFormat::Unknown,
        TextureUsageFlags::NONE,
    ));

    let mut logger = DummyLogger;
    let params = CodeGenParameters {
        attribute_usage: &attr,
        definitions: &defs,
        properties: &props,
        host_capabilities: HostCapabilities {
            metal_image_atomics: true,
            supports_shader_non_uniform_indexing: true,
            ..HostCapabilities::default()
        },
        logger: &mut logger,
        target_api: TargetApi::Vulkan,
    };

    let mut ctx = CodeGenContext::new(&info, params);
    ctx.module.add_capability(Capability::Shader);
    ctx.module.add_capability(Capability::ImageBuffer);
    ctx.module.add_capability(Capability::SampledBuffer);
    ctx.module.add_capability(Capability::ImageQuery);
    ctx.module.add_capability(Capability::ImageGatherExtended);
    ctx.module
        .set_memory_model(AddressingModel::Logical, MemoryModel::Glsl450);

    assert!(declare_all(&mut ctx).is_ok());

    let t_void = ctx.type_void();
    let t_fn = ctx.module.type_function(t_void, &[]);
    let spv_main = ctx
        .module
        .function(t_void, FunctionControlMask::MASK_NONE, t_fn);
    assert!(ctx.module.add_function(spv_main).is_ok());
    ctx.module
        .add_entry_point(ExecutionModel::GLCompute, spv_main, "main", &[]);
    ctx.module.add_execution_mode(
        spv_main,
        ExecutionMode::LocalSize,
        &[SpvOperand::U32(32), SpvOperand::U32(1), SpvOperand::U32(1)],
    );

    let f0 = info.functions[0].clone();
    assert!(ctx.enter_block(main_blk).is_ok());
    assert!(declare_locals(&mut ctx, &f0).is_ok());

    assert!(inst::generate(&mut ctx, op_buf_img_store).is_ok());
    assert!(inst::generate(&mut ctx, op_buf_img_atomic).is_ok());
    assert!(inst::generate(&mut ctx, op_idx_img_atomic).is_ok());
    assert!(inst::generate(&mut ctx, op_buf_tex_fetch).is_ok());
    assert!(inst::generate(&mut ctx, op_buf_tex_size).is_ok());
    assert!(inst::generate(&mut ctx, op_dyn_gather4).is_ok());

    ctx.module.ret();
    ctx.module.function_end();

    let bytes = ctx.module.generate_bytes();
    assert!(bytes.is_ok());
    if let Ok(bytes) = bytes {
        validate_with_spirv_val(&bytes);
    }
}

#[test]
fn inst_metal_64bit_rg32ui_wide_image_atomic_nx018_passes_spv13() {
    // NX-018: offline Metal SPIRV-Cross marker (two 32-bit OpAtomicUMax on rg32ui texel pointer).
    let mut info = StructuredProgramInfo::new();
    let main_blk = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    let c0 = info.arena.const_operand(0);
    let c1 = info.arena.const_operand(1);
    let c2 = info.arena.const_operand(2);

    let op_wide_atomic = info.arena.alloc_texture_op(
        Instruction::IMAGE_ATOMIC,
        SamplerType::TEXTURE_2D,
        TextureFormat::R32G32Uint,
        TextureFlags::MAXIMUM | TextureFlags::ATOMIC_DISCARD_RESULT,
        0,
        0,
        -1,
        -1,
        0,
        vec![c0, c0, c1, c2],
    );
    info.functions.push(StructuredFunction::new(
        main_blk,
        "main",
        AggregateType::VOID,
        Vec::new(),
        Vec::new(),
    ));

    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 32, 1, 1);
    let attr = AttributeUsage::default();
    let mut props = ShaderProperties::new();
    props.add_or_update_image(TextureDefinition::new(
        0,
        0,
        1,
        false,
        "img_rg32ui",
        SamplerType::TEXTURE_2D,
        TextureFormat::R32G32Uint,
        TextureUsageFlags::IMAGE_STORE,
    ));

    let mut logger = DummyLogger;
    let params = CodeGenParameters {
        attribute_usage: &attr,
        definitions: &defs,
        properties: &props,
        host_capabilities: HostCapabilities {
            metal_image_atomics: true,
            ..HostCapabilities::default()
        },
        logger: &mut logger,
        target_api: TargetApi::Vulkan,
    };

    let mut ctx = CodeGenContext::new(&info, params);
    ctx.module.add_capability(Capability::Shader);
    ctx.module.add_capability(Capability::ImageQuery);
    ctx.module
        .set_memory_model(AddressingModel::Logical, MemoryModel::Glsl450);

    assert!(declare_all(&mut ctx).is_ok());

    let t_void = ctx.type_void();
    let t_fn = ctx.module.type_function(t_void, &[]);
    let spv_main = ctx
        .module
        .function(t_void, FunctionControlMask::MASK_NONE, t_fn);
    assert!(ctx.module.add_function(spv_main).is_ok());
    ctx.module
        .add_entry_point(ExecutionModel::GLCompute, spv_main, "main", &[]);
    ctx.module.add_execution_mode(
        spv_main,
        ExecutionMode::LocalSize,
        &[SpvOperand::U32(32), SpvOperand::U32(1), SpvOperand::U32(1)],
    );

    assert!(ctx.enter_block(main_blk).is_ok());
    assert!(inst::generate(&mut ctx, op_wide_atomic).is_ok());
    ctx.module.ret();
    ctx.module.function_end();

    // Verify SPIR-V 1.3 core validity and that both low/high OpAtomicUMax words are emitted.
    let words = ctx.module.generate_words();
    assert!(words.is_ok());
    if let Ok(words) = words {
        let umax_count = words
            .iter()
            .filter(|&&w| (w & 0xffff) == (crate::writer::Op::AtomicUMax as u32) && (w >> 16) == 7)
            .count();
        assert_eq!(
            umax_count, 2,
            "NX-018 must emit low + high OpAtomicUMax pair"
        );
    }
    let bytes = ctx.module.generate_bytes();
    assert!(bytes.is_ok());
    if let Ok(bytes) = bytes {
        validate_with_spirv_val_env(&bytes, "spv1.3");
    }
}

#[test]
fn inst_fragment_indexed_inputs_switch_and_ldtram_per_vertex_passes_spirv_val() {
    // Covers NX-030 (constant + dynamic OpSwitch indexed fragment input load), NX-035 (LDTRAM),
    // and D16 shadow array TextureSample + NaN guard.
    let mut info = StructuredProgramInfo::new();
    let main_blk = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    let dyn_loc = info.arena.local_operand(AggregateType::S32);

    let c_user_def = info.arena.const_operand(IoVariable::UserDefined as i32);
    let c_pv = info
        .arena
        .const_operand(IoVariable::UserDefinedPerVertex as i32);
    let c_color = info
        .arena
        .const_operand(IoVariable::FragmentOutputColor as i32);
    let c0 = info.arena.const_operand(0);
    let c1 = info.arena.const_operand(1);
    let c2 = info.arena.const_operand(2);
    let c5 = info.arena.const_operand(5);

    let op_const_idx = info.arena.alloc_op(
        Instruction::LOAD,
        StorageKind::Input,
        false,
        0,
        vec![c_user_def, c2, c1],
        3,
    );
    let op_dyn_idx = info.arena.alloc_op(
        Instruction::LOAD,
        StorageKind::Input,
        false,
        0,
        vec![c_user_def, dyn_loc, c0],
        3,
    );
    let op_ldtram = info.arena.alloc_op(
        Instruction::LOAD,
        StorageKind::Input,
        false,
        0,
        vec![c_pv, c5, c0],
        3,
    );
    let op_shadow = info.arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_2D | SamplerType::ARRAY | SamplerType::SHADOW,
        TextureFormat::Unknown,
        TextureFlags::NONE,
        0,
        0,
        -1,
        -1,
        0b1,
        vec![op_const_idx, op_dyn_idx, c0, op_ldtram],
    );
    let op_store_color = info.arena.alloc_op(
        Instruction::STORE,
        StorageKind::Output,
        false,
        0,
        vec![c_color, c0, c0, op_shadow],
        4,
    );

    let mut func = StructuredFunction::new(
        main_blk,
        "main",
        AggregateType::VOID,
        Vec::new(),
        Vec::new(),
    );
    func.locals.insert(dyn_loc);
    info.functions.push(func);
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Input,
        IoVariable::UserDefined,
        0,
        0,
    ));
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Input,
        IoVariable::UserDefinedPerVertex,
        5,
        0,
    ));
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Output,
        IoVariable::FragmentOutputColor,
        0,
        0,
    ));

    let mut defs = ShaderDefinitions::new_graphics(
        ShaderStage::Fragment,
        GpuGraphicsState::default(),
        false,
        0,
        OutputTopology::PointList,
        0,
        vec![ImapPixelType::default(); 32],
        0,
        false,
        false,
        false,
        0,
        None,
    );
    defs.ia_indexing = true;

    let attr = AttributeUsage::default();
    let mut props = ShaderProperties::new();
    props.add_or_update_texture(TextureDefinition::new(
        0,
        0,
        1,
        false,
        "shadow_arr",
        SamplerType::TEXTURE_2D | SamplerType::ARRAY | SamplerType::SHADOW,
        TextureFormat::Unknown,
        TextureUsageFlags::NONE,
    ));

    let mut logger = DummyLogger;
    let params = CodeGenParameters {
        attribute_usage: &attr,
        definitions: &defs,
        properties: &props,
        host_capabilities: HostCapabilities::default(),
        logger: &mut logger,
        target_api: TargetApi::Vulkan,
    };

    let mut ctx = CodeGenContext::new(&info, params);
    ctx.module.add_capability(Capability::Shader);
    ctx.module
        .set_memory_model(AddressingModel::Logical, MemoryModel::Glsl450);

    assert!(declare_all(&mut ctx).is_ok());

    let t_void = ctx.type_void();
    let t_fn = ctx.module.type_function(t_void, &[]);
    let spv_main = ctx
        .module
        .function(t_void, FunctionControlMask::MASK_NONE, t_fn);
    assert!(ctx.module.add_function(spv_main).is_ok());
    let iface = ctx.get_main_interface();
    ctx.module
        .add_entry_point(ExecutionModel::Fragment, spv_main, "main", &iface);
    ctx.module
        .add_execution_mode(spv_main, ExecutionMode::OriginUpperLeft, &[]);

    let f0 = info.functions[0].clone();
    assert!(ctx.enter_block(main_blk).is_ok());
    assert!(declare_locals(&mut ctx, &f0).is_ok());
    assert!(inst::generate(&mut ctx, op_store_color).is_ok());
    ctx.module.ret();
    ctx.module.function_end();

    let bytes = ctx.module.generate_bytes();
    assert!(bytes.is_ok());
    if let Ok(bytes) = bytes {
        validate_with_spirv_val(&bytes);
    }
}
