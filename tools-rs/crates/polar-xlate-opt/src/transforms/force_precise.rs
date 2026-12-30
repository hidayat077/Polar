// SPDX-License-Identifier: MIT
//! Precision preservation pass (`ForcePreciseEnable.cs`).
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Translation/Transforms/ForcePreciseEnable.cs`,
//! including `nxnative:` marker `NX-182` (marking `FragmentOutputDepth` and `Position` output
//! defining arithmetic chains as `force_precise` / `NoContraction` under reduced precision,
//! preventing Turnip FMA seam divergence in Tears of the Kingdom).

use std::collections::BTreeSet;

use polar_xlate_ir::{
    FeatureFlags, GpuAccessor, Instruction, IoVariable, IrArena, IrNodeKind, NodeId, OperandId,
    OperandType, ShaderStage, StorageKind, TargetLanguage,
};

use super::TransformContext;

#[inline]
pub fn is_enabled(
    gpu_accessor: &dyn GpuAccessor,
    stage: ShaderStage,
    _target_language: TargetLanguage,
    _used_features: FeatureFlags,
) -> bool {
    gpu_accessor.query_host_reduced_precision()
        && matches!(
            stage,
            ShaderStage::Fragment
                | ShaderStage::Vertex
                | ShaderStage::TessellationEvaluation
                | ShaderStage::Geometry
        )
}

/// Mark sensitive arithmetic operations as `force_precise` (`ForcePreciseEnable.RunPass`).
pub fn run_pass(ctx: &mut TransformContext<'_>, node: NodeId) -> NodeId {
    let stage = ctx.stage;
    let op_snapshot = ctx
        .arena
        .op(node)
        .map(|op| (op.inst, op.storage_kind, op.sources.clone()));
    let Some((inst, storage_kind, sources)) = op_snapshot else {
        return node;
    };

    // Fragment bias-before-reciprocal guard: `1.0 / (x + const_bias)` -> keep `x + const_bias` precise.
    if stage == ShaderStage::Fragment
        && inst == (Instruction::FP32 | Instruction::DIVIDE)
        && sources.len() >= 2
        && ctx
            .arena
            .operand(sources[0])
            .is_some_and(|o| o.ty == OperandType::Constant && o.as_f32() == 1.0f32)
    {
        let denom_asg = ctx
            .arena
            .operand(sources[1])
            .map_or(NodeId::NONE, |o| o.asg_op);
        let is_const_bias_add = ctx.arena.op(denom_asg).is_some_and(|add_op| {
            add_op.inst == (Instruction::FP32 | Instruction::ADD)
                && add_op.sources.len() >= 2
                && ctx
                    .arena
                    .operand(add_op.sources[1])
                    .is_some_and(|o| o.ty == OperandType::Constant)
        });
        if is_const_bias_add {
            if let Some(add_op) = ctx.arena.op_mut(denom_asg) {
                add_op.force_precise = true;
            }
        }
    }

    // nxnative (NX-182): keep FragmentOutputDepth and Position output chains exact
    // (NoContraction) under reduced precision to avoid FMA contraction mismatch across passes.
    if inst == Instruction::STORE
        && storage_kind == StorageKind::Output
        && sources.len() >= 2
        && ctx.arena.operand(sources[0]).is_some_and(|o| {
            o.ty == OperandType::Constant
                && (o.value == IoVariable::FragmentOutputDepth as i32
                    || o.value == IoVariable::Position as i32)
        })
    {
        if let Some(&val) = sources.last() {
            mark_precise(ctx.arena, val);
        }
    }

    node
}

fn mark_precise(arena: &mut IrArena, value: OperandId) {
    let mut seen: BTreeSet<NodeId> = BTreeSet::new();
    let mut todo = vec![value];

    while let Some(op_id) = todo.pop() {
        let def = arena.operand(op_id).map_or(NodeId::NONE, |o| o.asg_op);
        if def.is_none() || !seen.insert(def) {
            continue;
        }

        let next_sources: polar_xlate_ir::SmallInlineVec<OperandId, 4> =
            match arena.node_slot_mut(def).map(|s| &mut s.kind) {
                Some(IrNodeKind::Operation(op)) => {
                    op.force_precise = true;
                    op.sources.clone()
                }
                Some(IrNodeKind::Phi(phi)) => phi.sources.iter().map(|s| s.operand).collect(),
                None => polar_xlate_ir::SmallInlineVec::new(),
            };

        for src in next_sources {
            todo.push(src);
        }
    }
}
