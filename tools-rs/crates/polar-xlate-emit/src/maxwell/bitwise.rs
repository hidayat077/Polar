// SPDX-License-Identifier: MIT
//! Maxwell bitwise, logical (LOP/LOP3), shift, bitfield, and byte-permute emitters.
//!
//! Ported 1:1 from:
//! - `Ryujinx.Graphics.Shader/Instructions/Lop3Expression.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitIntegerLogical.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitShift.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitBitfield.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitPermute.cs`

use polar_xlate_decoders::inst_decoders::{
    InstBfeC, InstBfeI, InstBfeR, InstBfiC, InstBfiI, InstBfiR, InstBfiRc, InstFloC, InstFloI,
    InstFloR, InstLop32i, InstLop3C, InstLop3I, InstLop3R, InstLopC, InstLopI, InstLopR, InstPopcC,
    InstPopcI, InstPopcR, InstPrmtC, InstPrmtI, InstPrmtR, InstPrmtRc, InstShfLI, InstShfLR,
    InstShfRI, InstShfRR, InstShlC, InstShlI, InstShlR, InstShrC, InstShrI, InstShrR, LogicOp,
    MaxShift, PMode, PredicateOp,
};
use polar_xlate_ir::{
    ir_consts, register_consts, OperandId, OperandType, RegisterType, XlateError, XlateResult,
};

use super::core::{get_dest, get_src_cbuf, get_src_imm, get_src_reg, imm20_to_sint, set_zn_flags};
use crate::EmitterContext;

const PT: i32 = register_consts::PREDICATE_TRUE_INDEX;

// ============================================================================
// Lop3Expression.cs
// ============================================================================

/// Synthesize a 3-input bitwise IR expression from an 8-bit truth table (`Lop3Expression.cs`).
///
/// Shared by Maxwell (`LOP3`) and Ampere (`ALop3`).
pub fn lop3_from_truth_table(
    context: &mut EmitterContext<'_>,
    src_a: OperandId,
    src_b: OperandId,
    src_c: OperandId,
    imm: i32,
) -> Option<OperandId> {
    let base_imm = (imm & 0xff) as u8;

    for i in 0..0x40 {
        let mut curr_imm = base_imm;
        let mut x = src_a;
        let mut y = src_b;
        let mut z = src_c;

        if (i & 0x01) != 0 {
            core::mem::swap(&mut x, &mut y);
            curr_imm = permute_table(curr_imm, 7, 6, 3, 2, 5, 4, 1, 0);
        }

        if (i & 0x02) != 0 {
            core::mem::swap(&mut x, &mut z);
            curr_imm = permute_table(curr_imm, 7, 3, 5, 1, 6, 2, 4, 0);
        }

        if (i & 0x04) != 0 {
            core::mem::swap(&mut y, &mut z);
            curr_imm = permute_table(curr_imm, 7, 5, 6, 4, 3, 1, 2, 0);
        }

        if (i & 0x08) != 0 {
            x = context.bitwise_not(x);
            curr_imm = permute_table(curr_imm, 3, 2, 1, 0, 7, 6, 5, 4);
        }

        if (i & 0x10) != 0 {
            y = context.bitwise_not(y);
            curr_imm = permute_table(curr_imm, 5, 4, 7, 6, 1, 0, 3, 2);
        }

        if (i & 0x20) != 0 {
            z = context.bitwise_not(z);
            curr_imm = permute_table(curr_imm, 6, 7, 4, 5, 2, 3, 0, 1);
        }

        if let Some(result) = lop3_expr(curr_imm, context, x, y, z) {
            return Some(result);
        }

        if let Some(not_result) = lop3_expr(!curr_imm, context, x, y, z) {
            return Some(context.bitwise_not(not_result));
        }
    }

    None
}

