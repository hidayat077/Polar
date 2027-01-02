// SPDX-License-Identifier: MIT
//! Maxwell control-flow instruction emitters (`BRA`, `BRK`, `BRX`, `CAL`, `CONT`, `EXIT`,
//! `KIL`, `PBK`, `PCNT`, `RET`, `SSY`, `SYNC`).
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Instructions/InstEmitFlowControl.cs`.

use polar_xlate_decoders::inst_decoders::{Ccc, InstBrx, InstConditional, InstExit};
use polar_xlate_decoders::{FunctionType, SyncLocalId};
use polar_xlate_ir::{ir_consts, register_consts, OperandType, RegisterType, XlateResult};

use super::core::get_condition;
use crate::EmitterContext;

pub fn emit_bra(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let target_addr = context.curr_function().and_then(|func| {
        let blk = context.curr_block()?;
        let succ_id = *blk.successors.last()?;
        Some(func.block(succ_id).address)
    });

    if let Some(addr) = target_addr {
        emit_branch(context, addr);
    }
    Ok(())
}

pub fn emit_brk(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    emit_brk_cont_sync(context);
    Ok(())
}

pub fn emit_brx(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstBrx);
    let Some(curr_op) = context.curr_op else {
        return Ok(());
    };

    let (curr_block_addr, targets) = {
        let Some(func) = context.curr_function() else {
            return Ok(());
        };
        let Some(curr_block) = context.curr_block() else {
            return Ok(());
        };
        let start_index = usize::from(curr_block.has_next());
        if curr_block.successors.len() <= start_index {
            context.log(&format!(
                "Failed to find targets for BRX instruction at 0x{:X}.",
                curr_op.address
            ));
            return Ok(());
        }
        let targets: Vec<(u64, usize)> = curr_block.successors[start_index..]
            .iter()
            .map(|&succ_id| {
                let b = func.block(succ_id);
                (b.address, b.predecessors.len())
            })
            .collect();
        (curr_block.address, targets)
    };

    let offset = curr_op.get_absolute_address() as i32;
    let src_a = context.register_parts(op.src_a(), RegisterType::Gpr);
    let c_off = context.const_i32(offset);
    let address = context.iadd(src_a, c_off);

    let total = targets.len();
    let mut asc_targets = targets.clone();
    asc_targets.sort_by_key(|&(addr, _)| addr);

    let mut all_targets_single_pred = true;
    for (idx, &(target_addr, pred_count)) in asc_targets.iter().enumerate() {
        if idx + 1 < total && (pred_count > 1 || target_addr <= curr_block_addr) {
            all_targets_single_pred = false;
            break;
        }
    }

    if all_targets_single_pred {
        let mut current_addr: Option<u64> = None;
        let mut first_target_addr = 0u64;

        for &(next_addr, _) in &asc_targets {
            if let Some(curr_addr) = current_addr {
                if curr_addr != next_addr {
                    context.set_brx_target(curr_addr, address, curr_addr as i32, next_addr);
                }
            } else {
                first_target_addr = next_addr;
            }
            current_addr = Some(next_addr);
        }

        let first_label = context.get_label(first_target_addr);
        context.branch(first_label);
    } else {
        let mut desc_targets = targets;
        desc_targets.sort_by_key(|a| std::cmp::Reverse(a.0));

        let mut last_target_addr = u64::MAX;
        for (idx, &(target_addr, _)) in desc_targets.iter().enumerate() {
            let label = context.get_label(target_addr);
            if idx + 1 < total {
                if target_addr != last_target_addr {
                    let c_target = context.const_i32(target_addr as i32);
                    let is_target = context.icompare_equal(address, c_target);
                    context.branch_if_true(label, is_target);
                }
                last_target_addr = target_addr;
            } else {
                context.branch(label);
            }
        }
    }

    Ok(())
}

pub fn emit_cal(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let Some(curr_op) = context.curr_op else {
        return Ok(());
    };
    let target = curr_op.get_absolute_address();
    let func_info = context
        .program()
        .and_then(|prog| prog.get_function_by_address(target))
        .map(|f| (f.is_compiler_generated(), f.function_type, f.id));

    if let Some((is_compiler_generated, func_type, func_id)) = func_info {
        if is_compiler_generated {
            match func_type {
                FunctionType::BuiltInFsiBegin => {
                    context.fsi_begin();
                }
                FunctionType::BuiltInFsiEnd => {
                    context.fsi_end();
                }
                _ => {}
            }
        } else {
            context.call(func_id, false, &[]);
        }
    }
    Ok(())
}

pub fn emit_cont(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    emit_brk_cont_sync(context);
    Ok(())
}

pub fn emit_exit(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstExit);

    if context.is_non_main {
        context.log("Invalid exit on non-main function.");
        return Ok(());
    }

    if op.ccc() == Ccc::T {
        if context.prepare_for_return() {
            context.return_void();
        }
    } else {
        let cond = get_condition(context, op.ccc(), ir_consts::FALSE);
        let always_false = context
            .arena
            .operand(cond)
            .is_some_and(|opnd| opnd.ty == OperandType::Constant && opnd.value == ir_consts::FALSE);

        if !always_false {
            let lbl_skip = context.label();
            context.branch_if_false(lbl_skip, cond);

            if context.prepare_for_return() {
                context.return_void();
            }

            context.mark_label(lbl_skip);
        }
    }

    Ok(())
}

pub fn emit_kil(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    context.discard();
    Ok(())
}

pub fn emit_pbk(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    emit_pbk_pcnt_ssy(context);
    Ok(())
}

pub fn emit_pcnt(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    emit_pbk_pcnt_ssy(context);
    Ok(())
}

pub fn emit_ret(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    if context.is_non_main {
        context.return_void();
    } else {
        context.log("Invalid return on main function.");
    }
    Ok(())
}

pub fn emit_ssy(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    emit_pbk_pcnt_ssy(context);
    Ok(())
}

pub fn emit_sync(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    emit_brk_cont_sync(context);
    Ok(())
}

fn emit_pbk_pcnt_ssy(context: &mut EmitterContext<'_>) {
    let Some(curr_op) = context.curr_op else {
        return;
    };
    let push_addr = curr_op.address;

    let assignments: Vec<(SyncLocalId, i32)> = {
        let Some(func) = context.curr_function() else {
            return;
        };
        let Some(curr_block) = context.curr_block() else {
            return;
        };
        let Some(&push_id) = curr_block
            .push_opcodes
            .iter()
            .find(|&&pid| func.push_op(pid).op.address == push_addr)
        else {
            return;
        };
        let push_info = func.push_op(push_id);
        push_info
            .consumers
            .iter()
            .filter_map(|&(consumer_blk_id, sync_local)| {
                let target = func
                    .block(consumer_blk_id)
                    .sync_target_by_push_addr(push_addr)?;
                Some((sync_local, target.push_op_id))
            })
            .collect()
    };

    for (sync_local, id) in assignments {
        let local = context.get_sync_local(sync_local);
        let c_id = context.const_i32(id);
        context.copy(local, c_id);
    }
}

fn emit_brk_cont_sync(context: &mut EmitterContext<'_>) {
    let targets: Vec<(u64, Option<SyncLocalId>, i32)> = {
        let Some(func) = context.curr_function() else {
            return;
        };
        let Some(curr_block_id) = context.curr_block_id else {
            return;
        };
        let curr_block = func.block(curr_block_id);
        curr_block
            .sync_targets
            .iter()
            .map(|&(_, target)| {
                let push_info = func.push_op(target.push_op);
                let target_addr = push_info.op.get_absolute_address();
                let local = push_info.consumer_local(curr_block_id);
                (target_addr, local, target.push_op_id)
            })
            .collect()
    };

    if targets.len() == 1 {
        // Single target: lower directly as a branch for cleaner codegen.
        emit_branch(context, targets[0].0);
    } else {
        // TODO: Support CC here as well (condition).
        for (target_addr, sync_local, push_op_id) in targets {
            let Some(sync_local) = sync_local else {
                continue;
            };
            let label = context.get_label(target_addr);
            let local = context.get_sync_local(sync_local);
            let c_id = context.const_i32(push_op_id);
            let is_match = context.icompare_equal(local, c_id);
            context.branch_if_true(label, is_match);
        }
    }
}

fn emit_branch(context: &mut EmitterContext<'_>, address: u64) {
    let Some(op) = context.curr_op else {
        return;
    };
    let op_cond = InstConditional(op.raw_opcode);

    // Branching to the immediately following instruction is a no-op.
    if address == op.address.wrapping_add(8) {
        return;
    }

    let label = context.get_label(address);
    let mut pred = context.register_parts(op_cond.pred(), RegisterType::Predicate);

    if op_cond.ccc() != Ccc::T {
        let cond = get_condition(context, op_cond.ccc(), ir_consts::TRUE);

        if op_cond.pred() == register_consts::PREDICATE_TRUE_INDEX {
            pred = cond;
        } else if op_cond.pred_inv() {
            let not_pred = context.bitwise_not(pred);
            pred = context.bitwise_and(not_pred, cond);
        } else {
            pred = context.bitwise_and(pred, cond);
        }

        context.branch_if_true(label, pred);
    } else if op_cond.pred() == register_consts::PREDICATE_TRUE_INDEX {
        context.branch(label);
    } else if op_cond.pred_inv() {
        context.branch_if_false(label, pred);
    } else {
        context.branch_if_true(label, pred);
    }
}
