// SPDX-License-Identifier: MIT
//! Shared-memory signed `AtomicMaxS32` / `AtomicMinS32` CAS-loop lowering for non-SPIR-V targets
//! (`SharedAtomicSignedCas.cs`).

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
    target_language: TargetLanguage,
    used_features: FeatureFlags,
) -> bool {
    target_language != TargetLanguage::Spirv
        && stage == ShaderStage::Compute
        && used_features.contains(FeatureFlags::SHARED_MEMORY)
}

/// Lower `AtomicMaxS32` / `AtomicMinS32` on `StorageKind::SharedMemory` into helper calls
/// (`SharedAtomicSignedCas.RunPass`).
pub fn run_pass(ctx: &mut TransformContext<'_>, node: NodeId) -> NodeId {
    let Some((inst, storage_kind, dest, sources)) = ctx
        .arena
        .op(node)
        .map(|op| (op.inst, op.storage_kind, op.dest(), op.sources.clone()))
    else {
        return node;
    };

    let name = match inst {
        Instruction::ATOMIC_MAX_S32 => HelperFunctionName::SharedAtomicMaxS32,
        Instruction::ATOMIC_MIN_S32 => HelperFunctionName::SharedAtomicMinS32,
        _ => return node,
    };

    if storage_kind != StorageKind::SharedMemory || sources.len() < 3 {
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
    ctx.arena.set_single_dest(node, OperandId::NONE);
    let new_node = ctx.arena.alloc_indexed_op(
        Instruction::CALL,
        0,
        dest,
        &[fn_const, sources[1], sources[2]],
    );
    ctx.arena.insert_before(node, new_node);
    utils::delete_node(ctx.arena, node);
    new_node
}
