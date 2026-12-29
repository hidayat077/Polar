// SPDX-License-Identifier: MIT
//! Shared SSA optimization query and node-deletion utilities.
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Translation/Optimizations/Utils.cs`,
//! including `nxnative:` markers:
//! - `NX-154`: canonical single-predecessor conditional branch guard extraction
//!   (`try_get_block_condition`)
//! - `NX-155`: continue through chained phis guarded by the same condition
//!   (`find_last_operation`)
//! - `NX-156`: undefined-source fallback restricted to the current phi alone (`recurse == true`)

use std::collections::BTreeSet;

use polar_xlate_ir::{
    BlockId, Instruction, IoVariable, IrArena, IrNodeKind, NodeId, OperandId, OperandType,
    StorageKind,
};

/// Return `true` when `node` is an `Instruction::LOAD` from `StorageKind::Input`.
pub fn is_input_load(arena: &IrArena, node: NodeId) -> bool {
    arena
        .op(node)
        .is_some_and(|op| op.inst == Instruction::LOAD && op.storage_kind == StorageKind::Input)
}

/// Return `true` when `node` is an `Instruction::LOAD` from `StorageKind::Input`
/// reading `(io_variable, elem_index)`.
pub fn is_input_load_var(
    arena: &IrArena,
    node: NodeId,
    io_variable: IoVariable,
    elem_index: i32,
) -> bool {
    let Some(op) = arena.op(node) else {
        return false;
    };
    if op.inst != Instruction::LOAD
        || op.storage_kind != StorageKind::Input
        || op.sources_count() != 2
    {
        return false;
    }
    let Some(io_var_op) = arena.operand(op.sources[0]) else {
        return false;
    };
    if io_var_op.ty != OperandType::Constant || io_var_op.value != io_variable as i32 {
        return false;
    }
    arena
        .operand(op.sources[1])
        .is_some_and(|elem_op| elem_op.ty == OperandType::Constant && elem_op.value == elem_index)
}

/// Compare two IR operands for structural equivalence (`Utils.IsSameOperand`).
pub fn is_same_operand(arena: &IrArena, x: OperandId, y: OperandId) -> bool {
    let (Some(ox), Some(oy)) = (arena.operand(x), arena.operand(y)) else {
        return false;
    };
    if ox.ty != oy.ty || ox.value != oy.value {
        return false;
    }
    // TODO: Handle Load operations with the same storage and the same constant parameters.
    x == y || matches!(ox.ty, OperandType::Constant | OperandType::ConstantBuffer)
}

fn are_all_sources_equal(arena: &IrArena, node: NodeId, other: NodeId) -> bool {
    let (Some(op), Some(other_op)) = (arena.op(node), arena.op(other)) else {
        return false;
    };
    if op.sources.len() != other_op.sources.len() {
        return false;
    }
    op.sources
        .iter()
        .zip(other_op.sources.iter())
        .all(|(&a, &b)| is_same_operand(arena, a, b))
}

/// Return `true` when all source operands of `node` (operation or phi) are equivalent.
pub fn are_all_sources_the_same_operand(arena: &IrArena, node: NodeId) -> bool {
    let Some(slot) = arena.node_slot(node) else {
        return false;
    };
    match &slot.kind {
        IrNodeKind::Operation(op) => {
            let Some(&first) = op.sources.first() else {
                return true;
            };
            op.sources[1..]
                .iter()
                .all(|&src| is_same_operand(arena, first, src))
        }
        IrNodeKind::Phi(phi) => {
            let Some(first) = phi.sources.first().map(|s| s.operand) else {
                return true;
            };
            phi.sources[1..]
                .iter()
                .all(|s| is_same_operand(arena, first, s.operand))
        }
    }
}

/// `nxnative:` (`NX-154`) Canonical guard `(branch_block, condition, expected_true)` for a
/// single-predecessor block entered via a conditional branch, handling both taken (`branch`)
/// and fallthrough (`next`) edges and unwrapping `Copy`/`LogicalNot`/`BitwiseNot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BlockGuard {
    branch_block: BlockId,
    condition: OperandId,
    expected_true: bool,
}

