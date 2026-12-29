// SPDX-License-Identifier: MIT
//! Switch 2 NVN2 `TaskEXT` / `MeshEXT` SPIR-V entry point and plane-store generator.
//!
//! Ported 1:1 from `CodeGen/Spirv/SpirvMeshEntry.cs` (Polar `nxnative`, after azmasm/switch2mac,
//! MIT; satisfies `NX-041` and uses `NX-194` `declare_spec_constant_false`).

use std::collections::BTreeMap;

use polar_xlate_ir::{MeshShaderInfo, XlateError, XlateResult};

use crate::ctx::CodeGenContext;
use crate::writer::{
    BuiltIn, Capability, Decoration, ExecutionMode, ExecutionModel, FunctionControlMask,
    InstHandle, MemorySemanticsMask, Scope, SelectionControlMask, SpvOperand, StorageClass,
};

const MAX_MESH_WORKGROUPS: u32 = 65535;

/// Workgroup memory a mesh program may use with its task payload: `VK_EXT_mesh_shader`'s
/// guaranteed minimum of `maxMeshSharedMemorySize` and `maxMeshPayloadAndSharedMemorySize`
/// (28 KB; Qualcomm Adreno 840 driver: 32 KB). Using the minimum keeps shader libraries portable.
const MESH_SHARED_BUDGET: i32 = 28672;

/// Workgroup bytes the program declares itself (its shared memory and primitive area; excludes
/// task payload and shared memory moved to the spill buffer).
fn shared_bytes(context: &CodeGenContext<'_>) -> i32 {
    let mut bytes = 0i32;
    let spill_id = context.properties.shared_spill.map(|s| s.memory_id);
    for (&id, memory) in &context.properties.shared_memories {
        if spill_id != Some(id) && memory.name != MeshShaderInfo::PAYLOAD_NAME {
            bytes += (memory.ty.size_in_bytes() as i32) * memory.array_length.max(1);
        }
    }
    bytes
}

/// Default value held by an unwritten output component: `(0, 0, 0, 1)`
/// (plane codes: `0..=3` position, `4 + 4*g + c` generic `g` component `c`).
#[inline]
const fn default_component(code: i32) -> f32 {
    if (code & 3) == 3 {
        1.0
    } else {
        0.0
    }
}

#[inline]
fn u32_const(context: &mut CodeGenContext<'_>, value: u32) -> InstHandle {
    let t_u32 = context.type_u32();
    context.module.constant_u32(t_u32, value)
}

fn emit_barrier(context: &mut CodeGenContext<'_>) {
    let scope = u32_const(context, Scope::Workgroup as u32);
    let sem = u32_const(
        context,
        (MemorySemanticsMask::ACQUIRE_RELEASE | MemorySemanticsMask::WORKGROUP_MEMORY).bits(),
    );
    context.module.control_barrier(scope, scope, sem);
}

