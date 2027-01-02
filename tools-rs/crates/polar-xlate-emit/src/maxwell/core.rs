// SPDX-License-Identifier: MIT
//! Core Maxwell instruction emission helpers, ALU helpers, condition-code instructions,
//! NOP, and unimplemented-instruction stubs.
//!
//! Ported 1:1 from:
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmit.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitHelper.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitAluHelper.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitConditionCode.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitNop.cs`
//!
//! Includes Polar `nxnative:` patch:
//! - `NX-054`: `fp_min_max` orders `-0.0` below `+0.0` regardless of operand order, with
//!   fast paths for identical operands, opposite-sign operands, non-zero constants, and
//!   constant predicates.

use polar_xlate_decoders::inst_decoders::{
    BoolOp, Ccc, HalfSwizzle, IDstFmt, ISrcDstFmt, InstCset, InstCsetp, OFmt, VectorSelect,
};
use polar_xlate_ir::{
    ir_consts, register_consts, Instruction, IrArena, NodeId, OperandId, OperandType, RegisterType,
    XlateError, XlateResult,
};

use crate::EmitterContext;

/// Minimum normal positive IEEE-754 binary32 value (`0x0080_0000` = `1.17549435e-38_f32`).
const FLT_MIN_NORMAL_BITS: i32 = 0x0080_0000;
const FLT_MIN_NORMAL: f32 = f32::from_bits(FLT_MIN_NORMAL_BITS as u32);

/// Treat 1D textures/images as 2D (`InstEmit.Sample1DAs2D = true`).
pub const SAMPLE_1D_AS_2D: bool = true;

// ============================================================================
// InstEmitNop.cs & InstEmit.cs unimplemented stubs
// ============================================================================

/// Emit `NOP` (`InstEmitNop.cs`).
#[inline]
pub fn emit_nop(_context: &mut EmitterContext<'_>) -> XlateResult<()> {
    Ok(())
}

/// Emit `VOTEVTG` (`InstEmit.cs`).
///
/// Proprietary instruction that intentionally produces no log and no IR, matching C#.
#[inline]
pub fn emit_votevtg(_context: &mut EmitterContext<'_>) -> XlateResult<()> {
    Ok(())
}

/// Log an unimplemented Maxwell instruction matching `InstEmit.cs` stubs.
#[inline]
pub fn emit_unimplemented_stub(context: &mut EmitterContext<'_>, name: &str) -> XlateResult<()> {
    context.log(&format!("Shader instruction {name} is not implemented."));
    Ok(())
}

// ============================================================================
// InstEmitHelper.cs
// ============================================================================

#[inline]
pub fn get_zf(context: &mut EmitterContext<'_>) -> OperandId {
    context.register_parts(0, RegisterType::Flag)
}

#[inline]
pub fn get_nf(context: &mut EmitterContext<'_>) -> OperandId {
    context.register_parts(1, RegisterType::Flag)
}

#[inline]
pub fn get_cf(context: &mut EmitterContext<'_>) -> OperandId {
    context.register_parts(2, RegisterType::Flag)
}

#[inline]
pub fn get_vf(context: &mut EmitterContext<'_>) -> OperandId {
    context.register_parts(3, RegisterType::Flag)
}

#[inline]
pub fn get_dest(context: &mut EmitterContext<'_>, rd: i32) -> OperandId {
    context.register_parts(rd, RegisterType::Gpr)
}

#[inline]
pub fn get_dest2(context: &mut EmitterContext<'_>, rd: i32) -> OperandId {
    context.register_parts(rd | 1, RegisterType::Gpr)
}

#[inline]
pub fn get_src_cbuf(
    context: &mut EmitterContext<'_>,
    cbuf_slot: i32,
    cbuf_offset: i32,
    is_fp64: bool,
) -> OperandId {
    if is_fp64 {
        let lo = context.cbuf(cbuf_slot, cbuf_offset);
        let hi = context.cbuf(cbuf_slot, cbuf_offset.wrapping_add(1));
        context.pack_double_2x32(lo, hi)
    } else {
        context.cbuf(cbuf_slot, cbuf_offset)
    }
}

#[inline]
pub fn get_src_imm(context: &mut EmitterContext<'_>, imm: i32, is_fp64: bool) -> OperandId {
    if is_fp64 {
        let lo = context.const_i32(0);
        let hi = context.const_i32(imm);
        context.pack_double_2x32(lo, hi)
    } else {
        context.const_i32(imm)
    }
}

#[inline]
pub fn get_src_reg(context: &mut EmitterContext<'_>, reg: i32, is_fp64: bool) -> OperandId {
    if is_fp64 {
        let lo = context.register_parts(reg, RegisterType::Gpr);
        let hi = context.register_parts(reg | 1, RegisterType::Gpr);
        context.pack_double_2x32(lo, hi)
    } else {
        context.register_parts(reg, RegisterType::Gpr)
    }
}

/// Convert IEEE-754 binary16 raw bits into an `f32`, matching .NET `(float)Half`.
#[inline]
pub fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1f) as u32;
    let mant = (bits & 0x03ff) as u32;

    let f32_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut m = mant;
            let mut e: i32 = -14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03ff;
            let f_exp = ((e + 127) as u32) << 23;
            sign | f_exp | (m << 13)
        }
    } else if exp == 0x1f {
        if mant == 0 {
            sign | 0x7f80_0000
        } else {
            sign | 0x7fc0_0000 | (mant << 13)
        }
    } else {
        let f_exp = (exp + (127 - 15)) << 23;
        sign | f_exp | (mant << 13)
    };

    f32::from_bits(f32_bits)
}

pub fn get_half_src_reg(
    context: &mut EmitterContext<'_>,
    swizzle: HalfSwizzle,
    ra: i32,
    negate: bool,
    absolute: bool,
) -> XlateResult<[OperandId; 2]> {
    let reg = get_src_reg(context, ra, false);
    let operands = get_half_unpacked(context, reg, swizzle)?;
    Ok(fp_abs_neg_pair(context, operands, absolute, negate))
}

pub fn get_half_src_cbuf(
    context: &mut EmitterContext<'_>,
    swizzle: HalfSwizzle,
    cbuf_slot: i32,
    cbuf_offset: i32,
    negate: bool,
    absolute: bool,
) -> XlateResult<[OperandId; 2]> {
    let cbuf = get_src_cbuf(context, cbuf_slot, cbuf_offset, false);
    let operands = get_half_unpacked(context, cbuf, swizzle)?;
    Ok(fp_abs_neg_pair(context, operands, absolute, negate))
}

pub fn get_half_src_imm10(
    context: &mut EmitterContext<'_>,
    imm_h0: i32,
    imm_h1: i32,
) -> [OperandId; 2] {
    let low = imm_h0.wrapping_shl(6) as u16;
    let high = imm_h1.wrapping_shl(6) as u16;
    let c0 = context.const_f32(f16_bits_to_f32(low));
    let c1 = context.const_f32(f16_bits_to_f32(high));
    [c0, c1]
}

pub fn get_half_src_imm32(context: &mut EmitterContext<'_>, imm32: i32) -> [OperandId; 2] {
    let low = imm32 as u16;
    let high = ((imm32 as u32) >> 16) as u16;
    let c0 = context.const_f32(f16_bits_to_f32(low));
    let c1 = context.const_f32(f16_bits_to_f32(high));
    [c0, c1]
}

#[inline]
pub fn fp_abs_neg_pair(
    context: &mut EmitterContext<'_>,
    mut operands: [OperandId; 2],
    abs: bool,
    neg: bool,
) -> [OperandId; 2] {
    operands[0] = context.fp_abs_neg(operands[0], abs, neg);
    operands[1] = context.fp_abs_neg(operands[1], abs, neg);
    operands
}

pub fn get_half_unpacked(
    context: &mut EmitterContext<'_>,
    src: OperandId,
    swizzle: HalfSwizzle,
) -> XlateResult<[OperandId; 2]> {
    match swizzle {
        HalfSwizzle::F16 => {
            let lo = context.unpack_half_2x16_low(src);
            let hi = context.unpack_half_2x16_high(src);
            Ok([lo, hi])
        }
        HalfSwizzle::F32 => Ok([src, src]),
        HalfSwizzle::H0_H0 => {
            let lo0 = context.unpack_half_2x16_low(src);
            let lo1 = context.unpack_half_2x16_low(src);
            Ok([lo0, lo1])
        }
        HalfSwizzle::H1_H1 => {
            let hi0 = context.unpack_half_2x16_high(src);
            let hi1 = context.unpack_half_2x16_high(src);
            Ok([hi0, hi1])
        }
        other => Err(XlateError::Internal(format!(
            "Invalid swizzle \"{other:?}\"."
        ))),
    }
}

pub fn get_half_packed(
    context: &mut EmitterContext<'_>,
    swizzle: OFmt,
    results: [OperandId; 2],
    rd: i32,
) -> XlateResult<OperandId> {
    match swizzle {
        OFmt::F16 => Ok(context.pack_half_2x16(results[0], results[1])),
        OFmt::F32 => Ok(results[0]),
        OFmt::MRG_H0 => {
            let h1 = get_half_dest(context, rd, true);
            Ok(context.pack_half_2x16(results[0], h1))
        }
        OFmt::MRG_H1 => {
            let h0 = get_half_dest(context, rd, false);
            Ok(context.pack_half_2x16(h0, results[1]))
        }
        other => Err(XlateError::Internal(format!(
            "Invalid swizzle \"{other:?}\"."
        ))),
    }
}

#[inline]
pub fn get_half_dest(context: &mut EmitterContext<'_>, rd: i32, is_high: bool) -> OperandId {
    let dest = get_dest(context, rd);
    if is_high {
        context.unpack_half_2x16_high(dest)
    } else {
        context.unpack_half_2x16_low(dest)
    }
}

#[inline]
pub fn get_predicate(context: &mut EmitterContext<'_>, pred: i32, not: bool) -> OperandId {
    let mut local = context.register_parts(pred, RegisterType::Predicate);
    if not {
        local = context.bitwise_not(local);
    }
    local
}

#[inline]
pub fn set_dest(context: &mut EmitterContext<'_>, value: OperandId, rd: i32, is_fp64: bool) {
    if is_fp64 {
        let lo_dst = get_dest(context, rd);
        let lo_val = context.unpack_double_2x32_low(value);
        context.copy(lo_dst, lo_val);
        let hi_dst = get_dest2(context, rd);
        let hi_val = context.unpack_double_2x32_high(value);
        context.copy(hi_dst, hi_val);
    } else {
        let dst = get_dest(context, rd);
        context.copy(dst, value);
    }
}

#[inline]
pub const fn imm16_to_sint(imm16: i32) -> i32 {
    (imm16 as i16) as i32
}

#[inline]
pub const fn imm20_to_float(imm20: i32) -> i32 {
    imm20.wrapping_shl(12)
}

#[inline]
pub const fn imm20_to_sint(imm20: i32) -> i32 {
    imm20.wrapping_shl(12) >> 12
}

#[inline]
pub const fn imm24_to_sint(imm24: i32) -> i32 {
    imm24.wrapping_shl(8) >> 8
}

#[inline]
pub fn sign_extend_to_32(
    context: &mut EmitterContext<'_>,
    src: OperandId,
    src_bits: i32,
) -> OperandId {
    let c0 = context.const_i32(0);
    let c_bits = context.const_i32(src_bits);
    context.bitfield_extract_s32(src, c0, c_bits)
}

#[inline]
pub fn zero_extend_to_32(
    context: &mut EmitterContext<'_>,
    src: OperandId,
    src_bits: i32,
) -> OperandId {
    let shift = 32u32.saturating_sub(src_bits as u32);
    let mask = (u32::MAX >> shift) as i32;
    let c_mask = context.const_i32(mask);
    context.bitwise_and(src, c_mask)
}

// ============================================================================
// InstEmitAluHelper.cs
// ============================================================================

/// Try to resolve an FP32 operand to its constant 32-bit IEEE representation
/// (handles `Constant`, `RZ`, and `Copy`/`FPAbs`/`FPNeg` wrappers up to depth 8).
pub fn try_get_const_f32_bits(arena: &IrArena, mut v: OperandId) -> Option<i32> {
    for _ in 0..8 {
        let opnd = arena.operand(v)?;
        match opnd.ty {
            OperandType::Constant => return Some(opnd.value),
            OperandType::Register => {
                if let Some(reg) = opnd.register() {
                    if reg.ty == RegisterType::Gpr
                        && reg.index == register_consts::REGISTER_ZERO_INDEX
                    {
                        return Some(0);
                    }
                }
                return None;
            }
            OperandType::LocalVariable if opnd.asg_op != NodeId::NONE => {
                let op = arena.op(opnd.asg_op)?;
                if op.inst == Instruction::COPY {
                    v = op.get_source(0)?;
                    continue;
                }
                if op.inst == (Instruction::ABSOLUTE | Instruction::FP32) {
                    let inner = try_get_const_f32_bits(arena, op.get_source(0)?)?;
                    return Some(inner & 0x7fff_ffff);
                }
                if op.inst == (Instruction::NEGATE | Instruction::FP32) {
                    let inner = try_get_const_f32_bits(arena, op.get_source(0)?)?;
                    return Some(inner ^ i32::MIN);
                }
                return None;
            }
            _ => return None,
        }
    }
    None
}

fn try_get_const_pred(arena: &IrArena, mut p: OperandId) -> Option<bool> {
    let mut invert = false;
    for _ in 0..8 {
        let opnd = arena.operand(p)?;
        match opnd.ty {
            OperandType::Constant => return Some((opnd.value != 0) ^ invert),
            OperandType::Register => {
                if let Some(reg) = opnd.register() {
                    if matches!(
                        reg.ty,
                        RegisterType::Predicate | RegisterType::UniformPredicate
                    ) && reg.index == register_consts::PREDICATE_TRUE_INDEX
                    {
                        return Some(!invert);
                    }
                }
                return None;
            }
            OperandType::LocalVariable if opnd.asg_op != NodeId::NONE => {
                let op = arena.op(opnd.asg_op)?;
                if op.inst == Instruction::COPY {
                    p = op.get_source(0)?;
                    continue;
                }
                if op.inst == Instruction::BITWISE_NOT {
                    invert = !invert;
                    p = op.get_source(0)?;
                    continue;
                }
                return None;
            }
            _ => return None,
        }
    }
    None
}

#[inline]
pub fn is_non_zero_const_f32(arena: &IrArena, v: OperandId) -> bool {
    try_get_const_f32_bits(arena, v).is_some_and(|bits| (bits & 0x7fff_ffff) != 0)
}

#[inline]
pub fn is_non_nan_const_f32(arena: &IrArena, v: OperandId) -> bool {
    try_get_const_f32_bits(arena, v).is_some_and(|bits| (bits & 0x7fff_ffff) <= 0x7f80_0000)
}

/// True for a normal non-zero float (`|c| >= FLT_MIN`) or `±Inf`: every denormal has the
/// same ordering against `c` as `0.0`, so FTZ on the other operand is a no-op.
#[inline]
pub fn is_normal_non_zero_const_f32(arena: &IrArena, v: OperandId) -> bool {
    try_get_const_f32_bits(arena, v)
        .is_some_and(|bits| (bits & 0x7f80_0000) != 0 && (bits & 0x7fff_ffff) <= 0x7f80_0000)
}

fn try_unwrap_neg32(arena: &IrArena, operand: OperandId) -> Option<OperandId> {
    let opnd = arena.operand(operand)?;
    if opnd.asg_op == NodeId::NONE {
        return None;
    }
    let op = arena.op(opnd.asg_op)?;
    if op.inst == (Instruction::FP32 | Instruction::NEGATE) {
        op.get_source(0)
    } else {
        None
    }
}

pub fn try_unwrap_flush_denormal(arena: &IrArena, operand: OperandId) -> Option<OperandId> {
    let opnd = arena.operand(operand)?;
    if opnd.asg_op == NodeId::NONE {
        return None;
    }
    let sel = arena.op(opnd.asg_op)?;
    if sel.inst != Instruction::CONDITIONAL_SELECT {
        return None;
    }
    let s0 = sel.get_source(0)?;
    let s1 = sel.get_source(1)?;
    let s2 = sel.get_source(2)?;

    let s1_opnd = arena.operand(s1)?;
    if s1_opnd.ty != OperandType::Constant || s1_opnd.value != 0 {
        return None;
    }

    let s0_opnd = arena.operand(s0)?;
    if s0_opnd.asg_op == NodeId::NONE {
        return None;
    }
    let lt = arena.op(s0_opnd.asg_op)?;
    if lt.inst != (Instruction::FP32 | Instruction::COMPARE_LESS) {
        return None;
    }
    let lt_s0 = lt.get_source(0)?;
    let lt_s1 = lt.get_source(1)?;
    let lt_s1_opnd = arena.operand(lt_s1)?;
    if lt_s1_opnd.ty != OperandType::Constant || lt_s1_opnd.value != FLT_MIN_NORMAL_BITS {
        return None;
    }

    let lt_s0_opnd = arena.operand(lt_s0)?;
    if lt_s0_opnd.asg_op == NodeId::NONE {
        return None;
    }
    let abs = arena.op(lt_s0_opnd.asg_op)?;
    if abs.inst != (Instruction::FP32 | Instruction::ABSOLUTE) {
        return None;
    }
    let abs_src = abs.get_source(0)?;
    if is_same_float_operand(arena, abs_src, s2) {
        Some(s2)
    } else {
        None
    }
}

/// True when two float operands provably denote the exact same value (same
/// register/constant/cbuf/SSA local, or identical unary FP Abs/Neg/FTZ wrappers around
/// the same value).
pub fn is_same_float_operand(arena: &IrArena, a: OperandId, b: OperandId) -> bool {
    if a == b {
        return true;
    }

    let (Some(oa), Some(ob)) = (arena.operand(a), arena.operand(b)) else {
        return false;
    };

    if oa.ty == ob.ty
        && matches!(
            oa.ty,
            OperandType::Register | OperandType::Constant | OperandType::ConstantBuffer
        )
    {
        return oa.value == ob.value;
    }

    if oa.asg_op != NodeId::NONE && ob.asg_op != NodeId::NONE {
        if let (Some(op_a), Some(op_b)) = (arena.op(oa.asg_op), arena.op(ob.asg_op)) {
            if op_a.inst == op_b.inst {
                let is_unary_fp = op_a.inst == (Instruction::FP32 | Instruction::ABSOLUTE)
                    || op_a.inst == (Instruction::FP32 | Instruction::NEGATE)
                    || op_a.inst == (Instruction::FP64 | Instruction::ABSOLUTE)
                    || op_a.inst == (Instruction::FP64 | Instruction::NEGATE);
                if is_unary_fp {
                    if let (Some(sa), Some(sb)) = (op_a.get_source(0), op_b.get_source(0)) {
                        return is_same_float_operand(arena, sa, sb);
                    }
                }

                if let (Some(ua), Some(ub)) = (
                    try_unwrap_flush_denormal(arena, a),
                    try_unwrap_flush_denormal(arena, b),
                ) {
                    return is_same_float_operand(arena, ua, ub);
                }
            }
        }
    }

    false
}

/// `nxnative:` (`NX-054`) `FMNMX` and `HMNMX2` order `-0.0` below `+0.0` regardless of
/// operand order: `min(+0, -0) == -0` and `max(+0, -0) == +0`.
///
/// Where both operands are zeros, the minimum is `a | b` (`-0` if either is `-0`) and the
/// maximum is `a & b` (`+0` unless both are `-0`). When either operand is a non-zero
/// constant, `both_zero` is always false and the signed-zero tie-break is omitted; a
/// constant predicate emits only one side. Identical operands (`min/max(x, x) = x`) and
/// opposite-sign operands (`max(x, -x) = |x|`, `min(x, -x) = -|x|`) fold directly.
pub fn fp_min_max(
    context: &mut EmitterContext<'_>,
    is_min: OperandId,
    a: OperandId,
    b: OperandId,
) -> OperandId {
    let const_pred = try_get_const_pred(context.arena, is_min);
    if is_same_float_operand(context.arena, a, b) {
        return a;
    }

    let opp_base = if try_unwrap_neg32(context.arena, b)
        .is_some_and(|nb| is_same_float_operand(context.arena, a, nb))
    {
        Some(a)
    } else if try_unwrap_neg32(context.arena, a)
        .is_some_and(|na| is_same_float_operand(context.arena, na, b))
    {
        Some(b)
    } else {
        None
    };

    if let Some(base) = opp_base {
        let abs_val = context.fp_absolute(base);
        if let Some(pick_min) = const_pred {
            return if pick_min {
                context.fp_negate(abs_val)
            } else {
                abs_val
            };
        }
        let neg_abs = context.fp_negate(abs_val);
        return context.conditional_select(is_min, neg_abs, abs_val);
    }

    if is_non_zero_const_f32(context.arena, a) || is_non_zero_const_f32(context.arena, b) {
        if let Some(pick_min) = const_pred {
            return if pick_min {
                context.fp_minimum(a, b)
            } else {
                context.fp_maximum(a, b)
            };
        }
        let min_v = context.fp_minimum(a, b);
        let max_v = context.fp_maximum(a, b);
        return context.conditional_select(is_min, min_v, max_v);
    }

    let or = context.bitwise_or(a, b);
    let c1 = context.const_i32(1);
    let shifted = context.shift_left(or, c1);
    let c0 = context.const_i32(0);
    let both_zero = context.icompare_equal(shifted, c0);

    if let Some(pick_min) = const_pred {
        return if pick_min {
            let min_v = context.fp_minimum(a, b);
            context.conditional_select(both_zero, or, min_v)
        } else {
            let and = context.bitwise_and(a, b);
            let max_v = context.fp_maximum(a, b);
            context.conditional_select(both_zero, and, max_v)
        };
    }

    let min_v = context.fp_minimum(a, b);
    let min = context.conditional_select(both_zero, or, min_v);
    let and = context.bitwise_and(a, b);
    let max_v = context.fp_maximum(a, b);
    let max = context.conditional_select(both_zero, and, max_v);

    context.conditional_select(is_min, min, max)
}

/// Flush denormal FP32 values to `+0.0` (used by `.FTZ` comparisons).
pub fn flush_denormal(context: &mut EmitterContext<'_>, v: OperandId) -> OperandId {
    if let Some(opnd) = context.arena.operand(v) {
        if opnd.ty == OperandType::Constant {
            return if opnd.as_f32().is_subnormal() {
                context.const_f32(0.0)
            } else {
                v
            };
        }
    }

    let abs = context.fp_absolute(v);
    let flt_min = context.const_f32(FLT_MIN_NORMAL);
    let is_denorm = context.fp_compare_less(abs, flt_min);
    let zero = context.const_f32(0.0);
    context.conditional_select(is_denorm, zero, v)
}

/// Flush denormals for an FP32 comparison, skipping one side when the other is a normal
/// non-zero constant (`|c| >= FLT_MIN` or `±Inf`).
pub fn flush_denormal_for_compare(
    context: &mut EmitterContext<'_>,
    a: OperandId,
    b: OperandId,
    ftz: bool,
) -> (OperandId, OperandId) {
    if !ftz || is_same_float_operand(context.arena, a, b) {
        return (a, b);
    }
    let fa = if is_normal_non_zero_const_f32(context.arena, b) {
        a
    } else {
        flush_denormal(context, a)
    };
    let fb = if is_normal_non_zero_const_f32(context.arena, a) {
        b
    } else {
        flush_denormal(context, b)
    };
    (fa, fb)
}

/// `.FMZ` (Direct3D 9 / NVIDIA multiply-zero mode): returns true when either factor is zero.
pub fn fp_fmz_zero_factor(
    context: &mut EmitterContext<'_>,
    a: OperandId,
    b: OperandId,
) -> OperandId {
    let z0 = context.const_f32(0.0);
    let a_zero = context.fp_compare_equal(a, z0);
    let z1 = context.const_f32(0.0);
    let b_zero = context.fp_compare_equal(b, z1);
    context.bitwise_or(a_zero, b_zero)
}

pub fn fp_apply_fmz(
    context: &mut EmitterContext<'_>,
    fmz: bool,
    a: OperandId,
    b: OperandId,
    res: OperandId,
    zero_product: OperandId,
) -> OperandId {
    if fmz {
        let is_zero = fp_fmz_zero_factor(context, a, b);
        context.conditional_select(is_zero, zero_product, res)
    } else {
        res
    }
}

pub fn get_int_min_dst(ty: IDstFmt) -> XlateResult<i64> {
    match ty {
        IDstFmt::U16 => Ok(i64::from(u16::MIN)),
        IDstFmt::S16 => Ok(i64::from(i16::MIN)),
        IDstFmt::U32 => Ok(i64::from(u32::MIN)),
        IDstFmt::S32 => Ok(i64::from(i32::MIN)),
        other => Err(XlateError::Internal(format!(
            "The type \"{other:?}\" is not a supported integer type."
        ))),
    }
}

pub fn get_int_max_dst(ty: IDstFmt) -> XlateResult<i64> {
    match ty {
        IDstFmt::U16 => Ok(i64::from(u16::MAX)),
        IDstFmt::S16 => Ok(i64::from(i16::MAX)),
        IDstFmt::U32 => Ok(i64::from(u32::MAX)),
        IDstFmt::S32 => Ok(i64::from(i32::MAX)),
        other => Err(XlateError::Internal(format!(
            "The type \"{other:?}\" is not a supported integer type."
        ))),
    }
}

pub fn get_int_min_src_dst(ty: ISrcDstFmt) -> XlateResult<i64> {
    match ty {
        ISrcDstFmt::U8 => Ok(i64::from(u8::MIN)),
        ISrcDstFmt::S8 => Ok(i64::from(i8::MIN)),
        ISrcDstFmt::U16 => Ok(i64::from(u16::MIN)),
        ISrcDstFmt::S16 => Ok(i64::from(i16::MIN)),
        ISrcDstFmt::U32 => Ok(i64::from(u32::MIN)),
        ISrcDstFmt::S32 => Ok(i64::from(i32::MIN)),
        other => Err(XlateError::Internal(format!(
            "The type \"{other:?}\" is not a supported integer type."
        ))),
    }
}

pub fn get_int_max_src_dst(ty: ISrcDstFmt) -> XlateResult<i64> {
    match ty {
        ISrcDstFmt::U8 => Ok(i64::from(u8::MAX)),
        ISrcDstFmt::S8 => Ok(i64::from(i8::MAX)),
        ISrcDstFmt::U16 => Ok(i64::from(u16::MAX)),
        ISrcDstFmt::S16 => Ok(i64::from(i16::MAX)),
        ISrcDstFmt::U32 => Ok(i64::from(u32::MAX)),
        ISrcDstFmt::S32 => Ok(i64::from(i32::MAX)),
        other => Err(XlateError::Internal(format!(
            "The type \"{other:?}\" is not a supported integer type."
        ))),
    }
}

#[inline]
pub fn get_pred_logical_op(
    context: &mut EmitterContext<'_>,
    logic_op: BoolOp,
    input: OperandId,
    pred: OperandId,
) -> OperandId {
    match logic_op {
        BoolOp::AND => context.bitwise_and(input, pred),
        BoolOp::OR => context.bitwise_or(input, pred),
        BoolOp::XOR => context.bitwise_xor(input, pred),
        _ => input,
    }
}

pub fn extend(context: &mut EmitterContext<'_>, src: OperandId, ty: VectorSelect) -> OperandId {
    match ty {
        VectorSelect::U8_B0 => {
            let s = context.const_i32(0);
            let shifted = context.shift_right_u32(src, s);
            zero_extend_to_32(context, shifted, 8)
        }
        VectorSelect::U8_B1 => {
            let s = context.const_i32(8);
            let shifted = context.shift_right_u32(src, s);
            zero_extend_to_32(context, shifted, 8)
        }
        VectorSelect::U8_B2 => {
            let s = context.const_i32(16);
            let shifted = context.shift_right_u32(src, s);
            zero_extend_to_32(context, shifted, 8)
        }
        VectorSelect::U8_B3 => {
            let s = context.const_i32(24);
            let shifted = context.shift_right_u32(src, s);
            zero_extend_to_32(context, shifted, 8)
        }
        VectorSelect::U16_H0 => {
            let s = context.const_i32(0);
            let shifted = context.shift_right_u32(src, s);
            zero_extend_to_32(context, shifted, 16)
        }
        VectorSelect::U16_H1 => {
            let s = context.const_i32(16);
            let shifted = context.shift_right_u32(src, s);
            zero_extend_to_32(context, shifted, 16)
        }
        VectorSelect::S8_B0 => {
            let s = context.const_i32(0);
            let shifted = context.shift_right_u32(src, s);
            sign_extend_to_32(context, shifted, 8)
        }
        VectorSelect::S8_B1 => {
            let s = context.const_i32(8);
            let shifted = context.shift_right_u32(src, s);
            sign_extend_to_32(context, shifted, 8)
        }
        VectorSelect::S8_B2 => {
            let s = context.const_i32(16);
            let shifted = context.shift_right_u32(src, s);
            sign_extend_to_32(context, shifted, 8)
        }
        VectorSelect::S8_B3 => {
            let s = context.const_i32(24);
            let shifted = context.shift_right_u32(src, s);
            sign_extend_to_32(context, shifted, 8)
        }
        VectorSelect::S16_H0 => {
            let s = context.const_i32(0);
            let shifted = context.shift_right_u32(src, s);
            sign_extend_to_32(context, shifted, 16)
        }
        VectorSelect::S16_H1 => {
            let s = context.const_i32(16);
            let shifted = context.shift_right_u32(src, s);
            sign_extend_to_32(context, shifted, 16)
        }
        _ => src,
    }
}

pub fn set_zn_flags(
    context: &mut EmitterContext<'_>,
    dest: OperandId,
    set_cc: bool,
    extended: bool,
) {
    if !set_cc {
        return;
    }

    if extended {
        // Extended multi-word operation: AND the zero flag with the previous ZF so ZF is
        // set only when all words are zero.
        let old_zf = get_zf(context);
        let c0 = context.const_i32(0);
        let is_zero = context.icompare_equal(dest, c0);
        let res = context.bitwise_and(is_zero, old_zf);
        let zf = get_zf(context);
        context.copy(zf, res);
    } else {
        let zf = get_zf(context);
        let c0 = context.const_i32(0);
        let is_zero = context.icompare_equal(dest, c0);
        context.copy(zf, is_zero);
    }

    let nf = get_nf(context);
    let c0 = context.const_i32(0);
    let is_neg = context.icompare_less(dest, c0);
    context.copy(nf, is_neg);
}

pub fn set_fp_zn_flags(
    context: &mut EmitterContext<'_>,
    dest: OperandId,
    set_cc: bool,
    fp_type: Instruction,
) {
    if set_cc {
        let mut zero = context.const_f32(0.0);
        if fp_type == Instruction::FP64 {
            zero = context.fp32_convert_to_fp64(zero);
        }

        let zf = get_zf(context);
        let eq = context.fp_compare_equal_t(dest, zero, fp_type);
        context.copy(zf, eq);
        let nf = get_nf(context);
        let lt = context.fp_compare_less_t(dest, zero, fp_type);
        context.copy(nf, lt);
    }
}

pub fn negate_long(
    context: &mut EmitterContext<'_>,
    low: OperandId,
    high: OperandId,
) -> (OperandId, OperandId) {
    let low = context.bitwise_not(low);
    let high = context.bitwise_not(high);
    let c1 = context.const_i32(1);
    let (low, carry_out) = add_with_carry(context, low, c1);
    let high = context.iadd(high, carry_out);
    (low, high)
}

pub fn add_with_carry(
    context: &mut EmitterContext<'_>,
    lhs: OperandId,
    rhs: OperandId,
) -> (OperandId, OperandId) {
    let result = context.iadd(lhs, rhs);
    // C = Rd < Rn
    let lt = context.icompare_less_unsigned(result, lhs);
    let carry_out = context.inegate(lt);
    (result, carry_out)
}

// ============================================================================
// InstEmitConditionCode.cs
// ============================================================================

pub fn emit_cset(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstCset);

    let res = get_condition(context, op.ccc(), ir_consts::TRUE);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());
    let res = get_pred_logical_op(context, op.bop(), res, src_pred);

    let dest = get_dest(context, op.dest());
    if op.b_val() {
        let one = context.const_f32(1.0);
        let zero = context.const_i32(0);
        let val = context.conditional_select(res, one, zero);
        context.copy(dest, val);
    } else {
        context.copy(dest, res);
    }

    // TODO: CC.
    Ok(())
}

pub fn emit_csetp(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstCsetp);

    let p0_res = get_condition(context, op.ccc(), ir_consts::TRUE);
    let p1_res = context.bitwise_not(p0_res);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());

    let p0_res = get_pred_logical_op(context, op.bop(), p0_res, src_pred);
    let p1_res = get_pred_logical_op(context, op.bop(), p1_res, src_pred);

    let dp0 = context.register_parts(op.dest_pred(), RegisterType::Predicate);
    context.copy(dp0, p0_res);
    let dp1 = context.register_parts(op.dest_pred_inv(), RegisterType::Predicate);
    context.copy(dp1, p1_res);

    // TODO: CC.
    Ok(())
}

/// Evaluate a Maxwell condition code (`Ccc`) into a boolean IR operand
/// (`InstEmitConditionCode.GetCondition`).
pub fn get_condition(context: &mut EmitterContext<'_>, cond: Ccc, default_cond: i32) -> OperandId {
    match cond {
        Ccc::F => context.const_i32(ir_consts::FALSE),
        Ccc::Lt => {
            let nf = get_nf(context);
            let zf = get_zf(context);
            let not_zf = context.bitwise_not(zf);
            let and = context.bitwise_and(nf, not_zf);
            let vf = get_vf(context);
            context.bitwise_xor(and, vf)
        }
        Ccc::Eq => {
            let nf = get_nf(context);
            let not_nf = context.bitwise_not(nf);
            let zf = get_zf(context);
            context.bitwise_and(not_nf, zf)
        }
        Ccc::Le => {
            let nf = get_nf(context);
            let zf = get_zf(context);
            let vf = get_vf(context);
            let or = context.bitwise_or(zf, vf);
            context.bitwise_xor(nf, or)
        }
        Ccc::Gt => {
            let nf = get_nf(context);
            let vf = get_vf(context);
            let xor = context.bitwise_xor(nf, vf);
            let zf = get_zf(context);
            let or = context.bitwise_or(xor, zf);
            context.bitwise_not(or)
        }
        Ccc::Ne => {
            let zf = get_zf(context);
            context.bitwise_not(zf)
        }
        Ccc::Ge => {
            let nf = get_nf(context);
            let vf = get_vf(context);
            let xor = context.bitwise_xor(nf, vf);
            context.bitwise_not(xor)
        }
        Ccc::Num => {
            let nf = get_nf(context);
            let zf = get_zf(context);
            let and = context.bitwise_and(nf, zf);
            context.bitwise_not(and)
        }
        Ccc::Nan => {
            let nf = get_nf(context);
            let zf = get_zf(context);
            context.bitwise_and(nf, zf)
        }
        Ccc::Ltu => {
            let nf = get_nf(context);
            let vf = get_vf(context);
            context.bitwise_xor(nf, vf)
        }
        Ccc::Equ => get_zf(context),
        Ccc::Leu => {
            let nf = get_nf(context);
            let vf = get_vf(context);
            let xor = context.bitwise_xor(nf, vf);
            let zf = get_zf(context);
            context.bitwise_or(xor, zf)
        }
        Ccc::Gtu => {
            let nf = get_nf(context);
            let not_nf = context.bitwise_not(nf);
            let vf = get_vf(context);
            let zf = get_zf(context);
            let or = context.bitwise_or(vf, zf);
            context.bitwise_xor(not_nf, or)
        }
        Ccc::Neu => {
            let nf = get_nf(context);
            let zf = get_zf(context);
            let not_zf = context.bitwise_not(zf);
            context.bitwise_or(nf, not_zf)
        }
        Ccc::Geu => {
            let nf = get_nf(context);
            let not_nf = context.bitwise_not(nf);
            let zf = get_zf(context);
            let or = context.bitwise_or(not_nf, zf);
            let vf = get_vf(context);
            context.bitwise_xor(or, vf)
        }
        Ccc::T => context.const_i32(ir_consts::TRUE),
        Ccc::Off => {
            let vf = get_vf(context);
            context.bitwise_not(vf)
        }
        Ccc::Lo => {
            let cf = get_cf(context);
            context.bitwise_not(cf)
        }
        Ccc::Sff => {
            let nf = get_nf(context);
            context.bitwise_not(nf)
        }
        Ccc::Ls => {
            let zf = get_zf(context);
            let cf = get_cf(context);
            let not_cf = context.bitwise_not(cf);
            context.bitwise_or(zf, not_cf)
        }
        Ccc::Hi => {
            let cf = get_cf(context);
            let zf = get_zf(context);
            let not_zf = context.bitwise_not(zf);
            context.bitwise_and(cf, not_zf)
        }
        Ccc::Sft => get_nf(context),
        Ccc::Hs => get_cf(context),
        Ccc::Oft => get_vf(context),
        Ccc::Rle => {
            let nf = get_nf(context);
            let zf = get_zf(context);
            context.bitwise_or(nf, zf)
        }
        Ccc::Rgt => {
            let nf = get_nf(context);
            let zf = get_zf(context);
            let or = context.bitwise_or(nf, zf);
            context.bitwise_not(or)
        }
        _ => context.const_i32(default_cond),
    }
}
