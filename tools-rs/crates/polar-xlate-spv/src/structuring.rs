// SPDX-License-Identifier: MIT
//! Straight-line control-flow structuring skeleton for WU-7.3.4.
//!
//! WU-7.7 (`polar-xlate-opt::structured`) will replace/expand this with full Ryujinx
//! `StructuredProgram.MakeStructuredProgram` + `AstOptimizer`.

use polar_xlate_ir::{Instruction, IrArena, IrNodeKind, NodeId, XlateError, XlateResult};
use polar_xlate_opt::TranslatedIr;

/// Single straight-line structured basic block.
#[derive(Debug, Clone)]
pub struct StructuredBlock {
    pub ops: Vec<NodeId>,
}

/// Single structured function ready for SPIR-V emission.
#[derive(Debug, Clone)]
pub struct StructuredFunction {
    pub name: String,
    pub blocks: Vec<StructuredBlock>,
}

/// Straight-line structured program skeleton for the WU-7.3.4 vertical slice.
#[derive(Debug, Clone)]
pub struct StructuredProgramSkeleton {
    pub functions: Vec<StructuredFunction>,
}

/// Structure a straight-line [`TranslatedIr`] program (no branches, loops, or phi nodes yet).
pub fn make_straight_line_program(
    translated: &TranslatedIr,
) -> XlateResult<StructuredProgramSkeleton> {
    let mut functions = Vec::with_capacity(translated.functions.len());

    for &func_id in &translated.functions {
        let func = translated.arena.function(func_id).ok_or_else(|| {
            XlateError::Internal("missing function in TranslatedIr arena".to_owned())
        })?;

        if func.blocks.len() > 1 {
            return Err(XlateError::UnimplementedStage(format!(
                "multi-block CFG structuring ({} blocks) requires WU-7.7",
                func.blocks.len()
            )));
        }

        let mut blocks = Vec::with_capacity(func.blocks.len());
        for &bb_id in &func.blocks {
            let nodes = translated.arena.block_nodes(bb_id);
            validate_straight_line_block(&translated.arena, &nodes)?;
            blocks.push(StructuredBlock { ops: nodes });
        }

        functions.push(StructuredFunction {
            name: func.name.clone(),
            blocks,
        });
    }

    Ok(StructuredProgramSkeleton { functions })
}

fn validate_straight_line_block(arena: &IrArena, nodes: &[NodeId]) -> XlateResult<()> {
    for &node_id in nodes {
        let Some(slot) = arena.node_slot(node_id) else {
            continue;
        };
        match &slot.kind {
            IrNodeKind::Phi(_) => {
                return Err(XlateError::UnimplementedStage(
                    "Phi node structuring requires WU-7.7".to_owned(),
                ));
            }
            IrNodeKind::Operation(op) => {
                if matches!(
                    op.inst,
                    Instruction::BRANCH
                        | Instruction::BRANCH_IF_TRUE
                        | Instruction::BRANCH_IF_FALSE
                        | Instruction::CALL
                ) {
                    return Err(XlateError::UnimplementedStage(format!(
                        "branch/call structuring ({:?}) requires WU-7.7",
                        op.inst
                    )));
                }
            }
        }
    }
    Ok(())
}