fn lop3_expr(
    imm: u8,
    context: &mut EmitterContext<'_>,
    x: OperandId,
    y: OperandId,
    z: OperandId,
) -> Option<OperandId> {
    match imm {
        0x00 => Some(context.const_i32(0)),      // False
        0xff => Some(context.const_i32(-1)),     // True
        0xf0 => Some(x),                         // In: a
        0xc0 => Some(context.bitwise_and(x, y)), // And2: a & b
        0xfc => Some(context.bitwise_or(x, y)),  // Or2: a | b
        0x3c => Some(context.bitwise_xor(x, y)), // Xor2: a ^ b
        0x80 => {
            // And3: a & b & c
            let yz = context.bitwise_and(y, z);
            Some(context.bitwise_and(x, yz))
        }
        0xfe => {
            // Or3: a | b | c
            let yz = context.bitwise_or(y, z);
            Some(context.bitwise_or(x, yz))
        }
        0x60 => {
            // XorAnd: a & (b ^ c)
            let yz = context.bitwise_xor(y, z);
            Some(context.bitwise_and(x, yz))
        }
        0xf6 => {
            // XorOr: a | (b ^ c)
            let yz = context.bitwise_xor(y, z);
            Some(context.bitwise_or(x, yz))
        }
        0xe0 => {
            // OrAnd: a & (b | c)
            let yz = context.bitwise_or(y, z);
            Some(context.bitwise_and(x, yz))
        }
        0xf8 => {
            // AndOr: a | (b & c)
            let yz = context.bitwise_and(y, z);
            Some(context.bitwise_or(x, yz))
        }
        0x16 => {
            // Onehot: (x | y) ^ (z | (x & y))
            let xy_or = context.bitwise_or(x, y);
            let xy_and = context.bitwise_and(x, y);
            let rhs = context.bitwise_or(z, xy_and);
            Some(context.bitwise_xor(xy_or, rhs))
        }
        0xe8 => {
            // Majority: (x | y) & (z | (x & y))
            let xy_or = context.bitwise_or(x, y);
            let xy_and = context.bitwise_and(x, y);
            let rhs = context.bitwise_or(z, xy_and);
            Some(context.bitwise_and(xy_or, rhs))
        }
        0x7e => {
            // InverseGamble: (x ^ y) | (x ^ z)
            let xy = context.bitwise_xor(x, y);
            let xz = context.bitwise_xor(x, z);
            Some(context.bitwise_or(xy, xz))
        }
        0x1a => {
            // Dot: (x ^ z) & (~y | z)
            let xz = context.bitwise_xor(x, z);
            let not_y = context.bitwise_not(y);
            let rhs = context.bitwise_or(not_y, z);
            Some(context.bitwise_and(xz, rhs))
        }
        0xca => {
            // Mux: (x & y) | (~x & z)
            let xy = context.bitwise_and(x, y);
            let not_x = context.bitwise_not(x);
            let rhs = context.bitwise_and(not_x, z);
            Some(context.bitwise_or(xy, rhs))
        }
        0x78 => {
            // AndXor: a ^ (b & c)
            let yz = context.bitwise_and(y, z);
            Some(context.bitwise_xor(x, yz))
        }
        0x1e => {
            // OrXor: a ^ (b | c)
            let yz = context.bitwise_or(y, z);
            Some(context.bitwise_xor(x, yz))
        }
        0x96 => {
            // Xor3: a ^ b ^ c
            let yz = context.bitwise_xor(y, z);
            Some(context.bitwise_xor(x, yz))
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
const fn permute_table(
    imm: u8,
    bit7: u8,
    bit6: u8,
    bit5: u8,
    bit4: u8,
    bit3: u8,
    bit2: u8,
    bit1: u8,
    bit0: u8,
) -> u8 {
    let mut result = 0u8;
    result |= (imm & 1) << bit0;
    result |= ((imm >> 1) & 1) << bit1;
    result |= ((imm >> 2) & 1) << bit2;
    result |= ((imm >> 3) & 1) << bit3;
    result |= ((imm >> 4) & 1) << bit4;
    result |= ((imm >> 5) & 1) << bit5;
    result |= ((imm >> 6) & 1) << bit6;
    result |= ((imm >> 7) & 1) << bit7;
    result
}

// ============================================================================
// InstEmitIntegerLogical.cs
// ============================================================================

pub fn emit_lop_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLopR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    emit_lop(
        context,
        op.lop(),
        op.predicate_op(),
        src_a,
        src_b,
        op.dest(),
        op.dest_pred(),
        op.neg_a(),
        op.neg_b(),
        op.x(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_lop_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLopI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    emit_lop(
        context,
        op.logic_op(),
        op.predicate_op(),
        src_a,
        src_b,
        op.dest(),
        op.dest_pred(),
        op.neg_a(),
        op.neg_b(),
        op.x(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_lop_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLopC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_lop(
        context,
        op.logic_op(),
        op.predicate_op(),
        src_a,
        src_b,
        op.dest(),
        op.dest_pred(),
        op.neg_a(),
        op.neg_b(),
        op.x(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_lop32i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLop32i);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, op.imm32(), false);
    emit_lop(
        context,
        op.logic_op(),
        PredicateOp::F,
        src_a,
        src_b,
        op.dest(),
        PT,
        op.neg_a(),
        op.neg_b(),
        op.x(),
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_lop3_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLop3R);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_lop3(
        context,
        op.imm(),
        op.predicate_op(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.dest_pred(),
        op.x(),
        op.write_cc(),
    )
}

pub fn emit_lop3_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLop3I);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_lop3(
        context,
        op.imm(),
        PredicateOp::F,
        src_a,
        src_b,
        src_c,
        op.dest(),
        PT,
        false,
        op.write_cc(),
    )
}

pub fn emit_lop3_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLop3C);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_lop3(
        context,
        op.imm(),
        PredicateOp::F,
        src_a,
        src_b,
        src_c,
        op.dest(),
        PT,
        false,
        op.write_cc(),
    )
}

#[allow(clippy::too_many_arguments)]
fn emit_lop(
    context: &mut EmitterContext<'_>,
    logic_op: LogicOp,
    pred_op: PredicateOp,
    src_a: OperandId,
    src_b: OperandId,
    rd: i32,
    dest_pred: i32,
    invert_a: bool,
    invert_b: bool,
    extended: bool,
    write_cc: bool,
) {
    let src_a = context.bitwise_not_cond(src_a, invert_a);
    let src_b = context.bitwise_not_cond(src_b, invert_b);

    let res = match logic_op {
        LogicOp::AND => context.bitwise_and(src_a, src_b),
        LogicOp::OR => context.bitwise_or(src_a, src_b),
        LogicOp::XOR => context.bitwise_xor(src_a, src_b),
        _ => src_b,
    };

    emit_lop_pred_write(context, res, pred_op, dest_pred);
    let dest = get_dest(context, rd);
    context.copy(dest, res);
    set_zn_flags(context, res, write_cc, extended);
}

#[allow(clippy::too_many_arguments)]
fn emit_lop3(
    context: &mut EmitterContext<'_>,
    truth_table: i32,
    pred_op: PredicateOp,
    src_a: OperandId,
    src_b: OperandId,
    src_c: OperandId,
    rd: i32,
    dest_pred: i32,
    extended: bool,
    write_cc: bool,
) -> XlateResult<()> {
    let res =
        lop3_from_truth_table(context, src_a, src_b, src_c, truth_table).ok_or_else(|| {
            XlateError::Internal(format!(
                "Failed to synthesize LOP3 truth table 0x{:02x}",
                truth_table & 0xff
            ))
        })?;

    emit_lop_pred_write(context, res, pred_op, dest_pred);
    let dest = get_dest(context, rd);
    context.copy(dest, res);
    set_zn_flags(context, res, write_cc, extended);
    Ok(())
}

fn emit_lop_pred_write(
    context: &mut EmitterContext<'_>,
    result: OperandId,
    pred_op: PredicateOp,
    pred: i32,
) {
    if pred != register_consts::PREDICATE_TRUE_INDEX {
        let p_res = if pred_op == PredicateOp::F {
            context.const_i32(ir_consts::FALSE)
        } else if pred_op == PredicateOp::T {
            context.const_i32(ir_consts::TRUE)
        } else if pred_op == PredicateOp::Z {
            let c0 = context.const_i32(0);
            context.icompare_equal(result, c0)
        } else {
            let c0 = context.const_i32(0);
            context.icompare_not_equal(result, c0)
        };

        let pred_dst = context.register_parts(pred, RegisterType::Predicate);
        context.copy(pred_dst, p_res);
    }
}

// ============================================================================
// InstEmitShift.cs
// ============================================================================

pub fn emit_shf_l_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstShfLR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_shf(
        context,
        op.max_shift(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.m(),
        true,
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_shf_r_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstShfRR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_shf(
        context,
        op.max_shift(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.m(),
        false,
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_shf_l_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstShfLI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = context.const_i32(op.imm6());
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_shf(
        context,
        op.max_shift(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.m(),
        true,
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_shf_r_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstShfRI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = context.const_i32(op.imm6());
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_shf(
        context,
        op.max_shift(),
        src_a,
        src_b,
        src_c,
        op.dest(),
        op.m(),
        false,
        op.write_cc(),
    );
    Ok(())
}

pub fn emit_shl_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstShlR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    emit_shl(context, src_a, src_b, op.dest(), op.m());
    Ok(())
}

pub fn emit_shl_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstShlI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    emit_shl(context, src_a, src_b, op.dest(), op.m());
    Ok(())
}

pub fn emit_shl_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstShlC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_shl(context, src_a, src_b, op.dest(), op.m());
    Ok(())
}

pub fn emit_shr_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstShrR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    emit_shr(
        context,
        src_a,
        src_b,
        op.dest(),
        op.m(),
        op.brev(),
        op.signed(),
    );
    Ok(())
}

pub fn emit_shr_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstShrI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    emit_shr(
        context,
        src_a,
        src_b,
        op.dest(),
        op.m(),
        op.brev(),
        op.signed(),
    );
    Ok(())
}

pub fn emit_shr_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstShrC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_shr(
        context,
        src_a,
        src_b,
        op.dest(),
        op.m(),
        op.brev(),
        op.signed(),
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_shf(
    context: &mut EmitterContext<'_>,
    max_shift: MaxShift,
    src_a: OperandId,
    mut src_b: OperandId,
    src_c: OperandId,
    rd: i32,
    mask: bool,
    left: bool,
    write_cc: bool,
) {
    let is_long_shift = max_shift == MaxShift::U64 || max_shift == MaxShift::S64;
    let signed_shift = max_shift == MaxShift::S64;
    let max_shift_const = if is_long_shift { 64 } else { 32 };

    if mask {
        let c_mask = context.const_i32(max_shift_const - 1);
        src_b = context.bitwise_and(src_b, c_mask);
    }

    let mut res;

    if left {
        // res = (C << B) | (A >> (32 - B))
        res = context.shift_left(src_c, src_b);
        let c32 = context.const_i32(32);
        let inv_b = context.isubtract(c32, src_b);
        let right = context.shift_right_u32(src_a, inv_b);
        res = context.bitwise_or(res, right);

        if is_long_shift {
            // res = B >= 32 ? A << (B - 32) : res
            let c32_a = context.const_i32(32);
            let b_minus_32 = context.isubtract(src_b, c32_a);
            let lower_shift = context.shift_left(src_a, b_minus_32);

            let c32_b = context.const_i32(32);
            let shift_gt_31 = context.icompare_greater_or_equal_unsigned(src_b, c32_b);
            res = context.conditional_select(shift_gt_31, lower_shift, res);
        }
    } else {
        // res = (A >> B) | (C << (32 - B))
        res = context.shift_right_u32(src_a, src_b);
        let c32 = context.const_i32(32);
        let inv_b = context.isubtract(c32, src_b);
        let left_part = context.shift_left(src_c, inv_b);
        res = context.bitwise_or(res, left_part);

        if is_long_shift {
            // res = B >= 32 ? C >> (B - 32) : res
            let c32_a = context.const_i32(32);
            let b_minus_32 = context.isubtract(src_b, c32_a);
            let upper_shift = if signed_shift {
                context.shift_right_s32(src_c, b_minus_32)
            } else {
                context.shift_right_u32(src_c, b_minus_32)
            };

            let c32_b = context.const_i32(32);
            let shift_gt_31 = context.icompare_greater_or_equal_unsigned(src_b, c32_b);
            res = context.conditional_select(shift_gt_31, upper_shift, res);
        }
    }

    if !mask {
        // Clamped shift value.
        let c_max = context.const_i32(max_shift_const);
        let is_lt_max = context.icompare_less_unsigned(src_b, c_max);
        let c0 = context.const_i32(0);
        res = context.conditional_select(is_lt_max, res, c0);
    }

    let dest = get_dest(context, rd);
    context.copy(dest, res);

    if write_cc {
        set_zn_flags(context, res, write_cc, false);
    }

    // TODO: X.
}

fn emit_shl(
    context: &mut EmitterContext<'_>,
    src_a: OperandId,
    mut src_b: OperandId,
    rd: i32,
    mask: bool,
) {
    if mask {
        let c_mask = context.const_i32(0x1f);
        src_b = context.bitwise_and(src_b, c_mask);
    }

    let mut res = context.shift_left(src_a, src_b);

    if !mask {
        let c32 = context.const_i32(32);
        let is_lt_32 = context.icompare_less_unsigned(src_b, c32);
        let c0 = context.const_i32(0);
        res = context.conditional_select(is_lt_32, res, c0);
    }

    // TODO: X, CC.
    let dest = get_dest(context, rd);
    context.copy(dest, res);
}

fn emit_shr(
    context: &mut EmitterContext<'_>,
    mut src_a: OperandId,
    mut src_b: OperandId,
    rd: i32,
    mask: bool,
    bit_reverse: bool,
    is_signed: bool,
) {
    if bit_reverse {
        src_a = context.bitfield_reverse(src_a);
    }

    if mask {
        let c_mask = context.const_i32(0x1f);
        src_b = context.bitwise_and(src_b, c_mask);
    }

    let mut res = if is_signed {
        context.shift_right_s32(src_a, src_b)
    } else {
        context.shift_right_u32(src_a, src_b)
    };

    if !mask {
        let res_shift_by_32 = if is_signed {
            let c31 = context.const_i32(31);
            context.shift_right_s32(src_a, c31)
        } else {
            context.const_i32(0)
        };

        let c32 = context.const_i32(32);
        let is_lt_32 = context.icompare_less_unsigned(src_b, c32);
        res = context.conditional_select(is_lt_32, res, res_shift_by_32);
    }

    // TODO: X, CC.
    let dest = get_dest(context, rd);
    context.copy(dest, res);
}

// ============================================================================
// InstEmitBitfield.cs
// ============================================================================

pub fn emit_bfe_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstBfeR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    emit_bfe(context, src_a, src_b, op.dest(), op.brev(), op.signed());
    Ok(())
}

pub fn emit_bfe_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstBfeI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    emit_bfe(context, src_a, src_b, op.dest(), op.brev(), op.signed());
    Ok(())
}

pub fn emit_bfe_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstBfeC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_bfe(context, src_a, src_b, op.dest(), op.brev(), op.signed());
    Ok(())
}

pub fn emit_bfi_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstBfiR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_bfi(context, src_a, src_b, src_c, op.dest());
    Ok(())
}

