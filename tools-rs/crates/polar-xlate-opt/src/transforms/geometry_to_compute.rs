// SPDX-License-Identifier: MIT
//! Geometry-as-compute lowering transform pass (`GeometryToCompute.cs`).

use polar_xlate_emit::{ResourceManager, ShaderDefinitions};
use polar_xlate_ir::{
    FeatureFlags, GpuAccessor, Instruction, IoVariable, IrArena, NodeId, OperandId, ShaderStage,
    StorageKind, TargetLanguage, VertexInfoBufferField,
};

use crate::opt::utils;

use super::vertex_to_compute::try_get_io_offset;
use super::TransformContext;

#[inline]
pub fn is_enabled(
    _gpu_accessor: &dyn GpuAccessor,
    _stage: ShaderStage,
    _target_language: TargetLanguage,
    used_features: FeatureFlags,
) -> bool {
    used_features.contains(FeatureFlags::VTG_AS_COMPUTE)
}

/// Lower geometry-shader `EmitVertex`, `EndPrimitive`, inputs, and outputs into compute storage
/// and local-memory operations (`GeometryToCompute.RunPass`).
pub fn run_pass(ctx: &mut TransformContext<'_>, node: NodeId) -> NodeId {
    if ctx.definitions.stage != ShaderStage::Geometry {
        return node;
    }

    let Some((inst, storage_kind, dest, sources)) = ctx
        .arena
        .op(node)
        .map(|op| (op.inst, op.storage_kind, op.dest(), op.sources.clone()))
    else {
        return node;
    };

    let mut new_node = node;

    match inst {
        Instruction::EMIT_VERTEX => {
            new_node = generate_emit_vertex(ctx.arena, ctx.definitions, ctx.resource_manager, node);
        }
        Instruction::END_PRIMITIVE => {
            new_node =
                generate_end_primitive(ctx.arena, ctx.definitions, ctx.resource_manager, node);
        }
        Instruction::LOAD => {
            if storage_kind == StorageKind::Input {
                let io_raw = sources
                    .first()
                    .and_then(|&s| ctx.arena.operand(s))
                    .map_or(0, |o| o.value);

                if let Some(input_offset) =
                    try_get_io_offset(ctx.arena, ctx.resource_manager, node, StorageKind::Input)
                {
                    let prim_vertex = if io_raw == IoVariable::UserDefined as i32 {
                        sources.get(2).copied().unwrap_or(OperandId::NONE)
                    } else {
                        sources.get(1).copied().unwrap_or(OperandId::NONE)
                    };
                    let vertex_elem_offset = generate_vertex_offset(
                        ctx.arena,
                        ctx.resource_manager,
                        node,
                        input_offset,
                        prim_vertex,
                    );
                    let sb_binding = ctx
                        .resource_manager
                        .reservations
                        .as_ref()
                        .map_or(0, |r| r.vertex_output_storage_buffer_binding);

                    ctx.arena.set_single_dest(node, OperandId::NONE);
                    let c_sb = ctx.arena.const_i32(sb_binding);
                    let c0 = ctx.arena.const_i32(0);
                    let ld = ctx.arena.alloc_storage_op(
                        Instruction::LOAD,
                        StorageKind::StorageBuffer,
                        dest,
                        &[c_sb, c0, vertex_elem_offset],
                    );
                    ctx.arena.insert_before(node, ld);
                    new_node = ld;
                } else if io_raw == IoVariable::InvocationId as i32 {
                    ctx.arena.set_single_dest(node, OperandId::NONE);
                    new_node = generate_invocation_id(ctx.arena, node, dest);
                } else if io_raw == IoVariable::PrimitiveId as i32 {
                    ctx.arena.set_single_dest(node, OperandId::NONE);
                    new_node =
                        generate_primitive_id(ctx.arena, ctx.resource_manager, node, dest, false);
                } else if matches!(
                    io_raw,
                    x if x == IoVariable::GlobalId as i32
                        || x == IoVariable::SubgroupEqMask as i32
                        || x == IoVariable::SubgroupGeMask as i32
                        || x == IoVariable::SubgroupGtMask as i32
                        || x == IoVariable::SubgroupLaneId as i32
                        || x == IoVariable::SubgroupLeMask as i32
                        || x == IoVariable::SubgroupLtMask as i32
                ) {
                    // Valid for geometry-as-compute.
                } else {
                    ctx.gpu_accessor
                        .log(&format!("Invalid input \"{io_raw}\"."));
                }
            } else if storage_kind == StorageKind::Output {
                if let Some(output_offset) =
                    try_get_io_offset(ctx.arena, ctx.resource_manager, node, StorageKind::Output)
                {
                    ctx.arena.set_single_dest(node, OperandId::NONE);
                    let mem = ctx
                        .arena
                        .const_i32(ctx.resource_manager.local_vertex_data_memory_id);
                    let off = ctx.arena.const_i32(output_offset);
                    let ld = ctx.arena.alloc_storage_op(
                        Instruction::LOAD,
                        StorageKind::LocalMemory,
                        dest,
                        &[mem, off],
                    );
                    ctx.arena.insert_before(node, ld);
                    new_node = ld;
                } else {
                    let io_raw = sources
                        .first()
                        .and_then(|&s| ctx.arena.operand(s))
                        .map_or(0, |o| o.value);
                    ctx.gpu_accessor
                        .log(&format!("Invalid output \"{io_raw}\"."));
                }
            }
        }
        Instruction::STORE if storage_kind == StorageKind::Output => {
            if let Some(output_offset) =
                try_get_io_offset(ctx.arena, ctx.resource_manager, node, StorageKind::Output)
            {
                let value = sources.last().copied().unwrap_or(OperandId::NONE);
                let mem = ctx
                    .arena
                    .const_i32(ctx.resource_manager.local_vertex_data_memory_id);
                let off = ctx.arena.const_i32(output_offset);
                let st = ctx.arena.alloc_storage_op(
                    Instruction::STORE,
                    StorageKind::LocalMemory,
                    OperandId::NONE,
                    &[mem, off, value],
                );
                ctx.arena.insert_before(node, st);
                new_node = st;
            } else {
                let io_raw = sources
                    .first()
                    .and_then(|&s| ctx.arena.operand(s))
                    .map_or(0, |o| o.value);
                ctx.gpu_accessor
                    .log(&format!("Invalid output \"{io_raw}\"."));
            }
        }
        _ => {}
    }

    if new_node != node {
        utils::delete_node(ctx.arena, node);
    }

    new_node
}

