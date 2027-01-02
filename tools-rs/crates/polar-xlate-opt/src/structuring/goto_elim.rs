// SPDX-License-Identifier: MIT
//! Structured goto elimination pass (`StructuredIr/GotoElimination.cs`).
//!
//! Modified version of the algorithm from "Taming Control Flow: A Structured Approach
//! to Eliminating Goto Statements", including Polar's `HasGotoInto` check preventing
//! pathological nested loop explosions in switch-heavy shaders (Splatoon Raiders).

use std::collections::BTreeSet;

use polar_xlate_ir::ast::{AstArena, AstBlockType, GotoStatement};
use polar_xlate_ir::{AstNodeId, Instruction, XlateError, XlateResult};

/// Eliminate all unstructured `goto` statements in `gotos`, rewriting them into structured
/// `if` / `else` / `do-while` / `break` / `continue` blocks (`GotoElimination.Eliminate`).
pub fn eliminate(arena: &mut AstArena, gotos: &mut [GotoStatement]) -> XlateResult<()> {
    for index in (0..gotos.len()).rev() {
        let mut g_block = parent_block(arena, gotos[index].goto_op);
        let mut l_block = parent_block(arena, gotos[index].label);

        let mut g_level = level(arena, g_block);
        let mut l_level = level(arena, l_block);

        if indirectly_related(arena, g_block, l_block, g_level, l_level) {
            let mut dr_block = g_block;
            let mut dr_level = g_level;

            loop {
                dr_block = arena.parent(dr_block);
                dr_level -= 1;
                if dr_block.is_none()
                    || directly_related(arena, dr_block, l_block, dr_level, l_level)
                {
                    break;
                }
            }

            move_outward(arena, gotos, index, g_level, dr_level)?;

            g_block = dr_block;
            g_level = dr_level;

            let prev = arena.prev(gotos[index].goto_op);
            if arena
                .block(prev)
                .is_some_and(|b| b.ty == AstBlockType::Else)
            {
                // It's possible that the label was enclosed inside an else block;
                // in this case we need to update the block and level, and set IsLoop
                // when the label is now before the goto due to the newly introduced else block.
                l_block = parent_block(arena, gotos[index].label);
                l_level = level(arena, l_block);

                if !indirectly_related(arena, prev, l_block, g_level + 1, l_level) {
                    gotos[index].is_loop = true;
                }
            }
        }

        if directly_related(arena, g_block, l_block, g_level, l_level) {
            if g_level > l_level {
                move_outward(arena, gotos, index, g_level, l_level)?;
            } else {
                if gotos[index].is_loop {
                    lift(arena, &mut gotos[index])?;
                }

                move_inward(arena, &gotos[index])?;
            }
        }

        let stmt = gotos[index];
        let g_block = parent_block(arena, stmt.goto_op);

        if stmt.is_loop {
            enclose_do_while(arena, &stmt, g_block, stmt.label)?;
        } else {
            let cond = stmt.condition(arena);
            let next = arena.next(stmt.goto_op);
            enclose(arena, g_block, AstBlockType::If, cond, next, stmt.label)?;
        }

        arena.block_remove(g_block, stmt.goto_op)?;
    }

    Ok(())
}

fn indirectly_related(
    arena: &AstArena,
    l_block: AstNodeId,
    r_block: AstNodeId,
    l_level: usize,
    r_level: usize,
) -> bool {
    !(l_block == r_block || directly_related(arena, l_block, r_block, l_level, r_level))
}

fn directly_related(
    arena: &AstArena,
    l_block: AstNodeId,
    r_block: AstNodeId,
    l_level: usize,
    r_level: usize,
) -> bool {
    // If the levels are equal, they can be either siblings or indirectly related.
    if l_level == r_level {
        return false;
    }

    let (mut block, mut block_lvl, other, other_lvl) = if l_level > r_level {
        (l_block, l_level, r_block, r_level)
    } else {
        (r_block, r_level, l_block, l_level)
    };

    while block_lvl >= other_lvl {
        if block == other {
            return true;
        }
        block = arena.parent(block);
        if block.is_none() || block_lvl == 0 {
            break;
        }
        block_lvl -= 1;
    }

    false
}

