// SPDX-License-Identifier: MIT
//! Live `spirv-val` + `spirv-dis` tests for [`crate::gen`] (WU-7.8.3b).

use std::io::Write;
use std::process::{Command, Stdio};

use polar_xlate_emit::{ResourceManager, ShaderDefinitions};
use polar_xlate_ir::ast::{
    AstBlockType, HelperFunctionsMask, StructuredFunction, StructuredProgramInfo,
};
use polar_xlate_ir::{
    AggregateType, AstNodeId, AttributeUsage, BufferDefinition, BufferLayout, GpuAccessor,
    GpuGraphicsState, ImapPixelType, InputTopology, Instruction, IoDefinition, IoVariable, IrArena,
    IrFunction, MemoryDefinition, MeshShaderInfo, OperandId, OperandType, OutputTopology,
    SetBindingPair, ShaderLogger, ShaderProperties, ShaderStage, SharedSpillInfo, StorageKind,
    StructureField, StructureType, TargetApi, TargetLanguage, TessPatchType, TessSpacing,
    TransformFeedbackOutput,
};
use polar_xlate_opt::structuring::make_structured_program;
use polar_xlate_opt::HostCapabilities;

use crate::ctx::CodeGenParameters;
use crate::gen::generate_bytes;

struct DummyLogger;

impl ShaderLogger for DummyLogger {
    fn log(&mut self, _message: &str) {}
}

struct TestAccessor {
    next_cb: i32,
    next_sb: i32,
    next_tex: i32,
    next_img: i32,
}

impl TestAccessor {
    fn new() -> Self {
        Self {
            next_cb: 0,
            next_sb: 0,
            next_tex: 0,
            next_img: 0,
        }
    }
}

impl ShaderLogger for TestAccessor {
    fn log(&mut self, _message: &str) {}
}

impl GpuAccessor for TestAccessor {
    fn get_code_bytes(&self, _address: u64) -> &[u8] {
        &[]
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

    fn create_constant_buffer_binding(&mut self, _index: i32) -> SetBindingPair {
        let b = self.next_cb;
        self.next_cb += 1;
        SetBindingPair::new(0, b)
    }

    fn create_storage_buffer_binding(&mut self, _index: i32) -> SetBindingPair {
        let b = self.next_sb;
        self.next_sb += 1;
        SetBindingPair::new(1, b)
    }

    fn create_texture_binding(&mut self, _count: i32, _is_buffer: bool) -> SetBindingPair {
        let b = self.next_tex;
        self.next_tex += 1;
        SetBindingPair::new(2, b)
    }

    fn create_image_binding(&mut self, _count: i32, _is_buffer: bool) -> SetBindingPair {
        let b = self.next_img;
        self.next_img += 1;
        SetBindingPair::new(3, b)
    }
}

fn run_spirv_val(spv: &[u8]) {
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
        stdin
            .write_all(spv)
            .unwrap_or_else(|e| panic!("failed writing SPIR-V to spirv-val: {e}"));
    }

    let out = child
        .wait_with_output()
        .unwrap_or_else(|e| panic!("failed waiting on spirv-val: {e}"));
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let dis = run_spirv_dis(spv).unwrap_or_else(|| String::from("(spirv-dis unavailable)"));
        panic!("spirv-val failed:\n{stderr}\n--- spirv-dis ---\n{dis}");
    }
}

fn run_spirv_dis(spv: &[u8]) -> Option<String> {
    let mut child = Command::new("spirv-dis")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(spv);
    }

    let out = child
        .wait_with_output()
        .unwrap_or_else(|e| panic!("failed waiting on spirv-dis: {e}"));
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn graphics_defs(stage: ShaderStage, state: GpuGraphicsState) -> ShaderDefinitions {
    ShaderDefinitions::new_graphics(
        stage,
        state,
        false,
        3,
        OutputTopology::TriangleStrip,
        16,
        vec![ImapPixelType::default(); 32],
        1,
        false,
        false,
        false,
        0,
        None,
    )
}

