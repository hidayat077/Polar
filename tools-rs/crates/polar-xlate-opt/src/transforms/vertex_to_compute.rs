// SPDX-License-Identifier: MIT
//! Vertex-as-compute lowering transform pass (`VertexToCompute.cs`).

use polar_xlate_emit::{ResourceManager, ResourceReservations};
use polar_xlate_ir::{
    FeatureFlags, GpuAccessor, Instruction, IoVariable, IrArena, NodeId, OperandId, SamplerType,
    ShaderStage, StorageKind, TargetLanguage, TextureFlags, TextureFormat, VertexInfoBufferField,
};

use crate::opt::utils;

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

/// Lower vertex-shader inputs and outputs into compute buffer/local-memory operations
/// (`VertexToCompute.RunPass`).
pub fn run_pass(ctx: &mut TransformContext<'_>, node: NodeId) -> NodeId {
    if ctx.definitions.stage != ShaderStage::Vertex {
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

    if inst == Instruction::LOAD && storage_kind == StorageKind::Input {
        let Some(io_raw) = sources
            .first()
            .and_then(|&s| ctx.arena.operand(s))
            .map(|o| o.value)
        else {
            return node;
        };

        if io_raw == IoVariable::BaseInstance as i32 {
            ctx.arena.set_single_dest(node, OperandId::NONE);
            new_node = generate_base_instance_load(ctx.arena, ctx.resource_manager, node, dest);
        } else if io_raw == IoVariable::BaseVertex as i32 {
            ctx.arena.set_single_dest(node, OperandId::NONE);
            new_node = generate_base_vertex_load(ctx.arena, ctx.resource_manager, node, dest);
        } else if io_raw == IoVariable::InstanceId as i32 {
            ctx.arena.set_single_dest(node, OperandId::NONE);
            new_node = generate_instance_id_load(ctx.arena, node, dest);
        } else if io_raw == IoVariable::InstanceIndex as i32 {
            ctx.arena.set_single_dest(node, OperandId::NONE);
            new_node = generate_instance_index_load(ctx.arena, ctx.resource_manager, node, dest);
        } else if io_raw == IoVariable::VertexId as i32 || io_raw == IoVariable::VertexIndex as i32
        {
            ctx.arena.set_single_dest(node, OperandId::NONE);
            new_node = generate_vertex_index_load(ctx.arena, ctx.resource_manager, node, dest);
        } else if io_raw == IoVariable::UserDefined as i32 && sources.len() >= 3 {
            let location = ctx.arena.operand(sources[1]).map_or(0, |o| o.value);
            let component = ctx.arena.operand(sources[2]).map_or(0, |o| o.value);
            let Some(res) = ctx.resource_manager.reservations.as_ref() else {
                return node;
            };
            let set_and_binding = res.get_vertex_buffer_texture_set_and_binding(location);

            if ctx.definitions.is_attribute_packed(location as usize) {
                let needs_sext_norm = ctx
                    .definitions
                    .is_attribute_packed_rgb10a2_signed(location as usize);
                ctx.arena.set_single_dest(node, OperandId::NONE);
                let temp = if needs_sext_norm {
                    ctx.arena.local()
                } else {
                    dest
                };
                let vertex_elem_offset =
                    generate_vertex_offset(ctx.arena, ctx.resource_manager, node, location, 0);

                let tex = ctx.arena.alloc_texture_op(
                    Instruction::TEXTURE_SAMPLE,
                    SamplerType::TEXTURE_BUFFER,
                    TextureFormat::Unknown,
                    TextureFlags::INT_COORDS,
                    set_and_binding.set_index,
                    set_and_binding.binding,
                    1 << component,
                    &[temp],
                    &[vertex_elem_offset],
                );
                ctx.arena.insert_before(node, tex);
                new_node = tex;

                if needs_sext_norm {
                    let sint = ctx.definitions.is_attribute_sint(location as usize);
                    let bits = if component == 3 { 2 } else { 10 };
                    copy_sign_extended_normalized(ctx.arena, node, bits, !sint, dest, temp);
                }
            } else {
                ctx.arena.set_single_dest(node, OperandId::NONE);
                let temp = if component > 0 {
                    ctx.arena.local()
                } else {
                    dest
                };
                let vertex_elem_offset = generate_vertex_offset(
                    ctx.arena,
                    ctx.resource_manager,
                    node,
                    location,
                    component,
                );

                let tex = ctx.arena.alloc_texture_op(
                    Instruction::TEXTURE_SAMPLE,
                    SamplerType::TEXTURE_BUFFER,
                    TextureFormat::Unknown,
                    TextureFlags::INT_COORDS,
                    set_and_binding.set_index,
                    set_and_binding.binding,
                    1,
                    &[temp],
                    &[vertex_elem_offset],
                );
                ctx.arena.insert_before(node, tex);
                new_node = tex;

                if component > 0 {
                    new_node = copy_masked(
                        ctx.arena,
                        ctx.resource_manager,
                        new_node,
                        location,
                        component,
                        dest,
                        temp,
                    );
                }
            }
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
            // Valid or expected for compute-emulated vertex shaders.
        } else {
            ctx.gpu_accessor
                .log(&format!("Invalid input \"{io_raw}\"."));
        }
    } else if inst == Instruction::LOAD && storage_kind == StorageKind::Output {
        if let Some(output_offset) = try_get_output_offset(ctx.arena, ctx.resource_manager, node) {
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
    } else if inst == Instruction::STORE && storage_kind == StorageKind::Output {
        if let Some(output_offset) = try_get_output_offset(ctx.arena, ctx.resource_manager, node) {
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

    if new_node != node {
        utils::delete_node(ctx.arena, node);
    }

    new_node
}

fn generate_vertex_offset(
    arena: &mut IrArena,
    resource_manager: &ResourceManager,
    node: NodeId,
    location: i32,
    component: i32,
) -> OperandId {
    let vertex_info_cb = resource_manager
        .reservations
        .as_ref()
        .map_or(0, |r| r.vertex_info_constant_buffer_binding);

    let vertex_id_vr = arena.local();
    generate_vertex_id_vertex_rate_load(arena, resource_manager, node, vertex_id_vr);

    let vertex_id_ir = arena.local();
    generate_vertex_id_instance_rate_load(arena, resource_manager, node, vertex_id_ir);

    let cb = arena.const_i32(vertex_info_cb);
    let f_offsets = arena.const_i32(VertexInfoBufferField::VertexOffsets as i32);
    let loc_c = arena.const_i32(location);
    let c0 = arena.const_i32(0);
    let c1 = arena.const_i32(1);

    let attribute_offset = arena.local();
    let op_attr_off = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        attribute_offset,
        &[cb, f_offsets, loc_c, c0],
    );
    arena.insert_before(node, op_attr_off);

    let is_instance_rate = arena.local();
    let op_is_ir = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        is_instance_rate,
        &[cb, f_offsets, loc_c, c1],
    );
    arena.insert_before(node, op_is_ir);

    let vertex_id = arena.local();
    let op_sel = arena.alloc_op(
        Instruction::CONDITIONAL_SELECT,
        vertex_id,
        &[is_instance_rate, vertex_id_ir, vertex_id_vr],
    );
    arena.insert_before(node, op_sel);

    let f_strides = arena.const_i32(VertexInfoBufferField::VertexStrides as i32);
    let vertex_stride = arena.local();
    let op_stride = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        vertex_stride,
        &[cb, f_strides, loc_c, c0],
    );
    arena.insert_before(node, op_stride);

    let vertex_base_offset = arena.local();
    let op_mul = arena.alloc_op(
        Instruction::MULTIPLY,
        vertex_base_offset,
        &[vertex_id, vertex_stride],
    );
    arena.insert_before(node, op_mul);

    let vertex_offset = arena.local();
    let op_add = arena.alloc_op(
        Instruction::ADD,
        vertex_offset,
        &[attribute_offset, vertex_base_offset],
    );
    arena.insert_before(node, op_add);

    if component != 0 {
        let elem_off = arena.local();
        let comp_c = arena.const_i32(component);
        let op_elem = arena.alloc_op(Instruction::ADD, elem_off, &[vertex_offset, comp_c]);
        arena.insert_before(node, op_elem);
        elem_off
    } else {
        vertex_offset
    }
}

fn copy_sign_extended_normalized(
    arena: &mut IrArena,
    mut anchor: NodeId,
    bits: i32,
    normalize: bool,
    dest: OperandId,
    src: OperandId,
) -> NodeId {
    let shift = arena.const_i32(32 - bits);
    let left_shifted = arena.local();
    let shl = arena.alloc_op(Instruction::SHIFT_LEFT, left_shifted, &[src, shift]);
    arena.insert_after(anchor, shl);
    anchor = shl;

    let right_shifted = if normalize { arena.local() } else { dest };
    let shr = arena.alloc_op(
        Instruction::SHIFT_RIGHT_S32,
        right_shifted,
        &[left_shifted, shift],
    );
    arena.insert_after(anchor, shr);
    anchor = shr;

    if normalize {
        let as_float = arena.local();
        let conv = arena.alloc_op(Instruction::CONVERT_S32_TO_FP32, as_float, &[right_shifted]);
        arena.insert_after(anchor, conv);
        anchor = conv;

        let scale = arena.const_f32(1.0f32 / ((1u32 << (bits - 1)) as f32));
        let mul = arena.alloc_op(
            Instruction::FP32 | Instruction::MULTIPLY,
            dest,
            &[as_float, scale],
        );
        arena.insert_after(anchor, mul);
        anchor = mul;
    }

    anchor
}

fn copy_masked(
    arena: &mut IrArena,
    resource_manager: &ResourceManager,
    mut anchor: NodeId,
    location: i32,
    component: i32,
    dest: OperandId,
    src: OperandId,
) -> NodeId {
    let vertex_info_cb = resource_manager
        .reservations
        .as_ref()
        .map_or(0, |r| r.vertex_info_constant_buffer_binding);
    let component_exists = arena.local();
    let cb = arena.const_i32(vertex_info_cb);
    let f_strides = arena.const_i32(VertexInfoBufferField::VertexStrides as i32);
    let loc_c = arena.const_i32(location);
    let comp_c = arena.const_i32(component);

    let ld = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        component_exists,
        &[cb, f_strides, loc_c, comp_c],
    );
    arena.insert_after(anchor, ld);
    anchor = ld;

    let default_val = arena.const_f32(if component == 3 { 1.0 } else { 0.0 });
    let sel = arena.alloc_op(
        Instruction::CONDITIONAL_SELECT,
        dest,
        &[component_exists, src, default_val],
    );
    arena.insert_after(anchor, sel);
    sel
}