fn lift(arena: &mut AstArena, stmt: &mut GotoStatement) -> XlateResult<()> {
    let block = parent_block(arena, stmt.goto_op);
    let label_block = parent_block(arena, stmt.label);
    let path = backwards_path(arena, block, label_block);

    let mut loop_first_stmt = *path.last().ok_or_else(|| {
        XlateError::Internal("GotoElimination::lift encountered an empty path.".to_string())
    })?;

    if arena
        .block(loop_first_stmt)
        .is_some_and(|b| b.ty == AstBlockType::Else)
    {
        loop_first_stmt = arena.prev(loop_first_stmt);
        if !arena
            .block(loop_first_stmt)
            .is_some_and(|b| b.ty == AstBlockType::If)
        {
            return Err(XlateError::Internal(
                "Found an else without a matching if.".to_string(),
            ));
        }
    }

    let new_block = enclose_do_while(arena, stmt, block, loop_first_stmt)?;

    arena.block_remove(block, stmt.goto_op)?;
    arena.block_add_first(new_block, stmt.goto_op)?;

    stmt.is_loop = false;
    Ok(())
}

fn move_outward(
    arena: &mut AstArena,
    gotos: &[GotoStatement],
    index: usize,
    mut g_level: usize,
    l_level: usize,
) -> XlateResult<()> {
    let stmt = gotos[index];
    let origin = parent_block(arena, stmt.goto_op);
    let mut block = origin;

    // Check if a loop is enclosing the goto, and the block that is
    // directly related to the label is above the loop block.
    // In that case, we need to introduce a break to get out of the loop.
    let mut loop_block = origin;
    let mut loop_level = g_level;

    while loop_level > l_level {
        let child = loop_block;
        loop_block = arena.parent(loop_block);
        loop_level -= 1;

        if arena
            .block(child)
            .is_some_and(|b| b.ty == AstBlockType::DoWhile)
        {
            enclose_single_inst(arena, &stmt, Instruction::LOOP_BREAK)?;

            arena.block_remove(block, stmt.goto_op)?;
            arena.block_add_after(loop_block, child, stmt.goto_op)?;

            block = loop_block;
            g_level = loop_level;
        }
    }

    // Insert ifs to skip the parts that shouldn't be executed due to the goto.
    let try_insert_else = stmt.is_unconditional(arena)
        && arena
            .block(origin)
            .is_some_and(|b| b.ty == AstBlockType::If);

    while g_level > l_level {
        let cond = stmt.condition(arena);
        let next = arena.next(stmt.goto_op);
        enclose(arena, block, AstBlockType::If, cond, next, AstNodeId::NONE)?;

        arena.block_remove(block, stmt.goto_op)?;

        let mut child = block;

        // We can't move the goto in the middle of an if and an else block;
        // in this case we need to move it after the else.
        let next_child = arena.next(child);
        if arena
            .block(next_child)
            .is_some_and(|b| b.ty == AstBlockType::Else)
        {
            child = next_child;
        }

        block = arena.parent(block);
        arena.block_add_after(block, child, stmt.goto_op)?;

        g_level -= 1;

        if try_insert_else && child == origin {
            let l_block = parent_block(arena, stmt.label);
            let last = if block == l_block && !stmt.is_loop {
                stmt.label
            } else {
                AstNodeId::NONE
            };

            let first = arena.next(stmt.goto_op);

            // Without the else, what follows goes in an if (enclose above), which a goto can jump
            // into, as this one may on its way to its label or an earlier one in this if may.
            // Into an else it can only with a loop around the if and the else, which closes where
            // the else does (Splatoon Raiders uber shaders switch-chain safeguard).
            let new_block = if has_goto_into(arena, gotos, index, child, block, first, last) {
                AstNodeId::NONE
            } else {
                enclose(
                    arena,
                    block,
                    AstBlockType::Else,
                    AstNodeId::NONE,
                    first,
                    last,
                )?
            };

            if new_block.is_some() {
                arena.block_remove(block, stmt.goto_op)?;
                arena.block_add_after(block, new_block, stmt.goto_op)?;
            }
        }
    }

    Ok(())
}