pub fn emit_bfi_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstBfiI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_bfi(context, src_a, src_b, src_c, op.dest());
    Ok(())
}

pub fn emit_bfi_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstBfiC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    let src_c = get_src_reg(context, op.src_c(), false);
    emit_bfi(context, src_a, src_b, src_c, op.dest());
    Ok(())
}

pub fn emit_bfi_rc(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstBfiRc);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_c(), false);
    let src_c = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_bfi(context, src_a, src_b, src_c, op.dest());
    Ok(())
}

pub fn emit_flo_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFloR);
    let src = get_src_reg(context, op.src_b(), false);
    emit_flo(context, src, op.dest(), op.neg_b(), op.sh(), op.signed());
    Ok(())
}

pub fn emit_flo_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFloI);
    let src = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    emit_flo(context, src, op.dest(), op.neg_b(), op.sh(), op.signed());
    Ok(())
}

pub fn emit_flo_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstFloC);
    let src = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_flo(context, src, op.dest(), op.neg_b(), op.sh(), op.signed());
    Ok(())
}

pub fn emit_popc_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstPopcR);
    let src = get_src_reg(context, op.src_b(), false);
    emit_popc(context, src, op.dest(), op.neg_b());
    Ok(())
}

pub fn emit_popc_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstPopcI);
    let src = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    emit_popc(context, src, op.dest(), op.neg_b());
    Ok(())
}

