// SPDX-License-Identifier: MIT
//! Live `spirv-val --target-env vulkan1.3` + `spirv-dis` tests for [`crate::mesh_entry`] (WU-7.8.4).

use std::io::Write;
use std::process::{Command, Stdio};

use polar_xlate_emit::ShaderDefinitions;
use polar_xlate_ir::ast::{AstBlockType, StructuredFunction, StructuredProgramInfo};
use polar_xlate_ir::{
    AggregateType, AstNodeId, AttributeUsage, Instruction, MemoryDefinition, MeshShaderInfo,
    ShaderLogger, ShaderProperties, ShaderStage, StorageKind, TargetApi,
};
use polar_xlate_opt::HostCapabilities;

use crate::ctx::CodeGenParameters;
use crate::gen::generate_bytes;

struct DummyLogger;

impl ShaderLogger for DummyLogger {
    fn log(&mut self, _message: &str) {}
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

#[test]
fn mesh_entry_task_ext_passes_spirv_val() {
    let mut info = StructuredProgramInfo::new();
    let main_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);

    // Body writes task payload[1] = 4 (number of mesh workgroups to launch).
    let c_mem_id = info.arena.const_operand(0);
    let c_word1 = info.arena.const_operand(1);
    let c_count = info.arena.const_operand(4);
    let store_payload = info.arena.alloc_op(
        Instruction::STORE,
        StorageKind::SharedMemory,
        false,
        0,
        vec![c_mem_id, c_word1, c_count],
        3,
    );
    assert!(info.arena.block_add(main_block, store_payload).is_ok());

    info.functions.push(StructuredFunction::new(
        main_block,
        "task_body",
        AggregateType::VOID,
        vec![],
        vec![],
    ));

    let mut mesh = MeshShaderInfo::new(true, &[0, 0, 64], 3)
        .unwrap_or_else(|e| panic!("MeshShaderInfo::new failed: {e}"));

    let mut props = ShaderProperties::default();
    let payload_id = props.add_shared_memory(MemoryDefinition::new(
        MeshShaderInfo::PAYLOAD_NAME,
        AggregateType::ARRAY | AggregateType::U32,
        mesh.payload_words,
        false,
    ));
    assert_eq!(payload_id, 0);
    mesh.payload_memory_id = payload_id;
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
    .unwrap_or_else(|e| panic!("task generate_bytes failed: {e}"));

    run_spirv_val(&spv);
    let Some(dis) = run_spirv_dis(&spv) else {
        return;
    };
    assert!(dis.contains("MeshShadingEXT"));
    assert!(dis.contains("SPV_EXT_mesh_shader"));
    assert!(dis.contains("TaskEXT"));
    assert!(dis.contains("OpEmitMeshTasksEXT"));
    assert!(dis.contains("LocalSize 32 1 1"));
    assert!(dis.contains("TaskPayloadWorkgroupEXT"));
}

#[test]
fn mesh_entry_triangles_copied_planes_gl_depth_and_per_primitive_passes_spirv_val() {
    let mut info = StructuredProgramInfo::new();
    let main_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);

    // Layout: max_vertices=64, max_primitives=64, payload_bytes=64,
    // per-vertex planes: pos (0,1,2,3), loc 0 (4,5,6,7), PointSize (132),
    // -1, per-primitive planes: loc 1 (8,9,10,11), NO_OUTPUT (-3),
    // -2, pad location 2.
    let layout = [
        64,
        64,
        64,
        0,
        1,
        2,
        3,
        4,
        5,
        6,
        7,
        MeshShaderInfo::POINT_SIZE_PLANE,
        -1,
        8,
        9,
        10,
        11,
        MeshShaderInfo::NO_OUTPUT,
        -2,
        2,
    ];
    let mut mesh = MeshShaderInfo::new(false, &layout, 3)
        .unwrap_or_else(|e| panic!("MeshShaderInfo::new failed: {e}"));
    mesh.gl_depth_spec_id = 0;

    // Body writes a vertex plane store (shared mem 99 -> mesh_plane_store) and primitive count (shared mem 1, word 3 = 1).
    let c_plane_id = info.arena.const_operand(99);
    let c_word0 = info.arena.const_operand(0);
    let c_val = info.arena.const_operand(1.0_f32.to_bits() as i32);
    let store_plane = info.arena.alloc_op(
        Instruction::STORE,
        StorageKind::SharedMemory,
        false,
        0,
        vec![c_plane_id, c_word0, c_val],
        3,
    );
    assert!(info.arena.block_add(main_block, store_plane).is_ok());

    let c_prim_id = info.arena.const_operand(1);
    let c_word3 = info.arena.const_operand(3);
    let c_one = info.arena.const_operand(1);
    let store_prim_cnt = info.arena.alloc_op(
        Instruction::STORE,
        StorageKind::SharedMemory,
        false,
        0,
        vec![c_prim_id, c_word3, c_one],
        3,
    );
    assert!(info.arena.block_add(main_block, store_prim_cnt).is_ok());

    info.functions.push(StructuredFunction::new(
        main_block,
        "mesh_body",
        AggregateType::VOID,
        vec![],
        vec![],
    ));

    let mut props = ShaderProperties::default();
    let payload_id = props.add_shared_memory(MemoryDefinition::new(
        MeshShaderInfo::PAYLOAD_NAME,
        AggregateType::ARRAY | AggregateType::U32,
        mesh.payload_words,
        false,
    ));
    assert_eq!(payload_id, 0);
    let prim_id = props.add_shared_memory(MemoryDefinition::new(
        "mesh_primitives",
        AggregateType::ARRAY | AggregateType::U32,
        mesh.primitive_words,
        false,
    ));
    assert_eq!(prim_id, 1);
    mesh.payload_memory_id = payload_id;
    mesh.primitive_memory_id = prim_id;
    mesh.plane_memory_id = 99;
    props.mesh = Some(mesh);

    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 32, 1, 1);
    let attr = AttributeUsage::default();
    let caps = HostCapabilities {
        reduced_precision: true,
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
    .unwrap_or_else(|e| panic!("mesh triangle generate_bytes failed: {e}"));

    run_spirv_val(&spv);
    let Some(dis) = run_spirv_dis(&spv) else {
        return;
    };
    assert!(dis.contains("MeshEXT"));
    assert!(dis.contains("OutputVertices 64"));
    assert!(dis.contains("OutputPrimitivesEXT 64"));
    assert!(dis.contains("OutputTrianglesEXT"));
    assert!(dis.contains("OpSetMeshOutputsEXT"));
    assert!(dis.contains("Invariant"));
    assert!(dis.contains("PointSize"));
    assert!(dis.contains("PerPrimitiveEXT"));
    assert!(dis.contains("dm_gl_depth"));
    assert!(dis.contains("mesh_vertex_copy"));
    assert!(dis.contains("mesh_primitive_copy"));
    assert!(dis.contains("mesh_plane_store"));
    assert!(dis.contains("mesh_out2"));
}