/// Return whether the goto at `index`, or one not yet eliminated inside `source`,
/// has its label among `block`'s statements from `first` up to `last`.
fn has_goto_into(
    arena: &AstArena,
    gotos: &[GotoStatement],
    index: usize,
    source: AstNodeId,
    block: AstNodeId,
    first: AstNodeId,
    last: AstNodeId,
) -> bool {
    let mut range = BTreeSet::new();
    let mut node = first;
    while node != last && node.is_some() {
        range.insert(node);
        node = arena.next(node);
    }

    // Gotos are in program order, and those not yet eliminated have not moved:
    // the ones inside `source` come right before `index`.
    let mut other = index;
    loop {
        if other != index && !is_inside(arena, gotos[other].goto_op, source) {
            break;
        }

        let mut label = gotos[other].label;
        while label.is_some() && arena.parent(label) != block {
            label = arena.parent(label);
        }

        if label.is_some() && range.contains(&label) {
            return true;
        }

        if other == 0 {
            break;
        }
        other -= 1;
    }

    false
}

fn is_inside(arena: &AstArena, mut node: AstNodeId, block: AstNodeId) -> bool {
    while node.is_some() && node != block {
        node = arena.parent(node);
    }
    node.is_some()
}

fn move_inward(arena: &mut AstArena, stmt: &GotoStatement) -> XlateResult<()> {
    let mut block = parent_block(arena, stmt.goto_op);
    let label_block = parent_block(arena, stmt.label);
    let path = backwards_path(arena, block, label_block);

    for &child in path.iter().rev() {
        let mut last = child;
        let child_ty = arena.block(child).map(|b| b.ty);
        let stmt_cond = stmt.condition(arena);

        if child_ty == Some(AstBlockType::If) {
            // Modify the if condition to allow it to be entered by the goto.
            let existing = arena.block(child).map_or(AstNodeId::NONE, |b| b.condition);
            if !contains_cond_comb(arena, existing, Instruction::LOGICAL_OR, stmt_cond, false) {
                arena.block_or_condition(child, stmt_cond);
            }
        } else if child_ty == Some(AstBlockType::Else) {
            // Modify the matching if condition to force the else to be entered by the goto.
            let if_block = arena.prev(child);
            if !arena
                .block(if_block)
                .is_some_and(|b| b.ty == AstBlockType::If)
            {
                return Err(XlateError::Internal(
                    "Found an else without a matching if.".to_string(),
                ));
            }

            let existing = arena
                .block(if_block)
                .map_or(AstNodeId::NONE, |b| b.condition);
            if !contains_cond_comb(arena, existing, Instruction::LOGICAL_AND, stmt_cond, true) {
                let cond = arena.inverse_cond(stmt_cond);
                arena.block_and_condition(if_block, cond);
            }

            last = if_block;
        }

        let next = arena.next(stmt.goto_op);
        enclose(arena, block, AstBlockType::If, stmt_cond, next, last)?;

        arena.block_remove(block, stmt.goto_op)?;
        arena.block_add_first(child, stmt.goto_op)?;

        block = child;
    }

    Ok(())
}

/// Check if `node` is a left-nested chain of `inst` combining `new_cond` (or `!new_cond` when
/// `invert_new` is `true`). Matches `GotoElimination.ContainsCondComb` without allocating a
/// throwaway `LogicalNot` node when already present.
fn contains_cond_comb(
    arena: &AstArena,
    mut node: AstNodeId,
    inst: Instruction,
    new_cond: AstNodeId,
    invert_new: bool,
) -> bool {
    while let Some(op) = arena.operation(node) {
        if op.sources_count() != 2 {
            break;
        }
        let rhs = op.sources[1];
        if op.inst == inst && is_same_cond(arena, rhs, new_cond, invert_new) {
            return true;
        }
        node = op.sources[0];
    }

    false
}

fn enclose_do_while(
    arena: &mut AstArena,
    stmt: &GotoStatement,
    block: AstNodeId,
    first: AstNodeId,
) -> XlateResult<AstNodeId> {
    let stmt_cond = stmt.condition(arena);
    let is_matching_do_while = arena
        .block(block)
        .is_some_and(|b| b.ty == AstBlockType::DoWhile && first == b.head);

    if is_matching_do_while {
        let block_cond = arena.block(block).map_or(AstNodeId::NONE, |b| b.condition);
        // We only need to insert the continue if we're not at the end of the loop,
        // or if our condition is different from the loop condition.
        if arena.next(stmt.goto_op).is_some() || block_cond != stmt_cond {
            enclose_single_inst(arena, stmt, Instruction::LOOP_CONTINUE)?;
        }

        // Modify the do-while condition to allow it to continue.
        if !contains_cond_comb(arena, block_cond, Instruction::LOGICAL_OR, stmt_cond, false) {
            arena.block_or_condition(block, stmt_cond);
        }

        return Ok(block);
    }

    enclose(
        arena,
        block,
        AstBlockType::DoWhile,
        stmt_cond,
        first,
        stmt.goto_op,
    )
}

