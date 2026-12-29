// SPDX-License-Identifier: MIT
//! Decoded control-flow graph types: blocks, push/sync target tracking,
//! functions, and decoded shader programs.
//!
//! Ported from:
//! - `Ryujinx.Graphics.Shader/Decoders/FunctionType.cs`
//! - `Ryujinx.Graphics.Shader/Decoders/Block.cs`
//! - `Ryujinx.Graphics.Shader/Decoders/DecodedFunction.cs`
//! - `Ryujinx.Graphics.Shader/Decoders/DecodedProgram.cs`

use std::collections::{BTreeMap, BTreeSet};

use polar_xlate_ir::{AttributeUsage, FeatureFlags, IoUsage, ShaderStage, XlateError, XlateResult};

use crate::table::InstOp;

/// Classification of a decoded function (`FunctionType.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u8)]
pub enum FunctionType {
    #[default]
    User = 0,
    Unused = 1,
    BuiltInFsiBegin = 2,
    BuiltInFsiEnd = 3,
}

/// Stable index into a [`DecodedFunction`]'s block storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DecodedBlockId(pub u32);

impl DecodedBlockId {
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Stable index into a [`DecodedFunction`]'s push-op storage (`SSY`/`PBK`/`PCNT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PushOpId(pub u32);

impl PushOpId {
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Stable function-local identifier for the synthetic local variable created when
/// a Maxwell `SSY`/`PBK`/`PCNT` push op reaches a `SYNC`/`BRK`/`CONT` consumer.
///
/// The emitter maps each `SyncLocalId` 1:1 to an IR `OperandId` (`OperandType::LocalVariable`),
/// keeping `polar-xlate-decoders` decoupled from `IrArena`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SyncLocalId(pub u32);

/// Minimal stage-level configuration needed by the decoders (`ShaderDefinitions` subset).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeStageInfo {
    pub stage: ShaderStage,
    /// Maxwell/Ampere header output words used by `SetDirectCbeUses` (`NX-045`).
    pub output_words: Vec<i32>,
    /// Set to `true` when an indexed input attribute read (`ALD`/`IPA`) is decoded.
    pub input_indexing: bool,
    /// Set to `true` when an indexed output attribute store (`AST`/`ALD.O`) is decoded.
    pub output_indexing: bool,
}

impl DecodeStageInfo {
    pub fn new(stage: ShaderStage) -> Self {
        Self {
            stage,
            output_words: Vec::new(),
            input_indexing: false,
            output_indexing: false,
        }
    }

    pub fn with_output_words(stage: ShaderStage, output_words: Vec<i32>) -> Self {
        Self {
            stage,
            output_words,
            input_indexing: false,
            output_indexing: false,
        }
    }

    #[inline]
    pub fn enable_input_indexing(&mut self) {
        self.input_indexing = true;
    }

    #[inline]
    pub fn enable_output_indexing(&mut self) {
        self.output_indexing = true;
    }
}

/// Tracks a Maxwell `SSY`/`PBK`/`PCNT` push instruction and the consumer blocks
/// (`SYNC`/`BRK`/`CONT`) that can pop its pushed address (`PushOpInfo` in `Block.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushOpInfo {
    pub op: InstOp,
    /// Deterministic insertion-ordered map of `(consumer_block, synthetic_local_id)`.
    pub consumers: Vec<(DecodedBlockId, SyncLocalId)>,
}

impl PushOpInfo {
    pub fn new(op: InstOp) -> Self {
        Self {
            op,
            consumers: Vec::new(),
        }
    }

    /// Look up the synthetic local ID for `consumer_block`.
    #[inline]
    pub fn consumer_local(&self, consumer_block: DecodedBlockId) -> Option<SyncLocalId> {
        self.consumers
            .iter()
            .find(|(blk, _)| *blk == consumer_block)
            .map(|(_, local)| *local)
    }

