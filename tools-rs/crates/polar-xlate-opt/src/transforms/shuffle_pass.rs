// SPDX-License-Identifier: MIT
//! Subgroup shuffle helper-call lowering pass (`ShufflePass.cs`).

use polar_xlate_ir::{
    FeatureFlags, GpuAccessor, Instruction, NodeId, OperandId, ShaderStage, TargetLanguage,
};

use crate::helpers::HelperFunctionName;
use crate::opt::utils;

use super::TransformContext;

#[inline]
pub fn is_enabled(
    _gpu_accessor: &dyn GpuAccessor,
    _stage: ShaderStage,
    _target_language: TargetLanguage,
    used_features: FeatureFlags,
) -> bool {
    used_features.contains(FeatureFlags::SHUFFLE)
}

/// Lower 2-destination `Shuffle` / `ShuffleDown` / `ShuffleUp` / `ShuffleXor` instructions into
/// subgroup-sized helper calls (`ShufflePass.RunPass`).
pub fn run_pass(ctx: &mut TransformContext<'_>, node: NodeId) -> NodeId {
    let Some((inst, dests, sources)) = ctx
        .arena
        .op(node)
        .map(|op| (op.inst, op.dests.clone(), op.sources.clone()))
    else {
        return node;
    };

    let func_name = match inst {
        Instruction::SHUFFLE => HelperFunctionName::Shuffle,
        Instruction::SHUFFLE_DOWN => HelperFunctionName::ShuffleDown,
        Instruction::SHUFFLE_UP => HelperFunctionName::ShuffleUp,
        Instruction::SHUFFLE_XOR => HelperFunctionName::ShuffleXor,
        _ => return node,
    };

    if sources.len() != 3 || dests.len() != 2 {
        return node;
    }

    let subgroup_size = ctx.gpu_accessor.query_host_subgroup_size();
    let Ok(func_id) =
        ctx.hfm
            .get_or_create_shuffle_function_id(ctx.arena, func_name, subgroup_size)
    else {
        return node;
    };

    let result = dests[0];
    let valid = dests[1];
    ctx.arena.set_dest(node, 0, OperandId::NONE);
    ctx.arena.set_dest(node, 1, OperandId::NONE);

    let fn_const = ctx.arena.const_i32(func_id as i32);
    let new_node = ctx.arena.alloc_indexed_op(
        Instruction::CALL,
        0,
        result,
        &[fn_const, sources[0], sources[1], sources[2], valid],
    );
    ctx.arena.insert_before(node, new_node);
    utils::delete_node(ctx.arena, node);
    new_node
}
