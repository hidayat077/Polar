// SPDX-License-Identifier: MIT
//! Unit tests and `spirv-val` verification for `polar-xlate-spv::writer` (WU-7.8.1).

use std::io::Write;
use std::process::{Command, Stdio};

use super::*;

fn validate_with_spirv_val(bytes: &[u8], target_env: &str) {
    let Ok(mut child) = Command::new("spirv-val")
        .arg("--target-env")
        .arg(target_env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        // Allow environments without spirv-tools installed to still pass unit tests.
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

#[test]
fn module_type_and_constant_bit_pattern_dedup_and_unbound_error() {
    let mut m = ModuleBuilder::new(SPV_VERSION_1_3);
    let t_u32 = m.type_int(32, false);
    let t_u32_dup = m.type_int(32, false);
    let t_s32 = m.type_int(32, true);
    let t_f32 = m.type_float(32);

    assert_eq!(t_u32, t_u32_dup);
    assert_ne!(t_u32, t_s32);

    // Bit-pattern constant dedup: +0.0f32 vs -0.0f32 must remain distinct.
    let pos_zero = m.constant_f32(t_f32, 0.0_f32);
    let neg_zero = m.constant_f32(t_f32, -0.0_f32);
    let neg_zero_dup = m.constant_f32(t_f32, -0.0_f32);
    assert_ne!(pos_zero, neg_zero);
    assert_eq!(neg_zero, neg_zero_dup);

    // Distinct numeric literal types with bit value 0 remain distinct.
    let u0 = m.constant_u32(t_u32, 0);
    let i0 = m.constant_i32(t_s32, 0);
    assert_ne!(u0, i0);
    assert_ne!(u0, pos_zero);

    // TypeArray force_id_allocation allocates a distinct ID (needed for NX-009).
    let c8 = m.constant_u32(t_u32, 8);
    let arr_shared = m.type_array(t_u32, c8, false);
    let arr_shared_dup = m.type_array(t_u32, c8, false);
    let arr_private = m.type_array(t_u32, c8, true);
    assert_eq!(arr_shared, arr_shared_dup);
    assert_ne!(arr_shared, arr_private);
    assert_ne!(m.id_of(arr_shared), m.id_of(arr_private));

    // Unbound label referenced in a branch returns Err instead of panicking.
    let t_void = m.type_void();
    let t_fn = m.type_function(t_void, &[]);
    let func = m.function(t_void, FunctionControlMask::MASK_NONE, t_fn);
    assert!(m.add_function(func).is_ok());
    let entry = m.new_label();
    assert!(m.add_label(entry).is_ok());
    let unbound = m.new_label();
    m.branch(unbound);
    m.function_end();
    assert!(m.generate_words().is_err());
}

#[test]
fn spirv_val_fragment_with_barycentric_spec_const_and_control_flow() {
    let build = || {
        let mut m = ModuleBuilder::new(SPV_VERSION_1_3);
        m.add_capability(Capability::Shader);
        m.add_capability(Capability::FragmentBarycentricKHR);
        m.add_extension("SPV_KHR_fragment_shader_barycentric");
        m.set_memory_model(AddressingModel::Logical, MemoryModel::Glsl450);

        let t_void = m.type_void();
        let t_bool = m.type_bool();
        let t_f32 = m.type_float(32);
        let t_vec3 = m.type_vector(t_f32, 3);
        let t_vec4 = m.type_vector(t_f32, 4);
        let t_fn = m.type_function(t_void, &[]);

        // NX-194: bool specialization constant among declarations, after TypeBool.
        let spec_flag = m.declare_spec_constant_false(t_bool);
        m.decorate(spec_flag, Decoration::SpecId, &[SpvOperand::U32(0)]);
        assert!(m.id_of(spec_flag).raw() > m.id_of(t_bool).raw());

        // NX-195: SPV_KHR_fragment_shader_barycentric BuiltIn BaryCoordKHR.
        let ptr_in_v3 = m.type_pointer(StorageClass::Input, t_vec3);
        let bary_in = m.variable(ptr_in_v3, StorageClass::Input, None);
        assert!(m.add_global_variable(bary_in).is_ok());
        m.decorate(
            bary_in,
            Decoration::BuiltIn,
            &[SpvOperand::U32(BuiltIn::BaryCoordKHR as u32)],
        );

        let ptr_out_v4 = m.type_pointer(StorageClass::Output, t_vec4);
        let color_out = m.variable(ptr_out_v4, StorageClass::Output, None);
        assert!(m.add_global_variable(color_out).is_ok());
        m.decorate(color_out, Decoration::Location, &[SpvOperand::U32(0)]);

        let f_one = m.constant_f32(t_f32, 1.0);
        let f_half = m.constant_f32(t_f32, 0.5);
        let zero_v4 = m.constant_null(t_vec4);

        let main_fn = m.function(t_void, FunctionControlMask::MASK_NONE, t_fn);
        assert!(m.add_function(main_fn).is_ok());
        m.name(main_fn, "main");
        m.add_entry_point(
            ExecutionModel::Fragment,
            main_fn,
            "main",
            &[bary_in, color_out],
        );
        m.add_execution_mode(main_fn, ExecutionMode::OriginUpperLeft, &[]);

        let entry = m.new_label();
        let then_lbl = m.new_label();
        let else_lbl = m.new_label();
        let merge_lbl = m.new_label();

        assert!(m.add_label(entry).is_ok());
        m.selection_merge(merge_lbl, SelectionControlMask::MASK_NONE);
        m.branch_conditional(spec_flag, then_lbl, else_lbl);

        assert!(m.add_label(then_lbl).is_ok());
        let bary = m.load(t_vec3, bary_in, None, &[]);
        let bx = m.composite_extract(t_f32, bary, &[0]);
        let by = m.composite_extract(t_f32, bary, &[1]);
        let bz = m.composite_extract(t_f32, bary, &[2]);
        let tx = m.glsl_tanh(t_f32, bx);
        let fy = m.glsl_fma(t_f32, by, f_half, bz);
        let out_v = m.composite_construct(t_vec4, &[tx, fy, bz, f_one]);
        m.store(color_out, out_v, None, &[]);
        m.branch(merge_lbl);

        assert!(m.add_label(else_lbl).is_ok());
        m.store(color_out, zero_v4, None, &[]);
        m.branch(merge_lbl);

        assert!(m.add_label(merge_lbl).is_ok());
        m.ret();
        m.function_end();

        m.generate_bytes()
    };

    let bytes1 = build();
    let bytes2 = build();
    assert!(bytes1.is_ok());
    assert_eq!(
        bytes1, bytes2,
        "ModuleBuilder output must be bit-deterministic"
    );
    if let Ok(bytes) = bytes1 {
        validate_with_spirv_val(&bytes, "vulkan1.3");
    }
}

#[test]
fn spirv_val_compute_with_ssbo_workgroup_atomic_and_subgroup() {
    let mut m = ModuleBuilder::new(SPV_VERSION_1_3);
    m.add_capability(Capability::Shader);
    m.add_capability(Capability::GroupNonUniformBallot);
    m.set_memory_model(AddressingModel::Logical, MemoryModel::Glsl450);

    let t_void = m.type_void();
    let t_bool = m.type_bool();
    let t_u32 = m.type_int(32, false);
    let t_uvec4 = m.type_vector(t_u32, 4);
    let t_fn = m.type_function(t_void, &[]);

    let c0 = m.constant_u32(t_u32, 0);
    let c1 = m.constant_u32(t_u32, 1);
    let c8 = m.constant_u32(t_u32, 8);
    let c_true = m.constant_true(t_bool);
    let scope_wg = m.constant_u32(t_u32, Scope::Workgroup as u32);
    let scope_sg = m.constant_u32(t_u32, Scope::Subgroup as u32);
    let sem_wg = m.constant_u32(
        t_u32,
        (MemorySemanticsMask::ACQUIRE_RELEASE | MemorySemanticsMask::WORKGROUP_MEMORY).bits(),
    );
    let sem_none = m.constant_u32(t_u32, MemorySemanticsMask::MASK_NONE.bits());

    // SSBO: buffer { uint data[8]; } with explicit ArrayStride 4.
    let arr_ssbo = m.type_array(t_u32, c8, false);
    m.decorate(arr_ssbo, Decoration::ArrayStride, &[SpvOperand::U32(4)]);
    let sb_struct = m.type_struct(true, &[arr_ssbo]);
    m.decorate(sb_struct, Decoration::Block, &[]);
    m.member_decorate(sb_struct, 0, Decoration::Offset, &[SpvOperand::U32(0)]);
    let ptr_sb = m.type_pointer(StorageClass::StorageBuffer, sb_struct);
    let sb_var = m.variable(ptr_sb, StorageClass::StorageBuffer, None);
    assert!(m.add_global_variable(sb_var).is_ok());
    m.decorate(sb_var, Decoration::DescriptorSet, &[SpvOperand::U32(0)]);
    m.decorate(sb_var, Decoration::Binding, &[SpvOperand::U32(0)]);

    // Workgroup memory: separate TypeArray without ArrayStride (NX-009 pattern).
    let arr_wg = m.type_array(t_u32, c8, true);
    let ptr_wg_arr = m.type_pointer(StorageClass::Workgroup, arr_wg);
    let wg_var = m.variable(ptr_wg_arr, StorageClass::Workgroup, None);
    assert!(m.add_global_variable(wg_var).is_ok());

    let ptr_sb_u32 = m.type_pointer(StorageClass::StorageBuffer, t_u32);
    let ptr_wg_u32 = m.type_pointer(StorageClass::Workgroup, t_u32);

    let main_fn = m.function(t_void, FunctionControlMask::MASK_NONE, t_fn);
    assert!(m.add_function(main_fn).is_ok());
    m.add_entry_point(ExecutionModel::GLCompute, main_fn, "main", &[]);
    m.add_execution_mode(
        main_fn,
        ExecutionMode::LocalSize,
        &[SpvOperand::U32(32), SpvOperand::U32(1), SpvOperand::U32(1)],
    );

    let entry = m.new_label();
    assert!(m.add_label(entry).is_ok());
    let ballot = m.group_non_uniform_ballot(t_uvec4, scope_sg, c_true);
    let mask = m.composite_extract(t_u32, ballot, &[0]);
    let wg_ptr = m.access_chain(ptr_wg_u32, wg_var, &[c0]);
    let _old = m.atomic_i_add(t_u32, wg_ptr, scope_wg, sem_none, mask);
    m.control_barrier(scope_wg, scope_wg, sem_wg);
    let val = m.load(t_u32, wg_ptr, None, &[]);
    let sb_ptr = m.access_chain(ptr_sb_u32, sb_var, &[c0, c1]);
    m.store(sb_ptr, val, None, &[]);
    m.ret();
    m.function_end();

    let bytes = m.generate_bytes();
    assert!(bytes.is_ok());
    if let Ok(bytes) = bytes {
        validate_with_spirv_val(&bytes, "vulkan1.3");
    }
}

#[test]
fn spirv_val_task_ext_and_mesh_ext_shaders() {
    // 1. TaskEXT shader (SPIR-V 1.4 + SPV_EXT_mesh_shader)
    {
        let mut m = ModuleBuilder::new(SPV_VERSION_1_4);
        m.add_capability(Capability::MeshShadingEXT);
        m.add_extension("SPV_EXT_mesh_shader");
        m.set_memory_model(AddressingModel::Logical, MemoryModel::Glsl450);

        let t_void = m.type_void();
        let t_u32 = m.type_int(32, false);
        let t_fn = m.type_function(t_void, &[]);
        let c1 = m.constant_u32(t_u32, 1);
        let c4 = m.constant_u32(t_u32, 4);

        let payload_arr = m.type_array(t_u32, c4, true);
        let payload_struct = m.type_struct(true, &[payload_arr]);
        let ptr_payload = m.type_pointer(StorageClass::TaskPayloadWorkgroupEXT, payload_struct);
        let payload_var = m.variable(ptr_payload, StorageClass::TaskPayloadWorkgroupEXT, None);
        assert!(m.add_global_variable(payload_var).is_ok());

        let main_fn = m.function(t_void, FunctionControlMask::MASK_NONE, t_fn);
        assert!(m.add_function(main_fn).is_ok());
        let globals = m.global_variables().to_vec();
        m.add_entry_point(ExecutionModel::TaskEXT, main_fn, "main", &globals);
        m.add_execution_mode(
            main_fn,
            ExecutionMode::LocalSize,
            &[SpvOperand::U32(32), SpvOperand::U32(1), SpvOperand::U32(1)],
        );

        let entry = m.new_label();
        assert!(m.add_label(entry).is_ok());
        m.emit_mesh_tasks_ext(c1, c1, c1, Some(payload_var));
        m.function_end();

        let bytes = m.generate_bytes();
        assert!(bytes.is_ok());
        if let Ok(bytes) = bytes {
            validate_with_spirv_val(&bytes, "vulkan1.3");
        }
    }

    // 2. MeshEXT shader (SPIR-V 1.4 + SPV_EXT_mesh_shader)
    {
        let mut m = ModuleBuilder::new(SPV_VERSION_1_4);
        m.add_capability(Capability::MeshShadingEXT);
        m.add_extension("SPV_EXT_mesh_shader");
        m.set_memory_model(AddressingModel::Logical, MemoryModel::Glsl450);

        let t_void = m.type_void();
        let t_bool = m.type_bool();
        let t_u32 = m.type_int(32, false);
        let t_f32 = m.type_float(32);
        let t_vec4 = m.type_vector(t_f32, 4);
        let t_uvec3 = m.type_vector(t_u32, 3);
        let t_fn = m.type_function(t_void, &[]);

        let c0 = m.constant_u32(t_u32, 0);
        let c1 = m.constant_u32(t_u32, 1);
        let c2 = m.constant_u32(t_u32, 2);
        let c3 = m.constant_u32(t_u32, 3);
        let c_false = m.constant_false(t_bool);
        let tri_idx = m.constant_composite(t_uvec3, &[c0, c1, c2]);

        let per_vertex = m.type_struct(true, &[t_vec4]);
        m.decorate(per_vertex, Decoration::Block, &[]);
        m.member_decorate(
            per_vertex,
            0,
            Decoration::BuiltIn,
            &[SpvOperand::U32(BuiltIn::Position as u32)],
        );
        let pos_arr = m.type_array(per_vertex, c3, false);
        let ptr_pos = m.type_pointer(StorageClass::Output, pos_arr);
        let pos_var = m.variable(ptr_pos, StorageClass::Output, None);
        assert!(m.add_global_variable(pos_var).is_ok());

        let idx_arr = m.type_array(t_uvec3, c1, false);
        let ptr_idx = m.type_pointer(StorageClass::Output, idx_arr);
        let idx_var = m.variable(ptr_idx, StorageClass::Output, None);
        assert!(m.add_global_variable(idx_var).is_ok());
        m.decorate(
            idx_var,
            Decoration::BuiltIn,
            &[SpvOperand::U32(BuiltIn::PrimitiveTriangleIndicesEXT as u32)],
        );

        let cull_arr = m.type_array(t_bool, c1, false);
        let ptr_cull = m.type_pointer(StorageClass::Output, cull_arr);
        let cull_var = m.variable(ptr_cull, StorageClass::Output, None);
        assert!(m.add_global_variable(cull_var).is_ok());
        m.decorate(
            cull_var,
            Decoration::BuiltIn,
            &[SpvOperand::U32(BuiltIn::CullPrimitiveEXT as u32)],
        );
        m.decorate(cull_var, Decoration::PerPrimitiveEXT, &[]);

        let ptr_out_uvec3 = m.type_pointer(StorageClass::Output, t_uvec3);
        let ptr_out_bool = m.type_pointer(StorageClass::Output, t_bool);

        let main_fn = m.function(t_void, FunctionControlMask::MASK_NONE, t_fn);
        assert!(m.add_function(main_fn).is_ok());
        let globals = m.global_variables().to_vec();
        m.add_entry_point(ExecutionModel::MeshEXT, main_fn, "main", &globals);
        m.add_execution_mode(
            main_fn,
            ExecutionMode::LocalSize,
            &[SpvOperand::U32(32), SpvOperand::U32(1), SpvOperand::U32(1)],
        );
        m.add_execution_mode(
            main_fn,
            ExecutionMode::OutputVertices,
            &[SpvOperand::U32(3)],
        );
        m.add_execution_mode(
            main_fn,
            ExecutionMode::OutputPrimitivesEXT,
            &[SpvOperand::U32(1)],
        );
        m.add_execution_mode(main_fn, ExecutionMode::OutputTrianglesEXT, &[]);

        let entry = m.new_label();
        assert!(m.add_label(entry).is_ok());
        m.set_mesh_outputs_ext(c3, c1);
        let idx_ptr = m.access_chain(ptr_out_uvec3, idx_var, &[c0]);
        m.store(idx_ptr, tri_idx, None, &[]);
        let cull_ptr = m.access_chain(ptr_out_bool, cull_var, &[c0]);
        m.store(cull_ptr, c_false, None, &[]);
        m.ret();
        m.function_end();

        let bytes = m.generate_bytes();
        assert!(bytes.is_ok());
        if let Ok(bytes) = bytes {
            validate_with_spirv_val(&bytes, "vulkan1.3");
        }
    }
}