pub fn emit_popc_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstPopcC);
    let src = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_popc(context, src, op.dest(), op.neg_b());
    Ok(())
}

fn emit_bfe(
    context: &mut EmitterContext<'_>,
    mut src_a: OperandId,
    src_b: OperandId,
    rd: i32,
    bit_reverse: bool,
    is_signed: bool,
) {
    if bit_reverse {
        src_a = context.bitfield_reverse(src_a);
    }

    let c_ff = context.const_i32(0xff);
    let position = context.bitwise_and(src_b, c_ff);

    let c8_a = context.const_i32(8);
    let c8_b = context.const_i32(8);
    let size = context.bitfield_extract_u32(src_b, c8_a, c8_b);

    let res = if is_signed {
        context.bitfield_extract_s32(src_a, position, size)
    } else {
        context.bitfield_extract_u32(src_a, position, size)
    };

    let dest = get_dest(context, rd);
    context.copy(dest, res);

    // TODO: CC, X, corner cases.
}

fn emit_bfi(
    context: &mut EmitterContext<'_>,
    src_a: OperandId,
    src_b: OperandId,
    src_c: OperandId,
    rd: i32,
) {
    let c_ff = context.const_i32(0xff);
    let position = context.bitwise_and(src_b, c_ff);

    let c8_a = context.const_i32(8);
    let c8_b = context.const_i32(8);
    let size = context.bitfield_extract_u32(src_b, c8_a, c8_b);

    let res = context.bitfield_insert(src_c, src_a, position, size);
    let dest = get_dest(context, rd);
    context.copy(dest, res);
}

