// SPDX-License-Identifier: MIT
//! Unit tests and `spirv-val` verification for WU-7.8.2 (`ctx`, `decl`, `io_map`).
//! Covers all 12 `nxnative:` markers `NX-003`..`NX-014`.

use std::io::Write;
use std::process::{Command, Stdio};

use polar_xlate_emit::ShaderDefinitions;
use polar_xlate_ir::ast::{AstBlockType, StructuredFunction, StructuredProgramInfo};
use polar_xlate_ir::{
    AggregateType, AstNodeId, AttributeUsage, BufferDefinition, BufferLayout, GpuGraphicsState,
    ImapPixelType, IoDefinition, IoVariable, MemoryDefinition, PixelImap, SamplerType,
    ShaderLogger, ShaderProperties, ShaderStage, SharedSpillInfo, StorageKind, StructureField,
    StructureType, TargetApi, TextureDefinition, TextureFormat, TextureUsageFlags,
};
use polar_xlate_opt::HostCapabilities;

use crate::ctx::{CodeGenContext, CodeGenParameters, SamplerDeclaration, SpirvDelegates};
use crate::decl::{declare_all, declare_locals, declare_parameters, generate_shared_spill_base};
use crate::io_map;
use crate::writer::{
    AddressingModel, BuiltIn, Capability, ExecutionMode, ExecutionModel, FunctionControlMask,
    MemoryModel, SpvOperand,
};

#[derive(Default)]
struct CaptureLogger {
    messages: Vec<String>,
}

impl ShaderLogger for CaptureLogger {
    fn log(&mut self, message: &str) {
        self.messages.push(message.to_owned());
    }
}

fn validate_with_spirv_val(bytes: &[u8]) {
    let Ok(mut child) = Command::new("spirv-val")
        .arg("--target-env")
        .arg("vulkan1.3")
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
            "spirv-val failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn io_map_and_stage_conversion_and_delegates_parity() {
    assert_eq!(
        io_map::stage_to_execution_model(ShaderStage::Fragment),
        ExecutionModel::Fragment
    );
    assert_eq!(
        io_map::stage_to_execution_model(ShaderStage::Compute),
        ExecutionModel::GLCompute
    );
    assert_eq!(
        io_map::get_spirv_built_in(IoVariable::BaryCoord),
        Some((
            BuiltIn::BaryCoordKHR,
            AggregateType::VECTOR3 | AggregateType::FP32
        ))
    );
    assert_eq!(
        io_map::get_spirv_built_in(IoVariable::SampleMaskIn),
        Some((
            BuiltIn::SampleMask,
            AggregateType::ARRAY | AggregateType::S32
        ))
    );
    assert_eq!(
        io_map::get_spirv_built_in_array_length(IoVariable::ClipDistance),
        8
    );
    assert_eq!(
        io_map::get_per_vertex_struct_field_index(IoVariable::Position),
        Ok(0)
    );
    assert!(io_map::is_per_vertex(
        IoVariable::Position,
        ShaderStage::Geometry,
        false
    ));
    assert!(!io_map::is_per_vertex(
        IoVariable::Position,
        ShaderStage::Geometry,
        true
    ));

    // Verify SpirvDelegates static dispatch table builds valid instructions.
    let mut m = crate::writer::ModuleBuilder::new(crate::writer::SPV_VERSION_1_3);
    let t_f32 = m.type_float(32);
    let c1 = m.constant_f32(t_f32, 1.5);
    let _tanh = (SpirvDelegates::INSTANCE.glsl_tanh)(&mut m, t_f32, c1);
    let _add = (SpirvDelegates::INSTANCE.f_add)(&mut m, t_f32, c1, c1);
    assert!(m.bound() >= 5);
}

