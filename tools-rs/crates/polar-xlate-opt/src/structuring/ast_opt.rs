// SPDX-License-Identifier: MIT
//! Structured AST optimizer (`StructuredIr/AstOptimizer.cs`).
//!
//! Includes all Polar / Banana Native PR #77 invariants:
//! - Side-effecting sources (`Atomic*`, `Call`, `ImageAtomic`) are neither propagated nor dead-code
//!   eliminated (fixes Pokémon Legends: Z-A double-atomic and TotK lost visibility counter).
//! - Loads from writable memory (`ImageLoad`, `Load` of Local/Shared/StorageBuffer/GlobalMemory*)
//!   are never propagated past intervening stores (fixes FFR radix sort).
//! - `RemoveEmptyBlocks` does not hoist an `If` inside a lone `Else` into `ElseIf` when targeting
//!   `TargetLanguage::Spirv` (fixes Xenoblade Chronicles 3 unreachable branch / GPU hang).

use std::collections::VecDeque;

use polar_xlate_ir::ast::{AstArena, AstBlockType, AstBlockVisitor, AstNodeKind, InstructionInfo};
use polar_xlate_ir::{
    AstNodeId, Instruction, OperandType, StorageKind, TargetLanguage, XlateResult,
};

use super::context::StructuredProgramContext;

/// Optimize the current function's structured AST (`AstOptimizer.Optimize`).
pub fn optimize(
    context: &mut StructuredProgramContext<'_>,
    target_language: TargetLanguage,
) -> XlateResult<()> {
    let main_block = context
        .current_function
        .as_ref()
        .map_or(AstNodeId::NONE, |f| f.main_block);
    if main_block.is_none() {
        return Ok(());
    }

    // When debug mode is enabled, disable expression propagation so output tracks disassembly.
    if !context.debug_mode {
        let mut visitor = AstBlockVisitor::new(&context.info.arena, main_block);

        while let Some((block, node)) = visitor.next_node(&context.info.arena) {
            let Some((prop_var, source)) = context
                .info
                .arena
                .assignment(node)
                .map(|a| (a.destination, a.source))
            else {
                continue;
            };

            let Some((defs_count, uses_count, op_ty)) = context
                .info
                .arena
                .operand(prop_var)
                .map(|o| (o.defs.len(), o.uses.len(), o.ty))
            else {
                continue;
            };

            let worth_propagating =
                uses_count == 1 || is_worth_propagating(&context.info.arena, source);

            // Banana Native (PR #77): never propagate side-effecting sources or loads from
            // writable memory (prevents duplicate atomics and store-over-read hazards).
            if defs_count == 1
                && worth_propagating
                && !has_side_effects(&context.info.arena, source)
                && !reads_writable_memory(&context.info.arena, source)
            {
                propagate_expression(&mut context.info.arena, prop_var, source);
            }

            // Banana Native (PR #77): never drop an assignment whose source has side effects
            // even when its result has zero uses (e.g. discarded atomic result).
            let uses_after = context
                .info
                .arena
                .operand(prop_var)
                .map_or(0, |o| o.uses.len());
            if op_ty == OperandType::LocalVariable
                && uses_after == 0
                && !has_side_effects(&context.info.arena, source)
            {
                context.info.arena.block_remove(block, node)?;
                if let Some(func) = context.current_function.as_mut() {
                    func.locals.remove(&prop_var);
                }
            }
        }
    }

    remove_empty_blocks(&mut context.info.arena, main_block, target_language)
}

fn reads_writable_memory(arena: &AstArena, source: AstNodeId) -> bool {
    let Some(op) = arena.operation(source) else {
        return false;
    };

    let inst = op.inst.base();
    if inst == Instruction::IMAGE_LOAD {
        return true;
    }

    inst == Instruction::LOAD
        && matches!(
            op.storage_kind,
            StorageKind::LocalMemory
                | StorageKind::SharedMemory
                | StorageKind::SharedMemory8
                | StorageKind::SharedMemory16
                | StorageKind::StorageBuffer
                | StorageKind::GlobalMemory
                | StorageKind::GlobalMemoryS8
                | StorageKind::GlobalMemoryS16
                | StorageKind::GlobalMemoryU8
                | StorageKind::GlobalMemoryU16
        )
}

