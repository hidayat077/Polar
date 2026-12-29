// SPDX-License-Identifier: MIT
//! Interprocedural warp-synchronous shared-memory fence insertion pass (`SharedMemoryFence.cs`).
//!
//! `nxnative:` (`NX-183`): Ampere warp-synchronous compute/task/mesh shaders omit explicit
//! barriers between a lane's shared-memory store and another lane's load. This forward dataflow
//! pass inserts a `dmsh_tg_fence` call (`HelperFunctionName::SharedFence`) immediately before
//! every shared-memory load, atomic, `MatrixLoad`, or reading callee that can be reached from a
//! shared-memory store with no ordering barrier/fence in between.

use std::collections::{BTreeMap, BTreeSet};

use polar_xlate_ir::{
    BlockId, FeatureFlags, FuncId, Instruction, IrArena, NodeId, OperandId, ShaderStage,
    StorageKind,
};

use crate::helpers::{HelperFunctionManager, HelperFunctionName, SHARED_FENCE_NAME};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Summary {
    entry_read: bool,
    from_clean: bool,
    from_pending: bool,
}

const TRANSPARENT: Summary = Summary {
    entry_read: false,
    from_clean: false,
    from_pending: true,
};

const UNKNOWN: Summary = Summary {
    entry_read: true,
    from_clean: true,
    from_pending: true,
};

/// Run the interprocedural shared-memory fence insertion pass across the first `own_count`
/// translated functions (`SharedMemoryFence.RunPass`).
///
/// Matches the exact signature of [`crate::translator::SharedMemoryFenceHook`].
pub fn run_pass(
    arena: &mut IrArena,
    own_count: usize,
    hfm: &mut HelperFunctionManager,
    stage: ShaderStage,
    used_features: FeatureFlags,
) {
    if stage != ShaderStage::Compute || !used_features.contains(FeatureFlags::SHARED_MEMORY) {
        return;
    }

    let functions: Vec<FuncId> = hfm.functions().to_vec();
    let mut summaries: BTreeMap<FuncId, Summary> = BTreeMap::new();
    let mut fenced: Vec<NodeId> = Vec::new();

    for &func_id in functions.iter().take(own_count) {
        if func_id.is_none() {
            continue;
        }
        let has_blocks = arena
            .function(func_id)
            .is_some_and(|f| !f.blocks.is_empty());
        if has_blocks {
            analyse(
                arena,
                &functions,
                &mut summaries,
                func_id,
                false,
                Some(&mut fenced),
                None,
            );
        }
    }

    if fenced.is_empty() {
        return;
    }

    let Ok(fence_id) = hfm.get_or_create_function_id(arena, HelperFunctionName::SharedFence) else {
        return;
    };

    for node in fenced {
        let fn_const = arena.const_i32(fence_id as i32);
        let call = arena.alloc_indexed_op(Instruction::CALL, 0, OperandId::NONE, &[fn_const]);
        arena.insert_before(node, call);
    }
}

