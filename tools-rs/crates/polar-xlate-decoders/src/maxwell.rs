// SPDX-License-Identifier: MIT
//! Maxwell (SM50/SM53, Switch 1) 64-bit instruction stream decoder and CFG walker.
//!
//! Ported from `Ryujinx.Graphics.Shader/Decoders/Decoder.cs` including:
//! - `NX-045` (`SetDirectCbeUses`: hull shader `S2R` 21/22 -> `FeatureFlags::DIRECT_CBE` + `output_words`)
//! - Polar/switch2mac `CAL` fall-through preservation (`InstOp::is_unconditional_branch`)
//! - `SSY`/`PBK`/`PCNT` -> `SYNC`/`BRK`/`CONT` stack propagation (`propagate_push_op`)
//! - `BRX` indirect jump table recovery (`IMNMX` -> `SHL #2` -> `LDC c[1]`)

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use polar_xlate_ir::{
    attribute_consts, register_consts, AttributeUsage, FeatureFlags, GpuAccessor, ShaderStage,
    XlateError, XlateResult,
};

use crate::cfg::{
    binary_search_blocks, DecodeStageInfo, DecodedBlockId, DecodedFunction, DecodedProgram,
    PushOpId, SyncTarget,
};
use crate::reg::{
    InstAld, InstAst, InstBrx, InstImnmxI, InstIpa, InstLdc, InstS2r, InstShlI, SReg,
};
use crate::table::{InstName, InstOp, InstProps, InstTable};

/// Shared mutable accumulation state across Maxwell and Ampere decoding (`Decoder.Context`).
pub(crate) struct DecodeContext {
    pub attribute_usage: AttributeUsage,
    pub used_features: FeatureFlags,
    pub clip_distances_written: u8,
    pub cb1_data_size: i32,
}

impl DecodeContext {
    pub fn new() -> Self {
        Self {
            attribute_usage: AttributeUsage::new(),
            used_features: FeatureFlags::NONE,
            clip_distances_written: 0,
            cb1_data_size: 0,
        }
    }

    #[inline]
    pub fn constant_buffer1_read(
        &mut self,
        gpu_accessor: &mut dyn GpuAccessor,
        offset: i32,
    ) -> u32 {
        let end = offset.wrapping_add(4);
        if self.cb1_data_size < end {
            self.cb1_data_size = end;
        }
        gpu_accessor.constant_buffer1_read(offset)
    }

    #[inline]
    pub fn set_used_feature(&mut self, flags: FeatureFlags) {
        self.used_features |= flags;
    }

    #[inline]
    pub fn set_clip_distance_written(&mut self, index: i32) {
        self.clip_distances_written |= 1u8.wrapping_shl(index as u32);
    }
}

/// Return `true` when `name` pops an address pushed by `PBK`, `PCNT`, or `SSY`.
#[inline]
pub const fn is_pop_branch(name: InstName) -> bool {
    matches!(name, InstName::Brk | InstName::Cont | InstName::Sync)
}

