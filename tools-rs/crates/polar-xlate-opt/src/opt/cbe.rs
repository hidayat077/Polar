// SPDX-License-Identifier: MIT
//! Hull (tessellation control) shader direct circular-buffer write lowering (`DirectCbeWrites.cs`).
//!
//! `nxnative:` (`NX-134`): lifts `STG.E` stores targeting the tessellation control circular buffer
//! (addressed via `S2R DirectCbeAddressLow/High` and `ISBERD` with O at `0x7e`/`0x7f`) into
//! per-control-point `Store(Output, ...)` operations indexed by `gl_InvocationID`, dropping
//! redundant copies of already-written `AST` outputs and clearing remaining markers.

use std::collections::BTreeSet;

use polar_xlate_emit::maxwell::attr::create_output_store;
use polar_xlate_emit::ShaderDefinitions;
use polar_xlate_ir::{
    BlockId, GpuAccessor, Instruction, IoVariable, IrArena, IrNodeKind, NodeId, OperandId,
    OperandType, StorageKind,
};

use super::utils;

/// Answer to `ISBERD` with O at `0x7f`; `4 * STRIDE_WORDS` fits Maxwell `XMAD`'s 16-bit operand.
pub const STRIDE_WORDS: i32 = 0x2000;
const WORD_SHIFT: u32 = 15; // log2(4 * STRIDE_WORDS)
const HEADER_COUNT_WORD: i32 = 0x7e;
const HEADER_STRIDE_WORD: i32 = 0x7f;
const MAX_DEPTH: usize = 64;

/// First step, before the optimizer folds addresses: replace `ISBERD` header words `0x7e`
/// (per-patch count) and `0x7f` (stride) with constants (`DirectCbeWrites.AnswerHeader`).
///
/// Returns `true` when any header marker was answered.
pub fn answer_header(
    arena: &mut IrArena,
    blocks: &[BlockId],
    definitions: &ShaderDefinitions,
) -> bool {
    let mut modified = false;

    for &block in blocks {
        let mut cur = arena.block_head(block);
        while cur.is_some() {
            let next = arena.next_node(cur);
            if is_marker(arena, cur, IoVariable::IsbeOutput) {
                let word_opt = arena.op(cur).and_then(|op| {
                    if op.sources.len() == 2 {
                        arena
                            .operand(op.sources[1])
                            .filter(|o| o.ty == OperandType::Constant)
                            .map(|o| o.value)
                    } else {
                        None
                    }
                });

                if let Some(word) = word_opt {
                    if word == HEADER_COUNT_WORD {
                        let count = definitions.per_patch_attribute_count.max(1);
                        let c = arena.const_i32(count);
                        arena.turn_into_copy(cur, c);
                        modified = true;
                    } else if word == HEADER_STRIDE_WORD {
                        let c = arena.const_i32(STRIDE_WORDS);
                        arena.turn_into_copy(cur, c);
                        modified = true;
                    }
                }
            }
            cur = next;
        }
    }

    modified
}