fn generate_emit_vertex(
    arena: &mut IrArena,
    definitions: &ShaderDefinitions,
    resource_manager: &ResourceManager,
    node: NodeId,
) -> NodeId {
    let Some(res) = resource_manager.reservations.as_ref() else {
        return node;
    };
    let vb_output_binding = res.geometry_vertex_output_storage_buffer_binding;
    let ib_output_binding = res.geometry_index_output_storage_buffer_binding;
    let stride = res.output_size_per_invocation;
    let geom_input_fixed = res.geometry_input_fixed;

    let output_prim_vertex = increment_local_memory(
        arena,
        node,
        resource_manager.local_geometry_output_vertex_count_memory_id,
    );
    let base_vertex_offset = generate_base_offset(
        arena,
        resource_manager,
        node,
        definitions.max_output_vertices * definitions.threads_per_input_primitive,
        definitions.threads_per_input_primitive,
    );
    let output_base_vertex = arena.local();
    let op_v = arena.alloc_op(
        Instruction::ADD,
        output_base_vertex,
        &[base_vertex_offset, output_prim_vertex],
    );
    arena.insert_before(node, op_v);

    let output_prim_index = increment_local_memory(
        arena,
        node,
        resource_manager.local_geometry_output_index_count_memory_id,
    );
    let base_index_offset = generate_base_offset(
        arena,
        resource_manager,
        node,
        definitions.get_geometry_output_index_buffer_stride(geom_input_fixed),
        definitions.threads_per_input_primitive,
    );
    let output_base_index = arena.local();
    let op_i = arena.alloc_op(
        Instruction::ADD,
        output_base_index,
        &[base_index_offset, output_prim_index],
    );
    arena.insert_before(node, op_i);

    let c_ib = arena.const_i32(ib_output_binding);
    let c0 = arena.const_i32(0);
    let st_ib = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::StorageBuffer,
        OperandId::NONE,
        &[c_ib, c0, output_base_index, output_base_vertex],
    );
    arena.insert_before(node, st_ib);

    let base_offset = arena.local();
    let c_stride = arena.const_i32(stride);
    let op_mul = arena.alloc_op(
        Instruction::MULTIPLY,
        base_offset,
        &[output_base_vertex, c_stride],
    );
    arena.insert_before(node, op_mul);

    let mut new_node = node;
    let c_vb = arena.const_i32(vb_output_binding);
    let c_lmem = arena.const_i32(resource_manager.local_vertex_data_memory_id);

    for offset in 0..stride {
        let vertex_offset = if offset > 0 {
            let vo = arena.local();
            let c_off = arena.const_i32(offset);
            let add = arena.alloc_op(Instruction::ADD, vo, &[base_offset, c_off]);
            arena.insert_before(node, add);
            vo
        } else {
            base_offset
        };

        let value = arena.local();
        let c_off = arena.const_i32(offset);
        let ld = arena.alloc_storage_op(
            Instruction::LOAD,
            StorageKind::LocalMemory,
            value,
            &[c_lmem, c_off],
        );
        arena.insert_before(node, ld);

        let st = arena.alloc_storage_op(
            Instruction::STORE,
            StorageKind::StorageBuffer,
            OperandId::NONE,
            &[c_vb, c0, vertex_offset, value],
        );
        arena.insert_before(node, st);
        new_node = st;
    }

    new_node
}

