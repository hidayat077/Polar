// SPDX-License-Identifier: MIT
//! Maxwell warp (`FSWZADD`, `SHFL`, `VOTE`) and barrier (`BAR`, `DEPBAR`, `MEMBAR`) emitters.
//!
//! Ported 1:1 from:
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitWarp.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitBarrier.cs`

use polar_xlate_decoders::inst_decoders::{
    BarOp, InstBar, InstDepbar, InstFswzadd, InstMembar, InstShfl, InstVote, Membar, ShflMode,
    VoteMode,
};
use polar_xlate_ir::{
    ir_consts, register_consts, Instruction, IoVariable, OperandId, RegisterType, StorageKind,
    XlateResult,
};

use super::core::{get_dest, get_predicate, get_src_reg, set_fp_zn_flags};
use crate::EmitterContext;

// ============================================================================
// InstEmitWarp.cs
// ============================================================================

pub fn emit_fswzadd(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFswzadd);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let dest = get_dest(context, op.dest());

    let res = context.fp_swizzle_add(src_a, src_b, op.pn_word());
    context.copy(dest, res);
    set_fp_zn_flags(context, dest, op.write_cc(), Instruction::FP32);
    Ok(())
}

pub fn emit_shfl(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstShfl);

    let pred = context.register_parts(op.dest_pred(), RegisterType::Predicate);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = if op.b_fix_shfl() {
        context.const_i32(op.src_b_imm())
    } else {
        get_src_reg(context, op.src_b(), false)
    };
    let src_c = if op.c_fix_shfl() {
        context.const_i32(op.src_c_imm())
    } else {
        get_src_reg(context, op.src_c(), false)
    };

    let (res, valid) = match op.shfl_mode() {
        ShflMode::IDX => context.shuffle_pair(src_a, src_b, src_c),
        ShflMode::UP => context.shuffle_up_pair(src_a, src_b, src_c),
        ShflMode::DOWN => context.shuffle_down_pair(src_a, src_b, src_c),
        ShflMode::BFLY => context.shuffle_xor_pair(src_a, src_b, src_c),
        _ => (OperandId::NONE, OperandId::NONE),
    };

    if res.is_some() {
        let dest = get_dest(context, op.dest());
        context.copy(dest, res);
    }
    if valid.is_some() {
        context.copy(pred, valid);
    }
    Ok(())
}

pub fn emit_vote(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstVote);

    let pred = get_predicate(context, op.src_pred(), op.src_pred_inv());
    let res = emit_vote_op(context, op.vote_mode(), pred);

    if let Some(res) = res {
        let vp_dest = context.register_parts(op.vp_dest(), RegisterType::Predicate);
        context.copy(vp_dest, res);
    } else {
        context.log(&format!(
            "Invalid vote operation: {}.",
            op.vote_mode().raw()
        ));
    }

    if op.dest() != register_consts::REGISTER_ZERO_INDEX {
        let dest = get_dest(context, op.dest());
        let ballot = emit_ballot(context, pred);
        context.copy(dest, ballot);
    }
    Ok(())
}

fn query_host_subgroup_size(context: &EmitterContext<'_>) -> i32 {
    context
        .env()
        .map_or(32, |env| env.gpu_accessor.query_host_subgroup_size())
}

pub fn emit_vote_op(
    context: &mut EmitterContext<'_>,
    vote_mode: VoteMode,
    pred: OperandId,
) -> Option<OperandId> {
    let subgroup_size = query_host_subgroup_size(context);

    if subgroup_size <= 32 {
        return match vote_mode {
            VoteMode::ALL => Some(context.vote_all(pred)),
            VoteMode::ANY => Some(context.vote_any(pred)),
            VoteMode::EQ => Some(context.vote_all_equal(pred)),
            _ => None,
        };
    }

    // Emulate 32-lane vote with ballot masks when host subgroup size > 32.
    let ballot_mask = emit_ballot(context, pred);
    match vote_mode {
        VoteMode::ALL => {
            let c_true = context.const_i32(ir_consts::TRUE);
            let all_active = emit_ballot(context, c_true);
            Some(context.icompare_equal(ballot_mask, all_active))
        }
        VoteMode::ANY => {
            let c0 = context.const_i32(0);
            Some(context.icompare_not_equal(ballot_mask, c0))
        }
        VoteMode::EQ => {
            let c_true = context.const_i32(ir_consts::TRUE);
            let all_active = emit_ballot(context, c_true);
            let all_true = context.icompare_equal(ballot_mask, all_active);
            let c0 = context.const_i32(0);
            let all_false = context.icompare_equal(ballot_mask, c0);
            Some(context.bitwise_or(all_true, all_false))
        }
        _ => None,
    }
}

pub fn emit_ballot(context: &mut EmitterContext<'_>, pred: OperandId) -> OperandId {
    let subgroup_size = query_host_subgroup_size(context);

    if subgroup_size <= 32 {
        context.ballot(pred, 0)
    } else if subgroup_size == 64 {
        let lane_id = context.load_io(StorageKind::Input, IoVariable::SubgroupLaneId, None);
        let low = context.ballot(pred, 0);
        let high = context.ballot(pred, 1);

        let c32 = context.const_i32(32);
        let is_high = context.bitwise_and(lane_id, c32);
        context.conditional_select(is_high, high, low)
    } else {
        let lane_id = context.load_io(StorageKind::Input, IoVariable::SubgroupLaneId, None);
        let c5 = context.const_i32(5);
        let element = context.shift_right_u32(lane_id, c5);

        let mut res = context.ballot(pred, 0);
        for word in 1..=3 {
            let cw = context.const_i32(word);
            let is_word = context.icompare_equal(element, cw);
            let b = context.ballot(pred, word);
            res = context.conditional_select(is_word, b, res);
        }
        res
    }
}

// ============================================================================
// InstEmitBarrier.cs
// ============================================================================

pub fn emit_bar(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstBar);

    // TODO: Support other modes.
    if op.bar_op() == BarOp::SYNC {
        context.barrier();
    } else {
        context.log(&format!("Invalid barrier mode: {}.", op.bar_op().raw()));
    }
    Ok(())
}

pub fn emit_depbar(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let _op = context.decode_op(InstDepbar);
    // No operation.
    Ok(())
}

pub fn emit_membar(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstMembar);

    if op.membar() == Membar::CTA {
        context.group_memory_barrier();
    } else {
        context.memory_barrier();
    }
    Ok(())
}