/// Second step, on the constant-folded IR: lift circular-buffer global stores into stage outputs,
/// drop copies of `ISBERD` values and undecodable stores, and clear all remaining CBE markers
/// (`DirectCbeWrites.RunPass`).
pub fn run_pass(
    arena: &mut IrArena,
    blocks: &[BlockId],
    definitions: &ShaderDefinitions,
    gpu_accessor: &mut dyn GpuAccessor,
) {
    let mut lifted = 0usize;
    let mut copies = 0usize;
    let mut refused = 0usize;
    let mut words: BTreeSet<usize> = BTreeSet::new();

    for &block in blocks {
        let mut cur = arena.block_head(block);
        while cur.is_some() {
            let next = arena.next_node(cur);

            let maybe_store = arena.op(cur).and_then(|op| {
                if op.inst == Instruction::STORE
                    && is_global_memory(op.storage_kind)
                    && op.sources.len() == 3
                {
                    Some((op.sources[0], op.sources[1], op.sources[2]))
                } else {
                    None
                }
            });

            if let Some((addr_lo, addr_hi, value)) = maybe_store {
                if reaches(arena, addr_hi, IoVariable::DirectCbeAddressHigh, true, 0) {
                    if reaches(arena, value, IoVariable::IsbeOutput, false, 0) {
                        utils::delete_node(arena, cur);
                        copies += 1;
                    } else {
                        match try_offset(arena, addr_lo, 0) {
                            Some(OffsetTerm {
                                offset,
                                has_base: true,
                                has_lane: true,
                            }) => {
                                let k = (offset >> WORD_SHIFT) as usize;
                                if k >= definitions.output_words.len() {
                                    gpu_accessor.log(&format!(
                                        "Hull shader store to the stage's circular buffer: output word {k} past the header's {}; dropped.",
                                        definitions.output_words.len()
                                    ));
                                    utils::delete_node(arena, cur);
                                    refused += 1;
                                } else {
                                    let invocation_id = arena.local();
                                    let inv_var = arena.const_i32(IoVariable::InvocationId as i32);
                                    let load = arena.alloc_storage_op(
                                        Instruction::LOAD,
                                        StorageKind::Input,
                                        invocation_id,
                                        &[inv_var],
                                    );
                                    let out_word = definitions.output_words[k];
                                    match create_output_store(
                                        arena,
                                        definitions,
                                        gpu_accessor,
                                        out_word,
                                        Some(invocation_id),
                                        value,
                                    ) {
                                        Ok(store) => {
                                            arena.insert_before(cur, load);
                                            arena.insert_before(cur, store);
                                            words.insert(k);
                                            lifted += 1;
                                        }
                                        Err(reason) => {
                                            // `load` was never linked into any block; detach its def.
                                            arena.remove_node(load);
                                            gpu_accessor.log(&format!(
                                                "Hull shader store to the stage's circular buffer: output word {k}: {reason}; dropped."
                                            ));
                                            refused += 1;
                                        }
                                    }
                                    utils::delete_node(arena, cur);
                                }
                            }
                            _ => {
                                gpu_accessor.log(
                                    "Hull shader store to the stage's circular buffer: its address is not the base plus a lane term and constants; dropped.",
                                );
                                utils::delete_node(arena, cur);
                                refused += 1;
                            }
                        }
                    }
                }
            }

            cur = next;
        }
    }

    // Clear remaining markers: base reads as 0, ISBERD reads as its offset (or 0).
    for &block in blocks {
        let mut cur = arena.block_head(block);
        while cur.is_some() {
            let next = arena.next_node(cur);
            if is_marker(arena, cur, IoVariable::DirectCbeAddressLow)
                || is_marker(arena, cur, IoVariable::DirectCbeAddressHigh)
            {
                let zero = arena.const_i32(0);
                arena.turn_into_copy(cur, zero);
            } else if is_marker(arena, cur, IoVariable::IsbeOutput) {
                let replacement = arena
                    .op(cur)
                    .and_then(|op| (op.sources.len() == 2).then_some(op.sources[1]))
                    .unwrap_or_else(|| arena.const_i32(0));
                arena.turn_into_copy(cur, replacement);
            }
            cur = next;
        }
    }

    let refused_suffix = if refused != 0 {
        format!(", {refused} stores not decoded")
    } else {
        String::new()
    };
    gpu_accessor.log(&format!(
        "Hull shader writes its control points to the stage's circular buffer: {lifted} stores became outputs ({} of the header's {} output words), {copies} copies of its outputs dropped{refused_suffix}.",
        words.len(),
        definitions.output_words.len()
    ));
}

fn is_marker(arena: &IrArena, node: NodeId, io_variable: IoVariable) -> bool {
    let Some(op) = arena.op(node) else {
        return false;
    };
    op.inst == Instruction::LOAD
        && op.storage_kind == StorageKind::Input
        && !op.sources.is_empty()
        && arena
            .operand(op.sources[0])
            .is_some_and(|o| o.ty == OperandType::Constant && o.value == io_variable as i32)
}

#[inline]
const fn is_global_memory(storage_kind: StorageKind) -> bool {
    matches!(
        storage_kind,
        StorageKind::GlobalMemory
            | StorageKind::GlobalMemoryS8
            | StorageKind::GlobalMemoryS16
            | StorageKind::GlobalMemoryU8
            | StorageKind::GlobalMemoryU16
    )
}

