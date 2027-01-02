// SPDX-License-Identifier: MIT
//! Ampere SM86 (NVN2, Switch 2) 128-bit instruction stream decoder and CFG walker.
//!
//! Ported from `Ryujinx.Graphics.Shader/Decoders/DecoderAmpere.cs` including:
//! - Fixed-point reclassification of non-returning `CALL`s (no reachable `RET`) into jumps
//! - Incremental one-target-per-pass `BRX`/`BRXU` jump-table discovery from `c[1]`
//!   with `c1` size and code-bounds guards and `target == 0` padding skip
//! - Cross-join `LDC` / `ULDC` (`0xabb`) register-def walk (`find_brx_table_ampere`)

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use polar_xlate_ir::{register_consts, FeatureFlags, GpuAccessor, XlateError, XlateResult};

use crate::cfg::{
    binary_search_blocks, DecodeStageInfo, DecodedBlockId, DecodedFunction, DecodedProgram,
};
use crate::maxwell::{set_user_attribute_uses, DecodeContext};
use crate::table::{ampere_opcodes, AmpereOp, AmpereTable, InstOp, InstProps};

/// Size in bytes of one Ampere SM86 machine instruction (128 bits, no scheduling words).
pub const AMPERE_INST_SIZE: u64 = 16;

/// Compute the absolute byte target of an Ampere `BRA` or `CALL` instruction
/// (`Decoder.AmpereTarget` in `DecoderAmpere.cs`).
#[inline]
pub const fn ampere_target(op: InstOp) -> u64 {
    (op.address as i64)
        .wrapping_add(AMPERE_INST_SIZE as i64)
        .wrapping_add(AmpereOp::from_inst_op(op).branch_offset()) as u64
}

/// Return `true` when an Ampere `CALL` was reclassified as a jump (its target never returns).
#[inline]
pub fn is_ampere_jump_call(program: &DecodedProgram, op: InstOp) -> bool {
    program.get_function_by_address(ampere_target(op)).is_none()
}

/// Decode an Ampere SM86 (128-bit) shader program starting at `start_address` (`Decoder.DecodeAmpere`).
pub fn decode_ampere(
    stage_info: &mut DecodeStageInfo,
    gpu_accessor: &mut dyn GpuAccessor,
    start_address: u64,
) -> XlateResult<DecodedProgram> {
    let mut jumps: BTreeSet<u64> = BTreeSet::new();
    let initial_input_indexing = stage_info.input_indexing;
    let initial_output_indexing = stage_info.output_indexing;

    loop {
        stage_info.input_indexing = initial_input_indexing;
        stage_info.output_indexing = initial_output_indexing;

        let program = decode_ampere_pass(stage_info, gpu_accessor, start_address, &jumps)?;
        let mut changed = false;
        let main_addr = program.main_function().address;

        for func in program.functions() {
            if func.address != main_addr
                && !func.iter_blocks().any(|b| {
                    !b.opcodes.is_empty()
                        && AmpereOp::from_inst_op(b.last_op()).opcode() == ampere_opcodes::RET
                })
            {
                changed |= jumps.insert(func.address);
            }
        }

        if !changed {
            return Ok(program);
        }
    }
}

#[derive(Debug, Default)]
struct BrxTableAmpere {
    base: i32,
    entry: i32,
    ended: bool,
    targets: BTreeSet<u64>,
}

