// SPDX-License-Identifier: MIT
//! Maxwell move, special-register, select, and predicate instruction emitters.
//!
//! Ported 1:1 from:
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitMove.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitPredicate.cs`
//!
//! Includes Polar `nxnative:` patches:
//! - `NX-070`: `PIXLD.MYINDEX` -> `IoVariable::SampleId`, `PIXLD.COVMASK` -> `IoVariable::SampleMaskIn[0]`
//! - `NX-071`: `SReg::DirectCbeWriteAddressLow` / `DirectCbeWriteAddressHigh` gated by `uses_direct_cbe`

use polar_xlate_decoders::inst_decoders::{
    ByteSel, InstMov32i, InstMovC, InstMovI, InstMovR, InstP2rC, InstP2rI, InstP2rR, InstPixld,
    InstPset, InstPsetp, InstR2pC, InstR2pI, InstR2pR, InstS2r, InstSelC, InstSelI, InstSelR,
    PixMode, SReg,
};
use polar_xlate_ir::{
    register_consts, IoVariable, OperandId, RegisterType, ShaderStage, StorageKind, XlateResult,
};

use super::core::{
    get_dest, get_pred_logical_op, get_predicate, get_src_cbuf, get_src_imm, get_src_reg,
    imm20_to_sint,
};
use crate::EmitterContext;

// ============================================================================
// InstEmitMove.cs
// ============================================================================

pub fn emit_mov_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstMovR);
    let dest = get_dest(context, op.dest());
    let src = get_src_reg(context, op.src_a(), false);
    context.copy(dest, src);
    Ok(())
}

pub fn emit_mov_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstMovI);
    let dest = get_dest(context, op.dest());
    let src = get_src_imm(context, op.imm20(), false);
    context.copy(dest, src);
    Ok(())
}

pub fn emit_mov_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstMovC);
    let dest = get_dest(context, op.dest());
    let src = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    context.copy(dest, src);
    Ok(())
}

pub fn emit_mov32i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstMov32i);
    let dest = get_dest(context, op.dest());
    let src = get_src_imm(context, op.imm32(), false);
    context.copy(dest, src);
    Ok(())
}

pub fn emit_r2p_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstR2pR);
    let value = get_src_reg(context, op.src_a(), false);
    let mask = get_src_reg(context, op.src_b(), false);
    emit_r2p(context, value, mask, op.byte_sel(), op.ccpr());
    Ok(())
}

pub fn emit_r2p_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstR2pI);
    let value = get_src_reg(context, op.src_a(), false);
    let mask = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    emit_r2p(context, value, mask, op.byte_sel(), op.ccpr());
    Ok(())
}

pub fn emit_r2p_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstR2pC);
    let value = get_src_reg(context, op.src_a(), false);
    let mask = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_r2p(context, value, mask, op.byte_sel(), op.ccpr());
    Ok(())
}

pub fn emit_pixld(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstPixld);

    // nxnative: (NX-070) PIXLD.MYINDEX is the index of the sample the fragment runs for
    // (`gl_SampleID`). COVMASK reads the input coverage bits (`gl_SampleMaskIn[0]`), even
    // for single-sample draws.
    let is_fragment = context
        .env()
        .is_some_and(|env| env.stage() == ShaderStage::Fragment);
    if op.src_a() == register_consts::REGISTER_ZERO_INDEX
        && op.imm8() == 0
        && op.dest_pred() == register_consts::PREDICATE_TRUE_INDEX
        && is_fragment
    {
        match op.pix_mode() {
            PixMode::MY_INDEX => {
                let dest = get_dest(context, op.dest());
                let sample_id = context.load_io(StorageKind::Input, IoVariable::SampleId, None);
                context.copy(dest, sample_id);
                return Ok(());
            }
            PixMode::COVMASK => {
                let dest = get_dest(context, op.dest());
                let c0 = context.const_i32(0);
                let mask =
                    context.load_io_elem(StorageKind::Input, IoVariable::SampleMaskIn, None, c0);
                context.copy(dest, mask);
                return Ok(());
            }
            _ => {}
        }
    }

    let mode_name = pix_mode_name(op.pix_mode());
    context.log(&format!(
        "Shader instruction Pixld ({mode_name}) is not implemented."
    ));
    Ok(())
}

fn pix_mode_name(mode: PixMode) -> String {
    match mode {
        PixMode::COVMASK => "Covmask".to_owned(),
        PixMode::COVERED => "Covered".to_owned(),
        PixMode::OFFSET => "Offset".to_owned(),
        PixMode::CENTROID_OFFSET => "CentroidOffset".to_owned(),
        PixMode::MY_INDEX => "MyIndex".to_owned(),
        other => other.raw().to_string(),
    }
}

pub fn emit_s2r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstS2r);
    let dest = get_dest(context, op.dest());
    let src = emit_sreg(context, op.s_reg());
    context.copy(dest, src);
    Ok(())
}

/// Lower a guest special register read (`S2R` / shared with Ampere `AS2r`).
pub fn emit_sreg(context: &mut EmitterContext<'_>, sreg: Option<SReg>) -> OperandId {
    let Some(sreg) = sreg else {
        return context.const_i32(0);
    };

    match sreg {
        SReg::LaneId => emit_load_subgroup_lane_id(context),
        SReg::InvocationId => context.load_io(StorageKind::Input, IoVariable::InvocationId, None),
        SReg::YDirection => context.const_f32(1.0), // TODO: Use value from Y direction GPU register.
        // Fragment size in pixels: X in bits 8..15, Y in bits 16..23 (1 x 1 shading rate).
        SReg::VariableRate => context.const_i32(0x0001_0100),
        // nxnative: (NX-071) circular buffer address for hull shader control-point outputs
        // (`DirectCbeWrites` turns stores relative to this address into output writes).
        SReg::DirectCbeWriteAddressLow | SReg::DirectCbeWriteAddressHigh => {
            let uses_direct_cbe = context.env().is_some_and(|env| env.uses_direct_cbe);
            if uses_direct_cbe {
                let io_var = if sreg == SReg::DirectCbeWriteAddressLow {
                    IoVariable::DirectCbeAddressLow
                } else {
                    IoVariable::DirectCbeAddressHigh
                };
                context.load_io(StorageKind::Input, io_var, None)
            } else {
                context.const_i32(0)
            }
        }
        SReg::ThreadKill => {
            let is_fragment = context
                .env()
                .is_some_and(|env| env.stage() == ShaderStage::Fragment);
            if is_fragment {
                context.load_io(StorageKind::Input, IoVariable::ThreadKill, None)
            } else {
                context.const_i32(0)
            }
        }
        SReg::InvocationInfo => {
            let stage_info = context
                .env()
                .map(|env| (env.stage(), env.definitions.input_topology()));
            match stage_info {
                Some((stage, topology))
                    if !matches!(stage, ShaderStage::Compute | ShaderStage::Fragment) =>
                {
                    if matches!(
                        stage,
                        ShaderStage::TessellationControl | ShaderStage::TessellationEvaluation
                    ) {
                        let pv =
                            context.load_io(StorageKind::Input, IoVariable::PatchVertices, None);
                        let c16 = context.const_i32(16);
                        context.shift_left(pv, c16)
                    } else {
                        context.const_i32(topology.input_vertex_count().wrapping_shl(16))
                    }
                }
                _ => context.const_i32(0),
            }
        }
        SReg::TId => {
            let c0 = context.const_i32(0);
            let tid_x = context.load_io_elem(StorageKind::Input, IoVariable::ThreadId, None, c0);
            let c1 = context.const_i32(1);
            let tid_y = context.load_io_elem(StorageKind::Input, IoVariable::ThreadId, None, c1);
            let c2 = context.const_i32(2);
            let tid_z = context.load_io_elem(StorageKind::Input, IoVariable::ThreadId, None, c2);

            let c16 = context.const_i32(16);
            let tid_y = context.shift_left(tid_y, c16);
            let c26 = context.const_i32(26);
            let tid_z = context.shift_left(tid_z, c26);

            let yz = context.bitwise_or(tid_y, tid_z);
            context.bitwise_or(tid_x, yz)
        }
        SReg::TIdX => {
            let c0 = context.const_i32(0);
            context.load_io_elem(StorageKind::Input, IoVariable::ThreadId, None, c0)
        }
        SReg::TIdY => {
            let c1 = context.const_i32(1);
            context.load_io_elem(StorageKind::Input, IoVariable::ThreadId, None, c1)
        }
        SReg::TIdZ => {
            let c2 = context.const_i32(2);
            context.load_io_elem(StorageKind::Input, IoVariable::ThreadId, None, c2)
        }
        SReg::CtaIdX => {
            let c0 = context.const_i32(0);
            context.load_io_elem(StorageKind::Input, IoVariable::CtaId, None, c0)
        }
        SReg::CtaIdY => {
            let c1 = context.const_i32(1);
            context.load_io_elem(StorageKind::Input, IoVariable::CtaId, None, c1)
        }
        SReg::CtaIdZ => {
            let c2 = context.const_i32(2);
            context.load_io_elem(StorageKind::Input, IoVariable::CtaId, None, c2)
        }
        SReg::EqMask => emit_load_subgroup_mask(context, IoVariable::SubgroupEqMask),
        SReg::LtMask => emit_load_subgroup_mask(context, IoVariable::SubgroupLtMask),
        SReg::LeMask => emit_load_subgroup_mask(context, IoVariable::SubgroupLeMask),
        SReg::GtMask => emit_load_subgroup_mask(context, IoVariable::SubgroupGtMask),
        SReg::GeMask => emit_load_subgroup_mask(context, IoVariable::SubgroupGeMask),
        _ => context.const_i32(0),
    }
}

fn query_host_subgroup_size(context: &EmitterContext<'_>) -> i32 {
    context
        .env()
        .map_or(32, |env| env.gpu_accessor.query_host_subgroup_size())
}

pub fn emit_load_subgroup_lane_id(context: &mut EmitterContext<'_>) -> OperandId {
    if query_host_subgroup_size(context) <= 32 {
        return context.load_io(StorageKind::Input, IoVariable::SubgroupLaneId, None);
    }

    let lane = context.load_io(StorageKind::Input, IoVariable::SubgroupLaneId, None);
    let mask = context.const_i32(0x1f);
    context.bitwise_and(lane, mask)
}

pub fn emit_load_subgroup_mask(
    context: &mut EmitterContext<'_>,
    io_variable: IoVariable,
) -> OperandId {
    let subgroup_size = query_host_subgroup_size(context);

    if subgroup_size <= 32 {
        let c0 = context.const_i32(0);
        context.load_io_elem(StorageKind::Input, io_variable, None, c0)
    } else if subgroup_size == 64 {
        let lane_id = context.load_io(StorageKind::Input, IoVariable::SubgroupLaneId, None);
        let c0 = context.const_i32(0);
        let low = context.load_io_elem(StorageKind::Input, io_variable, None, c0);
        let c1 = context.const_i32(1);
        let high = context.load_io_elem(StorageKind::Input, io_variable, None, c1);

        let c32 = context.const_i32(32);
        let is_high = context.bitwise_and(lane_id, c32);
        context.conditional_select(is_high, high, low)
    } else {
        let lane_id = context.load_io(StorageKind::Input, IoVariable::SubgroupLaneId, None);
        let c5 = context.const_i32(5);
        let element = context.shift_right_u32(lane_id, c5);

        let c0 = context.const_i32(0);
        let mut res = context.load_io_elem(StorageKind::Input, io_variable, None, c0);
        for word in 1..=3 {
            let cw_cmp = context.const_i32(word);
            let is_word = context.icompare_equal(element, cw_cmp);
            let cw_idx = context.const_i32(word);
            let loaded = context.load_io_elem(StorageKind::Input, io_variable, None, cw_idx);
            res = context.conditional_select(is_word, loaded, res);
        }
        res
    }
}

pub fn emit_sel_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSelR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_reg(context, op.src_b(), false);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());
    emit_sel(context, src_a, src_b, src_pred, op.dest());
    Ok(())
}

pub fn emit_sel_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSelI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_imm(context, imm20_to_sint(op.imm20()), false);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());
    emit_sel(context, src_a, src_b, src_pred, op.dest());
    Ok(())
}

pub fn emit_sel_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSelC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let src_b = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());
    emit_sel(context, src_a, src_b, src_pred, op.dest());
    Ok(())
}

pub fn emit_r2p(
    context: &mut EmitterContext<'_>,
    value: OperandId,
    mask: OperandId,
    byte_sel: ByteSel,
    ccpr: bool,
) {
    fn test_bit(context: &mut EmitterContext<'_>, val: OperandId, bit: i32) -> OperandId {
        let bit_mask = context.const_i32(1i32.wrapping_shl(bit as u32));
        let masked = context.bitwise_and(val, bit_mask);
        let c0 = context.const_i32(0);
        context.icompare_not_equal(masked, c0)
    }

    let count = if ccpr {
        register_consts::FLAGS_COUNT
    } else {
        register_consts::PREDS_COUNT
    };
    let ty = if ccpr {
        RegisterType::Flag
    } else {
        RegisterType::Predicate
    };
    let shift = i32::from(byte_sel.raw()) * 8;

    for bit in 0..count {
        let flag = context.register_parts(bit, ty);
        let mask_set = test_bit(context, mask, bit);
        let val_set = test_bit(context, value, bit + shift);
        let res = context.conditional_select(mask_set, val_set, flag);
        context.copy(flag, res);
    }
}

fn emit_sel(
    context: &mut EmitterContext<'_>,
    src_a: OperandId,
    src_b: OperandId,
    src_pred: OperandId,
    rd: i32,
) {
    let res = context.conditional_select(src_pred, src_a, src_b);
    let dest = get_dest(context, rd);
    context.copy(dest, res);
}

// ============================================================================
// InstEmitPredicate.cs
// ============================================================================

pub fn emit_pset(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstPset);

    let r_a = context.register_parts(op.src2_pred(), RegisterType::Predicate);
    let src_a = context.bitwise_not_cond(r_a, op.src2_pred_inv());
    let r_b = context.register_parts(op.src1_pred(), RegisterType::Predicate);
    let src_b = context.bitwise_not_cond(r_b, op.src1_pred_inv());
    let r_c = context.register_parts(op.src_pred(), RegisterType::Predicate);
    let src_c = context.bitwise_not_cond(r_c, op.src_pred_inv());

    let res = get_pred_logical_op(context, op.bool_op_ab(), src_a, src_b);
    let res = get_pred_logical_op(context, op.bool_op_c(), res, src_c);

    let dest = get_dest(context, op.dest());
    if op.b_val() {
        let one = context.const_f32(1.0);
        let zero = context.const_f32(0.0);
        let val = context.conditional_select(res, one, zero);
        context.copy(dest, val);
    } else {
        context.copy(dest, res);
    }
    Ok(())
}

pub fn emit_psetp(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstPsetp);

    let r_a = context.register_parts(op.src2_pred(), RegisterType::Predicate);
    let src_a = context.bitwise_not_cond(r_a, op.src2_pred_inv());
    let r_b = context.register_parts(op.src1_pred(), RegisterType::Predicate);
    let src_b = context.bitwise_not_cond(r_b, op.src1_pred_inv());

    let p0_res = get_pred_logical_op(context, op.bool_op_ab(), src_a, src_b);
    let p1_res = context.bitwise_not(p0_res);
    let src_pred = get_predicate(context, op.src_pred(), op.src_pred_inv());

    let p0_res = get_pred_logical_op(context, op.bool_op_c(), p0_res, src_pred);
    let p1_res = get_pred_logical_op(context, op.bool_op_c(), p1_res, src_pred);

    let dp0 = context.register_parts(op.dest_pred(), RegisterType::Predicate);
    context.copy(dp0, p0_res);
    let dp1 = context.register_parts(op.dest_pred_inv(), RegisterType::Predicate);
    context.copy(dp1, p1_res);
    Ok(())
}

pub fn emit_p2r_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstP2rC);
    let src_a = get_src_reg(context, op.src_a(), false);
    let dest = get_src_reg(context, op.dest(), false);
    let mask = get_src_cbuf(context, op.cbuf_slot(), op.cbuf_offset(), false);
    emit_p2r(context, src_a, dest, mask, op.byte_sel(), op.ccpr());
    Ok(())
}

pub fn emit_p2r_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstP2rI);
    let src_a = get_src_reg(context, op.src_a(), false);
    let dest = get_src_reg(context, op.dest(), false);
    let mask = get_src_imm(context, op.imm20(), false);
    emit_p2r(context, src_a, dest, mask, op.byte_sel(), op.ccpr());
    Ok(())
}

pub fn emit_p2r_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstP2rR);
    let src_a = get_src_reg(context, op.src_a(), false);
    let dest = get_src_reg(context, op.dest(), false);
    let mask = get_src_reg(context, op.src_b(), false);
    emit_p2r(context, src_a, dest, mask, op.byte_sel(), op.ccpr());
    Ok(())
}

pub fn emit_p2r(
    context: &mut EmitterContext<'_>,
    src_a: OperandId,
    dest: OperandId,
    mask: OperandId,
    byte_sel: ByteSel,
    ccpr: bool,
) {
    let count = if ccpr {
        register_consts::FLAGS_COUNT
    } else {
        register_consts::PREDS_COUNT
    };
    let shift = i32::from(byte_sel.raw()) * 8;
    let c_ff = context.const_i32(0xff);
    let mask = context.bitwise_and(mask, c_ff);

    let mut insert = context.const_i32(0);
    for i in 0..count {
        let condition = if ccpr {
            context.register_parts(i, RegisterType::Flag)
        } else {
            context.register_parts(i, RegisterType::Predicate)
        };
        let bit_val = context.const_i32(1i32.wrapping_shl((i + shift) as u32));
        let c0 = context.const_i32(0);
        let bit = context.conditional_select(condition, bit_val, c0);
        insert = context.bitwise_or(insert, bit);
    }

    let c_shift = context.const_i32(shift);
    let mask_shifted = context.shift_left(mask, c_shift);
    let not_mask_shifted = context.bitwise_not(mask_shifted);
    let masked = context.bitwise_and(src_a, not_mask_shifted);
    let ins_masked = context.bitwise_and(insert, mask_shifted);
    let res = context.bitwise_or(masked, ins_masked);

    context.copy(dest, res);
}