/// Decode a Maxwell (64-bit) shader program starting at `start_address` (`Decoder.Decode`).
pub fn decode_maxwell(
    stage_info: &mut DecodeStageInfo,
    gpu_accessor: &mut dyn GpuAccessor,
    start_address: u64,
) -> XlateResult<DecodedProgram> {
    let mut context = DecodeContext::new();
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
        // Preserve caller links accumulated before this function was dequeued.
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

                // Check if `curr_id` falls inside an already-decoded block.
                let (inside, n_blk_index) =
                    binary_search_blocks(&func, &ordered_blocks, curr_address);
                if inside {
                    let n_block_id = ordered_blocks[n_blk_index];
                    if func.block(n_block_id).address == curr_address {
                        return Err(XlateError::Internal(format!(
                            "found duplicate block address 0x{curr_address:x} on the list"
                        )));
                    }

                    func.split_block(n_block_id, curr_id)?;
                    ordered_blocks.insert(n_blk_index + 1, curr_id);
                    continue;
                }

                // Compute the upper address bound before the next decoded block.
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

                fill_block_maxwell(
                    stage_info,
                    gpu_accessor,
                    &mut context,
                    &mut func,
                    curr_id,
                    limit_address,
                    start_address,
                );

                if !func.block(curr_id).opcodes.is_empty() {
                    // Ensure blocks exist for all PBK/PCNT/SSY targets pushed inside `curr_id`.
                    let push_targets: Vec<u64> = func
                        .block(curr_id)
                        .push_opcodes
                        .iter()
                        .map(|&pid| func.push_op(pid).op.get_absolute_address())
                        .collect();
                    for target_addr in push_targets {
                        get_block(target_addr, &mut func, &mut work_queue, &mut visited);
                    }

                    let last_op = func.block(curr_id).last_op();
                    let end_address = func.block(curr_id).end_address;

                    if last_op.name == InstName::Cal {
                        let callee_idx = enqueue_function(
                            last_op.get_absolute_address(),
                            &mut functions,
                            &mut functions_visited,
                            &mut functions_queue,
                        );
                        functions[callee_idx].add_caller(func_address);
                    } else if last_op.name == InstName::Bra {
                        let succ_id = get_block(
                            last_op.get_absolute_address(),
                            &mut func,
                            &mut work_queue,
                            &mut visited,
                        );
                        func.block_mut(curr_id).successors.push(succ_id);
                        func.block_mut(succ_id).predecessors.push(curr_id);
                    }

                    if !last_op.is_unconditional_branch() {
                        let succ_id =
                            get_block(end_address, &mut func, &mut work_queue, &mut visited);
                        func.block_mut(curr_id).successors.insert(0, succ_id);
                        func.block_mut(succ_id).predecessors.push(curr_id);
                    }
                }

                // Insert `curr_id` into `ordered_blocks` sorted by ascending address.
                if !ordered_blocks.is_empty() {
                    let n_addr = func.block(ordered_blocks[n_blk_index]).address;
                    let insert_pos = n_blk_index + usize::from(n_addr < curr_address);
                    ordered_blocks.insert(insert_pos, curr_id);
                } else {
                    ordered_blocks.push(curr_id);
                }
            }

            // Propagate SSY/PBK/PCNT targets into their matching SYNC/BRK/CONT consumers.
            let blocks_with_push: Vec<(DecodedBlockId, usize)> = ordered_blocks
                .iter()
                .filter_map(|&bid| {
                    let count = func.block(bid).push_opcodes.len();
                    (count != 0).then_some((bid, count))
                })
                .collect();
            for (bid, count) in blocks_with_push {
                for push_idx in 0..count {
                    propagate_push_op(&visited, &mut func, bid, push_idx);
                }
            }

            // Discover indirect branch (`BRX`) jump-table targets from `c[1]`.
            let has_new_target = find_brx_targets(
                &mut context,
                gpu_accessor,
                &mut func,
                &ordered_blocks,
                &mut work_queue,
                &mut visited,
            );
            if !has_new_target {
                break;
            }
        }

        func.set_ordered_blocks(ordered_blocks);
        // Merge any caller links that may have been added to `functions[func_idx]` (e.g. self-recursion).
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

fn fill_block_maxwell(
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
        if address.saturating_add(7) >= limit_address {
            break;
        }

        // Ignore Maxwell scheduling words written every 32 bytes.
        if (address & 0x1f) == 0 {
            address = address.wrapping_add(8);
            continue;
        }

        let Some(raw_opcode) = gpu_accessor.read_code_u64(start_address.wrapping_add(address))
        else {
            break;
        };

        let op = InstTable::get_op(address, raw_opcode);

        if op.props.contains(InstProps::TEX_B) {
            context.set_used_feature(FeatureFlags::BINDLESS);
        }

        match op.name {
            InstName::Ald | InstName::Ast | InstName::Ipa => {
                set_user_attribute_uses_maxwell(stage_info, context, op.name, raw_opcode);
            }
            InstName::Pbk | InstName::Pcnt | InstName::Ssy => {
                func.add_push_op(block_id, op);
            }
            InstName::Shfl => {
                context.set_used_feature(FeatureFlags::SHUFFLE);
            }
            InstName::S2r => {
                set_direct_cbe_uses(stage_info, context, InstS2r(raw_opcode).s_reg());
            }
            InstName::Ldl | InstName::Stl => {
                context.set_used_feature(FeatureFlags::LOCAL_MEMORY);
            }
            InstName::Atoms | InstName::AtomsCas | InstName::Lds | InstName::Sts => {
                context.set_used_feature(FeatureFlags::SHARED_MEMORY);
            }
            InstName::Atom
            | InstName::AtomCas
            | InstName::Red
            | InstName::Stg
            | InstName::Suatom
            | InstName::SuatomB
            | InstName::SuatomB2
            | InstName::SuatomCas
            | InstName::SuatomCasB
            | InstName::Sured
            | InstName::SuredB
            | InstName::Sust
            | InstName::SustB
            | InstName::SustD
            | InstName::SustDB => {
                context.set_used_feature(FeatureFlags::STORE);
            }
            _ => {}
        }

        func.block_mut(block_id).opcodes.push(op);
        address = address.wrapping_add(8);

        if op.props.contains(InstProps::BRA) {
            break;
        }
    }

    func.block_mut(block_id).end_address = address;
}

