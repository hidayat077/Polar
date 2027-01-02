// SPDX-License-Identifier: MIT
//! Polar `nxnative:` (`NX-087`) subgroup loop-exit cohort preservation
//! (`StructuredIr/LoopExitCohort.cs`).
//!
//! Keeps a loop exit's target block inside the iteration that left the loop when that target
//! executes subgroup operations (directly or via a callee), preserving per-iteration warp cohorts
//! for warp-aggregated atomics (e.g. PRAGMATA `SURED.MIN`) and avoiding invalid `return; break;`
//! tails (Sonic Frontiers).

use polar_xlate_ir::ast::{AstArena, AstBlockType, AstNodeKind};
use polar_xlate_ir::{
    ir_consts, AggregateType, AstNodeId, FuncId, Instruction, IrArena, OperandType, XlateResult,
};

/// Move eligible loop-exit target blocks containing subgroup operations back inside their
/// `if (f) { break; }` branch (`LoopExitCohort.Apply`).
pub fn apply(
    arena: &mut AstArena,
    main_block: AstNodeId,
    callee_has_subgroup_ops: &dyn Fn(i32) -> bool,
) -> XlateResult<()> {
    let mut loops = Vec::new();
    collect_loops(arena, main_block, &mut loops);

    for loop_blk in loops {
        try_move(arena, main_block, loop_blk, callee_has_subgroup_ops)?;
    }
    Ok(())
}

/// Compute which IR functions execute subgroup operations directly or transitively through callees
/// (`LoopExitCohort.SubgroupFunctions`, `NX-095`).
pub fn subgroup_functions(ir_arena: &IrArena, functions: &[FuncId]) -> Vec<bool> {
    let count = functions.len();
    let mut has = vec![false; count];
    let mut callees: Vec<Vec<i32>> = vec![Vec::new(); count];

    for (index, &func_id) in functions.iter().enumerate() {
        let Some(func) = ir_arena.function(func_id) else {
            continue;
        };
        for &blk_id in &func.blocks {
            let mut node = ir_arena.block_head(blk_id);
            while node.is_some() {
                if let Some(op) = ir_arena.op(node) {
                    let inst = op.inst.base();
                    if is_subgroup_inst(inst) {
                        has[index] = true;
                    } else if inst == Instruction::CALL {
                        if let Some(src0) = op.get_source(0).and_then(|id| ir_arena.operand(id)) {
                            if src0.ty == OperandType::Constant {
                                callees[index].push(src0.value);
                            }
                        }
                    }
                }
                node = ir_arena.next_node(node);
            }
        }
    }

    let mut changed = true;
    while changed {
        changed = false;
        for index in 0..count {
            if !has[index]
                && callees[index]
                    .iter()
                    .any(|&callee| callee >= 0 && (callee as usize) < count && has[callee as usize])
            {
                has[index] = true;
                changed = true;
            }
        }
    }

    has
}

#[inline]
const fn is_subgroup_inst(inst: Instruction) -> bool {
    matches!(
        inst,
        Instruction::BALLOT
            | Instruction::SHUFFLE
            | Instruction::SHUFFLE_DOWN
            | Instruction::SHUFFLE_UP
            | Instruction::SHUFFLE_XOR
            | Instruction::VOTE_ALL
            | Instruction::VOTE_ALL_EQUAL
            | Instruction::VOTE_ANY
            | Instruction::SUBGROUP_BARRIER
    )
}

fn collect_loops(arena: &AstArena, block: AstNodeId, loops: &mut Vec<AstNodeId>) {
    let mut node = arena.block_first(block);
    while node.is_some() {
        if let Some(b) = arena.block(node) {
            if b.ty == AstBlockType::DoWhile {
                loops.push(node);
            }
            collect_loops(arena, node, loops);
        }
        node = arena.next(node);
    }
}

