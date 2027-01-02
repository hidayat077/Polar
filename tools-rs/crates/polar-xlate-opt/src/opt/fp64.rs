// SPDX-License-Identifier: MIT
//! FP64-to-FP32 software lowering pass for hosts without native `shaderFloat64` (`DoubleToFloat.cs`).

use polar_xlate_ir::{BlockId, Instruction, IrArena, NodeId, OperandId};

use crate::helpers::{HelperFunctionManager, HelperFunctionName};

use super::utils;

/// Lower all FP64 operations and `PackDouble2x32` / `UnpackDouble2x32` conversions in `block`
/// to FP32 equivalents and software helper calls (`DoubleToFloat.RunPass`).
pub fn run_pass(arena: &mut IrArena, hfm: &mut HelperFunctionManager, block: BlockId) {
    let mut cur = arena.block_head(block);
    while cur.is_some() {
        let next = arena.next_node(cur);
        if arena.op(cur).is_some() {
            let after = insert_soft_float64(arena, hfm, cur);
            cur = arena.next_node(after);
        } else {
            cur = next;
        }
    }
}

fn insert_soft_float64(
    arena: &mut IrArena,
    hfm: &mut HelperFunctionManager,
    node: NodeId,
) -> NodeId {
    let Some(op) = arena.op(node) else {
        return node;
    };
    let inst = op.inst;
    let index = op.index;
    let dest = op.dest();
    let sources = op.sources.clone();

    if inst == Instruction::PACK_DOUBLE_2X32 && sources.len() >= 2 {
        let Ok(func_id) =
            hfm.get_or_create_function_id(arena, HelperFunctionName::ConvertDoubleToFloat)
        else {
            return node;
        };
        let fn_const = arena.const_i32(func_id as i32);

        arena.set_single_dest(node, OperandId::NONE);
        let call_node = arena.alloc_indexed_op(
            Instruction::CALL,
            0,
            dest,
            &[fn_const, sources[0], sources[1]],
        );
        arena.insert_before(node, call_node);
        utils::delete_node(arena, node);
        call_node
    } else if inst == Instruction::UNPACK_DOUBLE_2X32 && !sources.is_empty() {
        let Ok(func_id) =
            hfm.get_or_create_function_id(arena, HelperFunctionName::ConvertFloatToDouble)
        else {
            return node;
        };
        let fn_const = arena.const_i32(func_id as i32);

        let result_low = if index == 0 { dest } else { arena.local() };
        let result_high = if index == 1 { dest } else { arena.local() };

        arena.set_single_dest(node, OperandId::NONE);
        let call_node = arena.alloc_indexed_op(
            Instruction::CALL,
            0,
            OperandId::NONE,
            &[fn_const, sources[0], result_low, result_high],
        );
        arena.insert_before(node, call_node);
        utils::delete_node(arena, node);
        call_node
    } else {
        arena.turn_double_into_float(node);
        node
    }
}