fn analyse(
    arena: &IrArena,
    functions: &[FuncId],
    summaries: &mut BTreeMap<FuncId, Summary>,
    func_id: FuncId,
    entry: bool,
    fenced: Option<&mut Vec<NodeId>>,
    reads: Option<&mut BTreeSet<NodeId>>,
) -> bool {
    let blocks: Vec<BlockId> = match arena.function(func_id) {
        Some(f) if !f.blocks.is_empty() => f.blocks.clone(),
        _ => return false,
    };

    let mut pending_in: BTreeMap<BlockId, bool> = BTreeMap::new();
    for &b in &blocks {
        pending_in.insert(b, false);
    }
    pending_in.insert(blocks[0], entry);

    loop {
        let mut changed = false;
        for &block in &blocks {
            let is_pending = pending_in.get(&block).copied().unwrap_or(false);
            if !transfer(arena, functions, summaries, block, is_pending, None) {
                continue;
            }
            let (next_b, branch_b) = arena
                .block(block)
                .map_or((BlockId::NONE, BlockId::NONE), |b| (b.next, b.branch));
            for succ in [next_b, branch_b] {
                if succ.is_some() {
                    if let Some(slot) = pending_in.get_mut(&succ) {
                        if !*slot {
                            *slot = true;
                            changed = true;
                        }
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    let mut exit = false;
    let mut seen: Vec<NodeId> = Vec::new();
    for &block in &blocks {
        let is_pending = pending_in.get(&block).copied().unwrap_or(false);
        let pending_out = transfer(
            arena,
            functions,
            summaries,
            block,
            is_pending,
            Some(&mut seen),
        );
        let is_exit_block = arena
            .block(block)
            .is_some_and(|b| b.next.is_none() && b.branch.is_none());
        if is_exit_block {
            exit |= pending_out;
        }
    }

    if let Some(out) = fenced {
        out.extend_from_slice(&seen);
    }
    if let Some(out_reads) = reads {
        out_reads.extend(seen);
    }

    exit
}

fn transfer(
    arena: &IrArena,
    functions: &[FuncId],
    summaries: &mut BTreeMap<FuncId, Summary>,
    block: BlockId,
    mut pending: bool,
    mut fenced: Option<&mut Vec<NodeId>>,
) -> bool {
    let mut cur = arena.block_head(block);
    while cur.is_some() {
        if let Some(op) = arena.op(cur) {
            let inst = op.inst.base();
            if is_ordering(inst) {
                pending = false;
            } else if inst == Instruction::CALL {
                let fn_id = op
                    .get_source(0)
                    .and_then(|s| arena.operand(s))
                    .map_or(-1, |o| o.value);
                let s = summarise(arena, functions, summaries, fn_id);
                if pending && s.entry_read {
                    if let Some(out) = fenced.as_deref_mut() {
                        out.push(cur);
                    }
                    pending = false;
                }
                pending = if pending {
                    s.from_pending
                } else {
                    s.from_clean
                };
            } else if inst == Instruction::MATRIX_LOAD
                || (is_shared(op.storage_kind) && (inst == Instruction::LOAD || inst.is_atomic()))
            {
                if pending {
                    if let Some(out) = fenced.as_deref_mut() {
                        out.push(cur);
                    }
                }
                pending = inst.is_atomic();
            } else if inst == Instruction::STORE && is_shared(op.storage_kind) {
                pending = true;
            }
        }
        cur = arena.next_node(cur);
    }

    pending
}

fn summarise(
    arena: &IrArena,
    functions: &[FuncId],
    summaries: &mut BTreeMap<FuncId, Summary>,
    function_id: i32,
) -> Summary {
    let callee_id = if function_id >= 0 {
        functions
            .get(function_id as usize)
            .copied()
            .unwrap_or(FuncId::NONE)
    } else {
        FuncId::NONE
    };

    if callee_id.is_none() {
        return UNKNOWN;
    }

    let Some(callee) = arena.function(callee_id) else {
        return UNKNOWN;
    };
    if callee.blocks.is_empty() {
        return TRANSPARENT;
    }

    if let Some(&known) = summaries.get(&callee_id) {
        return known;
    }

    let callee_name = callee.name.as_str();
    let s = if callee_name == SHARED_FENCE_NAME {
        Summary {
            entry_read: false,
            from_clean: false,
            from_pending: false,
        }
    } else if callee_name.starts_with("dmsh_shared_store") {
        Summary {
            entry_read: false,
            from_clean: true,
            from_pending: true,
        }
    } else if callee_name.starts_with("dmsh_hmma") {
        Summary {
            entry_read: true,
            from_clean: false,
            from_pending: false,
        }
    } else {
        // Guard call cycles with conservative UNKNOWN summary.
        summaries.insert(callee_id, UNKNOWN);

        let mut clean = BTreeSet::new();
        let mut dirty = BTreeSet::new();
        let from_clean = analyse(
            arena,
            functions,
            summaries,
            callee_id,
            false,
            None,
            Some(&mut clean),
        );
        let from_pending = analyse(
            arena,
            functions,
            summaries,
            callee_id,
            true,
            None,
            Some(&mut dirty),
        );

        Summary {
            entry_read: dirty.len() > clean.len(),
            from_clean,
            from_pending,
        }
    };

    summaries.insert(callee_id, s);
    s
}

#[inline]
const fn is_ordering(inst: Instruction) -> bool {
    matches!(
        inst,
        Instruction::BARRIER
            | Instruction::GROUP_MEMORY_BARRIER
            | Instruction::MEMORY_BARRIER
            | Instruction::SUBGROUP_BARRIER
    )
}

#[inline]
const fn is_shared(kind: StorageKind) -> bool {
    matches!(
        kind,
        StorageKind::SharedMemory | StorageKind::SharedMemory8 | StorageKind::SharedMemory16
    )
}
