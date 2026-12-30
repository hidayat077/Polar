// SPDX-License-Identifier: MIT
//! Redundant branch elimination pass (`BranchElimination.cs`).
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Translation/Optimizations/BranchElimination.cs`,
//! including `nxnative:` marker `NX-133` (SSA fallthrough phi compatibility check).

use polar_xlate_ir::{BlockId, Instruction, IrArena, NodeId, OperandId, SmallInlineVec};

use super::utils;

/// Remove a redundant trailing branch on `block` when the next non-empty block unconditionally
/// branches to the exact same target and every phi at the target receives the same incoming value
/// along the fallthrough path (`BranchElimination.RunPass`).
///
/// Returns `true` when `block.branch` was cleared and the caller should remove `block`'s tail
/// branch operation.
pub fn run_pass(arena: &mut IrArena, block: BlockId) -> bool {
    let Some(bb) = arena.block(block) else {
        return false;
    };
    if !bb.has_branch() {
        return false;
    }
    let branch_target = bb.branch;
    let tail = bb.tail;

    let next_block = next_non_empty(arena, block);
    if is_redundant_branch(arena, tail, next_block)
        && same_phi_sources(arena, branch_target, block, next_block)
    {
        arena.set_block_branch(block, BlockId::NONE);
        return true;
    }

    false
}

fn is_redundant_branch(arena: &IrArena, current_tail: NodeId, next_block: BlockId) -> bool {
    // Check that:
    // - `current_tail` is a branch operation (guaranteed by `block.has_branch()`).
    // - `next_block`'s first operation is an unconditional `Instruction::BRANCH`.
    // - Both branches target the same label operand.
    let Some(current) = arena.op(current_tail) else {
        return false;
    };
    let next_head = arena.block_head(next_block);
    let Some(next) = arena.op(next_head) else {
        return false;
    };
    if next.inst != Instruction::BRANCH {
        return false;
    }
    current.dest().is_some() && current.dest() == next.dest()
}

fn same_phi_sources(
    arena: &IrArena,
    target: BlockId,
    current: BlockId,
    next_block: BlockId,
) -> bool {
    // nxnative (NX-133): we are in SSA form before PhiFunctions.Remove appends a copy to each
    // phi's source block. Removing the branch makes `current` fall through
    // `current.next ..= next_block` into `target`. Any block on that fallthrough path that appears
    // in a target phi will execute its phi copy unconditionally, overwriting whatever value the
    // direct edge `current -> target` carried. Ssa.InsertPhi records the defining dominator (not
    // always `current` itself), so resolve `current`'s incoming operand along its
    // immediate-dominator chain.
    let first_fallthrough = arena.block(current).map_or(BlockId::NONE, |b| b.next);

    let mut cur_node = arena.block_head(target);
    while cur_node.is_some() {
        if let Some(phi) = arena.phi(cur_node) {
            let mut from_current: Option<OperandId> = None;
            let mut resolved_current = false;

            for src in &phi.sources {
                if !is_on_fallthrough_path(arena, src.block, first_fallthrough, next_block) {
                    continue;
                }

                if !resolved_current {
                    from_current = find_incoming_phi_source(arena, cur_node, current);
                    resolved_current = true;
                }

                let Some(fc) = from_current else {
                    return false;
                };
                if fc.is_none()
                    || src.operand.is_none()
                    || !utils::is_same_operand(arena, fc, src.operand)
                {
                    return false;
                }
            }
        }
        cur_node = arena.next_node(cur_node);
    }

    true
}

fn is_on_fallthrough_path(
    arena: &IrArena,
    candidate: BlockId,
    first: BlockId,
    last: BlockId,
) -> bool {
    let mut visited: SmallInlineVec<BlockId, 8> = SmallInlineVec::new();
    let mut p = first;
    while p.is_some() && !visited.contains(&p) {
        visited.push(p);
        if p == candidate {
            return true;
        }
        if p == last {
            break;
        }
        p = arena.block(p).map_or(BlockId::NONE, |b| b.next);
    }
    false
}

fn find_incoming_phi_source(
    arena: &IrArena,
    phi_node: NodeId,
    current: BlockId,
) -> Option<OperandId> {
    let phi = arena.phi(phi_node)?;
    let mut dom = current;
    while dom.is_some() {
        for src in &phi.sources {
            if src.block == dom {
                return Some(src.operand);
            }
        }
        let next_dom = arena
            .block(dom)
            .map_or(BlockId::NONE, |b| b.immediate_dominator);
        if next_dom == dom {
            break;
        }
        dom = next_dom;
    }
    None
}

fn next_non_empty(arena: &IrArena, block: BlockId) -> BlockId {
    let mut visited: SmallInlineVec<BlockId, 8> = SmallInlineVec::new();
    let mut cur = arena.block(block).map_or(BlockId::NONE, |b| b.next);

    while cur.is_some() && !visited.contains(&cur) {
        visited.push(cur);
        let Some(bb) = arena.block(cur) else {
            return BlockId::NONE;
        };
        if bb.len > 0 {
            return cur;
        }
        if bb.has_branch() {
            // Mirror C# defensive check without panicking.
            return BlockId::NONE;
        }
        cur = bb.next;
    }

    BlockId::NONE
}