/// Polar `nxnative` (`NX-045`): a hull shader that reads the stage circular buffer address
/// writes its control points via global stores, which `DirectCbeWrites` turns into outputs;
/// mark every header output word as an output attribute just as an `AST` would.
fn set_direct_cbe_uses(
    stage_info: &mut DecodeStageInfo,
    context: &mut DecodeContext,
    sreg: Option<SReg>,
) {
    if stage_info.stage != ShaderStage::TessellationControl
        || !matches!(
            sreg,
            Some(SReg::DirectCbeWriteAddressLow | SReg::DirectCbeWriteAddressHigh)
        )
        || context.used_features.contains(FeatureFlags::DIRECT_CBE)
    {
        return;
    }

    context.set_used_feature(FeatureFlags::DIRECT_CBE);

    let output_words_len = stage_info.output_words.len();
    for i in 0..output_words_len {
        let word = stage_info.output_words[i];
        set_user_attribute_uses(stage_info, context, word, 1, true, false, false);
    }
}

fn set_user_attribute_uses_maxwell(
    stage_info: &mut DecodeStageInfo,
    context: &mut DecodeContext,
    name: InstName,
    raw_opcode: u64,
) {
    let (offset, count, is_store, indexed, per_patch) = match name {
        InstName::Ast => {
            let op = InstAst(raw_opcode);
            (
                op.imm11(),
                (op.al_size().raw() as i32) + 1,
                true,
                op.phys(),
                op.p(),
            )
        }
        InstName::Ald => {
            let op = InstAld(raw_opcode);
            (
                op.imm11(),
                (op.al_size().raw() as i32) + 1,
                op.o(),
                op.phys(),
                op.p(),
            )
        }
        _ => {
            let op = InstIpa(raw_opcode);
            (op.imm10(), 1, false, op.idx(), false)
        }
    };

    set_user_attribute_uses(
        stage_info, context, offset, count, is_store, indexed, per_patch,
    );
}

/// Shared Maxwell/Ampere attribute usage and feature flag classifier (`Decoder.SetUserAttributeUses`).
pub(crate) fn set_user_attribute_uses(
    stage_info: &mut DecodeStageInfo,
    context: &mut DecodeContext,
    offset: i32,
    count: i32,
    is_store: bool,
    indexed: bool,
    per_patch: bool,
) {
    if indexed {
        if is_store {
            context.attribute_usage.set_all_output_user_attributes();
            stage_info.enable_output_indexing();
        } else {
            context.attribute_usage.set_all_input_user_attributes();
            stage_info.enable_input_indexing();
        }
        return;
    }

    for elem_index in 0..count {
        let attr = offset.wrapping_add(elem_index.wrapping_mul(4));

        if per_patch {
            if (attribute_consts::USER_ATTRIBUTE_PER_PATCH_BASE
                ..attribute_consts::USER_ATTRIBUTE_PER_PATCH_END)
                .contains(&attr)
            {
                let user_attr = attr - attribute_consts::USER_ATTRIBUTE_PER_PATCH_BASE;
                let index = user_attr / 16;
                if is_store {
                    context
                        .attribute_usage
                        .set_output_user_attribute_per_patch(index);
                } else {
                    context
                        .attribute_usage
                        .set_input_user_attribute_per_patch(index);
                }
            }
        } else if (attribute_consts::USER_ATTRIBUTE_BASE..attribute_consts::USER_ATTRIBUTE_END)
            .contains(&attr)
        {
            let user_attr = attr - attribute_consts::USER_ATTRIBUTE_BASE;
            let index = user_attr / 16;
            if is_store {
                context.attribute_usage.set_output_user_attribute(index);
            } else {
                context
                    .attribute_usage
                    .set_input_user_attribute(index, (user_attr >> 2) & 3);
            }
        }

        if !is_store
            && (attr == attribute_consts::FOG_COORD
                || (attribute_consts::FRONT_COLOR_DIFFUSE_R..attribute_consts::CLIP_DISTANCE_0)
                    .contains(&attr)
                || (attribute_consts::TEX_COORD_BASE..attribute_consts::TEX_COORD_END)
                    .contains(&attr))
        {
            context.set_used_feature(FeatureFlags::FIXED_FUNC_ATTR);
        } else if is_store {
            match attr {
                attribute_consts::LAYER => {
                    if !matches!(
                        stage_info.stage,
                        ShaderStage::Compute | ShaderStage::Fragment
                    ) {
                        context.set_used_feature(FeatureFlags::RT_LAYER);
                    }
                }
                attribute_consts::VIEWPORT_INDEX => {
                    if stage_info.stage != ShaderStage::Fragment {
                        context.set_used_feature(FeatureFlags::VIEWPORT_INDEX);
                    }
                }
                attribute_consts::CLIP_DISTANCE_0
                | attribute_consts::CLIP_DISTANCE_1
                | attribute_consts::CLIP_DISTANCE_2
                | attribute_consts::CLIP_DISTANCE_3
                | attribute_consts::CLIP_DISTANCE_4
                | attribute_consts::CLIP_DISTANCE_5
                | attribute_consts::CLIP_DISTANCE_6
                | attribute_consts::CLIP_DISTANCE_7 => {
                    if stage_info.stage.is_vtg() {
                        context.set_clip_distance_written(
                            (attr - attribute_consts::CLIP_DISTANCE_0) / 4,
                        );
                    }
                }
                attribute_consts::VIEWPORT_MASK if stage_info.stage != ShaderStage::Fragment => {
                    context.set_used_feature(FeatureFlags::VIEWPORT_MASK);
                }
                _ => {}
            }
        } else {
            match attr {
                attribute_consts::POSITION_X | attribute_consts::POSITION_Y => {
                    if stage_info.stage == ShaderStage::Fragment {
                        context.set_used_feature(FeatureFlags::FRAG_COORD_XY);
                    }
                }
                attribute_consts::INSTANCE_ID if stage_info.stage == ShaderStage::Vertex => {
                    context.set_used_feature(FeatureFlags::INSTANCE_ID);
                }
                _ => {}
            }
        }
    }
}

