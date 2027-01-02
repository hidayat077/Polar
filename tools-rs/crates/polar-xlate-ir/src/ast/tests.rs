// SPDX-License-Identifier: MIT
//! Unit tests for `polar-xlate-ir::ast` (WU-7.7.1).

use super::*;
use crate::arena::IrArena;
use crate::flags::{AggregateType, SamplerType};
use crate::ir::{Instruction, IoVariable, OperandType, StorageKind, TextureFlags};
use crate::properties::IoDefinition;
use crate::types::{SetBindingPair, TextureFormat};
use crate::AstNodeId;

#[test]
fn ast_arena_block_linked_list_and_errors() {
    let mut arena = AstArena::new();
    let main = arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    let c1 = arena.alloc_comment("first");
    let c2 = arena.alloc_comment("second");
    let c3 = arena.alloc_comment("third");
    let c0 = arena.alloc_comment("zero");

    assert!(arena.block_add(main, c1).is_ok());
    assert!(arena.block_add(main, c3).is_ok());
    assert!(arena.block_add_after(main, c1, c2).is_ok());
    assert!(arena.block_add_first(main, c0).is_ok());

    assert_eq!(arena.block_children(main), vec![c0, c1, c2, c3]);
    assert_eq!(arena.block_first(main), c0);
    assert_eq!(arena.block_last(main), c3);
    assert_eq!(arena.block_len(main), 4);
    assert_eq!(arena.parent(c2), main);
    assert_eq!(arena.prev(c2), c1);
    assert_eq!(arena.next(c2), c3);

    // Double-parenting must return Err instead of panicking.
    assert!(arena.block_add(main, c1).is_err());

    // Insert before head updates head cleanly.
    let cm1 = arena.alloc_comment("minus_one");
    assert!(arena.block_add_before(main, c0, cm1).is_ok());
    assert_eq!(arena.block_first(main), cm1);
    assert_eq!(arena.block_children(main), vec![cm1, c0, c1, c2, c3]);

    // Remove middle and re-insert elsewhere.
    assert!(arena.block_remove(main, c2).is_ok());
    assert_eq!(arena.parent(c2), AstNodeId::NONE);
    assert_eq!(arena.prev(c2), AstNodeId::NONE);
    assert_eq!(arena.next(c2), AstNodeId::NONE);
    assert_eq!(arena.block_children(main), vec![cm1, c0, c1, c3]);
    assert_eq!(arena.prev(c3), c1);
    assert_eq!(arena.next(c1), c3);

    // Moving detached node into a child block succeeds.
    let child = arena.alloc_block(AstBlockType::Else, AstNodeId::NONE);
    assert!(arena.block_add(main, child).is_ok());
    assert!(arena.block_add(child, c2).is_ok());
    assert_eq!(arena.parent(c2), child);
}