    /// Add a consumer entry if not already present.
    pub fn add_consumer(&mut self, consumer_block: DecodedBlockId, local: SyncLocalId) {
        if let Some(entry) = self
            .consumers
            .iter_mut()
            .find(|(blk, _)| *blk == consumer_block)
        {
            entry.1 = local;
        } else {
            self.consumers.push((consumer_block, local));
        }
    }

    /// Replace consumer block `old_block` with `new_block` in-place (preserving slot order
    /// as C#'s `Dictionary.Remove` + `Dictionary.Add` free-list reuse does during `Block.Split`).
    pub fn rebind_consumer(&mut self, old_block: DecodedBlockId, new_block: DecodedBlockId) {
        if let Some(entry) = self.consumers.iter_mut().find(|(blk, _)| *blk == old_block) {
            entry.0 = new_block;
        }
    }
}

/// Entry in a consumer block's `sync_targets` map (`SyncTarget` in `Block.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncTarget {
    pub push_op: PushOpId,
    pub push_op_id: i32,
}

/// One decoded basic block of guest Maxwell or Ampere instructions (`Block` in `Block.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedBlock {
    pub id: DecodedBlockId,
    pub address: u64,
    pub end_address: u64,
    pub predecessors: Vec<DecodedBlockId>,
    pub successors: Vec<DecodedBlockId>,
    pub opcodes: Vec<InstOp>,
    pub push_opcodes: Vec<PushOpId>,
    /// Deterministic insertion-ordered list of `(push_op_address, SyncTarget)`.
    pub sync_targets: Vec<(u64, SyncTarget)>,
}

impl DecodedBlock {
    pub fn new(id: DecodedBlockId, address: u64) -> Self {
        Self {
            id,
            address,
            end_address: 0,
            predecessors: Vec::new(),
            successors: Vec::new(),
            opcodes: Vec::new(),
            push_opcodes: Vec::new(),
            sync_targets: Vec::new(),
        }
    }

    /// Return the last decoded instruction in this block, or `InstOp::default()` if empty.
    #[inline]
    pub fn last_op(&self) -> InstOp {
        self.opcodes.last().copied().unwrap_or_default()
    }

    /// Return `true` when this block falls through to the next instruction address.
    #[inline]
    pub fn has_next(&self) -> bool {
        !self.opcodes.is_empty() && !self.last_op().is_unconditional_branch()
    }

    /// Look up a `SyncTarget` by its originating push instruction's guest address.
    #[inline]
    pub fn sync_target_by_push_addr(&self, push_addr: u64) -> Option<SyncTarget> {
        self.sync_targets
            .iter()
            .find(|(addr, _)| *addr == push_addr)
            .map(|(_, target)| *target)
    }

    /// Insert `(push_addr, target)` if `push_addr` is not already present; returns `true` on insert.
    pub fn try_add_sync_target(&mut self, push_addr: u64, target: SyncTarget) -> bool {
        if self.sync_targets.iter().any(|(addr, _)| *addr == push_addr) {
            return false;
        }
        self.sync_targets.push((push_addr, target));
        true
    }
}

/// Arena-backed decoded function (`DecodedFunction.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedFunction {
    /// Caller function guest addresses (`BTreeSet` for determinism).
    callers: BTreeSet<u64>,
    pub function_type: FunctionType,
    pub id: i32,
    pub address: u64,
    /// Stable arena of all blocks belonging to this function.
    block_arena: Vec<DecodedBlock>,
    /// Block IDs sorted in strictly ascending `block.address` order (matches C#'s `Block[] Blocks`).
    ordered_blocks: Vec<DecodedBlockId>,
    /// Stable arena of `PushOpInfo` entries referenced by `PushOpId`.
    push_ops: Vec<PushOpInfo>,
    next_sync_local: u32,
}

