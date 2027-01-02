// SPDX-License-Identifier: MIT
//! Maxwell floating-point arithmetic, comparison, min/max, and multifunction emitters.
//!
//! Ported 1:1 from:
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitFloatArithmetic.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitFloatComparison.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitFloatMinMax.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitMultifunction.cs`
//!
//! Includes Polar `nxnative:` patch:
//! - `NX-067`: unordered FP comparisons (`LTU`, `LEU`, `GTU`, `NEU`, `GEU`) lower to a single
//!   negated ordered compare (`!(>=)`, `!(>)`, `!(<=)`, `!(==)`, `!(<)`) instead of
//!   `cmp || isnan(a) || isnan(b)`.

use polar_xlate_decoders::inst_decoders::{
    BoolOp, FComp, Fmz, HalfSwizzle, InstDaddC, InstDaddI, InstDaddR, InstDfmaC, InstDfmaI,
    InstDfmaR, InstDfmaRc, InstDmnmxC, InstDmnmxI, InstDmnmxR, InstDmulC, InstDmulI, InstDmulR,
    InstDsetC, InstDsetI, InstDsetR, InstDsetpC, InstDsetpI, InstDsetpR, InstFadd32i, InstFaddC,
    InstFaddI, InstFaddR, InstFcmpC, InstFcmpI, InstFcmpR, InstFcmpRc, InstFfma32i, InstFfmaC,
    InstFfmaI, InstFfmaR, InstFfmaRc, InstFmnmxC, InstFmnmxI, InstFmnmxR, InstFmul32i, InstFmulC,
    InstFmulI, InstFmulR, InstFsetC, InstFsetI, InstFsetR, InstFsetpC, InstFsetpI, InstFsetpR,
    InstHadd232i, InstHadd2C, InstHadd2I, InstHadd2R, InstHfma232i, InstHfma2C, InstHfma2I,
    InstHfma2R, InstHfma2Rc, InstHmul232i, InstHmul2C, InstHmul2I, InstHmul2R, InstHset2C,
    InstHset2I, InstHset2R, InstHsetp2C, InstHsetp2I, InstHsetp2R, InstMufu, InstRroC, InstRroI,
    InstRroR, MufuOp, MultiplyScale, OFmt,
};
use polar_xlate_ir::{ir_consts, Instruction, OperandId, RegisterType, XlateError, XlateResult};

use super::core::{
    flush_denormal_for_compare, fp_apply_fmz, fp_fmz_zero_factor, fp_min_max, get_dest,
    get_half_packed, get_half_src_cbuf, get_half_src_imm10, get_half_src_imm32, get_half_src_reg,
    get_pred_logical_op, get_predicate, get_src_cbuf, get_src_imm, get_src_reg, imm20_to_float,
    is_non_nan_const_f32, set_dest, set_fp_zn_flags, set_zn_flags,
};
use crate::EmitterContext;

// ============================================================================
// InstEmitFloatArithmetic.cs
// ============================================================================

pub fn emit_dadd_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDaddR);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_reg(context, op.src_b(), true);
    emit_fadd(
        context,
        Instruction::FP64,
        src_a,
        src_b,
        op.dest(),
        op.neg_a(),
        op.neg_b(),
        op.abs_a(),
        op.abs_b(),
        false,
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_dadd_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDaddI);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_imm(context, imm20_to_float(op.imm20()), true);
    emit_fadd(
        context,
        Instruction::FP64,
        src_a,
        src_b,
        op.dest(),
        op.neg_a(),
        op.neg_b(),
        op.abs_a(),
        op.abs_b(),
        false,
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_dadd_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDaddC);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), true);
    emit_fadd(
        context,
        Instruction::FP64,
        src_a,
        src_b,
        op.dest(),
        op.neg_a(),
        op.neg_b(),
        op.abs_a(),
        op.abs_b(),
        false,
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_dfma_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDfmaR);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_reg(context, op.src_b(), true);
    let src_c = get_src_reg(context, op.src_c(), true);
    emit_ffma(
        context,
        Instruction::FP64,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.neg_a(),
        op.neg_c(),
        false,
        op.write_cc(),
        false,
    );
    Ok(())
}

pub fn emit_dfma_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDfmaI);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_imm(context, imm20_to_float(op.imm20()), true);
    let src_c = get_src_reg(context, op.src_c(), true);
    emit_ffma(
        context,
        Instruction::FP64,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.neg_a(),
        op.neg_c(),
        false,
        op.write_cc(),
        false,
    );
    Ok(())
}

pub fn emit_dfma_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDfmaC);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), true);
    let src_c = get_src_reg(context, op.src_c(), true);
    emit_ffma(
        context,
        Instruction::FP64,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.neg_a(),
        op.neg_c(),
        false,
        op.write_cc(),
        false,
    );
    Ok(())
}

pub fn emit_dfma_rc(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDfmaRc);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_reg(context, op.src_c(), true);
    let src_c = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), true);
    emit_ffma(
        context,
        Instruction::FP64,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.neg_a(),
        op.neg_c(),
        false,
        op.write_cc(),
        false,
    );
    Ok(())
}

pub fn emit_dmul_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDmulR);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_reg(context, op.src_b(), true);
    emit_fmul(
        context,
        Instruction::FP64,
        MultiplyScale::NO_SCALE,
        src_a,
        src_b,
        op.dest(),
        op.neg_a(),
        false,
        op.write_cc(),
        false,
    );
    Ok(())
}

pub fn emit_dmul_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDmulI);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_imm(context, imm20_to_float(op.imm20()), true);
    emit_fmul(
        context,
        Instruction::FP64,
        MultiplyScale::NO_SCALE,
        src_a,
        src_b,
        op.dest(),
        op.neg_a(),
        false,
        op.write_cc(),
        false,
    );
    Ok(())
}

pub fn emit_dmul_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDmulC);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), true);
    emit_fmul(
        context,
        Instruction::FP64,
        MultiplyScale::NO_SCALE,
        src_a,
        src_b,
        op.dest(),
        op.neg_a(),
        false,
        op.write_cc(),
        false,
    );
    Ok(())
}

pub fn emit_fadd_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFaddR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    emit_fadd(
        context,
        Instruction::FP32,
        src_a,
        src_b,
        op.dest(),
        op.neg_a(),
        op.neg_b(),
        op.abs_a(),
        op.abs_b(),
        op.sat(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_fadd_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFaddI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_float(op.imm20()), false);
    emit_fadd(
        context,
        Instruction::FP32,
        src_a,
        src_b,
        op.dest(),
        op.neg_a(),
        op.neg_b(),
        op.abs_a(),
        op.abs_b(),
        op.sat(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_fadd_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFaddC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_fadd(
        context,
        Instruction::FP32,
        src_a,
        src_b,
        op.dest(),
        op.neg_a(),
        op.neg_b(),
        op.abs_a(),
        op.abs_b(),
        op.sat(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_fadd32i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFadd32i);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, op.imm32(), false);
    emit_fadd(
        context,
        Instruction::FP32,
        src_a,
        src_b,
        op.dest(),
        op.neg_a(),
        op.neg_b(),
        op.abs_a(),
        op.abs_b(),
        false,
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_ffma_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFfmaR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_ffma(
        context,
        Instruction::FP32,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.neg_a(),
        op.neg_c(),
        op.sat(),
        op.write_cc(),
        op.fmz() == Fmz::FMZ,
    );
    Ok(())
}

pub fn emit_ffma_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFfmaI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_float(op.imm20()), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_ffma(
        context,
        Instruction::FP32,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.neg_a(),
        op.neg_c(),
        op.sat(),
        op.write_cc(),
        op.fmz() == Fmz::FMZ,
    );
    Ok(())
}

pub fn emit_ffma_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFfmaC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_ffma(
        context,
        Instruction::FP32,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.neg_a(),
        op.neg_c(),
        op.sat(),
        op.write_cc(),
        op.fmz() == Fmz::FMZ,
    );
    Ok(())
}

pub fn emit_ffma_rc(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFfmaRc);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_c(), false);
    let src_c = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_ffma(
        context,
        Instruction::FP32,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.neg_a(),
        op.neg_c(),
        op.sat(),
        op.write_cc(),
        op.fmz() == Fmz::FMZ,
    );
    Ok(())
}

pub fn emit_ffma32i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFfma32i);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, op.imm32(), false);
    let src_c = get_src_reg(context, op.dest(), false);
    emit_ffma(
        context,
        Instruction::FP32,
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.neg_a(),
        op.neg_c(),
        op.sat(),
        op.write_cc(),
        op.fmz() == Fmz::FMZ,
    );
    Ok(())
}

pub fn emit_fmul_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFmulR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    emit_fmul(
        context,
        Instruction::FP32,
        op.scale(),
        src_a,
        src_b,
        op.dest(),
        op.neg_a(),
        op.sat(),
        op.write_cc(),
        op.fmz() == Fmz::FMZ,
    );
    Ok(())
}

pub fn emit_fmul_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFmulI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_float(op.imm20()), false);
    emit_fmul(
        context,
        Instruction::FP32,
        op.scale(),
        src_a,
        src_b,
        op.dest(),
        op.neg_a(),
        op.sat(),
        op.write_cc(),
        op.fmz() == Fmz::FMZ,
    );
    Ok(())
}

pub fn emit_fmul_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFmulC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_fmul(
        context,
        Instruction::FP32,
        op.scale(),
        src_a,
        src_b,
        op.dest(),
        op.neg_a(),
        op.sat(),
        op.write_cc(),
        op.fmz() == Fmz::FMZ,
    );
    Ok(())
}

pub fn emit_fmul32i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFmul32i);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, op.imm32(), false);
    emit_fmul(
        context,
        Instruction::FP32,
        MultiplyScale::NO_SCALE,
        src_a,
        src_b,
        op.dest(),
        false,
        op.sat(),
        op.write_cc(),
        op.fmz() == Fmz::FMZ,
    );
    Ok(())
}

pub fn emit_hadd2_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHadd2R);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), op.neg_a(), op.abs_a())?;
    let src_b = get_half_src_reg(context, op.b_swizzle(), op.src_b(), op.neg_b(), op.abs_b())?;
    emit_hadd2_hmul2(context, op.o_fmt(), src_a, src_b, true, op.dest(), op.sat())
}

pub fn emit_hadd2_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHadd2I);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), op.neg_a(), op.abs_a())?;
    let src_b = get_half_src_imm10(context, op.bimm_h0(), op.bimm_h1());
    emit_hadd2_hmul2(context, op.o_fmt(), src_a, src_b, true, op.dest(), op.sat())
}

pub fn emit_hadd2_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHadd2C);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), op.neg_a(), op.abs_a())?;
    let src_b = get_half_src_cbuf(
        context,
        HalfSwizzle::F32,
        op.cbuf_slot(),
        op.cbuf_offset(),
        op.neg_b(),
        op.abs_b(),
    )?;
    emit_hadd2_hmul2(context, op.o_fmt(), src_a, src_b, true, op.dest(), op.sat())
}

pub fn emit_hadd2_32i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHadd232i);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), op.neg_a(), false)?;
    let src_b = get_half_src_imm32(context, op.imm());
    emit_hadd2_hmul2(context, OFmt::F16, src_a, src_b, true, op.dest(), op.sat())
}

pub fn emit_hfma2_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHfma2R);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), false, false)?;
    let src_b = get_half_src_reg(context, op.b_swizzle(), op.src_b(), op.neg_a(), false)?;
    let src_c = get_half_src_reg(context, op.c_swizzle(), op.src_c(), op.neg_c(), false)?;
    emit_hfma2(
        context,
        op.o_fmt(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.sat(),
    )
}

pub fn emit_hfma2_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHfma2I);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), false, false)?;
    let src_b = get_half_src_imm10(context, op.bimm_h0(), op.bimm_h1());
    let src_c = get_half_src_reg(context, op.c_swizzle(), op.src_c(), op.neg_c(), false)?;
    emit_hfma2(
        context,
        op.o_fmt(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.sat(),
    )
}

pub fn emit_hfma2_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHfma2C);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), false, false)?;
    let src_b = get_half_src_cbuf(
        context,
        HalfSwizzle::F32,
        op.cbuf_slot(),
        op.cbuf_offset(),
        op.neg_a(),
        false,
    )?;
    let src_c = get_half_src_reg(context, op.c_swizzle(), op.src_c(), op.neg_c(), false)?;
    emit_hfma2(
        context,
        op.o_fmt(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.sat(),
    )
}

pub fn emit_hfma2_rc(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHfma2Rc);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), false, false)?;
    let src_b = get_half_src_reg(context, op.c_swizzle(), op.src_c(), op.neg_a(), false)?;
    let src_c = get_half_src_cbuf(
        context,
        HalfSwizzle::F32,
        op.cbuf_slot(),
        op.cbuf_offset(),
        op.neg_c(),
        false,
    )?;
    emit_hfma2(
        context,
        op.o_fmt(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.sat(),
    )
}

pub fn emit_hfma2_32i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHfma232i);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), false, false)?;
    let src_b = get_half_src_imm32(context, op.imm());
    let src_c = get_half_src_reg(context, HalfSwizzle::F16, op.dest(), op.neg_c(), false)?;
    emit_hfma2(context, OFmt::F16, src_a, src_b, src_c, op.dest(), false)
}

pub fn emit_hmul2_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHmul2R);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), false, op.abs_a())?;
    let src_b = get_half_src_reg(context, op.b_swizzle(), op.src_b(), op.neg_a(), op.abs_b())?;
    emit_hadd2_hmul2(
        context,
        op.o_fmt(),
        src_a,
        src_b,
        false,
        op.dest(),
        op.sat(),
    )
}

pub fn emit_hmul2_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHmul2I);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), op.neg_a(), op.abs_a())?;
    let src_b = get_half_src_imm10(context, op.bimm_h0(), op.bimm_h1());
    emit_hadd2_hmul2(
        context,
        op.o_fmt(),
        src_a,
        src_b,
        false,
        op.dest(),
        op.sat(),
    )
}

pub fn emit_hmul2_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHmul2C);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), false, op.abs_a())?;
    let src_b = get_half_src_cbuf(
        context,
        HalfSwizzle::F32,
        op.cbuf_slot(),
        op.cbuf_offset(),
        op.neg_a(),
        op.abs_b(),
    )?;
    emit_hadd2_hmul2(
        context,
        op.o_fmt(),
        src_a,
        src_b,
        false,
        op.dest(),
        op.sat(),
    )
}

pub fn emit_hmul2_32i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHmul232i);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), false, false)?;
    let src_b = get_half_src_imm32(context, op.imm32());
    emit_hadd2_hmul2(context, OFmt::F16, src_a, src_b, false, op.dest(), op.sat())
}

#[allow(clippy::too_many_arguments)]
fn emit_fadd(
    context: &mut EmitterContext<'_>,
    fp_type: Instruction,
    src_a: OperandId,
    src_b: OperandId,
    rd: i32,
    negate_a: bool,
    negate_b: bool,
    absolute_a: bool,
    absolute_b: bool,
    saturate: bool,
    write_cc: bool,
) {
    let is_fp64 = fp_type == Instruction::FP64;

    let src_a = context.fp_abs_neg_t(src_a, absolute_a, negate_a, fp_type);
    let src_b = context.fp_abs_neg_t(src_b, absolute_b, negate_b, fp_type);

    let sum = context.fp_add_t(src_a, src_b, fp_type);
    let res = context.fp_saturate_cond_t(sum, saturate, fp_type);

    set_dest(context, res, rd, is_fp64);
    set_fp_zn_flags(context, res, write_cc, fp_type);
}

#[allow(clippy::too_many_arguments)]
fn emit_ffma(
    context: &mut EmitterContext<'_>,
    fp_type: Instruction,
    src_a: OperandId,
    src_b: OperandId,
    src_c: OperandId,
    rd: i32,
    negate_b: bool,
    negate_c: bool,
    saturate: bool,
    write_cc: bool,
    fmz: bool,
) {
    let is_fp64 = fp_type == Instruction::FP64;

    let src_b = context.fp_negate_cond_t(src_b, negate_b, fp_type);
    let src_c = context.fp_negate_cond_t(src_c, negate_c, fp_type);

    let res = context.fp_fused_multiply_add_t(src_a, src_b, src_c, fp_type);
    let res = fp_apply_fmz(context, fmz && !is_fp64, src_a, src_b, res, src_c);
    let res = context.fp_saturate_cond_t(res, saturate, fp_type);

    set_dest(context, res, rd, is_fp64);
    set_fp_zn_flags(context, res, write_cc, fp_type);
}

#[allow(clippy::too_many_arguments)]
fn emit_fmul(
    context: &mut EmitterContext<'_>,
    fp_type: Instruction,
    scale: MultiplyScale,
    mut src_a: OperandId,
    src_b: OperandId,
    rd: i32,
    negate_b: bool,
    saturate: bool,
    write_cc: bool,
    fmz: bool,
) {
    let is_fp64 = fp_type == Instruction::FP64;

    let src_b = context.fp_negate_cond_t(src_b, negate_b, fp_type);

    // .FMZ looks at the factors themselves, before the scale below is folded into src_a.
    let zero_factor = if fmz && !is_fp64 {
        Some(fp_fmz_zero_factor(context, src_a, src_b))
    } else {
        None
    };

    if scale != MultiplyScale::NO_SCALE {
        let scale_val = match scale {
            MultiplyScale::D2 => 0.5_f32,
            MultiplyScale::D4 => 0.25_f32,
            MultiplyScale::D8 => 0.125_f32,
            MultiplyScale::M2 => 2.0_f32,
            MultiplyScale::M4 => 4.0_f32,
            MultiplyScale::M8 => 8.0_f32,
            _ => 1.0_f32,
        };
        let mut scale_const = context.const_f32(scale_val);

        if scale_val == 1.0_f32 {
            context.log(&format!("Invalid FP multiply scale \"{}\".", scale.raw()));
        }

        if is_fp64 {
            scale_const = context.fp32_convert_to_fp64(scale_const);
        }

        src_a = context.fp_multiply_t(src_a, scale_const, fp_type);
    }

    let mut res = context.fp_multiply_t(src_a, src_b, fp_type);
    if let Some(zf) = zero_factor {
        let zero = context.const_f32(0.0);
        res = context.conditional_select(zf, zero, res);
    }
    res = context.fp_saturate_cond_t(res, saturate, fp_type);

    set_dest(context, res, rd, is_fp64);
    set_fp_zn_flags(context, res, write_cc, fp_type);
}

fn emit_hadd2_hmul2(
    context: &mut EmitterContext<'_>,
    swizzle: OFmt,
    src_a: [OperandId; 2],
    src_b: [OperandId; 2],
    is_add: bool,
    rd: i32,
    saturate: bool,
) -> XlateResult<()> {
    let mut res = [OperandId::NONE; 2];

    for index in 0..2 {
        let val = if is_add {
            context.fp_add(src_a[index], src_b[index])
        } else {
            context.fp_multiply(src_a[index], src_b[index])
        };
        res[index] = context.fp_saturate_cond_t(val, saturate, Instruction::FP32);
    }

    let packed = get_half_packed(context, swizzle, res, rd)?;
    let dest = get_dest(context, rd);
    context.copy(dest, packed);
    Ok(())
}

pub fn emit_hfma2(
    context: &mut EmitterContext<'_>,
    swizzle: OFmt,
    src_a: [OperandId; 2],
    src_b: [OperandId; 2],
    src_c: [OperandId; 2],
    rd: i32,
    saturate: bool,
) -> XlateResult<()> {
    let mut res = [OperandId::NONE; 2];

    for index in 0..2 {
        let fma = context.fp_fused_multiply_add(src_a[index], src_b[index], src_c[index]);
        res[index] = context.fp_saturate_cond_t(fma, saturate, Instruction::FP32);
    }

    let packed = get_half_packed(context, swizzle, res, rd)?;
    let dest = get_dest(context, rd);
    context.copy(dest, packed);
    Ok(())
}

// ============================================================================
// InstEmitFloatComparison.cs
// ============================================================================

pub fn emit_dset_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDsetR);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_reg(context, op.src_b(), true);
    emit_fset(
        context,
        op.f_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        op.b_val(),
        op.write_cc(),
        true,
        false,
    )
}

pub fn emit_dset_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDsetI);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_imm(context, imm20_to_float(op.imm20()), true);
    emit_fset(
        context,
        op.f_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        op.b_val(),
        op.write_cc(),
        true,
        false,
    )
}

pub fn emit_dset_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDsetC);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), true);
    emit_fset(
        context,
        op.f_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        op.b_val(),
        op.write_cc(),
        true,
        false,
    )
}

pub fn emit_dsetp_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDsetpR);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_reg(context, op.src_b(), true);
    emit_fsetp(
        context,
        op.f_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest_pred(),
        op.dest_pred_inv(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        true,
        false,
    )
}

pub fn emit_dsetp_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDsetpI);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_imm(context, imm20_to_float(op.imm20()), true);
    emit_fsetp(
        context,
        op.f_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest_pred(),
        op.dest_pred_inv(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        true,
        false,
    )
}

pub fn emit_dsetp_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDsetpC);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), true);
    emit_fsetp(
        context,
        op.f_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest_pred(),
        op.dest_pred_inv(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        true,
        false,
    )
}

pub fn emit_fcmp_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFcmpR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_fcmp(context, op.f_comp(), src_a, src_b, src_c, op.dest())
}

pub fn emit_fcmp_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFcmpI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_float(op.imm20()), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_fcmp(context, op.f_comp(), src_a, src_b, src_c, op.dest())
}

pub fn emit_fcmp_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFcmpC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_fcmp(context, op.f_comp(), src_a, src_b, src_c, op.dest())
}

pub fn emit_fcmp_rc(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFcmpRc);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_c(), false);
    let src_c = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_fcmp(context, op.f_comp(), src_a, src_b, src_c, op.dest())
}

pub fn emit_fset_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFsetR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    emit_fset(
        context,
        op.f_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        op.b_val(),
        op.write_cc(),
        false,
        op.ftz(),
    )
}

pub fn emit_fset_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFsetC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_fset(
        context,
        op.f_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        op.b_val(),
        op.write_cc(),
        false,
        op.ftz(),
    )
}

pub fn emit_fset_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFsetI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_float(op.imm20()), false);
    emit_fset(
        context,
        op.f_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        op.b_val(),
        op.write_cc(),
        false,
        op.ftz(),
    )
}

pub fn emit_fsetp_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFsetpR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    emit_fsetp(
        context,
        op.f_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest_pred(),
        op.dest_pred_inv(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        false,
        op.ftz(),
    )
}

pub fn emit_fsetp_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFsetpI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_float(op.imm20()), false);
    emit_fsetp(
        context,
        op.f_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest_pred(),
        op.dest_pred_inv(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        false,
        op.ftz(),
    )
}

pub fn emit_fsetp_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFsetpC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_fsetp(
        context,
        op.f_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest_pred(),
        op.dest_pred_inv(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        false,
        op.ftz(),
    )
}

pub fn emit_hset2_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHset2R);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), op.neg_a(), op.abs_a())?;
    let src_b = get_half_src_reg(context, op.b_swizzle(), op.src_b(), op.neg_b(), op.abs_b())?;
    emit_hset2(
        context,
        op.cmp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest(),
        op.bval(),
    )
}

pub fn emit_hset2_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHset2I);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), op.neg_a(), op.abs_a())?;
    let src_b = get_half_src_imm10(context, op.bimm_h0(), op.bimm_h1());
    emit_hset2(
        context,
        op.cmp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest(),
        op.bval(),
    )
}

pub fn emit_hset2_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHset2C);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), op.neg_a(), op.abs_a())?;
    let src_b = get_half_src_cbuf(
        context,
        HalfSwizzle::F32,
        op.cbuf_slot(),
        op.cbuf_offset(),
        op.neg_b(),
        false,
    )?;
    emit_hset2(
        context,
        op.cmp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest(),
        op.bval(),
    )
}

pub fn emit_hsetp2_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHsetp2R);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), op.neg_a(), op.abs_a())?;
    let src_b = get_half_src_reg(context, op.b_swizzle(), op.src_b(), op.neg_b(), op.abs_b())?;
    emit_hsetp2(
        context,
        op.f_comp2(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest_pred(),
        op.dest_pred_inv(),
        op.h_and(),
    )
}

pub fn emit_hsetp2_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHsetp2I);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), op.neg_a(), op.abs_a())?;
    let src_b = get_half_src_imm10(context, op.bimm_h0(), op.bimm_h1());
    emit_hsetp2(
        context,
        op.f_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest_pred(),
        op.dest_pred_inv(),
        op.h_and(),
    )
}

pub fn emit_hsetp2_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstHsetp2C);
    let src_a = get_half_src_reg(context, op.a_swizzle(), op.src_a(), op.neg_a(), op.abs_a())?;
    let src_b = get_half_src_cbuf(
        context,
        HalfSwizzle::F32,
        op.cbuf_slot(),
        op.cbuf_offset(),
        op.neg_b(),
        op.abs_b(),
    )?;
    emit_hsetp2(
        context,
        op.f_comp(),
        op.bop(),
        src_a,
        src_b,
        op.src_pred(),
        op.src_pred_inv(),
        op.dest_pred(),
        op.dest_pred_inv(),
        op.h_and(),
    )
}

fn emit_fcmp(
    context: &mut EmitterContext<'_>,
    cmp_op: FComp,
    src_a: OperandId,
    src_b: OperandId,
    src_c: OperandId,
    rd: i32,
) -> XlateResult<()> {
    let zero = context.const_f32(0.0);
    let cmp_res = get_fp_comparison(context, cmp_op, src_c, zero, Instruction::FP32)?;
    let res = context.conditional_select(cmp_res, src_a, src_b);
    let dest = get_dest(context, rd);
    context.copy(dest, res);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_fset(
    context: &mut EmitterContext<'_>,
    cmp_op: FComp,
    logic_op: BoolOp,
    src_a: OperandId,
    src_b: OperandId,
    src_pred: i32,
    src_pred_inv: bool,
    rd: i32,
    absolute_a: bool,
    absolute_b: bool,
    negate_a: bool,
    negate_b: bool,
    bool_float: bool,
    write_cc: bool,
    is_fp64: bool,
    ftz: bool,
) -> XlateResult<()> {
    let fp_type = if is_fp64 {
        Instruction::FP64
    } else {
        Instruction::FP32
    };

    let mut src_a = context.fp_abs_neg_t(src_a, absolute_a, negate_a, fp_type);
    let mut src_b = context.fp_abs_neg_t(src_b, absolute_b, negate_b, fp_type);

    if ftz && !is_fp64 {
        (src_a, src_b) = flush_denormal_for_compare(context, src_a, src_b, true);
    }

    let res = get_fp_comparison(context, cmp_op, src_a, src_b, fp_type)?;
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
        set_zn_flags(context, res, write_cc, false);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_fsetp(
    context: &mut EmitterContext<'_>,
    cmp_op: FComp,
    logic_op: BoolOp,
    src_a: OperandId,
    src_b: OperandId,
    src_pred: i32,
    src_pred_inv: bool,
    dest_pred: i32,
    dest_pred_inv: i32,
    absolute_a: bool,
    absolute_b: bool,
    negate_a: bool,
    negate_b: bool,
    is_fp64: bool,
    ftz: bool,
) -> XlateResult<()> {
    let fp_type = if is_fp64 {
        Instruction::FP64
    } else {
        Instruction::FP32
    };

    let mut src_a = context.fp_abs_neg_t(src_a, absolute_a, negate_a, fp_type);
    let mut src_b = context.fp_abs_neg_t(src_b, absolute_b, negate_b, fp_type);

    if ftz && !is_fp64 {
        (src_a, src_b) = flush_denormal_for_compare(context, src_a, src_b, true);
    }

    let p0_res = get_fp_comparison(context, cmp_op, src_a, src_b, fp_type)?;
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

#[allow(clippy::too_many_arguments)]
fn emit_hset2(
    context: &mut EmitterContext<'_>,
    cmp_op: FComp,
    logic_op: BoolOp,
    src_a: [OperandId; 2],
    src_b: [OperandId; 2],
    src_pred: i32,
    src_pred_inv: bool,
    rd: i32,
    bool_float: bool,
) -> XlateResult<()> {
    let r0 = get_fp_comparison(context, cmp_op, src_a[0], src_b[0], Instruction::FP32)?;
    let r1 = get_fp_comparison(context, cmp_op, src_a[1], src_b[1], Instruction::FP32)?;

    let pred = get_predicate(context, src_pred, src_pred_inv);

    let r0 = get_pred_logical_op(context, logic_op, r0, pred);
    let r1 = get_pred_logical_op(context, logic_op, r1, pred);

    if bool_float {
        let one0 = context.const_f32(1.0);
        let zero0 = context.const_i32(0);
        let f0 = context.conditional_select(r0, one0, zero0);
        let one1 = context.const_f32(1.0);
        let zero1 = context.const_i32(0);
        let f1 = context.conditional_select(r1, one1, zero1);

        let packed = context.pack_half_2x16(f0, f1);
        let dest = get_dest(context, rd);
        context.copy(dest, packed);
    } else {
        let mask = context.const_i32(0xffff);
        let low = context.bitwise_and(r0, mask);
        let c16 = context.const_i32(16);
        let high = context.shift_left(r1, c16);
        let packed = context.bitwise_or(low, high);
        let dest = get_dest(context, rd);
        context.copy(dest, packed);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_hsetp2(
    context: &mut EmitterContext<'_>,
    cmp_op: FComp,
    logic_op: BoolOp,
    src_a: [OperandId; 2],
    src_b: [OperandId; 2],
    src_pred: i32,
    src_pred_inv: bool,
    dest_pred: i32,
    dest_pred_inv: i32,
    h_and: bool,
) -> XlateResult<()> {
    let mut p0_res = get_fp_comparison(context, cmp_op, src_a[0], src_b[0], Instruction::FP32)?;
    let mut p1_res = get_fp_comparison(context, cmp_op, src_a[1], src_b[1], Instruction::FP32)?;

    if h_and {
        p0_res = context.bitwise_and(p0_res, p1_res);
        p1_res = context.bitwise_not(p0_res);
    }

    let pred = get_predicate(context, src_pred, src_pred_inv);

    p0_res = get_pred_logical_op(context, logic_op, p0_res, pred);
    p1_res = get_pred_logical_op(context, logic_op, p1_res, pred);

    let dp0 = context.register_parts(dest_pred, RegisterType::Predicate);
    context.copy(dp0, p0_res);
    let dp1 = context.register_parts(dest_pred_inv, RegisterType::Predicate);
    context.copy(dp1, p1_res);
    Ok(())
}

/// Emit an IEEE-754 floating-point comparison (`InstEmitFloatComparison.GetFPComparison`).
///
/// Includes Polar `nxnative:` optimization (`NX-067`): every unordered comparison except
/// `EQU` lowers to the negation of its complementary ordered comparison.
pub fn get_fp_comparison(
    context: &mut EmitterContext<'_>,
    cond: FComp,
    src_a: OperandId,
    src_b: OperandId,
    fp_type: Instruction,
) -> XlateResult<OperandId> {
    let a_non_nan = fp_type == Instruction::FP32 && is_non_nan_const_f32(context.arena, src_a);
    let b_non_nan = fp_type == Instruction::FP32 && is_non_nan_const_f32(context.arena, src_b);

    let is_unordered = (cond.raw() & FComp::NAN.raw()) != 0;
    let base_cond = FComp::from_u8(cond.raw() & !FComp::NAN.raw());

    let res = if cond == FComp::T {
        context.const_i32(ir_consts::TRUE)
    } else if cond == FComp::F {
        context.const_i32(ir_consts::FALSE)
    } else if cond == FComp::NAN || cond == FComp::NUM {
        let mut r = if a_non_nan && b_non_nan {
            context.const_i32(ir_consts::FALSE)
        } else if a_non_nan {
            context.is_nan_t(src_b, fp_type)
        } else if b_non_nan {
            context.is_nan_t(src_a, fp_type)
        } else {
            let na = context.is_nan_t(src_a, fp_type);
            let nb = context.is_nan_t(src_b, fp_type);
            context.bitwise_or(na, nb)
        };

        if cond == FComp::NUM {
            r = context.bitwise_not(r);
        }
        r
    } else if is_unordered && base_cond != FComp::EQ {
        // nxnative: (NX-067) every unordered comparison except EQU is the exact IEEE
        // negation of an ordered comparison (e.g. LTU === !(>=), NEU === !(==)), lowering
        // to 1 compare instead of cmp || isnan(a) || isnan(b).
        let negated_ordered = match base_cond {
            FComp::LT => Instruction::COMPARE_GREATER_OR_EQUAL,
            FComp::LE => Instruction::COMPARE_GREATER,
            FComp::GT => Instruction::COMPARE_LESS_OR_EQUAL,
            FComp::NE => Instruction::COMPARE_EQUAL,
            FComp::GE => Instruction::COMPARE_LESS,
            _ => {
                return Err(XlateError::Internal(format!(
                    "Unexpected condition \"{cond:?}\"."
                )));
            }
        };
        let local = context.local();
        let cmp = context.add(negated_ordered | fp_type, local, &[src_a, src_b]);
        context.bitwise_not(cmp)
    } else {
        let inst = match base_cond {
            FComp::LT => Instruction::COMPARE_LESS,
            FComp::EQ => Instruction::COMPARE_EQUAL,
            FComp::LE => Instruction::COMPARE_LESS_OR_EQUAL,
            FComp::GT => Instruction::COMPARE_GREATER,
            FComp::NE => Instruction::COMPARE_NOT_EQUAL,
            FComp::GE => Instruction::COMPARE_GREATER_OR_EQUAL,
            _ => {
                return Err(XlateError::Internal(format!(
                    "Unexpected condition \"{cond:?}\"."
                )));
            }
        };
        let local = context.local();
        let mut r = context.add(inst | fp_type, local, &[src_a, src_b]);

        if is_unordered {
            if !a_non_nan {
                let na = context.is_nan_t(src_a, fp_type);
                r = context.bitwise_or(r, na);
            }
            if !b_non_nan {
                let nb = context.is_nan_t(src_b, fp_type);
                r = context.bitwise_or(r, nb);
            }
        }
        r
    };

    Ok(res)
}

// ============================================================================
// InstEmitFloatMinMax.cs
// ============================================================================

pub fn emit_dmnmx_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDmnmxR);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_reg(context, op.src_b(), true);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());
    emit_fmnmx(
        context,
        src_a,
        src_b,
        src_pred,
        op.dest(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        op.write_cc(),
        true,
    );
    Ok(())
}

pub fn emit_dmnmx_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDmnmxI);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_imm(context, imm20_to_float(op.imm20()), true);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());
    emit_fmnmx(
        context,
        src_a,
        src_b,
        src_pred,
        op.dest(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        op.write_cc(),
        true,
    );
    Ok(())
}

pub fn emit_dmnmx_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstDmnmxC);
    let src_a = get_src_reg(context, op.src_a(), true);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), true);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());
    emit_fmnmx(
        context,
        src_a,
        src_b,
        src_pred,
        op.dest(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        op.write_cc(),
        true,
    );
    Ok(())
}

pub fn emit_fmnmx_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFmnmxR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());
    emit_fmnmx(
        context,
        src_a,
        src_b,
        src_pred,
        op.dest(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        op.write_cc(),
        false,
    );
    Ok(())
}

pub fn emit_fmnmx_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFmnmxI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_float(op.imm20()), false);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());
    emit_fmnmx(
        context,
        src_a,
        src_b,
        src_pred,
        op.dest(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        op.write_cc(),
        false,
    );
    Ok(())
}

pub fn emit_fmnmx_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFmnmxC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());
    emit_fmnmx(
        context,
        src_a,
        src_b,
        src_pred,
        op.dest(),
        op.abs_a(),
        op.abs_b(),
        op.neg_a(),
        op.neg_b(),
        op.write_cc(),
        false,
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_fmnmx(
    context: &mut EmitterContext<'_>,
    src_a: OperandId,
    src_b: OperandId,
    src_pred: OperandId,
    rd: i32,
    absolute_a: bool,
    absolute_b: bool,
    negate_a: bool,
    negate_b: bool,
    write_cc: bool,
    is_fp64: bool,
) {
    let fp_type = if is_fp64 {
        Instruction::FP64
    } else {
        Instruction::FP32
    };

    let src_a = context.fp_abs_neg_t(src_a, absolute_a, negate_a, fp_type);
    let src_b = context.fp_abs_neg_t(src_b, absolute_b, negate_b, fp_type);

    let res = if is_fp64 {
        let min_v = context.fp_minimum_t(src_a, src_b, fp_type);
        let max_v = context.fp_maximum_t(src_a, src_b, fp_type);
        context.conditional_select(src_pred, min_v, max_v)
    } else {
        fp_min_max(context, src_pred, src_a, src_b)
    };

    set_dest(context, res, rd, is_fp64);
    set_fp_zn_flags(context, res, write_cc, fp_type);
}

// ============================================================================
// InstEmitMultifunction.cs
// ============================================================================

pub fn emit_rro_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstRroR);
    let src = get_src_reg(context, op.src_b(), false);
    emit_rro(context, src, op.dest(), op.abs_b(), op.neg_b());
    Ok(())
}

pub fn emit_rro_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstRroI);
    let src = get_src_imm(context, imm20_to_float(op.imm20()), false);
    emit_rro(context, src, op.dest(), op.abs_b(), op.neg_b());
    Ok(())
}

pub fn emit_rro_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstRroC);
    let src = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_rro(context, src, op.dest(), op.abs_b(), op.neg_b());
    Ok(())
}

pub fn emit_mufu(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstMufu);
    let src = get_src_reg(context, op.src_a(), false);
    let mut res = context.fp_abs_neg(src, op.abs_a(), op.neg_a());

    match op.mufu_op() {
        MufuOp::COS => res = context.fp_cosine(res),
        MufuOp::SIN => res = context.fp_sine(res),
        MufuOp::EX2 => res = context.fp_exponent_b2(res),
        MufuOp::LG2 => res = context.fp_logarithm_b2(res),
        MufuOp::RCP => res = context.fp_reciprocal(res),
        MufuOp::RSQ => res = context.fp_reciprocal_square_root(res),
        MufuOp::RCP64H => {
            let zero = context.const_i32(0);
            res = context.pack_double_2x32(zero, res);
            let rcp = context.fp_reciprocal_t(res, Instruction::FP64);
            res = context.unpack_double_2x32_high(rcp);
        }
        MufuOp::RSQ64H => {
            let zero = context.const_i32(0);
            res = context.pack_double_2x32(zero, res);
            let rsq = context.fp_reciprocal_square_root_t(res, Instruction::FP64);
            res = context.unpack_double_2x32_high(rsq);
        }
        MufuOp::SQRT => res = context.fp_square_root(res),
        other => {
            context.log(&format!("Invalid MUFU operation \"{}\".", other.raw()));
        }
    }

    let sat = context.fp_saturate_cond_t(res, op.sat(), Instruction::FP32);
    let dest = get_dest(context, op.dest());
    context.copy(dest, sat);
    Ok(())
}

fn emit_rro(context: &mut EmitterContext<'_>, src_b: OperandId, rd: i32, abs_b: bool, neg_b: bool) {
    // Range reduction operator: translated as a move (with abs/neg modifiers) because it
    // precedes a matching MUFU instruction.
    let val = context.fp_abs_neg(src_b, abs_b, neg_b);
    let dest = get_dest(context, rd);
    context.copy(dest, val);
}
