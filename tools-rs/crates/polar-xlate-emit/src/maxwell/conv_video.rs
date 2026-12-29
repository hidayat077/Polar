// SPDX-License-Identifier: MIT
//! Maxwell type conversion (F2F/F2I/I2F/I2I) and video ALU (VMAD/VMNMX/VSETP) emitters.
//!
//! Ported 1:1 from:
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitConversion.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitVideoArithmetic.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitVideoMinMax.cs`

use polar_xlate_decoders::inst_decoders::{
    AvgMode, ByteSel, DstFmt, HalfSwizzle, IDstFmt, ISrcDstFmt, ISrcFmt, InstF2fC, InstF2fI,
    InstF2fR, InstF2iC, InstF2iI, InstF2iR, InstI2fC, InstI2fI, InstI2fR, InstI2iC, InstI2iI,
    InstI2iR, InstVmad, InstVmnmx, InstVsetp, IntegerRound, RoundMode2, VectorSelect, VideoOp,
    VideoScale,
};
use polar_xlate_ir::{Instruction, OperandId, RegisterType, XlateError, XlateResult};

use super::core::{
    add_with_carry, extend, get_dest, get_dest2, get_half_unpacked, get_int_max_dst,
    get_int_max_src_dst, get_int_min_dst, get_int_min_src_dst, get_pred_logical_op, get_predicate,
    get_src_cbuf, get_src_imm, get_src_reg, imm20_to_float, imm20_to_sint, negate_long,
    set_zn_flags,
};
use super::int_ops::get_int_comparison;
use crate::EmitterContext;

// ============================================================================
// InstEmitConversion.cs
// ============================================================================

pub fn emit_f2f_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstF2fR);
    let src = unpack_reg(context, op.src_fmt(), op.sh(), op.src_b())?;
    emit_f2f(
        context,
        op.src_fmt(),
        op.dst_fmt(),
        op.round_mode(),
        src,
        op.dest(),
        op.abs_b(),
        op.neg_b(),
        op.sat(),
    );
    Ok(())
}

pub fn emit_f2f_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstF2fI);
    let src = unpack_imm(context, op.src_fmt(), op.sh(), imm20_to_float(op.imm20()))?;
    emit_f2f(
        context,
        op.src_fmt(),
        op.dst_fmt(),
        op.round_mode(),
        src,
        op.dest(),
        op.abs_b(),
        op.neg_b(),
        op.sat(),
    );
    Ok(())
}

pub fn emit_f2f_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstF2fC);
    let src = unpack_cbuf(
        context,
        op.src_fmt(),
        op.sh(),
        op.cbuf_slot(),
        op.cbuf_offset(),
    )?;
    emit_f2f(
        context,
        op.src_fmt(),
        op.dst_fmt(),
        op.round_mode(),
        src,
        op.dest(),
        op.abs_b(),
        op.neg_b(),
        op.sat(),
    );
    Ok(())
}

pub fn emit_f2i_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstF2iR);
    let src = unpack_reg(context, op.src_fmt(), op.sh(), op.src_b())?;
    emit_f2i(
        context,
        op.src_fmt(),
        op.i_dst_fmt(),
        op.round_mode(),
        src,
        op.dest(),
        op.abs_b(),
        op.neg_b(),
    )
}

pub fn emit_f2i_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstF2iI);
    let src = unpack_imm(context, op.src_fmt(), op.sh(), imm20_to_float(op.imm20()))?;
    emit_f2i(
        context,
        op.src_fmt(),
        op.i_dst_fmt(),
        op.round_mode(),
        src,
        op.dest(),
        op.abs_b(),
        op.neg_b(),
    )
}

pub fn emit_f2i_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstF2iC);
    let src = unpack_cbuf(
        context,
        op.src_fmt(),
        op.sh(),
        op.cbuf_slot(),
        op.cbuf_offset(),
    )?;
    emit_f2i(
        context,
        op.src_fmt(),
        op.i_dst_fmt(),
        op.round_mode(),
        src,
        op.dest(),
        op.abs_b(),
        op.neg_b(),
    )
}

pub fn emit_i2f_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstI2fR);
    let src = get_src_reg(context, op.src_b(), false);
    emit_i2f(
        context,
        op.i_src_fmt(),
        op.dst_fmt(),
        src,
        op.byte_sel(),
        op.dest(),
        op.abs_b(),
        op.neg_b(),
    );
    Ok(())
}

pub fn emit_i2f_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstI2fI);
    let src = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    emit_i2f(
        context,
        op.i_src_fmt(),
        op.dst_fmt(),
        src,
        op.byte_sel(),
        op.dest(),
        op.abs_b(),
        op.neg_b(),
    );
    Ok(())
}

pub fn emit_i2f_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstI2fC);
    let src = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_i2f(
        context,
        op.i_src_fmt(),
        op.dst_fmt(),
        src,
        op.byte_sel(),
        op.dest(),
        op.abs_b(),
        op.neg_b(),
    );
    Ok(())
}

pub fn emit_i2i_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstI2iR);
    let src = get_src_reg(context, op.src_b(), false);
    emit_i2i(
        context,
        op.i_src_fmt(),
        op.i_dst_fmt(),
        src,
        op.byte_sel(),
        op.dest(),
        op.abs_b(),
        op.neg_b(),
        op.sat(),
        op.write_cc(),
    )
}

pub fn emit_i2i_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstI2iI);
    let src = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    emit_i2i(
        context,
        op.i_src_fmt(),
        op.i_dst_fmt(),
        src,
        op.byte_sel(),
        op.dest(),
        op.abs_b(),
        op.neg_b(),
        op.sat(),
        op.write_cc(),
    )
}

pub fn emit_i2i_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstI2iC);
    let src = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_i2i(
        context,
        op.i_src_fmt(),
        op.i_dst_fmt(),
        src,
        op.byte_sel(),
        op.dest(),
        op.abs_b(),
        op.neg_b(),
        op.sat(),
        op.write_cc(),
    )
}

#[inline]
const fn to_inst_fp_type(ty: DstFmt) -> Instruction {
    if ty.raw() == DstFmt::F64.raw() {
        Instruction::FP64
    } else {
        Instruction::FP32
    }
}

#[allow(clippy::too_many_arguments)]
pub fn emit_f2f(
    context: &mut EmitterContext<'_>,
    src_type: DstFmt,
    dst_type: DstFmt,
    rounding_mode: IntegerRound,
    src: OperandId,
    rd: i32,
    absolute: bool,
    negate: bool,
    saturate: bool,
) {
    let src_fp = to_inst_fp_type(src_type);
    let mut src_b = context.fp_abs_neg_t(src, absolute, negate, src_fp);

    if src_type == dst_type {
        src_b = match rounding_mode {
            IntegerRound::ROUND => context.fp_round_t(src_b, src_fp),
            IntegerRound::FLOOR => context.fp_floor_t(src_b, src_fp),
            IntegerRound::CEIL => context.fp_ceiling_t(src_b, src_fp),
            IntegerRound::TRUNC => context.fp_truncate_t(src_b, src_fp),
            _ => src_b,
        };
    }

    // FP16 operations are performed directly as FP32; only FP32 <-> FP64 need conversion.
    if src_type == DstFmt::F32 && dst_type == DstFmt::F64 {
        src_b = context.fp32_convert_to_fp64(src_b);
    } else if src_type == DstFmt::F64 && dst_type == DstFmt::F32 {
        src_b = context.fp64_convert_to_fp32(src_b);
    }

    let dst_fp = to_inst_fp_type(dst_type);
    src_b = context.fp_saturate_cond_t(src_b, saturate, dst_fp);

    write_fp(context, dst_type, src_b, rd);

    // TODO: CC.
}

#[allow(clippy::too_many_arguments)]
pub fn emit_f2i(
    context: &mut EmitterContext<'_>,
    src_type: DstFmt,
    dst_type: IDstFmt,
    rounding_mode: RoundMode2,
    src: OperandId,
    rd: i32,
    absolute: bool,
    negate: bool,
) -> XlateResult<()> {
    if dst_type == IDstFmt::U64 {
        context.log("Unimplemented 64-bits F2I.");
    }

    let fp_type = to_inst_fp_type(src_type);
    let is_signed_int =
        dst_type == IDstFmt::S16 || dst_type == IDstFmt::S32 || dst_type == IDstFmt::S64;
    let is_small_int = dst_type == IDstFmt::U16 || dst_type == IDstFmt::S16;

    let mut src_b = context.fp_abs_neg_t(src, absolute, negate, fp_type);

    src_b = match rounding_mode {
        RoundMode2::ROUND => context.fp_round_t(src_b, fp_type),
        RoundMode2::FLOOR => context.fp_floor_t(src_b, fp_type),
        RoundMode2::CEIL => context.fp_ceiling_t(src_b, fp_type),
        RoundMode2::TRUNC => context.fp_truncate_t(src_b, fp_type),
        _ => src_b,
    };

    if !is_signed_int {
        // Negative float to uint cast is undefined, so clamp to >= 0 before conversion.
        let c0 = if src_type == DstFmt::F64 {
            context.pack_double_2x32_const(0.0)
        } else {
            context.const_f32(0.0)
        };
        src_b = context.fp_maximum_t(src_b, c0, fp_type);
    }

    src_b = if src_type == DstFmt::F64 {
        if is_signed_int {
            context.fp64_convert_to_s32(src_b)
        } else {
            context.fp64_convert_to_u32(src_b)
        }
    } else if is_signed_int {
        context.fp32_convert_to_s32(src_b)
    } else {
        context.fp32_convert_to_u32(src_b)
    };

    if is_small_int {
        let min = get_int_min_dst(dst_type)? as i32;
        let max = get_int_max_dst(dst_type)? as i32;
        let c_min = context.const_i32(min);
        let c_max = context.const_i32(max);
        src_b = if is_signed_int {
            context.iclamp_s32(src_b, c_min, c_max)
        } else {
            context.iclamp_u32(src_b, c_min, c_max)
        };
    }

    let dest = get_dest(context, rd);
    context.copy(dest, src_b);

    // TODO: CC.
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn emit_i2f(
    context: &mut EmitterContext<'_>,
    src_type: ISrcFmt,
    dst_type: DstFmt,
    src: OperandId,
    byte_selection: ByteSel,
    rd: i32,
    absolute: bool,
    negate: bool,
) {
    let is_signed_int = src_type == ISrcFmt::S8
        || src_type == ISrcFmt::S16
        || src_type == ISrcFmt::S32
        || src_type == ISrcFmt::S64;
    let is_small_int = src_type == ISrcFmt::U16
        || src_type == ISrcFmt::S16
        || src_type == ISrcFmt::U8
        || src_type == ISrcFmt::S8;

    // TODO: Handle S/U64.
    let mut src_b = context.iabs_neg(src, absolute, negate);

    if is_small_int {
        let size = if src_type == ISrcFmt::U16 || src_type == ISrcFmt::S16 {
            16
        } else {
            8
        };
        let off = context.const_i32(i32::from(byte_selection.raw()) * 8);
        let sz = context.const_i32(size);
        src_b = if is_signed_int {
            context.bitfield_extract_s32(src_b, off, sz)
        } else {
            context.bitfield_extract_u32(src_b, off, sz)
        };
    }

    src_b = if dst_type == DstFmt::F64 {
        if is_signed_int {
            context.iconvert_s32_to_fp64(src_b)
        } else {
            context.iconvert_u32_to_fp64(src_b)
        }
    } else if is_signed_int {
        context.iconvert_s32_to_fp32(src_b)
    } else {
        context.iconvert_u32_to_fp32(src_b)
    };

    write_fp(context, dst_type, src_b, rd);

    // TODO: CC.
}

#[allow(clippy::too_many_arguments)]
fn emit_i2i(
    context: &mut EmitterContext<'_>,
    src_type: ISrcDstFmt,
    dst_type: ISrcDstFmt,
    mut src: OperandId,
    byte_selection: ByteSel,
    rd: i32,
    absolute: bool,
    negate: bool,
    saturate: bool,
    write_cc: bool,
) -> XlateResult<()> {
    if (src_type.raw() & !ISrcDstFmt::S8.raw()) > ISrcDstFmt::U32.raw()
        || (dst_type.raw() & !ISrcDstFmt::S8.raw()) > ISrcDstFmt::U32.raw()
    {
        context.log("Invalid I2I encoding.");
        return Ok(());
    }

    let src_is_signed_int =
        src_type == ISrcDstFmt::S8 || src_type == ISrcDstFmt::S16 || src_type == ISrcDstFmt::S32;
    let dst_is_signed_int =
        dst_type == ISrcDstFmt::S8 || dst_type == ISrcDstFmt::S16 || dst_type == ISrcDstFmt::S32;
    let src_is_small_int = src_type == ISrcDstFmt::U16
        || src_type == ISrcDstFmt::S16
        || src_type == ISrcDstFmt::U8
        || src_type == ISrcDstFmt::S8;

    if src_is_small_int {
        let size = if src_type == ISrcDstFmt::U16 || src_type == ISrcDstFmt::S16 {
            16
        } else {
            8
        };
        let off = context.const_i32(i32::from(byte_selection.raw()) * 8);
        let sz = context.const_i32(size);
        src = if src_is_signed_int {
            context.bitfield_extract_s32(src, off, sz)
        } else {
            context.bitfield_extract_u32(src, off, sz)
        };
    }

    src = context.iabs_neg(src, absolute, negate);

    if saturate {
        let min = get_int_min_src_dst(dst_type)? as i32;
        let max = get_int_max_src_dst(dst_type)? as i32;
        let c_min = context.const_i32(min);
        let c_max = context.const_i32(max);
        src = if dst_is_signed_int {
            context.iclamp_s32(src, c_min, c_max)
        } else {
            context.iclamp_u32(src, c_min, c_max)
        };
    }

    let dest = get_dest(context, rd);
    context.copy(dest, src);
    set_zn_flags(context, src, write_cc, false);
    Ok(())
}

fn unpack_reg(
    context: &mut EmitterContext<'_>,
    float_type: DstFmt,
    h: bool,
    reg: i32,
) -> XlateResult<OperandId> {
    if float_type == DstFmt::F32 {
        Ok(get_src_reg(context, reg, false))
    } else if float_type == DstFmt::F16 {
        let src = get_src_reg(context, reg, false);
        let pair = get_half_unpacked(context, src, HalfSwizzle::F16)?;
        Ok(pair[usize::from(h)])
    } else if float_type == DstFmt::F64 {
        Ok(get_src_reg(context, reg, true))
    } else {
        Err(XlateError::Internal(format!(
            "Invalid floating point type \"{float_type:?}\"."
        )))
    }
}

fn unpack_cbuf(
    context: &mut EmitterContext<'_>,
    float_type: DstFmt,
    h: bool,
    cbuf_slot: i32,
    cbuf_offset: i32,
) -> XlateResult<OperandId> {
    if float_type == DstFmt::F32 {
        Ok(get_src_cbuf(context, cbuf_slot, cbuf_offset, false))
    } else if float_type == DstFmt::F16 {
        let src = get_src_cbuf(context, cbuf_slot, cbuf_offset, false);
        let pair = get_half_unpacked(context, src, HalfSwizzle::F16)?;
        Ok(pair[usize::from(h)])
    } else if float_type == DstFmt::F64 {
        Ok(get_src_cbuf(context, cbuf_slot, cbuf_offset, true))
    } else {
        Err(XlateError::Internal(format!(
            "Invalid floating point type \"{float_type:?}\"."
        )))
    }
}

fn unpack_imm(
    context: &mut EmitterContext<'_>,
    float_type: DstFmt,
    h: bool,
    imm: i32,
) -> XlateResult<OperandId> {
    if float_type == DstFmt::F32 {
        Ok(get_src_imm(context, imm, false))
    } else if float_type == DstFmt::F16 {
        let src = get_src_imm(context, imm, false);
        let pair = get_half_unpacked(context, src, HalfSwizzle::F16)?;
        Ok(pair[usize::from(h)])
    } else if float_type == DstFmt::F64 {
        Ok(get_src_imm(context, imm, true))
    } else {
        Err(XlateError::Internal(format!(
            "Invalid floating point type \"{float_type:?}\"."
        )))
    }
}

fn write_fp(context: &mut EmitterContext<'_>, ty: DstFmt, src_b: OperandId, rd: i32) {
    let dest = get_dest(context, rd);

    if ty == DstFmt::F32 {
        context.copy(dest, src_b);
    } else if ty == DstFmt::F16 {
        let zero = context.const_f32(0.0);
        let packed = context.pack_half_2x16(src_b, zero);
        context.copy(dest, packed);
    } else {
        let dest2 = get_dest2(context, rd);
        let lo = context.unpack_double_2x32_low(src_b);
        context.copy(dest, lo);
        let hi = context.unpack_double_2x32_high(src_b);
        context.copy(dest2, hi);
    }
}

// ============================================================================
// InstEmitVideoArithmetic.cs
// ============================================================================

pub fn emit_vmad(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstVmad);

    let a_signed = (op.a_select().raw() & VectorSelect::S8_B0.raw()) != 0;
    let b_signed = (op.b_select().raw() & VectorSelect::S8_B0.raw()) != 0;

    let raw_a = get_src_reg(context, op.src_a(), false);
    let src_a = extend(context, raw_a, op.a_select());
    let raw_c = get_src_reg(context, op.src_c(), false);
    let src_c = context.inegate_cond(raw_c, op.avg_mode() == AvgMode::NEG_B);

    let src_b = if op.b_video() {
        let raw_b = get_src_reg(context, op.src_b(), false);
        extend(context, raw_b, op.b_select())
    } else {
        let mut imm = op.imm16();
        if b_signed {
            imm = imm.wrapping_shl(16) >> 16;
        }
        context.const_i32(imm)
    };

    let mut product_low = context.imultiply(src_a, src_b);
    let mut product_high = if a_signed == b_signed {
        if a_signed {
            context.multiply_high_s32(src_a, src_b)
        } else {
            context.multiply_high_u32(src_a, src_b)
        }
    } else {
        let temp = if a_signed {
            let c31 = context.const_i32(31);
            let sign = context.shift_right_s32(src_a, c31);
            context.imultiply(src_b, sign)
        } else {
            let c31 = context.const_i32(31);
            let sign = context.shift_right_s32(src_b, c31);
            context.imultiply(src_a, sign)
        };
        let mul_hi = context.multiply_high_u32(src_a, src_b);
        context.iadd(temp, mul_hi)
    };

    if op.avg_mode() == AvgMode::NEG_A {
        (product_low, product_high) = negate_long(context, product_low, product_high);
    }

    let (mut res_low, sum_carry) = add_with_carry(context, product_low, src_c);
    let mut res_high = context.iadd(product_high, sum_carry);

    if op.avg_mode() == AvgMode::PLUS_ONE {
        let c1 = context.const_i32(1);
        let (new_low, po_carry) = add_with_carry(context, res_low, c1);
        res_low = new_low;
        res_high = context.iadd(res_high, po_carry);
    }

    let res_signed = op.a_select() == VectorSelect::S32
        || op.b_select() == VectorSelect::S32
        || op.avg_mode() == AvgMode::NEG_B
        || op.avg_mode() == AvgMode::NEG_A;

    let shift = match op.video_scale() {
        VideoScale::SHR7 => 7,
        VideoScale::SHR15 => 15,
        _ => 0,
    };

    if shift != 0 {
        // Low = (Low >> Shift) | (High << (32 - Shift)); High >>= Shift
        let c_shift_lo = context.const_i32(shift);
        res_low = context.shift_right_u32(res_low, c_shift_lo);
        let c_inv = context.const_i32(32 - shift);
        let hi_part = context.shift_left(res_high, c_inv);
        res_low = context.bitwise_or(res_low, hi_part);
        let c_shift_hi = context.const_i32(shift);
        res_high = if res_signed {
            context.shift_right_s32(res_high, c_shift_hi)
        } else {
            context.shift_right_u32(res_high, c_shift_hi)
        };
    }

    let mut res = res_low;

    if op.sat() {
        let c31_hi = context.const_i32(31);
        let sign = context.shift_right_s32(res_high, c31_hi);

        if res_signed {
            let c31_lo = context.const_i32(31);
            let lo_sign = context.shift_right_s32(res_low, c31_lo);
            let overflow = context.icompare_not_equal(res_high, lo_sign);
            let c_min = context.const_i32(i32::MIN);
            let c_max = context.const_i32(i32::MAX);
            let clamp_val = context.conditional_select(sign, c_min, c_max);
            res = context.conditional_select(overflow, clamp_val, res_low);
        } else {
            let c0 = context.const_i32(0);
            let overflow = context.icompare_not_equal(res_high, c0);
            let not_sign = context.bitwise_not(sign);
            res = context.conditional_select(overflow, not_sign, res_low);
        }
    }

    let dest = get_dest(context, op.dest());
    context.copy(dest, res);

    // TODO: CC.
    Ok(())
}

// ============================================================================
// InstEmitVideoMinMax.cs
// ============================================================================

pub fn emit_vmnmx(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstVmnmx);

    let raw_a = get_src_reg(context, op.src_a(), false);
    let src_a = extend(context, raw_a, op.a_select());
    let src_c = get_src_reg(context, op.src_c(), false);

    let a_signed = (op.a_select().raw() & VectorSelect::S8_B0.raw()) != 0;
    let b_signed = (op.b_select().raw() & VectorSelect::S8_B0.raw()) != 0;

    let src_b = if op.b_video() {
        let raw_b = get_src_reg(context, op.src_b(), false);
        extend(context, raw_b, op.b_select())
    } else {
        let mut imm = op.imm16();
        if b_signed {
            imm = imm.wrapping_shl(16) >> 16;
        }
        context.const_i32(imm)
    };

    let (mut res, res_signed) = if a_signed != b_signed {
        let res_signed = !op.mn();
        let mut r = if op.mn() {
            context.imaximum_u32(src_a, src_b)
        } else {
            context.iminimum_s32(src_a, src_b)
        };

        if a_signed {
            let c0 = context.const_i32(0);
            let is_b_gt_int_max = context.icompare_less(src_b, c0);
            r = context.conditional_select(is_b_gt_int_max, src_b, r);
        } else {
            let c0 = context.const_i32(0);
            let is_a_gt_int_max = context.icompare_less(src_a, c0);
            r = context.conditional_select(is_a_gt_int_max, src_a, r);
        }
        (r, res_signed)
    } else {
        let res_signed = a_signed;
        let r = if op.mn() {
            if res_signed {
                context.imaximum_s32(src_a, src_b)
            } else {
                context.imaximum_u32(src_a, src_b)
            }
        } else if res_signed {
            context.iminimum_s32(src_a, src_b)
        } else {
            context.iminimum_u32(src_a, src_b)
        };
        (r, res_signed)
    };

    if op.sat() {
        if op.d_format() && !res_signed {
            let c_max = context.const_i32(i32::MAX);
            res = context.iminimum_u32(res, c_max);
        } else if !op.d_format() && res_signed {
            let c0 = context.const_i32(0);
            res = context.imaximum_s32(res, c0);
        }
    }

    match op.video_op() {
        VideoOp::ACC => res = context.iadd(res, src_c),
        VideoOp::MAX => {
            res = if op.d_format() {
                context.imaximum_s32(res, src_c)
            } else {
                context.imaximum_u32(res, src_c)
            };
        }
        VideoOp::MIN => {
            res = if op.d_format() {
                context.iminimum_s32(res, src_c)
            } else {
                context.iminimum_u32(res, src_c)
            };
        }
        VideoOp::MRG16H => {
            let c16_a = context.const_i32(16);
            let c16_b = context.const_i32(16);
            res = context.bitfield_insert(src_c, res, c16_a, c16_b);
        }
        VideoOp::MRG16L => {
            let c0 = context.const_i32(0);
            let c16 = context.const_i32(16);
            res = context.bitfield_insert(src_c, res, c0, c16);
        }
        VideoOp::MRG8B0 => {
            let c0 = context.const_i32(0);
            let c8 = context.const_i32(8);
            res = context.bitfield_insert(src_c, res, c0, c8);
        }
        VideoOp::MRG8B2 => {
            let c16 = context.const_i32(16);
            let c8 = context.const_i32(8);
            res = context.bitfield_insert(src_c, res, c16, c8);
        }
        _ => {}
    }

    let dest = get_dest(context, op.dest());
    context.copy(dest, res);
    Ok(())
}

pub fn emit_vsetp(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstVsetp);

    let raw_a = get_src_reg(context, op.src_a(), false);
    let src_a = extend(context, raw_a, op.a_select());

    let signed_a = (op.a_select().raw() & VectorSelect::S8_B0.raw()) != 0;
    let signed_b = (op.b_select().raw() & VectorSelect::S8_B0.raw()) != 0;

    let src_b = if op.b_video() {
        let raw_b = get_src_reg(context, op.src_b(), false);
        extend(context, raw_b, op.b_select())
    } else {
        let mut imm = op.imm16();
        if signed_b {
            imm = imm.wrapping_shl(16) >> 16;
        }
        context.const_i32(imm)
    };

    let p0_res = if signed_a != signed_b {
        let a32 = (op.a_select().raw() & !VectorSelect::S8_B0.raw()) == VectorSelect::U32.raw();
        let b32 = (op.b_select().raw() & !VectorSelect::S8_B0.raw()) == VectorSelect::U32.raw();

        if !a32 && !b32 {
            // Both values are extended small integers and always fit in S32.
            get_int_comparison(context, op.v_comp(), src_a, src_b, true, false)?
        } else {
            // TODO: Mismatching sign case.
            context.const_i32(0)
        }
    } else {
        get_int_comparison(context, op.v_comp(), src_a, src_b, signed_a, false)?
    };

    let p1_res = context.bitwise_not(p0_res);
    let pred = get_predicate(context, op.src_pred(), op.src_pred_inv());

    let p0_res = get_pred_logical_op(context, op.bool_op(), p0_res, pred);
    let p1_res = get_pred_logical_op(context, op.bool_op(), p1_res, pred);

    let dp0 = context.register_parts(op.dest_pred(), RegisterType::Predicate);
    context.copy(dp0, p0_res);
    let dp1 = context.register_parts(op.dest_pred_inv(), RegisterType::Predicate);
    context.copy(dp1, p1_res);
    Ok(())
}
