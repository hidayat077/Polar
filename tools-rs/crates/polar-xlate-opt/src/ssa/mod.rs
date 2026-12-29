// SPDX-License-Identifier: MIT
//! SSA construction pipeline: control-flow graph, dominance analysis,
//! inter-procedural register liveness, and SSA register renaming / phi placement.

pub mod cfg;
pub mod dominance;
pub mod register_usage;
pub mod rename;

pub use cfg::ControlFlowGraph;
pub use dominance::{find_dominance_frontiers, find_dominators};
pub use polar_xlate_ir::{AttributeUsage, IoUsage};
pub use register_usage::{fixup_calls, run_pass as run_register_usage, FunctionRegisterUsage};
pub use rename::rename as rename_ssa;

#[cfg(test)]
mod tests {
    use super::*;
    use polar_xlate_ir::{
        BlockId, Instruction, IrArena, IrNodeKind, OperandId, OperandType, Register, RegisterType,
    };

    #[test]
    fn cfg_create_prunes_unreachable_and_computes_post_order() {
        let mut arena = IrArena::new();
        let lbl_then = arena.label();
        let lbl_dead = arena.label();
        let lbl_join = arena.label();

        let p0 = arena.register(Register::new(0, RegisterType::Predicate));
        let r0 = arena.register(Register::new(0, RegisterType::Gpr));
        let c1 = arena.const_i32(1);
        let c2 = arena.const_i32(2);
        let c99 = arena.const_i32(99);

        // Entry (B0): BranchIfTrue lbl_then, p0
        let op_br = arena.alloc_op(Instruction::BRANCH_IF_TRUE, lbl_then, &[p0]);
        // Else (B1): r0 = 1; Branch lbl_join
        let op_else_copy = arena.alloc_op(Instruction::COPY, r0, &[c1]);
        let op_else_br = arena.alloc_op(Instruction::BRANCH, lbl_join, &[]);
        // Dead block (unreachable!): MarkLabel lbl_dead; r0 = 99; Branch lbl_join
        let op_dead_lbl = arena.alloc_op(Instruction::MARK_LABEL, lbl_dead, &[]);
        let op_dead_copy = arena.alloc_op(Instruction::COPY, r0, &[c99]);
        let op_dead_br = arena.alloc_op(Instruction::BRANCH, lbl_join, &[]);
        // Then (B2): MarkLabel lbl_then; r0 = 2
        let op_then_lbl = arena.alloc_op(Instruction::MARK_LABEL, lbl_then, &[]);
        let op_then_copy = arena.alloc_op(Instruction::COPY, r0, &[c2]);
        // Join (B3): MarkLabel lbl_join; Return
        let op_join_lbl = arena.alloc_op(Instruction::MARK_LABEL, lbl_join, &[]);
        let op_ret = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[]);

        let cfg = ControlFlowGraph::create(
            &mut arena,
            &[
                op_br,
                op_else_copy,
                op_else_br,
                op_dead_lbl,
                op_dead_copy,
                op_dead_br,
                op_then_lbl,
                op_then_copy,
                op_join_lbl,
                op_ret,
            ],
        );

        // Dead block must be removed; 4 blocks remain: B0 (entry), B1 (else), B2 (then), B3 (join).
        assert_eq!(cfg.blocks.len(), 4);
        assert_eq!(cfg.post_order_blocks.len(), 4);
        // Entry block is always last in post-order.
        assert_eq!(cfg.post_order_blocks[3], cfg.blocks[0]);
        // Join block has exactly 2 predecessors (else and then; dead block edge removed).
        let join_blk = arena.block(cfg.blocks[3]).unwrap_or_else(|| unreachable!());
        assert_eq!(join_blk.predecessors.len(), 2);

        find_dominators(&mut arena, &cfg);
        find_dominance_frontiers(&mut arena, &cfg.blocks);

        let b0 = cfg.blocks[0];
        let b1 = cfg.blocks[1];
        let b2 = cfg.blocks[2];
        let b3 = cfg.blocks[3];

        assert_eq!(arena.block(b0).map(|b| b.immediate_dominator), Some(b0));
        assert_eq!(arena.block(b1).map(|b| b.immediate_dominator), Some(b0));
        assert_eq!(arena.block(b2).map(|b| b.immediate_dominator), Some(b0));
        assert_eq!(arena.block(b3).map(|b| b.immediate_dominator), Some(b0));