impl DecodedFunction {
    pub fn new(address: u64) -> Self {
        Self {
            callers: BTreeSet::new(),
            function_type: FunctionType::User,
            id: -1,
            address,
            block_arena: Vec::new(),
            ordered_blocks: Vec::new(),
            push_ops: Vec::new(),
            next_sync_local: 0,
        }
    }

    #[inline]
    pub const fn is_compiler_generated(&self) -> bool {
        !matches!(self.function_type, FunctionType::User)
    }

    #[inline]
    pub fn add_caller(&mut self, caller_address: u64) {
        self.callers.insert(caller_address);
    }

    #[inline]
    pub fn remove_caller(&mut self, caller_address: u64) {
        if self.callers.remove(&caller_address) && self.callers.is_empty() {
            self.function_type = FunctionType::Unused;
        }
    }

    #[inline]
    pub fn callers(&self) -> &BTreeSet<u64> {
        &self.callers
    }

    /// Allocate a new block in this function's arena.
    pub(crate) fn alloc_block(&mut self, address: u64) -> DecodedBlockId {
        let id = DecodedBlockId(self.block_arena.len() as u32);
        self.block_arena.push(DecodedBlock::new(id, address));
        id
    }

    /// Allocate a new `PushOpInfo` and attach it to `block_id`.
    pub(crate) fn add_push_op(&mut self, block_id: DecodedBlockId, op: InstOp) -> PushOpId {
        let id = PushOpId(self.push_ops.len() as u32);
        self.push_ops.push(PushOpInfo::new(op));
        self.block_arena[block_id.index()].push_opcodes.push(id);
        id
    }

    /// Allocate a fresh synthetic local slot for push/sync propagation.
    pub(crate) fn alloc_sync_local(&mut self) -> SyncLocalId {
        let id = SyncLocalId(self.next_sync_local);
        self.next_sync_local = self.next_sync_local.wrapping_add(1);
        id
    }

    #[inline]
    pub fn block(&self, id: DecodedBlockId) -> &DecodedBlock {
        &self.block_arena[id.index()]
    }

    #[inline]
    pub fn block_mut(&mut self, id: DecodedBlockId) -> &mut DecodedBlock {
        &mut self.block_arena[id.index()]
    }

    #[inline]
    pub fn push_op(&self, id: PushOpId) -> &PushOpInfo {
        &self.push_ops[id.index()]
    }

    #[inline]
    pub fn push_op_mut(&mut self, id: PushOpId) -> &mut PushOpInfo {
        &mut self.push_ops[id.index()]
    }

    /// Return the sorted slice of decoded block IDs (ascending guest address).
    #[inline]
    pub fn ordered_blocks(&self) -> &[DecodedBlockId] {
        &self.ordered_blocks
    }

    /// Iterate over all blocks in ascending guest address order.
    pub fn iter_blocks(&self) -> impl Iterator<Item = &DecodedBlock> {
        self.ordered_blocks
            .iter()
            .map(|&id| &self.block_arena[id.index()])
    }

    /// Set the finalized sorted block order.
    pub(crate) fn set_ordered_blocks(&mut self, blocks: Vec<DecodedBlockId>) {
        self.ordered_blocks = blocks;
    }