#[test]
fn gen_fragment_if_else_and_execution_modes_pass_spirv_val() {
    let mut info = StructuredProgramInfo::new();
    let main_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);

    let local_val = info.arena.local_operand(AggregateType::FP32);

    // Build: if (FrontFacing) { local = 1.0 } else { local = 0.25 };
    //        FragmentOutputColor[0].x = local; FragmentOutputDepth = 0.5;
    let c_ff = info.arena.const_operand(IoVariable::FrontFacing as i32);
    let load_ff = info.arena.alloc_op(
        Instruction::LOAD,
        StorageKind::Input,
        false,
        0,
        vec![c_ff],
        1,
    );
    let if_block = info.arena.alloc_block(AstBlockType::If, load_ff);
    let c_one = info.arena.const_operand(1.0_f32.to_bits() as i32);
    let assign_true = info.arena.alloc_assignment(local_val, c_one);
    assert!(info.arena.block_add(if_block, assign_true).is_ok());

    let else_block = info.arena.alloc_block(AstBlockType::Else, AstNodeId::NONE);
    let c_quarter = info.arena.const_operand(0.25_f32.to_bits() as i32);
    let assign_false = info.arena.alloc_assignment(local_val, c_quarter);
    assert!(info.arena.block_add(else_block, assign_false).is_ok());

    assert!(info.arena.block_add(main_block, if_block).is_ok());
    assert!(info.arena.block_add(main_block, else_block).is_ok());

    let c_color = info
        .arena
        .const_operand(IoVariable::FragmentOutputColor as i32);
    let c0a = info.arena.const_operand(0);
    let c0b = info.arena.const_operand(0);
    let store_color = info.arena.alloc_op(
        Instruction::STORE,
        StorageKind::Output,
        false,
        0,
        vec![c_color, c0a, c0b, local_val],
        4,
    );
    assert!(info.arena.block_add(main_block, store_color).is_ok());

    let c_depth = info
        .arena
        .const_operand(IoVariable::FragmentOutputDepth as i32);
    let c_half = info.arena.const_operand(0.5_f32.to_bits() as i32);
    let store_depth = info.arena.alloc_op(
        Instruction::STORE,
        StorageKind::Output,
        false,
        0,
        vec![c_depth, c_half],
        2,
    );
    assert!(info.arena.block_add(main_block, store_depth).is_ok());

    let mut func = StructuredFunction::new(main_block, "main", AggregateType::VOID, vec![], vec![]);
    func.locals.insert(local_val);
    info.functions.push(func);
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Input,
        IoVariable::FrontFacing,
        0,
        0,
    ));
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Output,
        IoVariable::FragmentOutputColor,
        0,
        0,
    ));
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Output,
        IoVariable::FragmentOutputDepth,
        0,
        0,
    ));
    info.helper_functions_mask = HelperFunctionsMask::FSI;

    let state = GpuGraphicsState {
        origin_upper_left: true,
        early_z_force: true,
        ..Default::default()
    };
    let defs = graphics_defs(ShaderStage::Fragment, state);
    let attr = AttributeUsage::default();
    let props = ShaderProperties::default();
    let caps = HostCapabilities {
        supports_fragment_shader_interlock: true,
        ..Default::default()
    };
    let mut logger = DummyLogger;

    let spv = generate_bytes(
        &mut info,
        CodeGenParameters {
            attribute_usage: &attr,
            definitions: &defs,
            properties: &props,
            host_capabilities: caps,
            logger: &mut logger,
            target_api: TargetApi::Vulkan,
        },
    )
    .unwrap_or_else(|e| panic!("generate_bytes failed: {e}"));

    run_spirv_val(&spv);
    let Some(dis) = run_spirv_dis(&spv) else {
        return;
    };
    assert!(dis.contains("OriginUpperLeft"));
    assert!(dis.contains("DepthReplacing"));
    assert!(dis.contains("EarlyFragmentTests"));
    assert!(dis.contains("PixelInterlockOrderedEXT"));
    assert!(dis.contains("OpSelectionMerge"));
}