fn decode_ampere_pass(
    stage_info: &mut DecodeStageInfo,
    gpu_accessor: &mut dyn GpuAccessor,
    start_address: u64,
    jumps: &BTreeSet<u64>,
) -> XlateResult<DecodedProgram> {
    let mut context = DecodeContext::new();
    let mut brx_tables: BTreeMap<u64, BrxTableAmpere> = BTreeMap::new();
    let mut functions: Vec<DecodedFunction> = Vec::new();
    let mut functions_visited: BTreeMap<u64, usize> = BTreeMap::new();
    let mut functions_queue: VecDeque<usize> = VecDeque::new();

    let enqueue_function = |address: u64,
                            functions: &mut Vec<DecodedFunction>,
                            visited: &mut BTreeMap<u64, usize>,
                            queue: &mut VecDeque<usize>|
     -> usize {
        if let Some(&idx) = visited.get(&address) {
            idx
        } else {
            let idx = functions.len();
            functions.push(DecodedFunction::new(address));
            visited.insert(address, idx);
            queue.push_back(idx);
            idx
        }
    };

    enqueue_function(
        0,
        &mut functions,
        &mut functions_visited,
        &mut functions_queue,
    );

    while let Some(func_idx) = functions_queue.pop_front() {
        let func_address = functions[func_idx].address;
        let mut func = DecodedFunction::new(func_address);
        for &caller in functions[func_idx].callers() {
            func.add_caller(caller);
        }

        let mut ordered_blocks: Vec<DecodedBlockId> = Vec::new();
        let mut work_queue: VecDeque<DecodedBlockId> = VecDeque::new();
        let mut visited: BTreeMap<u64, DecodedBlockId> = BTreeMap::new();

        let get_block = |blk_address: u64,
                         func: &mut DecodedFunction,
                         work_queue: &mut VecDeque<DecodedBlockId>,
                         visited: &mut BTreeMap<u64, DecodedBlockId>|
         -> DecodedBlockId {
            if let Some(&id) = visited.get(&blk_address) {
                id
            } else {
                let id = func.alloc_block(blk_address);
                work_queue.push_back(id);
                visited.insert(blk_address, id);
                id
            }
        };

        get_block(func_address, &mut func, &mut work_queue, &mut visited);

        loop {
            while let Some(curr_id) = work_queue.pop_front() {
                let curr_address = func.block(curr_id).address;

                let (inside, n_blk_index) =
                    binary_search_blocks(&func, &ordered_blocks, curr_address);
                if inside {
                    let n_block_id = ordered_blocks[n_blk_index];
                    if func.block(n_block_id).address == curr_address {
                        return Err(XlateError::Internal(format!(
                            "found duplicate Ampere block address 0x{curr_address:x} on the list"
                        )));
                    }

                    func.split_block(n_block_id, curr_id)?;
                    ordered_blocks.insert(n_blk_index + 1, curr_id);
                    continue;
                }

                let mut limit_address = u64::MAX;
                if n_blk_index < ordered_blocks.len() {
                    let n_addr = func.block(ordered_blocks[n_blk_index]).address;
                    let next_index = n_blk_index + 1;
                    if n_addr < curr_address && next_index < ordered_blocks.len() {
                        limit_address = func.block(ordered_blocks[next_index]).address;
                    } else if n_addr > curr_address {
                        limit_address = n_addr;
                    }
                }

                fill_block_ampere(
                    stage_info,
                    gpu_accessor,
                    &mut context,
                    &mut func,
                    curr_id,
                    limit_address,
                    start_address,
                );

                if !func.block(curr_id).opcodes.is_empty() {
                    let last_op = func.block(curr_id).last_op();
                    let last = AmpereOp::from_inst_op(last_op);
                    let target = ampere_target(last_op);
                    let end_address = func.block(curr_id).end_address;

                    let jump_call =
                        last.opcode() == ampere_opcodes::CALL && jumps.contains(&target);

                    if last.opcode() == ampere_opcodes::CALL && !jump_call {
                        let callee_idx = enqueue_function(
                            target,
                            &mut functions,
                            &mut functions_visited,
                            &mut functions_queue,
                        );
                        functions[callee_idx].add_caller(func_address);
                    } else if last.opcode() == ampere_opcodes::BRA || jump_call {
                        let succ_id = get_block(target, &mut func, &mut work_queue, &mut visited);
                        func.block_mut(curr_id).successors.push(succ_id);
                        func.block_mut(succ_id).predecessors.push(curr_id);
                    }

                    let uncond_jump_call = jump_call
                        && last.pred() == register_consts::PREDICATE_TRUE_INDEX
                        && !last.pred_inv();
                    if !last_op.is_unconditional_branch() && !uncond_jump_call {
                        let succ_id =
                            get_block(end_address, &mut func, &mut work_queue, &mut visited);
                        func.block_mut(curr_id).successors.insert(0, succ_id);
                        func.block_mut(succ_id).predecessors.push(curr_id);
                    }
                }

                if !ordered_blocks.is_empty() {
                    let n_addr = func.block(ordered_blocks[n_blk_index]).address;
                    let insert_pos = n_blk_index + usize::from(n_addr < curr_address);
                    ordered_blocks.insert(insert_pos, curr_id);
                } else {
                    ordered_blocks.push(curr_id);
                }
            }

            let has_new_target = find_brx_targets_ampere(
                &mut context,
                gpu_accessor,
                start_address,
                &mut func,
                &ordered_blocks,
                &mut work_queue,
                &mut visited,
                &mut brx_tables,
            );
            if !has_new_target {
                break;
            }
        }

        func.set_ordered_blocks(ordered_blocks);
        for &caller in functions[func_idx].callers() {
            func.add_caller(caller);
        }
        functions[func_idx] = func;
    }

    DecodedProgram::new(
        0,
        functions,
        context.attribute_usage,
        context.used_features,
        context.clip_distances_written,
        context.cb1_data_size,
    )
}