fn reaches(
    arena: &IrArena,
    operand: OperandId,
    marker: IoVariable,
    address_ops: bool,
    depth: usize,
) -> bool {
    if operand.is_none() || depth > MAX_DEPTH {
        return false;
    }
    let Some(op_info) = arena.operand(operand) else {
        return false;
    };
    if op_info.ty != OperandType::LocalVariable {
        return false;
    }
    let asg = op_info.asg_op;
    let Some(slot) = arena.node_slot(asg) else {
        return false;
    };

    match &slot.kind {
        IrNodeKind::Phi(phi) => phi
            .sources
            .iter()
            .any(|s| reaches(arena, s.operand, marker, address_ops, depth + 1)),
        IrNodeKind::Operation(operation) => {
            if is_marker(arena, asg, marker) {
                return true;
            }
            if operation.inst == Instruction::COPY
                || (address_ops
                    && matches!(
                        operation.inst,
                        Instruction::ADD | Instruction::CONDITIONAL_SELECT
                    ))
            {
                return operation
                    .sources
                    .iter()
                    .any(|&s| reaches(arena, s, marker, address_ops, depth + 1));
            }
            false
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OffsetTerm {
    offset: u32,
    has_base: bool,
    has_lane: bool,
}

fn try_offset(arena: &IrArena, operand: OperandId, depth: usize) -> Option<OffsetTerm> {
    if operand.is_none() || depth > MAX_DEPTH {
        return None;
    }
    let op_info = arena.operand(operand)?;
    if op_info.ty == OperandType::Constant {
        return Some(OffsetTerm {
            offset: op_info.value as u32,
            has_base: false,
            has_lane: false,
        });
    }
    if op_info.ty != OperandType::LocalVariable {
        return None;
    }

    let asg = op_info.asg_op;
    let slot = arena.node_slot(asg)?;

    match &slot.kind {
        IrNodeKind::Phi(phi) => {
            if phi.sources.is_empty() {
                return None;
            }
            let first = try_offset(arena, phi.sources[0].operand, depth + 1)?;
            for s in &phi.sources[1..] {
                let term = try_offset(arena, s.operand, depth + 1)?;
                if (term.offset >> WORD_SHIFT) != (first.offset >> WORD_SHIFT)
                    || term.has_base != first.has_base
                    || term.has_lane != first.has_lane
                {
                    return None;
                }
            }
            Some(first)
        }
        IrNodeKind::Operation(operation) => {
            if is_marker(arena, asg, IoVariable::DirectCbeAddressLow) {
                return Some(OffsetTerm {
                    offset: 0,
                    has_base: true,
                    has_lane: false,
                });
            }
            if is_lane_times_four(arena, asg) {
                return Some(OffsetTerm {
                    offset: 0,
                    has_base: false,
                    has_lane: true,
                });
            }
            if operation.inst == Instruction::COPY {
                return try_offset(arena, operation.get_source(0)?, depth + 1);
            }
            if operation.inst == Instruction::ADD && operation.sources.len() >= 2 {
                let a = try_offset(arena, operation.sources[0], depth + 1)?;
                let c = try_offset(arena, operation.sources[1], depth + 1)?;
                if (a.has_base && c.has_base) || (a.has_lane && c.has_lane) {
                    return None;
                }
                return Some(OffsetTerm {
                    offset: a.offset.wrapping_add(c.offset),
                    has_base: a.has_base || c.has_base,
                    has_lane: a.has_lane || c.has_lane,
                });
            }
            None
        }
    }
}

/// Match `4 * SubgroupLaneId` (optionally masked with `& 0x1f`) as `SHL 2` or `MUL 4`.
fn is_lane_times_four(arena: &IrArena, node: NodeId) -> bool {
    let Some(op) = arena.op(node) else {
        return false;
    };
    if op.sources.len() != 2 {
        return false;
    }

    let x = op.sources[0];
    let n = op.sources[1];
    let Some(n_op) = arena.operand(n) else {
        return false;
    };
    if n_op.ty != OperandType::Constant {
        return false;
    }
    let valid_scale = (op.inst == Instruction::SHIFT_LEFT && n_op.value == 2)
        || (op.inst == Instruction::MULTIPLY && n_op.value == 4);
    if !valid_scale {
        return false;
    }

    let Some(x_op) = arena.operand(x) else {
        return false;
    };
    if x_op.ty != OperandType::LocalVariable {
        return false;
    }

    let mut lane_node = x_op.asg_op;
    if let Some(lane_op) = arena.op(lane_node) {
        if lane_op.inst == Instruction::BITWISE_AND
            && lane_op.sources.len() == 2
            && arena
                .operand(lane_op.sources[1])
                .is_some_and(|o| o.ty == OperandType::Constant && o.value == 0x1f)
        {
            if let Some(inner) = arena
                .operand(lane_op.sources[0])
                .filter(|o| o.ty == OperandType::LocalVariable)
            {
                if arena.op(inner.asg_op).is_some() {
                    lane_node = inner.asg_op;
                }
            }
        }
    }

    is_marker(arena, lane_node, IoVariable::SubgroupLaneId)
}