#[test]
fn mesh_entry_points_cull_primitive_passes_spirv_val() {
    let mut info = StructuredProgramInfo::new();
    let main_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);

    let layout = [32, 32, 0, 0, 1, 2, 3, MeshShaderInfo::POINT_SIZE_PLANE];
    let mut mesh = MeshShaderInfo::new(false, &layout, 1)
        .unwrap_or_else(|e| panic!("MeshShaderInfo::new failed: {e}"));
    mesh.plane_memory_id = 99;

    let c_plane_id = info.arena.const_operand(99);
    let c_word0 = info.arena.const_operand(0);
    let c_val = info.arena.const_operand(2.0_f32.to_bits() as i32);
    let store_plane = info.arena.alloc_op(
        Instruction::STORE,
        StorageKind::SharedMemory,
        false,
        0,
        vec![c_plane_id, c_word0, c_val],
        3,
    );
    assert!(info.arena.block_add(main_block, store_plane).is_ok());

    info.functions.push(StructuredFunction::new(
        main_block,
        "point_mesh_body",
        AggregateType::VOID,
        vec![],
        vec![],
    ));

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
    .unwrap_or_else(|e| panic!("mesh points generate_bytes failed: {e}"));

    run_spirv_val(&spv);
    let Some(dis) = run_spirv_dis(&spv) else {
        return;
    };
    assert!(dis.contains("OutputPoints"));
    assert!(dis.contains("PrimitivePointIndicesEXT"));
    assert!(dis.contains("CullPrimitiveEXT"));
}

#[test]
fn mesh_entry_direct_scatter_fallback_when_over_shared_budget_passes_spirv_val() {
    let mut info = StructuredProgramInfo::new();
    let main_block = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);

    // Partial position + generic loc 0 (only x,y) + per-primitive loc 1 + NO_OUTPUT + gl_depth.
    let layout = [
        64,
        64,
        0,
        0,
        1,
        2,
        3,
        4,
        5,
        -1,
        8,
        MeshShaderInfo::NO_OUTPUT,
    ];
    let mut mesh = MeshShaderInfo::new(false, &layout, 3)
        .unwrap_or_else(|e| panic!("MeshShaderInfo::new failed: {e}"));
    mesh.gl_depth_spec_id = 0;
    mesh.plane_memory_id = 99;

    let c_plane_id = info.arena.const_operand(99);
    let c_word0 = info.arena.const_operand(0);
    let c_val = info.arena.const_operand(0.5_f32.to_bits() as i32);
    let store_plane = info.arena.alloc_op(
        Instruction::STORE,
        StorageKind::SharedMemory,
        false,
        0,
        vec![c_plane_id, c_word0, c_val],
        3,
    );
    assert!(info.arena.block_add(main_block, store_plane).is_ok());

    info.functions.push(StructuredFunction::new(
        main_block,
        "scatter_mesh_body",
        AggregateType::VOID,
        vec![],
        vec![],
    ));

    let mut props = ShaderProperties::default();
    let prim_id = props.add_shared_memory(MemoryDefinition::new(
        "mesh_primitives",
        AggregateType::ARRAY | AggregateType::U32,
        mesh.primitive_words,
        false,
    ));
    mesh.primitive_memory_id = prim_id;
    // Add 28 KB user shared memory so `shared_bytes + copy_bytes > 28672`, forcing the
    // direct-scatter (`!copied`) path with `mesh_position_zw`.
    let _large_id = props.add_shared_memory(MemoryDefinition::new(
        "large_shared",
        AggregateType::ARRAY | AggregateType::U32,
        7000,
        false,
    ));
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
    .unwrap_or_else(|e| panic!("mesh direct scatter generate_bytes failed: {e}"));

    run_spirv_val(&spv);
    let Some(dis) = run_spirv_dis(&spv) else {
        return;
    };
    assert!(dis.contains("mesh_position_zw"));
    assert!(!dis.contains("mesh_vertex_copy"));
    assert!(dis.contains("mesh_plane_store"));
    assert!(dis.contains("dm_gl_depth"));
}