fn generate_base_vertex_load(
    arena: &mut IrArena,
    resource_manager: &ResourceManager,
    node: NodeId,
    dest: OperandId,
) -> NodeId {
    let vertex_info_cb = resource_manager
        .reservations
        .as_ref()
        .map_or(0, |r| r.vertex_info_constant_buffer_binding);
    let cb = arena.const_i32(vertex_info_cb);
    let f_counts = arena.const_i32(VertexInfoBufferField::VertexCounts as i32);
    let c2 = arena.const_i32(2);
    let ld = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        dest,
        &[cb, f_counts, c2],
    );
    arena.insert_before(node, ld);
    ld
}

fn generate_base_instance_load(
    arena: &mut IrArena,
    resource_manager: &ResourceManager,
    node: NodeId,
    dest: OperandId,
) -> NodeId {
    let vertex_info_cb = resource_manager
        .reservations
        .as_ref()
        .map_or(0, |r| r.vertex_info_constant_buffer_binding);
    let cb = arena.const_i32(vertex_info_cb);
    let f_counts = arena.const_i32(VertexInfoBufferField::VertexCounts as i32);
    let c3 = arena.const_i32(3);
    let ld = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        dest,
        &[cb, f_counts, c3],
    );
    arena.insert_before(node, ld);
    ld
}