#[test]
fn ast_arena_def_use_tracking_and_condition_helpers() {
    let mut arena = AstArena::new();
    let x = arena.local_operand(AggregateType::BOOL);
    let y = arena.local_operand(AggregateType::BOOL);
    let out = arena.local_operand(AggregateType::S32);
    let c_true = arena.const_operand(-1);

    // Assignment registers def on dest and use on source (local only).
    let asg = arena.assign(x, c_true);
    let x_op = arena.operand(x);
    assert!(x_op.is_some_and(|o| o.defs.contains(&asg) && o.uses.is_empty()));
    let c_op = arena.operand(c_true);
    assert!(c_op.is_some_and(|o| o.uses.is_empty()));

    // Changing assignment source updates uses on local variables.
    arena.set_assignment_source(asg, y);
    assert!(arena.operand(y).is_some_and(|o| o.uses.contains(&asg)));
    arena.set_assignment_source(asg, c_true);
    assert!(arena.operand(y).is_some_and(|o| !o.uses.contains(&asg)));

    // Block condition use tracking + AndCondition / OrCondition / TurnIntoIf / TurnIntoElseIf.
    let blk = arena.alloc_block(AstBlockType::If, x);
    assert!(arena.operand(x).is_some_and(|o| o.uses.contains(&blk)));

    arena.block_and_condition(blk, y);
    let and_cond = arena.block(blk).map_or(AstNodeId::NONE, |b| b.condition);
    assert!(arena
        .operation(and_cond)
        .is_some_and(|o| o.inst == Instruction::LOGICAL_AND));
    // `x` is no longer directly used by `blk`, but is now used by `and_cond`.
    assert!(arena
        .operand(x)
        .is_some_and(|o| !o.uses.contains(&blk) && o.uses.contains(&and_cond)));
    assert!(arena.operand(y).is_some_and(|o| o.uses.contains(&and_cond)));

    let else_blk = arena.alloc_block(AstBlockType::Else, AstNodeId::NONE);
    let inv = arena.inverse_cond(x);
    arena.block_turn_into_if(else_blk, inv);
    assert!(arena
        .block(else_blk)
        .is_some_and(|b| b.ty == AstBlockType::If && b.condition == inv));
    arena.block_turn_into_else_if(else_blk);
    assert!(arena
        .block(else_blk)
        .is_some_and(|b| b.ty == AstBlockType::ElseIf));

    // Multi-output Call: sources[0..in_sources_count] are uses, remaining are defs.
    let call_op = arena.alloc_op(
        Instruction::CALL,
        StorageKind::None,
        false,
        0,
        vec![x, out],
        1,
    );
    assert!(arena.operand(x).is_some_and(|o| o.uses.contains(&call_op)));
    assert!(arena
        .operand(out)
        .is_some_and(|o| o.defs.contains(&call_op) && !o.uses.contains(&call_op)));

    // SetSource replaces use edge cleanly.
    arena.set_op_source(call_op, 0, y);
    assert!(arena.operand(x).is_some_and(|o| !o.uses.contains(&call_op)));
    assert!(arena.operand(y).is_some_and(|o| o.uses.contains(&call_op)));
}

#[test]
fn ast_texture_op_and_vector_type() {
    let mut arena = AstArena::new();
    let coord = arena.local_operand(AggregateType::FP32);
    let tex = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_2D,
        TextureFormat::R8G8B8A8Unorm,
        TextureFlags::NONE,
        1,
        4,
        2,
        7,
        0b1101, // 3 active components -> Vector3
        vec![coord],
    );

    let op = arena.operation(tex);
    assert!(op.is_some());
    if let Some(op) = op {
        assert_eq!(
            op.get_vector_type(AggregateType::FP32),
            AggregateType::FP32 | AggregateType::VECTOR3
        );
        let meta = op.texture;
        assert!(meta.is_some());
        if let Some(meta) = meta {
            assert!(meta.is_separate());
            assert_eq!(meta.texture_set_and_binding(), SetBindingPair::new(1, 4));
            assert_eq!(meta.sampler_set_and_binding(), SetBindingPair::new(2, 7));
        }
    }
    assert!(arena.operand(coord).is_some_and(|o| o.uses.contains(&tex)));
}

#[test]
fn ast_block_visitor_order_empty_blocks_and_mutation() {
    let mut arena = AstArena::new();
    let main = arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    let n1 = arena.alloc_comment("n1");
    let if_blk = arena.alloc_block(AstBlockType::If, AstNodeId::NONE);
    let empty_nested = arena.alloc_block(AstBlockType::Else, AstNodeId::NONE);
    let n2 = arena.alloc_comment("n2");
    let n3 = arena.alloc_comment("n3");

    assert!(arena.block_add(main, n1).is_ok());
    assert!(arena.block_add(main, if_blk).is_ok());
    assert!(arena.block_add(if_blk, empty_nested).is_ok());
    assert!(arena.block_add(if_blk, n2).is_ok());
    assert!(arena.block_add(main, n3).is_ok());

    let mut visitor = AstBlockVisitor::new(&arena, main);
    let mut events = Vec::new();
    while let Some(ev) = visitor.next_event(&arena) {
        // Simulate AstOptimizer removing the currently visited node `n2` mid-traversal.
        if let AstBlockEvent::Node { block, node } = ev {
            if node == n2 {
                assert!(arena.block_remove(block, node).is_ok());
            }
        }
        events.push(ev);
    }

    assert_eq!(
        events,
        vec![
            AstBlockEvent::Node {
                block: main,
                node: n1,
            },
            AstBlockEvent::BlockEntered(if_blk),
            AstBlockEvent::BlockEntered(empty_nested),
            AstBlockEvent::BlockLeft(empty_nested),
            AstBlockEvent::Node {
                block: if_blk,
                node: n2,
            },
            AstBlockEvent::BlockLeft(if_blk),
            AstBlockEvent::Node {
                block: main,
                node: n3,
            },
        ]
    );
    assert_eq!(arena.block_children(if_blk), vec![empty_nested]);

    // Empty main block yields zero events.
    let empty_main = arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    let mut empty_visitor = AstBlockVisitor::new(&arena, empty_main);
    assert_eq!(empty_visitor.next_event(&arena), None);
}

