// SPDX-License-Identifier: MIT
//! Dynamic constant-buffer vector component select lowering (`VectorComponentSelect.cs`).
//!
//! Works around drivers with dynamic vector-indexing bugs by expanding dynamic constant-buffer
//! vector loads into constant-indexed loads chained via `ConditionalSelect`.

use polar_xlate_ir::{
    AggregateType, FeatureFlags, GpuAccessor, Instruction, NodeId, OperandId, OperandType,
    ShaderStage, StorageKind, TargetLanguage,
};

use super::TransformContext;

#[inline]
pub fn is_enabled(
    gpu_accessor: &dyn GpuAccessor,
    _stage: ShaderStage,
    _target_language: TargetLanguage,
    _used_features: FeatureFlags,
) -> bool {
    gpu_accessor.query_host_has_vector_indexing_bug()
}

/// Lower dynamic element indexing on constant buffer vector fields into explicit component loads
/// + `CompareEqual` / `ConditionalSelect` (`VectorComponentSelect.RunPass`).
pub fn run_pass(ctx: &mut TransformContext<'_>, node: NodeId) -> NodeId {
    let Some((inst, storage_kind, sources)) = ctx
        .arena
        .op(node)
        .map(|op| (op.inst, op.storage_kind, op.sources.clone()))
    else {
        return node;
    };

    if inst != Instruction::LOAD || storage_kind != StorageKind::ConstantBuffer || sources.len() < 3
    {
        return node;
    }

    let binding_index = sources[0];
    let field_index = sources[1];
    let elem_index = sources[sources.len() - 1];

    let Some(binding_val) = ctx
        .arena
        .operand(binding_index)
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value)
    else {
        return node;
    };
    let Some(field_val) = ctx
        .arena
        .operand(field_index)
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value)
    else {
        return node;
    };
    if ctx
        .arena
        .operand(elem_index)
        .is_some_and(|o| o.ty == OperandType::Constant)
    {
        return node;
    }

    let Some(buffer) = ctx
        .resource_manager
        .properties
        .constant_buffers
        .get(&binding_val)
    else {
        return node;
    };
    let Some(field) = buffer.ty.fields.get(field_val as usize) else {
        return node;
    };

    let elem_count = match field.ty.bits() & AggregateType::ELEMENT_COUNT_MASK.bits() {
        x if x == AggregateType::VECTOR2.bits() => 2,
        x if x == AggregateType::VECTOR3.bits() => 3,
        x if x == AggregateType::VECTOR4.bits() => 4,
        _ => 1,
    };

    if elem_count == 1 {
        return node;
    }

    let mut result = OperandId::NONE;
    for i in 0..elem_count {
        let value = ctx.arena.local();
        let mut inputs = sources.clone();
        if let Some(last) = inputs.last_mut() {
            *last = ctx.arena.const_i32(i);
        }

        let load_op = ctx.arena.alloc_storage_op(
            Instruction::LOAD,
            StorageKind::ConstantBuffer,
            value,
            &inputs,
        );
        ctx.arena.insert_before(node, load_op);

        if i == 0 {
            result = value;
        } else {
            let is_current_index = ctx.arena.local();
            let selection = ctx.arena.local();
            let ci = ctx.arena.const_i32(i);

            let cmp_op = ctx.arena.alloc_op(
                Instruction::COMPARE_EQUAL,
                is_current_index,
                &[elem_index, ci],
            );
            let sel_op = ctx.arena.alloc_op(
                Instruction::CONDITIONAL_SELECT,
                selection,
                &[is_current_index, value, result],
            );
            ctx.arena.insert_before(node, cmp_op);
            ctx.arena.insert_before(node, sel_op);
            result = selection;
        }
    }

    ctx.arena.turn_into_copy(node, result);
    node
}