fn generate_vertex_index_load(
    arena: &mut IrArena,
    resource_manager: &ResourceManager,
    node: NodeId,
    dest: OperandId,
) -> NodeId {
    let base_vertex = arena.local();
    let vertex_id = arena.local();
    generate_base_vertex_load(arena, resource_manager, node, base_vertex);
    generate_vertex_id_vertex_rate_load(arena, resource_manager, node, vertex_id);
    let add = arena.alloc_op(Instruction::ADD, dest, &[base_vertex, vertex_id]);
    arena.insert_before(node, add);
    add
}

fn generate_instance_index_load(
    arena: &mut IrArena,
    resource_manager: &ResourceManager,
    node: NodeId,
    dest: OperandId,
) -> NodeId {
    let base_instance = arena.local();
    let instance_id = arena.local();
    generate_base_instance_load(arena, resource_manager, node, base_instance);
    generate_instance_id_load(arena, node, instance_id);
    let add = arena.alloc_op(Instruction::ADD, dest, &[base_instance, instance_id]);
    arena.insert_before(node, add);
    add
}

fn generate_vertex_id_vertex_rate_load(
    arena: &mut IrArena,
    resource_manager: &ResourceManager,
    node: NodeId,
    dest: OperandId,
) -> NodeId {
    let mem = arena.const_i32(resource_manager.local_vertex_index_vertex_rate_memory_id);
    let ld = arena.alloc_storage_op(Instruction::LOAD, StorageKind::LocalMemory, dest, &[mem]);
    arena.insert_before(node, ld);
    ld
}