#[test]
fn gen_compute_do_while_break_continue_and_shared_spill_pass_spirv_val() {
    let mut info = StructuredProgramInfo::new();
    let main_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);

    let counter = info.arena.local_operand(AggregateType::S32);
    let c0 = info.arena.const_operand(0);
    let init = info.arena.alloc_assignment(counter, c0);
    assert!(info.arena.block_add(main_block, init).is_ok());

    // Loop condition: counter < 4
    let c4 = info.arena.const_operand(4);
    let loop_cond = info
        .arena
        .alloc_op_simple(Instruction::COMPARE_LESS, vec![counter, c4]);
    let loop_block = info.arena.alloc_block(AstBlockType::DoWhile, loop_cond);

    // counter = counter + 1
    let c1 = info.arena.const_operand(1);
    let inc = info
        .arena
        .alloc_op_simple(Instruction::ADD, vec![counter, c1]);
    let assign_inc = info.arena.alloc_assignment(counter, inc);
    assert!(info.arena.block_add(loop_block, assign_inc).is_ok());

    // if (counter == 2) continue;
    let c2 = info.arena.const_operand(2);
    let is_two = info
        .arena
        .alloc_op_simple(Instruction::COMPARE_EQUAL, vec![counter, c2]);
    let if_cont = info.arena.alloc_block(AstBlockType::If, is_two);
    let op_cont = info
        .arena
        .alloc_op_simple(Instruction::LOOP_CONTINUE, vec![]);
    assert!(info.arena.block_add(if_cont, op_cont).is_ok());
    assert!(info.arena.block_add(loop_block, if_cont).is_ok());

    // if (counter == 3) break;
    let c3 = info.arena.const_operand(3);
    let is_three = info
        .arena
        .alloc_op_simple(Instruction::COMPARE_EQUAL, vec![counter, c3]);
    let if_brk = info.arena.alloc_block(AstBlockType::If, is_three);
    let op_brk = info.arena.alloc_op_simple(Instruction::LOOP_BREAK, vec![]);
    assert!(info.arena.block_add(if_brk, op_brk).is_ok());
    assert!(info.arena.block_add(loop_block, if_brk).is_ok());

    assert!(info.arena.block_add(main_block, loop_block).is_ok());

    let mut func = StructuredFunction::new(main_block, "main", AggregateType::VOID, vec![], vec![]);
    func.locals.insert(counter);
    info.functions.push(func);

    // SWIZZLE_ADD triggers NeedsInvocationIdMask -> auto-adds SubgroupLaneId input!
    info.helper_functions_mask = HelperFunctionsMask::SWIZZLE_ADD;
    // Shared spill requires CtaId input + backing storage buffer.
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Input,
        IoVariable::CtaId,
        0,
        0,
    ));

    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 8, 4, 1);
    let attr = AttributeUsage::default();
    let mut props = ShaderProperties::default();
    props.add_or_update_storage_buffer(BufferDefinition::new(
        BufferLayout::Std430,
        0,
        0,
        "sb_spill",
        StructureType::new(vec![StructureField::new(
            AggregateType::ARRAY | AggregateType::U32,
            "data",
            0,
        )]),
    ));
    props.shared_spill = Some(SharedSpillInfo {
        memory_id: 0,
        binding: 0,
        words: 16,
    });
    let mut logger = DummyLogger;

    let spv = generate_bytes(
        &mut info,
        CodeGenParameters {
            attribute_usage: &attr,
            definitions: &defs,
            properties: &props,
            host_capabilities: HostCapabilities::default(),
            logger: &mut logger,
            target_api: TargetApi::Vulkan,
        },
    )
    .unwrap_or_else(|e| panic!("generate_bytes failed: {e}"));

    run_spirv_val(&spv);
    let Some(dis) = run_spirv_dis(&spv) else {
        return;
    };
    assert!(dis.contains("LocalSize 8 4 1"));
    assert!(dis.contains("OpLoopMerge"));
    assert!(dis.contains("SubgroupLocalInvocationId"));
    assert!(dis.contains("NumWorkgroups"));
}

#[test]
fn gen_nx037_physical_storage_buffer_64_passes_spirv_val() {
    let mut info = StructuredProgramInfo::new();
    let main_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);

    // GlobalMemory store at address (lo=0, hi=0, val=42)
    let c_lo = info.arena.const_operand(0);
    let c_hi = info.arena.const_operand(0);
    let c_42 = info.arena.const_operand(42);
    let store_global = info.arena.alloc_op(
        Instruction::STORE,
        StorageKind::GlobalMemory,
        false,
        0,
        vec![c_lo, c_hi, c_42],
        3,
    );
    assert!(info.arena.block_add(main_block, store_global).is_ok());

    info.functions.push(StructuredFunction::new(
        main_block,
        "main",
        AggregateType::VOID,
        vec![],
        vec![],
    ));

    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 1, 1, 1);
    let attr = AttributeUsage::default();
    let props = ShaderProperties {
        uses_physical_pointers: true,
        ..Default::default()
    };
    let mut logger = DummyLogger;

    let spv = generate_bytes(
        &mut info,
        CodeGenParameters {
            attribute_usage: &attr,
            definitions: &defs,
            properties: &props,
            host_capabilities: HostCapabilities::default(),
            logger: &mut logger,
            target_api: TargetApi::Vulkan,
        },
    )
    .unwrap_or_else(|e| panic!("generate_bytes failed: {e}"));

    run_spirv_val(&spv);
    let Some(dis) = run_spirv_dis(&spv) else {
        return;
    };
    assert!(dis.contains("PhysicalStorageBufferAddresses"));
    assert!(dis.contains("SPV_KHR_physical_storage_buffer"));
    assert!(dis.contains("PhysicalStorageBuffer64"));
}