fn try_get_block_condition(arena: &IrArena, block: BlockId) -> Option<BlockGuard> {
    let bb = arena.block(block)?;
    if bb.predecessors.len() != 1 {
        return None;
    }

    let source_block = bb.predecessors[0];
    let src_bb = arena.block(source_block)?;
    if src_bb.next == src_bb.branch {
        return None;
    }

    let last_op_id = src_bb.tail;
    let last_op = arena.op(last_op_id)?;
    if !is_conditional_branch(last_op.inst) {
        return None;
    }

    let is_branch_edge = src_bb.branch == block;
    if !is_branch_edge && src_bb.next != block {
        return None;
    }

    let mut expected_true = (last_op.inst == Instruction::BRANCH_IF_TRUE) == is_branch_edge;
    let mut condition = last_op.get_source(0)?;

    let mut visited: Option<BTreeSet<NodeId>> = None;
    loop {
        let asg_id = arena.operand(condition).map_or(NodeId::NONE, |o| o.asg_op);
        let Some(op) = arena.op(asg_id) else {
            break;
        };

        if op.inst == Instruction::COPY && op.storage_kind == StorageKind::None {
            let set = visited.get_or_insert_with(BTreeSet::new);
            if !set.insert(asg_id) {
                break;
            }
            let Some(next_cond) = op.get_source(0) else {
                break;
            };
            condition = next_cond;
        } else if matches!(op.inst, Instruction::LOGICAL_NOT | Instruction::BITWISE_NOT) {
            let set = visited.get_or_insert_with(BTreeSet::new);
            if !set.insert(asg_id) {
                break;
            }
            let Some(next_cond) = op.get_source(0) else {
                break;
            };
            condition = next_cond;
            expected_true = !expected_true;
        } else {
            break;
        }
    }

    Some(BlockGuard {
        branch_block: source_block,
        condition,
        expected_true,
    })
}

#[inline]
const fn is_conditional_branch(inst: Instruction) -> bool {
    matches!(
        inst,
        Instruction::BRANCH_IF_FALSE | Instruction::BRANCH_IF_TRUE
    )
}

fn is_same_condition(arena: &IrArena, current: OperandId, query: OperandId) -> bool {
    if current == query {
        return true;
    }
    let cur_asg = arena.operand(current).map_or(NodeId::NONE, |o| o.asg_op);
    let qry_asg = arena.operand(query).map_or(NodeId::NONE, |o| o.asg_op);
    let (Some(cur_op), Some(qry_op)) = (arena.op(cur_asg), arena.op(qry_asg)) else {
        return false;
    };
    cur_op.inst == qry_op.inst && are_all_sources_equal(arena, cur_asg, qry_asg)
}

fn conditions_match(
    arena: &IrArena,
    current_condition: OperandId,
    current_expected: bool,
    query_condition: OperandId,
    query_expected: bool,
) -> bool {
    if current_expected == query_expected {
        return is_same_condition(arena, current_condition, query_condition);
    }

    // Exact integer equality/inequality complements (FP comparisons carry FP32/FP64 flags so they are excluded).
    let cur_asg = arena
        .operand(current_condition)
        .map_or(NodeId::NONE, |o| o.asg_op);
    let qry_asg = arena
        .operand(query_condition)
        .map_or(NodeId::NONE, |o| o.asg_op);
    let (Some(cur_op), Some(qry_op)) = (arena.op(cur_asg), arena.op(qry_asg)) else {
        return false;
    };

    let complementary = (cur_op.inst == Instruction::COMPARE_EQUAL
        && qry_op.inst == Instruction::COMPARE_NOT_EQUAL)
        || (cur_op.inst == Instruction::COMPARE_NOT_EQUAL
            && qry_op.inst == Instruction::COMPARE_EQUAL);

    complementary && are_all_sources_equal(arena, cur_asg, qry_asg)
}

fn strictly_dominates(arena: &IrArena, candidate: BlockId, block: BlockId) -> bool {
    if candidate.is_none() || block.is_none() || candidate == block {
        return false;
    }

    let mut dom = arena
        .block(block)
        .map_or(BlockId::NONE, |b| b.immediate_dominator);
    while dom.is_some() {
        if dom == candidate {
            return true;
        }
        let next_dom = arena
            .block(dom)
            .map_or(BlockId::NONE, |b| b.immediate_dominator);
        if next_dom == dom {
            break;
        }
        dom = next_dom;
    }

    false
}

#[inline]
fn dominates(arena: &IrArena, candidate: BlockId, block: BlockId) -> bool {
    candidate.is_some() && (candidate == block || strictly_dominates(arena, candidate, block))
}

fn has_competing_reachable_source(
    arena: &IrArena,
    phi_node: NodeId,
    phi_merge_block: BlockId,
    query_branch_block: BlockId,
    query_block: BlockId,
    query_source: OperandId,
) -> bool {
    let Some(phi) = arena.phi(phi_node) else {
        return false;
    };

    let mut competing: Option<BTreeSet<BlockId>> = None;
    for src in &phi.sources {
        if src.block == query_block || is_same_operand(arena, src.operand, query_source) {
            continue;
        }

        // A competing source dominated by phi_merge_block is a loop back-edge into this phi,
        // so a later iteration can overwrite query_source even when query_branch_block's guard still holds.
        if dominates(arena, phi_merge_block, src.block) {
            return true;
        }

        competing
            .get_or_insert_with(BTreeSet::new)
            .insert(src.block);
    }

    let Some(competing) = competing else {
        return false;
    };

    // Walk forward from query_block without crossing phi_merge_block or re-entering query_branch_block:
    // if any competing phi source block is reachable first (e.g. a nested override inside query_block),
    // taking query_block does not guarantee phi_node receives query_source.
    let mut seen = BTreeSet::new();
    seen.insert(query_block);
    seen.insert(phi_merge_block);
    seen.insert(query_branch_block);

    let mut stack = vec![query_block];
    while let Some(cur) = stack.pop() {
        let Some(bb) = arena.block(cur) else {
            continue;
        };
        for succ in [bb.next, bb.branch] {
            if succ.is_none() || succ == phi_merge_block || succ == query_branch_block {
                continue;
            }
            if competing.contains(&succ) {
                return true;
            }
            if seen.insert(succ) {
                stack.push(succ);
            }
        }
    }

    false
}

