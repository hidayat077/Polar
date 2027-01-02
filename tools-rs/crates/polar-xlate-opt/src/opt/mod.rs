// SPDX-License-Identifier: MIT
//! SSA optimization pipeline (`Optimizer.cs`) and its sub-passes.
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Translation/Optimizations/`:
//! - `Optimizer.cs` (`NX-152` DirectCbeWrites hook, `NX-153` second-sweep BindlessElimination,
//!   and `nxnative` MacNativeGames patch 0002 `remove_node` side-effect / multi-dest guard)
//! - `Utils.cs` (`NX-154`, `NX-155`, `NX-156`)
//! - `ConstantFolding.cs`
//! - `Simplification.cs`
//! - `BranchElimination.cs` (`NX-133`)
//! - `XmadOptimizer.cs`
//! - `DirectCbeWrites.cs` (`NX-134`)
//! - `DoubleToFloat.cs`

pub mod bindless_array;
pub mod bindless_elim;
#[cfg(test)]
mod bindless_tests;
pub mod branch;
pub mod cbe;
pub mod const_fold;
pub mod fp64;
pub mod global_to_storage;
#[cfg(test)]
mod gts_tests;
pub mod simplify;
#[cfg(test)]
mod tests;
pub mod utils;
pub mod xmad;

use std::collections::VecDeque;
use std::time::Instant;

use polar_xlate_emit::ResourceManager;
use polar_xlate_ir::{
    BlockId, FeatureFlags, Instruction, IoVariable, IrArena, IrNodeKind, NodeId, OperandId,
    OperandType, ShaderStage, SmallInlineVec, TargetApi, XlatePhaseTimes, XlateResult,
};

use crate::translator::LoweringPassContext;

/// Callback for `GlobalToStorage.RunPass` (override hook for tests).
pub type GlobalToStorageHook<'a> =
    &'a mut dyn FnMut(&mut LoweringPassContext<'_>) -> XlateResult<()>;

/// Callback for `BindlessToArray.RunPass` / `RunPassOgl` per block (override hook for tests).
pub type BindlessToArrayHook<'a> =
    &'a mut dyn FnMut(&mut LoweringPassContext<'_>, BlockId, TargetApi);

/// Callback for `BindlessElimination.RunPass` per block with `defer_several` flag (override hook for tests).
pub type BindlessElimHook<'a> =
    &'a mut dyn FnMut(&mut LoweringPassContext<'_>, BlockId, bool) -> XlateResult<()>;

/// Optional external sub-pass hooks plugged into [`run_pass_with_hooks`].
///
/// When `bindless_to_array` or `bindless_elimination` are `None`, [`run_pass_with_hooks`]
/// executes the built-in [`bindless_array`] and [`bindless_elim`] passes directly.
#[derive(Default)]
pub struct OptimizerExtraPasses<'a> {
    /// `GlobalToStorage.RunPass` (WU-7.6.3).
    pub global_to_storage: Option<GlobalToStorageHook<'a>>,
    /// Override for `BindlessToArray` per block.
    pub bindless_to_array: Option<BindlessToArrayHook<'a>>,
    /// Override for `BindlessElimination` per block (`NX-153`).
    pub bindless_elimination: Option<BindlessElimHook<'a>>,
}

/// Run the full SSA optimization pass sequence (`Optimizer.RunPass`).
pub fn run_pass(ctx: &mut LoweringPassContext<'_>) -> XlateResult<()> {
    let mut extra = OptimizerExtraPasses::default();
    run_pass_impl(ctx, &mut extra, None)
}

/// Run the full SSA optimization pass sequence while recording sub-pass timings.
pub fn run_pass_profiled(
    ctx: &mut LoweringPassContext<'_>,
    profile: &mut XlatePhaseTimes,
) -> XlateResult<()> {
    let mut extra = OptimizerExtraPasses::default();
    run_pass_impl(ctx, &mut extra, Some(profile))
}

/// Run the full SSA optimization pass sequence with optional sub-pass overrides (`Optimizer.RunPass`).
pub fn run_pass_with_hooks(
    ctx: &mut LoweringPassContext<'_>,
    extra: &mut OptimizerExtraPasses<'_>,
) -> XlateResult<()> {
    run_pass_impl(ctx, extra, None)
}

fn run_pass_impl(
    ctx: &mut LoweringPassContext<'_>,
    extra: &mut OptimizerExtraPasses<'_>,
    mut profile: Option<&mut XlatePhaseTimes>,
) -> XlateResult<()> {
    let t_xmad = profile.as_ref().map(|_| Instant::now());
    let block_count = ctx.blocks.len();
    for blk_index in 0..block_count {
        let block = ctx.blocks[blk_index];
        xmad::run_pass(ctx.arena, block);
    }

    run_optimization_passes(ctx.arena, ctx.blocks, ctx.resource_manager);

    // nxnative (NX-152): a hull shader's stores into the stage's circular buffer become its
    // outputs, once the header words are constants and the addresses are folded.
    if ctx.used_features.contains(FeatureFlags::DIRECT_CBE) {
        if cbe::answer_header(ctx.arena, ctx.blocks, ctx.definitions) {
            run_optimization_passes(ctx.arena, ctx.blocks, ctx.resource_manager);
        }

        cbe::run_pass(ctx.arena, ctx.blocks, ctx.definitions, ctx.gpu_accessor);
        run_optimization_passes(ctx.arena, ctx.blocks, ctx.resource_manager);
    }
    if let (Some(t), Some(p)) = (t_xmad, profile.as_deref_mut()) {
        p.opt_fixpoint_ns += t.elapsed().as_nanos() as u64;
    }

    let t_gts = profile.as_ref().map(|_| Instant::now());
    if let Some(run_gts) = extra.global_to_storage.as_deref_mut() {
        run_gts(ctx)?;
    } else {
        let ampere = ctx
            .options
            .flags
            .contains(polar_xlate_ir::TranslationFlags::AMPERE);
        global_to_storage::run_pass(
            ctx.arena,
            ctx.hfm,
            ctx.blocks,
            ctx.resource_manager,
            ctx.gpu_accessor,
            ctx.options.target_language,
            ampere,
        )?;
    }
    if let (Some(t), Some(p)) = (t_gts, profile.as_deref_mut()) {
        p.global_to_storage_ns += t.elapsed().as_nanos() as u64;
    }

    let host_supports_fp64 = ctx.gpu_accessor.query_host_supports_shader_float64();
    let target_api = ctx.options.target_api;
    let stage = ctx.definitions.stage;

    // Single-pass pattern rewrites.
    let t_bind = profile.as_ref().map(|_| Instant::now());
    let block_count = ctx.blocks.len();
    for blk_index in 0..block_count {
        let block = ctx.blocks[blk_index];

        if let Some(run_b2a) = extra.bindless_to_array.as_deref_mut() {
            run_b2a(ctx, block, target_api);
        } else if target_api == TargetApi::OpenGL {
            bindless_array::run_pass_ogl(ctx.arena, block, ctx.resource_manager, ctx.gpu_accessor);
        } else {
            bindless_array::run_pass(ctx.arena, block, ctx.resource_manager, ctx.gpu_accessor);
        }

        if let Some(run_be) = extra.bindless_elimination.as_deref_mut() {
            run_be(ctx, block, true)?;
        } else {
            bindless_elim::run_pass(
                ctx.arena,
                block,
                ctx.resource_manager,
                ctx.gpu_accessor,
                true,
            )?;
        }

        // FragmentCoord only exists on fragment shaders.
        if stage == ShaderStage::Fragment {
            eliminate_multiply_by_fragment_coord_w(ctx.arena, block);
        }

        // Lower FP64 operations to FP32 when the host lacks shaderFloat64.
        if !host_supports_fp64 {
            fp64::run_pass(ctx.arena, ctx.hfm, block);
        }
    }

    // nxnative (NX-153): second sweep for reads whose handle merges several c[2] handles,
    // once every other read has registered its texture (BindlessElimination.TryTableHandle).
    let block_count = ctx.blocks.len();
    for blk_index in 0..block_count {
        let block = ctx.blocks[blk_index];
        if let Some(run_be) = extra.bindless_elimination.as_deref_mut() {
            run_be(ctx, block, false)?;
        } else {
            bindless_elim::run_pass(
                ctx.arena,
                block,
                ctx.resource_manager,
                ctx.gpu_accessor,
                false,
            )?;
        }
    }
    if let (Some(t), Some(p)) = (t_bind, profile.as_deref_mut()) {
        p.bindless_ns += t.elapsed().as_nanos() as u64;
    }

    // Final fixpoint sweep after lowering passes.
    let t_fix2 = profile.as_ref().map(|_| Instant::now());
    run_optimization_passes(ctx.arena, ctx.blocks, ctx.resource_manager);
    if let (Some(t), Some(p)) = (t_fix2, profile) {
        p.opt_fixpoint_ns += t.elapsed().as_nanos() as u64;
    }
    Ok(())
}

/// Fixpoint SSA cleanup loop: DCE, phi/copy/pack propagation, constant folding, algebraic
/// simplification, `DDX`/`DDY` matching, and redundant branch elimination
/// (`Optimizer.RunOptimizationPasses`).
pub fn run_optimization_passes(
    arena: &mut IrArena,
    blocks: &[BlockId],
    resource_manager: &ResourceManager,
) {
    loop {
        let mut modified = false;

        for &block in blocks {
            let mut cur = arena.block_head(block);
            while cur.is_some() {
                let next_node = arena.next_node(cur);

                let mut unused = is_unused(arena, cur);
                let is_op = arena.op(cur).is_some();

                if !is_op || unused {
                    if !unused && arena.phi(cur).is_some() {
                        unused = propagate_phi(arena, cur);
                    }

                    if unused {
                        remove_node(arena, cur);
                        modified = true;
                    }

                    cur = next_node;
                    continue;
                }

                const_fold::run_pass(arena, resource_manager, cur);
                simplify::run_pass(arena, cur);

                if dest_is_local_var(arena, cur) {
                    let inst = arena.op(cur).map(|o| o.inst);
                    if inst == Some(Instruction::COPY) {
                        propagate_copy(arena, cur);
                        remove_node(arena, cur);
                        modified = true;
                    } else if (inst == Some(Instruction::PACK_HALF_2X16)
                        && propagate_pack(arena, cur))
                        || (inst == Some(Instruction::SHUFFLE_XOR) && match_ddx_or_ddy(arena, cur))
                    {
                        if dest_has_no_uses(arena, cur) {
                            remove_node(arena, cur);
                        }
                        modified = true;
                    }
                }

                cur = next_node;
            }

            if branch::run_pass(arena, block) {
                let tail = arena.block_tail(block);
                if tail.is_some() {
                    remove_node(arena, tail);
                }
                modified = true;
            }
        }

        if !modified {
            break;
        }
    }
}

fn propagate_copy(arena: &mut IrArena, copy_op: NodeId) {
    let Some((dest, src)) = arena
        .op(copy_op)
        .and_then(|op| Some((op.dest(), op.get_source(0)?)))
    else {
        return;
    };
    let _ = arena.replace_all_uses(dest, src);
}

fn propagate_phi(arena: &mut IrArena, phi_node: NodeId) -> bool {
    if !utils::are_all_sources_the_same_operand(arena, phi_node) {
        return false;
    }
    let Some((dest, first_src)) = arena
        .phi(phi_node)
        .and_then(|phi| Some((phi.dest, phi.get_source(0)?)))
    else {
        return false;
    };
    let _ = arena.replace_all_uses(dest, first_src);
    true
}

fn propagate_pack(arena: &mut IrArena, pack_op: NodeId) -> bool {
    let Some((dest, src0, src1)) = arena
        .op(pack_op)
        .and_then(|op| Some((op.dest(), op.get_source(0)?, op.get_source(1)?)))
    else {
        return false;
    };
    let uses = arena
        .operand(dest)
        .map(|o| o.use_ops.clone())
        .unwrap_or_default();

    let mut modified = false;
    for use_node in uses {
        let unpack_info = arena.op(use_node).and_then(|op| {
            if op.inst == Instruction::UNPACK_HALF_2X16 && op.get_source(0) == Some(dest) {
                Some(op.index)
            } else {
                None
            }
        });
        if let Some(index) = unpack_info {
            arena.turn_into_copy(use_node, if index == 1 { src1 } else { src0 });
            modified = true;
        }
    }

    modified
}

/// Match `ShuffleXor` + `SwizzleAdd` quad-derivative patterns into `Ddx` / `Ddy`
/// (`Optimizer.MatchDdxOrDdy`).
pub fn match_ddx_or_ddy(arena: &mut IrArena, node: NodeId) -> bool {
    let Some((dest, src0, src2, src3)) = arena.op(node).and_then(|op| {
        if op.inst != Instruction::SHUFFLE_XOR || op.sources.len() < 3 {
            return None;
        }
        Some((op.dest(), op.sources[0], op.sources[1], op.sources[2]))
    }) else {
        return false;
    };

    let Some(lane_mask) = arena
        .operand(src2)
        .filter(|o| o.ty == OperandType::Constant && matches!(o.value, 1 | 2))
        .map(|o| o.value)
    else {
        return false;
    };

    if !arena
        .operand(src3)
        .is_some_and(|o| o.ty == OperandType::Constant && o.value == 0x1c03)
    {
        return false;
    }

    let is_ddy = lane_mask == 2;
    let is_ddx = !is_ddy;

    let uses = arena
        .operand(dest)
        .map(|o| o.use_ops.clone())
        .unwrap_or_default();

    let mut modified = false;
    for use_node in uses {
        let matched_src = arena.op(use_node).and_then(|use_op| {
            if use_op.inst != Instruction::SWIZZLE_ADD || use_op.sources.len() < 3 {
                return None;
            }
            if use_op.sources[0] != dest || use_op.sources[1] != src0 {
                return None;
            }
            let mask_op = arena.operand(use_op.sources[2])?;
            if mask_op.ty != OperandType::Constant {
                return None;
            }
            let mask = mask_op.value;
            if (is_ddx && mask != 0b1001_1001) || (is_ddy && mask != 0b1010_0101) {
                return None;
            }
            Some(use_op.sources[1])
        });

        if let Some(fswzadd_src2) = matched_src {
            arena.turn_into(
                use_node,
                if is_ddx {
                    Instruction::DDX
                } else {
                    Instruction::DDY
                },
                fswzadd_src2,
            );
            modified = true;
        }
    }

    modified
}

fn eliminate_multiply_by_fragment_coord_w(arena: &mut IrArena, block: BlockId) {
    let mut cur = arena.block_head(block);
    while cur.is_some() {
        let next = arena.next_node(cur);
        eliminate_multiply_by_fragment_coord_w_op(arena, cur);
        cur = next;
    }
}

fn eliminate_multiply_by_fragment_coord_w_op(arena: &mut IrArena, node: NodeId) {
    // Pattern:
    //  y = x * gl_FragCoord.w
    //  v = y * (1.0 / gl_FragCoord.w)
    // Transform into:
    //  v = x
    let Some((lhs, rhs)) = arena.op(node).and_then(|op| {
        if op.inst == (Instruction::FP32 | Instruction::MULTIPLY) && op.sources.len() >= 2 {
            Some((op.sources[0], op.sources[1]))
        } else {
            None
        }
    }) else {
        return;
    };

    let attr_mul_id = arena.operand(lhs).map_or(NodeId::NONE, |o| o.asg_op);
    let Some((attr_mul_lhs, attr_mul_rhs)) = arena.op(attr_mul_id).and_then(|op| {
        if op.inst == (Instruction::FP32 | Instruction::MULTIPLY) && op.sources.len() >= 2 {
            Some((op.sources[0], op.sources[1]))
        } else {
            None
        }
    }) else {
        return;
    };

    let attr_lhs_asg = arena
        .operand(attr_mul_lhs)
        .map_or(NodeId::NONE, |o| o.asg_op);
    let attr_rhs_asg = arena
        .operand(attr_mul_rhs)
        .map_or(NodeId::NONE, |o| o.asg_op);
    if !utils::is_input_load(arena, attr_lhs_asg)
        || !utils::is_input_load_var(arena, attr_rhs_asg, IoVariable::FragmentCoord, 3)
    {
        return;
    }

    let recip_id = arena.operand(rhs).map_or(NodeId::NONE, |o| o.asg_op);
    let Some((recip_lhs, recip_rhs)) = arena.op(recip_id).and_then(|op| {
        if op.inst == (Instruction::FP32 | Instruction::DIVIDE) && op.sources.len() >= 2 {
            Some((op.sources[0], op.sources[1]))
        } else {
            None
        }
    }) else {
        return;
    };

    if !arena
        .operand(recip_lhs)
        .is_some_and(|o| o.ty == OperandType::Constant && o.as_f32() == 1.0f32)
    {
        return;
    }

    let recip_rhs_asg = arena.operand(recip_rhs).map_or(NodeId::NONE, |o| o.asg_op);
    if !utils::is_input_load_var(arena, recip_rhs_asg, IoVariable::FragmentCoord, 3) {
        return;
    }

    arena.turn_into_copy(node, attr_mul_lhs);
}

/// Unlink `node` from its basic block and cascade-remove dead `LocalVariable` uses
/// (`Optimizer.RemoveNode`).
///
/// Preserves the `nxnative` MacNativeGames patch 0002 invariant: only cascade into a producer
/// `src.asg_op` when `!has_side_effects(asg) && dest_has_no_uses(asg)` so side-effecting ops
/// (atomics, calls) and partially live multi-dest ops (e.g. image loads with one live component)
/// keep their source operands live.
pub fn remove_node(arena: &mut IrArena, node: NodeId) {
    arena.unlink(node);
    if let Some(slot) = arena.node_slot_mut(node) {
        slot.alive = false;
    }

    let mut queue = VecDeque::new();
    queue.push_back(node);

    while let Some(cur) = queue.pop_front() {
        let sources: SmallInlineVec<OperandId, 4> = match arena.node_slot(cur).map(|s| &s.kind) {
            Some(IrNodeKind::Operation(op)) => op.sources.clone(),
            Some(IrNodeKind::Phi(phi)) => phi.sources.iter().map(|s| s.operand).collect(),
            None => continue,
        };

        for src in sources {
            let (removed, empty_after, asg_op) = match arena.operand_mut(src) {
                Some(op) if op.ty == OperandType::LocalVariable => {
                    if let Some(pos) = op.use_ops.iter().position(|&n| n == cur) {
                        op.use_ops.remove(pos);
                        (true, op.use_ops.is_empty(), op.asg_op)
                    } else {
                        (false, false, NodeId::NONE)
                    }
                }
                _ => (false, false, NodeId::NONE),
            };

            if removed
                && empty_after
                && asg_op.is_some()
                && !has_side_effects(arena, asg_op)
                && dest_has_no_uses(arena, asg_op)
            {
                queue.push_back(asg_op);
            }
        }
    }
}

#[inline]
fn is_unused(arena: &IrArena, node: NodeId) -> bool {
    !has_side_effects(arena, node)
        && dest_is_local_var(arena, node)
        && dest_has_no_uses(arena, node)
}

#[inline]
fn has_side_effects(arena: &IrArena, node: NodeId) -> bool {
    let Some(op) = arena.op(node) else {
        return false;
    };
    matches!(
        op.inst.base(),
        Instruction::ATOMIC_ADD
            | Instruction::ATOMIC_AND
            | Instruction::ATOMIC_COMPARE_AND_SWAP
            | Instruction::ATOMIC_MAX_S32
            | Instruction::ATOMIC_MAX_U32
            | Instruction::ATOMIC_MIN_S32
            | Instruction::ATOMIC_MIN_U32
            | Instruction::ATOMIC_OR
            | Instruction::ATOMIC_SWAP
            | Instruction::ATOMIC_XOR
            | Instruction::CALL
            | Instruction::IMAGE_ATOMIC
    )
}

fn dest_is_local_var(arena: &IrArena, node: NodeId) -> bool {
    let Some(slot) = arena.node_slot(node) else {
        return false;
    };
    match &slot.kind {
        IrNodeKind::Operation(op) => {
            if op.dests.is_empty() {
                return false;
            }
            op.dests.iter().all(|&d| {
                d.is_none()
                    || arena
                        .operand(d)
                        .is_some_and(|o| o.ty == OperandType::LocalVariable)
            })
        }
        IrNodeKind::Phi(phi) => {
            phi.dest.is_some()
                && arena
                    .operand(phi.dest)
                    .is_some_and(|o| o.ty == OperandType::LocalVariable)
        }
    }
}

fn dest_has_no_uses(arena: &IrArena, node: NodeId) -> bool {
    let Some(slot) = arena.node_slot(node) else {
        return true;
    };
    match &slot.kind {
        IrNodeKind::Operation(op) => op
            .dests
            .iter()
            .all(|&d| d.is_none() || arena.operand(d).is_none_or(|o| o.use_ops.is_empty())),
        IrNodeKind::Phi(phi) => {
            phi.dest.is_none() || arena.operand(phi.dest).is_none_or(|o| o.use_ops.is_empty())
        }
    }
}
