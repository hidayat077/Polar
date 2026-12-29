// SPDX-License-Identifier: MIT
//! Ampere SM86 ALU, conversion, packed-half, move, integer, bitwise, predicate, and warp emitters.
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Instructions/InstEmitAmpereAlu.cs` (including `NX-055`
//! `AGuardCull` `0x80d`, `APixelCovered` `0x925`, `F2IP`, `I2F`/`F2F` directed rounding,
//! `F2I64`/`I2F64`, half-pair ops, uniform datapath, and bindless constant loads).

use polar_xlate_decoders::inst_decoders::{
    BoolOp, ByteSel, DstFmt, FComp, IComp, IDstFmt, ISrcFmt, IntegerRound, LsSize, PMode,
    RoundMode, RoundMode2, SReg, ShflMode, VoteMode,
};
use polar_xlate_decoders::{AmpereOp, AmpereTable};
use polar_xlate_ir::{
    ir_consts, register_consts, Instruction, IoVariable, OperandId, RegisterType, ShaderStage,
    StorageKind, XlateResult,
};

use super::{
    a_alu_srcs, a_bindless_constant, a_dest_reg, a_double, a_fail, a_float, a_get, a_get_high,
    a_gpr, a_indexed_bank, a_int, a_map_c0, a_one, a_pred, a_pred_reg, a_rd, a_second, a_set,
    a_set_pred, a_set_pred_pair, a_uniform, curr_ampere_op, AKind, ASrc,
};
use crate::maxwell::bitwise::{emit_prmt_value, lop3_from_truth_table};
use crate::maxwell::conv_video::{
    emit_f2f as emit_mx_f2f, emit_f2i as emit_mx_f2i, emit_i2f as emit_mx_i2f,
};
use crate::maxwell::core::{
    flush_denormal_for_compare, fp_apply_fmz, fp_min_max, get_pred_logical_op, set_dest,
};
use crate::maxwell::float_ops::get_fp_comparison;
use crate::maxwell::int_ops::get_int_comparison;
use crate::maxwell::memory::{emit_load_constant, extract_small_int, get_bit_offset};
use crate::maxwell::move_pred::{emit_p2r as emit_mx_p2r, emit_r2p as emit_mx_r2p, emit_sreg};
use crate::maxwell::warp_barrier::{emit_ballot, emit_vote_op};
use crate::EmitterContext;

// ============================================================================
// Float (FP32)
// ============================================================================

pub fn emit_fadd(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, b) = a_second(context, x, false, true, true)?;

    let fa = a_float(context, a, Instruction::FP32)?;
    let fb = a_float(context, b, Instruction::FP32)?;
    let res = context.fp_add(fa, fb);
    let sat = context.fp_saturate_cond_t(res, x.bit(77), Instruction::FP32);

    a_set(context, x, sat, false);
    Ok(())
}

pub fn emit_fmul(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, b) = a_second(context, x, false, true, true)?;

    let fa = a_float(context, a, Instruction::FP32)?;
    let fb = a_float(context, b, Instruction::FP32)?;
    let prod = context.fp_multiply(fa, fb);
    let zero = context.const_f32(0.0);
    let mut res = a_fmz(context, x, fa, fb, prod, zero);

    // Bits 84..86: scale product by 2^(scale - 4) (4: no scale).
    let scale = x.bits(84, 87);
    if scale == 0 {
        return Err(a_fail(context, "FMUL scale 0"));
    }
    if scale != 4 {
        let factor = if scale > 4 {
            (1u32 << ((scale - 4) as u32)) as f32
        } else {
            1.0_f32 / ((1u32 << ((4 - scale) as u32)) as f32)
        };
        let cf = context.const_f32(factor);
        res = context.fp_multiply(res, cf);
    }

    let sat = context.fp_saturate_cond_t(res, x.bit(77), Instruction::FP32);
    a_set(context, x, sat, false);
    Ok(())
}

pub fn emit_ffma(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, b, c) = a_alu_srcs(context, x, false, true, true)?;

    let fa = a_float(context, a, Instruction::FP32)?;
    let fb = a_float(context, b, Instruction::FP32)?;
    let fc = a_float(context, c, Instruction::FP32)?;
    let fma = context.fp_fused_multiply_add(fa, fb, fc);
    let res = a_fmz(context, x, fa, fb, fma, fc);
    let sat = context.fp_saturate_cond_t(res, x.bit(77), Instruction::FP32);

    a_set(context, x, sat, false);
    Ok(())
}

// ============================================================================
// Double (FP64)
// ============================================================================

/// `DADD Rd, a, c`: on SM70+ the second addend sits in slot C (Rc in form 1, imm/cbuf/ureg in
/// forms 2/3/7; forms 4/5/6 use slot B if emitted).
pub fn emit_dadd(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, b, c) = a_alu_srcs(context, x, false, true, true)?;
    let rhs = if matches!(x.form(), 4..=6) { b } else { c };

    let da = a_double(context, a)?;
    let db = a_double(context, rhs)?;
    let res = context.fp_add_t(da, db, Instruction::FP64);
    set_dest(context, res, x.rd(), true);
    Ok(())
}

pub fn emit_dmul(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, b) = a_second(context, x, false, true, true)?;

    let da = a_double(context, a)?;
    let db = a_double(context, b)?;
    let res = context.fp_multiply_t(da, db, Instruction::FP64);
    set_dest(context, res, x.rd(), true);
    Ok(())
}

pub fn emit_dfma(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, b, c) = a_alu_srcs(context, x, false, true, true)?;

    let da = a_double(context, a)?;
    let db = a_double(context, b)?;
    let dc = a_double(context, c)?;
    let res = context.fp_fused_multiply_add_t(da, db, dc, Instruction::FP64);
    set_dest(context, res, x.rd(), true);
    Ok(())
}

pub fn emit_dsetp(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, b) = a_second(context, x, false, true, true)?;

    let da = a_double(context, a)?;
    let db = a_double(context, b)?;
    let cmp = get_fp_comparison(
        context,
        FComp(x.bits(76, 80) as u8),
        da,
        db,
        Instruction::FP64,
    )?;
    let p = a_pred(context, x, 87, 90, false);
    let bop = BoolOp(x.bits(74, 76) as u8);

    let r0 = get_pred_logical_op(context, bop, cmp, p);
    let not_cmp = context.bitwise_not(cmp);
    let r1 = get_pred_logical_op(context, bop, not_cmp, p);
    a_set_pred_pair(context, x, r0, r1, false);
    Ok(())
}

#[inline]
const fn a_round(x: AmpereOp) -> RoundMode {
    RoundMode(x.bits(78, 80) as u8)
}

#[inline]
fn a_fmz(
    context: &mut EmitterContext<'_>,
    x: AmpereOp,
    a: OperandId,
    b: OperandId,
    res: OperandId,
    zero_product: OperandId,
) -> OperandId {
    fp_apply_fmz(context, x.bit(76), a, b, res, zero_product)
}

pub fn emit_fmnmx(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, b) = a_second(context, x, false, true, true)?;

    let src_a = a_float(context, a, Instruction::FP32)?;
    let src_b = a_float(context, b, Instruction::FP32)?;
    let pred = a_pred(context, x, 87, 90, false);
    let res = fp_min_max(context, pred, src_a, src_b);

    a_set(context, x, res, false);
    Ok(())
}

pub fn emit_fset(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, b) = a_second(context, x, false, true, true)?;
    let fa_raw = a_float(context, a, Instruction::FP32)?;
    let fb_raw = a_float(context, b, Instruction::FP32)?;
    let (fa, fb) = flush_denormal_for_compare(context, fa_raw, fb_raw, x.bit(80));

    let cmp = get_fp_comparison(
        context,
        FComp(x.bits(76, 80) as u8),
        fa,
        fb,
        Instruction::FP32,
    )?;
    let pred = a_pred(context, x, 87, 90, false);
    let cond = get_pred_logical_op(context, BoolOp(x.bits(74, 76) as u8), cmp, pred);
    let one = context.const_f32(1.0);
    let zero = context.const_i32(0);
    let res = context.conditional_select(cond, one, zero);

    a_set(context, x, res, false);
    Ok(())
}

pub fn emit_fsetp(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, b) = a_second(context, x, false, true, true)?;
    let fa_raw = a_float(context, a, Instruction::FP32)?;
    let fb_raw = a_float(context, b, Instruction::FP32)?;
    let (fa, fb) = flush_denormal_for_compare(context, fa_raw, fb_raw, x.bit(80));

    let cmp = get_fp_comparison(
        context,
        FComp(x.bits(76, 80) as u8),
        fa,
        fb,
        Instruction::FP32,
    )?;
    let p = a_pred(context, x, 87, 90, false);
    let bop = BoolOp(x.bits(74, 76) as u8);

    let r0 = get_pred_logical_op(context, bop, cmp, p);
    let not_cmp = context.bitwise_not(cmp);
    let r1 = get_pred_logical_op(context, bop, not_cmp, p);
    a_set_pred_pair(context, x, r0, r1, false);
    Ok(())
}

pub fn emit_fsel(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, b) = a_second(context, x, false, true, true)?;

    let pred = a_pred(context, x, 87, 90, false);
    let fa = a_float(context, a, Instruction::FP32)?;
    let fb = a_float(context, b, Instruction::FP32)?;
    let res = context.conditional_select(pred, fa, fb);

    a_set(context, x, res, false);
    Ok(())
}

pub fn emit_mufu(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let half = x.bit(73);
    let s = a_one(context, x, false, true, true)?;

    let src = if half {
        let swz = if (x.bits(60, 62) & 1) != 0 { 3 } else { 2 };
        a_half_lanes(context, s, swz, false)?[0]
    } else {
        a_float(context, s, Instruction::FP32)?
    };

    let mufu_op = x.bits(74, 80);
    if half && matches!(mufu_op, 6 | 7) {
        return Err(a_fail(context, "MUFU.F16 RCP64H / RSQ64H"));
    }

    let res = match mufu_op {
        0 => {
            let rad = a_turns_to_radians(context, src);
            context.fp_cosine(rad)
        }
        1 => {
            let rad = a_turns_to_radians(context, src);
            context.fp_sine(rad)
        }
        2 => context.fp_exponent_b2(src),
        3 => context.fp_logarithm_b2(src),
        4 => context.fp_reciprocal(src),
        5 => context.fp_reciprocal_square_root(src),
        6 => {
            let zero = context.const_i32(0);
            let dbl = context.pack_double_2x32(zero, src);
            let rcp = context.fp_reciprocal_t(dbl, Instruction::FP64);
            context.unpack_double_2x32_high(rcp)
        }
        7 => {
            let zero = context.const_i32(0);
            let dbl = context.pack_double_2x32(zero, src);
            let rsq = context.fp_reciprocal_square_root_t(dbl, Instruction::FP64);
            context.unpack_double_2x32_high(rsq)
        }
        8 => context.fp_square_root(src),
        9 => context.fp_hyperbolic_tangent(src),
        other => return Err(a_fail(context, &format!("MUFU op {other}"))),
    };

    let out = if half {
        let zero = context.const_f32(0.0);
        context.pack_half_2x16(res, zero)
    } else {
        res
    };
    a_set(context, x, out, false);
    Ok(())
}

/// Range-reduce `turns` via `(turns - rint(turns)) * (2 * PI)` into `[-pi, pi]` (`ATurnsToRadians`).
fn a_turns_to_radians(context: &mut EmitterContext<'_>, turns: OperandId) -> OperandId {
    let rounded = context.fp_round(turns);
    let frac = context.fp_subtract(turns, rounded);
    let two_pi = context.const_f32(2.0_f32 * core::f32::consts::PI);
    context.fp_multiply(frac, two_pi)
}

// ============================================================================
// Conversions (F2I / I2F / F2I64 / I2F64 / I2FP / F2IP / FRND / F2F / F2FP)
// ============================================================================

pub fn emit_f2i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let s = a_one(context, x, false, true, true)?;
    let src_size = x.bits(84, 86);

    if !matches!(src_size, 1 | 2) {
        return Err(a_fail(
            context,
            "F2I from a float that is neither 16-bit nor 32-bit",
        ));
    }

    let size = x.bits(75, 77);
    let signed = x.bit(72);

    if size > 2 {
        return Err(a_fail(
            context,
            &format!("F2I to a {}-bit integer", 8 << size),
        ));
    }

    let dst = IDstFmt(((if signed { 4 } else { 0 }) | size.max(1)) as u8);
    let mut src = a_get(context, s)?;

    if src_size == 1 {
        src = if matches!(x.bits(60, 62), 1 | 3) {
            context.unpack_half_2x16_high(src)
        } else {
            context.unpack_half_2x16_low(src)
        };
    }

    emit_mx_f2i(
        context,
        DstFmt::F32,
        dst,
        RoundMode2(x.bits(78, 80) as u8),
        src,
        x.rd(),
        s.abs,
        s.neg,
    )?;

    if size == 0 && x.rd() != register_consts::REGISTER_ZERO_INDEX {
        let r = context.register_parts(x.rd(), RegisterType::Gpr);
        let clamped = if signed {
            let min = context.const_i32(-128);
            let max = context.const_i32(127);
            context.iclamp_s32(r, min, max)
        } else {
            let min = context.const_i32(0);
            let max = context.const_i32(255);
            context.iclamp_u32(r, min, max)
        };
        context.copy(r, clamped);
    }

    Ok(())
}

pub fn emit_i2f(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let src_size = x.bits(84, 86);
    let dst_size = x.bits(75, 77);

    if src_size > 2 || !matches!(dst_size, 1 | 2) {
        return Err(a_fail(context, "I2F size"));
    }

    // Immediate form (4) fills bits 32..63 so it has no byte/half select.
    let select = if x.form() == 4 { 0 } else { x.bits(60, 62) };
    if select != 0 && src_size == 2 {
        return Err(a_fail(context, "I2F byte select of a 32-bit source"));
    }

    let src_fmt = ISrcFmt(((if x.bit(74) { 4 } else { 0 }) | src_size) as u8);
    let rnd = x.bits(78, 80);

    // 32-bit int -> F32 with directed rounding (.RM / .RP / .RZ).
    if src_size == 2 && dst_size == 2 && rnd != 0 {
        let signed = x.bit(74);
        let one = a_one(context, x, false, false, false)?;
        let v = a_get(context, one)?;
        let f = if signed {
            context.iconvert_s32_to_fp32(v)
        } else {
            context.iconvert_u32_to_fp32(v)
        };
        let limit = context.const_f32(if signed {
            2_147_483_648.0_f32
        } else {
            4_294_967_296.0_f32
        });
        let lt_limit = context.fp_compare_less(f, limit);
        let big = context.bitwise_not(lt_limit);
        let back = if signed {
            context.fp32_convert_to_s32(f)
        } else {
            context.fp32_convert_to_u32(f)
        };
        let back_gt = if signed {
            context.icompare_greater(back, v)
        } else {
            context.icompare_greater_unsigned(back, v)
        };
        let gt = context.bitwise_or(big, back_gt);
        let not_big = context.bitwise_not(big);
        let back_lt = if signed {
            context.icompare_less(back, v)
        } else {
            context.icompare_less_unsigned(back, v)
        };
        let lt = context.bitwise_and(not_big, back_lt);
        let neg = if signed {
            let zero = context.const_i32(0);
            Some(context.icompare_less(v, zero))
        } else {
            None
        };
        let res = a_directed(context, rnd, f, gt, lt, neg);
        a_set(context, x, res, false);
        return Ok(());
    }

    let one = a_one(context, x, false, false, false)?;
    let src_val = a_get(context, one)?;
    let byte_sel = ByteSel((select * if src_size == 1 { 2 } else { 1 }) as u8);
    emit_mx_i2f(
        context,
        src_fmt,
        DstFmt(dst_size as u8),
        src_val,
        byte_sel,
        x.rd(),
        false,
        false,
    );
    Ok(())
}

/// Adjust a round-to-nearest result `r` by 1 ULP for `.RM` (1), `.RP` (2), or `.RZ` (3)
/// (`ADirected` in `InstEmitAmpereAlu.cs`).
fn a_directed(
    context: &mut EmitterContext<'_>,
    rnd: i32,
    mut r: OperandId,
    gt: OperandId,
    lt: OperandId,
    neg: Option<OperandId>,
) -> OperandId {
    let pos = neg.map(|n| context.bitwise_not(n));
    let and_opt = |ctx: &mut EmitterContext<'_>,
                   a: Option<OperandId>,
                   b: Option<OperandId>|
     -> Option<OperandId> {
        match (a, b) {
            (Some(x), Some(y)) => Some(ctx.bitwise_and(x, y)),
            _ => None,
        }
    };

    let (away, toward) = match rnd {
        2 => {
            // RP: below the exact value -> step up
            let away = if neg.is_none() {
                Some(lt)
            } else {
                and_opt(context, Some(lt), pos)
            };
            let toward = and_opt(context, Some(lt), neg);
            (away, toward)
        }
        1 => {
            // RM: above the exact value -> step down
            let away = and_opt(context, Some(gt), neg);
            let toward = if neg.is_none() {
                Some(gt)
            } else {
                and_opt(context, Some(gt), pos)
            };
            (away, toward)
        }
        _ => {
            // RZ: larger in magnitude -> step toward zero
            let toward = if neg.is_none() {
                Some(gt)
            } else {
                let t1 = and_opt(context, Some(gt), pos);
                let t2 = and_opt(context, Some(lt), neg);
                match (t1, t2) {
                    (Some(a), Some(b)) => Some(context.bitwise_or(a, b)),
                    _ => None,
                }
            };
            (None, toward)
        }
    };

    if let Some(a) = away {
        let c1 = context.const_i32(1);
        let inc = context.iadd(r, c1);
        r = context.conditional_select(a, inc, r);
    }

    if let Some(t) = toward {
        let cm1 = context.const_i32(-1);
        let dec = context.iadd(r, cm1);
        r = context.conditional_select(t, dec, r);
    }

    r
}

pub fn emit_f2i64(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let s = a_one(context, x, false, true, true)?;
    let src_size = x.bits(84, 86);
    let dst_size = x.bits(75, 77);

    if src_size == 3 && dst_size <= 2 {
        let dst_signed = x.bit(72);
        let dst = IDstFmt(((if dst_signed { 4 } else { 0 }) | dst_size.max(1)) as u8);
        let dbl = a_double(context, s)?;
        emit_mx_f2i(
            context,
            DstFmt::F64,
            dst,
            RoundMode2(x.bits(78, 80) as u8),
            dbl,
            x.rd(),
            false,
            false,
        )?;

        if dst_size == 0 && x.rd() != register_consts::REGISTER_ZERO_INDEX {
            let r = context.register_parts(x.rd(), RegisterType::Gpr);
            let clamped = if dst_signed {
                let min = context.const_i32(-128);
                let max = context.const_i32(127);
                context.iclamp_s32(r, min, max)
            } else {
                let min = context.const_i32(0);
                let max = context.const_i32(255);
                context.iclamp_u32(r, min, max)
            };
            context.copy(r, clamped);
        }

        return Ok(());
    }

    if !matches!(src_size, 2 | 3) || dst_size != 3 {
        return Err(a_fail(context, "F2I 64-bit size"));
    }

    let signed = x.bit(72);
    let ntz = x.bit(77);
    let ftz = src_size == 2 && x.bit(80);
    let mode = a_round(x);

    let bits = if src_size == 3 {
        let dbl = a_double(context, s)?;
        context.fp64_convert_to_fp32(dbl)
    } else {
        let mut b = a_get(context, s)?;
        if s.abs {
            let mask = context.const_i32(0x7fff_ffff);
            b = context.bitwise_and(b, mask);
        }
        if s.neg {
            let sign = context.const_i32(i32::MIN);
            b = context.bitwise_xor(b, sign);
        }
        b
    };

    let c0 = context.const_i32(0);
    let neg = context.icompare_less(bits, c0);
    let c23 = context.const_i32(23);
    let shifted_e = context.shift_right_u32(bits, c23);
    let cff = context.const_i32(0xff);
    let e = context.bitwise_and(shifted_e, cff);
    let cmant = context.const_i32(0x7f_ffff);
    let m = context.bitwise_and(bits, cmant);
    let c0_e = context.const_i32(0);
    let zero_exp = context.icompare_equal(e, c0_e);
    let cff_nan = context.const_i32(0xff);
    let max_exp = context.icompare_equal(e, cff_nan);
    let c0_m = context.const_i32(0);
    let non_zero_m = context.icompare_not_equal(m, c0_m);
    let nan = context.bitwise_and(max_exp, non_zero_m);
    let c_imp = context.const_i32(0x80_0000);
    let m_imp = context.bitwise_or(m, c_imp);
    let sub_sig = if ftz { context.const_i32(0) } else { m };
    let sig = context.conditional_select(zero_exp, sub_sig, m_imp);

    // Magnitude is sig * 2^(max(e, 1) - 150). For e >= 150 it is an exact integer.
    let c150 = context.const_i32(150);
    let e_sub_150 = context.isubtract(e, c150);
    let c0_l = context.const_i32(0);
    let left_pos = context.imaximum_s32(e_sub_150, c0_l);
    let c40 = context.const_i32(40);
    let left = context.iminimum_s32(left_pos, c40);
    let c31_l = context.const_i32(31);
    let left_lo = context.iminimum_s32(left, c31_l);
    let c32_w = context.const_i32(32);
    let wide = context.icompare_greater_or_equal(left, c32_w);
    let c0_bl = context.const_i32(0);
    let sig_shl_lo = context.shift_left(sig, left_lo);
    let big_lo = context.conditional_select(wide, c0_bl, sig_shl_lo);
    let c31_m = context.const_i32(31);
    let left_mod = context.bitwise_and(left, c31_m);
    let big_hi_wide = context.shift_left(sig, left_mod);
    let c1_s = context.const_i32(1);
    let sig_shr1 = context.shift_right_u32(sig, c1_s);
    let c31_s = context.const_i32(31);
    let sh_hi = context.isubtract(c31_s, left_lo);
    let big_hi_narrow = context.shift_right_u32(sig_shr1, sh_hi);
    let big_hi = context.conditional_select(wide, big_hi_wide, big_hi_narrow);

    // For e < 150, right = clamp(150 - e, 1, 31) splits sig into integer part ip and remainder rem.
    let c150_r = context.const_i32(150);
    let r_sub = context.isubtract(c150_r, e);
    let c1_r = context.const_i32(1);
    let r_pos = context.imaximum_s32(r_sub, c1_r);
    let c31_r = context.const_i32(31);
    let right = context.iminimum_s32(r_pos, c31_r);
    let ip = context.shift_right_u32(sig, right);
    let mut small_lo = ip;

    if mode != RoundMode::RZ {
        let ip_shl = context.shift_left(ip, right);
        let rem = context.isubtract(sig, ip_shl);
        let up = if mode == RoundMode::RN {
            let c1_h = context.const_i32(1);
            let rm1 = context.isubtract(right, c1_h);
            let c1_sh = context.const_i32(1);
            let half = context.shift_left(c1_sh, rm1);
            let gt_half = context.icompare_greater_unsigned(rem, half);
            let eq_half = context.icompare_equal(rem, half);
            let c1_odd = context.const_i32(1);
            let lsb = context.bitwise_and(ip, c1_odd);
            let c0_odd = context.const_i32(0);
            let is_odd = context.icompare_not_equal(lsb, c0_odd);
            let tie_even = context.bitwise_and(eq_half, is_odd);
            context.bitwise_or(gt_half, tie_even)
        } else {
            let c0_rem = context.const_i32(0);
            let inexact = context.icompare_not_equal(rem, c0_rem);
            let dir = if mode == RoundMode::RM {
                neg
            } else {
                context.bitwise_not(neg)
            };
            context.bitwise_and(inexact, dir)
        };
        let c1_u = context.const_i32(1);
        let c0_u = context.const_i32(0);
        let inc = context.conditional_select(up, c1_u, c0_u);
        small_lo = context.iadd(ip, inc);
    }

    let c150_b = context.const_i32(150);
    let big = context.icompare_greater_or_equal(e, c150_b);
    let mut lo = context.conditional_select(big, big_lo, small_lo);
    let c0_bh = context.const_i32(0);
    let mut hi = context.conditional_select(big, big_hi, c0_bh);

    if signed {
        let nlo = context.inegate(lo);
        let c0_lo = context.const_i32(0);
        let lo_is_zero = context.icompare_equal(lo, c0_lo);
        let neg_hi = context.inegate(hi);
        let not_hi = context.bitwise_not(hi);
        let nhi = context.conditional_select(lo_is_zero, neg_hi, not_hi);
        let c190 = context.const_i32(190);
        let over = context.icompare_greater_or_equal(e, c190);

        let c0_sat = context.const_i32(0);
        let cm1_sat = context.const_i32(-1);
        let sat_lo = context.conditional_select(neg, c0_sat, cm1_sat);
        let norm_lo = context.conditional_select(neg, nlo, lo);
        lo = context.conditional_select(over, sat_lo, norm_lo);

        let cmin = context.const_i32(i32::MIN);
        let cmax = context.const_i32(i32::MAX);
        let sat_hi = context.conditional_select(neg, cmin, cmax);
        let norm_hi = context.conditional_select(neg, nhi, hi);
        hi = context.conditional_select(over, sat_hi, norm_hi);
    } else {
        let c191 = context.const_i32(191);
        let over = context.icompare_greater_or_equal(e, c191);
        let cm1_lo = context.const_i32(-1);
        let pos_lo = context.conditional_select(over, cm1_lo, lo);
        let c0_ulo = context.const_i32(0);
        lo = context.conditional_select(neg, c0_ulo, pos_lo);

        let cm1_hi = context.const_i32(-1);
        let pos_hi = context.conditional_select(over, cm1_hi, hi);
        let c0_uhi = context.const_i32(0);
        hi = context.conditional_select(neg, c0_uhi, pos_hi);
    }

    let c0_nan = context.const_i32(0);
    lo = context.conditional_select(nan, c0_nan, lo);
    let nan_hi = context.const_i32(if ntz { 0 } else { i32::MIN });
    hi = context.conditional_select(nan, nan_hi, hi);

    if x.rd() < register_consts::REGISTER_ZERO_INDEX {
        let dst_lo = context.register_parts(x.rd(), RegisterType::Gpr);
        context.copy(dst_lo, lo);
    }
    if x.rd() + 1 < register_consts::REGISTER_ZERO_INDEX {
        let dst_hi = context.register_parts(x.rd() + 1, RegisterType::Gpr);
        context.copy(dst_hi, hi);
    }

    Ok(())
}

pub fn emit_i2f64(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let src_size = x.bits(84, 86);
    let dst_size = x.bits(75, 77);

    if src_size <= 2 && dst_size == 3 {
        let select = if x.form() == 4 { 0 } else { x.bits(60, 62) };
        if select != 0 && src_size == 2 {
            return Err(a_fail(context, "I2F byte select of a 32-bit source"));
        }

        let src_fmt = ISrcFmt(((if x.bit(74) { 4 } else { 0 }) | src_size) as u8);
        let one = a_one(context, x, false, false, false)?;
        let src_val = a_get(context, one)?;
        let byte_sel = ByteSel((select * if src_size == 1 { 2 } else { 1 }) as u8);
        emit_mx_i2f(
            context,
            src_fmt,
            DstFmt::F64,
            src_val,
            byte_sel,
            x.rd(),
            false,
            false,
        );
        return Ok(());
    }

    let mode = a_round(x);
    if src_size != 3 || !matches!(dst_size, 2 | 3) {
        return Err(a_fail(
            context,
            "I2F from 64 bits to something other than an F32 or F64",
        ));
    }

    let source = a_one(context, x, false, false, false)?;
    if matches!(source.kind, AKind::Imm) {
        return Err(a_fail(context, "I2F from a 64-bit immediate"));
    }

    let mut lo = a_get(context, source)?;
    let mut hi = a_get_high(context, source);
    let mut neg: Option<OperandId> = None;

    if x.bit(74) {
        let c0 = context.const_i32(0);
        let is_neg = context.icompare_less(hi, c0);
        let c0_lo = context.const_i32(0);
        let lo_is_zero = context.icompare_equal(lo, c0_lo);
        let neg_hi = context.inegate(hi);
        let not_hi = context.bitwise_not(hi);
        let nhi = context.conditional_select(lo_is_zero, neg_hi, not_hi);
        hi = context.conditional_select(is_neg, nhi, hi);
        let neg_lo = context.inegate(lo);
        lo = context.conditional_select(is_neg, neg_lo, lo);
        neg = Some(is_neg);
    }

    let c0_hi = context.const_i32(0);
    let high_is_zero = context.icompare_equal(hi, c0_hi);
    let top = context.conditional_select(high_is_zero, lo, hi);
    let c0_bot = context.const_i32(0);
    let bottom = context.conditional_select(high_is_zero, c0_bot, lo);

    let c1_or = context.const_i32(1);
    let top_or1 = context.bitwise_or(top, c1_or);
    let leading_bit = context.find_msb_u32(top_or1);
    let c31 = context.const_i32(31);
    let shift = context.isubtract(c31, leading_bit);
    let top_shl = context.shift_left(top, shift);
    let c1_bot = context.const_i32(1);
    let bot_shr1 = context.shift_right_u32(bottom, c1_bot);
    let bot_part = context.shift_right_u32(bot_shr1, leading_bit);
    let normalized_high = context.bitwise_or(top_shl, bot_part);
    let normalized_low = context.shift_left(bottom, shift);

    let c126 = context.const_i32(126);
    let c158 = context.const_i32(126 + 32);
    let exp_bias = context.conditional_select(high_is_zero, c126, c158);
    let exponent = context.iadd(leading_bit, exp_bias);
    let c23 = context.const_i32(23);
    let exp_shl = context.shift_left(exponent, c23);
    let c8 = context.const_i32(8);
    let mant = context.shift_right_u32(normalized_high, c8);
    let mut bits = context.iadd(exp_shl, mant);
    let c0_nl = context.const_i32(0);
    let low_is_nonzero = context.icompare_not_equal(normalized_low, c0_nl);

    let increment = if mode == RoundMode::RN {
        let c80 = context.const_i32(0x80);
        let rb_and = context.bitwise_and(normalized_high, c80);
        let c0_rb = context.const_i32(0);
        let round_bit = context.icompare_not_equal(rb_and, c0_rb);
        let c17f = context.const_i32(0x17f);
        let rest_and = context.bitwise_and(normalized_high, c17f);
        let c0_rest = context.const_i32(0);
        let rest_nz = context.icompare_not_equal(rest_and, c0_rest);
        let rest = context.bitwise_or(rest_nz, low_is_nonzero);
        Some(context.bitwise_and(round_bit, rest))
    } else if mode != RoundMode::RZ {
        let cff = context.const_i32(0xff);
        let inx_and = context.bitwise_and(normalized_high, cff);
        let c0_inx = context.const_i32(0);
        let inx_hi = context.icompare_not_equal(inx_and, c0_inx);
        let inexact = context.bitwise_or(inx_hi, low_is_nonzero);
        if mode == RoundMode::RM {
            neg.map(|n| context.bitwise_and(inexact, n))
        } else {
            Some(match neg {
                None => inexact,
                Some(n) => {
                    let not_n = context.bitwise_not(n);
                    context.bitwise_and(inexact, not_n)
                }
            })
        }
    } else {
        None
    };

    if let Some(inc) = increment {
        let c1 = context.const_i32(1);
        let inc_bits = context.iadd(bits, c1);
        bits = context.conditional_select(inc, inc_bits, bits);
    }

    if let Some(n) = neg {
        let csign = context.const_i32(i32::MIN);
        let c0_s = context.const_i32(0);
        let sign_bit = context.conditional_select(n, csign, c0_s);
        bits = context.bitwise_or(bits, sign_bit);
    }

    let c0_top = context.const_i32(0);
    let top_is_zero = context.icompare_equal(top, c0_top);
    let c0_res = context.const_i32(0);
    let result = context.conditional_select(top_is_zero, c0_res, bits);

    if dst_size == 3 {
        let dbl = context.fp32_convert_to_fp64(result);
        set_dest(context, dbl, x.rd(), true);
    } else {
        a_set(context, x, result, false);
    }
    Ok(())
}

pub fn emit_i2fp(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let one = a_one(context, x, false, false, false)?;
    let src = a_get(context, one)?;
    let res = if x.bit(74) {
        context.iconvert_s32_to_fp32(src)
    } else {
        context.iconvert_u32_to_fp32(src)
    };
    a_set(context, x, res, false);
    Ok(())
}

/// `F2IP.U8.F32.NTZ Rd, a, b, RZ`: round and saturate `a` (byte 1) and `b` (byte 0) to `0..=255`
/// with NaN -> 0; rejects any other encoding (`AF2ip`).
pub fn emit_f2ip(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);

    if x.form() != 1
        || x.bits(40, 64) != 0
        || x.rc() != register_consts::REGISTER_ZERO_INDEX
        || (x.field(72, 96) & !(3u64 << 6)) != (1u64 << 2)
    {
        return Err(a_fail(
            context,
            "F2IP other than .U8.F32.NTZ of two registers with RZ",
        ));
    }

    let round = x.bits(78, 80);
    let emit_byte = |ctx: &mut EmitterContext<'_>, reg: i32| -> OperandId {
        let f = a_gpr(ctx, reg);
        let r = match round {
            0 => ctx.fp_round(f),
            1 => ctx.fp_floor(f),
            2 => ctx.fp_ceiling(f),
            _ => ctx.fp_truncate(f),
        };
        let c0 = ctx.const_f32(0.0);
        let c255 = ctx.const_f32(255.0);
        let clamped_lo = ctx.fp_maximum(r, c0);
        let v = ctx.fp_minimum(clamped_lo, c255);
        let is_nan = ctx.is_nan(f);
        let zero = ctx.const_i32(0);
        let uval = ctx.fp32_convert_to_u32(v);
        ctx.conditional_select(is_nan, zero, uval)
    };

    let out = if x.ra() == register_consts::REGISTER_ZERO_INDEX {
        emit_byte(context, x.rb())
    } else {
        let hi_byte = emit_byte(context, x.ra());
        let c8 = context.const_i32(8);
        let shifted = context.shift_left(hi_byte, c8);
        let lo_byte = emit_byte(context, x.rb());
        context.bitwise_or(shifted, lo_byte)
    };

    a_set(context, x, out, false);
    Ok(())
}

pub fn emit_frnd(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let size = x.bits(84, 86);

    if !matches!(size, 1..=3) || x.bits(75, 77) != size {
        return Err(a_fail(
            context,
            "FRND of a float that is not 16-bit, 32-bit or 64-bit, or to another size",
        ));
    }

    let s = a_one(context, x, false, true, true)?;
    let fp_type = if size == 3 {
        Instruction::FP64
    } else {
        Instruction::FP32
    };

    let src = if size == 1 {
        let raw = a_get(context, s)?;
        let unpacked = if matches!(x.bits(60, 62), 1 | 3) {
            context.unpack_half_2x16_high(raw)
        } else {
            context.unpack_half_2x16_low(raw)
        };
        context.fp_abs_neg(unpacked, s.abs, s.neg)
    } else if size == 3 {
        a_double(context, s)?
    } else {
        a_float(context, s, Instruction::FP32)?
    };

    let res = match x.bits(78, 80) {
        0 => context.fp_round_t(src, fp_type),
        1 => context.fp_floor_t(src, fp_type),
        2 => context.fp_ceiling_t(src, fp_type),
        _ => context.fp_truncate_t(src, fp_type),
    };

    if size == 3 {
        set_dest(context, res, x.rd(), true);
    } else if size == 1 {
        let zero = context.const_f32(0.0);
        let packed = context.pack_half_2x16(res, zero);
        a_set(context, x, packed, false);
    } else {
        a_set(context, x, res, false);
    }

    Ok(())
}

pub fn emit_f2f(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let s = a_one(context, x, false, true, true)?;
    let mut src_size = x.bits(84, 86);
    let dst_size = x.bits(75, 77);

    if !(1..=3).contains(&src_size) || !(1..=3).contains(&dst_size) {
        return Err(a_fail(context, "F2F size"));
    }

    let mut abs = s.abs;
    let mut neg = s.neg;

    let src = if src_size == 1 {
        let raw = a_get(context, s)?;
        src_size = 2;
        if matches!(x.bits(60, 62), 1 | 3) {
            context.unpack_half_2x16_high(raw)
        } else {
            context.unpack_half_2x16_low(raw)
        }
    } else if src_size == 3 {
        let mut d = a_double(context, s)?;
        abs = false;
        neg = false;
        if dst_size == 1 {
            d = context.fp64_convert_to_fp32(d);
            src_size = 2;
        }
        d
    } else {
        a_get(context, s)?
    };

    emit_mx_f2f(
        context,
        DstFmt(src_size as u8),
        DstFmt(dst_size as u8),
        IntegerRound::PASS,
        src,
        x.rd(),
        abs,
        neg,
        false,
    );

    // F2F.F16.F32 .RM / .RP / .RZ (78..79): adjust round-to-nearest pack via masked unpack
    // so PropagatePack does not fold away the rounding step.
    let rnd = x.bits(78, 80);
    if src_size == 2 && dst_size == 1 && rnd != 0 && x.rd() != register_consts::REGISTER_ZERO_INDEX
    {
        let f = context.fp_abs_neg(src, abs, neg);
        let rd = context.register_parts(x.rd(), RegisterType::Gpr);
        let cmask = context.const_i32(0xffff);
        let masked = context.bitwise_and(rd, cmask);
        let back = context.unpack_half_2x16_low(masked);
        let gt = context.fp_compare_less(f, back);
        let lt = context.fp_compare_less(back, f);
        let c0 = context.const_f32(0.0);
        let is_neg = context.fp_compare_less(f, c0);
        let res = a_directed(context, rnd, rd, gt, lt, Some(is_neg));
        context.copy(rd, res);
    }

    Ok(())
}

pub fn emit_f2fp(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);

    if x.bit(72) {
        return Err(a_fail(context, "F2FP bit 72"));
    }

    let (a, b) = a_second(context, x, false, true, false)?;
    let u = a_uniform(context);

    if x.bit(78) {
        let fb = a_float(context, b, Instruction::FP32)?;
        let zero = context.const_f32(0.0);
        let low = context.pack_half_2x16(fb, zero);
        let rc = context.register_parts(x.rc(), RegisterType::Gpr);
        let c16 = context.const_i32(16);
        let high = context.shift_left(rc, c16);
        let merged = context.bitwise_or(high, low);
        a_set(context, x, merged, u);
        return Ok(());
    }

    let fb = a_float(context, b, Instruction::FP32)?;
    let fa = a_float(context, a, Instruction::FP32)?;
    let packed = context.pack_half_2x16(fb, fa);
    a_set(context, x, packed, u);
    Ok(())
}

// ============================================================================
// Packed halves (HADD2 / HMUL2 / HFMA2 + shared helpers for WU-7.5.3)
// ============================================================================

/// Unpack a half-pair operand's two lanes after applying `swizzle` and `abs`/`neg` modifiers
/// (`AHalfLanes` in `InstEmitAmpereAlu.cs`).
pub fn a_half_lanes(
    context: &mut EmitterContext<'_>,
    s: ASrc,
    swizzle: i32,
    bf16: bool,
) -> XlateResult<[OperandId; 2]> {
    let v = a_get(context, s)?;

    let unpack_low = |ctx: &mut EmitterContext<'_>| -> OperandId {
        if bf16 {
            let c16 = ctx.const_i32(16);
            ctx.shift_left(v, c16)
        } else {
            ctx.unpack_half_2x16_low(v)
        }
    };
    let unpack_high = |ctx: &mut EmitterContext<'_>| -> OperandId {
        if bf16 {
            let mask = ctx.const_i32(0xffff_0000_u32 as i32);
            ctx.bitwise_and(v, mask)
        } else {
            ctx.unpack_half_2x16_high(v)
        }
    };

    let (lo, hi) = if matches!(s.kind, AKind::Imm) || swizzle == 0 {
        (unpack_low(context), unpack_high(context))
    } else if swizzle == 1 {
        if bf16 {
            return Err(a_fail(context, "BF16 .F32 source swizzle"));
        }
        (v, v)
    } else if swizzle == 3 {
        let h = unpack_high(context);
        (h, h)
    } else {
        let l = unpack_low(context);
        (l, l)
    };

    if bf16 {
        let abs_neg = |ctx: &mut EmitterContext<'_>, lane: OperandId| -> OperandId {
            if s.abs && s.neg {
                let sign = ctx.const_i32(i32::MIN);
                ctx.bitwise_or(lane, sign)
            } else if s.abs {
                let mask = ctx.const_i32(0x7fff_ffff);
                ctx.bitwise_and(lane, mask)
            } else if s.neg {
                let sign = ctx.const_i32(i32::MIN);
                ctx.bitwise_xor(lane, sign)
            } else {
                lane
            }
        };
        return Ok([abs_neg(context, lo), abs_neg(context, hi)]);
    }

    let r0 = context.fp_abs_neg(lo, s.abs, s.neg);
    let r1 = context.fp_abs_neg(hi, s.abs, s.neg);
    Ok([r0, r1])
}

/// Decode all three half-pair operands `(A, B, C)` with per-slot swizzles and modifiers
/// (`AHalfSrcs`).
pub fn a_half_srcs(
    context: &mut EmitterContext<'_>,
    x: AmpereOp,
) -> XlateResult<([OperandId; 2], [OperandId; 2], [OperandId; 2])> {
    let (mut a, b, c) = a_alu_srcs(context, x, false, false, false)?;

    a = a.with_mods(x.bit(72), x.bit(73));
    let b_in_32 = matches!(x.form(), 1 | 4 | 5 | 6);
    let mut slot32 = if b_in_32 { b } else { c };
    let mut slot64 = if b_in_32 { c } else { b };

    if !matches!(slot32.kind, AKind::Imm) {
        slot32 = slot32.with_mods(x.bit(63), x.bit(62));
    }
    slot64 = slot64.with_mods(x.bit(84), x.bit(83));

    let ha = a_half_lanes(context, a, x.bits(74, 76), false)?;
    let h32 = a_half_lanes(context, slot32, x.bits(60, 62), false)?;
    let h64 = a_half_lanes(context, slot64, x.bits(81, 83), false)?;

    if b_in_32 {
        Ok((ha, h32, h64))
    } else {
        Ok((ha, h64, h32))
    }
}

/// Decode two half-pair operands `(A, B)` without reading unused bits `81..83` (`AHalfSecond`).
pub fn a_half_second(
    context: &mut EmitterContext<'_>,
    x: AmpereOp,
    bf16: bool,
) -> XlateResult<([OperandId; 2], [OperandId; 2])> {
    let (mut a, b, c) = a_alu_srcs(context, x, false, false, false)?;

    a = a.with_mods(x.bit(72), x.bit(73));
    let mut slot32 = if matches!(x.form(), 1 | 4 | 5 | 6) {
        b
    } else {
        c
    };
    if !matches!(slot32.kind, AKind::Imm) {
        slot32 = slot32.with_mods(x.bit(63), x.bit(62));
    }

    let ha = a_half_lanes(context, a, x.bits(74, 76), bf16)?;
    let hb = a_half_lanes(context, slot32, x.bits(60, 62), bf16)?;
    Ok((ha, hb))
}

/// Store a half-pair result (handling `.BF16_V2`, `.RELU`, `.F32`, `.SAT`, `AHalfResult`).
pub fn a_half_result(
    context: &mut EmitterContext<'_>,
    x: AmpereOp,
    mut lo: OperandId,
    mut hi: OperandId,
) -> XlateResult<()> {
    let sat = x.bit(77);

    if x.bit(85) {
        return Err(a_fail(context, "BF16 half pair"));
    }

    if x.bit(79) && matches!(x.opcode() & 0x1ff, 0x031 | 0x032) {
        let z0 = context.const_f32(0.0);
        lo = context.fp_maximum(lo, z0);
        let z1 = context.const_f32(0.0);
        hi = context.fp_maximum(hi, z1);
    }

    if x.bit(78) {
        let out = context.fp_saturate_cond_t(lo, sat, Instruction::FP32);
        a_set(context, x, out, false);
        return Ok(());
    }

    let slo = context.fp_saturate_cond_t(lo, sat, Instruction::FP32);
    let shi = context.fp_saturate_cond_t(hi, sat, Instruction::FP32);
    let packed = context.pack_half_2x16(slo, shi);
    a_set(context, x, packed, false);
    Ok(())
}

pub fn emit_hadd2(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, b) = a_half_second(context, x, false)?;

    let lo = context.fp_add(a[0], b[0]);
    let hi = context.fp_add(a[1], b[1]);
    a_half_result(context, x, lo, hi)
}

pub fn emit_hmul2(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, b) = a_half_second(context, x, false)?;

    let lo = context.fp_multiply(a[0], b[0]);
    let hi = context.fp_multiply(a[1], b[1]);
    a_half_result(context, x, lo, hi)
}

pub fn emit_hfma2(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, mut b, c) = a_half_srcs(context, x)?;

    // .H0_NH1 (86): high lane reads B's low half, low lane reads -B's high half.
    if x.bit(86) {
        let neg_b1 = context.fp_negate(b[1]);
        b = [neg_b1, b[0]];
    }

    let lo = context.fp_fused_multiply_add(a[0], b[0], c[0]);
    let hi = context.fp_fused_multiply_add(a[1], b[1], c[1]);
    a_half_result(context, x, lo, hi)
}

// ============================================================================
// Moves, special registers, constant loads, FSWZADD
// ============================================================================

pub fn emit_mov(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let one = a_one(context, x, false, false, false)?;
    let val = a_get(context, one)?;
    a_set(context, x, val, false);
    Ok(())
}

pub fn emit_umov(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let src = if x.form() == 4 {
        context.const_i32(x.imm32() as i32)
    } else {
        context.register_parts(x.bits(32, 38), RegisterType::Uniform)
    };
    a_set(context, x, src, true);
    Ok(())
}

pub fn emit_r2ur(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let src = context.register_parts(x.ra(), RegisterType::Gpr);
    a_set(context, x, src, true);
    Ok(())
}

pub fn emit_sel(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let (a, b) = a_second(context, x, u, false, false)?;

    let pred = a_pred(context, x, 87, 90, u);
    let va = a_get(context, a)?;
    let vb = a_get(context, b)?;
    let res = context.conditional_select(pred, va, vb);
    a_set(context, x, res, u);
    Ok(())
}

pub fn emit_cs2r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let sr = x.bits(72, 80);
    let count = if x.bit(80) { 2 } else { 1 };

    for k in 0..count {
        if x.rd() + k >= register_consts::REGISTER_ZERO_INDEX {
            break;
        }
        let val = if sr == 255 {
            context.const_i32(0)
        } else {
            emit_sreg(context, SReg::from_u8((sr + k) as u8))
        };
        let dst = context.register_parts(x.rd() + k, RegisterType::Gpr);
        context.copy(dst, val);
    }
    Ok(())
}

pub fn emit_s2r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let val = emit_sreg(context, SReg::from_u8(x.bits(72, 80) as u8));
    a_set(context, x, val, u);
    Ok(())
}

pub fn emit_uldc(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);

    if x.opcode() == 0xab9 && x.bit(91) {
        let size = x.bits(73, 76);
        if size > 5 {
            return Err(a_fail(context, &format!("constant load size {size}")));
        }

        let offset = x.signed_field(38, 54) as i32;
        let rd = a_rd(x, true);
        let count = if size == 5 { 2 } else { 1 };

        for k in 0..count {
            if rd + k >= register_consts::UNIFORM_ZERO_INDEX {
                break;
            }
            let zero = context.const_i32(0);
            let mut value =
                a_bindless_constant(context, x.bits(24, 30), zero, (offset & !3) + 4 * k);
            if size < 4 {
                let bit_off = context.const_i32((offset & 3) * 8);
                value = extract_small_int(context, LsSize(size as u8), bit_off, value);
            }
            let dst = a_dest_reg(context, rd + k, true);
            context.copy(dst, value);
        }
        return Ok(());
    }

    if x.opcode() == 0xabb {
        let (bank, offset) =
            a_indexed_bank(context, x.bits(54, 59), x.signed_field(38, 54) as i32)?;
        let idx = context.register_parts(x.bits(24, 30), RegisterType::Uniform);
        let slot = context.const_i32(bank);
        a_load_constant(context, x, slot, idx, offset, true, None)?;
    } else {
        let (bank, offset) = a_map_c0(context, x.bits(54, 59), x.signed_field(38, 54) as i32)?;
        let zero = context.const_i32(0);
        let slot = context.const_i32(bank);
        a_load_constant(context, x, slot, zero, offset, true, None)?;
    }

    Ok(())
}

pub fn emit_ldc_bindless(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let size = x.bits(73, 76);

    if !x.bit(91) || size > 5 {
        return Err(a_fail(
            context,
            &format!(
                "0x582 form (bindless bit {}, size {size})",
                i32::from(x.bit(91))
            ),
        ));
    }

    let rb = x.bits(64, 72);
    let index = if rb == register_consts::REGISTER_ZERO_INDEX {
        context.const_i32(0)
    } else {
        context.register_parts(rb, RegisterType::Gpr)
    };
    let c_off = context.const_i32(x.signed_field(38, 54) as i32);
    let addr = context.iadd(index, c_off);
    let c_align = context.const_i32(!3);
    let word = context.bitwise_and(addr, c_align);
    let count = if size == 5 { 2 } else { 1 };

    for k in 0..count {
        if x.rd() + k >= register_consts::REGISTER_ZERO_INDEX {
            break;
        }
        let c_4k = context.const_i32(4 * k);
        let word_k = context.iadd(word, c_4k);
        let mut value = a_bindless_constant(context, x.bits(24, 30), word_k, 0);
        if size < 4 {
            let bit_off = get_bit_offset(context, addr);
            value = extract_small_int(context, LsSize(size as u8), bit_off, value);
        }
        let dst = context.register_parts(x.rd() + k, RegisterType::Gpr);
        context.copy(dst, value);
    }

    Ok(())
}

pub fn emit_ldc(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let mode = x.bits(78, 80);

    if x.bit(91) || mode == 1 {
        return Err(a_fail(
            context,
            "LDC with a bindless bank or the .IL address mode",
        ));
    }

    if mode != 0 {
        let ra = context.register_parts(x.ra(), RegisterType::Gpr);
        let c_bank = context.const_i32(x.bits(54, 59));
        let c16 = context.const_i32(16);
        let bank_delta = context.shift_right_u32(ra, c16);
        let slot = context.iadd(c_bank, bank_delta);
        let c_ffff = context.const_i32(0xffff);
        let idx = context.bitwise_and(ra, c_ffff);
        let banks = a_runtime_banks(context, x.bits(54, 59))?;
        a_load_constant(
            context,
            x,
            slot,
            idx,
            x.signed_field(38, 54) as i32,
            false,
            Some(banks),
        )?;
        return Ok(());
    }

    if x.ra() == register_consts::REGISTER_ZERO_INDEX {
        let (bank, offset) = a_map_c0(context, x.bits(54, 59), x.signed_field(38, 54) as i32)?;
        let slot = context.const_i32(bank);
        let zero = context.const_i32(0);
        a_load_constant(context, x, slot, zero, offset, false, None)?;
    } else {
        let (bank, offset) =
            a_indexed_bank(context, x.bits(54, 59), x.signed_field(38, 54) as i32)?;
        let slot = context.const_i32(bank);
        let ra = context.register_parts(x.ra(), RegisterType::Gpr);
        a_load_constant(context, x, slot, ra, offset, false, None)?;
    }

    Ok(())
}

fn a_runtime_banks(context: &EmitterContext<'_>, bank: i32) -> XlateResult<u32> {
    let mut banks = (1u32 << 1) | (1u32 << (bank as u32));

    if let Some(program) = context.program() {
        for function in program.functions() {
            for block in function.iter_blocks() {
                for &op in &block.opcodes {
                    let y = AmpereOp::from_inst_op(op);
                    if AmpereTable::reads_constant_bank(y) && !y.bit(91) {
                        let mapped =
                            a_map_c0(context, y.bits(54, 59), y.signed_field(38, 54) as i32)?.0;
                        banks |= 1u32 << (mapped as u32);
                    }
                }
            }
        }
    }

    Ok(banks & !1u32)
}

fn a_load_constant(
    context: &mut EmitterContext<'_>,
    x: AmpereOp,
    slot: OperandId,
    index: OperandId,
    offset: i32,
    uniform: bool,
    banks: Option<u32>,
) -> XlateResult<()> {
    let size = x.bits(73, 76);
    if size > 5 {
        return Err(a_fail(context, &format!("constant load size {size}")));
    }

    let c_off = context.const_i32(offset);
    let addr = context.iadd(index, c_off);
    let c2 = context.const_i32(2);
    let word_offset = context.shift_right_u32(addr, c2);
    let rd = a_rd(x, uniform);
    let zero = if uniform {
        register_consts::UNIFORM_ZERO_INDEX
    } else {
        register_consts::REGISTER_ZERO_INDEX
    };
    let count = if size == 5 { 2 } else { 1 };

    for k in 0..count {
        if rd + k >= zero {
            break;
        }
        let ck = context.const_i32(k);
        let word_k = context.iadd(word_offset, ck);
        let mut value = emit_load_constant(context, slot, word_k, banks);
        if size < 4 {
            let bit_off = get_bit_offset(context, addr);
            value = extract_small_int(context, LsSize(size as u8), bit_off, value);
        }
        let dst = a_dest_reg(context, rd + k, uniform);
        context.copy(dst, value);
    }

    Ok(())
}

pub fn emit_fswzadd(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let ra = context.register_parts(x.ra(), RegisterType::Gpr);
    let rc = context.register_parts(x.rc(), RegisterType::Gpr);
    let res = context.fp_swizzle_add(ra, rc, x.bits(32, 40));
    a_set(context, x, res, false);
    Ok(())
}

// ============================================================================
// Integer ALU, bit manipulation, APixelCovered, AGuardCull
// ============================================================================

pub fn emit_isetp(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let (a, b) = a_second(context, x, u, false, false)?;

    let cmp_op = IComp(x.bits(76, 79) as u8);
    let signed = x.bit(73);
    let src_a = a_get(context, a)?;
    let src_b = a_get(context, b)?;

    let cmp = if x.bit(72) {
        let low = a_pred(context, x, 68, 71, u);
        let eq = context.icompare_equal(src_a, src_b);

        match cmp_op {
            IComp::F => context.const_i32(ir_consts::FALSE),
            IComp::T => context.const_i32(ir_consts::TRUE),
            IComp::EQ => context.bitwise_and(eq, low),
            IComp::NE => {
                let ne = context.icompare_not_equal(src_a, src_b);
                context.bitwise_or(ne, low)
            }
            IComp::LT | IComp::LE => {
                let lt = get_int_comparison(context, IComp::LT, src_a, src_b, signed, false)?;
                let eq_low = context.bitwise_and(eq, low);
                context.bitwise_or(lt, eq_low)
            }
            _ => {
                let gt = get_int_comparison(context, IComp::GT, src_a, src_b, signed, false)?;
                let eq_low = context.bitwise_and(eq, low);
                context.bitwise_or(gt, eq_low)
            }
        }
    } else {
        get_int_comparison(context, cmp_op, src_a, src_b, signed, false)?
    };

    let p = a_pred(context, x, 87, 90, u);
    let bop = BoolOp(x.bits(74, 76) as u8);

    let r0 = get_pred_logical_op(context, bop, cmp, p);
    let not_cmp = context.bitwise_not(cmp);
    let r1 = get_pred_logical_op(context, bop, not_cmp, p);
    a_set_pred_pair(context, x, r0, r1, u);
    Ok(())
}

/// `nxnative:` (`NX-055`) Ampere `0x80d` vertex guard-band cull test (`AGuardCull`).
///
/// The hardware compiler emits two `0x80d` instructions at the end of a vertex shader's position
/// calculation: the first with no predicate destination (`Pd == PT`), and the second with
/// `imm == 0x80000000`, `cmp == 6` whose predicate guards an early `EXIT`. The host never culls
/// vertices early, so the result predicate is unconditionally `FALSE` and any unrecognized form
/// fails fast.
pub fn emit_guard_cull(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let imm = x.imm32();
    let pd = x.bits(81, 84);
    let pd2 = x.bits(84, 87);
    let ps = x.bits(87, 90);
    let cmp = x.bits(76, 79);
    let plain =
        pd2 == register_consts::PREDICATE_TRUE_INDEX && ps == register_consts::PREDICATE_TRUE_INDEX;

    if plain && pd == register_consts::PREDICATE_TRUE_INDEX {
        return Ok(());
    }

    let is_vertex = context
        .env()
        .is_some_and(|e| e.stage() == ShaderStage::Vertex);
    if !plain || !is_vertex || !(imm == 0x8000_0000 && cmp == 6) {
        return Err(a_fail(context, "a 0x80d not of the guard band cull"));
    }

    let c_false = context.const_i32(ir_consts::FALSE);
    a_set_pred(context, pd, c_false, false);
    Ok(())
}

pub fn emit_iadd3(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let (a, b, c) = a_alu_srcs(context, x, u, true, false)?;
    let ex = x.bit(74);

    let mut terms = [OperandId::NONE; 5];
    let mut n = 0usize;
    let mut plus_one = 0i32;

    for s in [a, b, c] {
        let mut v = a_get(context, s)?;
        if s.neg {
            v = context.bitwise_not(v);
            if !ex {
                plus_one += 1;
            }
        }
        terms[n] = v;
        n += 1;
    }

    if ex {
        for (lo, not_bit) in [(87u32, 90u32), (77u32, 80u32)] {
            if x.bits(lo, lo + 3) == register_consts::PREDICATE_TRUE_INDEX && x.bit(not_bit) {
                continue;
            }
            let pred = a_pred(context, x, lo, not_bit, u);
            let c1 = context.const_i32(1);
            let c0 = context.const_i32(0);
            terms[n] = context.conditional_select(pred, c1, c0);
            n += 1;
        }
    }

    if plus_one != 0 {
        terms[n] = context.const_i32(plus_one);
        n += 1;
    }

    let o0 = x.bits(81, 84);
    let o1 = x.bits(84, 87);
    let carries =
        o0 != register_consts::PREDICATE_TRUE_INDEX || o1 != register_consts::PREDICATE_TRUE_INDEX;

    let mut sum = terms[0];
    let mut carry_count = context.const_i32(0);

    for &term in terms.iter().take(n).skip(1) {
        let next = context.iadd(sum, term);
        if carries {
            let lt = context.icompare_less_unsigned(next, sum);
            let c1 = context.const_i32(1);
            let c0 = context.const_i32(0);
            let inc = context.conditional_select(lt, c1, c0);
            carry_count = context.iadd(carry_count, inc);
        }
        sum = next;
    }

    a_set(context, x, sum, u);

    if carries {
        let c0 = context.const_i32(0);
        let p0 = context.icompare_not_equal(carry_count, c0);
        a_set_pred(context, o0, p0, u);
        let c1 = context.const_i32(1);
        let p1 = context.icompare_less_unsigned(c1, carry_count);
        a_set_pred(context, o1, p1, u);
    }

    Ok(())
}

fn a_imad_carry_in(context: &mut EmitterContext<'_>, x: AmpereOp, u: bool) -> Option<OperandId> {
    if !x.bit(74) || (x.bits(87, 90) == register_consts::PREDICATE_TRUE_INDEX && x.bit(90)) {
        return None;
    }

    let pred = a_pred(context, x, 87, 90, u);
    let c1 = context.const_i32(1);
    let c0 = context.const_i32(0);
    Some(context.conditional_select(pred, c1, c0))
}

fn a_imad_srcs(
    context: &EmitterContext<'_>,
    x: AmpereOp,
    u: bool,
) -> XlateResult<(ASrc, ASrc, ASrc)> {
    let (a, b, c) = a_alu_srcs(context, x, u, true, false)?;
    Ok((a.with_mods(false, false), b.with_mods(false, false), c))
}

pub fn emit_imad(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let (a, b, c) = a_imad_srcs(context, x, u)?;

    if x.bits(81, 84) != register_consts::PREDICATE_TRUE_INDEX {
        return Err(a_fail(context, "IMAD predicate output"));
    }

    let va = a_get(context, a)?;
    let vb = a_int(context, b)?;
    let mut res = context.imultiply(va, vb);

    if x.bit(74) && c.neg {
        let vc = a_get(context, c)?;
        let not_c = context.bitwise_not(vc);
        res = context.iadd(res, not_c);
    } else if !c.is_zero_reg() {
        let vc = a_int(context, c)?;
        res = context.iadd(res, vc);
    }

    if let Some(carry_in) = a_imad_carry_in(context, x, u) {
        res = context.iadd(res, carry_in);
    }

    a_set(context, x, res, u);
    Ok(())
}

pub fn emit_imad_wide(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let (a, b, c) = a_imad_srcs(context, x, u)?;

    if c.neg {
        return Err(a_fail(context, "IMAD.WIDE negation"));
    }

    let src_a = a_get(context, a)?;
    let src_b = a_get(context, b)?;
    let signed = x.bit(73);

    let mut lo = context.imultiply(src_a, src_b);
    let mut hi = if signed {
        context.multiply_high_s32(src_a, src_b)
    } else {
        context.multiply_high_u32(src_a, src_b)
    };
    let mut carry_out = context.const_i32(0);
    let carry_in = a_imad_carry_in(context, x, u);

    if !c.is_zero_reg() || carry_in.is_some() {
        let c_lo = a_get(context, c)?;
        let mut sum = context.iadd(lo, c_lo);
        let lt0 = context.icompare_less_unsigned(sum, lo);
        let c1_0 = context.const_i32(1);
        let c0_0 = context.const_i32(0);
        let mut carry = context.conditional_select(lt0, c1_0, c0_0);

        if let Some(cin) = carry_in {
            let next = context.iadd(sum, cin);
            let lt1 = context.icompare_less_unsigned(next, sum);
            let c1_1 = context.const_i32(1);
            let c0_1 = context.const_i32(0);
            let c_inc = context.conditional_select(lt1, c1_1, c0_1);
            carry = context.bitwise_or(carry, c_inc);
            sum = next;
        }

        let c_hi = a_get_high(context, c);
        let hi1 = context.iadd(hi, c_hi);
        let hi2 = context.iadd(hi1, carry);

        let lt_h1 = context.icompare_less_unsigned(hi1, hi);
        let c1_h1 = context.const_i32(1);
        let c0_h1 = context.const_i32(0);
        let co1 = context.conditional_select(lt_h1, c1_h1, c0_h1);

        let lt_h2 = context.icompare_less_unsigned(hi2, hi1);
        let c1_h2 = context.const_i32(1);
        let c0_h2 = context.const_i32(0);
        let co2 = context.conditional_select(lt_h2, c1_h2, c0_h2);

        carry_out = context.bitwise_or(co1, co2);
        hi = hi2;
        lo = sum;
    }

    let c0 = context.const_i32(0);
    let co_pred = context.icompare_not_equal(carry_out, c0);
    a_set_pred(context, x.bits(81, 84), co_pred, false);

    let rd = a_rd(x, u);
    let zero = if u {
        register_consts::UNIFORM_ZERO_INDEX
    } else {
        register_consts::REGISTER_ZERO_INDEX
    };

    if rd < zero {
        let dst_lo = a_dest_reg(context, rd, u);
        context.copy(dst_lo, lo);
        if rd + 1 < zero {
            let dst_hi = a_dest_reg(context, rd + 1, u);
            context.copy(dst_hi, hi);
        }
    }

    Ok(())
}

pub fn emit_imad_hi(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (a, b, c) = a_imad_srcs(context, x, false)?;

    if c.neg {
        return Err(a_fail(context, "IMAD.HI negation"));
    }

    let src_a = a_get(context, a)?;
    let src_b = a_int(context, b)?;
    let mut res = if x.bit(73) {
        context.multiply_high_s32(src_a, src_b)
    } else {
        context.multiply_high_u32(src_a, src_b)
    };
    let mut carry_out = context.const_i32(0);
    let carry_in = a_imad_carry_in(context, x, false);

    if !c.is_zero_reg() || carry_in.is_some() {
        let lo = context.imultiply(src_a, src_b);
        let c_lo = a_get(context, c)?;
        let sum = context.iadd(lo, c_lo);
        let lt0 = context.icompare_less_unsigned(sum, lo);
        let c1_0 = context.const_i32(1);
        let c0_0 = context.const_i32(0);
        let mut carry = context.conditional_select(lt0, c1_0, c0_0);

        if let Some(cin) = carry_in {
            let next = context.iadd(sum, cin);
            let lt1 = context.icompare_less_unsigned(next, sum);
            let c1_1 = context.const_i32(1);
            let c0_1 = context.const_i32(0);
            let c_inc = context.conditional_select(lt1, c1_1, c0_1);
            carry = context.bitwise_or(carry, c_inc);
        }

        let c_hi = a_get_high(context, c);
        let hi1 = context.iadd(res, c_hi);
        let hi2 = context.iadd(hi1, carry);

        let lt_h1 = context.icompare_less_unsigned(hi1, res);
        let c1_h1 = context.const_i32(1);
        let c0_h1 = context.const_i32(0);
        let co1 = context.conditional_select(lt_h1, c1_h1, c0_h1);

        let lt_h2 = context.icompare_less_unsigned(hi2, hi1);
        let c1_h2 = context.const_i32(1);
        let c0_h2 = context.const_i32(0);
        let co2 = context.conditional_select(lt_h2, c1_h2, c0_h2);

        carry_out = context.bitwise_or(co1, co2);
        res = hi2;
    }

    let c0 = context.const_i32(0);
    let co_pred = context.icompare_not_equal(carry_out, c0);
    a_set_pred(context, x.bits(81, 84), co_pred, false);
    a_set(context, x, res, false);
    Ok(())
}

pub fn emit_lop3(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let (a, b, c) = a_alu_srcs(context, x, u, false, false)?;

    let va = a_get(context, a)?;
    let vb = a_get(context, b)?;
    let vc = a_get(context, c)?;
    let Some(res) = lop3_from_truth_table(context, va, vb, vc, x.bits(72, 80)) else {
        return Err(a_fail(context, "LOP3 truth table"));
    };

    a_set(context, x, res, u);

    let pd = x.bits(81, 84);
    if pd != register_consts::PREDICATE_TRUE_INDEX {
        let c0 = context.const_i32(0);
        let nz = context.icompare_not_equal(res, c0);
        let q = a_pred(context, x, 87, 90, u);
        let p = if x.bit(80) {
            context.bitwise_and(nz, q)
        } else {
            context.bitwise_or(nz, q)
        };
        a_set_pred(context, pd, p, u);
    }

    Ok(())
}

pub fn emit_shf(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let (a, b, c) = a_alu_srcs(context, x, u, false, false)?;

    let ty = x.bits(73, 75);
    let wide = ty <= 1;
    let signed = matches!(ty, 0 | 2);
    let wrap = x.bit(75);
    let right = x.bit(76);
    let high = x.bit(80);
    let max = if wide { 64 } else { 32 };

    let lo = a_get(context, a)?;
    let mut sh = a_get(context, b)?;
    let hi = a_get(context, c)?;

    if wrap {
        let mask = context.const_i32(max - 1);
        sh = context.bitwise_and(sh, mask);
    } else {
        let cmax = context.const_i32(max);
        sh = context.iminimum_u32(sh, cmax);
    }

    let res = if !right && !high {
        let c32 = context.const_i32(32);
        let lt32 = context.icompare_less_unsigned(sh, c32);
        let shl = context.shift_left(lo, sh);
        let c0 = context.const_i32(0);
        context.conditional_select(lt32, shl, c0)
    } else if right && high {
        let shr = if signed {
            let c31 = context.const_i32(31);
            let sh_clamped = context.iminimum_u32(sh, c31);
            context.shift_right_s32(hi, sh_clamped)
        } else {
            context.shift_right_u32(hi, sh)
        };
        if signed {
            shr
        } else {
            let c32 = context.const_i32(32);
            let lt32 = context.icompare_less_unsigned(sh, c32);
            let c0 = context.const_i32(0);
            context.conditional_select(lt32, shr, c0)
        }
    } else {
        let c0_in = context.const_i32(0);
        let inner = context.icompare_equal(sh, c0_in);
        let c32_u = context.const_i32(32);
        let under32 = context.icompare_less_unsigned(sh, c32_u);
        let c32_b = context.const_i32(32);
        let back = context.isubtract(c32_b, sh);
        let c32_o = context.const_i32(32);
        let over = context.isubtract(sh, c32_o);

        if !right {
            let hi_shl = context.shift_left(hi, sh);
            let lo_shr = context.shift_right_u32(lo, back);
            let v_raw = context.bitwise_or(hi_shl, lo_shr);
            let v = context.conditional_select(inner, hi, v_raw);
            let c32_ov = context.const_i32(32);
            let ov_lt32 = context.icompare_less_unsigned(over, c32_ov);
            let lo_shl = context.shift_left(lo, over);
            let c0_big = context.const_i32(0);
            let big = context.conditional_select(ov_lt32, lo_shl, c0_big);
            context.conditional_select(under32, v, big)
        } else {
            let lo_shr = context.shift_right_u32(lo, sh);
            let hi_shl = context.shift_left(hi, back);
            let v_raw = context.bitwise_or(lo_shr, hi_shl);
            let v = context.conditional_select(inner, lo, v_raw);
            let shifted_hi = if signed {
                let c31 = context.const_i32(31);
                let ov_clamped = context.iminimum_u32(over, c31);
                context.shift_right_s32(hi, ov_clamped)
            } else {
                context.shift_right_u32(hi, over)
            };
            let big = if signed {
                shifted_hi
            } else {
                let c32_ov = context.const_i32(32);
                let ov_lt32 = context.icompare_less_unsigned(over, c32_ov);
                let c0_big = context.const_i32(0);
                context.conditional_select(ov_lt32, shifted_hi, c0_big)
            };
            context.conditional_select(under32, v, big)
        }
    };

    a_set(context, x, res, u);
    Ok(())
}

pub fn emit_lea(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let (a, b, c) = a_alu_srcs(context, x, u, false, false)?;

    let shift = x.bits(75, 80);
    let high = x.bit(80);
    let ex = x.bit(74);
    let neg_inter = x.bit(72);

    let mut src_b = a_get(context, b)?;
    let neg_b = matches!(x.form(), 1 | 5 | 6) && x.bit(63);
    if neg_b {
        src_b = context.bitwise_not(src_b);
    }

    let lo = a_get(context, a)?;
    let mut t = if !high {
        let c_sh = context.const_i32(shift);
        context.shift_left(lo, c_sh)
    } else {
        let hi = if x.bit(73) {
            let c31 = context.const_i32(31);
            context.shift_right_s32(lo, c31)
        } else {
            a_get(context, c)?
        };
        if shift == 0 {
            hi
        } else {
            let c_sh = context.const_i32(shift);
            let hi_shl = context.shift_left(hi, c_sh);
            let c_back = context.const_i32(32 - shift);
            let lo_shr = context.shift_right_u32(lo, c_back);
            context.bitwise_or(hi_shl, lo_shr)
        }
    };

    let mut plus_one = i32::from(neg_b && !ex);
    if neg_inter {
        t = context.bitwise_not(t);
        if !ex {
            plus_one += 1;
        }
    }

    let mut sum = context.iadd(t, src_b);
    let mut carry = context.icompare_less_unsigned(sum, t);

    for _ in 0..plus_one {
        let c1 = context.const_i32(1);
        let next = context.iadd(sum, c1);
        let lt = context.icompare_less_unsigned(next, sum);
        carry = context.bitwise_or(carry, lt);
        sum = next;
    }

    if ex && !(x.bits(87, 90) == register_consts::PREDICATE_TRUE_INDEX && x.bit(90)) {
        let pred = a_pred(context, x, 87, 90, u);
        let c1 = context.const_i32(1);
        let c0 = context.const_i32(0);
        let cin = context.conditional_select(pred, c1, c0);
        let next = context.iadd(sum, cin);
        let lt = context.icompare_less_unsigned(next, sum);
        carry = context.bitwise_or(carry, lt);
        sum = next;
    }

    a_set(context, x, sum, u);
    a_set_pred(context, x.bits(81, 84), carry, u);
    Ok(())
}

pub fn emit_imnmx(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let (a, b) = a_second(context, x, u, false, false)?;

    let src_a = a_get(context, a)?;
    let src_b = a_get(context, b)?;
    let signed = x.bit(73);

    let min = if signed {
        context.iminimum_s32(src_a, src_b)
    } else {
        context.iminimum_u32(src_a, src_b)
    };
    let max = if signed {
        context.imaximum_s32(src_a, src_b)
    } else {
        context.imaximum_u32(src_a, src_b)
    };

    let pred = a_pred(context, x, 87, 90, u);
    let res = context.conditional_select(pred, min, max);
    a_set(context, x, res, u);
    Ok(())
}

pub fn emit_iabs(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let one = a_one(context, x, false, false, false)?;
    let src = a_get(context, one)?;
    let res = context.iabsolute(src);
    a_set(context, x, res, false);
    Ok(())
}

pub fn emit_i2i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);

    if !matches!(x.form(), 1 | 4 | 5 | 6) {
        return Err(a_fail(context, &format!("I2I form {}", x.form())));
    }

    if x.bits(72, 76) != 0 || x.bits(78, 91) != 0 || (x.form() != 4 && x.bits(60, 64) != 0) {
        return Err(a_fail(
            context,
            &format!(
                "I2I with fields 60..63 = {}, 72..75 = {}, 78..90 = {}",
                if x.form() != 4 { x.bits(60, 64) } else { 0 },
                x.bits(72, 76),
                x.bits(78, 91)
            ),
        ));
    }

    let one = a_one(context, x, false, false, false)?;
    let src = a_get(context, one)?;

    let (min, max) = match x.bits(76, 78) {
        0 => (0, i32::from(u8::MAX)),
        1 => (i32::from(i8::MIN), i32::from(i8::MAX)),
        2 => (0, i32::from(u16::MAX)),
        _ => (i32::from(i16::MIN), i32::from(i16::MAX)),
    };
    let cmin = context.const_i32(min);
    let cmax = context.const_i32(max);
    let res = context.iclamp_s32(src, cmin, cmax);

    a_set(context, x, res, false);
    Ok(())
}

pub fn emit_prmt(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let (a, b, c) = a_alu_srcs(context, x, u, false, false)?;
    let mode = x.bits(72, 75);

    if (mode as u32) > u32::from(PMode::RC16.raw()) {
        return Err(a_fail(context, &format!("PRMT mode {mode}")));
    }

    let va = a_get(context, a)?;
    let vb = a_get(context, b)?;
    let vc = a_get(context, c)?;
    let res = emit_prmt_value(context, va, vb, vc, PMode(mode as u8))?;
    a_set(context, x, res, u);
    Ok(())
}

pub fn emit_popc(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let one = a_one(context, x, u, false, false)?;
    let mut src = a_get(context, one)?;

    if x.bit(63) && matches!(x.form(), 1 | 5 | 6) {
        src = context.bitwise_not(src);
    }

    let res = context.bit_count(src);
    a_set(context, x, res, u);
    Ok(())
}

pub fn emit_flo(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);

    if x.bits(81, 84) != register_consts::PREDICATE_TRUE_INDEX {
        return Err(a_fail(context, "FLO predicate output"));
    }

    let one = a_one(context, x, u, false, false)?;
    let mut src = a_get(context, one)?;

    if x.bit(63) && matches!(x.form(), 1 | 5 | 6) {
        src = context.bitwise_not(src);
    }

    let mut res = if x.bit(73) {
        context.find_msb_s32(src)
    } else {
        context.find_msb_u32(src)
    };

    if x.bit(74) {
        let cm1 = context.const_i32(-1);
        let is_valid = context.icompare_not_equal(res, cm1);
        let c31 = context.const_i32(31);
        let flipped = context.bitwise_xor(res, c31);
        res = context.conditional_select(is_valid, flipped, res);
    }

    a_set(context, x, res, u);
    Ok(())
}

pub fn emit_brev(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let one = a_one(context, x, u, false, false)?;
    let src = a_get(context, one)?;
    let res = context.bitfield_reverse(src);
    a_set(context, x, res, u);
    Ok(())
}

pub fn emit_sgxt(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let (a, b) = a_second(context, x, u, false, false)?;

    let mut n = a_get(context, b)?;
    n = if x.bit(75) {
        let c31 = context.const_i32(31);
        context.bitwise_and(n, c31)
    } else {
        let c32 = context.const_i32(32);
        context.iminimum_u32(n, c32)
    };

    let src = a_get(context, a)?;
    let c0_off = context.const_i32(0);
    let extracted = if x.bit(73) {
        context.bitfield_extract_s32(src, c0_off, n)
    } else {
        context.bitfield_extract_u32(src, c0_off, n)
    };
    let c0_cmp = context.const_i32(0);
    let is_zero = context.icompare_equal(n, c0_cmp);
    let c0_res = context.const_i32(0);
    let res = context.conditional_select(is_zero, c0_res, extracted);

    a_set(context, x, res, u);
    Ok(())
}

pub fn emit_bmsk(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);
    let (sa, sb) = a_second(context, x, u, false, false)?;

    let a = a_get(context, sa)?;
    let b = a_get(context, sb)?;
    let c31_a = context.const_i32(31);
    let a1 = context.bitwise_and(a, c31_a);
    let c31_b = context.const_i32(31);
    let b1 = context.bitwise_and(b, c31_b);
    let sum = context.iadd(a1, b1);

    let cm1_0 = context.const_i32(-1);
    let mut mask0 = context.shift_left(cm1_0, a1);
    let c32_s = context.const_i32(32);
    let mut reaches_top = context.icompare_greater_or_equal_unsigned(sum, c32_s);

    if !x.bit(75) {
        let c32_a = context.const_i32(32);
        let a_over = context.icompare_greater_or_equal_unsigned(a, c32_a);
        let c0 = context.const_i32(0);
        mask0 = context.conditional_select(a_over, c0, mask0);
        let c32_b = context.const_i32(32);
        let b_over = context.icompare_greater_or_equal_unsigned(b, c32_b);
        let either_over = context.bitwise_or(a_over, b_over);
        reaches_top = context.bitwise_or(reaches_top, either_over);
    }

    let c0_b1 = context.const_i32(0);
    let b1_zero = context.icompare_equal(b1, c0_b1);
    let cm1_empty = context.const_i32(-1);
    let c31_sum = context.const_i32(31);
    let sum_mod = context.bitwise_and(sum, c31_sum);
    let cm1_sh = context.const_i32(-1);
    let shifted_above = context.shift_left(cm1_sh, sum_mod);
    let mut above = context.conditional_select(b1_zero, cm1_empty, shifted_above);

    let c0_top = context.const_i32(0);
    above = context.conditional_select(reaches_top, c0_top, above);

    let not_above = context.bitwise_not(above);
    let res = context.bitwise_and(mask0, not_above);
    a_set(context, x, res, u);
    Ok(())
}

/// Ampere `0x925` (`APixelCovered`): form 1 yields `1` for covered pixel (`!HelperInvocation`),
/// form 3 yields `SampleId`; any other form or non-fragment stage fails fast.
pub fn emit_pixel_covered(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let form = x.bits(78, 81);
    let is_fragment = context
        .env()
        .is_some_and(|e| e.stage() == ShaderStage::Fragment);

    if (form != 1 && form != 3)
        || x.bits(81, 84) != 7
        || x.bits(24, 32) != 0
        || x.bits(32, 48) != 0
        || !is_fragment
    {
        return Err(a_fail(
            context,
            &format!(
                "0x925 form {form} outside a covered pixel's or sample index read in a pixel shader"
            ),
        ));
    }

    if form == 3 {
        let sid = context.load_io(StorageKind::Input, IoVariable::SampleId, None);
        a_set(context, x, sid, false);
        return Ok(());
    }

    let helper = context.load_io(StorageKind::Input, IoVariable::HelperInvocation, None);
    let c0 = context.const_i32(0);
    let c1 = context.const_i32(1);
    let res = context.conditional_select(helper, c0, c1);
    a_set(context, x, res, false);
    Ok(())
}

// ============================================================================
// Predicates & Warp (R2P / P2R / UP2UR / PLOP3 / PLOP3.SIGN / VOTE / SHFL)
// ============================================================================

pub fn emit_r2p(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let mask = if x.opcode() == 0x804 {
        context.const_i32(x.imm32() as i32)
    } else {
        context.register_parts(x.rb(), RegisterType::Gpr)
    };
    let ra = context.register_parts(x.ra(), RegisterType::Gpr);
    emit_mx_r2p(context, ra, mask, ByteSel(x.bits(76, 78) as u8), false);
    Ok(())
}

pub fn emit_p2r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let mask = if x.opcode() == 0x803 {
        context.const_i32(x.imm32() as i32)
    } else {
        context.register_parts(x.rb(), RegisterType::Gpr)
    };
    let ra = context.register_parts(x.ra(), RegisterType::Gpr);
    let rd = context.register_parts(x.rd(), RegisterType::Gpr);
    emit_mx_p2r(context, ra, rd, mask, ByteSel(x.bits(76, 78) as u8), false);
    Ok(())
}

pub fn emit_up2ur(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);

    if x.bits(76, 78) != 0 {
        return Err(a_fail(context, "UP2UR with a byte select"));
    }

    let mask = (x.imm32() as i32) & 0xff;
    let ra = x.bits(24, 30);
    let mut res = if ra == register_consts::UNIFORM_ZERO_INDEX {
        context.const_i32(0)
    } else {
        let ura = context.register_parts(ra, RegisterType::Uniform);
        let c_not_mask = context.const_i32(!mask);
        context.bitwise_and(ura, c_not_mask)
    };

    for k in 0..7 {
        if (mask & (1 << k)) != 0 {
            let up = a_pred_reg(context, k, true);
            let c_bit = context.const_i32(1 << k);
            let c0 = context.const_i32(0);
            let bit = context.conditional_select(up, c_bit, c0);
            res = context.bitwise_or(res, bit);
        }
    }

    a_set(context, x, res, true);
    Ok(())
}

pub fn emit_plop3(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u = a_uniform(context);

    let a = a_pred(context, x, 87, 90, u);
    let b = a_pred(context, x, 77, 80, u);
    let c = a_pred(context, x, 68, 71, u || x.bit(67));

    let lut0 = x.bits(64, 67) | (x.bits(72, 77) << 3);
    let lut1 = x.bits(16, 24);

    let r0 = a_pred_lut(context, a, b, c, lut0);
    let r1 = a_pred_lut(context, a, b, c, lut1);
    a_set_pred(context, x.bits(81, 84), r0, u);
    a_set_pred(context, x.bits(84, 87), r1, u);
    Ok(())
}

pub fn emit_plop3_sign(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);

    if x.bits(16, 24) != 0
        || x.bits(40, 64) != 0
        || x.bit(80)
        || x.bits(84, 87) != register_consts::PREDICATE_TRUE_INDEX
        || x.bits(87, 91) != 0
    {
        return Err(a_fail(
            context,
            &format!(
                "PLOP3.SIGN with fields 16..23 = 0x{:x}, 40..63 = 0x{:x}, 80 = {}, pd1 = {}, 87..90 = 0x{:x}",
                x.bits(16, 24),
                x.bits(40, 64),
                i32::from(x.bit(80)),
                x.bits(84, 87),
                x.bits(87, 91)
            ),
        ));
    }

    let pd0 = x.bits(81, 84);
    if pd0 == register_consts::PREDICATE_TRUE_INDEX {
        return Ok(());
    }

    let (ra, rb, rc) = a_alu_srcs(context, x, false, false, false)?;
    let va = a_get(context, ra)?;
    let vb = a_get(context, rb)?;
    let vc = a_get(context, rc)?;
    let c0_a = context.const_i32(0);
    let a = context.icompare_less(va, c0_a);
    let c0_b = context.const_i32(0);
    let b = context.icompare_less(vb, c0_b);
    let c0_c = context.const_i32(0);
    let c = context.icompare_less(vc, c0_c);

    let res = a_pred_lut(context, a, b, c, x.bits(72, 80));
    a_set_pred(context, pd0, res, false);
    Ok(())
}

/// Evaluate a 3-input boolean truth table (`APredLut`: `a = 0xf0`, `b = 0xcc`, `c = 0xaa`).
fn a_pred_lut(
    context: &mut EmitterContext<'_>,
    a: OperandId,
    b: OperandId,
    c: OperandId,
    lut: i32,
) -> OperandId {
    let lut = lut & 0xff;
    if lut == 0 {
        return context.const_i32(ir_consts::FALSE);
    }
    if lut == 0xff {
        return context.const_i32(ir_consts::TRUE);
    }

    let mut res: Option<OperandId> = None;

    for m in 0..8 {
        let bit = (if (m & 4) != 0 { 0xf0 } else { 0x0f })
            & (if (m & 2) != 0 { 0xcc } else { 0x33 })
            & (if (m & 1) != 0 { 0xaa } else { 0x55 });

        if (lut & bit) == 0 {
            continue;
        }

        let ta = if (m & 4) != 0 {
            a
        } else {
            context.bitwise_not(a)
        };
        let tb = if (m & 2) != 0 {
            b
        } else {
            context.bitwise_not(b)
        };
        let tc = if (m & 1) != 0 {
            c
        } else {
            context.bitwise_not(c)
        };
        let ab = context.bitwise_and(ta, tb);
        let term = context.bitwise_and(ab, tc);

        res = Some(match res {
            None => term,
            Some(prev) => context.bitwise_or(prev, term),
        });
    }

    res.unwrap_or_else(|| context.const_i32(ir_consts::FALSE))
}

pub fn emit_vote(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let to_uniform = x.opcode() == 0x886;
    let pred = a_pred(context, x, 87, 90, false);

    if let Some(vote) = emit_vote_op(context, VoteMode(x.bits(72, 74) as u8), pred) {
        a_set_pred(context, x.bits(81, 84), vote, to_uniform);
    }

    let rd = a_rd(x, to_uniform);
    let zero = if to_uniform {
        register_consts::UNIFORM_ZERO_INDEX
    } else {
        register_consts::REGISTER_ZERO_INDEX
    };
    if rd != zero {
        let ballot = emit_ballot(context, pred);
        let dst = a_dest_reg(context, rd, to_uniform);
        context.copy(dst, ballot);
    }

    Ok(())
}

pub fn emit_shfl(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let lane_imm = matches!(x.opcode(), 0x989 | 0xf89);
    let c_imm = matches!(x.opcode(), 0x589 | 0xf89);

    let src_a = context.register_parts(x.ra(), RegisterType::Gpr);
    let lane = if lane_imm {
        context.const_i32(x.bits(53, 58))
    } else {
        context.register_parts(x.rb(), RegisterType::Gpr)
    };
    let c = if c_imm {
        context.const_i32(x.bits(40, 53))
    } else {
        context.register_parts(x.rc(), RegisterType::Gpr)
    };

    let (res, valid) = match ShflMode(x.bits(58, 60) as u8) {
        ShflMode::IDX => context.shuffle_pair(src_a, lane, c),
        ShflMode::UP => context.shuffle_up_pair(src_a, lane, c),
        ShflMode::DOWN => context.shuffle_down_pair(src_a, lane, c),
        _ => context.shuffle_xor_pair(src_a, lane, c),
    };

    a_set(context, x, res, false);
    a_set_pred(context, x.bits(81, 84), valid, false);
    Ok(())
}
