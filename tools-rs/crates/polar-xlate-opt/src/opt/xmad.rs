// SPDX-License-Identifier: MIT
//! Maxwell `XMAD` 32x32 and 32x16 integer multiply-add pattern optimizer (`XmadOptimizer.cs`).

use polar_xlate_ir::{BlockId, Instruction, IrArena, NodeId, OperandId, OperandType};

/// Collapse Maxwell `XMAD` 32x32 and 32x16 instruction sequences into native `Multiply` (+ `Add`)
/// operations within `block` (`XmadOptimizer.RunPass`).
pub fn run_pass(arena: &mut IrArena, block: BlockId) {
    let mut cur = arena.block_head(block);
    while cur.is_some() {
        let next_default = arena.next_node(cur);
        if let Some((x, y, addend)) = try_match_xmad_pattern(arena, cur) {
            let dest = arena.op(cur).map_or(OperandId::NONE, |o| o.dest());
            let inserted_tail = if let Some(addend_op) = addend {
                let temp = arena.local();
                let mul_node = arena.alloc_op(Instruction::MULTIPLY, temp, &[x, y]);
                arena.insert_after(cur, mul_node);
                let add_node = arena.alloc_op(Instruction::ADD, dest, &[temp, addend_op]);
                arena.insert_after(mul_node, add_node);
                add_node
            } else {
                let mul_node = arena.alloc_op(Instruction::MULTIPLY, dest, &[x, y]);
                arena.insert_after(cur, mul_node);
                mul_node
            };

            super::remove_node(arena, cur);
            cur = arena.next_node(inserted_tail);
        } else {
            cur = next_default;
        }
    }
}

fn try_match_xmad_pattern(
    arena: &IrArena,
    node: NodeId,
) -> Option<(OperandId, OperandId, Option<OperandId>)> {
    try_match_xmad_32x32(arena, node).or_else(|| try_match_xmad_32x16(arena, node))
}

fn try_match_xmad_32x32(
    arena: &IrArena,
    node: NodeId,
) -> Option<(OperandId, OperandId, Option<OperandId>)> {
    let op = arena.op(node)?;
    if op.inst != Instruction::ADD || op.sources.len() < 2 {
        return None;
    }

    let src1 = op.sources[0];
    let src2 = op.sources[1];

    let add_op_id = arena.operand(src2)?.asg_op;
    let add_op = arena.op(add_op_id)?;
    if add_op.inst != Instruction::ADD || add_op.sources.len() < 2 {
        return None;
    }

    let low_times_low_result = get_copy_source(arena, add_op.sources[0]);
    let low_times_low_op = arena.operand(low_times_low_result)?.asg_op;
    let (x, y, addend) = try_match_low_times_low(arena, low_times_low_op)?;

    let shifted_src = get_shifted_16_source(arena, add_op.sources[1], Instruction::SHIFT_LEFT)?;
    let low_times_high_result = get_copy_source(arena, shifted_src);
    let low_times_high_op = arena.operand(low_times_high_result)?.asg_op;
    if !try_match_low_times_high(arena, low_times_high_op, x, y) {
        return None;
    }

    let high_times_high_op = arena.operand(src1)?.asg_op;
    if !try_match_high_times_high(arena, high_times_high_op, x, low_times_high_result) {
        return None;
    }

    Some((x, y, addend))
}

fn try_match_xmad_32x16(
    arena: &IrArena,
    node: NodeId,
) -> Option<(OperandId, OperandId, Option<OperandId>)> {
    let op = arena.op(node)?;
    if op.inst != Instruction::ADD || op.sources.len() < 2 {
        return None;
    }

    let src1 = op.sources[0];
    let src2 = op.sources[1];

    let low_times_low_result = get_copy_source(arena, src2);
    let low_times_low_op = arena.operand(low_times_low_result)?.asg_op;
    let (x, y, addend) = try_match_low_times_low(arena, low_times_low_op)?;

    let high_times_low_op = arena.operand(src1)?.asg_op;
    if !try_match_high_times_low(arena, high_times_low_op, x, y) {
        return None;
    }

    let y_op = arena.operand(y)?;
    if y_op.ty == OperandType::Constant && i32::from(y_op.value as u16) == y_op.value {
        Some((x, y, addend))
    } else {
        None
    }
}

fn try_match_low_times_low(
    arena: &IrArena,
    mut node: NodeId,
) -> Option<(OperandId, OperandId, Option<OperandId>)> {
    // x = x & 0xFFFF
    // y = y & 0xFFFF
    // lowTimesLow = x * y (+ addend)
    let mut op = arena.op(node)?;
    let mut addend = None;

    if op.inst == Instruction::ADD {
        if op.sources.len() < 2 {
            return None;
        }
        let mul_node = arena.operand(op.sources[0])?.asg_op;
        addend = Some(op.sources[1]);
        node = mul_node;
        op = arena.op(node)?;
    }

    if op.inst != Instruction::MULTIPLY || op.sources.len() < 2 {
        return None;
    }

    let x = get_masked_16_source(arena, op.sources[0])?;
    let y = get_masked_16_source(arena, op.sources[1])?;
    Some((x, y, addend))
}