#[test]
fn instruction_and_operand_info_parity() {
    assert_eq!(
        InstructionInfo::get_dest_var_type(Instruction::ADD),
        Ok(AggregateType::S32)
    );
    assert_eq!(
        InstructionInfo::get_dest_var_type(Instruction::ADD | Instruction::FP32),
        Ok(AggregateType::FP32)
    );
    assert_eq!(
        InstructionInfo::get_dest_var_type(Instruction::ADD | Instruction::FP64),
        Ok(AggregateType::FP64)
    );
    assert_eq!(
        InstructionInfo::get_dest_var_type(Instruction::HYPERBOLIC_TANGENT | Instruction::FP32),
        Ok(AggregateType::FP32)
    );
    assert!(InstructionInfo::get_dest_var_type(Instruction::STORE).is_err());

    assert_eq!(
        InstructionInfo::get_src_var_type(Instruction::TEXTURE_SAMPLE, 5),
        Ok(AggregateType::FP32)
    );
    assert_eq!(
        InstructionInfo::get_src_var_type(Instruction::ATOMIC_ADD, 0),
        Ok(AggregateType::S32)
    );
    assert_eq!(
        InstructionInfo::get_src_var_type(Instruction::CONDITIONAL_SELECT | Instruction::FP32, 0),
        Ok(AggregateType::BOOL)
    );
    assert_eq!(
        InstructionInfo::get_src_var_type(Instruction::CONDITIONAL_SELECT | Instruction::FP32, 1),
        Ok(AggregateType::FP32)
    );
    assert_eq!(
        InstructionInfo::get_src_var_type(Instruction::VECTOR_EXTRACT, 0),
        Ok(AggregateType::VECTOR4)
    );

    assert!(InstructionInfo::is_unary(Instruction::COPY));
    assert!(InstructionInfo::is_unary(
        Instruction::NEGATE | Instruction::FP32
    ));
    assert!(InstructionInfo::is_unary(
        Instruction::HYPERBOLIC_TANGENT | Instruction::FP32
    ));
    assert!(!InstructionInfo::is_unary(Instruction::ADD));
    assert!(!InstructionInfo::is_unary(Instruction::CEILING));
    assert!(!InstructionInfo::is_unary(Instruction::TEXTURE_SAMPLE));

    let local_fp =
        AstOperandData::with_var_type(OperandType::LocalVariable, AggregateType::FP32, 0);
    assert_eq!(
        OperandInfo::get_var_type(&local_fp),
        Ok(AggregateType::FP32)
    );
    assert_eq!(
        OperandInfo::get_operand_type_var_type(OperandType::Constant),
        Ok(AggregateType::S32)
    );
    assert_eq!(
        OperandInfo::get_operand_type_var_type(OperandType::Argument),
        Ok(AggregateType::S32)
    );
    assert!(OperandInfo::get_operand_type_var_type(OperandType::ConstantBuffer).is_err());
}