fn find_brx_targets(
    context: &mut DecodeContext,
    gpu_accessor: &mut dyn GpuAccessor,
    func: &mut DecodedFunction,
    ordered_blocks: &[DecodedBlockId],
    work_queue: &mut VecDeque<DecodedBlockId>,
    visited_blocks: &mut BTreeMap<u64, DecodedBlockId>,
) -> bool {
    let mut has_new_target = false;

    for &block_id in ordered_blocks {
        let (last_op, has_next, succ_len) = {
            let blk = func.block(block_id);
            (blk.last_op(), blk.has_next(), blk.successors.len())
        };

        if last_op.name == InstName::Brx && succ_len == usize::from(has_next) {
            let mut target_visited: BTreeSet<u64> = BTreeSet::new();
            let op_brx = InstBrx(last_op.raw_opcode);
            let base_offset = last_op.get_absolute_address();

            let (cb_base_offset, cb_offsets_count) =
                find_brx_target_range(func, block_id, op_brx.src_a());

            if cb_offsets_count > 0 {
                has_new_target = true;
            }

            for i in 0..cb_offsets_count {
                let target_offset = context.constant_buffer1_read(
                    gpu_accessor,
                    cb_base_offset.wrapping_add(i.wrapping_mul(4)),
                );
                let target_address = base_offset.wrapping_add(target_offset as u64);

                if target_visited.insert(target_address) {
                    let target_id = if let Some(&id) = visited_blocks.get(&target_address) {
                        id
                    } else {
                        let id = func.alloc_block(target_address);
                        work_queue.push_back(id);
                        visited_blocks.insert(target_address, id);
                        id
                    };
                    func.block_mut(target_id).predecessors.push(block_id);
                    func.block_mut(block_id).successors.push(target_id);
                }
            }
        }
    }

    has_new_target
}

#[derive(Debug, Clone, Copy)]
struct BlockLocation {
    block: DecodedBlockId,
    index: usize,
}

impl BlockLocation {
    fn is_imm_inst(self, func: &DecodedFunction, name: InstName) -> bool {
        let op = func.block(self.block).opcodes[self.index];
        op.name == name && op.props.contains(InstProps::IB)
    }
}