fn emit_guarded<F>(context: &mut CodeGenContext<'_>, cond: InstHandle, then: F) -> XlateResult<()>
where
    F: FnOnce(&mut CodeGenContext<'_>) -> XlateResult<()>,
{
    let then_label = context.module.new_label();
    let merge_label = context.module.new_label();
    context
        .module
        .selection_merge(merge_label, SelectionControlMask::MASK_NONE);
    context
        .module
        .branch_conditional(cond, then_label, merge_label);
    context.module.add_label(then_label)?;
    then(context)?;
    context.module.branch(merge_label);
    context.module.add_label(merge_label)
}

/// Unrolled strided loop: each invocation handles elements `lid, lid + threads, ... < count`.
fn emit_for_each<F>(
    context: &mut CodeGenContext<'_>,
    threads: u32,
    lid_value: InstHandle,
    count: i32,
    mut then: F,
) -> XlateResult<()>
where
    F: FnMut(&mut CodeGenContext<'_>, InstHandle) -> XlateResult<()>,
{
    let t_u32 = context.type_u32();
    let t_bool = context.type_bool();
    let mut k: u32 = 0;
    while (k as i64) * (threads as i64) < (count as i64) {
        let t = if k == 0 {
            lid_value
        } else {
            let offset = u32_const(context, k * threads);
            context.module.i_add(t_u32, lid_value, offset)
        };
        if ((k + 1) as i64) * (threads as i64) <= (count as i64) {
            then(context, t)?;
        } else {
            let bound = u32_const(context, count as u32);
            let cond = context.module.u_less_than(t_bool, t, bound);
            emit_guarded(context, cond, |ctx| then(ctx, t))?;
        }
        k += 1;
    }
    Ok(())
}

/// Emit the Switch 2 `TaskEXT` / `MeshEXT` wrapper entry point (`main`), optional plane-copy
/// buffers, optional `mesh_plane_store` helper body, and SPIR-V 1.4 entry point + execution modes
/// (`SpirvMeshEntry.Generate`).
pub fn generate(context: &mut CodeGenContext<'_>, mesh: &MeshShaderInfo) -> XlateResult<()> {
    context.module.add_capability(Capability::MeshShadingEXT);
    context.module.add_extension("SPV_EXT_mesh_shader");

    let t_void = context.type_void();
    let t_u32 = context.type_u32();
    let t_f32 = context.type_fp32();
    let t_bool = context.type_bool();
    let t_vec4 = context.module.type_vector(t_f32, 4);
    let t_uvec3 = context.module.type_vector(t_u32, 3);

    let threads = (context.definitions.compute_local_size_x
        * context.definitions.compute_local_size_y
        * context.definitions.compute_local_size_z)
        .max(1) as u32;
    let mut io = context.get_main_interface();

    let p_in_u32 = context.module.type_pointer(StorageClass::Input, t_u32);
    let lid_var = context.module.variable(p_in_u32, StorageClass::Input, None);
    context.module.decorate(
        lid_var,
        Decoration::BuiltIn,
        &[SpvOperand::U32(BuiltIn::LocalInvocationIndex as u32)],
    );
    context.module.add_global_variable(lid_var)?;
    io.push(lid_var);

    let payload = if mesh.payload_memory_id >= 0 {
        let handle = context
            .shared_memories
            .get(&mesh.payload_memory_id)
            .copied()
            .ok_or_else(|| {
                XlateError::Internal(format!(
                    "Mesh task payload shared memory {} was not declared.",
                    mesh.payload_memory_id
                ))
            })?;
        Some(handle)
    } else {
        None
    };

    let p_payload = context
        .module
        .type_pointer(StorageClass::TaskPayloadWorkgroupEXT, t_u32);
    let p_wg = context.module.type_pointer(StorageClass::Workgroup, t_u32);
    let p_out_f32 = context.module.type_pointer(StorageClass::Output, t_f32);
    let p_out_vec4 = context.module.type_pointer(StorageClass::Output, t_vec4);

    let mut pos_var = InstHandle::NONE;
    let mut idx_var = InstHandle::NONE;
    let mut cull_var = InstHandle::NONE;
    let is_mesh = mesh.is_mesh();
    let points = mesh.points();
    let point_size = is_mesh && mesh.planes.contains(&MeshShaderInfo::POINT_SIZE_PLANE);
    let mut generics: BTreeMap<i32, InstHandle> = BTreeMap::new();
    let mut prim_generics: BTreeMap<i32, InstHandle> = BTreeMap::new();

    if is_mesh {
        let per_vertex = if point_size {
            context.module.type_struct(true, &[t_vec4, t_f32])
        } else {
            context.module.type_struct(true, &[t_vec4])
        };
        context.module.decorate(per_vertex, Decoration::Block, &[]);
        context.module.member_decorate(
            per_vertex,
            0,
            Decoration::BuiltIn,
            &[SpvOperand::U32(BuiltIn::Position as u32)],
        );
        // Invariant under relaxed precision, matching vertex stage gl_Position (`Declarations.cs`).
        if context.host_capabilities.reduced_precision {
            context
                .module
                .member_decorate(per_vertex, 0, Decoration::Invariant, &[]);
        }
        if point_size {
            context.module.member_decorate(
                per_vertex,
                1,
                Decoration::BuiltIn,
                &[SpvOperand::U32(BuiltIn::PointSize as u32)],
            );
        }

        let max_v = u32_const(context, mesh.max_vertices as u32);
        let pos_arr_ty = context.module.type_array(per_vertex, max_v, false);
        let pos_ptr_ty = context
            .module
            .type_pointer(StorageClass::Output, pos_arr_ty);
        pos_var = context
            .module
            .variable(pos_ptr_ty, StorageClass::Output, None);
        context.module.name(pos_var, "mesh_position");
        context.module.add_global_variable(pos_var)?;
        io.push(pos_var);

        for g in mesh.vertex_locations() {
            let max_v = u32_const(context, mesh.max_vertices as u32);
            let arr_ty = context.module.type_array(t_vec4, max_v, false);
            let ptr_ty = context.module.type_pointer(StorageClass::Output, arr_ty);
            let v = context.module.variable(ptr_ty, StorageClass::Output, None);
            context
                .module
                .decorate(v, Decoration::Location, &[SpvOperand::U32(g as u32)]);
            context.module.name(v, &format!("mesh_out{g}"));
            context.module.add_global_variable(v)?;
            generics.insert(g, v);
            io.push(v);
        }

        for g in mesh.primitive_locations() {
            let max_p = u32_const(context, mesh.max_primitives as u32);
            let arr_ty = context.module.type_array(t_vec4, max_p, false);
            let ptr_ty = context.module.type_pointer(StorageClass::Output, arr_ty);
            let v = context.module.variable(ptr_ty, StorageClass::Output, None);
            context
                .module
                .decorate(v, Decoration::Location, &[SpvOperand::U32(g as u32)]);
            context.module.decorate(v, Decoration::PerPrimitiveEXT, &[]);
            context.module.name(v, &format!("mesh_prim{g}"));
            context.module.add_global_variable(v)?;
            prim_generics.insert(g, v);
            io.push(v);
        }

        let max_p = u32_const(context, mesh.max_primitives as u32);
        let idx_elem = if points { t_u32 } else { t_uvec3 };
        let idx_arr_ty = context.module.type_array(idx_elem, max_p, false);
        let idx_ptr_ty = context
            .module
            .type_pointer(StorageClass::Output, idx_arr_ty);
        idx_var = context
            .module
            .variable(idx_ptr_ty, StorageClass::Output, None);
        let idx_builtin = if points {
            BuiltIn::PrimitivePointIndicesEXT
        } else {
            BuiltIn::PrimitiveTriangleIndicesEXT
        };
        context.module.decorate(
            idx_var,
            Decoration::BuiltIn,
            &[SpvOperand::U32(idx_builtin as u32)],
        );
        context.module.add_global_variable(idx_var)?;
        io.push(idx_var);

        if points {
            let max_p = u32_const(context, mesh.max_primitives as u32);
            let cull_arr_ty = context.module.type_array(t_bool, max_p, false);
            let cull_ptr_ty = context
                .module
                .type_pointer(StorageClass::Output, cull_arr_ty);
            cull_var = context
                .module
                .variable(cull_ptr_ty, StorageClass::Output, None);
            context.module.decorate(
                cull_var,
                Decoration::BuiltIn,
                &[SpvOperand::U32(BuiltIn::CullPrimitiveEXT as u32)],
            );
            context
                .module
                .decorate(cull_var, Decoration::PerPrimitiveEXT, &[]);
            context.module.add_global_variable(cull_var)?;
            io.push(cull_var);
        }
    }

    let gl_depth = if is_mesh && mesh.gl_depth_spec_id >= 0 {
        let spec = context.module.declare_spec_constant_false(t_bool);
        context.module.decorate(
            spec,
            Decoration::SpecId,
            &[SpvOperand::U32(mesh.gl_depth_spec_id as u32)],
        );
        context.module.name(spec, "dm_gl_depth");
        Some(spec)
    } else {
        None
    };

    // Plane copy in Workgroup memory when it fits within `MESH_SHARED_BUDGET` (28 KB),
    // avoiding huge per-plane guarded chains into outputs that exhaust Qualcomm's compiler.
    let vertex_slots = mesh.planes.len() as i32;
    let prim_slots = mesh.primitive_planes.len() as i32;
    let copy_bytes = 4 * (mesh.max_vertices * vertex_slots + mesh.max_primitives * prim_slots);
    let payload_bytes = if mesh.payload_memory_id >= 0 {
        4 * mesh.payload_words
    } else {
        0
    };
    let copied = is_mesh
        && context.has_mesh_plane_store()
        && shared_bytes(context) + copy_bytes + payload_bytes <= MESH_SHARED_BUDGET;

    let vertex_copy = if copied && vertex_slots != 0 {
        let len = u32_const(context, (mesh.max_vertices * vertex_slots) as u32);
        let arr_ty = context.module.type_array(t_u32, len, false);
        let ptr_ty = context.module.type_pointer(StorageClass::Workgroup, arr_ty);
        let var = context
            .module
            .variable(ptr_ty, StorageClass::Workgroup, None);
        context.module.name(var, "mesh_vertex_copy");
        context.module.add_global_variable(var)?;
        Some(var)
    } else {
        None
    };

    let prim_copy = if copied && prim_slots != 0 {
        let len = u32_const(context, (mesh.max_primitives * prim_slots) as u32);
        let arr_ty = context.module.type_array(t_u32, len, false);
        let ptr_ty = context.module.type_pointer(StorageClass::Workgroup, arr_ty);
        let var = context
            .module
            .variable(ptr_ty, StorageClass::Workgroup, None);
        context.module.name(var, "mesh_primitive_copy");
        context.module.add_global_variable(var)?;
        Some(var)
    } else {
        None
    };

    let zw =
        if !copied && gl_depth.is_some() && mesh.planes.contains(&2) && mesh.planes.contains(&3) {
            let len = u32_const(context, (mesh.max_vertices as u32) * 2);
            let arr_ty = context.module.type_array(t_u32, len, false);
            let ptr_ty = context.module.type_pointer(StorageClass::Workgroup, arr_ty);
            let var = context
                .module
                .variable(ptr_ty, StorageClass::Workgroup, None);
            context.module.name(var, "mesh_position_zw");
            context.module.add_global_variable(var)?;
            Some(var)
        } else {
            None
        };

    let (_, body) = context.get_function(0)?;
    let wrapper_fn_ty = context.module.type_function(t_void, &[]);
    let wrapper = context
        .module
        .function(t_void, FunctionControlMask::MASK_NONE, wrapper_fn_ty);
    context.module.name(wrapper, "main");
    context.module.add_function(wrapper)?;
    let entry_label = context.module.new_label();
    context.module.add_label(entry_label)?;

    let lid = context.module.load(t_u32, lid_var, None, &[]);
    let u0 = u32_const(context, 0);
    let first = context.module.i_equal(t_bool, lid, u0);
    let f0 = context.module.constant_f32(t_f32, 0.0);
    let f1 = context.module.constant_f32(t_f32, 1.0);
    let init = context.module.constant_composite(t_vec4, &[f0, f0, f0, f1]);

    if mesh.is_task {
        let payload_var = payload.ok_or_else(|| {
            XlateError::Internal("Task shader has no declared task payload memory.".to_string())
        })?;
        emit_guarded(context, first, |ctx| {
            let u1 = u32_const(ctx, 1);
            let u0 = u32_const(ctx, 0);
            let ptr = ctx.module.access_chain(p_payload, payload_var, &[u1]);
            ctx.module.store(ptr, u0, None, &[]);
            Ok(())
        })?;
    } else {
        let max_v = u32_const(context, mesh.max_vertices as u32);
        let max_p = u32_const(context, mesh.max_primitives as u32);
        context.module.set_mesh_outputs_ext(max_v, max_p);

        let prims = context
            .shared_memories
            .get(&mesh.primitive_memory_id)
            .copied()
            .ok_or_else(|| {
                XlateError::Internal(format!(
                    "Mesh primitive shared memory {} was not declared.",
                    mesh.primitive_memory_id
                ))
            })?;
        emit_guarded(context, first, |ctx| {
            let u3 = u32_const(ctx, 3);
            let u0 = u32_const(ctx, 0);
            let ptr = ctx.module.access_chain(p_wg, prims, &[u3]);
            ctx.module.store(ptr, u0, None, &[]);
            Ok(())
        })?;

        if let Some(copy) = vertex_copy {
            emit_init_copy(
                context,
                threads,
                lid,
                p_wg,
                copy,
                mesh.max_vertices,
                &mesh.planes,
            )?;
        }

        if let Some(copy) = prim_copy {
            emit_init_copy(
                context,
                threads,
                lid,
                p_wg,
                copy,
                mesh.max_primitives,
                &mesh.primitive_planes,
            )?;
        }

        // Without the plane copy, initialize outputs to `(0, 0, 0, 1)` when not all components
        // are covered by the declared planes, plus all per-primitive outputs.
        let pos_full = (0..4).all(|c| mesh.planes.contains(&c));
        let vertex_init: Vec<InstHandle> = generics
            .iter()
            .filter(|(&g, _)| !(0..4).all(|c| mesh.planes.contains(&(4 + 4 * g + c))))
            .map(|(_, &v)| v)
            .collect();
        if !copied && (!vertex_init.is_empty() || !pos_full) {
            emit_for_each(context, threads, lid, mesh.max_vertices, |ctx, v| {
                if !pos_full {
                    let u0 = u32_const(ctx, 0);
                    let ptr = ctx.module.access_chain(p_out_vec4, pos_var, &[v, u0]);
                    ctx.module.store(ptr, init, None, &[]);
                }
                for &g in &vertex_init {
                    let ptr = ctx.module.access_chain(p_out_vec4, g, &[v]);
                    ctx.module.store(ptr, init, None, &[]);
                }
                Ok(())
            })?;
        }

        if let Some(zw_var) = zw {
            emit_for_each(context, threads, lid, mesh.max_vertices, |ctx, v| {
                let u2 = u32_const(ctx, 2);
                let u1 = u32_const(ctx, 1);
                let u0 = u32_const(ctx, 0);
                let u_one_f32 = u32_const(ctx, 0x3f80_0000);
                let e = ctx.module.i_mul(t_u32, v, u2);
                let p0 = ctx.module.access_chain(p_wg, zw_var, &[e]);
                ctx.module.store(p0, u0, None, &[]);
                let e1 = ctx.module.i_add(t_u32, e, u1);
                let p1 = ctx.module.access_chain(p_wg, zw_var, &[e1]);
                ctx.module.store(p1, u_one_f32, None, &[]);
                Ok(())
            })?;
        }

        if !copied && !prim_generics.is_empty() {
            let prim_vars: Vec<InstHandle> = prim_generics.values().copied().collect();
            emit_for_each(context, threads, lid, mesh.max_primitives, |ctx, t| {
                for &g in &prim_vars {
                    let ptr = ctx.module.access_chain(p_out_vec4, g, &[t]);
                    ctx.module.store(ptr, init, None, &[]);
                }
                Ok(())
            })?;
        }
    }

    emit_barrier(context);
    context.module.function_call(t_void, body, &[]);
    emit_barrier(context);

    if mesh.is_task {
        let payload_var = payload.ok_or_else(|| {
            XlateError::Internal("Task shader has no declared task payload memory.".to_string())
        })?;
        let u1 = u32_const(context, 1);
        let ptr = context.module.access_chain(p_payload, payload_var, &[u1]);
        let count = context.module.load(t_u32, ptr, None, &[]);
        let max_wg = u32_const(context, MAX_MESH_WORKGROUPS);
        let in_bounds = context.module.u_less_than(t_bool, count, max_wg);
        let clamped = context.module.select(t_u32, in_bounds, count, max_wg);
        context
            .module
            .emit_mesh_tasks_ext(clamped, u1, u1, Some(payload_var));
    } else {
        let prims = context
            .shared_memories
            .get(&mesh.primitive_memory_id)
            .copied()
            .ok_or_else(|| {
                XlateError::Internal(format!(
                    "Mesh primitive shared memory {} was not declared.",
                    mesh.primitive_memory_id
                ))
            })?;
        let u3 = u32_const(context, 3);
        let prim_count_ptr = context.module.access_chain(p_wg, prims, &[u3]);
        let prim_count = context.module.load(t_u32, prim_count_ptr, None, &[]);
        let p_out_uvec3 = context.module.type_pointer(StorageClass::Output, t_uvec3);
        let last_vertex = u32_const(context, (mesh.max_vertices - 1) as u32);

        let load_index = |ctx: &mut CodeGenContext<'_>, word: InstHandle| -> InstHandle {
            let mask = u32_const(ctx, (mesh.primitive_words - 1) as u32);
            let w = ctx.module.bitwise_and(t_u32, word, mask);
            let ptr = ctx.module.access_chain(p_wg, prims, &[w]);
            let b = ctx.module.load(t_u32, ptr, None, &[]);
            let max_v = u32_const(ctx, mesh.max_vertices as u32);
            let ok = ctx.module.u_less_than(t_bool, b, max_v);
            ctx.module.select(t_u32, ok, b, last_vertex)
        };

        emit_for_each(context, threads, lid, mesh.max_primitives, |ctx, t| {
            if points {
                let used = ctx.module.u_less_than(t_bool, t, prim_count);
                let u4 = u32_const(ctx, 4);
                let u0 = u32_const(ctx, 0);
                let at = ctx.module.i_add(t_u32, t, u4);
                let idx_val = load_index(ctx, at);
                let sel_idx = ctx.module.select(t_u32, used, idx_val, u0);
                let p_out_u32 = ctx.module.type_pointer(StorageClass::Output, t_u32);
                let idx_ptr = ctx.module.access_chain(p_out_u32, idx_var, &[t]);
                ctx.module.store(idx_ptr, sel_idx, None, &[]);

                let p_out_bool = ctx.module.type_pointer(StorageClass::Output, t_bool);
                let cull_ptr = ctx.module.access_chain(p_out_bool, cull_var, &[t]);
                let culled = ctx.module.logical_not(t_bool, used);
                ctx.module.store(cull_ptr, culled, None, &[]);
                return Ok(());
            }

            let u3 = u32_const(ctx, 3);
            let u4 = u32_const(ctx, 4);
            let u1 = u32_const(ctx, 1);
            let u2 = u32_const(ctx, 2);
            let u0 = u32_const(ctx, 0);
            let t3 = ctx.module.i_mul(t_u32, t, u3);
            let a = ctx.module.i_add(t_u32, t3, u4);
            let a1 = ctx.module.i_add(t_u32, a, u1);
            let a2 = ctx.module.i_add(t_u32, a, u2);
            let i0 = load_index(ctx, a);
            let i1 = load_index(ctx, a1);
            let i2 = load_index(ctx, a2);
            let tri = ctx.module.composite_construct(t_uvec3, &[i0, i1, i2]);
            let degen = ctx.module.constant_composite(t_uvec3, &[u0, u0, u0]);
            let used = ctx.module.u_less_than(t_bool, t, prim_count);
            let tri = ctx.module.select(t_uvec3, used, tri, degen);
            let ptr = ctx.module.access_chain(p_out_uvec3, idx_var, &[t]);
            ctx.module.store(ptr, tri, None, &[]);
            Ok(())
        })?;

        // Direct-store GL depth rewrite (`z' = fma(z, 0.5, w * 0.5)` when `gl_depth` is true).
        if let (Some(zw_var), Some(gl_depth_const)) = (zw, gl_depth) {
            let half = context.module.constant_f32(t_f32, 0.5);
            emit_for_each(context, threads, lid, mesh.max_vertices, |ctx, v| {
                let u2 = u32_const(ctx, 2);
                let u1 = u32_const(ctx, 1);
                let u0 = u32_const(ctx, 0);
                let e = ctx.module.i_mul(t_u32, v, u2);
                let pz = ctx.module.access_chain(p_wg, zw_var, &[e]);
                let raw_z = ctx.module.load(t_u32, pz, None, &[]);
                let z = ctx.module.bitcast(t_f32, raw_z);
                let e1 = ctx.module.i_add(t_u32, e, u1);
                let pw = ctx.module.access_chain(p_wg, zw_var, &[e1]);
                let raw_w = ctx.module.load(t_u32, pw, None, &[]);
                let w = ctx.module.bitcast(t_f32, raw_w);
                let w_half = ctx.module.f_mul(t_f32, w, half);
                let z_gl = ctx.module.glsl_fma(t_f32, z, half, w_half);
                let z_final = ctx.module.select(t_f32, gl_depth_const, z_gl, z);
                let out_ptr = ctx.module.access_chain(p_out_f32, pos_var, &[v, u0, u2]);
                ctx.module.store(out_ptr, z_final, None, &[]);
                Ok(())
            })?;
        }

        // Copy-out from the Workgroup plane copy into outputs (once per vertex / primitive).
        if copied {
            let depth = gl_depth.is_some() && mesh.planes.contains(&2) && mesh.planes.contains(&3);
            emit_for_each(context, threads, lid, mesh.max_vertices, |ctx, v| {
                let v_slots = u32_const(ctx, vertex_slots as u32);
                let b = ctx.module.i_mul(t_u32, v, v_slots);
                let pos = if depth {
                    let x = read_plane_component(ctx, p_wg, vertex_copy, &mesh.planes, b, 0);
                    let y = read_plane_component(ctx, p_wg, vertex_copy, &mesh.planes, b, 1);
                    let z = read_plane_component(ctx, p_wg, vertex_copy, &mesh.planes, b, 2);
                    let w = read_plane_component(ctx, p_wg, vertex_copy, &mesh.planes, b, 3);
                    let half = ctx.module.constant_f32(t_f32, 0.5);
                    let w_half = ctx.module.f_mul(t_f32, w, half);
                    let z_gl = ctx.module.glsl_fma(t_f32, z, half, w_half);
                    let gl_depth_const = gl_depth.unwrap_or(InstHandle::NONE);
                    let z = ctx.module.select(t_f32, gl_depth_const, z_gl, z);
                    ctx.module.composite_construct(t_vec4, &[x, y, z, w])
                } else {
                    read_plane_vec4(ctx, p_wg, vertex_copy, &mesh.planes, b, 0)
                };

                let u0 = u32_const(ctx, 0);
                let pos_ptr = ctx.module.access_chain(p_out_vec4, pos_var, &[v, u0]);
                ctx.module.store(pos_ptr, pos, None, &[]);
                if point_size {
                    let u1 = u32_const(ctx, 1);
                    let ps_ptr = ctx.module.access_chain(p_out_f32, pos_var, &[v, u1]);
                    let ps = read_plane_component(
                        ctx,
                        p_wg,
                        vertex_copy,
                        &mesh.planes,
                        b,
                        MeshShaderInfo::POINT_SIZE_PLANE,
                    );
                    ctx.module.store(ps_ptr, ps, None, &[]);
                }

                for (&g, &output) in &generics {
                    let val = read_plane_vec4(ctx, p_wg, vertex_copy, &mesh.planes, b, 4 + 4 * g);
                    let ptr = ctx.module.access_chain(p_out_vec4, output, &[v]);
                    ctx.module.store(ptr, val, None, &[]);
                }
                Ok(())
            })?;

            if !prim_generics.is_empty() {
                emit_for_each(context, threads, lid, mesh.max_primitives, |ctx, t| {
                    let p_slots = u32_const(ctx, prim_slots as u32);
                    let b = ctx.module.i_mul(t_u32, t, p_slots);
                    for (&g, &output) in &prim_generics {
                        let val = read_plane_vec4(
                            ctx,
                            p_wg,
                            prim_copy,
                            &mesh.primitive_planes,
                            b,
                            4 + 4 * g,
                        );
                        let ptr = ctx.module.access_chain(p_out_vec4, output, &[t]);
                        ctx.module.store(ptr, val, None, &[]);
                    }
                    Ok(())
                })?;
            }
        }

        context.module.ret();
    }

    context.module.function_end();

    // Emit the `mesh_plane_store(word, value)` helper function body when the shader writes planes.
    if is_mesh && context.has_mesh_plane_store() {
        let store = context.mesh_plane_store();
        context.module.name(store, "mesh_plane_store");
        context.module.add_function(store)?;
        let word = context.module.function_parameter(t_u32);
        let value = context.module.function_parameter(t_u32);
        let store_label = context.module.new_label();
        context.module.add_label(store_label)?;
        let f = context.module.bitcast(t_f32, value);

        let prim_base = u32_const(context, mesh.primitive_base_word() as u32);
        let is_vertex = context.module.u_less_than(t_bool, word, prim_base);

        if copied {
            if let Some(copy) = vertex_copy {
                emit_guarded(context, is_vertex, |ctx| {
                    emit_store_to_copy(
                        ctx,
                        p_wg,
                        word,
                        value,
                        mesh.vertex_chunk_words(),
                        mesh.max_vertices,
                        vertex_slots,
                        copy,
                    )
                })?;
            }

            if let Some(copy) = prim_copy {
                let is_prim = context.module.logical_not(t_bool, is_vertex);
                emit_guarded(context, is_prim, |ctx| {
                    let prim_base = u32_const(ctx, mesh.primitive_base_word() as u32);
                    let w = ctx.module.i_sub(t_u32, word, prim_base);
                    emit_store_to_copy(
                        ctx,
                        p_wg,
                        w,
                        value,
                        mesh.primitive_chunk_words(),
                        mesh.max_primitives,
                        prim_slots,
                        copy,
                    )
                })?;
            }
        } else {
            emit_guarded(context, is_vertex, |ctx| {
                emit_scatter(
                    ctx,
                    word,
                    mesh.vertex_chunk_words(),
                    mesh.max_vertices,
                    &mesh.planes,
                    |ctx, v, plane| {
                        let ptr = if plane == MeshShaderInfo::POINT_SIZE_PLANE {
                            let u1 = u32_const(ctx, 1);
                            ctx.module.access_chain(p_out_f32, pos_var, &[v, u1])
                        } else if plane < 4 {
                            let u0 = u32_const(ctx, 0);
                            let comp = u32_const(ctx, plane as u32);
                            ctx.module.access_chain(p_out_f32, pos_var, &[v, u0, comp])
                        } else {
                            let g = (plane - 4) >> 2;
                            let gen_var = generics.get(&g).copied().ok_or_else(|| {
                                XlateError::Internal(format!(
                                    "Mesh per-vertex generic output location {g} was not declared."
                                ))
                            })?;
                            let comp = u32_const(ctx, (plane & 3) as u32);
                            ctx.module.access_chain(p_out_f32, gen_var, &[v, comp])
                        };
                        ctx.module.store(ptr, f, None, &[]);

                        if let Some(zw_var) = zw {
                            if plane == 2 || plane == 3 {
                                let u2 = u32_const(ctx, 2);
                                let off = u32_const(ctx, (plane - 2) as u32);
                                let v2 = ctx.module.i_mul(t_u32, v, u2);
                                let idx = ctx.module.i_add(t_u32, v2, off);
                                let zw_ptr = ctx.module.access_chain(p_wg, zw_var, &[idx]);
                                ctx.module.store(zw_ptr, value, None, &[]);
                            }
                        }
                        Ok(())
                    },
                )
            })?;

            if !mesh.primitive_planes.is_empty() {
                let is_prim = context.module.logical_not(t_bool, is_vertex);
                emit_guarded(context, is_prim, |ctx| {
                    let prim_base = u32_const(ctx, mesh.primitive_base_word() as u32);
                    let w = ctx.module.i_sub(t_u32, word, prim_base);
                    emit_scatter(
                        ctx,
                        w,
                        mesh.primitive_chunk_words(),
                        mesh.max_primitives,
                        &mesh.primitive_planes,
                        |ctx, t, plane| {
                            if plane != MeshShaderInfo::NO_OUTPUT {
                                let g = (plane - 4) >> 2;
                                let gen_var = prim_generics.get(&g).copied().ok_or_else(|| {
                                    XlateError::Internal(format!(
                                        "Mesh per-primitive generic output location {g} was not declared."
                                    ))
                                })?;
                                let comp = u32_const(ctx, (plane & 3) as u32);
                                let ptr = ctx.module.access_chain(p_out_f32, gen_var, &[t, comp]);
                                ctx.module.store(ptr, f, None, &[]);
                            }
                            Ok(())
                        },
                    )
                })?;
            }
        }

        context.module.ret();
        context.module.function_end();
    }

    // SPIR-V 1.4: entry point interface must list every global variable, not only inputs/outputs.
    let globals: Vec<InstHandle> = context.module.global_variables().to_vec();
    for global in globals {
        if !io.contains(&global) {
            io.push(global);
        }
    }

    let exec_model = if mesh.is_task {
        ExecutionModel::TaskEXT
    } else {
        ExecutionModel::MeshEXT
    };
    context
        .module
        .add_entry_point(exec_model, wrapper, "main", &io);
    context.module.add_execution_mode(
        wrapper,
        ExecutionMode::LocalSize,
        &[
            SpvOperand::U32(context.definitions.compute_local_size_x as u32),
            SpvOperand::U32(context.definitions.compute_local_size_y as u32),
            SpvOperand::U32(context.definitions.compute_local_size_z as u32),
        ],
    );

    if is_mesh {
        context.module.add_execution_mode(
            wrapper,
            ExecutionMode::OutputVertices,
            &[SpvOperand::U32(mesh.max_vertices as u32)],
        );
        context.module.add_execution_mode(
            wrapper,
            ExecutionMode::OutputPrimitivesEXT,
            &[SpvOperand::U32(mesh.max_primitives as u32)],
        );
        let topo_mode = if points {
            ExecutionMode::OutputPoints
        } else {
            ExecutionMode::OutputTrianglesEXT
        };
        context.module.add_execution_mode(wrapper, topo_mode, &[]);
    }

    Ok(())
}

fn emit_init_copy(
    context: &mut CodeGenContext<'_>,
    threads: u32,
    lid: InstHandle,
    p_wg: InstHandle,
    copy: InstHandle,
    count: i32,
    codes: &[i32],
) -> XlateResult<()> {
    let t_u32 = context.type_u32();
    emit_for_each(context, threads, lid, count, |ctx, i| {
        let len = u32_const(ctx, codes.len() as u32);
        let b = ctx.module.i_mul(t_u32, i, len);
        for (n, &code) in codes.iter().enumerate() {
            let bits = if default_component(code) == 1.0 {
                0x3f80_0000u32
            } else {
                0u32
            };
            let idx = if n == 0 {
                b
            } else {
                let offset = u32_const(ctx, n as u32);
                ctx.module.i_add(t_u32, b, offset)
            };
            let ptr = ctx.module.access_chain(p_wg, copy, &[idx]);
            let val = u32_const(ctx, bits);
            ctx.module.store(ptr, val, None, &[]);
        }
        Ok(())
    })
}

fn read_plane_component(
    context: &mut CodeGenContext<'_>,
    p_wg: InstHandle,
    copy: Option<InstHandle>,
    codes: &[i32],
    base: InstHandle,
    code: i32,
) -> InstHandle {
    let t_f32 = context.type_fp32();
    let t_u32 = context.type_u32();
    let Some(n) = codes.iter().position(|&c| c == code) else {
        return context.module.constant_f32(t_f32, default_component(code));
    };
    let Some(copy_var) = copy else {
        return context.module.constant_f32(t_f32, default_component(code));
    };
    let idx = if n == 0 {
        base
    } else {
        let offset = u32_const(context, n as u32);
        context.module.i_add(t_u32, base, offset)
    };
    let ptr = context.module.access_chain(p_wg, copy_var, &[idx]);
    let raw = context.module.load(t_u32, ptr, None, &[]);
    context.module.bitcast(t_f32, raw)
}

fn read_plane_vec4(
    context: &mut CodeGenContext<'_>,
    p_wg: InstHandle,
    copy: Option<InstHandle>,
    codes: &[i32],
    base: InstHandle,
    code0: i32,
) -> InstHandle {
    let t_f32 = context.type_fp32();
    let t_vec4 = context.module.type_vector(t_f32, 4);
    let c0 = read_plane_component(context, p_wg, copy, codes, base, code0);
    let c1 = read_plane_component(context, p_wg, copy, codes, base, code0 + 1);
    let c2 = read_plane_component(context, p_wg, copy, codes, base, code0 + 2);
    let c3 = read_plane_component(context, p_wg, copy, codes, base, code0 + 3);
    context
        .module
        .composite_construct(t_vec4, &[c0, c1, c2, c3])
}

#[allow(clippy::too_many_arguments)]
fn emit_store_to_copy(
    context: &mut CodeGenContext<'_>,
    p_wg: InstHandle,
    w: InstHandle,
    value: InstHandle,
    chunk_words: i32,
    count: i32,
    slots: i32,
    copy: InstHandle,
) -> XlateResult<()> {
    let t_u32 = context.type_u32();
    let t_bool = context.type_bool();
    let c_chunk = u32_const(context, chunk_words as u32);
    let c_32 = u32_const(context, 32);
    let c_31 = u32_const(context, 31);
    let c_5 = u32_const(context, 5);
    let rem = context.module.u_mod(t_u32, w, c_chunk);
    let div = context.module.u_div(t_u32, w, c_chunk);
    let mul32 = context.module.i_mul(t_u32, div, c_32);
    let lane = context.module.bitwise_and(t_u32, rem, c_31);
    let index = context.module.i_add(t_u32, mul32, lane);
    let bound = u32_const(context, count as u32);
    let in_bounds = context.module.u_less_than(t_bool, index, bound);

    emit_guarded(context, in_bounds, |ctx| {
        let c_slots = u32_const(ctx, slots as u32);
        let base = ctx.module.i_mul(t_u32, index, c_slots);
        let plane = ctx.module.shift_right_logical(t_u32, rem, c_5);
        let elem = ctx.module.i_add(t_u32, base, plane);
        let ptr = ctx.module.access_chain(p_wg, copy, &[elem]);
        ctx.module.store(ptr, value, None, &[]);
        Ok(())
    })
}

fn emit_scatter<F>(
    context: &mut CodeGenContext<'_>,
    w: InstHandle,
    chunk_words: i32,
    count: i32,
    planes: &[i32],
    mut target: F,
) -> XlateResult<()>
where
    F: FnMut(&mut CodeGenContext<'_>, InstHandle, i32) -> XlateResult<()>,
{
    if chunk_words == 0 {
        return Ok(());
    }

    let t_u32 = context.type_u32();
    let t_bool = context.type_bool();
    let c_chunk = u32_const(context, chunk_words as u32);
    let c_32 = u32_const(context, 32);
    let c_31 = u32_const(context, 31);
    let c_5 = u32_const(context, 5);
    let rem = context.module.u_mod(t_u32, w, c_chunk);
    let plane = context.module.shift_right_logical(t_u32, rem, c_5);
    let div = context.module.u_div(t_u32, w, c_chunk);
    let mul32 = context.module.i_mul(t_u32, div, c_32);
    let lane = context.module.bitwise_and(t_u32, rem, c_31);
    let index = context.module.i_add(t_u32, mul32, lane);
    let bound = u32_const(context, count as u32);
    let in_bounds = context.module.u_less_than(t_bool, index, bound);

    emit_guarded(context, in_bounds, |ctx| {
        for (n, &plane_code) in planes.iter().enumerate() {
            let p_const = u32_const(ctx, n as u32);
            let is_plane = ctx.module.i_equal(t_bool, plane, p_const);
            emit_guarded(ctx, is_plane, |ctx| target(ctx, index, plane_code))?;
        }
        Ok(())
    })
}

#[cfg(test)]
#[path = "mesh_entry_tests.rs"]
mod tests;