#[test]
fn decl_compute_shared_spill_separate_memory_array_and_rg32ui_image_passes_spirv_val() {
    // Exercises NX-004, NX-006, NX-007, NX-008, NX-009, NX-010, and validates with spirv-val!
    let mut info = StructuredProgramInfo::new();
    let main_blk = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    let local_tmp = info.arena.local_operand(AggregateType::U32);
    let mut main_fn = StructuredFunction::new(
        main_blk,
        "main",
        AggregateType::VOID,
        Vec::new(),
        Vec::new(),
    );
    main_fn.locals.insert(local_tmp);
    info.functions.push(main_fn);

    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 32, 1, 1);
    let attr = AttributeUsage::default();
    let mut props = ShaderProperties::new();

    // 1. Constant buffer with u32[8] (Std140 -> ArrayStride 16) — tests NX-009 isolation!
    props.add_or_update_constant_buffer(BufferDefinition::new(
        BufferLayout::Std140,
        0,
        0,
        "support_buffer",
        StructureType::new(vec![StructureField::new(
            AggregateType::ARRAY | AggregateType::U32,
            "data",
            8,
        )]),
    ));

    // 2. Storage buffer for shared memory spill (binding 1, runtime u32[]).
    props.add_or_update_storage_buffer(BufferDefinition::new(
        BufferLayout::Std430,
        0,
        1,
        "spill_ssbo",
        StructureType::new(vec![StructureField::new(
            AggregateType::ARRAY | AggregateType::U32,
            "data",
            0,
        )]),
    ));

    // 3. Private memory u32[8] (same length as support_buffer -> must NOT inherit ArrayStride 16! NX-009)
    //    with zero_init = true.
    let priv_id = props.add_local_memory(MemoryDefinition::new(
        "local_mem",
        AggregateType::ARRAY | AggregateType::U32,
        8,
        true,
    ));
    assert_eq!(priv_id, 0);

    // 4. Shared memory 0 (spilled -> skipped by NX-008) and Shared memory 1 (kept in Workgroup).
    let spilled_id = props.add_shared_memory(MemoryDefinition::new(
        "shared_spilled",
        AggregateType::ARRAY | AggregateType::U32,
        12288,
        false,
    ));
    let kept_wg_id = props.add_shared_memory(MemoryDefinition::new(
        "shared_small",
        AggregateType::ARRAY | AggregateType::U32,
        8,
        false,
    ));
    props.shared_spill = Some(SharedSpillInfo::new(spilled_id, 1, 12288));

    // 5. Sampler array of length 16 (shader-indexed <= 256) and rg32ui storage image (NX-010).
    props.add_or_update_texture(TextureDefinition::new(
        0,
        2,
        16,
        false,
        "tex_arr",
        SamplerType::TEXTURE_2D,
        TextureFormat::Unknown,
        TextureUsageFlags::NONE,
    ));
    props.add_or_update_image(TextureDefinition::new(
        0,
        3,
        1,
        false,
        "img_rg32ui",
        SamplerType::TEXTURE_2D,
        TextureFormat::R32G32Uint,
        TextureUsageFlags::IMAGE_COHERENT,
    ));

    let mut logger = CaptureLogger::default();
    let host_caps = HostCapabilities {
        metal_image_atomics: true,
        ..HostCapabilities::default()
    };
    let params = CodeGenParameters {
        attribute_usage: &attr,
        definitions: &defs,
        properties: &props,
        host_capabilities: host_caps,
        logger: &mut logger,
        target_api: TargetApi::Vulkan,
    };

    let mut ctx = CodeGenContext::new(&info, params);
    ctx.module.add_capability(Capability::Shader);
    ctx.module
        .set_memory_model(AddressingModel::Logical, MemoryModel::Glsl450);

    assert!(declare_all(&mut ctx).is_ok());

    // NX-008: spilled shared memory was skipped; non-spilled shared memory was declared.
    assert!(!ctx.shared_memories.contains_key(&spilled_id));
    assert!(ctx.shared_memories.contains_key(&kept_wg_id));
    assert!(ctx.local_memories.contains_key(&priv_id));

    // NX-004 / NX-006: shared_spill_base + NumWorkgroups extra interface + WorkgroupId input.
    assert!(ctx.shared_spill_base.is_some());
    assert_eq!(ctx.extra_interface.len(), 1);
    assert!(ctx.inputs.contains_key(&IoDefinition::new(
        StorageKind::Input,
        IoVariable::CtaId,
        0,
        0
    )));

    // SamplerDeclaration shader-indexed flag check.
    let tex_decl = ctx
        .samplers
        .get(&polar_xlate_ir::SetBindingPair::new(0, 2))
        .copied();
    assert!(
        tex_decl.is_some_and(|d| d.is_indexed && d.is_shader_indexed && d.is_indexed == (16 != 1))
    );
    assert_eq!(SamplerDeclaration::SHADER_INDEXED_MAX_LENGTH, 256);

    // Emit valid `main` invoking NX-007 `generate_shared_spill_base`, then validate with spirv-val!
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
    let func_clone = info.functions[0].clone();
    assert!(declare_parameters(&mut ctx, &func_clone).is_ok());
    let entry = ctx.module.new_label();
    assert!(ctx.module.add_label(entry).is_ok());
    assert!(declare_locals(&mut ctx, &func_clone).is_ok());
    assert!(
        generate_shared_spill_base(&mut ctx, SharedSpillInfo::new(spilled_id, 1, 12288)).is_ok()
    );
    ctx.module.ret();
    ctx.module.function_end();

    let bytes = ctx.module.generate_bytes();
    assert!(bytes.is_ok());
    if let Ok(bytes) = bytes {
        validate_with_spirv_val(&bytes);
    }
}