#[test]
fn goto_helper_mask_and_structured_program_info() {
    let mut info = StructuredProgramInfo::new();
    let main = info.arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);
    let flag = info.arena.local_operand(AggregateType::BOOL);
    let c_false = info.arena.const_operand(0);
    let label = info.arena.assign(flag, c_false);
    let br = info.arena.alloc_op_simple(Instruction::BRANCH, Vec::new());

    let goto = GotoStatement::new(br, label, false);
    assert_eq!(goto.condition(&info.arena), flag);
    assert!(goto.is_unconditional(&info.arena));

    let mut func = StructuredFunction::new(
        main,
        "main",
        AggregateType::VOID,
        vec![AggregateType::S32, AggregateType::FP32],
        vec![AggregateType::U32],
    );
    func.locals.insert(flag);
    assert_eq!(func.get_argument_type(0), Some(AggregateType::S32));
    assert_eq!(func.get_argument_type(1), Some(AggregateType::FP32));
    assert_eq!(func.get_argument_type(2), Some(AggregateType::U32));
    assert_eq!(func.get_argument_type(3), None);

    info.functions.push(func);
    info.io_definitions.insert(IoDefinition::new(
        StorageKind::Output,
        IoVariable::Position,
        0,
        0,
    ));
    info.helper_functions_mask |=
        HelperFunctionsMask::MULTIPLY_HIGH_S32 | HelperFunctionsMask::SWIZZLE_ADD;
    assert!(info
        .helper_functions_mask
        .contains(HelperFunctionsMask::MULTIPLY_HIGH_S32));
    assert!(!info
        .helper_functions_mask
        .intersects(HelperFunctionsMask::FSI));
}

#[test]
fn phi_remove_inserts_copies_before_terminators_and_replaces_phi() {
    let mut arena = IrArena::new();
    let b0 = arena.alloc_block(0);
    let b1 = arena.alloc_block(1);
    let b2 = arena.alloc_block(2);

    let v0 = arena.const_i32(10);
    let v1 = arena.const_i32(20);
    let dst = arena.local();

    // b0 ends with a Branch terminator; phi copy must be placed BEFORE the branch.
    let br0 = arena.alloc_op(Instruction::BRANCH, crate::OperandId::NONE, &[]);
    arena.push_back(b0, br0);

    // b1 has no terminator; phi copy is appended at the end.
    let nop_dest = arena.local();
    let add1 = arena.alloc_op(Instruction::ADD, nop_dest, &[v0, v1]);
    arena.push_back(b1, add1);

    // b2 starts with a phi node followed by a Return.
    let phi = arena.alloc_phi(b2, dst);
    arena.phi_add_source(phi, b0, v0);
    arena.phi_add_source(phi, b1, v1);
    arena.push_back(b2, phi);
    let ret = arena.alloc_op(Instruction::RETURN, crate::OperandId::NONE, &[dst]);
    arena.push_back(b2, ret);

    phi_remove(&mut arena, &[b0, b1, b2]);

    // b0: [Copy(temp, v0), Branch]
    let b0_nodes = arena.block_nodes(b0);
    assert_eq!(b0_nodes.len(), 2);
    let b0_copy = arena.op(b0_nodes[0]);
    assert!(b0_copy.is_some_and(|op| op.inst == Instruction::COPY && op.get_source(0) == Some(v0)));
    assert_eq!(b0_nodes[1], br0);
    let temp = b0_copy.map_or(crate::OperandId::NONE, |op| op.dest());
    assert!(temp.is_some());

    // b1: [Add, Copy(temp, v1)]
    let b1_nodes = arena.block_nodes(b1);
    assert_eq!(b1_nodes.len(), 2);
    assert_eq!(b1_nodes[0], add1);
    assert!(arena.op(b1_nodes[1]).is_some_and(|op| {
        op.inst == Instruction::COPY && op.dest() == temp && op.get_source(0) == Some(v1)
    }));

    // b2: [Copy(dst, temp), Return] — phi is gone, dst.asg_op points to the new Copy.
    let b2_nodes = arena.block_nodes(b2);
    assert_eq!(b2_nodes.len(), 2);
    assert!(arena.phi(b2_nodes[0]).is_none());
    assert!(arena.op(b2_nodes[0]).is_some_and(|op| {
        op.inst == Instruction::COPY && op.dest() == dst && op.get_source(0) == Some(temp)
    }));
    assert_eq!(arena.operand(dst).map(|o| o.asg_op), Some(b2_nodes[0]));
    assert_eq!(b2_nodes[1], ret);
}