fn generate_end_primitive(
    arena: &mut IrArena,
    definitions: &ShaderDefinitions,
    resource_manager: &ResourceManager,
    node: NodeId,
) -> NodeId {
    let Some(res) = resource_manager.reservations.as_ref() else {
        return node;
    };
    let ib_output_binding = res.geometry_index_output_storage_buffer_binding;
    let geom_input_fixed = res.geometry_input_fixed;

    let output_prim_index = increment_local_memory(
        arena,
        node,
        resource_manager.local_geometry_output_index_count_memory_id,
    );
    let base_index_offset = generate_base_offset(
        arena,
        resource_manager,
        node,
        definitions.get_geometry_output_index_buffer_stride(geom_input_fixed),
        definitions.threads_per_input_primitive,
    );
    let output_base_index = arena.local();
    let op_i = arena.alloc_op(
        Instruction::ADD,
        output_base_index,
        &[base_index_offset, output_prim_index],
    );
    arena.insert_before(node, op_i);

    let c_ib = arena.const_i32(ib_output_binding);
    let c0 = arena.const_i32(0);
    let cm1 = arena.const_i32(-1);
    let st = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::StorageBuffer,
        OperandId::NONE,
        &[c_ib, c0, output_base_index, cm1],
    );
    arena.insert_before(node, st);
    st
}

fn generate_base_offset(
    arena: &mut IrArena,
    resource_manager: &ResourceManager,
    node: NodeId,
    stride: i32,
    threads_per_input_primitive: i32,
) -> OperandId {
    let primitive_id = arena.local();
    generate_primitive_id(arena, resource_manager, node, primitive_id, true);

    let base_offset = arena.local();
    let c_stride = arena.const_i32(stride);
    let op_b = arena.alloc_op(
        Instruction::MULTIPLY,
        base_offset,
        &[primitive_id, c_stride],
    );
    arena.insert_before(node, op_b);

    let invocation_id = arena.local();
    generate_invocation_id(arena, node, invocation_id);

    let inv_stride = if threads_per_input_primitive != 0 {
        stride / threads_per_input_primitive
    } else {
        stride
    };
    let invocation_offset = arena.local();
    let c_inv_stride = arena.const_i32(inv_stride);
    let op_inv = arena.alloc_op(
        Instruction::MULTIPLY,
        invocation_offset,
        &[invocation_id, c_inv_stride],
    );
    arena.insert_before(node, op_inv);

    let combined = arena.local();
    let op_add = arena.alloc_op(
        Instruction::ADD,
        combined,
        &[base_offset, invocation_offset],
    );
    arena.insert_before(node, op_add);
    combined
}

fn increment_local_memory(arena: &mut IrArena, node: NodeId, memory_id: i32) -> OperandId {
    let c_mem = arena.const_i32(memory_id);
    let old_value = arena.local();
    let ld = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::LocalMemory,
        old_value,
        &[c_mem],
    );
    arena.insert_before(node, ld);

    let new_value = arena.local();
    let c1 = arena.const_i32(1);
    let add = arena.alloc_op(Instruction::ADD, new_value, &[old_value, c1]);
    arena.insert_before(node, add);

    let st = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::LocalMemory,
        OperandId::NONE,
        &[c_mem, new_value],
    );
    arena.insert_before(node, st);
    old_value
}