#[test]
fn decl_fragment_indexed_inputs_and_per_vertex_ldtram_passes_spirv_val() {
    // Exercises NX-003, NX-005, NX-011, NX-012, NX-013, NX-014 + mixed interpolation log warning!
    let mut info = StructuredProgramInfo::new();
    let main_blk = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    info.functions.push(StructuredFunction::new(
        main_blk,
        "main",
        AggregateType::VOID,
        Vec::new(),
        Vec::new(),
    ));
    // Indexed fragment input triggers declare_split_indexed_fragment_inputs (NX-014).
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Input,
        IoVariable::UserDefined,
        0,
        0,
    ));
    // LDTRAM per-vertex input at loc=5 -> location 64+5=69, name dm_pv1_2, Flat (NX-005/011/012/013).
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Input,
        IoVariable::UserDefinedPerVertex,
        5,
        0,
    ));
    // Fragment color output at location 0.
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Output,
        IoVariable::FragmentOutputColor,
        0,
        0,
    ));

    let mut imap_types = vec![ImapPixelType::default(); 32];
    imap_types[0] = ImapPixelType::new(
        PixelImap::Constant,
        PixelImap::Perspective,
        PixelImap::Unused,
        PixelImap::Unused,
    );
    imap_types[1] = ImapPixelType::new(
        PixelImap::ScreenLinear,
        PixelImap::ScreenLinear,
        PixelImap::ScreenLinear,
        PixelImap::ScreenLinear,
    );

    let mut defs = ShaderDefinitions::new_graphics(
        ShaderStage::Fragment,
        GpuGraphicsState::default(),
        false,
        0,
        polar_xlate_ir::OutputTopology::PointList,
        0,
        imap_types,
        0,
        false,
        false,
        false,
        0,
        None,
    );
    defs.ia_indexing = true;

    let attr = AttributeUsage::default();
    let props = ShaderProperties::new();
    let mut logger = CaptureLogger::default();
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

    // NX-003 / NX-014: 16 individually declared Input vec4 variables.
    assert_eq!(ctx.indexed_fragment_inputs.len(), 16);
    assert_eq!(ctx.indexed_fragment_input_scalar_type, AggregateType::FP32);

    // NX-005 / NX-011 / NX-012 / NX-013: LDTRAM input registered in ctx.inputs.
    assert!(ctx.inputs.contains_key(&IoDefinition::new(
        StorageKind::Input,
        IoVariable::UserDefinedPerVertex,
        5,
        0
    )));

    // Emit valid Fragment `main` listing all interface vars (including indexed_fragment_inputs)
    // and validate with spirv-val!
    let t_void = ctx.type_void();
    let t_fn = ctx.module.type_function(t_void, &[]);
    let spv_main = ctx
        .module
        .function(t_void, FunctionControlMask::MASK_NONE, t_fn);
    assert!(ctx.module.add_function(spv_main).is_ok());
    let iface = ctx.get_main_interface();
    assert!(iface.len() >= 18); // 16 indexed inputs + 1 per-vertex + 1 frag color output
    ctx.module
        .add_entry_point(ExecutionModel::Fragment, spv_main, "main", &iface);
    ctx.module
        .add_execution_mode(spv_main, ExecutionMode::OriginUpperLeft, &[]);
    let entry = ctx.module.new_label();
    assert!(ctx.module.add_label(entry).is_ok());
    ctx.module.ret();
    ctx.module.function_end();

    let bytes = ctx.module.generate_bytes();
    drop(ctx);
    assert!(logger
        .messages
        .iter()
        .any(|m| m.contains("mixed component interpolation modes")));
    assert!(bytes.is_ok());
    if let Ok(bytes) = bytes {
        validate_with_spirv_val(&bytes);
    }
}