fn emit_flo(
    context: &mut EmitterContext<'_>,
    src: OperandId,
    rd: i32,
    invert: bool,
    sh: bool,
    is_signed: bool,
) {
    let src_b = context.bitwise_not_cond(src, invert);

    let res = if sh {
        let rev = context.bitfield_reverse(src_b);
        context.find_lsb(rev)
    } else if is_signed {
        context.find_msb_s32(src_b)
    } else {
        context.find_msb_u32(src_b)
    };

    let dest = get_dest(context, rd);
    context.copy(dest, res);
}

fn emit_popc(context: &mut EmitterContext<'_>, src: OperandId, rd: i32, invert: bool) {
    let src_b = context.bitwise_not_cond(src, invert);
    let res = context.bit_count(src_b);
    let dest = get_dest(context, rd);
    context.copy(dest, res);
}

// ============================================================================
// InstEmitPermute.cs
// ============================================================================

pub fn emit_prmt_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstPrmtR);
    let a = get_src_reg(context, op.src_a(), false);
    let sel = get_src_reg(context, op.src_b(), false);
    let b = get_src_reg(context, op.src_c(), false);
    emit_prmt(context, a, sel, b, op.dest(), op.p_mode())
}

pub fn emit_prmt_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstPrmtI);
    let a = get_src_reg(context, op.src_a(), false);
    let sel = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    let b = get_src_reg(context, op.src_c(), false);
    emit_prmt(context, a, sel, b, op.dest(), op.p_mode())
}

