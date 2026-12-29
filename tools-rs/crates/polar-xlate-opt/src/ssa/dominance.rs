// SPDX-License-Identifier: MIT
//! Immediate dominator tree and dominance frontier computation.
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Translation/Dominance.cs` (Cooper, Harvey,
//! Kennedy — "A Simple, Fast Dominance Algorithm").

use polar_xlate_ir::{BlockId, IrArena};

use crate::ssa::cfg::ControlFlowGraph;

/// Compute the immediate dominator for every reachable block in `cfg`
/// (`Dominance.FindDominators`).
pub fn find_dominators(arena: &mut IrArena, cfg: &ControlFlowGraph) {
    let Some(&entry) = cfg.blocks.first() else {
        return;
    };

    if let Some(bb) = arena.block_mut(entry) {
        bb.immediate_dominator = entry;
    }

    if cfg.post_order_blocks.len() < 2 {
        return;
    }

    let post_order_of = |arena: &IrArena, block_id: BlockId| -> usize {
        arena
            .block(block_id)
            .and_then(|b| cfg.post_order_map.get(b.index as usize).copied())
            .unwrap_or(0)
    };

    let intersect = |arena: &IrArena, mut b1: BlockId, mut b2: BlockId| -> BlockId {
        while b1 != b2 {
            while post_order_of(arena, b1) < post_order_of(arena, b2) {
                let Some(idom) = arena.block(b1).map(|b| b.immediate_dominator) else {
                    return b1;
                };
                if idom.is_none() || idom == b1 {
                    return b1;
                }
                b1 = idom;
            }

            while post_order_of(arena, b2) < post_order_of(arena, b1) {
                let Some(idom) = arena.block(b2).map(|b| b.immediate_dominator) else {
                    return b2;
                };
                if idom.is_none() || idom == b2 {
                    return b2;
                }
                b2 = idom;
            }
        }
        b1
    };

    loop {
        let mut modified = false;

        // Iterate in reverse post-order, skipping the entry block (last in post_order_blocks).
        for &block_id in cfg.post_order_blocks[..cfg.post_order_blocks.len() - 1]
            .iter()
            .rev()
        {
            let (preds, cur_idom) = match arena.block(block_id) {
                Some(b) => (b.predecessors.clone(), b.immediate_dominator),
                None => continue,
            };

            let mut new_idom = BlockId::NONE;
            for pred in preds {
                let pred_idom = arena
                    .block(pred)
                    .map_or(BlockId::NONE, |b| b.immediate_dominator);
                if pred_idom.is_some() {
                    if new_idom.is_some() {
                        new_idom = intersect(arena, pred, new_idom);
                    } else {
                        new_idom = pred;
                    }
                }
            }

            if cur_idom != new_idom {
                if let Some(bb) = arena.block_mut(block_id) {
                    bb.immediate_dominator = new_idom;
                }
                modified = true;
            }
        }

        if !modified {
            break;
        }
    }
}

/// Compute the dominance frontier set for every block in `blocks`
/// (`Dominance.FindDominanceFrontiers`).
pub fn find_dominance_frontiers(arena: &mut IrArena, blocks: &[BlockId]) {
    for &block_id in blocks {
        let (preds, block_idom) = match arena.block(block_id) {
            Some(b) if b.predecessors.len() >= 2 => (b.predecessors.clone(), b.immediate_dominator),
            _ => continue,
        };

        for pred in preds {
            let mut current = pred;
            while current.is_some() && current != block_idom {
                let next_idom = match arena.block_mut(current) {
                    Some(bb) => {
                        bb.dominance_frontiers.insert(block_id);
                        bb.immediate_dominator
                    }
                    None => break,
                };
                if next_idom == current {
                    break;
                }
                current = next_idom;
            }
        }
    }
}