fn try_match_low_times_high(arena: &IrArena, node: NodeId, x: OperandId, y: OperandId) -> bool {
    // xLow = x & 0xFFFF
    // yHigh = y >> 16
    // lowTimesHigh = xLow * yHigh
    // result = (lowTimesHigh & 0xFFFF) | (y << 16)
    let Some(op) = arena.op(node) else {
        return false;
    };
    if op.inst != Instruction::BITWISE_OR || op.sources.len() < 2 {
        return false;
    }

    let Some(mul_result) = get_masked_16_source(arena, op.sources[0]) else {
        return false;
    };
    let mul_result = get_copy_source(arena, mul_result);

    let mul_op_id = arena.operand(mul_result).map_or(NodeId::NONE, |o| o.asg_op);
    let Some(mul_op) = arena.op(mul_op_id) else {
        return false;
    };
    if mul_op.inst != Instruction::MULTIPLY || mul_op.sources.len() < 2 {
        return false;
    }

    if get_masked_16_source(arena, mul_op.sources[0]) != Some(x) {
        return false;
    }

    if get_shifted_16_source(arena, mul_op.sources[1], Instruction::SHIFT_RIGHT_U32) != Some(y) {
        return false;
    }

    get_shifted_16_source(arena, op.sources[1], Instruction::SHIFT_LEFT) == Some(y)
}

fn try_match_high_times_low(arena: &IrArena, node: NodeId, x: OperandId, y: OperandId) -> bool {
    // xHigh = x >> 16
    // yLow = y & 0xFFFF
    // highTimesLow = xHigh * yLow
    // result = highTimesLow << 16
    let Some(op) = arena.op(node) else {
        return false;
    };
    if op.inst != Instruction::SHIFT_LEFT
        || op.sources.len() < 2
        || !is_const(arena, op.sources[1], 16)
    {
        return false;
    }

    let mul_op_id = arena
        .operand(op.sources[0])
        .map_or(NodeId::NONE, |o| o.asg_op);
    let Some(mul_op) = arena.op(mul_op_id) else {
        return false;
    };
    if mul_op.inst != Instruction::MULTIPLY || mul_op.sources.len() < 2 {
        return false;
    }

    if get_shifted_16_source(arena, mul_op.sources[0], Instruction::SHIFT_RIGHT_U32) != Some(x) {
        return false;
    }

    let Some(src2) = get_masked_16_source(arena, mul_op.sources[1]) else {
        return false;
    };
    let (Some(o_src2), Some(o_y)) = (arena.operand(src2), arena.operand(y)) else {
        return false;
    };
    o_src2.ty == o_y.ty && o_src2.value == o_y.value
}

fn try_match_high_times_high(
    arena: &IrArena,
    node: NodeId,
    x: OperandId,
    low_times_high_result: OperandId,
) -> bool {
    // xHigh = x >> 16
    // lowTimesHighResultHigh = lowTimesHighResult >> 16
    // highTimesHigh = xHigh * lowTimesHighResultHigh
    // result = highTimesHigh << 16
    let Some(op) = arena.op(node) else {
        return false;
    };
    if op.inst != Instruction::SHIFT_LEFT
        || op.sources.len() < 2
        || !is_const(arena, op.sources[1], 16)
    {
        return false;
    }

    let mul_op_id = arena
        .operand(op.sources[0])
        .map_or(NodeId::NONE, |o| o.asg_op);
    let Some(mul_op) = arena.op(mul_op_id) else {
        return false;
    };
    if mul_op.inst != Instruction::MULTIPLY || mul_op.sources.len() < 2 {
        return false;
    }

    if get_shifted_16_source(arena, mul_op.sources[0], Instruction::SHIFT_RIGHT_U32) != Some(x) {
        return false;
    }

    let Some(shifted) =
        get_shifted_16_source(arena, mul_op.sources[1], Instruction::SHIFT_RIGHT_U32)
    else {
        return false;
    };
    get_copy_source(arena, shifted) == low_times_high_result
}

fn get_masked_16_source(arena: &IrArena, value: OperandId) -> Option<OperandId> {
    let asg = arena.operand(value)?.asg_op;
    let op = arena.op(asg)?;
    if op.inst != Instruction::BITWISE_AND
        || op.sources.len() < 2
        || !is_const(arena, op.sources[1], i32::from(u16::MAX))
    {
        return None;
    }
    Some(op.sources[0])
}

fn get_shifted_16_source(
    arena: &IrArena,
    value: OperandId,
    shift_inst: Instruction,
) -> Option<OperandId> {
    let asg = arena.operand(value)?.asg_op;
    let op = arena.op(asg)?;
    if op.inst != shift_inst || op.sources.len() < 2 || !is_const(arena, op.sources[1], 16) {
        return None;
    }
    Some(op.sources[0])
}

fn get_copy_source(arena: &IrArena, mut value: OperandId) -> OperandId {
    let mut steps = 0usize;
    while steps < 64 {
        let asg = arena.operand(value).map_or(NodeId::NONE, |o| o.asg_op);
        let Some(op) = arena.op(asg) else {
            break;
        };
        if !is_copy(arena, op) {
            break;
        }
        let Some(src0) = op.get_source(0) else {
            break;
        };
        if src0 == value {
            break;
        }
        value = src0;
        steps += 1;
    }
    value
}

fn is_copy(arena: &IrArena, op: &polar_xlate_ir::OperationData) -> bool {
    op.inst == Instruction::COPY
        || (op.inst == Instruction::ADD
            && op.sources.len() >= 2
            && is_const(arena, op.sources[1], 0))
}

#[inline]
fn is_const(arena: &IrArena, operand: OperandId, value: i32) -> bool {
    arena
        .operand(operand)
        .is_some_and(|o| o.ty == OperandType::Constant && o.value == value)
}