pub fn emit_prmt_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstPrmtC);
    let a = get_src_reg(context, op.src_a(), false);
    let sel = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    let b = get_src_reg(context, op.src_c(), false);
    emit_prmt(context, a, sel, b, op.dest(), op.p_mode())
}

pub fn emit_prmt_rc(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstPrmtRc);
    // The register at bit 39 is the selector; the constant buffer supplies the upper four bytes.
    let a = get_src_reg(context, op.src_a(), false);
    let sel = get_src_reg(context, op.src_c(), false);
    let b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_prmt(context, a, sel, b, op.dest(), op.p_mode())
}

fn emit_prmt(
    context: &mut EmitterContext<'_>,
    a: OperandId,
    selector: OperandId,
    b: OperandId,
    rd: i32,
    mode: PMode,
) -> XlateResult<()> {
    if mode.raw() > PMode::RC16.raw() {
        return Err(XlateError::Internal(format!(
            "Maxwell PRMT mode {} is not supported.",
            mode.raw()
        )));
    }
    let val = emit_prmt_value(context, a, selector, b, mode)?;
    let dest = get_dest(context, rd);
    context.copy(dest, val);
    Ok(())
}

/// PRMT byte permutation shared by Maxwell and Ampere (`InstEmitPermute.EmitPrmtValue`):
/// byte `i` of the result is byte `k` of `{high:low}` (`k & 4` picks `high`).
///
/// Mode `0` (generic/index) reads nibble `i` of `selector` and replicates that byte's sign
/// when bit 3 is set. Modes `1..=6` (`F4E`, `B4E`, `RC8`, `ECL`, `ECR`, `RC16`) take
/// `s = selector & 3` with no sign replication.
pub fn emit_prmt_value(
    context: &mut EmitterContext<'_>,
    low: OperandId,
    selector: OperandId,
    high: OperandId,
    mode: PMode,
) -> XlateResult<OperandId> {
    let mut result = context.const_i32(0);
    let selector_const = context
        .arena
        .operand(selector)
        .filter(|opnd| opnd.ty == OperandType::Constant)
        .map(|opnd| opnd.value);

    let select = if mode.raw() == 0 || selector_const.is_some() {
        OperandId::NONE
    } else {
        let c3 = context.const_i32(3);
        context.bitwise_and(selector, c3)
    };

    for i in 0..4i32 {
        let mut byte_value;

        if let Some(sel_val) = selector_const {
            let k = if mode.raw() == 0 {
                (sel_val >> (i * 4)) & 0xf
            } else {
                prmt_index(mode, sel_val & 3, i)?
            };
            let source = if (k & 4) != 0 { high } else { low };
            let bit_pos = context.const_i32((k & 3) * 8);
            let c8 = context.const_i32(8);
            byte_value = context.bitfield_extract_u32(source, bit_pos, c8);

            if (k & 8) != 0 {
                let c24 = context.const_i32(24);
                let shl = context.shift_left(byte_value, c24);
                let c31 = context.const_i32(31);
                byte_value = context.shift_right_s32(shl, c31);
            }
        } else {
            let index = match mode {
                PMode(0) => {
                    let pos = context.const_i32(i * 4);
                    let c4 = context.const_i32(4);
                    context.bitfield_extract_u32(selector, pos, c4)
                }
                PMode::F4E => {
                    let ci = context.const_i32(i);
                    context.iadd(select, ci)
                }
                PMode::B4E => {
                    let ci = context.const_i32(i);
                    let sub = context.isubtract(select, ci);
                    let c7 = context.const_i32(7);
                    context.bitwise_and(sub, c7)
                }
                PMode::RC8 => select,
                PMode::ECL => {
                    let ci = context.const_i32(i);
                    context.imaximum_u32(select, ci)
                }
                PMode::ECR => {
                    let ci = context.const_i32(i);
                    context.iminimum_u32(select, ci)
                }
                PMode::RC16 => {
                    let c1_a = context.const_i32(1);
                    let bit0 = context.bitwise_and(select, c1_a);
                    let c1_b = context.const_i32(1);
                    let twice = context.shift_left(bit0, c1_b);
                    let c_i = context.const_i32(i & 1);
                    context.iadd(twice, c_i)
                }
                other => {
                    return Err(XlateError::Internal(format!(
                        "Unsupported PRMT mode {}",
                        other.raw()
                    )));
                }
            };

            let c4 = context.const_i32(4);
            let hi_bit = context.bitwise_and(index, c4);
            let c0_a = context.const_i32(0);
            let pick_high = context.icompare_not_equal(hi_bit, c0_a);
            let source = context.conditional_select(pick_high, high, low);

            let c3 = context.const_i32(3);
            let lane = context.bitwise_and(index, c3);
            let c3_sh = context.const_i32(3);
            let shift = context.shift_left(lane, c3_sh);
            let c8 = context.const_i32(8);
            byte_value = context.bitfield_extract_u32(source, shift, c8);

            if mode.raw() == 0 {
                let c24 = context.const_i32(24);
                let shl = context.shift_left(byte_value, c24);
                let c31 = context.const_i32(31);
                let sign = context.shift_right_s32(shl, c31);

                let c8_mask = context.const_i32(8);
                let sign_bit = context.bitwise_and(index, c8_mask);
                let c0_b = context.const_i32(0);
                let do_sign = context.icompare_not_equal(sign_bit, c0_b);
                byte_value = context.conditional_select(do_sign, sign, byte_value);
            }
        }

        let c_ff = context.const_i32(0xff);
        let masked_byte = context.bitwise_and(byte_value, c_ff);
        let c_shift = context.const_i32(i * 8);
        let shifted = context.shift_left(masked_byte, c_shift);
        result = context.bitwise_or(result, shifted);
    }

    Ok(result)
}

fn prmt_index(mode: PMode, s: i32, i: i32) -> XlateResult<i32> {
    match mode {
        PMode::F4E => Ok(s.wrapping_add(i)),
        PMode::B4E => Ok(s.wrapping_sub(i) & 7),
        PMode::RC8 => Ok(s),
        PMode::ECL => Ok(s.max(i)),
        PMode::ECR => Ok(s.min(i)),
        PMode::RC16 => Ok((s & 1) * 2 + (i & 1)),
        other => Err(XlateError::Internal(format!(
            "Unsupported PRMT mode {}",
            other.raw()
        ))),
    }
}
