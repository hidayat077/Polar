// SPDX-License-Identifier: MIT
//! SSA phi-node deconstruction into explicit copies (`StructuredIr/PhiFunctions.cs`).

use crate::arena::IrArena;
use crate::ir::Instruction;
use crate::BlockId;

/// Lower all SSA `PhiNode`s in `blocks` into `Copy` operations via a fresh temporary local
/// (`PhiFunctions.Remove`).
///
/// For each phi `dest = phi((B_0, s_0), ..., (B_k, s_k))`:
/// 1. Allocate a fresh local temporary `temp`.
/// 2. Append `temp = Copy(s_i)` to each predecessor block `B_i` before its control-flow
///    terminator (`BasicBlock.Append`).
/// 3. Insert `dest = Copy(temp)` right after the phi in its block and remove the phi node.
pub fn phi_remove(arena: &mut IrArena, blocks: &[BlockId]) {
    for &block in blocks {
        let mut node = arena.block_head(block);

        while node.is_some() {
            let next_node = arena.next_node(node);

            let Some((phi_dest, phi_sources)) = arena.phi(node).map(|phi| {
                (
                    phi.dest,
                    phi.sources
                        .iter()
                        .map(|s| (s.block, s.operand))
                        .collect::<Vec<_>>(),
                )
            }) else {
                node = next_node;
                continue;
            };

            let temp = arena.local();

            for (src_block, src_op) in phi_sources {
                let copy_op = arena.alloc_op(Instruction::COPY, temp, &[src_op]);
                arena.append_before_terminator(src_block, copy_op);
            }

            let copy_op2 = arena.alloc_op(Instruction::COPY, phi_dest, &[temp]);
            arena.insert_after(node, copy_op2);
            let after_copy = arena.next_node(copy_op2);
            arena.remove_node(node);

            node = after_copy;
        }
    }
}
