// SPDX-License-Identifier: MIT
//! Maxwell integer arithmetic, integer comparison, and integer min/max emitters.
//!
//! Ported 1:1 from:
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitIntegerArithmetic.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitIntegerComparison.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitIntegerMinMax.cs`

use polar_xlate_decoders::inst_decoders::{
    AvgMode, BoolOp, HalfSelect, IComp, InstIadd32i, InstIadd3C, InstIadd3I, InstIadd3R, InstIaddC,
    InstIaddI, InstIaddR, InstIcmpC, InstIcmpI, InstIcmpR, InstIcmpRc, InstImad32i, InstImadC,
    InstImadI, InstImadR, InstImadRc, InstImnmxC, InstImnmxI, InstImnmxR, InstImul32i, InstImulC,
    InstImulI, InstImulR, InstIscadd32i, InstIscaddC, InstIscaddI, InstIscaddR, InstIsetC,
    InstIsetI, InstIsetR, InstIsetpC, InstIsetpI, InstIsetpR, InstLeaC, InstLeaHiC, InstLeaHiR,
    InstLeaI, InstLeaR, InstXmadC, InstXmadI, InstXmadR, InstXmadRc, Lrs, XmadCop, XmadCop2,
};
use polar_xlate_ir::{
    ir_consts, Instruction, OperandId, OperandType, RegisterType, XlateError, XlateResult,
};

use super::core::{
    add_with_carry, get_cf, get_dest, get_pred_logical_op, get_predicate, get_src_cbuf,
    get_src_imm, get_src_reg, get_vf, get_zf, imm20_to_sint, set_fp_zn_flags, set_zn_flags,
};
use crate::EmitterContext;

// ============================================================================
// InstEmitIntegerArithmetic.cs
// ============================================================================

pub fn emit_iadd_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIaddR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    emit_iadd(
        context,
        src_a,
        src_b,
        op.dest(),
        op.avg_mode(),
        op.x(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_iadd_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIaddI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    emit_iadd(
        context,
        src_a,
        src_b,
        op.dest(),
        op.avg_mode(),
        op.x(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_iadd_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIaddC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_iadd(
        context,
        src_a,
        src_b,
        op.dest(),
        op.avg_mode(),
        op.x(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_iadd32i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIadd32i);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, op.imm32(), false);
    emit_iadd(
        context,
        src_a,
        src_b,
        op.dest(),
        op.avg_mode(),
        op.x(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_iadd3_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIadd3R);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_iadd3(
        context,
        op.lrs(),
        src_a,
        src_b,
        src_c,
        op.apart(),
        op.bpart(),
        op.cpart(),
        op.dest(),
        op.neg_a(),
        op.neg_b(),
        op.neg_c(),
    );
    Ok(())
}

pub fn emit_iadd3_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIadd3I);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_iadd3(
        context,
        Lrs::NONE,
        src_a,
        src_b,
        src_c,
        HalfSelect::B32,
        HalfSelect::B32,
        HalfSelect::B32,
        op.dest(),
        op.neg_a(),
        op.neg_b(),
        op.neg_c(),
    );
    Ok(())
}

pub fn emit_iadd3_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIadd3C);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_iadd3(
        context,
        Lrs::NONE,
        src_a,
        src_b,
        src_c,
        HalfSelect::B32,
        HalfSelect::B32,
        HalfSelect::B32,
        op.dest(),
        op.neg_a(),
        op.neg_b(),
        op.neg_c(),
    );
    Ok(())
}

pub fn emit_imad_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstImadR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_imad(
        context,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.avg_mode(),
        op.a_signed(),
        op.b_signed(),
        op.hilo(),
    );
    Ok(())
}

pub fn emit_imad_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstImadI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_imad(
        context,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.avg_mode(),
        op.a_signed(),
        op.b_signed(),
        op.hilo(),
    );
    Ok(())
}

pub fn emit_imad_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstImadC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_imad(
        context,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.avg_mode(),
        op.a_signed(),
        op.b_signed(),
        op.hilo(),
    );
    Ok(())
}

pub fn emit_imad_rc(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstImadRc);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_c(), false);
    let src_c = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_imad(
        context,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.avg_mode(),
        op.a_signed(),
        op.b_signed(),
        op.hilo(),
    );
    Ok(())
}

pub fn emit_imad32i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstImad32i);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, op.imm32(), false);
    let src_c = get_src_reg(context, op.dest(), false);
    emit_imad(
        context,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.avg_mode(),
        op.a_signed(),
        op.b_signed(),
        op.hilo(),
    );
    Ok(())
}

pub fn emit_imul_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstImulR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let c0 = context.const_i32(0);
    emit_imad(
        context,
        src_a,
        src_b,
        c0,
        op.dest(),
        AvgMode::NO_NEG,
        op.a_signed(),
        op.b_signed(),
        op.hilo(),
    );
    Ok(())
}

pub fn emit_imul_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstImulI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    let c0 = context.const_i32(0);
    emit_imad(
        context,
        src_a,
        src_b,
        c0,
        op.dest(),
        AvgMode::NO_NEG,
        op.a_signed(),
        op.b_signed(),
        op.hilo(),
    );
    Ok(())
}

pub fn emit_imul_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstImulC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    let c0 = context.const_i32(0);
    emit_imad(
        context,
        src_a,
        src_b,
        c0,
        op.dest(),
        AvgMode::NO_NEG,
        op.a_signed(),
        op.b_signed(),
        op.hilo(),
    );
    Ok(())
}

pub fn emit_imul32i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstImul32i);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, op.imm32(), false);
    let c0 = context.const_i32(0);
    emit_imad(
        context,
        src_a,
        src_b,
        c0,
        op.dest(),
        AvgMode::NO_NEG,
        op.a_signed(),
        op.b_signed(),
        op.hilo(),
    );
    Ok(())
}

pub fn emit_iscadd_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIscaddR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    emit_iscadd(
        context,
        src_a,
        src_b,
        op.dest(),
        op.imm5(),
        op.avg_mode(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_iscadd_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIscaddI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    emit_iscadd(
        context,
        src_a,
        src_b,
        op.dest(),
        op.imm5(),
        op.avg_mode(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_iscadd_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIscaddC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_iscadd(
        context,
        src_a,
        src_b,
        op.dest(),
        op.imm5(),
        op.avg_mode(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_iscadd32i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIscadd32i);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, op.imm32(), false);
    emit_iscadd(
        context,
        src_a,
        src_b,
        op.dest(),
        op.imm5(),
        AvgMode::NO_NEG,
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_lea_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLeaR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    emit_lea(context, src_a, src_b, op.dest(), op.neg_a(), op.imm_u5());
    Ok(())
}

pub fn emit_lea_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLeaI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    emit_lea(context, src_a, src_b, op.dest(), op.neg_a(), op.imm_u5());
    Ok(())
}

pub fn emit_lea_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLeaC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_lea(context, src_a, src_b, op.dest(), op.neg_a(), op.imm_u5());
    Ok(())
}

pub fn emit_lea_hi_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLeaHiR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_lea_hi(
        context,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.neg_a(),
        op.imm_u5(),
    );
    Ok(())
}

pub fn emit_lea_hi_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLeaHiC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_lea_hi(
        context,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.neg_a(),
        op.imm_u5(),
    );
    Ok(())
}

pub fn emit_xmad_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstXmadR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_xmad(
        context,
        op.xmad_cop(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.a_signed(),
        op.b_signed(),
        op.hilo_a(),
        op.hilo_b(),
        op.psl(),
        op.mrg(),
        op.x(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_xmad_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstXmadI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, op.imm16(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_xmad(
        context,
        op.xmad_cop(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.a_signed(),
        op.b_signed(),
        op.hilo_a(),
        false,
        op.psl(),
        op.mrg(),
        op.x(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_xmad_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstXmadC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_xmad2(
        context,
        op.xmad_cop(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.a_signed(),
        op.b_signed(),
        op.hilo_a(),
        op.hilo_b(),
        op.psl(),
        op.mrg(),
        op.x(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_xmad_rc(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstXmadRc);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_c(), false);
    let src_c = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_xmad2(
        context,
        op.xmad_cop(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.a_signed(),
        op.b_signed(),
        op.hilo_a(),
        op.hilo_b(),
        false,
        false,
        op.x(),
        op.write_cc(),
    );
    Ok(())
}

fn emit_iadd(
    context: &mut EmitterContext<'_>,
    src_a: OperandId,
    src_b: OperandId,
    rd: i32,
    avg_mode: AvgMode,
    extended: bool,
    write_cc: bool,
) {
    let src_a = context.inegate_cond(src_a, avg_mode == AvgMode::NEG_A);
    let src_b = context.inegate_cond(src_b, avg_mode == AvgMode::NEG_B);

    let mut res = context.iadd(src_a, src_b);

    if extended {
        let cf = get_cf(context);
        let c1 = context.const_i32(1);
        let cin = context.bitwise_and(cf, c1);
        res = context.iadd(res, cin);
    }

    set_iadd_flags(context, res, src_a, src_b, write_cc, extended);

    // TODO: SAT.
    let dest = get_dest(context, rd);
    context.copy(dest, res);
}

#[allow(clippy::too_many_arguments)]
fn emit_iadd3(
    context: &mut EmitterContext<'_>,
    mode: Lrs,
    src_a: OperandId,
    src_b: OperandId,
    src_c: OperandId,
    part_a: HalfSelect,
    part_b: HalfSelect,
    part_c: HalfSelect,
    rd: i32,
    negate_a: bool,
    negate_b: bool,
    negate_c: bool,
) {
    fn extend_half(
        context: &mut EmitterContext<'_>,
        src: OperandId,
        part: HalfSelect,
    ) -> OperandId {
        if part == HalfSelect::B32 {
            return src;
        }
        if part == HalfSelect::H0 {
            let mask = context.const_i32(0xffff);
            context.bitwise_and(src, mask)
        } else if part == HalfSelect::H1 {
            let c16 = context.const_i32(16);
            context.shift_right_u32(src, c16)
        } else {
            context.log(&format!(
                "Iadd3 has invalid component selection {}.",
                part.raw()
            ));
            src
        }
    }

    let ext_a = extend_half(context, src_a, part_a);
    let src_a = context.inegate_cond(ext_a, negate_a);
    let ext_b = extend_half(context, src_b, part_b);
    let src_b = context.inegate_cond(ext_b, negate_b);
    let ext_c = extend_half(context, src_c, part_c);
    let src_c = context.inegate_cond(ext_c, negate_c);

    let mut res = context.iadd(src_a, src_b);

    if mode != Lrs::NONE {
        if mode == Lrs::LEFT_SHIFT {
            let c16 = context.const_i32(16);
            res = context.shift_left(res, c16);
        } else if mode == Lrs::RIGHT_SHIFT {
            let c16 = context.const_i32(16);
            res = context.shift_right_u32(res, c16);
        }
    }

    res = context.iadd(res, src_c);
    let dest = get_dest(context, rd);
    context.copy(dest, res);

    // TODO: CC, X, corner cases.
}

#[allow(clippy::too_many_arguments)]
fn emit_imad(
    context: &mut EmitterContext<'_>,
    src_a: OperandId,
    src_b: OperandId,
    src_c: OperandId,
    rd: i32,
    avg_mode: AvgMode,
    signed_a: bool,
    signed_b: bool,
    high: bool,
) {
    let src_b = context.inegate_cond(src_b, avg_mode == AvgMode::NEG_A);
    let src_c = context.inegate_cond(src_c, avg_mode == AvgMode::NEG_B);

    let mut res = if high {
        if signed_a && signed_b {
            context.multiply_high_s32(src_a, src_b)
        } else {
            let mut r = context.multiply_high_u32(src_a, src_b);
            if signed_a {
                let c31 = context.const_i32(31);
                let sign = context.shift_right_s32(src_a, c31);
                let adj = context.imultiply(src_b, sign);
                r = context.iadd(r, adj);
            } else if signed_b {
                let c31 = context.const_i32(31);
                let sign = context.shift_right_s32(src_b, c31);
                let adj = context.imultiply(src_a, sign);
                r = context.iadd(r, adj);
            }
            r
        }
    } else {
        context.imultiply(src_a, src_b)
    };

    let src_c_is_zero_const = context
        .arena
        .operand(src_c)
        .is_some_and(|opnd| opnd.ty == OperandType::Constant && opnd.value == 0);
    if !src_c_is_zero_const {
        res = context.iadd(res, src_c);
    }

    // TODO: CC, X, SAT, and more?
    let dest = get_dest(context, rd);
    context.copy(dest, res);
}

fn emit_iscadd(
    context: &mut EmitterContext<'_>,
    src_a: OperandId,
    src_b: OperandId,
    rd: i32,
    shift: i32,
    avg_mode: AvgMode,
    write_cc: bool,
) {
    let c_shift = context.const_i32(shift);
    let src_a = context.shift_left(src_a, c_shift);

    let src_a = context.inegate_cond(src_a, avg_mode == AvgMode::NEG_A);
    let src_b = context.inegate_cond(src_b, avg_mode == AvgMode::NEG_B);

    let res = context.iadd(src_a, src_b);

    set_iadd_flags(context, res, src_a, src_b, write_cc, false);

    let dest = get_dest(context, rd);
    context.copy(dest, res);
}

pub fn emit_lea(
    context: &mut EmitterContext<'_>,
    src_a: OperandId,
    src_b: OperandId,
    rd: i32,
    negate_a: bool,
    shift: i32,
) {
    let c_shift = context.const_i32(shift);
    let src_a = context.shift_left(src_a, c_shift);
    let src_a = context.inegate_cond(src_a, negate_a);

    let res = context.iadd(src_a, src_b);
    let dest = get_dest(context, rd);
    context.copy(dest, res);

    // TODO: CC, X.
}

fn emit_lea_hi(
    context: &mut EmitterContext<'_>,
    src_a: OperandId,
    src_b: OperandId,
    src_c: OperandId,
    rd: i32,
    negate_a: bool,
    shift: i32,
) {
    let c_shift_lo = context.const_i32(shift);
    let mut a_low = context.shift_left(src_a, c_shift_lo);
    let mut a_high = if shift == 0 {
        context.const_i32(0)
    } else {
        let c_inv = context.const_i32(32 - shift);
        context.shift_right_u32(src_a, c_inv)
    };
    let c_shift_hi = context.const_i32(shift);
    let c_shifted = context.shift_left(src_c, c_shift_hi);
    a_high = context.bitwise_or(a_high, c_shifted);

    if negate_a {
        // Perform 64-bit negation by doing bitwise NOT, adding 1, and carrying low -> high.
        a_low = context.bitwise_not(a_low);
        a_high = context.bitwise_not(a_high);

        let c1 = context.const_i32(1);
        let (_new_low, a_low_cout) = add_with_carry(context, a_low, c1);
        a_high = context.iadd(a_high, a_low_cout);
    }

    let res = context.iadd(a_high, src_b);
    let dest = get_dest(context, rd);
    context.copy(dest, res);

    // TODO: CC, X.
}

#[allow(clippy::too_many_arguments)]
pub fn emit_xmad2(
    context: &mut EmitterContext<'_>,
    mode: XmadCop2,
    src_a: OperandId,
    src_b: OperandId,
    src_c: OperandId,
    rd: i32,
    signed_a: bool,
    signed_b: bool,
    high_a: bool,
    high_b: bool,
    product_shift_left: bool,
    merge: bool,
    extended: bool,
    write_cc: bool,
) {
    let mode_conv = match mode {
        XmadCop2::CFULL => XmadCop::CFULL,
        XmadCop2::CLO => XmadCop::CLO,
        XmadCop2::CHI => XmadCop::CHI,
        XmadCop2::CSFU => XmadCop::CSFU,
        other => {
            context.log(&format!("Invalid XMAD mode \"{}\".", other.raw()));
            return;
        }
    };

    emit_xmad(
        context,
        mode_conv,
        src_a,
        src_b,
        src_c,
        rd,
        signed_a,
        signed_b,
        high_a,
        high_b,
        product_shift_left,
        merge,
        extended,
        write_cc,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn emit_xmad(
    context: &mut EmitterContext<'_>,
    mode: XmadCop,
    src_a: OperandId,
    src_b: OperandId,
    mut src_c: OperandId,
    rd: i32,
    signed_a: bool,
    signed_b: bool,
    high_a: bool,
    high_b: bool,
    product_shift_left: bool,
    merge: bool,
    extended: bool,
    write_cc: bool,
) {
    let src_b_unmodified = src_b;

    fn extend_16_to_32(
        context: &mut EmitterContext<'_>,
        src: OperandId,
        high: bool,
        signed: bool,
    ) -> OperandId {
        if signed && high {
            let c16 = context.const_i32(16);
            context.shift_right_s32(src, c16)
        } else if signed {
            let c0 = context.const_i32(0);
            let c16 = context.const_i32(16);
            context.bitfield_extract_s32(src, c0, c16)
        } else if high {
            let c16 = context.const_i32(16);
            context.shift_right_u32(src, c16)
        } else {
            let mask = context.const_i32(0xffff);
            context.bitwise_and(src, mask)
        }
    }

    let src_a = extend_16_to_32(context, src_a, high_a, signed_a);
    let src_b = extend_16_to_32(context, src_b, high_b, signed_b);

    let mut res = context.imultiply(src_a, src_b);

    if product_shift_left {
        let c16 = context.const_i32(16);
        res = context.shift_left(res, c16);
    }

    match mode {
        XmadCop::CFULL => {}
        XmadCop::CLO => {
            src_c = extend_16_to_32(context, src_c, false, false);
        }
        XmadCop::CHI => {
            src_c = extend_16_to_32(context, src_c, true, false);
        }
        XmadCop::CBCC => {
            let c16 = context.const_i32(16);
            let shifted = context.shift_left(src_b_unmodified, c16);
            src_c = context.iadd(src_c, shifted);
        }
        XmadCop::CSFU => {
            let c31_a = context.const_i32(31);
            let sign_a = context.shift_right_u32(src_a, c31_a);
            let c16_a = context.const_i32(16);
            let sign_adjust_a = context.shift_left(sign_a, c16_a);

            let c31_b = context.const_i32(31);
            let sign_b = context.shift_right_u32(src_b, c31_b);
            let c16_b = context.const_i32(16);
            let sign_adjust_b = context.shift_left(sign_b, c16_b);

            let adj = context.iadd(sign_adjust_a, sign_adjust_b);
            src_c = context.isubtract(src_c, adj);
        }
        other => {
            context.log(&format!("Invalid XMAD mode \"{}\".", other.raw()));
            return;
        }
    }

    let product = res;

    if extended {
        // Add with carry (matches C# 1:1).
        let cf = get_cf(context);
        let c1 = context.const_i32(1);
        let cin = context.bitwise_and(cf, c1);
        res = context.iadd(res, cin);
    } else {
        res = context.iadd(res, src_c);
    }

    set_iadd_flags(context, res, product, src_c, write_cc, extended);

    if merge {
        let mask = context.const_i32(0xffff);
        res = context.bitwise_and(res, mask);
        let c16 = context.const_i32(16);
        let hi = context.shift_left(src_b_unmodified, c16);
        res = context.bitwise_or(res, hi);
    }

    let dest = get_dest(context, rd);
    context.copy(dest, res);
}

fn set_iadd_flags(
    context: &mut EmitterContext<'_>,
    res: OperandId,
    src_a: OperandId,
    src_b: OperandId,
    set_cc: bool,
    extended: bool,
) {
    if !set_cc {
        return;
    }

    if extended {
        // C = (d == a && CIn) || d < a
        let temp_c0 = context.icompare_equal(res, src_a);
        let temp_c1 = context.icompare_less_unsigned(res, src_a);
        let cf_in = get_cf(context);
        let temp_c0 = context.bitwise_and(temp_c0, cf_in);
        let cf_out = get_cf(context);
        let cf_val = context.bitwise_or(temp_c0, temp_c1);
        context.copy(cf_out, cf_val);
    } else {
        // C = d < a
        let cf_out = get_cf(context);
        let cf_val = context.icompare_less_unsigned(res, src_a);
        context.copy(cf_out, cf_val);
    }

    // V = (d ^ a) & ~(a ^ b) < 0
    let temp_v0 = context.bitwise_xor(res, src_a);
    let temp_v1 = context.bitwise_xor(src_a, src_b);
    let temp_v1 = context.bitwise_not(temp_v1);
    let temp_v = context.bitwise_and(temp_v0, temp_v1);
    let vf = get_vf(context);
    let c0 = context.const_i32(0);
    let vf_val = context.icompare_less(temp_v, c0);
    context.copy(vf, vf_val);

    set_zn_flags(context, res, true, extended);
}

// ============================================================================
// InstEmitIntegerComparison.cs
// ============================================================================

pub fn emit_icmp_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIcmpR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_icmp(
        context,
        op.i_comp(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.signed(),
    )
}

pub fn emit_icmp_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIcmpI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_icmp(
        context,
        op.i_comp(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.signed(),
    )
}

pub fn emit_icmp_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIcmpC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_icmp(
        context,
        op.i_comp(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.signed(),
    )
}

pub fn emit_icmp_rc(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIcmpRc);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_c(), false);
    let src_c = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_icmp(
        context,
        op.i_comp(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.signed(),
    )
}

pub fn emit_iset_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIsetR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    emit_iset(
        context,
        op.i_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest(),
        op.b_val(),
        op.signed(),
        op.x(),
        op.write_cc(),
    )
}

pub fn emit_iset_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIsetI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    emit_iset(
        context,
        op.i_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest(),
        op.b_val(),
        op.signed(),
        op.x(),
        op.write_cc(),
    )
}

pub fn emit_iset_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIsetC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_iset(
        context,
        op.i_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest(),
        op.b_val(),
        op.signed(),
        op.x(),
        op.write_cc(),
    )
}

pub fn emit_isetp_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIsetpR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    emit_isetp(
        context,
        op.i_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest_pred(),
        op.dest_pred_inv(),
        op.signed(),
        op.x(),
    )
}

pub fn emit_isetp_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIsetpI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    emit_isetp(
        context,
        op.i_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest_pred(),
        op.dest_pred_inv(),
        op.signed(),
        op.x(),
    )
}

pub fn emit_isetp_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIsetpC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_isetp(
        context,
        op.i_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest_pred(),
        op.dest_pred_inv(),
        op.signed(),
        op.x(),
    )
}

fn emit_icmp(
    context: &mut EmitterContext<'_>,
    cmp_op: IComp,
    src_a: OperandId,
    src_b: OperandId,
    src_c: OperandId,
    rd: i32,
    is_signed: bool,
) -> XlateResult<()> {
    let c0 = context.const_i32(0);
    let cmp_res = get_int_comparison(context, cmp_op, src_c, c0, is_signed, false)?;
    let res = context.conditional_select(cmp_res, src_a, src_b);
    let dest = get_dest(context, rd);
    context.copy(dest, res);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_iset(
    context: &mut EmitterContext<'_>,
    cmp_op: IComp,
    logic_op: BoolOp,
    src_a: OperandId,
    src_b: OperandId,
    src_pred: i32,
    src_pred_inv: bool,
    rd: i32,
    bool_float: bool,
    is_signed: bool,
    extended: bool,
    write_cc: bool,
) -> XlateResult<()> {
    let res = get_int_comparison(context, cmp_op, src_a, src_b, is_signed, extended)?;
    let pred = get_predicate(context, src_pred, src_pred_inv);
    let res = get_pred_logical_op(context, logic_op, res, pred);

    let dest = get_dest(context, rd);
    if bool_float {
        let one = context.const_f32(1.0);
        let zero = context.const_i32(0);
        let res = context.conditional_select(res, one, zero);
        context.copy(dest, res);
        set_fp_zn_flags(context, res, write_cc, Instruction::FP32);
    } else {
        context.copy(dest, res);
        set_zn_flags(context, res, write_cc, extended);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_isetp(
    context: &mut EmitterContext<'_>,
    cmp_op: IComp,
    logic_op: BoolOp,
    src_a: OperandId,
    src_b: OperandId,
    src_pred: i32,
    src_pred_inv: bool,
    dest_pred: i32,
    dest_pred_inv: i32,
    is_signed: bool,
    extended: bool,
) -> XlateResult<()> {
    let p0_res = get_int_comparison(context, cmp_op, src_a, src_b, is_signed, extended)?;
    let p1_res = context.bitwise_not(p0_res);
    let pred = get_predicate(context, src_pred, src_pred_inv);

    let p0_res = get_pred_logical_op(context, logic_op, p0_res, pred);
    let p1_res = get_pred_logical_op(context, logic_op, p1_res, pred);

    let dp0 = context.register_parts(dest_pred, RegisterType::Predicate);
    context.copy(dp0, p0_res);
    let dp1 = context.register_parts(dest_pred_inv, RegisterType::Predicate);
    context.copy(dp1, p1_res);
    Ok(())
}

pub fn get_int_comparison(
    context: &mut EmitterContext<'_>,
    cond: IComp,
    src_a: OperandId,
    src_b: OperandId,
    is_signed: bool,
    extended: bool,
) -> XlateResult<OperandId> {
    if extended {
        get_int_comparison_extended(context, cond, src_a, src_b, is_signed)
    } else {
        get_int_comparison_simple(context, cond, src_a, src_b, is_signed)
    }
}

fn get_int_comparison_extended(
    context: &mut EmitterContext<'_>,
    cond: IComp,
    src_a: OperandId,
    src_b: OperandId,
    is_signed: bool,
) -> XlateResult<OperandId> {
    if cond == IComp::T {
        return Ok(context.const_i32(ir_consts::TRUE));
    }
    if cond == IComp::F {
        return Ok(context.const_i32(ir_consts::FALSE));
    }

    // Match C# dead-op emission order before branching on condition.
    let diff = context.isubtract(src_a, src_b);
    let cf = get_cf(context);
    let not_cf = context.bitwise_not(cf);
    let _unused = context.iadd(diff, not_cf);

    let res = match cond {
        IComp::EQ => {
            // r = xh == yh && xl == yl
            let eq = context.icompare_equal(src_a, src_b);
            let zf = get_zf(context);
            context.bitwise_and(eq, zf)
        }
        IComp::LT => {
            // r = xh < yh || (xh == yh && xl < yl)
            let cf = get_cf(context);
            let not_c = context.bitwise_not(cf);
            let eq = context.icompare_equal(src_a, src_b);
            let prev_lt = context.bitwise_and(eq, not_c);
            let cmp = if is_signed {
                context.icompare_less(src_a, src_b)
            } else {
                context.icompare_less_unsigned(src_a, src_b)
            };
            context.bitwise_or(cmp, prev_lt)
        }
        IComp::LE => {
            // r = xh < yh || (xh == yh && xl <= yl)
            let zf = get_zf(context);
            let cf = get_cf(context);
            let not_c = context.bitwise_not(cf);
            let z_or_not_c = context.bitwise_or(zf, not_c);
            let eq = context.icompare_equal(src_a, src_b);
            let prev_le = context.bitwise_and(eq, z_or_not_c);
            let cmp = if is_signed {
                context.icompare_less(src_a, src_b)
            } else {
                context.icompare_less_unsigned(src_a, src_b)
            };
            context.bitwise_or(cmp, prev_le)
        }
        IComp::GT => {
            // r = xh > yh || (xh == yh && xl > yl)
            let zf = get_zf(context);
            let not_z = context.bitwise_not(zf);
            let cf = get_cf(context);
            let not_z_and_c = context.bitwise_and(not_z, cf);
            let eq = context.icompare_equal(src_a, src_b);
            let prev_gt = context.bitwise_and(eq, not_z_and_c);
            let cmp = if is_signed {
                context.icompare_greater(src_a, src_b)
            } else {
                context.icompare_greater_unsigned(src_a, src_b)
            };
            context.bitwise_or(cmp, prev_gt)
        }
        IComp::GE => {
            // r = xh > yh || (xh == yh && xl >= yl)
            let eq = context.icompare_equal(src_a, src_b);
            let cf = get_cf(context);
            let prev_ge = context.bitwise_and(eq, cf);
            let cmp = if is_signed {
                context.icompare_greater(src_a, src_b)
            } else {
                context.icompare_greater_unsigned(src_a, src_b)
            };
            context.bitwise_or(cmp, prev_ge)
        }
        IComp::NE => {
            // r = xh != yh || xl != yl
            let ne = context.icompare_not_equal(src_a, src_b);
            let zf = get_zf(context);
            let not_z = context.bitwise_not(zf);
            context.bitwise_or(ne, not_z)
        }
        other => {
            return Err(XlateError::Internal(format!(
                "Unexpected condition \"{other:?}\"."
            )));
        }
    };

    Ok(res)
}

fn get_int_comparison_simple(
    context: &mut EmitterContext<'_>,
    cond: IComp,
    src_a: OperandId,
    src_b: OperandId,
    is_signed: bool,
) -> XlateResult<OperandId> {
    if cond == IComp::T {
        return Ok(context.const_i32(ir_consts::TRUE));
    }
    if cond == IComp::F {
        return Ok(context.const_i32(ir_consts::FALSE));
    }

    let inst = match (cond, is_signed) {
        (IComp::LT, true) => Instruction::COMPARE_LESS,
        (IComp::LT, false) => Instruction::COMPARE_LESS_U32,
        (IComp::EQ, _) => Instruction::COMPARE_EQUAL,
        (IComp::LE, true) => Instruction::COMPARE_LESS_OR_EQUAL,
        (IComp::LE, false) => Instruction::COMPARE_LESS_OR_EQUAL_U32,
        (IComp::GT, true) => Instruction::COMPARE_GREATER,
        (IComp::GT, false) => Instruction::COMPARE_GREATER_U32,
        (IComp::NE, _) => Instruction::COMPARE_NOT_EQUAL,
        (IComp::GE, true) => Instruction::COMPARE_GREATER_OR_EQUAL,
        (IComp::GE, false) => Instruction::COMPARE_GREATER_OR_EQUAL_U32,
        (other, _) => {
            return Err(XlateError::Internal(format!(
                "Unexpected condition \"{other:?}\"."
            )));
        }
    };

    let local = context.local();
    Ok(context.add(inst, local, &[src_a, src_b]))
}

// ============================================================================
// InstEmitIntegerMinMax.cs
// ============================================================================

pub fn emit_imnmx_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstImnmxR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());
    emit_imnmx(
        context,
        src_a,
        src_b,
        src_pred,
        op.dest(),
        op.signed(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_imnmx_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstImnmxI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());
    emit_imnmx(
        context,
        src_a,
        src_b,
        src_pred,
        op.dest(),
        op.signed(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_imnmx_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstImnmxC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());
    emit_imnmx(
        context,
        src_a,
        src_b,
        src_pred,
        op.dest(),
        op.signed(),
        op.write_cc(),
    );
    Ok(())
}

fn emit_imnmx(
    context: &mut EmitterContext<'_>,
    src_a: OperandId,
    src_b: OperandId,
    src_pred: OperandId,
    rd: i32,
    is_signed_int: bool,
    write_cc: bool,
) {
    let res_min = if is_signed_int {
        context.iminimum_s32(src_a, src_b)
    } else {
        context.iminimum_u32(src_a, src_b)
    };

    let res_max = if is_signed_int {
        context.imaximum_s32(src_a, src_b)
    } else {
        context.imaximum_u32(src_a, src_b)
    };

    let res = context.conditional_select(src_pred, res_min, res_max);
    let dest = get_dest(context, rd);
    context.copy(dest, res);

    set_zn_flags(context, res, write_cc, false);

    // TODO: X flags.
}