#[test]
fn gen_nx038_sample_id_and_nx039_barycentric_pass_spirv_val() {
    let mut info = StructuredProgramInfo::new();
    let main_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);

    let c_sid = info.arena.const_operand(IoVariable::SampleId as i32);
    let sample_id = info.arena.alloc_op(
        Instruction::LOAD,
        StorageKind::Input,
        false,
        0,
        vec![c_sid],
        1,
    );
    let sample_f = info
        .arena
        .alloc_op_simple(Instruction::CONVERT_S32_TO_FP32, vec![sample_id]);
    let c_bary = info.arena.const_operand(IoVariable::BaryCoord as i32);
    let c_comp0 = info.arena.const_operand(0);
    let bary_x = info.arena.alloc_op(
        Instruction::LOAD,
        StorageKind::Input,
        false,
        0,
        vec![c_bary, c_comp0],
        2,
    );
    let c_bary_np = info
        .arena
        .const_operand(IoVariable::BaryCoordNoPersp as i32);
    let c_comp1 = info.arena.const_operand(1);
    let bary_np_y = info.arena.alloc_op(
        Instruction::LOAD,
        StorageKind::Input,
        false,
        0,
        vec![c_bary_np, c_comp1],
        2,
    );
    let sum1 = info
        .arena
        .alloc_op_simple(Instruction::ADD | Instruction::FP32, vec![sample_f, bary_x]);
    let sum2 = info
        .arena
        .alloc_op_simple(Instruction::ADD | Instruction::FP32, vec![sum1, bary_np_y]);
    let c_out = info
        .arena
        .const_operand(IoVariable::FragmentOutputColor as i32);
    let c_loc0 = info.arena.const_operand(0);
    let c_ch0 = info.arena.const_operand(0);
    let store = info.arena.alloc_op(
        Instruction::STORE,
        StorageKind::Output,
        false,
        0,
        vec![c_out, c_loc0, c_ch0, sum2],
        4,
    );
    assert!(info.arena.block_add(main_block, store).is_ok());

    info.functions.push(StructuredFunction::new(
        main_block,
        "main",
        AggregateType::VOID,
        vec![],
        vec![],
    ));
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Input,
        IoVariable::SampleId,
        0,
        0,
    ));
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Input,
        IoVariable::BaryCoord,
        0,
        0,
    ));
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Input,
        IoVariable::BaryCoordNoPersp,
        0,
        0,
    ));
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Output,
        IoVariable::FragmentOutputColor,
        0,
        0,
    ));

    let defs = graphics_defs(ShaderStage::Fragment, GpuGraphicsState::default());
    let attr = AttributeUsage::default();
    let props = ShaderProperties::default();
    let mut logger = DummyLogger;

    let spv = generate_bytes(
        &mut info,
        CodeGenParameters {
            attribute_usage: &attr,
            definitions: &defs,
            properties: &props,
            host_capabilities: HostCapabilities::default(),
            logger: &mut logger,
            target_api: TargetApi::Vulkan,
        },
    )
    .unwrap_or_else(|e| panic!("generate_bytes failed: {e}"));

    run_spirv_val(&spv);
    let Some(dis) = run_spirv_dis(&spv) else {
        return;
    };
    assert!(dis.contains("SampleRateShading"));
    assert!(dis.contains("SPV_KHR_fragment_shader_barycentric"));
    assert!(dis.contains("FragmentBarycentricKHR"));
}

