// SPDX-License-Identifier: MIT
//! Global memory to storage buffer & raw pool-table lowering pass (`GlobalToStorage.cs`).
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Translation/Optimizations/GlobalToStorage.cs`,
//! preserving all 17 `nxnative:` invariants (`NX-135`..`NX-151`):
//! - `NX-135`, `NX-137`: `c[24]` NVN2 push-constant address bank gated by `query_host_storage_handles()`
//! - `NX-136`, `NX-139`, `NX-143`, `NX-149`, `NX-150`, `NX-151`: Ampere bindless constant-buffer
//!   handle unwrap (`handle << 4`, base-only unwrap so offsets stay shifted) and multi-target
//!   handle address/size decoding
//! - `NX-138`, `NX-140`: raw 64/128-bit vector load helpers (`GlobalVectorCount` / `gmem_vec`)
//! - `NX-141`, `NX-142`, `NX-148`: partly-traced multi-target global addresses falling back to the
//!   memory pool table (`RAW_FALLBACK_TAG`, PRAGMATA)
//! - `NX-144`, `NX-145`, `NX-146`, `NX-147`: sentinel `GMEM_MAP_CB_SLOT` (`0xff`) pool table
//!   binary search + hint + last-entry cache, write log bitmap (`GMEM_LOG_CB_OFFSET = 1`), and
//!   physical storage buffer pointer accesses (Donkey Kong Bananza / Ocarina of Time)

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use polar_xlate_emit::maxwell::memory::get_bit_offset;
use polar_xlate_emit::{EmitterContext, ResourceManager, GMEM_MAP_CB_SLOT};
use polar_xlate_ir::{
    BlockId, GpuAccessor, Instruction, IrArena, IrFunction, NodeId, OperandId, OperandType,
    StorageKind, TargetLanguage, XlateError, XlateResult,
};

use crate::helpers::HelperFunctionManager;
use crate::ssa::ControlFlowGraph;

use super::utils;

const DRIVER_RESERVED_CB: i32 = 0;
/// NVN2 push constants bank (`dmsh_abi.h DMSH_PUSH_BANK`).
const PUSH_CB: i32 = 24;

/// `nxnative:` (`NX-144`) Memory pool table sentinel constant buffer slot (`0xff`).
pub const GMEM_MAP_SLOT: i32 = GMEM_MAP_CB_SLOT;
const GMEM_MAP_LOG2: i32 = 13;
const GMEM_MAP_ENTRY_WORDS: i32 = 8;
const GMEM_HINT_SHIFT: i32 = 21;

/// `nxnative:` (`NX-145`) Write log offset under [`GMEM_MAP_SLOT`].
const GMEM_LOG_CB_OFFSET: i32 = 1;

/// `nxnative:` (`NX-146`) Shared memory spill buffer offset under [`GMEM_MAP_SLOT`].
pub const SHARED_SPILL_CB_OFFSET: i32 = 2;

/// `nxnative:` (`NX-148`) Sentinel tag appended to a multi-target helper's buffer list when
/// untraced paths fall through to the memory pool table.
const RAW_FALLBACK_TAG: u32 = u32::MAX;

/// `nxnative:` (`NX-149`) Bit 15 marks a packed target whose constant buffer words hold a
/// bindless constant buffer handle (`SearchResult::handle`).
const HANDLE_BIT: i32 = 0x8000;

/// `nxnative:` (`NX-135`) `c[24]` is an address bank only when the host binds storage buffers
/// from addresses/handles it reads there (`query_host_storage_handles()`).
#[inline]
const fn is_address_cb(gts_ctx: &GtsContext<'_>, slot: i32) -> bool {
    slot == DRIVER_RESERVED_CB || (slot == PUSH_CB && gts_ctx.host_address_banks)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum LsMemoryType {
    Local,
    Shared,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct LsKey {
    base_offset: OperandId,
    const_offset: i32,
    ty: LsMemoryType,
}

#[derive(Debug, Clone)]
struct HelperEntry {
    function_id: i32,
    inst: Instruction,
    storage_kind: StorageKind,
    is_multi_target: bool,
    target_cbs: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SearchResult {
    sb_cb_slot: i32,
    sb_cb_offset: i32,
    offset: OperandId,
    const_offset: i32,
    /// `nxnative:` (`NX-139`) Constant buffer words hold a bindless CB handle, not addr+size.
    handle: bool,
}

impl SearchResult {
    const NOT_FOUND: Self = Self {
        sb_cb_slot: -1,
        sb_cb_offset: 0,
        offset: OperandId::NONE,
        const_offset: 0,
        handle: false,
    };

    #[inline]
    const fn found(&self) -> bool {
        self.sb_cb_slot != -1
    }

    #[inline]
    const fn without_offset(sb_cb_slot: i32, sb_cb_offset: i32, handle: bool) -> Self {
        Self {
            sb_cb_slot,
            sb_cb_offset,
            offset: OperandId::NONE,
            const_offset: 0,
            handle,
        }
    }

    #[inline]
    const fn with_offset(
        sb_cb_slot: i32,
        sb_cb_offset: i32,
        offset: OperandId,
        const_offset: i32,
        handle: bool,
    ) -> Self {
        Self {
            sb_cb_slot,
            sb_cb_offset,
            offset,
            const_offset,
            handle,
        }
    }
}

struct GtsContext<'a> {
    entries: Vec<HelperEntry>,
    shared_entries: BTreeMap<LsKey, BTreeMap<u32, SearchResult>>,
    /// `nxnative:` (`NX-138`) Raw vector load helpers keyed by word count (`2` or `4`).
    raw_vector_functions: BTreeMap<i32, i32>,
    hfm: &'a mut HelperFunctionManager,
    /// `nxnative:` (`NX-136`) Ampere (NVN2) code, the only arch with bindless constant buffers.
    ampere: bool,
    /// `nxnative:` (`NX-137`) Host binds storage buffers from bindless CB handles & push constants.
    host_address_banks: bool,
}

impl<'a> GtsContext<'a> {
    fn new(hfm: &'a mut HelperFunctionManager, ampere: bool, host_address_banks: bool) -> Self {
        Self {
            entries: Vec::new(),
            shared_entries: BTreeMap::new(),
            raw_vector_functions: BTreeMap::new(),
            hfm,
            ampere,
            host_address_banks,
        }
    }

    fn add_raw_vector_function(
        &mut self,
        arena: &mut IrArena,
        count: i32,
        function: IrFunction,
    ) -> i32 {
        let func_id = arena.alloc_function(function);
        let id = self.hfm.add_function(func_id) as i32;
        self.raw_vector_functions.insert(count, id);
        id
    }

    fn add_function(
        &mut self,
        arena: &mut IrArena,
        inst: Instruction,
        storage_kind: StorageKind,
        is_multi_target: bool,
        target_cbs: Vec<u32>,
        function: IrFunction,
    ) -> i32 {
        let func_id = arena.alloc_function(function);
        let id = self.hfm.add_function(func_id) as i32;
        self.entries.push(HelperEntry {
            function_id: id,
            inst,
            storage_kind,
            is_multi_target,
            target_cbs,
        });
        id
    }

    fn try_get_function_id(
        &self,
        inst: Instruction,
        storage_kind: StorageKind,
        is_multi_target: bool,
        target_cbs: &[u32],
    ) -> Option<i32> {
        self.entries
            .iter()
            .find(|e| {
                e.inst == inst
                    && e.storage_kind == storage_kind
                    && e.is_multi_target == is_multi_target
                    && e.target_cbs.as_slice() == target_cbs
            })
            .map(|e| e.function_id)
    }

    fn add_memory_target_cb(
        &mut self,
        ty: LsMemoryType,
        base_offset: OperandId,
        const_offset: i32,
        target_cb: u32,
        result: SearchResult,
    ) {
        let key = LsKey {
            base_offset,
            const_offset,
            ty,
        };
        let map = self.shared_entries.entry(key).or_default();
        if let Some(existing) = map.get_mut(&target_cb) {
            if existing.offset.is_some()
                && (existing.offset != result.offset
                    || existing.const_offset != result.const_offset)
            {
                *existing = SearchResult::without_offset(
                    result.sb_cb_slot,
                    result.sb_cb_offset,
                    result.handle,
                );
            }
        } else {
            map.insert(target_cb, result);
        }
    }

    fn try_get_memory_target_cb(
        &self,
        ty: LsMemoryType,
        base_offset: OperandId,
        const_offset: i32,
    ) -> Option<SearchResult> {
        let key = LsKey {
            base_offset,
            const_offset,
            ty,
        };
        let map = self.shared_entries.get(&key)?;
        if map.len() != 1 {
            return None;
        }
        let candidate = *map.values().next()?;
        candidate.found().then_some(candidate)
    }
}

/// Lower global memory loads, stores, and atomics across `blocks` into inline storage-buffer
/// accesses, single/multi-target helper calls, or raw memory-pool-table physical pointer helpers
/// (`GlobalToStorage.RunPass`).
pub fn run_pass(
    arena: &mut IrArena,
    hfm: &mut HelperFunctionManager,
    blocks: &[BlockId],
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    target_language: TargetLanguage,
    ampere: bool,
) -> XlateResult<()> {
    let host_handles = gpu_accessor.query_host_storage_handles();
    let mut gts_ctx = GtsContext::new(hfm, ampere, host_handles);

    for &block in blocks {
        let mut cur = arena.block_head(block);
        while cur.is_some() {
            let next_default = arena.next_node(cur);

            let Some((inst, storage_kind, dest)) = arena
                .op(cur)
                .map(|op| (op.inst, op.storage_kind, op.dest()))
            else {
                cur = next_default;
                continue;
            };

            if is_global_memory(storage_kind) {
                match replace_global_memory_with_storage(
                    arena,
                    &mut gts_ctx,
                    resource_manager,
                    gpu_accessor,
                    target_language,
                    block,
                    cur,
                )? {
                    Some(new_node) => {
                        cur = arena.next_node(new_node);
                    }
                    None => {
                        gpu_accessor.log(&format!(
                            "Failed to reserve storage buffer for global memory operation \"{}\".",
                            inst_csharp_name(inst)
                        ));
                        if dest.is_some() {
                            let zero = arena.const_i32(0);
                            arena.turn_into_copy(cur, zero);
                        } else {
                            utils::delete_node(arena, cur);
                        }
                        cur = next_default;
                    }
                }
            } else if inst == Instruction::STORE
                && matches!(
                    storage_kind,
                    StorageKind::SharedMemory | StorageKind::LocalMemory
                )
            {
                if let Some((ty, base_offset, const_offset)) = try_get_memory_offsets(arena, cur) {
                    let value = arena
                        .op(cur)
                        .and_then(|o| o.sources.last().copied())
                        .unwrap_or(OperandId::NONE);
                    let result = find_unique_base_address_cb(arena, &gts_ctx, block, value, false);
                    if result.found() {
                        let target_cb = pack_cb_slot_and_offset(
                            result.sb_cb_slot,
                            result.sb_cb_offset,
                            result.handle,
                        );
                        gts_ctx.add_memory_target_cb(
                            ty,
                            base_offset,
                            const_offset,
                            target_cb,
                            result,
                        );
                    }
                }
                cur = next_default;
            } else {
                cur = next_default;
            }
        }
    }

    Ok(())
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

#[inline]
const fn is_small_int(storage_kind: StorageKind) -> bool {
    matches!(
        storage_kind,
        StorageKind::GlobalMemoryS8
            | StorageKind::GlobalMemoryS16
            | StorageKind::GlobalMemoryU8
            | StorageKind::GlobalMemoryU16
    )
}

#[allow(clippy::too_many_arguments)]
fn replace_global_memory_with_storage(
    arena: &mut IrArena,
    gts_ctx: &mut GtsContext<'_>,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    target_language: TargetLanguage,
    block: BlockId,
    node: NodeId,
) -> XlateResult<Option<NodeId>> {
    let Some((inst, storage_kind, global_address, vec_count, vec_word, vec_group)) =
        arena.op(node).and_then(|op| {
            Some((
                op.inst,
                op.storage_kind,
                op.get_source(0)?,
                op.global_vector_count,
                op.global_vector_word,
                op.global_vector_group,
            ))
        })
    else {
        return Ok(None);
    };

    let result = find_unique_base_address_cb(arena, gts_ctx, block, global_address, true);

    if result.found() {
        let mut offset = result.offset;
        let storage_unaligned = gpu_accessor.query_has_unaligned_storage_buffer();

        if storage_unaligned {
            let base_address = arena.cbuf(result.sb_cb_slot, result.sb_cb_offset);
            let base_address_masked = arena.local();
            let host_offset = arena.local();

            let alignment = gpu_accessor.query_host_storage_buffer_offset_alignment();
            let c_mask = arena.const_i32(alignment.wrapping_neg());

            let mask_op = arena.alloc_op(
                Instruction::BITWISE_AND,
                base_address_masked,
                &[base_address, c_mask],
            );
            let sub_op = arena.alloc_op(
                Instruction::SUBTRACT,
                host_offset,
                &[global_address, base_address_masked],
            );
            arena.insert_before(node, mask_op);
            arena.insert_before(node, sub_op);

            offset = host_offset;
        } else if result.const_offset != 0 {
            let new_offset = arena.local();
            let c_off = arena.const_i32(result.const_offset);
            let add_op = arena.alloc_op(Instruction::ADD, new_offset, &[offset, c_off]);
            arena.insert_before(node, add_op);
            offset = new_offset;
        }

        if can_use_inline_storage_op(inst, storage_kind, target_language) {
            return Ok(generate_inline_storage_op(
                arena,
                resource_manager,
                gpu_accessor,
                node,
                offset,
                result,
            ));
        }

        let Some(function_id) = try_generate_single_target_storage_op(
            arena,
            gts_ctx,
            resource_manager,
            gpu_accessor,
            target_language,
            node,
            result,
        )?
        else {
            return Ok(None);
        };

        Ok(Some(generate_call_storage_op(
            arena,
            node,
            Some(offset),
            function_id,
        )))
    } else {
        let Some((function_id, raw)) = try_generate_multi_target_storage_op(
            arena,
            gts_ctx,
            resource_manager,
            gpu_accessor,
            target_language,
            block,
            node,
        )?
        else {
            return Ok(None);
        };

        if raw
            && inst == Instruction::LOAD
            && storage_kind == StorageKind::GlobalMemory
            && vec_count > 1
            && vec_word == 0
        {
            if let Some(vector_function_id) = try_get_raw_vector_function(
                arena,
                gts_ctx,
                resource_manager,
                gpu_accessor,
                node,
                vec_count,
            ) {
                return Ok(Some(generate_raw_vector_load(
                    arena,
                    resource_manager,
                    node,
                    vec_count,
                    vec_group,
                    vector_function_id,
                )));
            }
        }

        Ok(Some(generate_call_storage_op(
            arena,
            node,
            None,
            function_id,
        )))
    }
}

/// `nxnative:` (`NX-140`) Replace word 0 of a 64/128-bit raw global load with a call to the
/// vector helper and rewrite subsequent words of the same `GlobalVectorGroup` into local-memory
/// loads from `gmem_vec`.
fn generate_raw_vector_load(
    arena: &mut IrArena,
    resource_manager: &mut ResourceManager,
    node: NodeId,
    count: i32,
    group: i32,
    function_id: i32,
) -> NodeId {
    let vector_memory_id = resource_manager.get_raw_vector_memory();
    let call_result_node = generate_call_storage_op(arena, node, None, function_id);
    let mut insert_after = call_result_node;

    let mut cur = arena.next_node(call_result_node);
    while cur.is_some() {
        let next = arena.next_node(cur);

        let Some(follower_info) = arena.op(cur).map(|op| {
            (
                op.inst,
                op.storage_kind,
                op.global_vector_count,
                op.global_vector_group,
                op.global_vector_word,
                op.dest(),
            )
        }) else {
            cur = next;
            continue;
        };

        let (f_inst, f_kind, f_count, f_group, f_word, f_dest) = follower_info;

        if f_inst == Instruction::LOAD
            && f_kind == StorageKind::GlobalMemory
            && f_count == count
            && f_group == group
            && f_word > 0
        {
            let word = arena.local();
            let c_mem = arena.const_i32(vector_memory_id);
            let c_idx = arena.const_i32(f_word - 1);
            let load = arena.alloc_storage_op(
                Instruction::LOAD,
                StorageKind::LocalMemory,
                word,
                &[c_mem, c_idx],
            );
            arena.insert_after(insert_after, load);
            insert_after = load;

            // Replace follower with a plain `Copy` (StorageKind::None) so the outer pass does
            // not re-treat it as a global memory access.
            arena.set_single_dest(cur, OperandId::NONE);
            let plain_copy = arena.alloc_op(Instruction::COPY, f_dest, &[word]);
            arena.insert_before(cur, plain_copy);
            utils::delete_node(arena, cur);

            if f_word == count - 1 {
                break;
            }

            cur = next;
            continue;
        }

        if f_count != 0
            || f_kind != StorageKind::None
            || f_inst == Instruction::CALL
            || f_inst == Instruction::BARRIER
            || f_inst == Instruction::MEMORY_BARRIER
            || f_inst.is_atomic()
        {
            break;
        }

        cur = next;
    }

    call_result_node
}

fn try_get_raw_vector_function(
    arena: &mut IrArena,
    gts_ctx: &mut GtsContext<'_>,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    node: NodeId,
    count: i32,
) -> Option<i32> {
    if let Some(&id) = gts_ctx.raw_vector_functions.get(&count) {
        return Some(id);
    }
    try_generate_raw_storage_op(arena, gts_ctx, resource_manager, gpu_accessor, node, count)
}

#[inline]
fn can_use_inline_storage_op(
    inst: Instruction,
    storage_kind: StorageKind,
    target_language: TargetLanguage,
) -> bool {
    if storage_kind != StorageKind::GlobalMemory {
        return false;
    }
    (inst != Instruction::ATOMIC_MAX_S32 && inst != Instruction::ATOMIC_MIN_S32)
        || target_language == TargetLanguage::Spirv
}

fn generate_inline_storage_op(
    arena: &mut IrArena,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    node: NodeId,
    offset: OperandId,
    result: SearchResult,
) -> Option<NodeId> {
    let (inst, dest, orig_sources) = arena
        .op(node)
        .map(|op| (op.inst, op.dest(), op.sources.clone()))?;

    let is_store = inst == Instruction::STORE || inst.is_atomic();
    let binding = resource_manager.try_get_storage_buffer_binding(
        gpu_accessor,
        result.sb_cb_slot,
        result.sb_cb_offset,
        is_store,
    )?;

    let word_offset = arena.local();
    let c2 = arena.const_i32(2);
    let c_bind = arena.const_i32(binding);
    let c0 = arena.const_i32(0);

    let sources: Vec<OperandId> = if inst == Instruction::ATOMIC_COMPARE_AND_SWAP {
        let len = orig_sources.len();
        if len < 2 {
            return None;
        }
        vec![
            c_bind,
            c0,
            word_offset,
            orig_sources[len - 2],
            orig_sources[len - 1],
        ]
    } else if is_store {
        let last = *orig_sources.last()?;
        vec![c_bind, c0, word_offset, last]
    } else {
        vec![c_bind, c0, word_offset]
    };

    let shift_op = arena.alloc_op(Instruction::SHIFT_RIGHT_U32, word_offset, &[offset, c2]);
    arena.set_single_dest(node, OperandId::NONE);
    let storage_op = arena.alloc_storage_op(inst, StorageKind::StorageBuffer, dest, &sources);

    arena.insert_before(node, shift_op);
    arena.insert_before(node, storage_op);
    utils::delete_node(arena, node);

    Some(storage_op)
}

fn generate_call_storage_op(
    arena: &mut IrArena,
    node: NodeId,
    offset: Option<OperandId>,
    function_id: i32,
) -> NodeId {
    let (orig_sources, returns_value) = match arena.op(node) {
        Some(op) => (op.sources.clone(), op.dest().is_some()),
        None => return node,
    };

    let fn_const = arena.const_i32(function_id);
    let mut sources = Vec::with_capacity(orig_sources.len() + 1);
    sources.push(fn_const);

    if let Some(off) = offset {
        sources.push(off);
        for &src in orig_sources.iter().skip(2) {
            sources.push(src);
        }
    } else {
        sources.extend_from_slice(&orig_sources);
    }

    let return_value = if returns_value {
        arena.local()
    } else {
        OperandId::NONE
    };
    let call_op = arena.alloc_op(Instruction::CALL, return_value, &sources);
    arena.insert_before(node, call_op);

    if returns_value {
        // Keep `node`'s StorageKind intact (Copy.GlobalMemory(Call)) for BindlessElimination::is_loaded.
        arena.turn_into_copy(node, return_value);
        node
    } else {
        utils::delete_node(arena, node);
        call_op
    }
}

#[allow(clippy::too_many_arguments)]
fn try_generate_single_target_storage_op(
    arena: &mut IrArena,
    gts_ctx: &mut GtsContext<'_>,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    target_language: TargetLanguage,
    node: NodeId,
    result: SearchResult,
) -> XlateResult<Option<i32>> {
    let Some((inst, storage_kind)) = arena.op(node).map(|o| (o.inst, o.storage_kind)) else {
        return Ok(None);
    };

    let target_cbs = vec![pack_cb_slot_and_offset(
        result.sb_cb_slot,
        result.sb_cb_offset,
        result.handle,
    )];

    if let Some(id) = gts_ctx.try_get_function_id(inst, storage_kind, false, &target_cbs) {
        return Ok(Some(id));
    }

    let in_args = if inst == Instruction::ATOMIC_COMPARE_AND_SWAP {
        3
    } else if inst == Instruction::STORE || inst.is_atomic() {
        2
    } else {
        1
    };

    let (ops, returns_value) = {
        let mut ctx = EmitterContext::new_standalone(arena);
        let offset = ctx.argument(0);
        let (compare, value) = if in_args == 3 {
            (Some(ctx.argument(1)), Some(ctx.argument(2)))
        } else if in_args == 2 {
            (None, Some(ctx.argument(1)))
        } else {
            (None, None)
        };

        let Some(result_value) = try_generate_storage_op(
            resource_manager,
            gpu_accessor,
            target_language,
            &mut ctx,
            inst,
            storage_kind,
            offset,
            compare,
            value,
            result,
        )?
        else {
            return Ok(None);
        };

        let returns = result_value.is_some();
        if let Some(rv) = result_value {
            ctx.return_value(rv);
        } else {
            ctx.return_void();
        }
        (ctx.into_operations(), returns)
    };

    let function_name = get_function_name(inst, storage_kind, false, &target_cbs);
    let cfg = ControlFlowGraph::create(arena, &ops);
    let function = IrFunction::new(cfg.blocks, function_name, returns_value, in_args, 0);
    let id = gts_ctx.add_function(arena, inst, storage_kind, false, target_cbs, function);
    Ok(Some(id))
}

#[allow(clippy::too_many_arguments)]
fn try_generate_multi_target_storage_op(
    arena: &mut IrArena,
    gts_ctx: &mut GtsContext<'_>,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    target_language: TargetLanguage,
    block: BlockId,
    node: NodeId,
) -> XlateResult<Option<(i32, bool)>> {
    let Some((inst, storage_kind, orig_global_address, returns_value)) = arena
        .op(node)
        .and_then(|o| Some((o.inst, o.storage_kind, o.get_source(0)?, o.dest().is_some())))
    else {
        return Ok(None);
    };

    let mut phis: VecDeque<NodeId> = VecDeque::new();
    let mut visited: BTreeSet<NodeId> = BTreeSet::new();
    let mut target_cbs: Vec<u32> = Vec::new();
    let mut untraced = false; // nxnative (NX-141)

    let mut global_address = orig_global_address;
    if let Some((s1, s2)) = arena
        .operand(global_address)
        .and_then(|o| arena.op(o.asg_op))
        .and_then(|op| {
            if op.inst == Instruction::ADD && op.sources.len() >= 2 {
                Some((op.sources[0], op.sources[1]))
            } else {
                None
            }
        })
    {
        let t1 = arena.operand(s1).map(|o| o.ty);
        let t2 = arena.operand(s2).map(|o| o.ty);
        if t1 == Some(OperandType::Constant) && t2 == Some(OperandType::LocalVariable) {
            global_address = s2;
        } else if t1 == Some(OperandType::LocalVariable) && t2 == Some(OperandType::Constant) {
            global_address = s1;
        }
    }

    let ga_asg = arena
        .operand(global_address)
        .map_or(NodeId::NONE, |o| o.asg_op);
    if arena.phi(ga_asg).is_some() && visited.insert(ga_asg) {
        phis.push_back(ga_asg);
    } else {
        let result = find_unique_base_address_cb(arena, gts_ctx, block, orig_global_address, false);
        if result.found() {
            target_cbs.push(pack_cb_slot_and_offset(
                result.sb_cb_slot,
                result.sb_cb_offset,
                result.handle,
            ));
        }
    }

    while let Some(phi_id) = phis.pop_front() {
        let phi_sources: Vec<(BlockId, OperandId)> = arena
            .phi(phi_id)
            .map(|p| p.sources.iter().map(|s| (s.block, s.operand)).collect())
            .unwrap_or_default();

        for (phi_block, phi_source) in phi_sources {
            let result = find_unique_base_address_cb(arena, gts_ctx, phi_block, phi_source, false);
            if result.found() {
                let target_cb =
                    pack_cb_slot_and_offset(result.sb_cb_slot, result.sb_cb_offset, result.handle);
                if !target_cbs.contains(&target_cb) {
                    target_cbs.push(target_cb);
                }
            } else {
                let src_asg = arena.operand(phi_source).map_or(NodeId::NONE, |o| o.asg_op);
                if arena.phi(src_asg).is_some() {
                    if visited.insert(src_asg) {
                        phis.push_back(src_asg);
                    }
                } else {
                    untraced = true;
                }
            }
        }
    }

    target_cbs.sort_unstable();

    // nxnative (NX-142, NX-148): partly-traced global address falls back to the pool table.
    let mut raw_fallback: Option<i32> = None;
    if untraced && !target_cbs.is_empty() {
        let fb = gts_ctx
            .try_get_function_id(inst, storage_kind, true, &[])
            .or_else(|| {
                try_generate_raw_storage_op(arena, gts_ctx, resource_manager, gpu_accessor, node, 1)
            });
        if let Some(fb_id) = fb {
            gpu_accessor.log(&format!(
                "Global memory operation \"{}\" traced to a storage buffer on some paths only: the others go through the memory pool table.",
                inst_csharp_name(inst)
            ));
            target_cbs.push(RAW_FALLBACK_TAG);
            raw_fallback = Some(fb_id);
        }
    }

    if target_cbs.is_empty() {
        gpu_accessor.log(&format!(
            "Global memory operation \"{}\" traced to no storage buffer: it goes through the memory pool table.",
            inst_csharp_name(inst)
        ));
    }

    let raw = target_cbs.is_empty();

    if let Some(id) = gts_ctx.try_get_function_id(inst, storage_kind, true, &target_cbs) {
        return Ok(Some((id, raw)));
    }

    if target_cbs.is_empty() {
        return Ok(try_generate_raw_storage_op(
            arena,
            gts_ctx,
            resource_manager,
            gpu_accessor,
            node,
            1,
        )
        .map(|id| (id, true)));
    }

    let in_args = if inst == Instruction::ATOMIC_COMPARE_AND_SWAP {
        4
    } else if inst == Instruction::STORE || inst.is_atomic() {
        3
    } else {
        2
    };

    let alignment = gpu_accessor.query_host_storage_buffer_offset_alignment();

    let ops = {
        let mut ctx = EmitterContext::new_standalone(arena);
        let global_addr_low = ctx.argument(0);
        let global_addr_high = ctx.argument(1);

        for &target_cb in &target_cbs {
            if target_cb == RAW_FALLBACK_TAG {
                continue;
            }

            let (sb_cb_slot, sb_cb_offset) = unpack_cb_slot_and_offset(target_cb);
            let handle = is_handle_target(target_cb);

            let mut base_addr_low = ctx.cbuf(sb_cb_slot, sb_cb_offset);
            let mut base_addr_high = ctx.cbuf(sb_cb_slot, sb_cb_offset + 1);
            let mut size = ctx.cbuf(sb_cb_slot, sb_cb_offset + 2);

            if handle {
                // nxnative (NX-143): decode bindless constant-buffer handle:
                // address = (handle & (2^45 - 1)) << 4, size = (handle >> 45) << 4.
                let handle_low = base_addr_low;
                let c4_a = ctx.const_i32(4);
                base_addr_low = ctx.shift_left(handle_low, c4_a);

                let c4_b = ctx.const_i32(4);
                let hi_shl = ctx.shift_left(base_addr_high, c4_b);
                let c28 = ctx.const_i32(28);
                let lo_shr = ctx.shift_right_u32(handle_low, c28);
                let hi_or = ctx.bitwise_or(hi_shl, lo_shr);
                let c_mask = ctx.const_i32(0x1ffff);
                base_addr_high = ctx.bitwise_and(hi_or, c_mask);

                let raw_hi = ctx.cbuf(sb_cb_slot, sb_cb_offset + 1);
                let c13 = ctx.const_i32(13);
                let sz_shr = ctx.shift_right_u32(raw_hi, c13);
                let c4_c = ctx.const_i32(4);
                size = ctx.shift_left(sz_shr, c4_c);
            }

            let offset = ctx.isubtract(global_addr_low, base_addr_low);
            let borrow = ctx.icompare_less_unsigned(global_addr_low, base_addr_low);
            let in_range_low = ctx.icompare_less_unsigned(offset, size);
            let addr_high_borrowed = ctx.iadd(global_addr_high, borrow);
            let in_range_high = ctx.icompare_equal(addr_high_borrowed, base_addr_high);
            let in_range = ctx.bitwise_and(in_range_low, in_range_high);

            let lbl_skip = ctx.label();
            ctx.branch_if_false(lbl_skip, in_range);

            let (compare, value) = if in_args == 4 {
                (Some(ctx.argument(2)), Some(ctx.argument(3)))
            } else if in_args == 3 {
                (None, Some(ctx.argument(2)))
            } else {
                (None, None)
            };

            let result = SearchResult::without_offset(sb_cb_slot, sb_cb_offset, handle);
            let c_neg_align = ctx.const_i32(alignment.wrapping_neg());
            let base_addr_masked = ctx.bitwise_and(base_addr_low, c_neg_align);
            let host_offset = ctx.isubtract(global_addr_low, base_addr_masked);

            let Some(result_value) = try_generate_storage_op(
                resource_manager,
                gpu_accessor,
                target_language,
                &mut ctx,
                inst,
                storage_kind,
                host_offset,
                compare,
                value,
                result,
            )?
            else {
                return Ok(None);
            };

            if let Some(rv) = result_value {
                ctx.return_value(rv);
            } else {
                ctx.return_void();
            }

            ctx.mark_label(lbl_skip);
        }

        if let Some(fb_id) = raw_fallback {
            let mut args = Vec::with_capacity(in_args as usize);
            for i in 0..in_args {
                args.push(ctx.argument(i));
            }
            let raw_res = ctx.call(fb_id, returns_value, &args);
            if returns_value {
                ctx.return_value(raw_res);
            } else {
                ctx.return_void();
            }
        } else if returns_value {
            let zero = ctx.const_i32(0);
            ctx.return_value(zero);
        } else {
            ctx.return_void();
        }

        ctx.into_operations()
    };

    let function_name = get_function_name(inst, storage_kind, true, &target_cbs);
    let cfg = ControlFlowGraph::create(arena, &ops);
    let function = IrFunction::new(cfg.blocks, function_name, returns_value, in_args, 0);
    let id = gts_ctx.add_function(arena, inst, storage_kind, true, target_cbs, function);
    Ok(Some((id, false)))
}

/// `nxnative:` (`NX-144`, `NX-145`, `NX-147`) Generate a physical-pointer memory pool table helper
/// (last-entry cache → 2 MiB chunk hint → branchless binary search → write log bitmap → physical
/// load/store/atomic or vector load).
fn try_generate_raw_storage_op(
    arena: &mut IrArena,
    gts_ctx: &mut GtsContext<'_>,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    node: NodeId,
    vector_count: i32,
) -> Option<i32> {
    let (inst, storage_kind, returns_value) = arena
        .op(node)
        .map(|o| (o.inst, o.storage_kind, o.dest().is_some()))?;

    let is_small = is_small_int(storage_kind);
    if is_small && inst.is_atomic() {
        gpu_accessor.log(&format!(
            "Global memory operation \"{}\" on a small integer traced to no storage buffer: not implemented.",
            inst_csharp_name(inst)
        ));
        return None;
    }

    let map_binding =
        resource_manager.try_get_storage_buffer_binding(gpu_accessor, GMEM_MAP_SLOT, 0, false)?;

    let writes = inst == Instruction::STORE || inst.is_atomic();
    let log_binding = if writes {
        resource_manager.try_get_storage_buffer_binding(
            gpu_accessor,
            GMEM_MAP_SLOT,
            GMEM_LOG_CB_OFFSET,
            true,
        )?
    } else {
        0
    };

    resource_manager.properties.uses_physical_pointers = true;

    let in_args = if inst == Instruction::ATOMIC_COMPARE_AND_SWAP {
        4
    } else if inst == Instruction::STORE || inst.is_atomic() {
        3
    } else {
        2
    };

    let last_binding = resource_manager.add_raw_last_entry_memory();
    let vec_mem_id = if vector_count > 1 {
        resource_manager.get_raw_vector_memory()
    } else {
        -1
    };

    let ops = {
        let mut ctx = EmitterContext::new_standalone(arena);
        let addr_low = ctx.argument(0);
        let addr_high = ctx.argument(1);

        let map_word = |ctx: &mut EmitterContext<'_>, entry: OperandId, word: i32| -> OperandId {
            let cw = ctx.const_i32(word);
            let idx = ctx.iadd(entry, cw);
            let c0 = ctx.const_i32(0);
            ctx.load_binding_2(StorageKind::StorageBuffer, map_binding, c0, idx)
        };

        let at_or_below =
            |ctx: &mut EmitterContext<'_>, high: OperandId, low: OperandId| -> OperandId {
                let hi_lt = ctx.icompare_less_unsigned(high, addr_high);
                let hi_eq = ctx.icompare_equal(high, addr_high);
                let lo_le = ctx.icompare_less_or_equal_unsigned(low, addr_low);
                let eq_and_le = ctx.bitwise_and(hi_eq, lo_le);
                ctx.bitwise_or(hi_lt, eq_and_le)
            };

        let below = |ctx: &mut EmitterContext<'_>, high: OperandId, low: OperandId| -> OperandId {
            let hi_lt = ctx.icompare_less_unsigned(addr_high, high);
            let hi_eq = ctx.icompare_equal(addr_high, high);
            let lo_lt = ctx.icompare_less_unsigned(addr_low, low);
            let eq_and_lt = ctx.bitwise_and(hi_eq, lo_lt);
            ctx.bitwise_or(hi_lt, eq_and_lt)
        };

        let selected = ctx.local();
        let lbl_found = ctx.label();
        let lbl_chosen = ctx.label();

        // Fast path 1: last-chosen pool entry cache.
        let last = ctx.load_binding(StorageKind::LocalMemory, last_binding);
        let c_words = ctx.const_i32(GMEM_MAP_ENTRY_WORDS);
        let last_entry = ctx.imultiply(last, c_words);
        let w1 = map_word(&mut ctx, last_entry, 1);
        let w0 = map_word(&mut ctx, last_entry, 0);
        let ge_start = at_or_below(&mut ctx, w1, w0);
        let w3 = map_word(&mut ctx, last_entry, 3);
        let w2 = map_word(&mut ctx, last_entry, 2);
        let lt_end = below(&mut ctx, w3, w2);
        let last_holds = ctx.bitwise_and(ge_start, lt_end);
        ctx.copy(selected, last);
        ctx.branch_if_true(lbl_chosen, last_holds);

        // Fast path 2: 2 MiB chunk hint table.
        let c_hi_sh = ctx.const_i32(32 - GMEM_HINT_SHIFT);
        let c_lo_sh = ctx.const_i32(GMEM_HINT_SHIFT);
        let chunk_hi = ctx.shift_left(addr_high, c_hi_sh);
        let chunk_lo = ctx.shift_right_u32(addr_low, c_lo_sh);
        let chunk = ctx.bitwise_or(chunk_hi, chunk_lo);
        let index_mask = ctx.const_i32((1 << GMEM_MAP_LOG2) - 1);
        let chunk_masked = ctx.bitwise_and(chunk, index_mask);
        let c_words2 = ctx.const_i32(GMEM_MAP_ENTRY_WORDS);
        let hint_entry = ctx.imultiply(chunk_masked, c_words2);
        let hint = map_word(&mut ctx, hint_entry, 6);
        let hint_index = ctx.bitwise_and(hint, index_mask);
        let c0 = ctx.const_i32(0);
        let hint_nz = ctx.icompare_not_equal(hint_index, c0);
        let c_log2 = ctx.const_i32(GMEM_MAP_LOG2);
        let hint_tag = ctx.shift_right_u32(hint, c_log2);
        let hint_tag_eq = ctx.icompare_equal(hint_tag, chunk);
        let hint_match = ctx.bitwise_and(hint_nz, hint_tag_eq);
        let c_hi_lim = ctx.const_i32(1 << (GMEM_HINT_SHIFT - GMEM_MAP_LOG2));
        let hi_in_range = ctx.icompare_less_unsigned(addr_high, c_hi_lim);
        let hint_fits = ctx.bitwise_and(hint_match, hi_in_range);
        ctx.copy(selected, hint_index);
        ctx.branch_if_true(lbl_found, hint_fits);

        // Branchless binary search over 1 << GMEM_MAP_LOG2 sorted entries.
        let mut index = ctx.const_i32(0);
        let mut step = 1 << (GMEM_MAP_LOG2 - 1);
        while step != 0 {
            let c_step = ctx.const_i32(step);
            let candidate = ctx.iadd(index, c_step);
            let c_ew = ctx.const_i32(GMEM_MAP_ENTRY_WORDS);
            let entry = ctx.imultiply(candidate, c_ew);
            let e1 = map_word(&mut ctx, entry, 1);
            let e0 = map_word(&mut ctx, entry, 0);
            let cond = at_or_below(&mut ctx, e1, e0);
            index = ctx.conditional_select(cond, candidate, index);
            step >>= 1;
        }

        ctx.copy(selected, index);
        ctx.mark_label(lbl_found);
        ctx.store_binding(StorageKind::LocalMemory, last_binding, selected);
        let c_ew_f = ctx.const_i32(GMEM_MAP_ENTRY_WORDS);
        let found = ctx.imultiply(selected, c_ew_f);
        let lbl_skip = ctx.label();
        let f3 = map_word(&mut ctx, found, 3);
        let f2 = map_word(&mut ctx, found, 2);
        let in_pool = below(&mut ctx, f3, f2);
        ctx.branch_if_false(lbl_skip, in_pool);

        // Pool entry confirmed.
        ctx.mark_label(lbl_chosen);
        let c_ew_c = ctx.const_i32(GMEM_MAP_ENTRY_WORDS);
        let found = ctx.imultiply(selected, c_ew_c);

        if writes {
            // Write log bitmap: load-test before atomic OR (NX-145).
            let c5 = ctx.const_i32(5);
            let word = ctx.shift_right_u32(selected, c5);
            let c1 = ctx.const_i32(1);
            let c31 = ctx.const_i32(31);
            let bit_idx = ctx.bitwise_and(selected, c31);
            let bit = ctx.shift_left(c1, bit_idx);
            let lbl_logged = ctx.label();

            let c0_log = ctx.const_i32(0);
            let cur_log = ctx.load_binding_2(StorageKind::StorageBuffer, log_binding, c0_log, word);
            let tested = ctx.bitwise_and(cur_log, bit);
            let c0_cmp = ctx.const_i32(0);
            let is_set = ctx.icompare_not_equal(tested, c0_cmp);
            ctx.branch_if_true(lbl_logged, is_set);
            let c0_or = ctx.const_i32(0);
            let _ = ctx.atomic_or(StorageKind::StorageBuffer, log_binding, c0_or, word, bit);
            ctx.mark_label(lbl_logged);
        }

        // Compute 64-bit host pointer = guest_addr + pool delta.
        let word_low = if is_small {
            let c_align = ctx.const_i32(!3);
            ctx.bitwise_and(addr_low, c_align)
        } else {
            addr_low
        };
        let delta_lo = map_word(&mut ctx, found, 4);
        let host_low = ctx.iadd(word_low, delta_lo);
        let wrapped = ctx.icompare_less_unsigned(host_low, word_low);
        let c1_car = ctx.const_i32(1);
        let c0_car = ctx.const_i32(0);
        let carry = ctx.conditional_select(wrapped, c1_car, c0_car);
        let delta_hi = map_word(&mut ctx, found, 5);
        let hi_sum = ctx.iadd(addr_high, delta_hi);
        let host_high = ctx.iadd(hi_sum, carry);

        let result_value = if inst == Instruction::LOAD && vector_count > 1 {
            let dest = ctx.local();
            let c_cnt = ctx.const_i32(vector_count);
            let c_vmem = ctx.const_i32(vec_mem_id);
            Some(ctx.add_storage(
                Instruction::LOAD,
                StorageKind::GlobalMemoryVector,
                dest,
                &[host_low, host_high, c_cnt, c_vmem],
            ))
        } else if inst == Instruction::LOAD {
            let mut val = ctx.load_raw(StorageKind::GlobalMemory, host_low, host_high);
            if is_small {
                let bit_offset = get_bit_offset(&mut ctx, addr_low);
                val = match storage_kind {
                    StorageKind::GlobalMemoryS8 => {
                        let shr = ctx.shift_right_s32(val, bit_offset);
                        let c0 = ctx.const_i32(0);
                        let c8 = ctx.const_i32(8);
                        ctx.bitfield_extract_s32(shr, c0, c8)
                    }
                    StorageKind::GlobalMemoryS16 => {
                        let shr = ctx.shift_right_s32(val, bit_offset);
                        let c0 = ctx.const_i32(0);
                        let c16 = ctx.const_i32(16);
                        ctx.bitfield_extract_s32(shr, c0, c16)
                    }
                    StorageKind::GlobalMemoryU8 => {
                        let shr = ctx.shift_right_u32(val, bit_offset);
                        let cmask = ctx.const_i32(i32::from(u8::MAX));
                        ctx.bitwise_and(shr, cmask)
                    }
                    _ => {
                        let shr = ctx.shift_right_u32(val, bit_offset);
                        let cmask = ctx.const_i32(i32::from(u16::MAX));
                        ctx.bitwise_and(shr, cmask)
                    }
                };
            }
            Some(val)
        } else if inst == Instruction::STORE {
            let value = ctx.argument(2);
            if is_small {
                let bit_size = if matches!(
                    storage_kind,
                    StorageKind::GlobalMemoryS8 | StorageKind::GlobalMemoryU8
                ) {
                    8
                } else {
                    16
                };
                let bit_offset = get_bit_offset(&mut ctx, addr_low);
                let lbl_loop = ctx.label();
                ctx.mark_label(lbl_loop);

                let old_val = ctx.load_raw(StorageKind::GlobalMemory, host_low, host_high);
                let c_bits = ctx.const_i32(bit_size);
                let new_val = ctx.bitfield_insert(old_val, value, bit_offset, c_bits);
                let cas_res = ctx.atomic_compare_and_swap_raw(
                    StorageKind::GlobalMemory,
                    host_low,
                    host_high,
                    old_val,
                    new_val,
                );
                let failed = ctx.icompare_not_equal(cas_res, old_val);
                ctx.branch_if_true(lbl_loop, failed);
            } else {
                ctx.store_raw(StorageKind::GlobalMemory, host_low, host_high, value);
            }
            None
        } else if inst == Instruction::ATOMIC_COMPARE_AND_SWAP {
            let cmp = ctx.argument(2);
            let val = ctx.argument(3);
            Some(ctx.atomic_compare_and_swap_raw(
                StorageKind::GlobalMemory,
                host_low,
                host_high,
                cmp,
                val,
            ))
        } else {
            let val = ctx.argument(2);
            let dest = ctx.local();
            Some(ctx.add_storage(
                inst,
                StorageKind::GlobalMemory,
                dest,
                &[host_low, host_high, val],
            ))
        };

        if let Some(rv) = result_value {
            ctx.return_value(rv);
        } else {
            ctx.return_void();
        }

        ctx.mark_label(lbl_skip);
        if returns_value {
            for k in 0..(vector_count - 1) {
                let ck = ctx.const_i32(k);
                let cz = ctx.const_i32(0);
                ctx.store_binding_1(StorageKind::LocalMemory, vec_mem_id, ck, cz);
            }
            let zero = ctx.const_i32(0);
            ctx.return_value(zero);
        } else {
            ctx.return_void();
        }

        ctx.into_operations()
    };

    let suffix = if vector_count > 1 {
        format!("RawV{vector_count}")
    } else {
        "Raw".to_owned()
    };
    let function_name = format!(
        "{}{suffix}",
        get_function_name(inst, storage_kind, true, &[])
    );
    let cfg = ControlFlowGraph::create(arena, &ops);
    let function = IrFunction::new(cfg.blocks, function_name, returns_value, in_args, 0);

    let id = if vector_count > 1 {
        gts_ctx.add_raw_vector_function(arena, vector_count, function)
    } else {
        gts_ctx.add_function(arena, inst, storage_kind, true, Vec::new(), function)
    };
    Some(id)
}

#[inline]
fn pack_cb_slot_and_offset(cb_slot: i32, cb_offset: i32, handle: bool) -> u32 {
    let slot_part = ((cb_slot | if handle { HANDLE_BIT } else { 0 }) as u16) as u32;
    let off_part = ((cb_offset as u16) as u32) << 16;
    slot_part | off_part
}

#[inline]
const fn unpack_cb_slot_and_offset(packed: u32) -> (i32, i32) {
    let slot = ((packed as u16) as i32) & (HANDLE_BIT - 1);
    let offset = ((packed >> 16) as u16) as i32;
    (slot, offset)
}

#[inline]
const fn is_handle_target(packed: u32) -> bool {
    (packed & (HANDLE_BIT as u32)) != 0
}

fn get_function_name(
    inst: Instruction,
    storage_kind: StorageKind,
    is_multi_target: bool,
    target_cbs: &[u32],
) -> String {
    let mut name = String::from(inst_csharp_name(inst));
    match storage_kind {
        StorageKind::GlobalMemoryS8 => name.push_str("S8"),
        StorageKind::GlobalMemoryS16 => name.push_str("S16"),
        StorageKind::GlobalMemoryU8 => name.push_str("U8"),
        StorageKind::GlobalMemoryU16 => name.push_str("U16"),
        _ => {}
    }
    if is_multi_target {
        name.push_str("Multi");
    }
    for &target_cb in target_cbs {
        if target_cb == RAW_FALLBACK_TAG {
            name.push_str("_raw");
            continue;
        }
        let (slot, offset) = unpack_cb_slot_and_offset(target_cb);
        let suffix = if is_handle_target(target_cb) { "h" } else { "" };
        name.push_str(&format!("_c{slot}o{offset}{suffix}"));
    }
    name
}

fn inst_csharp_name(inst: Instruction) -> &'static str {
    match inst.base() {
        Instruction::LOAD => "Load",
        Instruction::STORE => "Store",
        Instruction::ATOMIC_ADD => "AtomicAdd",
        Instruction::ATOMIC_AND => "AtomicAnd",
        Instruction::ATOMIC_COMPARE_AND_SWAP => "AtomicCompareAndSwap",
        Instruction::ATOMIC_MAX_S32 => "AtomicMaxS32",
        Instruction::ATOMIC_MAX_U32 => "AtomicMaxU32",
        Instruction::ATOMIC_MIN_S32 => "AtomicMinS32",
        Instruction::ATOMIC_MIN_U32 => "AtomicMinU32",
        Instruction::ATOMIC_OR => "AtomicOr",
        Instruction::ATOMIC_SWAP => "AtomicSwap",
        Instruction::ATOMIC_XOR => "AtomicXor",
        _ => "Unknown",
    }
}

#[allow(clippy::too_many_arguments)]
fn try_generate_storage_op(
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    target_language: TargetLanguage,
    ctx: &mut EmitterContext<'_>,
    inst: Instruction,
    storage_kind: StorageKind,
    offset: OperandId,
    compare: Option<OperandId>,
    value: Option<OperandId>,
    result: SearchResult,
) -> XlateResult<Option<Option<OperandId>>> {
    let is_store = inst.is_atomic() || inst == Instruction::STORE;
    let Some(binding) = resource_manager.try_get_storage_buffer_binding(
        gpu_accessor,
        result.sb_cb_slot,
        result.sb_cb_offset,
        is_store,
    ) else {
        return Ok(None);
    };

    let c2 = ctx.const_i32(2);
    let word_offset = ctx.shift_right_u32(offset, c2);

    if inst.is_atomic() {
        if is_small_int(storage_kind) {
            return Err(XlateError::UnsupportedOpcode(
                "global atomic on small integer is not implemented".to_owned(),
            ));
        }

        let val = value.unwrap_or(OperandId::NONE);
        let c0 = ctx.const_i32(0);
        let res = match inst {
            Instruction::ATOMIC_ADD => {
                ctx.atomic_add(StorageKind::StorageBuffer, binding, c0, word_offset, val)
            }
            Instruction::ATOMIC_AND => {
                ctx.atomic_and(StorageKind::StorageBuffer, binding, c0, word_offset, val)
            }
            Instruction::ATOMIC_COMPARE_AND_SWAP => ctx.atomic_compare_and_swap(
                StorageKind::StorageBuffer,
                binding,
                c0,
                word_offset,
                compare.unwrap_or(OperandId::NONE),
                val,
            ),
            Instruction::ATOMIC_MAX_S32 => {
                if target_language == TargetLanguage::Spirv {
                    ctx.atomic_max_s32(StorageKind::StorageBuffer, binding, c0, word_offset, val)
                } else {
                    generate_atomic_cas_loop(ctx, word_offset, binding, |ctx, mem_val| {
                        ctx.imaximum_s32(mem_val, val)
                    })
                }
            }
            Instruction::ATOMIC_MAX_U32 => {
                ctx.atomic_max_u32(StorageKind::StorageBuffer, binding, c0, word_offset, val)
            }
            Instruction::ATOMIC_MIN_S32 => {
                if target_language == TargetLanguage::Spirv {
                    ctx.atomic_min_s32(StorageKind::StorageBuffer, binding, c0, word_offset, val)
                } else {
                    generate_atomic_cas_loop(ctx, word_offset, binding, |ctx, mem_val| {
                        ctx.iminimum_s32(mem_val, val)
                    })
                }
            }
            Instruction::ATOMIC_MIN_U32 => {
                ctx.atomic_min_u32(StorageKind::StorageBuffer, binding, c0, word_offset, val)
            }
            Instruction::ATOMIC_OR => {
                ctx.atomic_or(StorageKind::StorageBuffer, binding, c0, word_offset, val)
            }
            Instruction::ATOMIC_SWAP => {
                ctx.atomic_swap(StorageKind::StorageBuffer, binding, c0, word_offset, val)
            }
            Instruction::ATOMIC_XOR => {
                ctx.atomic_xor(StorageKind::StorageBuffer, binding, c0, word_offset, val)
            }
            _ => return Ok(Some(None)),
        };
        Ok(Some(Some(res)))
    } else if inst == Instruction::STORE {
        let val = value.unwrap_or(OperandId::NONE);
        let bit_size = match storage_kind {
            StorageKind::GlobalMemoryS8 | StorageKind::GlobalMemoryU8 => 8,
            StorageKind::GlobalMemoryS16 | StorageKind::GlobalMemoryU16 => 16,
            _ => 32,
        };
        if bit_size < 32 {
            let bit_offset = get_bit_offset(ctx, offset);
            let _ = generate_atomic_cas_loop(ctx, word_offset, binding, |ctx, mem_val| {
                let c_bits = ctx.const_i32(bit_size);
                ctx.bitfield_insert(mem_val, val, bit_offset, c_bits)
            });
        } else {
            let c0 = ctx.const_i32(0);
            ctx.store_binding_2(StorageKind::StorageBuffer, binding, c0, word_offset, val);
        }
        Ok(Some(None))
    } else {
        let c0 = ctx.const_i32(0);
        let mut loaded = ctx.load_binding_2(StorageKind::StorageBuffer, binding, c0, word_offset);
        if is_small_int(storage_kind) {
            let bit_offset = get_bit_offset(ctx, offset);
            loaded = match storage_kind {
                StorageKind::GlobalMemoryS8 => {
                    let shr = ctx.shift_right_s32(loaded, bit_offset);
                    let cz = ctx.const_i32(0);
                    let c8 = ctx.const_i32(8);
                    ctx.bitfield_extract_s32(shr, cz, c8)
                }
                StorageKind::GlobalMemoryS16 => {
                    let shr = ctx.shift_right_s32(loaded, bit_offset);
                    let cz = ctx.const_i32(0);
                    let c16 = ctx.const_i32(16);
                    ctx.bitfield_extract_s32(shr, cz, c16)
                }
                StorageKind::GlobalMemoryU8 => {
                    let shr = ctx.shift_right_u32(loaded, bit_offset);
                    let cm = ctx.const_i32(i32::from(u8::MAX));
                    ctx.bitwise_and(shr, cm)
                }
                _ => {
                    let shr = ctx.shift_right_u32(loaded, bit_offset);
                    let cm = ctx.const_i32(i32::from(u16::MAX));
                    ctx.bitwise_and(shr, cm)
                }
            };
        }
        Ok(Some(Some(loaded)))
    }
}

fn generate_atomic_cas_loop<F>(
    ctx: &mut EmitterContext<'_>,
    word_offset: OperandId,
    binding: i32,
    mut op_callback: F,
) -> OperandId
where
    F: FnMut(&mut EmitterContext<'_>, OperandId) -> OperandId,
{
    let lbl_loop_head = ctx.label();
    ctx.mark_label(lbl_loop_head);

    let c0_load = ctx.const_i32(0);
    let old_value = ctx.load_binding_2(StorageKind::StorageBuffer, binding, c0_load, word_offset);
    let new_value = op_callback(ctx, old_value);

    let c0_cas = ctx.const_i32(0);
    let cas_result = ctx.atomic_compare_and_swap(
        StorageKind::StorageBuffer,
        binding,
        c0_cas,
        word_offset,
        old_value,
        new_value,
    );
    let cas_fail = ctx.icompare_not_equal(cas_result, old_value);
    ctx.branch_if_true(lbl_loop_head, cas_fail);

    old_value
}

fn find_unique_base_address_cb(
    arena: &mut IrArena,
    gts_ctx: &GtsContext<'_>,
    block: BlockId,
    raw_global_address: OperandId,
    needs_offset: bool,
) -> SearchResult {
    let global_address = utils::find_last_operation(arena, raw_global_address, block, true);

    if let Some(handle_cb) = try_unwrap_handle(arena, gts_ctx, global_address, block) {
        let zero = arena.const_i32(0);
        return get_base_address_cb_with_offset(arena, handle_cb, zero, 0, true);
    }

    if arena
        .operand(global_address)
        .is_some_and(|o| o.ty == OperandType::ConstantBuffer)
    {
        let zero = arena.const_i32(0);
        return get_base_address_cb_with_offset(arena, global_address, zero, 0, false);
    }

    let mut op_node = arena
        .operand(global_address)
        .map_or(NodeId::NONE, |o| o.asg_op);
    if !arena
        .op(op_node)
        .is_some_and(|op| op.inst == Instruction::ADD && op.sources.len() >= 2)
    {
        return find_base_address_cb_from_memory(arena, gts_ctx, op_node, 0, needs_offset);
    }

    let (mut src1, mut src2) = match arena.op(op_node) {
        Some(op) => (op.sources[0], op.sources[1]),
        None => return SearchResult::NOT_FOUND,
    };

    let mut const_offset = 0i32;

    let t1 = arena.operand(src1).map(|o| o.ty);
    let t2 = arena.operand(src2).map(|o| o.ty);
    if (t1 == Some(OperandType::LocalVariable) && t2 == Some(OperandType::Constant))
        || (t2 == Some(OperandType::LocalVariable) && t1 == Some(OperandType::Constant))
    {
        let (base_addr, offset) = if t1 == Some(OperandType::LocalVariable) {
            (utils::find_last_operation(arena, src1, block, true), src2)
        } else {
            (utils::find_last_operation(arena, src2, block, true), src1)
        };

        let result =
            if let Some(base_handle_cb) = try_unwrap_handle(arena, gts_ctx, base_addr, block) {
                get_base_address_cb_with_offset(arena, base_handle_cb, offset, 0, true)
            } else {
                get_base_address_cb_with_offset(arena, base_addr, offset, 0, false)
            };
        if result.found() {
            return result;
        }

        const_offset = arena.operand(offset).map_or(0, |o| o.value);
        op_node = arena.operand(base_addr).map_or(NodeId::NONE, |o| o.asg_op);
        if !arena
            .op(op_node)
            .is_some_and(|op| op.inst == Instruction::ADD && op.sources.len() >= 2)
        {
            return find_base_address_cb_from_memory(
                arena,
                gts_ctx,
                op_node,
                const_offset,
                needs_offset,
            );
        }

        match arena.op(op_node) {
            Some(op) => {
                src1 = op.sources[0];
                src2 = op.sources[1];
            }
            None => return SearchResult::NOT_FOUND,
        }
    }

    // nxnative (NX-150): a source that is a bindless CB handle address (`handle << 4`) unwraps
    // only when used as the base; as the offset it stays the shifted value (EA SPORTS FC 27).
    let last_src1 = utils::find_last_operation(arena, src1, block, true);
    let last_src2 = utils::find_last_operation(arena, src2, block, true);
    let handle_cb1 = try_unwrap_handle(arena, gts_ctx, last_src1, block);
    let handle_cb2 = try_unwrap_handle(arena, gts_ctx, last_src2, block);
    let handle1 = handle_cb1.is_some();
    let handle2 = handle_cb2.is_some();
    let base1 = handle_cb1.unwrap_or(src1);
    let base2 = handle_cb2.unwrap_or(src2);

    let b1_cb = arena
        .operand(base1)
        .filter(|o| o.ty == OperandType::ConstantBuffer)
        .map(|o| o.cbuf_slot());
    let b2_cb = arena
        .operand(base2)
        .filter(|o| o.ty == OperandType::ConstantBuffer)
        .map(|o| o.cbuf_slot());

    if let (Some(s1), Some(s2)) = (b1_cb, b2_cb) {
        if is_address_cb(gts_ctx, s1) && !is_address_cb(gts_ctx, s2) {
            return get_base_address_cb_with_offset(arena, base1, src2, const_offset, handle1);
        }
    }

    if b1_cb.is_none()
        || (b1_cb.is_some() && b2_cb.is_some())
        || b2_cb.is_some_and(|s2| is_address_cb(gts_ctx, s2))
    {
        return get_base_address_cb_with_offset(arena, base2, src1, const_offset, handle2);
    }

    get_base_address_cb_with_offset(arena, base1, src2, const_offset, handle1)
}

/// `nxnative:` (`NX-151`) Unwrap an Ampere bindless constant buffer address (`cbuf << 4`) when
/// both `Ampere` and `HostAddressBanks` are active.
fn try_unwrap_handle(
    arena: &IrArena,
    gts_ctx: &GtsContext<'_>,
    value: OperandId,
    block: BlockId,
) -> Option<OperandId> {
    if !gts_ctx.ampere || !gts_ctx.host_address_banks {
        return None;
    }
    let asg = arena.operand(value)?.asg_op;
    let shift = arena.op(asg)?;
    if shift.inst != Instruction::SHIFT_LEFT
        || shift.sources.len() < 2
        || !arena
            .operand(shift.sources[1])
            .is_some_and(|o| o.ty == OperandType::Constant && o.value == 4)
    {
        return None;
    }
    let source = utils::find_last_operation(arena, shift.sources[0], block, true);
    arena
        .operand(source)
        .filter(|o| o.ty == OperandType::ConstantBuffer)
        .map(|_| source)
}

fn find_base_address_cb_from_memory(
    arena: &IrArena,
    gts_ctx: &GtsContext<'_>,
    op_node: NodeId,
    const_offset: i32,
    needs_offset: bool,
) -> SearchResult {
    if let Some((ty, bo, co)) = try_get_memory_offsets(arena, op_node) {
        if let Some(result) = gts_ctx.try_get_memory_target_cb(ty, bo, co) {
            if result.offset.is_some() || !needs_offset {
                if const_offset != 0 {
                    return SearchResult::with_offset(
                        result.sb_cb_slot,
                        result.sb_cb_offset,
                        result.offset,
                        result.const_offset.wrapping_add(const_offset),
                        result.handle,
                    );
                }
                return result;
            }
        }
    }
    SearchResult::NOT_FOUND
}

fn get_base_address_cb_with_offset(
    arena: &IrArena,
    base_address: OperandId,
    offset: OperandId,
    const_offset: i32,
    handle: bool,
) -> SearchResult {
    let Some(op) = arena.operand(base_address) else {
        return SearchResult::NOT_FOUND;
    };
    if op.ty == OperandType::ConstantBuffer {
        let sb_cb_slot = op.cbuf_slot();
        let sb_cb_offset = op.cbuf_offset();
        // 64-bit base address must be aligned to an even 32-bit word offset.
        if (sb_cb_offset & 1) == 0 {
            return SearchResult::with_offset(
                sb_cb_slot,
                sb_cb_offset,
                offset,
                const_offset,
                handle,
            );
        }
    }
    SearchResult::NOT_FOUND
}

fn try_get_memory_offsets(arena: &IrArena, node: NodeId) -> Option<(LsMemoryType, OperandId, i32)> {
    let op = arena.op(node)?;
    if !matches!(op.inst, Instruction::LOAD | Instruction::STORE) {
        return None;
    }
    match op.storage_kind {
        StorageKind::SharedMemory => {
            let (base_offset, const_offset) = try_get_shared_memory_offsets(arena, node)?;
            Some((LsMemoryType::Shared, base_offset, const_offset))
        }
        StorageKind::LocalMemory => {
            let const_offset = try_get_local_memory_offset(arena, node)?;
            Some((LsMemoryType::Local, OperandId::NONE, const_offset))
        }
        _ => None,
    }
}

fn try_get_shared_memory_offsets(arena: &IrArena, node: NodeId) -> Option<(OperandId, i32)> {
    let op = arena.op(node)?;
    let src1 = op.get_source(1)?;
    let shr_op = arena.operand(src1).and_then(|o| arena.op(o.asg_op))?;
    if shr_op.inst != Instruction::SHIFT_RIGHT_U32
        || shr_op.sources.len() < 2
        || !arena
            .operand(shr_op.sources[1])
            .is_some_and(|o| o.ty == OperandType::Constant && o.value == 2)
    {
        return None;
    }

    let mut base_offset = shr_op.sources[0];
    let mut const_offset = 0i32;

    if let Some(add_op) = arena.operand(base_offset).and_then(|o| arena.op(o.asg_op)) {
        if add_op.inst == Instruction::ADD && add_op.sources.len() >= 2 {
            let a0 = add_op.sources[0];
            let a1 = add_op.sources[1];
            let t0 = arena.operand(a0).map(|o| o.ty);
            let t1 = arena.operand(a1).map(|o| o.ty);
            if t0 == Some(OperandType::Constant) && t1 == Some(OperandType::LocalVariable) {
                const_offset = arena.operand(a0).map_or(0, |o| o.value);
                base_offset = a1;
            } else if t0 == Some(OperandType::LocalVariable) && t1 == Some(OperandType::Constant) {
                base_offset = a0;
                const_offset = arena.operand(a1).map_or(0, |o| o.value);
            }
        }
    }

    if arena
        .operand(base_offset)
        .is_some_and(|o| o.ty == OperandType::LocalVariable)
    {
        Some((base_offset, const_offset))
    } else {
        None
    }
}

fn try_get_local_memory_offset(arena: &IrArena, node: NodeId) -> Option<i32> {
    let op = arena.op(node)?;
    let offset = op.get_source(1)?;
    arena
        .operand(offset)
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value)
}
