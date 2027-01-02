// SPDX-License-Identifier: MIT
//! Algebraic simplification pass (`Simplification.cs`).

use polar_xlate_ir::{Instruction, IrArena, NodeId, OperandId, OperandType};

const ALL_ONES: i32 = !0;

/// Apply algebraic simplifications to `node` in place (`Simplification.RunPass`).
pub fn run_pass(arena: &mut IrArena, node: NodeId) {
    let Some(inst) = arena.op(node).map(|o| o.inst) else {
        return;
    };

    match inst {
        Instruction::ADD => try_eliminate_binary_op_commutative(arena, node, 0),
        Instruction::BITWISE_AND => try_eliminate_bitwise_and(arena, node),
        Instruction::BITWISE_EXCLUSIVE_OR => {
            if !try_eliminate_xor_swap(arena, node) {
                try_eliminate_binary_op_commutative(arena, node, 0);
            }
        }
        Instruction::BITWISE_OR => try_eliminate_bitwise_or(arena, node),
        Instruction::COMPARE_NOT_EQUAL => try_eliminate_compare_not_equal(arena, node),
        Instruction::CONDITIONAL_SELECT => try_eliminate_conditional_select(arena, node),
        Instruction::DIVIDE => try_eliminate_binary_op_y(arena, node, 1),
        Instruction::MULTIPLY => try_eliminate_binary_op_commutative(arena, node, 1),
        Instruction::SHIFT_LEFT
        | Instruction::SHIFT_RIGHT_S32
        | Instruction::SHIFT_RIGHT_U32
        | Instruction::SUBTRACT => try_eliminate_binary_op_y(arena, node, 0),
        _ => {}
    }
}

fn try_eliminate_bitwise_and(arena: &mut IrArena, node: NodeId) {
    // Recognize (in order):
    //  x & 0xFFFFFFFF == x,          0xFFFFFFFF & y == y,
    //  x & 0x00000000 == 0x00000000, 0x00000000 & y == 0x00000000
    let Some((x, y)) = binary_sources(arena, node) else {
        return;
    };

    if is_const_equal(arena, x, ALL_ONES) {
        arena.turn_into_copy(node, y);
    } else if is_const_equal(arena, y, ALL_ONES) {
        arena.turn_into_copy(node, x);
    } else if is_const_equal(arena, x, 0) || is_const_equal(arena, y, 0) {
        let zero = arena.const_i32(0);
        arena.turn_into_copy(node, zero);
    }
}

fn try_eliminate_xor_swap(arena: &mut IrArena, x_copy_op: NodeId) -> bool {
    // Recognize SSA XOR swap:
    //  x2 = x ^ y
    //  y2 = x2 ^ y
    //  x3 = x2 ^ y2
    // Transform into:
    //  x2 = y
    //  y2 = x
    //  x3 = x2
    let Some((x_op_id, y_op_id)) = binary_sources(arena, x_copy_op) else {
        return false;
    };

    let t_copy_id = arena.operand(x_op_id).map_or(NodeId::NONE, |o| o.asg_op);
    let y_copy_id = arena.operand(y_op_id).map_or(NodeId::NONE, |o| o.asg_op);

    let (Some(t_op), Some(y_op)) = (arena.op(t_copy_id), arena.op(y_copy_id)) else {
        return false;
    };
    if t_op.inst != Instruction::BITWISE_EXCLUSIVE_OR
        || y_op.inst != Instruction::BITWISE_EXCLUSIVE_OR
        || t_copy_id == y_copy_id
    {
        return false;
    }

    let (Some(t_src0), Some(t_src1)) = (t_op.get_source(0), t_op.get_source(1)) else {
        return false;
    };
    let (Some(y_src0), Some(y_src1)) = (y_op.get_source(0), y_op.get_source(1)) else {
        return false;
    };

    let x_uses = arena.operand(x_op_id).map_or(0, |o| o.use_ops.len());
    if y_src0 != x_op_id || y_src1 != t_src1 || x_uses != 2 {
        return false;
    }

    let t_dest = t_op.dest();
    arena.turn_into_copy(t_copy_id, t_src1); // Temp = Y
    arena.turn_into_copy(y_copy_id, t_src0); // Y = X
    arena.turn_into_copy(x_copy_op, t_dest); // X = Temp

    true
}

fn try_eliminate_bitwise_or(arena: &mut IrArena, node: NodeId) {
    // Recognize (in order):
    //  x | 0x00000000 == x,          0x00000000 | y == y,
    //  x | 0xFFFFFFFF == 0xFFFFFFFF, 0xFFFFFFFF | y == 0xFFFFFFFF
    let Some((x, y)) = binary_sources(arena, node) else {
        return;
    };

    if is_const_equal(arena, x, 0) {
        arena.turn_into_copy(node, y);
    } else if is_const_equal(arena, y, 0) {
        arena.turn_into_copy(node, x);
    } else if is_const_equal(arena, x, ALL_ONES) || is_const_equal(arena, y, ALL_ONES) {
        let all_ones = arena.const_i32(ALL_ONES);
        arena.turn_into_copy(node, all_ones);
    }
}

fn try_eliminate_binary_op_y(arena: &mut IrArena, node: NodeId, comparand: i32) {
    let Some((x, y)) = binary_sources(arena, node) else {
        return;
    };
    if is_const_equal(arena, y, comparand) {
        arena.turn_into_copy(node, x);
    }
}

fn try_eliminate_binary_op_commutative(arena: &mut IrArena, node: NodeId, comparand: i32) {
    let Some((x, y)) = binary_sources(arena, node) else {
        return;
    };
    if is_const_equal(arena, x, comparand) {
        arena.turn_into_copy(node, y);
    } else if is_const_equal(arena, y, comparand) {
        arena.turn_into_copy(node, x);
    }
}

fn try_eliminate_compare_not_equal(arena: &mut IrArena, node: NodeId) {
    // Comparisons return 0 (false) or -1 (true), so `cmp != 0` is redundant.
    let Some((mut lhs, mut rhs)) = binary_sources(arena, node) else {
        return;
    };

    if arena
        .operand(lhs)
        .is_some_and(|o| o.ty == OperandType::Constant)
    {
        std::mem::swap(&mut lhs, &mut rhs);
    }

    if !is_const_equal(arena, rhs, 0) {
        return;
    }

    let lhs_asg = arena.operand(lhs).map_or(NodeId::NONE, |o| o.asg_op);
    if !arena
        .op(lhs_asg)
        .is_some_and(|cmp_op| cmp_op.inst.is_comparison())
    {
        return;
    }

    arena.turn_into_copy(node, lhs);
}

fn try_eliminate_conditional_select(arena: &mut IrArena, node: NodeId) {
    let Some(op) = arena.op(node) else {
        return;
    };
    if op.sources.len() < 3 {
        return;
    }
    let cond_id = op.sources[0];
    let Some(cond) = arena.operand(cond_id) else {
        return;
    };
    if cond.ty != OperandType::Constant {
        return;
    }
    let src = if cond.value != 0 {
        op.sources[1]
    } else {
        op.sources[2]
    };
    arena.turn_into_copy(node, src);
}

#[inline]
fn binary_sources(arena: &IrArena, node: NodeId) -> Option<(OperandId, OperandId)> {
    let op = arena.op(node)?;
    if op.sources.len() < 2 {
        return None;
    }
    Some((op.sources[0], op.sources[1]))
}

#[inline]
fn is_const_equal(arena: &IrArena, operand: OperandId, comparand: i32) -> bool {
    arena
        .operand(operand)
        .is_some_and(|o| o.ty == OperandType::Constant && o.value == comparand)
}