    /// Split `left_id` at `right_id`'s starting address (`Block.Split` in `Block.cs`).
    ///
    /// Preserves the Polar/Pokémon Pokopia fix: every successor of `left_id` has its
    /// matching predecessor entry moved from `left_id` to `right_id` (including duplicate
    /// edges and self-loops).
    pub(crate) fn split_block(
        &mut self,
        left_id: DecodedBlockId,
        right_id: DecodedBlockId,
    ) -> XlateResult<()> {
        let right_address = self.block_arena[right_id.index()].address;
        let split_index = {
            let opcodes = &self.block_arena[left_id.index()].opcodes;
            if opcodes.is_empty() {
                return Err(XlateError::Internal(format!(
                    "cannot split empty block at 0x{right_address:x}"
                )));
            }
            let mut idx = binary_search_opcodes(opcodes, right_address);
            if opcodes[idx].address < right_address {
                idx += 1;
            }
            if idx >= opcodes.len() {
                return Err(XlateError::Internal(format!(
                    "cannot split block 0x{:x} at right block address 0x{right_address:x}",
                    self.block_arena[left_id.index()].address
                )));
            }
            idx
        };

        let left_end = self.block_arena[left_id.index()].end_address;
        let moved_successors = self.block_arena[left_id.index()].successors.clone();

        self.block_arena[right_id.index()].end_address = left_end;
        self.block_arena[right_id.index()]
            .successors
            .extend_from_slice(&moved_successors);

        // Move predecessor links on every successor from `left_id` to `right_id`
        // (one entry per successor edge, matching C#'s IndexOf replacement).
        for &succ_id in &moved_successors {
            let preds = &mut self.block_arena[succ_id.index()].predecessors;
            if let Some(pos) = preds.iter().position(|&p| p == left_id) {
                preds[pos] = right_id;
            }
        }

        self.block_arena[right_id.index()]
            .predecessors
            .push(left_id);

        self.block_arena[left_id.index()].end_address = right_address;
        self.block_arena[left_id.index()].successors.clear();
        self.block_arena[left_id.index()].successors.push(right_id);

        // Move instructions from `split_index..` into `right_id`.
        let moved_ops: Vec<InstOp> = self.block_arena[left_id.index()]
            .opcodes
            .drain(split_index..)
            .collect();
        self.block_arena[right_id.index()].opcodes.extend(moved_ops);

        // Rebind push-op consumers pointing to `left_id` so they now point to `right_id`,
        // and move `sync_targets` from `left_id` to `right_id`.
        let moved_sync_targets: Vec<(u64, SyncTarget)> =
            std::mem::take(&mut self.block_arena[left_id.index()].sync_targets);
        for &(_, sync_target) in &moved_sync_targets {
            self.push_ops[sync_target.push_op.index()].rebind_consumer(left_id, right_id);
        }
        self.block_arena[right_id.index()]
            .sync_targets
            .extend(moved_sync_targets);

        // Move push ops whose address is >= `right_address` to `right_id`.
        let push_split = self.block_arena[left_id.index()]
            .push_opcodes
            .iter()
            .position(|&pid| self.push_ops[pid.index()].op.address >= right_address);
        if let Some(i) = push_split {
            let moved_pushes: Vec<PushOpId> = self.block_arena[left_id.index()]
                .push_opcodes
                .drain(i..)
                .collect();
            self.block_arena[right_id.index()]
                .push_opcodes
                .extend(moved_pushes);
        }

        Ok(())
    }
}

/// Binary search matching `Block.BinarySearch` in `Block.cs`.
fn binary_search_opcodes(opcodes: &[InstOp], address: u64) -> usize {
    let mut left: isize = 0;
    let mut middle: usize = 0;
    let mut right: isize = (opcodes.len() as isize) - 1;

    while left <= right {
        let size = right - left;
        middle = (left + (size >> 1)) as usize;
        let op = opcodes[middle];

        if address == op.address {
            break;
        }
        if address < op.address {
            right = (middle as isize) - 1;
        } else {
            left = (middle as isize) + 1;
        }
    }

    middle
}

/// Binary search over a sorted list of block IDs matching `Decoder.BinarySearch` in `Decoder.cs`.
///
/// Returns `(contains_address, last_checked_index)`.
pub(crate) fn binary_search_blocks(
    func: &DecodedFunction,
    ordered: &[DecodedBlockId],
    address: u64,
) -> (bool, usize) {
    let mut index: usize = 0;
    let mut left: isize = 0;
    let mut right: isize = (ordered.len() as isize) - 1;

    while left <= right {
        let size = right - left;
        let middle = (left + (size >> 1)) as usize;
        let block = func.block(ordered[middle]);
        index = middle;

        if address >= block.address && address < block.end_address {
            return (true, index);
        }
        if address < block.address {
            right = (middle as isize) - 1;
        } else {
            left = (middle as isize) + 1;
        }
    }

    (false, index)
}