        assert!(arena
            .block(b0)
            .is_some_and(|b| b.dominance_frontiers.is_empty()));
        assert!(arena.block(b1).is_some_and(
            |b| b.dominance_frontiers.len() == 1 && b.dominance_frontiers.contains(&b3)
        ));
        assert!(arena.block(b2).is_some_and(
            |b| b.dominance_frontiers.len() == 1 && b.dominance_frontiers.contains(&b3)
        ));
        assert!(arena
            .block(b3)
            .is_some_and(|b| b.dominance_frontiers.is_empty()));
    }

    #[test]
    fn dominance_on_nested_loop_with_early_break() {
        // B0 (entry) -> B1 (outer header)
        // B1 -> B2 (inner header, next) or B4 (exit, branch)
        // B2 -> B3 (inner tail, next) or B4 (early break, branch)
        // B3 -> B1 (outer back-edge, next) or B2 (inner back-edge, branch)
        // B4 (exit)
        let mut arena = IrArena::new();
        let b0 = arena.alloc_block(0);
        let b1 = arena.alloc_block(1);
        let b2 = arena.alloc_block(2);
        let b3 = arena.alloc_block(3);
        let b4 = arena.alloc_block(4);

        arena.set_block_next(b0, b1);
        arena.set_block_next(b1, b2);
        arena.set_block_branch(b1, b4);
        arena.set_block_next(b2, b3);
        arena.set_block_branch(b2, b4);
        arena.set_block_next(b3, b1);
        arena.set_block_branch(b3, b2);

        let cfg = ControlFlowGraph::new(&arena, vec![b0, b1, b2, b3, b4]);
        find_dominators(&mut arena, &cfg);
        find_dominance_frontiers(&mut arena, &cfg.blocks);

        assert_eq!(arena.block(b0).map(|b| b.immediate_dominator), Some(b0));
        assert_eq!(arena.block(b1).map(|b| b.immediate_dominator), Some(b0));
        assert_eq!(arena.block(b2).map(|b| b.immediate_dominator), Some(b1));
        assert_eq!(arena.block(b3).map(|b| b.immediate_dominator), Some(b2));
        assert_eq!(arena.block(b4).map(|b| b.immediate_dominator), Some(b1));

        // B1's frontier: B1 (via outer back-edge from B3).
        assert!(arena
            .block(b1)
            .is_some_and(|b| b.dominance_frontiers.contains(&b1)));
        // B2's frontier: B1, B2, B4.
        let df2 = &arena
            .block(b2)
            .unwrap_or_else(|| unreachable!())
            .dominance_frontiers;
        assert!(df2.contains(&b1) && df2.contains(&b2) && df2.contains(&b4));
        // B3's frontier: B1 and B2.
        let df3 = &arena
            .block(b3)
            .unwrap_or_else(|| unreachable!())
            .dominance_frontiers;
        assert!(df3.contains(&b1) && df3.contains(&b2) && df3.len() == 2);
    }

    #[test]
    fn register_usage_liveness_and_call_fixup() {
        let mut arena = IrArena::new();
        let lbl_arm = arena.label();
        let lbl_end = arena.label();

        let p0 = arena.register(Register::new(0, RegisterType::Predicate));
        let r0 = arena.register(Register::new(0, RegisterType::Gpr));
        let r1 = arena.register(Register::new(1, RegisterType::Gpr));
        let r2 = arena.register(Register::new(2, RegisterType::Gpr));
        let ur3 = arena.register(Register::new(3, RegisterType::Uniform));
        let c10 = arena.const_i32(10);
        let c20 = arena.const_i32(20);

        // Callee CFG (diamond):
        //   Entry: BranchIfTrue lbl_arm, P0   (P0 is live-in)
        //   Else:  R1 = Add(R0, 10); R2 = 10; UR3 = 10; Branch lbl_end
        //   Arm:   R1 = Add(R0, 20); UR3 = 20
        //   End:   Return
        let ops = [
            arena.alloc_op(Instruction::BRANCH_IF_TRUE, lbl_arm, &[p0]),
            arena.alloc_op(Instruction::ADD, r1, &[r0, c10]),
            arena.alloc_op(Instruction::COPY, r2, &[c10]),
            arena.alloc_op(Instruction::COPY, ur3, &[c10]),
            arena.alloc_op(Instruction::BRANCH, lbl_end, &[]),
            arena.alloc_op(Instruction::MARK_LABEL, lbl_arm, &[]),
            arena.alloc_op(Instruction::ADD, r1, &[r0, c20]),
            arena.alloc_op(Instruction::COPY, ur3, &[c20]),
            arena.alloc_op(Instruction::MARK_LABEL, lbl_end, &[]),
            arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[]),
        ];

        let callee_cfg = ControlFlowGraph::create(&mut arena, &ops);
        let fru = run_register_usage(&mut arena, &callee_cfg);

        assert_eq!(
            fru.in_arguments,
            vec![
                Register::new(0, RegisterType::Gpr),
                Register::new(2, RegisterType::Gpr),
                Register::new(0, RegisterType::Predicate),
                Register::new(3, RegisterType::Uniform),
            ]
        );
        assert_eq!(
            fru.out_arguments,
            vec![
                Register::new(1, RegisterType::Gpr),
                Register::new(2, RegisterType::Gpr),
                Register::new(3, RegisterType::Uniform),
            ]
        );

        // Verify entry block received 4 Copy(Reg, Arg(0..4)) loads at front.
        let entry_nodes = arena.block_nodes(callee_cfg.blocks[0]);
        assert_eq!(entry_nodes.len(), 5);
        for (i, &nid) in entry_nodes.iter().take(4).enumerate() {
            let op = arena.op(nid).unwrap_or_else(|| unreachable!());
            assert_eq!(op.inst, Instruction::COPY);
            let src = arena
                .operand(op.sources[0])
                .unwrap_or_else(|| unreachable!());
            assert_eq!(src.ty, OperandType::Argument);
            assert_eq!(src.value, i as i32);
        }

        // Verify return block received 3 Copy(Arg(4..7), Reg) stores immediately before Return.
        let ret_blk = *callee_cfg.blocks.last().unwrap_or_else(|| unreachable!());
        let ret_nodes = arena.block_nodes(ret_blk);
        assert_eq!(ret_nodes.len(), 4);
        for (i, &nid) in ret_nodes.iter().take(3).enumerate() {
            let op = arena.op(nid).unwrap_or_else(|| unreachable!());
            assert_eq!(op.inst, Instruction::COPY);
            let dst = arena.operand(op.dest()).unwrap_or_else(|| unreachable!());
            assert_eq!(dst.ty, OperandType::Argument);
            assert_eq!(dst.value, (4 + i) as i32);
        }
        assert_eq!(
            arena.op(ret_nodes[3]).map(|o| o.inst),
            Some(Instruction::RETURN)
        );

        // Verify fixup_calls attaches in_arguments to sources and [NONE, out_arguments] to dests.
        let caller_blk = arena.alloc_block(0);
        let func_id_const = arena.const_i32(0);
        let call_node = arena.alloc_op(Instruction::CALL, OperandId::NONE, &[func_id_const]);
        arena.push_back(caller_blk, call_node);

        fixup_calls(&mut arena, &[caller_blk], &[fru]);

        let call_op = arena.op(call_node).unwrap_or_else(|| unreachable!());
        assert_eq!(call_op.sources.len(), 1 + 4);
        assert_eq!(call_op.dests.len(), 1 + 3);
        assert!(call_op.dests[0].is_none());
        assert_eq!(
            arena.operand(call_op.dests[1]).and_then(|o| o.register()),
            Some(Register::new(1, RegisterType::Gpr))
        );
    }

    #[test]
    fn ssa_rename_materializes_loop_and_diamond_phis_with_shadow_and_undef() {
        // Loop CFG:
        //   B0 (entry): R0 = 0; S2 = 7
        //   B1 (header): P0 = CompareLess(R0, 10); BranchIfFalse lbl_exit, P0
        //   B2 (body): R0 = Add(R0, 1); S2 = Add(S2, R5); Branch lbl_header   (R5 is undef!)
        //   B3 (exit): R1 = Add(R0, S2); Return
        let mut arena = IrArena::new();
        let lbl_header = arena.label();
        let lbl_exit = arena.label();

        let r0 = arena.register(Register::new(0, RegisterType::Gpr));
        let r1 = arena.register(Register::new(1, RegisterType::Gpr));
        let r5 = arena.register(Register::new(5, RegisterType::Gpr));
        let s2 = arena.register(Register::new(2, RegisterType::Shadow));
        let p0 = arena.register(Register::new(0, RegisterType::Predicate));
        let c0 = arena.const_i32(0);
        let c1 = arena.const_i32(1);
        let c7 = arena.const_i32(7);
        let c10 = arena.const_i32(10);

        let ops = [
            arena.alloc_op(Instruction::COPY, r0, &[c0]),
            arena.alloc_op(Instruction::COPY, s2, &[c7]),
            arena.alloc_op(Instruction::MARK_LABEL, lbl_header, &[]),
            arena.alloc_op(Instruction::COMPARE_LESS, p0, &[r0, c10]),
            arena.alloc_op(Instruction::BRANCH_IF_FALSE, lbl_exit, &[p0]),
            arena.alloc_op(Instruction::ADD, r0, &[r0, c1]),
            arena.alloc_op(Instruction::ADD, s2, &[s2, r5]),
            arena.alloc_op(Instruction::BRANCH, lbl_header, &[]),
            arena.alloc_op(Instruction::MARK_LABEL, lbl_exit, &[]),
            arena.alloc_op(Instruction::ADD, r1, &[r0, s2]),
            arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[]),
        ];

        let cfg = ControlFlowGraph::create(&mut arena, &ops);
        find_dominators(&mut arena, &cfg);
        find_dominance_frontiers(&mut arena, &cfg.blocks);
        rename_ssa(&mut arena, &cfg.blocks);

        // Zero Register operands may remain in any operation or phi across all blocks.
        for &blk_id in &cfg.blocks {
            for node_id in arena.block_nodes(blk_id) {
                match &arena
                    .node_slot(node_id)
                    .unwrap_or_else(|| unreachable!())
                    .kind
                {
                    IrNodeKind::Operation(op) => {
                        for &d in &op.dests {
                            if let Some(operand) = arena.operand(d) {
                                assert_ne!(operand.ty, OperandType::Register);
                            }
                        }
                        for &s in &op.sources {
                            if let Some(operand) = arena.operand(s) {
                                assert_ne!(operand.ty, OperandType::Register);
                            }
                        }
                    }
                    IrNodeKind::Phi(phi) => {
                        for src in &phi.sources {
                            if let Some(operand) = arena.operand(src.operand) {
                                assert_ne!(operand.ty, OperandType::Register);
                            }
                        }
                    }
                }
            }
        }

        // Loop header (B1) must have exactly 2 materialized phis (for R0 and S2) at the front,
        // each with 2 incoming edges (from entry B0 and body B2).
        let b0: BlockId = cfg.blocks[0];
        let b1: BlockId = cfg.blocks[1];
        let b2: BlockId = cfg.blocks[2];
        let b3: BlockId = cfg.blocks[3];

        let header_nodes = arena.block_nodes(b1);
        let phi_nodes: Vec<_> = header_nodes
            .iter()
            .filter_map(|&nid| arena.phi(nid))
            .collect();
        assert_eq!(phi_nodes.len(), 2);
        // Both phis must sit before the CompareLess operation.
        assert!(arena.phi(header_nodes[0]).is_some());
        assert!(arena.phi(header_nodes[1]).is_some());
        assert!(arena.op(header_nodes[2]).is_some());

        for phi in &phi_nodes {
            assert_eq!(phi.sources.len(), 2);
            let pred_blocks: Vec<BlockId> = phi.sources.iter().map(|s| s.block).collect();
            assert!(pred_blocks.contains(&b0) && pred_blocks.contains(&b2));
        }

        // Uninitialized R5 read in body (B2) must resolve to OperandType::Undefined.
        let body_nodes = arena.block_nodes(b2);
        let s2_add = arena.op(body_nodes[1]).unwrap_or_else(|| unreachable!());
        assert_eq!(
            arena.operand(s2_add.sources[1]).map(|o| o.ty),
            Some(OperandType::Undefined)
        );

        // Exit block (B3) reads the header phi destinations for R0 and S2 directly (no extra phis).
        let exit_nodes = arena.block_nodes(b3);
        assert!(arena.phi(exit_nodes[0]).is_none());
        let exit_add = arena.op(exit_nodes[0]).unwrap_or_else(|| unreachable!());
        assert_eq!(exit_add.sources[0], phi_nodes[0].dest);
        assert_eq!(exit_add.sources[1], phi_nodes[1].dest);
    }
}