fn has_side_effects(arena: &AstArena, source: AstNodeId) -> bool {
    let Some(op) = arena.operation(source) else {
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

fn is_worth_propagating(arena: &AstArena, source: AstNodeId) -> bool {
    let Some(op) = arena.operation(source) else {
        return false;
    };

    if !InstructionInfo::is_unary(op.inst) {
        return false;
    }

    let first_is_operand = op
        .get_source(0)
        .is_some_and(|s| matches!(arena.kind(s), Some(AstNodeKind::Operand(_))));
    first_is_operand || op.inst == Instruction::COPY
}

fn propagate_expression(arena: &mut AstArena, prop_var: AstNodeId, source: AstNodeId) {
    // `uses` is a `BTreeSet`, so cloning into a `Vec` preserves strictly deterministic order.
    let uses: Vec<AstNodeId> = arena
        .operand(prop_var)
        .map(|o| o.uses.iter().copied().collect())
        .unwrap_or_default();

    for use_node in uses {
        match arena.kind(use_node) {
            Some(AstNodeKind::Block(_)) => {
                arena.set_block_condition(use_node, source);
            }
            Some(AstNodeKind::Operation(op)) => {
                let matching: Vec<usize> = op
                    .sources
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &s)| (s == prop_var).then_some(i))
                    .collect();
                for src_index in matching {
                    arena.set_op_source(use_node, src_index, source);
                }
            }
            Some(AstNodeKind::Assignment(_)) => {
                arena.set_assignment_source(use_node, source);
            }
            _ => {}
        }
    }
}

fn remove_empty_blocks(
    arena: &mut AstArena,
    main_block: AstNodeId,
    target_language: TargetLanguage,
) -> XlateResult<()> {
    let mut pending = VecDeque::new();
    pending.push_back(main_block);

    while let Some(block) = pending.pop_front() {
        let mut child = arena.block_first(block);
        while child.is_some() {
            if arena.is_block(child) {
                pending.push_back(child);
            }
            child = arena.next(child);
        }

        let parent = arena.parent(block);
        if parent.is_none() {
            continue;
        }

        let next_node = arena.next(block);
        let next_block = if arena.is_block(next_node) {
            next_node
        } else {
            AstNodeId::NONE
        };
        let has_else = arena
            .block(next_block)
            .is_some_and(|b| b.ty == AstBlockType::Else);

        let Some((blk_ty, blk_len, blk_cond)) =
            arena.block(block).map(|b| (b.ty, b.len, b.condition))
        else {
            continue;
        };
        let is_if = blk_ty == AstBlockType::If;

        if blk_len == 0 {
            if is_if {
                if has_else {
                    let inv = arena.inverse_cond(blk_cond);
                    arena.block_turn_into_if(next_block, inv);
                }
                arena.block_remove(parent, block)?;
            } else if blk_ty == AstBlockType::Else {
                arena.block_remove(parent, block)?;
            }
        } else if target_language != TargetLanguage::Spirv
            && is_if
            && arena.block(parent).is_some_and(|p| {
                p.ty == AstBlockType::Else && p.len == if has_else { 2 } else { 1 }
            })
        {
            // Banana Native (PR #77): never hoist lone `if` inside `else` into `else-if` for
            // SPIR-V — SpirvGenerator only branches from `If` into `Else`, never `ElseIf`.
            let parent_of_parent = arena.parent(parent);
            arena.block_remove(parent, block)?;
            arena.block_add_after(parent_of_parent, parent, block)?;

            if has_else {
                arena.block_remove(parent, next_block)?;
                arena.block_add_after(parent_of_parent, block, next_block)?;
            }

            arena.block_remove(parent_of_parent, parent)?;
            arena.block_turn_into_else_if(block);
        }
    }

    Ok(())
}
