// SPDX-License-Identifier: MIT
//! Shared-memory 8-bit and 16-bit store CAS-loop lowering (`SharedStoreSmallIntCas.cs`).

use polar_xlate_ir::{
    FeatureFlags, GpuAccessor, Instruction, NodeId, OperandId, OperandType, ShaderStage,
    StorageKind, TargetLanguage,
};

use crate::helpers::HelperFunctionName;
use crate::opt::utils;

use super::TransformContext;

#[inline]
pub fn is_enabled(
    _gpu_accessor: &dyn GpuAccessor,
    stage: ShaderStage,
    _target_language: TargetLanguage,
    used_features: FeatureFlags,
) -> bool {
    stage == ShaderStage::Compute && used_features.contains(FeatureFlags::SHARED_MEMORY)
}

/// Lower `Store(SharedMemory8 | SharedMemory16)` into `Call(dmsh_shared_store8 | 16)`
/// (`SharedStoreSmallIntCas.RunPass`).
pub fn run_pass(ctx: &mut TransformContext<'_>, node: NodeId) -> NodeId {
    let Some((inst, storage_kind, sources)) = ctx
        .arena
        .op(node)
        .map(|op| (op.inst, op.storage_kind, op.sources.clone()))
    else {
        return node;
    };

    let name = match storage_kind {
        StorageKind::SharedMemory8 => HelperFunctionName::SharedStore8,
        StorageKind::SharedMemory16 => HelperFunctionName::SharedStore16,
        _ => return node,
    };

    if inst != Instruction::STORE || sources.len() < 3 {
        return node;
    }

    let Some(mem_id) = ctx
        .arena
        .operand(sources[0])
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value)
    else {
        return node;
    };

    let Ok(func_id) = ctx
        .hfm
        .get_or_create_function_id_with_mem(ctx.arena, name, mem_id)
    else {
        return node;
    };

    let fn_const = ctx.arena.const_i32(func_id as i32);
    let new_node = ctx.arena.alloc_indexed_op(
        Instruction::CALL,
        0,
        OperandId::NONE,
        &[fn_const, sources[1], sources[2]],
    );
    ctx.arena.insert_before(node, new_node);
    utils::delete_node(ctx.arena, node);
    new_node
}