/// Match the Maxwell switch-table sequence:
/// `IMNMX.U32 Rx, Rx, UpperBound, PT` -> `SHL Rx, Rx, 2` -> `LDC Rx, c[1][Rx + BaseOffset]`.
fn find_brx_target_range(
    func: &DecodedFunction,
    block_id: DecodedBlockId,
    brx_reg: i32,
) -> (i32, i32) {
    let mut visited: BTreeSet<DecodedBlockId> = BTreeSet::new();
    let op_count = func.block(block_id).opcodes.len();
    if op_count == 0 {
        return (0, 0);
    }

    let Some(ldc_loc) = find_first_reg_write(
        func,
        &mut visited,
        BlockLocation {
            block: block_id,
            index: op_count - 1,
        },
        brx_reg,
    ) else {
        return (0, 0);
    };

    let ldc_op = func.block(ldc_loc.block).opcodes[ldc_loc.index];
    if ldc_op.name != InstName::Ldc {
        return (0, 0);
    }

    let op_ldc = InstLdc(ldc_op.raw_opcode);
    if op_ldc.cbuf_slot() != 1 || op_ldc.address_mode().raw() != 0 {
        return (0, 0);
    }

    let Some(shl_loc) = find_first_reg_write(func, &mut visited, ldc_loc, op_ldc.src_a()) else {
        return (0, 0);
    };
    if !shl_loc.is_imm_inst(func, InstName::Shl) {
        return (0, 0);
    }

    let op_shl = InstShlI(func.block(shl_loc.block).opcodes[shl_loc.index].raw_opcode);
    if op_shl.imm20() != 2 {
        return (0, 0);
    }

    let Some(imnmx_loc) = find_first_reg_write(func, &mut visited, shl_loc, op_shl.src_a()) else {
        return (0, 0);
    };
    if !imnmx_loc.is_imm_inst(func, InstName::Imnmx) {
        return (0, 0);
    }

    let op_imnmx = InstImnmxI(func.block(imnmx_loc.block).opcodes[imnmx_loc.index].raw_opcode);
    if op_imnmx.signed()
        || op_imnmx.src_pred() != register_consts::PREDICATE_TRUE_INDEX
        || op_imnmx.src_pred_inv()
    {
        return (0, 0);
    }

    (op_ldc.cbuf_offset(), op_imnmx.imm20().wrapping_add(1))
}

fn find_first_reg_write(
    func: &DecodedFunction,
    visited: &mut BTreeSet<DecodedBlockId>,
    location: BlockLocation,
    reg_index: i32,
) -> Option<BlockLocation> {
    let mut to_visit: VecDeque<BlockLocation> = VecDeque::new();
    to_visit.push_back(location);
    visited.insert(location.block);

    while let Some(current_loc) = to_visit.pop_front() {
        let block = func.block(current_loc.block);
        for i in (0..current_loc.index).rev() {
            if writes_to_register(block.opcodes[i], reg_index) {
                return Some(BlockLocation {
                    block: current_loc.block,
                    index: i,
                });
            }
        }

        for &pred in &block.predecessors {
            if visited.insert(pred) {
                let pred_len = func.block(pred).opcodes.len();
                to_visit.push_back(BlockLocation {
                    block: pred,
                    index: pred_len,
                });
            }
        }
    }

    None
}