fn block_conditions_match(
    arena: &IrArena,
    current_block: BlockId,
    phi_node: NodeId,
    query_block: BlockId,
    query_source: OperandId,
) -> bool {
    let Some(query_guard) = try_get_block_condition(arena, query_block) else {
        return false;
    };

    let Some(phi_merge_block) = arena.phi(phi_node).map(|p| p.block) else {
        return false;
    };

    if phi_merge_block.is_none()
        || !strictly_dominates(arena, query_guard.branch_block, phi_merge_block)
        || !strictly_dominates(arena, query_guard.branch_block, current_block)
        || dominates(arena, query_block, phi_merge_block)
        || dominates(arena, query_block, current_block)
    {
        return false;
    }

    let mut matched = false;
    let mut dom = current_block;
    while dom.is_some() {
        if let Some(cur_guard) = try_get_block_condition(arena, dom) {
            if conditions_match(
                arena,
                cur_guard.condition,
                cur_guard.expected_true,
                query_guard.condition,
                query_guard.expected_true,
            ) {
                matched = true;
                break;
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

    matched
        && !has_competing_reachable_source(
            arena,
            phi_node,
            phi_merge_block,
            query_guard.branch_block,
            query_block,
            query_source,
        )
}

/// Trace `source` through matching guarded phi nodes when evaluated in `block`
/// (`Utils.FindLastOperation`).
pub fn find_last_operation(
    arena: &IrArena,
    source: OperandId,
    block: BlockId,
    recurse: bool,
) -> OperandId {
    let mut visited = BTreeSet::new();
    find_last_operation_inner(arena, source, block, recurse, &mut visited)
}

fn find_last_operation_inner(
    arena: &IrArena,
    source: OperandId,
    block: BlockId,
    recurse: bool,
    visited: &mut BTreeSet<NodeId>,
) -> OperandId {
    let asg_id = arena.operand(source).map_or(NodeId::NONE, |o| o.asg_op);
    let Some(phi) = arena.phi(asg_id) else {
        return source;
    };

    if !visited.insert(asg_id) {
        return source;
    }

    let sources: Vec<(BlockId, OperandId)> =
        phi.sources.iter().map(|s| (s.block, s.operand)).collect();
    let sources_count = sources.len();

    let mut result = source;
    let mut resolved = false;
    let mut undef_count = 0usize;

    for &(phi_block, phi_source) in sources.iter().rev() {
        let phi_src_is_phi = arena
            .operand(phi_source)
            .is_some_and(|o| arena.phi(o.asg_op).is_some());

        if block_conditions_match(arena, block, asg_id, phi_block, phi_source) {
            // nxnative (NX-155): continue through chained phis guarded by the same condition
            // (e.g. a predicated handle build followed by a predicated copy).
            result = if phi_src_is_phi {
                find_last_operation_inner(arena, phi_source, block, recurse, visited)
            } else {
                phi_source
            };
            resolved = true;
            break;
        } else if recurse && phi_src_is_phi {
            let matched = find_last_operation_inner(arena, phi_source, block, false, visited);
            if matched != phi_source {
                result = matched;
                resolved = true;
                break;
            }
        } else if arena
            .operand(phi_source)
            .is_some_and(|o| o.ty == OperandType::Undefined)
        {
            undef_count += 1;
        }
    }

    // nxnative (NX-156): of this phi alone (only when `recurse` is true), not of a nested phi
    // that merges it with something else: phi(phi(undefined, texture word), texture word | sampler word).
    if !resolved && sources_count > 0 && recurse && undef_count == sources_count - 1 {
        for &(_, phi_source) in sources.iter().rev() {
            let is_undef = arena
                .operand(phi_source)
                .is_some_and(|o| o.ty == OperandType::Undefined);
            if !is_undef {
                let phi_src_is_phi = arena
                    .operand(phi_source)
                    .is_some_and(|o| arena.phi(o.asg_op).is_some());
                result = if phi_src_is_phi {
                    find_last_operation_inner(arena, phi_source, block, true, visited)
                } else {
                    phi_source
                };
                break;
            }
        }
    }

    visited.remove(&asg_id);
    result
}

/// Remove an operation from its basic block and detach all of its source/dest def-use edges
/// without cascading into producers (`Utils.DeleteNode`).
pub fn delete_node(arena: &mut IrArena, node: NodeId) {
    arena.remove_node(node);
}