fn generate_vertex_id_instance_rate_load(
    arena: &mut IrArena,
    resource_manager: &ResourceManager,
    node: NodeId,
    dest: OperandId,
) -> NodeId {
    let mem = arena.const_i32(resource_manager.local_vertex_index_instance_rate_memory_id);
    let ld = arena.alloc_storage_op(Instruction::LOAD, StorageKind::LocalMemory, dest, &[mem]);
    arena.insert_before(node, ld);
    ld
}

fn generate_instance_id_load(arena: &mut IrArena, node: NodeId, dest: OperandId) -> NodeId {
    let gid = arena.const_i32(IoVariable::GlobalId as i32);
    let c1 = arena.const_i32(1);
    let ld = arena.alloc_storage_op(Instruction::LOAD, StorageKind::Input, dest, &[gid, c1]);
    arena.insert_before(node, ld);
    ld
}

pub(super) fn try_get_io_offset(
    arena: &IrArena,
    resource_manager: &ResourceManager,
    node: NodeId,
    storage_kind: StorageKind,
) -> Option<i32> {
    let res = resource_manager.reservations.as_ref()?;
    let op = arena.op(node)?;
    let is_store = op.inst == Instruction::STORE;
    let io_raw = arena.operand(*op.sources.first()?)?.value;
    let io_var = io_variable_from_i32(io_raw)?;

    if io_var == IoVariable::UserDefined {
        let last_idx = op.sources.len().checked_sub(if is_store { 2 } else { 1 })?;
        let location = arena.operand(*op.sources.get(1)?)?.value;
        let component = arena.operand(*op.sources.get(last_idx)?)?.value;
        res.try_get_user_offset(storage_kind, location, component)
    } else if ResourceReservations::is_vector_or_array_variable(io_var) {
        let last_idx = op.sources.len().checked_sub(if is_store { 2 } else { 1 })?;
        let component = arena.operand(*op.sources.get(last_idx)?)?.value;
        res.try_get_offset(storage_kind, io_var, 0, component)
    } else {
        res.try_get_offset(storage_kind, io_var, 0, 0)
    }
}

fn try_get_output_offset(
    arena: &IrArena,
    resource_manager: &ResourceManager,
    node: NodeId,
) -> Option<i32> {
    try_get_io_offset(arena, resource_manager, node, StorageKind::Output)
}

pub(super) fn io_variable_from_i32(raw: i32) -> Option<IoVariable> {
    Some(match raw {
        x if x == IoVariable::Position as i32 => IoVariable::Position,
        x if x == IoVariable::PointSize as i32 => IoVariable::PointSize,
        x if x == IoVariable::ClipDistance as i32 => IoVariable::ClipDistance,
        x if x == IoVariable::Layer as i32 => IoVariable::Layer,
        x if x == IoVariable::ViewportIndex as i32 => IoVariable::ViewportIndex,
        x if x == IoVariable::ViewportMask as i32 => IoVariable::ViewportMask,
        x if x == IoVariable::UserDefined as i32 => IoVariable::UserDefined,
        x if x == IoVariable::BaseInstance as i32 => IoVariable::BaseInstance,
        x if x == IoVariable::BaseVertex as i32 => IoVariable::BaseVertex,
        x if x == IoVariable::InstanceId as i32 => IoVariable::InstanceId,
        x if x == IoVariable::InstanceIndex as i32 => IoVariable::InstanceIndex,
        x if x == IoVariable::VertexId as i32 => IoVariable::VertexId,
        x if x == IoVariable::VertexIndex as i32 => IoVariable::VertexIndex,
        x if x == IoVariable::InvocationId as i32 => IoVariable::InvocationId,
        x if x == IoVariable::PrimitiveId as i32 => IoVariable::PrimitiveId,
        x if x == IoVariable::GlobalId as i32 => IoVariable::GlobalId,
        x if x == IoVariable::SubgroupEqMask as i32 => IoVariable::SubgroupEqMask,
        x if x == IoVariable::SubgroupGeMask as i32 => IoVariable::SubgroupGeMask,
        x if x == IoVariable::SubgroupGtMask as i32 => IoVariable::SubgroupGtMask,
        x if x == IoVariable::SubgroupLaneId as i32 => IoVariable::SubgroupLaneId,
        x if x == IoVariable::SubgroupLeMask as i32 => IoVariable::SubgroupLeMask,
        x if x == IoVariable::SubgroupLtMask as i32 => IoVariable::SubgroupLtMask,
        _ => return None,
    })
}