#[inline]
fn writes_to_register(op: InstOp, reg_index: i32) -> bool {
    if !op.props.intersects(InstProps::RD | InstProps::RD2) {
        return false;
    }
    if op.props.contains(InstProps::RD2) && (((op.raw_opcode >> 28) as u8) as i32) == reg_index {
        return true;
    }
    ((op.raw_opcode as u8) as i32) == reg_index
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MergeType {
    Brk,
    Cont,
    Sync,
}

#[derive(Debug, Clone, Copy)]
enum PathBlockState {
    Visit(DecodedBlockId),
    PopPushOp(usize),
    PushBranchOp(u64, MergeType),
}

fn propagate_push_op(
    blocks_by_addr: &BTreeMap<u64, DecodedBlockId>,
    func: &mut DecodedFunction,
    curr_block_id: DecodedBlockId,
    push_op_index: usize,
) {
    let push_op_id: PushOpId = func.block(curr_block_id).push_opcodes[push_op_index];
    let push_op = func.push_op(push_op_id).op;
    let target_addr = push_op.get_absolute_address();
    let Some(&target_id) = blocks_by_addr.get(&target_addr) else {
        return;
    };

    let mut work_queue: Vec<PathBlockState> = Vec::new();
    let mut visited: BTreeSet<DecodedBlockId> = BTreeSet::new();
    let mut branch_stack: Vec<(u64, MergeType)> = Vec::new();
    let mut start_push_index = push_op_index;

    let push_state = |pbs: PathBlockState,
                      visited: &BTreeSet<DecodedBlockId>,
                      work_queue: &mut Vec<PathBlockState>| {
        match pbs {
            PathBlockState::Visit(bid) => {
                if !visited.contains(&bid) {
                    work_queue.push(pbs);
                }
            }
            PathBlockState::PopPushOp(_) | PathBlockState::PushBranchOp(_, _) => {
                work_queue.push(pbs);
            }
        }
    };

    push_state(
        PathBlockState::Visit(curr_block_id),
        &visited,
        &mut work_queue,
    );

    while let Some(pbs) = work_queue.pop() {
        let current_id = match pbs {
            PathBlockState::PopPushOp(old_size) => {
                while branch_stack.len() > old_size {
                    branch_stack.pop();
                }
                continue;
            }
            PathBlockState::PushBranchOp(addr, merge_type) => {
                branch_stack.push((addr, merge_type));
                continue;
            }
            PathBlockState::Visit(bid) => bid,
        };

        if !visited.insert(current_id) {
            continue;
        }

        let push_ops_count = func.block(current_id).push_opcodes.len();
        if push_ops_count != 0 {
            push_state(
                PathBlockState::PopPushOp(branch_stack.len()),
                &visited,
                &mut work_queue,
            );
            for idx in start_push_index..push_ops_count {
                let pid = func.block(current_id).push_opcodes[idx];
                let current_push_op = func.push_op(pid).op;
                let merge_type = merge_type_from_push(current_push_op.name);
                branch_stack.push((current_push_op.get_absolute_address(), merge_type));
            }
        }

        start_push_index = 0;

        let has_next = func.block(current_id).has_next();
        if has_next {
            if let Some(&next_id) = func.block(current_id).successors.first() {
                push_state(PathBlockState::Visit(next_id), &visited, &mut work_queue);
            }
        }

        let last_op = func.block(current_id).last_op();
        if is_pop_branch(last_op.name) {
            let pop_merge_type = merge_type_from_pop(last_op.name);
            let mut found = true;
            let mut popped_addr = 0u64;

            loop {
                let Some((addr, merge_type)) = branch_stack.pop() else {
                    found = false;
                    break;
                };
                popped_addr = addr;
                push_state(
                    PathBlockState::PushBranchOp(addr, merge_type),
                    &visited,
                    &mut work_queue,
                );
                if merge_type == pop_merge_type {
                    break;
                }
            }

            if found {
                if branch_stack.is_empty() {
                    let sync_id = func.block(current_id).sync_targets.len() as i32;
                    let added = func.block_mut(current_id).try_add_sync_target(
                        push_op.address,
                        SyncTarget {
                            push_op: push_op_id,
                            push_op_id: sync_id,
                        },
                    );
                    if added {
                        let local = func.alloc_sync_local();
                        func.push_op_mut(push_op_id).add_consumer(current_id, local);
                        func.block_mut(target_id).predecessors.push(current_id);
                        func.block_mut(current_id).successors.push(target_id);
                    }
                } else if let Some(&next_target_id) = blocks_by_addr.get(&popped_addr) {
                    push_state(
                        PathBlockState::Visit(next_target_id),
                        &visited,
                        &mut work_queue,
                    );
                }
            }
        } else {
            let next_id = has_next
                .then(|| func.block(current_id).successors.first().copied())
                .flatten();
            let mut targets: Vec<(u64, DecodedBlockId)> = func
                .block(current_id)
                .successors
                .iter()
                .filter(|&&sid| next_id != Some(sid))
                .map(|&sid| (func.block(sid).address, sid))
                .collect();
            // Sort by descending address (stable) so LIFO pops in ascending address order.
            targets.sort_by_key(|a| std::cmp::Reverse(a.0));
            for (_, sid) in targets {
                push_state(PathBlockState::Visit(sid), &visited, &mut work_queue);
            }
        }
    }
}

#[inline]
const fn merge_type_from_push(name: InstName) -> MergeType {
    match name {
        InstName::Pbk => MergeType::Brk,
        InstName::Pcnt => MergeType::Cont,
        _ => MergeType::Sync,
    }
}

#[inline]
const fn merge_type_from_pop(name: InstName) -> MergeType {
    match name {
        InstName::Brk => MergeType::Brk,
        InstName::Cont => MergeType::Cont,
        _ => MergeType::Sync,
    }
}