/// Complete decoded shader program (`DecodedProgram.cs`).
///
/// Functions are stored in deterministic discovery order (matching C#'s `Dictionary`
/// insertion order when no functions are deleted) alongside a `BTreeMap` address index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedProgram {
    main_function_index: usize,
    functions: Vec<DecodedFunction>,
    function_by_addr: BTreeMap<u64, usize>,
    functions_with_id: Vec<usize>,
    pub attribute_usage: AttributeUsage,
    pub used_features: FeatureFlags,
    pub clip_distances_written: u8,
    pub cb1_data_size: i32,
}

impl DecodedProgram {
    pub fn new(
        main_function_address: u64,
        functions: Vec<DecodedFunction>,
        attribute_usage: AttributeUsage,
        used_features: FeatureFlags,
        clip_distances_written: u8,
        cb1_data_size: i32,
    ) -> XlateResult<Self> {
        let mut function_by_addr = BTreeMap::new();
        for (idx, func) in functions.iter().enumerate() {
            function_by_addr.insert(func.address, idx);
        }
        let main_function_index = function_by_addr
            .get(&main_function_address)
            .copied()
            .ok_or_else(|| {
                XlateError::Internal(format!(
                    "main function at 0x{main_function_address:x} missing from decoded program"
                ))
            })?;

        Ok(Self {
            main_function_index,
            functions,
            function_by_addr,
            functions_with_id: Vec::new(),
            attribute_usage,
            used_features,
            clip_distances_written,
            cb1_data_size,
        })
    }

    #[inline]
    pub fn main_function(&self) -> &DecodedFunction {
        &self.functions[self.main_function_index]
    }

    #[inline]
    pub fn main_function_mut(&mut self) -> &mut DecodedFunction {
        &mut self.functions[self.main_function_index]
    }

    #[inline]
    pub fn functions(&self) -> &[DecodedFunction] {
        &self.functions
    }

    #[inline]
    pub fn functions_mut(&mut self) -> &mut [DecodedFunction] {
        &mut self.functions
    }

    #[inline]
    pub fn functions_with_id_count(&self) -> usize {
        self.functions_with_id.len()
    }

    #[inline]
    pub fn get_function_by_address(&self, address: u64) -> Option<&DecodedFunction> {
        self.function_by_addr
            .get(&address)
            .map(|&idx| &self.functions[idx])
    }

    #[inline]
    pub fn get_function_by_address_mut(&mut self, address: u64) -> Option<&mut DecodedFunction> {
        let idx = *self.function_by_addr.get(&address)?;
        Some(&mut self.functions[idx])
    }

    #[inline]
    pub fn get_function_by_id(&self, id: usize) -> XlateResult<&DecodedFunction> {
        let &idx = self.functions_with_id.get(id).ok_or_else(|| {
            XlateError::InvalidInput(format!("decoded function id {id} out of range"))
        })?;
        Ok(&self.functions[idx])
    }

    /// Assign the next sequential ID to the function at `address` (`AddFunctionAndSetId`).
    pub fn add_function_and_set_id(&mut self, address: u64) -> XlateResult<i32> {
        let idx = self
            .function_by_addr
            .get(&address)
            .copied()
            .ok_or_else(|| {
                XlateError::InvalidInput(format!(
                    "decoded function at 0x{address:x} not found for id assignment"
                ))
            })?;
        let new_id = self.functions_with_id.len() as i32;
        self.functions[idx].id = new_id;
        self.functions_with_id.push(idx);
        Ok(new_id)
    }

    #[inline]
    pub fn get_io_usage(&self) -> IoUsage {
        IoUsage::new(
            self.used_features,
            self.clip_distances_written,
            self.attribute_usage.used_output_attributes,
        )
    }
}
