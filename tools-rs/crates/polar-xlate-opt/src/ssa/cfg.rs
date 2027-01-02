// SPDX-License-Identifier: MIT
//! IR control-flow graph construction, unreachable block pruning, and post-order traversal.
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Translation/ControlFlowGraph.cs`.

use std::collections::{BTreeMap, BTreeSet};

use polar_xlate_ir::{BlockId, Instruction, IrArena, NodeId, OperandId};

/// Control-flow graph over arena-allocated [`polar_xlate_ir::BasicBlock`]s (`ControlFlowGraph.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlFlowGraph {
    /// All reachable blocks in layout order (`block.index == i`).
    pub blocks: Vec<BlockId>,
    /// Reachable blocks in iterative DFS post-order (`next` visited before `branch`).
    pub post_order_blocks: Vec<BlockId>,
    /// Maps `block.index as usize` -> its index in [`Self::post_order_blocks`].
    pub post_order_map: Vec<usize>,
}

impl ControlFlowGraph {
    /// Build post-order metadata over an existing slice of reachable blocks (`blocks[0]` is entry).
    pub fn new(arena: &IrArena, blocks: Vec<BlockId>) -> Self {
        let len = blocks.len();
        if len == 0 {
            return Self {
                blocks,
                post_order_blocks: Vec::new(),
                post_order_map: Vec::new(),
            };
        }

        let mut visited: BTreeSet<BlockId> = BTreeSet::new();
        let mut stack: Vec<BlockId> = Vec::with_capacity(len);
        let mut post_order_blocks: Vec<BlockId> = Vec::with_capacity(len);
        let mut post_order_map: Vec<usize> = vec![0; len];

        let entry = blocks[0];
        visited.insert(entry);
        stack.push(entry);

        while let Some(block_id) = stack.pop() {
            let (next_id, branch_id, blk_index) = match arena.block(block_id) {
                Some(b) => (b.next, b.branch, b.index as usize),
                None => continue,
            };

            if next_id.is_some() && visited.insert(next_id) {
                stack.push(block_id);
                stack.push(next_id);
            } else if branch_id.is_some() && visited.insert(branch_id) {
                stack.push(block_id);
                stack.push(branch_id);
            } else {
                if blk_index < post_order_map.len() {
                    post_order_map[blk_index] = post_order_blocks.len();
                }
                post_order_blocks.push(block_id);
            }
        }

        Self {
            blocks,
            post_order_blocks,
            post_order_map,
        }
    }

    /// Split a linear stream of IR operation nodes into basic blocks, wire fall-through
    /// and branch edges, prune unreachable blocks, and compute post-order traversal
    /// (`ControlFlowGraph.Create`).
    pub fn create(arena: &mut IrArena, operations: &[NodeId]) -> Self {
        let mut labels: BTreeMap<OperandId, BlockId> = BTreeMap::new();
        let mut blocks: Vec<BlockId> = Vec::new();
        let mut current_block: BlockId = BlockId::NONE;
        let mut needs_new_block = true;

        let next_block_fn =
            |arena: &mut IrArena, current_block: &mut BlockId, next_block: BlockId| {
                if current_block.is_some() {
                    let last_op = arena.block_tail(*current_block);
                    if !ends_with_unconditional_inst(arena, last_op) {
                        arena.set_block_next(*current_block, next_block);
                    }
                }
                *current_block = next_block;
            };

        for &op_id in operations {
            let Some((inst, dest)) = arena.op(op_id).map(|op| (op.inst, op.dest())) else {
                continue;
            };

            if inst == Instruction::MARK_LABEL {
                if let Some(&existing) = labels.get(&dest) {
                    let idx = blocks.len() as i32;
                    if let Some(bb) = arena.block_mut(existing) {
                        bb.index = idx;
                    }
                    blocks.push(existing);
                    next_block_fn(arena, &mut current_block, existing);
                } else {
                    let new_blk = arena.alloc_block(blocks.len() as i32);
                    blocks.push(new_blk);
                    next_block_fn(arena, &mut current_block, new_blk);
                    labels.insert(dest, current_block);
                }
            } else {
                if needs_new_block {
                    let new_blk = arena.alloc_block(blocks.len() as i32);
                    blocks.push(new_blk);
                    next_block_fn(arena, &mut current_block, new_blk);
                }
                arena.push_back(current_block, op_id);
            }

            needs_new_block = matches!(
                inst,
                Instruction::BRANCH | Instruction::BRANCH_IF_TRUE | Instruction::BRANCH_IF_FALSE
            );

            if needs_new_block {
                let branch_block = if let Some(&blk) = labels.get(&dest) {
                    blk
                } else {
                    let blk = arena.alloc_block(-1);
                    labels.insert(dest, blk);
                    blk
                };
                arena.set_block_branch(current_block, branch_block);
            }
        }

        // Remove unreachable blocks (never removing entry block 0).
        loop {
            let mut has_unreachable = false;
            let mut blk_index = 1usize;

            while blk_index < blocks.len() {
                let block_id = blocks[blk_index];
                let no_preds = arena
                    .block(block_id)
                    .is_some_and(|b| b.predecessors.is_empty());

                if no_preds {
                    arena.set_block_next(block_id, BlockId::NONE);
                    arena.set_block_branch(block_id, BlockId::NONE);
                    blocks.remove(blk_index);
                    has_unreachable = true;
                } else {
                    if let Some(bb) = arena.block_mut(block_id) {
                        bb.index = blk_index as i32;
                    }
                    blk_index += 1;
                }
            }

            if !has_unreachable {
                break;
            }
        }

        if let Some(&entry) = blocks.first() {
            if let Some(bb) = arena.block_mut(entry) {
                bb.index = 0;
            }
        }

        Self::new(arena, blocks)
    }
}

#[inline]
fn ends_with_unconditional_inst(arena: &IrArena, node: NodeId) -> bool {
    arena.op(node).is_some_and(|op| {
        matches!(
            op.inst,
            Instruction::BRANCH | Instruction::DISCARD | Instruction::RETURN
        )
    })
}