fn fill_block_ampere(
    stage_info: &mut DecodeStageInfo,
    gpu_accessor: &mut dyn GpuAccessor,
    context: &mut DecodeContext,
    func: &mut DecodedFunction,
    block_id: DecodedBlockId,
    limit_address: u64,
    start_address: u64,
) {
    let mut address = func.block(block_id).address;

    loop {
        if address.saturating_add(AMPERE_INST_SIZE - 1) >= limit_address {
            break;
        }

        let Some((lo, hi)) = gpu_accessor.read_code_u64_pair(start_address.wrapping_add(address))
        else {
            break;
        };

        let op = AmpereTable::get_op(address, lo, hi);
        let a = AmpereOp::from_inst_op(op);

        match a.opcode() {
            ampere_opcodes::IPA => {
                set_user_attribute_uses(
                    stage_info,
                    context,
                    a.bits(64, 72) << 2,
                    1,
                    false,
                    false,
                    false,
                );
            }
            ampere_opcodes::IPA_IDX => {
                set_user_attribute_uses(stage_info, context, 0, 1, false, true, false);
            }
            ampere_opcodes::ALD => {
                set_user_attribute_uses(
                    stage_info,
                    context,
                    a.bits(40, 50),
                    a.bits(74, 76) + 1,
                    a.bit(79),
                    a.ra() != register_consts::REGISTER_ZERO_INDEX,
                    a.bit(76),
                );
            }
            ampere_opcodes::AST => {
                set_user_attribute_uses(
                    stage_info,
                    context,
                    a.bits(40, 50),
                    a.bits(74, 76) + 1,
                    true,
                    a.ra() != register_consts::REGISTER_ZERO_INDEX,
                    a.bit(76),
                );
            }
            0x389 | 0x589 | 0x989 | 0xf89 => {
                context.set_used_feature(FeatureFlags::SHUFFLE);
            }
            ampere_opcodes::LDL | 0x387 | 0x987 => {
                context.set_used_feature(FeatureFlags::LOCAL_MEMORY);
            }
            0x984 | 0x388 | 0x988 | 0x98c | 0x38c | 0xf8c => {
                context.set_used_feature(FeatureFlags::SHARED_MEMORY);
            }
            0x986 | 0x386 | 0x98e | 0x9a8 | 0x3a8 | 0x9a9 | 0xb9b | 0x99b | 0x99d | 0x9a0
            | 0x9a2 => {
                context.set_used_feature(FeatureFlags::STORE);
            }
            _ => {}
        }

        func.block_mut(block_id).opcodes.push(op);
        address = address.wrapping_add(AMPERE_INST_SIZE);

        if op.props.contains(InstProps::BRA) {
            break;
        }
    }

    func.block_mut(block_id).end_address = address;
}