#[test]
fn gen_nx040_dmsh_helper_keeps_op_name_and_multi_function_call() {
    let mut info = StructuredProgramInfo::new();

    // Function 0: main calls function 1 (`dmsh_hmma16816_f16`) and function 2 (`fun_plain`).
    let main_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    let in_local = info.arena.local_operand(AggregateType::S32);
    let out_local = info.arena.local_operand(AggregateType::S32);
    let ret_local = info.arena.local_operand(AggregateType::S32);
    let c7 = info.arena.const_operand(7);
    let assign_in = info.arena.alloc_assignment(in_local, c7);
    assert!(info.arena.block_add(main_block, assign_in).is_ok());
    let c_fn1 = info.arena.const_operand(1);
    let call_dmsh = info.arena.alloc_op(
        Instruction::CALL,
        StorageKind::None,
        false,
        0,
        vec![c_fn1, in_local, out_local],
        2,
    );
    let assign_ret = info.arena.alloc_assignment(ret_local, call_dmsh);
    assert!(info.arena.block_add(main_block, assign_ret).is_ok());

    let c_fn2 = info.arena.const_operand(2);
    let call_plain = info.arena.alloc_op(
        Instruction::CALL,
        StorageKind::None,
        false,
        0,
        vec![c_fn2],
        1,
    );
    assert!(info.arena.block_add(main_block, call_plain).is_ok());

    let mut f0 = StructuredFunction::new(main_block, "main", AggregateType::VOID, vec![], vec![]);
    f0.locals.insert(in_local);
    f0.locals.insert(out_local);
    f0.locals.insert(ret_local);

    // Function 1: `dmsh_hmma16816_f16(in s32 a0, out s32 a1) -> s32`
    let f1_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    let arg0 = info.arena.alloc_operand(OperandType::Argument, 0);
    let arg1 = info.arena.alloc_operand(OperandType::Argument, 1);
    let assign_out = info.arena.alloc_assignment(arg1, arg0);
    assert!(info.arena.block_add(f1_block, assign_out).is_ok());
    let ret_op = info.arena.alloc_op_simple(Instruction::RETURN, vec![arg0]);
    assert!(info.arena.block_add(f1_block, ret_op).is_ok());
    let f1 = StructuredFunction::new(
        f1_block,
        "dmsh_hmma16816_f16",
        AggregateType::S32,
        vec![AggregateType::S32],
        vec![AggregateType::S32],
    );

    // Function 2: `fun_plain() -> void`
    let f2_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    let f2 = StructuredFunction::new(f2_block, "fun_plain", AggregateType::VOID, vec![], vec![]);

    info.functions.push(f0);
    info.functions.push(f1);
    info.functions.push(f2);

    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 1, 1, 1);
    let attr = AttributeUsage::default();
    let props = ShaderProperties::default();
    let mut logger = DummyLogger;

    let spv = generate_bytes(
        &mut info,
        CodeGenParameters {
            attribute_usage: &attr,
            definitions: &defs,
            properties: &props,
            host_capabilities: HostCapabilities::default(),
            logger: &mut logger,
            target_api: TargetApi::Vulkan,
        },
    )
    .unwrap_or_else(|e| panic!("generate_bytes failed: {e}"));

    run_spirv_val(&spv);
    let Some(dis) = run_spirv_dis(&spv) else {
        return;
    };
    assert!(dis.contains("\"dmsh_hmma16816_f16\""));
    assert!(!dis.contains("\"fun_plain\""));
}