fn generate_vertex_offset(
    arena: &mut IrArena,
    resource_manager: &ResourceManager,
    node: NodeId,
    element_offset: i32,
    prim_vertex: OperandId,
) -> OperandId {
    let (vertex_info_cb, input_size_per_invocation) =
        resource_manager.reservations.as_ref().map_or((0, 0), |r| {
            (
                r.vertex_info_constant_buffer_binding,
                r.input_size_per_invocation,
            )
        });

    let cb = arena.const_i32(vertex_info_cb);
    let f_vc = arena.const_i32(VertexInfoBufferField::VertexCounts as i32);
    let c0 = arena.const_i32(0);
    let vertex_count = arena.local();
    let ld_vc = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        vertex_count,
        &[cb, f_vc, c0],
    );
    arena.insert_before(node, ld_vc);

    let c_remap = arena.const_i32(resource_manager.local_topology_remap_memory_id);
    let prim_input_vertex = arena.local();
    let ld_remap = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::LocalMemory,
        prim_input_vertex,
        &[c_remap, prim_vertex],
    );
    arena.insert_before(node, ld_remap);

    let gid = arena.const_i32(IoVariable::GlobalId as i32);
    let c1 = arena.const_i32(1);
    let instance_index = arena.local();
    let ld_inst = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::Input,
        instance_index,
        &[gid, c1],
    );
    arena.insert_before(node, ld_inst);

    let base_vertex = arena.local();
    let op_bv = arena.alloc_op(
        Instruction::MULTIPLY,
        base_vertex,
        &[instance_index, vertex_count],
    );
    arena.insert_before(node, op_bv);

    let vertex_index = arena.local();
    let op_vi = arena.alloc_op(
        Instruction::ADD,
        vertex_index,
        &[base_vertex, prim_input_vertex],
    );
    arena.insert_before(node, op_vi);

    let c_in_stride = arena.const_i32(input_size_per_invocation);
    let vertex_base_offset = arena.local();
    let op_vbo = arena.alloc_op(
        Instruction::MULTIPLY,
        vertex_base_offset,
        &[vertex_index, c_in_stride],
    );
    arena.insert_before(node, op_vbo);

    if element_offset != 0 {
        let elem_off = arena.local();
        let c_elem = arena.const_i32(element_offset);
        let add = arena.alloc_op(Instruction::ADD, elem_off, &[vertex_base_offset, c_elem]);
        arena.insert_before(node, add);
        elem_off
    } else {
        vertex_base_offset
    }
}

fn generate_primitive_id(
    arena: &mut IrArena,
    resource_manager: &ResourceManager,
    node: NodeId,
    dest: OperandId,
    output_index: bool,
) -> NodeId {
    let (vertex_info_cb, geom_input_fixed) =
        resource_manager
            .reservations
            .as_ref()
            .map_or((0, false), |r| {
                (
                    r.vertex_info_constant_buffer_binding,
                    r.geometry_input_fixed,
                )
            });

    let gid = arena.const_i32(IoVariable::GlobalId as i32);
    let c0 = arena.const_i32(0);
    let c1 = arena.const_i32(1);

    if geom_input_fixed && !output_index {
        let local_id = arena.local();
        let ld_lid =
            arena.alloc_storage_op(Instruction::LOAD, StorageKind::Input, local_id, &[gid, c0]);
        arena.insert_before(node, ld_lid);

        let cb = arena.const_i32(vertex_info_cb);
        let f_gc = arena.const_i32(VertexInfoBufferField::GeometryCounts as i32);
        let prim_base = arena.local();
        let ld_pb = arena.alloc_storage_op(
            Instruction::LOAD,
            StorageKind::ConstantBuffer,
            prim_base,
            &[cb, f_gc, c1],
        );
        arena.insert_before(node, ld_pb);

        let add = arena.alloc_op(Instruction::ADD, dest, &[local_id, prim_base]);
        arena.insert_before(node, add);
        return add;
    }

    let cb = arena.const_i32(vertex_info_cb);
    let field = if geom_input_fixed {
        VertexInfoBufferField::GeometryCounts
    } else {
        VertexInfoBufferField::VertexCounts
    };
    let f_c = arena.const_i32(field as i32);
    let vertex_count = arena.local();
    let ld_vc = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        vertex_count,
        &[cb, f_c, c0],
    );
    arena.insert_before(node, ld_vc);

    let vertex_index = arena.local();
    let ld_vi = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::Input,
        vertex_index,
        &[gid, c0],
    );
    arena.insert_before(node, ld_vi);

    let instance_index = arena.local();
    let ld_ii = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::Input,
        instance_index,
        &[gid, c1],
    );
    arena.insert_before(node, ld_ii);

    let base_vertex = arena.local();
    let op_bv = arena.alloc_op(
        Instruction::MULTIPLY,
        base_vertex,
        &[instance_index, vertex_count],
    );
    arena.insert_before(node, op_bv);

    let add = arena.alloc_op(Instruction::ADD, dest, &[base_vertex, vertex_index]);
    arena.insert_before(node, add);
    add
}

fn generate_invocation_id(arena: &mut IrArena, node: NodeId, dest: OperandId) -> NodeId {
    let gid = arena.const_i32(IoVariable::GlobalId as i32);
    let c2 = arena.const_i32(2);
    let ld = arena.alloc_storage_op(Instruction::LOAD, StorageKind::Input, dest, &[gid, c2]);
    arena.insert_before(node, ld);
    ld
}