fn enclose_single_inst(
    arena: &mut AstArena,
    stmt: &GotoStatement,
    inst: Instruction,
) -> XlateResult<()> {
    let block = parent_block(arena, stmt.goto_op);
    let cond = stmt.condition(arena);
    let new_block = arena.alloc_block(AstBlockType::If, cond);

    arena.block_add_after(block, stmt.goto_op, new_block)?;

    let op = arena.alloc_op_simple(inst, Vec::new());
    arena.block_add_first(new_block, op)?;
    Ok(())
}

fn enclose(
    arena: &mut AstArena,
    block: AstNodeId,
    ty: AstBlockType,
    cond: AstNodeId,
    mut first: AstNodeId,
    last: AstNodeId,
) -> XlateResult<AstNodeId> {
    if first.is_none() || first == last {
        return Ok(AstNodeId::NONE);
    }

    let invert_cond = ty == AstBlockType::If;

    // Quick check: if we are enclosing a single block whose type and condition already match,
    // reuse it directly without wrapping or allocating a redundant LogicalNot node.
    let has_single_node = arena.next(first) == last;
    if has_single_node && block_matches(arena, first, ty, cond, invert_cond) {
        return Ok(first);
    }

    let final_cond = if invert_cond {
        arena.inverse_cond(cond)
    } else {
        cond
    };

    let new_block = arena.alloc_block(ty, final_cond);
    arena.block_add_before(block, first, new_block)?;

    while first != last {
        let next = arena.next(first);
        arena.block_remove(block, first)?;
        arena.block_add(new_block, first)?;
        first = next;
    }

    Ok(new_block)
}

fn block_matches(
    arena: &AstArena,
    node: AstNodeId,
    ty: AstBlockType,
    cond: AstNodeId,
    invert_cond: bool,
) -> bool {
    let Some(b) = arena.block(node) else {
        return false;
    };
    b.ty == ty && is_same_cond(arena, b.condition, cond, invert_cond)
}

fn is_same_cond(
    arena: &AstArena,
    mut l_cond: AstNodeId,
    r_cond: AstNodeId,
    invert_r: bool,
) -> bool {
    if invert_r {
        // Comparing `l_cond` against `LogicalNot(r_cond)`.
        let Some(l_op) = arena.operation(l_cond) else {
            return false;
        };
        if l_op.inst != Instruction::LOGICAL_NOT {
            return false;
        }
        return l_op.get_source(0) == Some(r_cond);
    }

    if let Some(l_op) = arena.operation(l_cond) {
        if l_op.inst == Instruction::LOGICAL_NOT {
            let Some(r_op) = arena.operation(r_cond) else {
                return false;
            };
            if r_op.inst != Instruction::LOGICAL_NOT {
                return false;
            }
            l_cond = l_op.get_source(0).unwrap_or(AstNodeId::NONE);
            let r_inner = r_op.get_source(0).unwrap_or(AstNodeId::NONE);
            return l_cond == r_inner;
        }
    }

    l_cond == r_cond
}

fn parent_block(arena: &AstArena, mut node: AstNodeId) -> AstNodeId {
    if arena.is_block(node) {
        return arena.parent(node);
    }
    while node.is_some() && !arena.is_block(node) {
        node = arena.parent(node);
    }
    node
}

fn backwards_path(arena: &AstArena, top: AstNodeId, bottom: AstNodeId) -> Vec<AstNodeId> {
    let mut block = bottom;
    let mut path = Vec::new();
    while block != top && block.is_some() {
        path.push(block);
        block = arena.parent(block);
    }
    path
}

fn level(arena: &AstArena, mut node: AstNodeId) -> usize {
    let mut depth = 0;
    while node.is_some() {
        depth += 1;
        node = arena.parent(node);
    }
    depth
}