fn try_move(
    arena: &mut AstArena,
    main_block: AstNodeId,
    loop_blk: AstNodeId,
    callee_has_subgroup_ops: &dyn Fn(i32) -> bool,
) -> XlateResult<()> {
    if arena.parent(loop_blk).is_none() {
        return Ok(());
    }

    // Walk `if (!f)` blocks after the loop, then check the target block.
    let mut flag = AstNodeId::NONE;
    let mut node = arena.next(loop_blk);

    while let Some(if_blk) = arena.block(node) {
        if if_blk.ty != AstBlockType::If {
            break;
        }
        let cond = if_blk.condition;
        let Some(neg) = arena.operation(cond) else {
            break;
        };
        if neg.inst != Instruction::LOGICAL_NOT {
            break;
        }
        let Some(not_flag) = neg.get_source(0) else {
            break;
        };
        let is_local = arena
            .operand(not_flag)
            .is_some_and(|o| o.ty == OperandType::LocalVariable);
        if !is_local || (flag.is_some() && flag != not_flag) {
            break;
        }
        flag = not_flag;
        node = arena.next(node);
    }

    let target = node;
    let Some(target_blk) = arena.block(target) else {
        return Ok(());
    };
    if target_blk.ty != AstBlockType::If {
        return Ok(());
    }
    let target_cond = target_blk.condition;

    let target_flag = match arena.kind(target_cond) {
        Some(AstNodeKind::Operand(op)) if op.ty == OperandType::LocalVariable => target_cond,
        Some(AstNodeKind::Operation(op)) if op.inst == Instruction::LOGICAL_OR => {
            let s0 = op.get_source(0).unwrap_or(AstNodeId::NONE);
            let s1 = op.get_source(1).unwrap_or(AstNodeId::NONE);
            if is_const_false(arena, s0)
                && arena
                    .operand(s1)
                    .is_some_and(|o| o.ty == OperandType::LocalVariable)
            {
                s1
            } else {
                AstNodeId::NONE
            }
        }
        _ => AstNodeId::NONE,
    };

    if target_flag.is_none()
        || (flag.is_some() && flag != target_flag)
        || !arena
            .operand(target_flag)
            .is_some_and(|o| o.var_type == AggregateType::BOOL)
    {
        return Ok(());
    }

    flag = target_flag;

    let after_target = arena.next(target);
    if arena
        .block(after_target)
        .is_some_and(|b| matches!(b.ty, AstBlockType::Else | AstBlockType::ElseIf))
    {
        return Ok(());
    }

    // The label (`f = false`), and no other mention of `flag` in `target`.
    let mut label = AstNodeId::NONE;
    let mut child = arena.block_first(target);
    while child.is_some() {
        let is_label = label.is_none()
            && arena
                .assignment(child)
                .is_some_and(|a| a.destination == flag && is_const_false(arena, a.source));
        if is_label {
            label = child;
        } else if mentions(arena, child, flag) {
            return Ok(());
        }
        child = arena.next(child);
    }

    if label.is_none()
        || has_loop_exit(arena, target)
        || !has_subgroup_ops(arena, target, callee_has_subgroup_ops)
    {
        return Ok(());
    }

    // All assignments to `flag` in the function: constant false, except one `f = X; if (f) { break; }`
    // leaving this loop.
    let mut writes = Vec::new();
    if !collect_writes(arena, main_block, flag, &mut writes) {
        return Ok(());
    }

    let mut break_if = AstNodeId::NONE;
    for write in writes {
        let src = arena
            .assignment(write)
            .map_or(AstNodeId::NONE, |a| a.source);
        if is_const_false(arena, src) {
            continue;
        }

        let candidate = arena.next(write);
        let matches_break_if = break_if.is_none()
            && arena.block(candidate).is_some_and(|b| {
                b.ty == AstBlockType::If
                    && b.len == 1
                    && b.condition == flag
                    && arena
                        .operation(b.head)
                        .is_some_and(|op| op.inst == Instruction::LOOP_BREAK)
            })
            && enclosing_loop(arena, candidate) == loop_blk;

        if !matches_break_if {
            return Ok(());
        }

        break_if = candidate;
    }

    if break_if.is_none() || !starts_with_reset(arena, main_block, flag, loop_blk) {
        return Ok(());
    }

    // Move `B` into `if (f) { B; break; }`, and leave the reset `f = false` where `target` was.
    let loop_break = arena.block_first(break_if);

    let mut child = arena.block_first(target);
    while child.is_some() {
        let next = arena.next(child);
        if child != label {
            arena.block_remove(target, child)?;
            arena.block_add_before(break_if, loop_break, child)?;
        }
        child = next;
    }

    // A `B` that ends the program (`return` or `discard`) leaves no path to `break`, and code
    // generators treat a block's last statement as its terminator (Sonic Frontiers fix).
    let prev_of_break = arena.prev(loop_break);
    if arena
        .operation(prev_of_break)
        .is_some_and(|op| matches!(op.inst, Instruction::RETURN | Instruction::DISCARD))
    {
        arena.block_remove(break_if, loop_break)?;
    }

    let parent = arena.parent(target);
    arena.block_remove(target, label)?;
    arena.block_add_before(parent, target, label)?;
    arena.block_remove(parent, target)?;
    arena.set_block_condition(target, AstNodeId::NONE);

    Ok(())
}

fn is_const_false(arena: &AstArena, node: AstNodeId) -> bool {
    arena
        .operand(node)
        .is_some_and(|op| op.ty == OperandType::Constant && op.value == ir_consts::FALSE)
}

fn enclosing_loop(arena: &AstArena, node: AstNodeId) -> AstNodeId {
    let mut block = arena.parent(node);
    while block.is_some() {
        if arena
            .block(block)
            .is_some_and(|b| b.ty == AstBlockType::DoWhile)
        {
            return block;
        }
        block = arena.parent(block);
    }
    AstNodeId::NONE
}