#[test]
fn gen_vertex_tess_geometry_execution_modes_pass_spirv_val() {
    let attr = AttributeUsage::default();
    let props = ShaderProperties::default();

    // 1. Vertex with TransformFeedback + Output Layer (SPV_EXT_shader_viewport_index_layer)
    {
        let mut info = StructuredProgramInfo::new();
        let main_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
        info.functions.push(StructuredFunction::new(
            main_block,
            "main",
            AggregateType::VOID,
            vec![],
            vec![],
        ));
        info.io_definitions.insert(IoDefinition::new(
            StorageKind::Output,
            IoVariable::Layer,
            0,
            0,
        ));

        let mut defs = ShaderDefinitions::new_transform_feedback(
            ShaderStage::Vertex,
            0,
            Some(vec![TransformFeedbackOutput::default(); 4]),
        );
        defs.last_in_vertex_pipeline = true;
        let mut logger = DummyLogger;
        let spv = generate_bytes(
            &mut info,
            CodeGenParameters {
                attribute_usage: &attr,
                definitions: &defs,
                properties: &props,
                host_capabilities: HostCapabilities::default(),
                logger: &mut logger,
                target_api: TargetApi::Vulkan,
            },
        )
        .unwrap_or_else(|e| panic!("vertex generate_bytes failed: {e}"));

        run_spirv_val(&spv);
        if let Some(dis) = run_spirv_dis(&spv) {
            assert!(dis.contains("DrawParameters"));
            assert!(dis.contains("ShaderViewportIndexLayerEXT"));
            assert!(dis.contains("TransformFeedback"));
            assert!(dis.contains("Xfb"));
        }
    }

    // 2. TessellationControl (OutputVertices 3)
    {
        let mut info = StructuredProgramInfo::new();
        let main_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
        info.functions.push(StructuredFunction::new(
            main_block,
            "main",
            AggregateType::VOID,
            vec![],
            vec![],
        ));
        let defs = graphics_defs(
            ShaderStage::TessellationControl,
            GpuGraphicsState::default(),
        );
        let mut logger = DummyLogger;
        let spv = generate_bytes(
            &mut info,
            CodeGenParameters {
                attribute_usage: &attr,
                definitions: &defs,
                properties: &props,
                host_capabilities: HostCapabilities::default(),
                logger: &mut logger,
                target_api: TargetApi::Vulkan,
            },
        )
        .unwrap_or_else(|e| panic!("tcs generate_bytes failed: {e}"));

        run_spirv_val(&spv);
        if let Some(dis) = run_spirv_dis(&spv) {
            assert!(dis.contains("OutputVertices 3"));
        }
    }

    // 3. TessellationEvaluation (Quads, SpacingFractionalEven, Vulkan tess_cw=true -> VertexOrderCcw)
    {
        let mut info = StructuredProgramInfo::new();
        let main_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
        info.functions.push(StructuredFunction::new(
            main_block,
            "main",
            AggregateType::VOID,
            vec![],
            vec![],
        ));
        let state = GpuGraphicsState {
            tess_patch_type: TessPatchType::Quads,
            tess_spacing: TessSpacing::FractionalEvenSpacing,
            tess_cw: true,
            ..Default::default()
        };
        let defs = graphics_defs(ShaderStage::TessellationEvaluation, state);
        let mut logger = DummyLogger;
        let spv = generate_bytes(
            &mut info,
            CodeGenParameters {
                attribute_usage: &attr,
                definitions: &defs,
                properties: &props,
                host_capabilities: HostCapabilities::default(),
                logger: &mut logger,
                target_api: TargetApi::Vulkan,
            },
        )
        .unwrap_or_else(|e| panic!("tes generate_bytes failed: {e}"));

        run_spirv_val(&spv);
        if let Some(dis) = run_spirv_dis(&spv) {
            assert!(dis.contains("Quads"));
            assert!(dis.contains("SpacingFractionalEven"));
            assert!(dis.contains("VertexOrderCcw"));
        }
    }

    // 4. Geometry (Triangles, Invocations 3, OutputTriangleStrip, OutputVertices 16)
    {
        let mut info = StructuredProgramInfo::new();
        let main_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
        info.functions.push(StructuredFunction::new(
            main_block,
            "main",
            AggregateType::VOID,
            vec![],
            vec![],
        ));
        let state = GpuGraphicsState {
            topology: InputTopology::Triangles,
            ..Default::default()
        };
        let defs = graphics_defs(ShaderStage::Geometry, state);
        let mut logger = DummyLogger;
        let spv = generate_bytes(
            &mut info,
            CodeGenParameters {
                attribute_usage: &attr,
                definitions: &defs,
                properties: &props,
                host_capabilities: HostCapabilities::default(),
                logger: &mut logger,
                target_api: TargetApi::Vulkan,
            },
        )
        .unwrap_or_else(|e| panic!("gs generate_bytes failed: {e}"));

        run_spirv_val(&spv);
        if let Some(dis) = run_spirv_dis(&spv) {
            assert!(dis.contains("Triangles"));
            assert!(dis.contains("Invocations 3"));
            assert!(dis.contains("OutputTriangleStrip"));
            assert!(dis.contains("OutputVertices 16"));
        }
    }
}