#[allow(clippy::too_many_arguments)]
fn find_brx_targets_ampere(
    context: &mut DecodeContext,
    gpu_accessor: &mut dyn GpuAccessor,
    start_address: u64,
    func: &mut DecodedFunction,
    ordered_blocks: &[DecodedBlockId],
    work_queue: &mut VecDeque<DecodedBlockId>,
    visited_blocks: &mut BTreeMap<u64, DecodedBlockId>,
    tables: &mut BTreeMap<u64, BrxTableAmpere>,
) -> bool {
    let mut has_new_target = false;

    for &block_id in ordered_blocks {
        let last_op = func.block(block_id).last_op();
        let op = AmpereOp::from_inst_op(last_op);

        if matches!(op.opcode(), ampere_opcodes::BRX | ampere_opcodes::BRXU)
            && !tables.contains_key(&last_op.address)
        {
            let base =
                find_brx_table_ampere(func, block_id, op.ra(), op.opcode() == ampere_opcodes::BRXU);
            if base >= 0 {
                tables.insert(
                    last_op.address,
                    BrxTableAmpere {
                        base,
                        entry: 0,
                        ended: false,
                        targets: BTreeSet::new(),
                    },
                );
            }
        }
    }

    let table_bases: BTreeSet<i32> = tables.values().map(|t| t.base).collect();

    for &block_id in ordered_blocks {
        let last_op = func.block(block_id).last_op();
        let brx = AmpereOp::from_inst_op(last_op);

        if !matches!(brx.opcode(), ampere_opcodes::BRX | ampere_opcodes::BRXU) {
            continue;
        }

        let Some(table) = tables.get_mut(&last_op.address) else {
            continue;
        };
        if table.ended {
            continue;
        }

        let next = (last_op.address as i64)
            .wrapping_add(AMPERE_INST_SIZE as i64)
            .wrapping_add(brx.branch_offset());
        let mut table_end = gpu_accessor.query_constant_buffer1_size();

        for &b in &table_bases {
            if b > table.base {
                table_end = table_end.min(b);
                break;
            }
        }

        while table
            .base
            .saturating_add(table.entry.saturating_mul(4))
            .saturating_add(4)
            <= table_end
        {
            let off = table.base.wrapping_add(table.entry.wrapping_mul(4));
            let offset_word = context.constant_buffer1_read(gpu_accessor, off) as i32;
            let target = next.wrapping_add(offset_word as i64);
            table.entry += 1;

            if target == 0 {
                continue;
            }

            if target < 0
                || (target % (AMPERE_INST_SIZE as i64)) != 0
                || gpu_accessor
                    .read_code_u64_pair(start_address.wrapping_add(target as u64))
                    .is_none()
            {
                table.ended = true;
                break;
            }

            if table.targets.insert(target as u64) {
                let target_u64 = target as u64;
                let target_id = if let Some(&id) = visited_blocks.get(&target_u64) {
                    id
                } else {
                    let id = func.alloc_block(target_u64);
                    work_queue.push_back(id);
                    visited_blocks.insert(target_u64, id);
                    id
                };
                func.block_mut(target_id).predecessors.push(block_id);
                func.block_mut(block_id).successors.push(target_id);
                has_new_target = true;
                break;
            }
        }
    }

    has_new_target
}

/// Find the `c[0x1]` byte offset of the `LDC` (or `ULDC 0xabb` for `BRXU`) that last wrote
/// `reg` on every path reaching `block_id`, or `-1` if paths differ or another op wrote it.
fn find_brx_table_ampere(
    func: &DecodedFunction,
    block_id: DecodedBlockId,
    reg: i32,
    uniform: bool,
) -> i32 {
    let mut visited_blocks: BTreeSet<DecodedBlockId> = BTreeSet::new();
    let mut pending: Vec<DecodedBlockId> = Vec::new();
    let mut table: i32 = -1;

    visited_blocks.insert(block_id);
    pending.push(block_id);

    let target_ldc_opcode = if uniform { 0xabb } else { ampere_opcodes::LDC };

    while let Some(current_id) = pending.pop() {
        let current = func.block(current_id);
        let mut written = false;

        for &inst in current.opcodes.iter().rev() {
            let op = AmpereOp::from_inst_op(inst);

            if op.opcode() == target_ldc_opcode && op.rd() == reg {
                let offset = if op.bits(54, 59) == 1 && op.bits(78, 80) == 0 {
                    op.signed_field(38, 54) as i32
                } else {
                    -1
                };

                if offset < 0 || (table >= 0 && table != offset) {
                    return -1;
                }

                table = offset;
                written = true;
                break;
            } else if op.rd() == reg
                && AmpereTable::writes_rd(op.opcode())
                && AmpereTable::has_uniform_guard(op.opcode()) == uniform
            {
                return -1;
            }
        }

        if !written {
            if current.predecessors.is_empty() {
                return -1;
            }

            for &pred in &current.predecessors {
                if visited_blocks.insert(pred) {
                    pending.push(pred);
                }
            }
        }
    }

    table
}