/// Return `true` when `main_block` has a direct child `f = false` before the statement holding `loop_blk`.
fn starts_with_reset(
    arena: &AstArena,
    main_block: AstNodeId,
    flag: AstNodeId,
    loop_blk: AstNodeId,
) -> bool {
    let mut top = loop_blk;
    while top.is_some() && arena.parent(top) != main_block {
        top = arena.parent(top);
    }

    let mut node = arena.block_first(main_block);
    while node.is_some() && node != top {
        if arena
            .assignment(node)
            .is_some_and(|a| a.destination == flag && is_const_false(arena, a.source))
        {
            return true;
        }
        node = arena.next(node);
    }

    false
}

/// Collect all `AstAssignment` writes to `flag`; returns `false` if any operation writes `flag`
/// directly (e.g. as an out-argument).
fn collect_writes(
    arena: &AstArena,
    block: AstNodeId,
    flag: AstNodeId,
    writes: &mut Vec<AstNodeId>,
) -> bool {
    let mut node = arena.block_first(block);
    while node.is_some() {
        match arena.kind(node) {
            Some(AstNodeKind::Block(_)) => {
                if !collect_writes(arena, node, flag, writes) {
                    return false;
                }
            }
            Some(AstNodeKind::Assignment(asg)) if asg.destination == flag => {
                writes.push(node);
            }
            Some(AstNodeKind::Operation(_)) if writes_operand(arena, node, flag) => {
                return false;
            }
            _ => {}
        }
        node = arena.next(node);
    }
    true
}

fn writes_operand(arena: &AstArena, operation: AstNodeId, flag: AstNodeId) -> bool {
    arena
        .operand(flag)
        .is_some_and(|op| op.defs.contains(&operation))
}

fn mentions(arena: &AstArena, node: AstNodeId, flag: AstNodeId) -> bool {
    match arena.kind(node) {
        Some(AstNodeKind::Operand(_)) => node == flag,
        Some(AstNodeKind::Assignment(asg)) => {
            let dest = asg.destination;
            let src = asg.source;
            mentions(arena, dest, flag) || mentions(arena, src, flag)
        }
        Some(AstNodeKind::Operation(op)) => {
            let sources_len = op.sources.len();
            for i in 0..sources_len {
                let src = arena
                    .operation(node)
                    .and_then(|o| o.get_source(i))
                    .unwrap_or(AstNodeId::NONE);
                if mentions(arena, src, flag) {
                    return true;
                }
            }
            writes_operand(arena, node, flag)
        }
        Some(AstNodeKind::Block(blk)) => {
            let cond = blk.condition;
            if cond.is_some() && mentions(arena, cond, flag) {
                return true;
            }
            let mut child = blk.head;
            while child.is_some() {
                if mentions(arena, child, flag) {
                    return true;
                }
                child = arena.next(child);
            }
            false
        }
        _ => false,
    }
}

/// Return `true` when `block` contains a `break` or `continue` that exits an enclosing loop
/// (ignoring breaks/continues nested inside inner `DoWhile` loops).
fn has_loop_exit(arena: &AstArena, block: AstNodeId) -> bool {
    let mut node = arena.block_first(block);
    while node.is_some() {
        match arena.kind(node) {
            Some(AstNodeKind::Operation(op))
                if matches!(
                    op.inst,
                    Instruction::LOOP_BREAK | Instruction::LOOP_CONTINUE
                ) =>
            {
                return true;
            }
            Some(AstNodeKind::Block(child))
                if child.ty != AstBlockType::DoWhile && has_loop_exit(arena, node) =>
            {
                return true;
            }
            _ => {}
        }
        node = arena.next(node);
    }
    false
}

fn has_subgroup_ops(
    arena: &AstArena,
    node: AstNodeId,
    callee_has_subgroup_ops: &dyn Fn(i32) -> bool,
) -> bool {
    match arena.kind(node) {
        Some(AstNodeKind::Assignment(asg)) => {
            has_subgroup_ops(arena, asg.source, callee_has_subgroup_ops)
        }
        Some(AstNodeKind::Operation(op)) => {
            let inst = op.inst.base();
            if is_subgroup_inst(inst) {
                return true;
            }
            if inst == Instruction::CALL {
                if let Some(callee) = op.get_source(0).and_then(|s| arena.operand(s)) {
                    if callee.ty == OperandType::Constant && callee_has_subgroup_ops(callee.value) {
                        return true;
                    }
                }
            }
            let sources_len = op.sources.len();
            for i in 0..sources_len {
                let src = arena
                    .operation(node)
                    .and_then(|o| o.get_source(i))
                    .unwrap_or(AstNodeId::NONE);
                if has_subgroup_ops(arena, src, callee_has_subgroup_ops) {
                    return true;
                }
            }
            false
        }
        Some(AstNodeKind::Block(blk)) => {
            let cond = blk.condition;
            if cond.is_some() && has_subgroup_ops(arena, cond, callee_has_subgroup_ops) {
                return true;
            }
            let mut child = blk.head;
            while child.is_some() {
                if has_subgroup_ops(arena, child, callee_has_subgroup_ops) {
                    return true;
                }
                child = arena.next(child);
            }
            false
        }
        _ => false,
    }
}