#[test]
fn gen_end_to_end_from_structured_program_passes_spirv_val() {
    // Full pipeline: IrArena CFG (if/else) -> make_structured_program (TAHAP 7.7)
    // -> gen::generate_bytes (WU-7.8.3b) -> live spirv-val --target-env vulkan1.3.
    let mut arena = IrArena::new();
    let b0 = arena.alloc_block(0);
    let b1 = arena.alloc_block(1);
    let b2 = arena.alloc_block(2);
    let b3 = arena.alloc_block(3);
    arena.set_block_next(b0, b1);
    arena.set_block_branch(b0, b2);
    arena.set_block_next(b1, b3);
    arena.set_block_next(b2, b3);

    let local_cond = arena.local();
    let local_out = arena.local();

    let c_ff = arena.const_i32(IoVariable::FrontFacing as i32);
    let ld_ff = arena.alloc_storage_op(Instruction::LOAD, StorageKind::Input, local_cond, &[c_ff]);
    arena.push_back(b0, ld_ff);
    let br = arena.alloc_op(Instruction::BRANCH_IF_FALSE, OperandId::NONE, &[local_cond]);
    arena.push_back(b0, br);

    let c_one = arena.const_i32(1.0_f32.to_bits() as i32);
    let cp1 = arena.alloc_op(Instruction::COPY, local_out, &[c_one]);
    arena.push_back(b1, cp1);

    let c_zero = arena.const_i32(0.0_f32.to_bits() as i32);
    let cp2 = arena.alloc_op(Instruction::COPY, local_out, &[c_zero]);
    arena.push_back(b2, cp2);

    let c_out_var = arena.const_i32(IoVariable::FragmentOutputColor as i32);
    let c0 = arena.const_i32(0);
    let st_out = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::Output,
        OperandId::NONE,
        &[c_out_var, c0, c0, local_out],
    );
    arena.push_back(b3, st_out);
    let ret = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[]);
    arena.push_back(b3, ret);

    let f0 = arena.alloc_function(IrFunction::new(vec![b0, b1, b2, b3], "main", false, 0, 0));

    let defs = graphics_defs(ShaderStage::Fragment, GpuGraphicsState::default());
    let mut rm = ResourceManager::new(ShaderStage::Fragment, None);
    let attr = AttributeUsage::default();
    let mut acc = TestAccessor::new();

    let mut structured = make_structured_program(
        &mut arena,
        &[f0],
        &attr,
        &defs,
        &mut rm,
        &mut acc,
        TargetLanguage::Spirv,
        false,
    )
    .unwrap_or_else(|e| panic!("make_structured_program failed: {e}"));

    let props = rm.properties;
    let mut logger = DummyLogger;

    let spv = generate_bytes(
        &mut structured,
        CodeGenParameters {
            attribute_usage: &attr,
            definitions: &defs,
            properties: &props,
            host_capabilities: HostCapabilities::default(),
            logger: &mut logger,
            target_api: TargetApi::Vulkan,
        },
    )
    .unwrap_or_else(|e| panic!("end-to-end generate_bytes failed: {e}"));

    run_spirv_val(&spv);
}

#[test]
fn gen_nx041_mesh_entry_wraps_function_0_and_passes_spirv_val() {
    let mut info = StructuredProgramInfo::new();
    let main_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    info.functions.push(StructuredFunction::new(
        main_block,
        "mesh_body",
        AggregateType::VOID,
        vec![],
        vec![],
    ));

    let mut mesh = MeshShaderInfo::new(false, &[64, 64, 0], 3)
        .unwrap_or_else(|e| panic!("MeshShaderInfo::new failed: {e}"));
    let mut props = ShaderProperties::default();
    let prim_id = props.add_shared_memory(MemoryDefinition::new(
        "mesh_primitives",
        AggregateType::ARRAY | AggregateType::U32,
        mesh.primitive_words,
        false,
    ));
    mesh.primitive_memory_id = prim_id;
    props.mesh = Some(mesh);

    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 32, 1, 1);
    let attr = AttributeUsage::default();
    let mut logger = DummyLogger;

    let spv = generate_bytes(
        &mut info,
        CodeGenParameters {
            attribute_usage: &attr,
            definitions: &defs,
            properties: &props,
            host_capabilities: HostCapabilities::default(),
            logger: &mut logger,
            target_api: TargetApi::Vulkan,
        },
    )
    .unwrap_or_else(|e| panic!("mesh generate_bytes failed: {e}"));

    run_spirv_val(&spv);
    let Some(dis) = run_spirv_dis(&spv) else {
        return;
    };
    assert!(dis.contains("MeshEXT"));
    assert!(dis.contains("OpSetMeshOutputsEXT"));
}
