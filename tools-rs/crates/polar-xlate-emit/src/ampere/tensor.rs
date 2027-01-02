// SPDX-License-Identifier: MIT
//! Ampere SM86 warp-cooperative tensor/matrix instructions (`HMMA`, `IMMA`, `LDSM`, `MOVM`),
//! warp reductions (`REDUX`, `MATCH`), and packed-half comparisons (`HSETP2`, `HSET2`, `HMNMX2`).
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Instructions/InstEmitAmpereTensor.cs`, including all
//! 5 Polar `nxnative:` adaptations:
//! - `NX-057`: `warp_shuffle` 32-lane segment masking on 64-lane host subgroups (Adreno)
//! - `NX-058`: Compute `HMMA.16816` FP16 lowering to `Instruction::MATRIX_MULTIPLY_ADD` + `hmma_scratch`
//! - `NX-059`: `IMMA.16832`/`.16816`/`.8816` (`0x237`) with fail-closed validation and `.SAT`
//! - `NX-060`: `LDSM` bracketed by `Instruction::SUBGROUP_BARRIER`
//! - `NX-061`: Compute `LDSM` lowering to `Instruction::MATRIX_LOAD` (`ldsm_lane` for per-lane path)

use polar_xlate_decoders::inst_decoders::{BoolOp, FComp};
use polar_xlate_decoders::AmpereOp;
use polar_xlate_ir::{
    ir_consts, register_consts, Instruction, IoVariable, OperandId, OperandType, RegisterType,
    ShaderStage, StorageKind, XlateResult,
};

use super::alu::a_half_second;
use super::mem::a_local_address;
use super::{a_fail, a_gpr, a_pred, a_set, a_set_pred, curr_ampere_op};
use crate::maxwell::core::{fp_min_max, get_pred_logical_op};
use crate::maxwell::float_ops::get_fp_comparison;
use crate::maxwell::move_pred::emit_load_subgroup_lane_id;
use crate::maxwell::warp_barrier::emit_ballot;
use crate::EmitterContext;

// ============================================================================
// Warp reductions (REDUX / MATCH) & warp-scoped shuffle helpers
// ============================================================================

/// `REDUX URd, Ra` (`0x3c4`, `ARedux`): reduce `Ra` across active warp lanes into `URd`.
pub fn emit_redux(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let op = x.bits(78, 81);
    let signed = x.bit(73);

    if op > 5 {
        return Err(a_fail(context, &format!("REDUX operation {op}")));
    }

    let src = a_gpr(context, x.ra());
    let c_true = context.const_i32(ir_consts::TRUE);
    let active = emit_ballot(context, c_true);
    let mut acc: Option<OperandId> = None;

    for lane in 0..32 {
        let c_lane = context.const_i32(lane);
        let v = a_shuffle(context, src, c_lane);
        let r = match acc {
            None => v,
            Some(prev) => match op {
                0 => context.bitwise_and(prev, v),
                1 => context.bitwise_or(prev, v),
                2 => context.bitwise_xor(prev, v),
                3 => context.iadd(prev, v),
                4 => {
                    if signed {
                        context.iminimum_s32(prev, v)
                    } else {
                        context.iminimum_u32(prev, v)
                    }
                }
                _ => {
                    if signed {
                        context.imaximum_s32(prev, v)
                    } else {
                        context.imaximum_u32(prev, v)
                    }
                }
            },
        };

        let c_sh = context.const_i32(lane);
        let shifted = context.shift_right_u32(active, c_sh);
        let c1 = context.const_i32(1);
        let bit = context.bitwise_and(shifted, c1);
        let c0 = context.const_i32(0);
        let on = context.icompare_not_equal(bit, c0);

        acc = Some(match acc {
            None => {
                let identity = match op {
                    0 => -1,
                    4 => {
                        if signed {
                            i32::MAX
                        } else {
                            -1
                        }
                    }
                    5 if signed => i32::MIN,
                    _ => 0,
                };
                let c_id = context.const_i32(identity);
                context.conditional_select(on, v, c_id)
            }
            Some(prev) => context.conditional_select(on, r, prev),
        });
    }

    if let Some(res) = acc {
        if x.rd() != register_consts::UNIFORM_ZERO_INDEX {
            let dst = context.register_parts(x.rd(), RegisterType::Uniform);
            context.copy(dst, res);
        }
    }

    Ok(())
}

/// `MATCH.ANY` / `MATCH.ALL Rd, Ra` (`0x3a1`, `AMatch`).
pub fn emit_match(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let u64_mode = x.bit(73);
    let any = x.bit(79);
    let lo = a_gpr(context, x.ra());
    let hi = if u64_mode {
        Some(a_gpr(context, x.ra() + 1))
    } else {
        None
    };

    let c_true = context.const_i32(ir_consts::TRUE);
    let active = emit_ballot(context, c_true);
    let mut same = context.const_i32(0);

    for lane in 0..32 {
        let c_lane = context.const_i32(lane);
        let sh_lo = a_shuffle(context, lo, c_lane);
        let mut eq = context.icompare_equal(sh_lo, lo);

        if let Some(hi_val) = hi {
            let c_lane_hi = context.const_i32(lane);
            let sh_hi = a_shuffle(context, hi_val, c_lane_hi);
            let eq_hi = context.icompare_equal(sh_hi, hi_val);
            eq = context.bitwise_and(eq, eq_hi);
        }

        let c_bit = context.const_i32(1i32.wrapping_shl(lane as u32));
        let c0 = context.const_i32(0);
        let bit = context.conditional_select(eq, c_bit, c0);
        same = context.bitwise_or(same, bit);
    }

    same = context.bitwise_and(same, active);
    let all = context.icompare_equal(same, active);
    let res = if any {
        same
    } else {
        let c0 = context.const_i32(0);
        context.conditional_select(all, active, c0)
    };

    if x.rd() < register_consts::REGISTER_ZERO_INDEX {
        let dst = context.register_parts(x.rd(), RegisterType::Gpr);
        context.copy(dst, res);
    }

    if !any {
        a_set_pred(context, x.bits(81, 84), all, false);
    }

    Ok(())
}

#[inline]
fn a_lane_id(context: &mut EmitterContext<'_>) -> OperandId {
    emit_load_subgroup_lane_id(context)
}

#[inline]
fn is_wide_subgroup(context: &EmitterContext<'_>) -> bool {
    context
        .env()
        .is_some_and(|env| env.gpu_accessor.query_host_subgroup_size() > 32)
}

/// `nxnative:` (`NX-057`) Warp-scoped shuffle of lane `index` (`0..31`) inside this lane's own
/// 32-lane warp segment when host subgroup width exceeds 32 (`AShuffle`).
#[inline]
fn a_shuffle(context: &mut EmitterContext<'_>, value: OperandId, index: OperandId) -> OperandId {
    let wide = is_wide_subgroup(context);
    warp_shuffle(context, value, index, wide)
}

/// `nxnative:` (`NX-057`) Warp-scoped shuffle with explicit `wide_subgroup` flag so `TensorPass`
/// can invoke [`ldsm_lane`] using a standalone `EmitterContext` (`WarpShuffle`).
pub fn warp_shuffle(
    context: &mut EmitterContext<'_>,
    value: OperandId,
    mut index: OperandId,
    wide_subgroup: bool,
) -> OperandId {
    if wide_subgroup {
        let lane_id = context.load_io(StorageKind::Input, IoVariable::SubgroupLaneId, None);
        let cmask = context.const_i32(!31);
        let warp_base = context.bitwise_and(lane_id, cmask);
        index = context.bitwise_or(warp_base, index);
    }
    context.shuffle(value, index)
}

#[inline]
fn a_half(context: &mut EmitterContext<'_>, packed: OperandId, half: i32) -> OperandId {
    if half == 0 {
        context.unpack_half_2x16_low(packed)
    } else {
        context.unpack_half_2x16_high(packed)
    }
}

// ============================================================================
// Tensor / Matrix instructions (HMMA / IMMA / LDSM / MOVM)
// ============================================================================

/// `HMMA.16816` / `.1688` (`0x23c`, `AHmma`, `NX-058`).
pub fn emit_hmma(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let size = x.bits(75, 76) | (x.bits(78, 79) << 1);
    let f32_acc = x.bit(76);

    if size > 1 || x.bits(82, 84) != 0 {
        return Err(a_fail(
            context,
            &format!("HMMA size {size} source type {}", x.bits(82, 84)),
        ));
    }

    // nxnative: (NX-058) HMMA.16816 with an f16 accumulator in a compute shader lowers to
    // MatrixMultiplyAdd + hmma_scratch shared memory (subsequently lowered by TensorPass).
    let compute_dims = context
        .env()
        .filter(|e| e.stage() == ShaderStage::Compute)
        .map(|e| {
            (
                e.definitions.compute_local_size_x,
                e.definitions.compute_local_size_y,
                e.definitions.compute_local_size_z,
            )
        });

    if size == 1 && !f32_acc {
        if let Some((lx, ly, lz)) = compute_dims {
            let threads = lx * ly * lz;
            let subgroups = ((threads + 31) / 32).max(1);
            let memory_id = context
                .resource_manager_mut()
                .map_or(0, |rm| rm.get_hmma_scratch_memory_id(subgroups));

            let c0 = context.const_i32(0);
            let tid_x = context.load_io_elem(StorageKind::Input, IoVariable::ThreadId, None, c0);
            let c1 = context.const_i32(1);
            let tid_y = context.load_io_elem(StorageKind::Input, IoVariable::ThreadId, None, c1);
            let c2 = context.const_i32(2);
            let tid_z = context.load_io_elem(StorageKind::Input, IoVariable::ThreadId, None, c2);

            let clx = context.const_i32(lx);
            let ty_mul = context.imultiply(tid_y, clx);
            let clxy = context.const_i32(lx * ly);
            let tz_mul = context.imultiply(tid_z, clxy);
            let yz = context.iadd(ty_mul, tz_mul);
            let flat = context.iadd(tid_x, yz);
            let c5 = context.const_i32(5);
            let warp = context.shift_right_u32(flat, c5);
            let c8 = context.const_i32(8);
            let block = context.shift_left(warp, c8);

            let c_mem = context.const_i32(memory_id);
            let lane_id = a_lane_id(context);
            let ra0 = a_gpr(context, x.ra());
            let ra1 = a_gpr(context, x.ra() + 1);
            let ra2 = a_gpr(context, x.ra() + 2);
            let ra3 = a_gpr(context, x.ra() + 3);
            let rb0 = a_gpr(context, x.rb());
            let rb1 = a_gpr(context, x.rb() + 1);
            let rc0 = a_gpr(context, x.rc());
            let rc1 = a_gpr(context, x.rc() + 1);

            let d0 = context.local();
            let d1 = context.local();
            let (d0, d1) = context.add_pair(
                Instruction::MATRIX_MULTIPLY_ADD,
                (d0, d1),
                &[
                    c_mem, lane_id, block, ra0, ra1, ra2, ra3, rb0, rb1, rc0, rc1,
                ],
            );

            if x.rd() < register_consts::REGISTER_ZERO_INDEX {
                let dst0 = context.register_parts(x.rd(), RegisterType::Gpr);
                context.copy(dst0, d0);
            }
            if x.rd() + 1 < register_consts::REGISTER_ZERO_INDEX {
                let dst1 = context.register_parts(x.rd() + 1, RegisterType::Gpr);
                context.copy(dst1, d1);
            }
            return Ok(());
        }
    }

    let k = if size == 1 { 16usize } else { 8usize };
    let a_regs = k / 4;
    let b_regs = k / 8;

    let lane = a_lane_id(context);
    let c2 = context.const_i32(2);
    let g = context.shift_right_u32(lane, c2);
    let c3 = context.const_i32(3);
    let t = context.bitwise_and(lane, c3);

    let mut a = [[OperandId::NONE; 16]; 2];
    for j in 0..4usize {
        let c2_g = context.const_i32(2);
        let g4 = context.shift_left(g, c2_g);
        let cj = context.const_i32(j as i32);
        let src = context.iadd(g4, cj);

        for r in 0..a_regs {
            let reg = a_gpr(context, x.ra() + r as i32);
            let v = a_shuffle(context, reg, src);
            let row = r & 1;
            let kb = (r >> 1) * 8 + 2 * j;
            a[row][kb] = a_half(context, v, 0);
            a[row][kb + 1] = a_half(context, v, 1);
        }
    }

    let mut b = [[OperandId::NONE; 16]; 2];
    for (c, b_col) in b.iter_mut().enumerate() {
        let c1_t = context.const_i32(1);
        let t2 = context.shift_left(t, c1_t);
        let cc = context.const_i32(c as i32);
        let col = context.iadd(t2, cc);

        for j in 0..4usize {
            let c2_c = context.const_i32(2);
            let col4 = context.shift_left(col, c2_c);
            let cj = context.const_i32(j as i32);
            let src = context.iadd(col4, cj);

            for r in 0..b_regs {
                let reg = a_gpr(context, x.rb() + r as i32);
                let v = a_shuffle(context, reg, src);
                let kb = r * 8 + 2 * j;
                b_col[kb] = a_half(context, v, 0);
                b_col[kb + 1] = a_half(context, v, 1);
            }
        }
    }

    let mut acc = [OperandId::NONE; 4];
    for (i, acc_slot) in acc.iter_mut().enumerate() {
        let row = i >> 1;
        let c = i & 1;
        let mut val = if f32_acc {
            a_gpr(context, x.rc() + i as i32)
        } else {
            let reg = a_gpr(context, x.rc() + row as i32);
            a_half(context, reg, c as i32)
        };

        for kk in 0..k {
            val = context.fp_fused_multiply_add(a[row][kk], b[c][kk], val);
        }
        *acc_slot = val;
    }

    if f32_acc {
        for (i, &val) in acc.iter().enumerate() {
            if x.rd() + i as i32 >= register_consts::REGISTER_ZERO_INDEX {
                break;
            }
            let dst = context.register_parts(x.rd() + i as i32, RegisterType::Gpr);
            context.copy(dst, val);
        }
    } else {
        for row in 0..2usize {
            if x.rd() + row as i32 >= register_consts::REGISTER_ZERO_INDEX {
                break;
            }
            let packed = context.pack_half_2x16(acc[row * 2], acc[row * 2 + 1]);
            let dst = context.register_parts(x.rd() + row as i32, RegisterType::Gpr);
            context.copy(dst, packed);
        }
    }

    Ok(())
}

/// `nxnative:` (`NX-059`) `IMMA.16832` / `.16816` / `.8816` (`0x237`, `AImma`): 8-bit integer
/// matrix multiply-accumulate with 32-bit accumulator and optional `.SAT`, failing closed on
/// unsupported sparse / 4-bit / layout / reserved encodings.
pub fn emit_imma(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let size = x.bits(75, 76) | (x.bits(85, 87) << 1);

    if (size != 0 && size != 4 && size != 5) || x.bit(83) || x.bit(84) {
        return Err(a_fail(
            context,
            &format!("IMMA size {size} 4-bit sources {}", x.bits(83, 85)),
        ));
    }

    if x.bits(40, 64) != 0
        || x.bit(72)
        || x.bit(73)
        || !x.bit(74)
        || x.bit(77)
        || x.bits(79, 82) != 0
        || x.bits(87, 92) != 0
    {
        return Err(a_fail(
            context,
            &format!(
                "IMMA with fields 40..63 = 0x{:x}, 72..74 = {}, 77 = {}, 79..81 = {}, 87..91 = 0x{:x}",
                x.bits(40, 64),
                x.bits(72, 75),
                i32::from(x.bit(77)),
                x.bits(79, 82),
                x.bits(87, 92)
            ),
        ));
    }

    if x.rd() >= register_consts::REGISTER_ZERO_INDEX {
        return Ok(());
    }

    let a_signed = x.bit(76);
    let b_signed = x.bit(78);
    let sat = x.bit(82);
    let rows = if size == 0 { 1usize } else { 2usize };
    let chunks = if size == 5 { 2usize } else { 1usize };
    let k = chunks * 16;

    let lane = a_lane_id(context);
    let c_not3 = context.const_i32(!3);
    let g_base = context.bitwise_and(lane, c_not3);
    let c3 = context.const_i32(3);
    let lane_t = context.bitwise_and(lane, c3);
    let c3_sh = context.const_i32(3);
    let col_base = context.shift_left(lane_t, c3_sh);

    let extract_byte = |ctx: &mut EmitterContext<'_>, word: OperandId, i: i32, signed: bool| {
        let pos = ctx.const_i32(8 * i);
        let len = ctx.const_i32(8);
        if signed {
            ctx.bitfield_extract_s32(word, pos, len)
        } else {
            ctx.bitfield_extract_u32(word, pos, len)
        }
    };

    let mut a = [[OperandId::NONE; 32]; 2];
    for j in 0..4usize {
        let cj = context.const_i32(j as i32);
        let src = context.bitwise_or(g_base, cj);

        for chunk in 0..chunks {
            for (row, a_row) in a.iter_mut().enumerate().take(rows) {
                let reg = a_gpr(context, x.ra() + (chunk * rows + row) as i32);
                let v = context.shuffle(reg, src);
                for i in 0..4usize {
                    a_row[chunk * 16 + 4 * j + i] = extract_byte(context, v, i as i32, a_signed);
                }
            }
        }
    }

    let mut b = [[OperandId::NONE; 32]; 2];
    for (c, b_col) in b.iter_mut().enumerate() {
        for j in 0..4usize {
            let c_off = context.const_i32((4 * c + j) as i32);
            let src = context.bitwise_or(col_base, c_off);

            for chunk in 0..chunks {
                let reg = a_gpr(context, x.rb() + chunk as i32);
                let v = context.shuffle(reg, src);
                for i in 0..4usize {
                    b_col[chunk * 16 + 4 * j + i] = extract_byte(context, v, i as i32, b_signed);
                }
            }
        }
    }

    let out_count = rows * 2;
    let mut res = [OperandId::NONE; 4];
    for (i, res_slot) in res.iter_mut().enumerate().take(out_count) {
        let row = i >> 1;
        let c = i & 1;
        let mut sum = context.imultiply(a[row][0], b[c][0]);

        for kk in 1..k {
            let prod = context.imultiply(a[row][kk], b[c][kk]);
            sum = context.iadd(sum, prod);
        }

        if x.rc() + i as i32 >= register_consts::REGISTER_ZERO_INDEX {
            *res_slot = sum;
        } else {
            let acc = context.register_parts(x.rc() + i as i32, RegisterType::Gpr);
            let mut d = context.iadd(acc, sum);

            if sat {
                let xor_as = context.bitwise_xor(acc, sum);
                let same_sign = context.bitwise_not(xor_as);
                let diff_sign = context.bitwise_xor(acc, d);
                let ov_bits = context.bitwise_and(same_sign, diff_sign);
                let c0_ov = context.const_i32(0);
                let over = context.icompare_less(ov_bits, c0_ov);

                let c0_neg = context.const_i32(0);
                let acc_neg = context.icompare_less(acc, c0_neg);
                let cmin = context.const_i32(i32::MIN);
                let cmax = context.const_i32(i32::MAX);
                let clamp = context.conditional_select(acc_neg, cmin, cmax);
                d = context.conditional_select(over, clamp, d);
            }

            *res_slot = d;
        }
    }

    for (i, &val) in res.iter().enumerate().take(out_count) {
        if x.rd() + i as i32 >= register_consts::REGISTER_ZERO_INDEX {
            break;
        }
        let dst = context.register_parts(x.rd() + i as i32, RegisterType::Gpr);
        context.copy(dst, val);
    }

    Ok(())
}

/// `LDSM.16.M88.n` / `.MT88.n` (`0x83b`, `ALdsm`, `NX-060`, `NX-061`).
///
/// Brackets all reads with `SubgroupBarrier` (`NX-060`), and in compute shaders emits one
/// `Instruction::MATRIX_LOAD` per matrix (`NX-061`) for `TensorPass` to lower via [`ldsm_lane`].
pub fn emit_ldsm(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let count = 1usize << (x.bits(72, 74) as u32);
    let mode = x.bits(78, 80);

    if count > 4 || mode > 1 {
        return Err(a_fail(context, &format!("LDSM mode {mode} count {count}")));
    }

    let base = a_local_address(context, x, 32, false);
    let c_imm = context.const_i32(x.signed_field(40, 64) as i32);
    let addr = context.iadd(base, c_imm);
    let id = context
        .resource_manager()
        .map_or(0, |rm| rm.shared_memory_id);
    let compute = context
        .env()
        .is_some_and(|e| e.stage() == ShaderStage::Compute);
    let wide = is_wide_subgroup(context);

    let (g, t) = if compute {
        (OperandId::NONE, OperandId::NONE)
    } else {
        let lane = a_lane_id(context);
        let c2 = context.const_i32(2);
        let g = context.shift_right_u32(lane, c2);
        let c3 = context.const_i32(3);
        let t = context.bitwise_and(lane, c3);
        (g, t)
    };

    // nxnative: (NX-060) bracket LDSM reads with subgroup barriers so prior STS writes are visible
    // and subsequent STS writes cannot clobber rows before every lane completes its load.
    context.subgroup_barrier();

    for m in 0..count {
        if x.rd() + m as i32 >= register_consts::REGISTER_ZERO_INDEX {
            break;
        }
        // nxnative: (NX-061) in compute shaders emit one MatrixLoad per matrix for TensorPass.
        let result = if compute {
            let dest = context.local();
            let c_id = context.const_i32(id);
            let c_mode = context.const_i32(mode);
            let c_m = context.const_i32(m as i32);
            context.add(Instruction::MATRIX_LOAD, dest, &[c_id, c_mode, addr, c_m])
        } else {
            ldsm_lane(context, g, t, addr, id, m as i32, mode, wide)
        };
        let dst = context.register_parts(x.rd() + m as i32, RegisterType::Gpr);
        context.copy(dst, result);
    }

    context.subgroup_barrier();
    Ok(())
}

/// Lower one lane's `LDSM` matrix `m` read (`LdsmLane`, also called by `TensorPass`).
#[allow(clippy::too_many_arguments)]
pub fn ldsm_lane(
    context: &mut EmitterContext<'_>,
    g: OperandId,
    t: OperandId,
    addr: OperandId,
    id: i32,
    m: i32,
    mode: i32,
    wide_subgroup: bool,
) -> OperandId {
    if mode == 0 {
        let c_8m = context.const_i32(8 * m);
        let lane_idx = context.iadd(g, c_8m);
        let row_addr = warp_shuffle(context, addr, lane_idx, wide_subgroup);
        let c2_t = context.const_i32(2);
        let t_off = context.shift_left(t, c2_t);
        let byte_offset = context.iadd(row_addr, t_off);
        let c2_w = context.const_i32(2);
        let word_offset = context.shift_right_u32(byte_offset, c2_w);
        return context.load_binding_1(StorageKind::SharedMemory, id, word_offset);
    }

    let mut h = [OperandId::NONE; 2];
    for (j, h_slot) in h.iter_mut().enumerate() {
        let c1_t = context.const_i32(1);
        let t2 = context.shift_left(t, c1_t);
        let cj = context.const_i32(j as i32);
        let row = context.iadd(t2, cj);
        let c_8m = context.const_i32(8 * m);
        let lane_idx = context.iadd(row, c_8m);
        let row_addr = warp_shuffle(context, addr, lane_idx, wide_subgroup);
        let c1_g = context.const_i32(1);
        let g2 = context.shift_left(g, c1_g);
        let byte_offset = context.iadd(row_addr, g2);
        let c2_w = context.const_i32(2);
        let word_offset = context.shift_right_u32(byte_offset, c2_w);
        let word = context.load_binding_1(StorageKind::SharedMemory, id, word_offset);
        let c2_b = context.const_i32(2);
        let half_byte = context.bitwise_and(byte_offset, c2_b);
        let c3_b = context.const_i32(3);
        let bit_pos = context.shift_left(half_byte, c3_b);
        let c16 = context.const_i32(16);
        *h_slot = context.bitfield_extract_u32(word, bit_pos, c16);
    }

    let c16 = context.const_i32(16);
    let hi = context.shift_left(h[1], c16);
    context.bitwise_or(h[0], hi)
}

/// `MOVM.16.MT88 Rd, Ra` (`0x23a`, `AMovm`): in-register 8x8 FP16 transpose across the warp.
pub fn emit_movm(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);

    if x.bits(78, 80) != 0 {
        return Err(a_fail(context, &format!("MOVM mode {}", x.bits(78, 80))));
    }

    let lane = a_lane_id(context);
    let c2 = context.const_i32(2);
    let r = context.shift_right_u32(lane, c2);
    let c3 = context.const_i32(3);
    let t = context.bitwise_and(lane, c3);
    let src = a_gpr(context, x.ra());
    let mut h = [OperandId::NONE; 2];

    for (j, h_slot) in h.iter_mut().enumerate() {
        let c1_t = context.const_i32(1);
        let t2 = context.shift_left(t, c1_t);
        let cj = context.const_i32(j as i32);
        let c = context.iadd(t2, cj);
        let c2_c = context.const_i32(2);
        let c4 = context.shift_left(c, c2_c);
        let c1_r = context.const_i32(1);
        let r_half = context.shift_right_u32(r, c1_r);
        let src_lane = context.iadd(c4, r_half);
        let v = a_shuffle(context, src, src_lane);

        let c1_m = context.const_i32(1);
        let r_odd = context.bitwise_and(r, c1_m);
        let c4_b = context.const_i32(4);
        let bit_pos = context.shift_left(r_odd, c4_b);
        let c16 = context.const_i32(16);
        *h_slot = context.bitfield_extract_u32(v, bit_pos, c16);
    }

    if x.rd() < register_consts::REGISTER_ZERO_INDEX {
        let c16 = context.const_i32(16);
        let hi = context.shift_left(h[1], c16);
        let packed = context.bitwise_or(h[0], hi);
        let dst = context.register_parts(x.rd(), RegisterType::Gpr);
        context.copy(dst, packed);
    }

    Ok(())
}

// ============================================================================
// Packed-half comparisons (HSETP2 / HSET2 / HMNMX2)
// ============================================================================

/// Flush unpacked FP16 subnormals (`|x| < 2^-14`) to `0.0` when `.FTZ` (bit 80) is set (`AHalfFtz`).
fn a_half_ftz(
    context: &mut EmitterContext<'_>,
    x: AmpereOp,
    src: ([OperandId; 2], [OperandId; 2]),
) -> ([OperandId; 2], [OperandId; 2]) {
    if !x.bit(80) {
        return src;
    }

    let flush = |ctx: &mut EmitterContext<'_>, pair: [OperandId; 2]| -> [OperandId; 2] {
        let mut out = [OperandId::NONE; 2];
        for (dst, &l) in out.iter_mut().zip(pair.iter()) {
            let abs = ctx.fp_absolute(l);
            let bound = ctx.const_f32(6.1035156e-05_f32);
            let is_sub = ctx.fp_compare_less(abs, bound);
            let zero = ctx.const_f32(0.0);
            *dst = ctx.conditional_select(is_sub, zero, l);
        }
        out
    };

    (flush(context, src.0), flush(context, src.1))
}

/// `HSETP2 Pd0, Pd1, a, b, P` (`0x034`, `AHsetp2`).
pub fn emit_hsetp2(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let raw = a_half_second(context, x, false)?;
    let (a, b) = a_half_ftz(context, x, raw);

    let comp = FComp(x.bits(76, 80) as u8);
    let mut lo = get_fp_comparison(context, comp, a[0], b[0], Instruction::FP32)?;
    let mut hi = get_fp_comparison(context, comp, a[1], b[1], Instruction::FP32)?;

    if x.bit(71) {
        lo = context.bitwise_and(lo, hi);
        hi = context.bitwise_not(lo);
    }

    let p = a_pred(context, x, 87, 90, false);
    let bop = BoolOp(x.bits(69, 71) as u8);

    let r0 = get_pred_logical_op(context, bop, lo, p);
    let r1 = get_pred_logical_op(context, bop, hi, p);
    a_set_pred(context, x.bits(81, 84), r0, false);
    a_set_pred(context, x.bits(84, 87), r1, false);
    Ok(())
}

/// `HSET2 Rd, a, b, P` (`0x033`, `AHset2`).
pub fn emit_hset2(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let raw = a_half_second(context, x, false)?;
    let (a, b) = a_half_ftz(context, x, raw);

    let p = a_pred(context, x, 87, 90, false);
    let bop = BoolOp(x.bits(69, 71) as u8);
    let comp = FComp(x.bits(76, 80) as u8);
    let true_val = if x.bit(71) { 0x3c00 } else { 0xffff };
    let mut res = context.const_i32(0);

    for i in 0..2 {
        let cmp = get_fp_comparison(context, comp, a[i], b[i], Instruction::FP32)?;
        let cond = get_pred_logical_op(context, bop, cmp, p);
        let ct = context.const_i32(true_val);
        let c0 = context.const_i32(0);
        let v = context.conditional_select(cond, ct, c0);
        let lane_val = if i == 0 {
            v
        } else {
            let c16 = context.const_i32(16);
            context.shift_left(v, c16)
        };
        res = context.bitwise_or(res, lane_val);
    }

    a_set(context, x, res, false);
    Ok(())
}

/// `HMNMX2 Rd, a, b, P` (`0x040`, `AHmnmx2`, including `.NAN` and `.BF16_V2`).
pub fn emit_hmnmx2(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let nan = x.bit(81);
    let bf16 = x.bit(85);

    if x.bit(78) || x.bit(82) {
        return Err(a_fail(context, "HMNMX2 .F32 / .XORSIGN"));
    }

    if bf16 && x.bit(80) {
        return Err(a_fail(context, "HMNMX2 .BF16 .FTZ"));
    }

    let p = a_pred(context, x, 87, 90, false);

    if bf16 {
        let (fa, fb) = a_half_second(context, x, true)?;
        let lo = a_bf16_min_max(context, fa[0], fb[0], p, nan);
        let hi = a_bf16_min_max(context, fa[1], fb[1], p, nan);
        let c16 = context.const_i32(16);
        let lo_shr = context.shift_right_u32(lo, c16);
        let cmask = context.const_i32(0xffff_0000_u32 as i32);
        let hi_masked = context.bitwise_and(hi, cmask);
        let packed = context.bitwise_or(lo_shr, hi_masked);
        a_set(context, x, packed, false);
        return Ok(());
    }

    let raw = a_half_second(context, x, false)?;
    let (a, b) = a_half_ftz(context, x, raw);
    let r0 = fp_min_max(context, p, a[0], b[0]);
    let r1 = fp_min_max(context, p, a[1], b[1]);
    let mut res = context.pack_half_2x16(r0, r1);

    if nan {
        for i in 0..2 {
            let a_nan = context.is_nan(a[i]);
            let b_nan = context.is_nan(b[i]);
            let any = context.bitwise_or(a_nan, b_nan);
            let keep = context.const_i32(if i == 0 {
                0xffff_0000_u32 as i32
            } else {
                0xffff
            });
            let kept = context.bitwise_and(res, keep);
            let c_qnan = context.const_i32(0x7fff << (16 * i));
            let replaced = context.bitwise_or(kept, c_qnan);
            res = context.conditional_select(any, replaced, res);
        }
    }

    a_set(context, x, res, false);
    Ok(())
}

/// Ordered-integer min/max of two BF16 lanes stored in the upper 16 bits of FP32 words
/// (`ABf16MinMax`).
fn a_bf16_min_max(
    context: &mut EmitterContext<'_>,
    a: OperandId,
    b: OperandId,
    p: OperandId,
    nan_wins: bool,
) -> OperandId {
    let key = |ctx: &mut EmitterContext<'_>, v: OperandId| -> OperandId {
        let c31 = ctx.const_i32(31);
        let sign = ctx.shift_right_s32(v, c31);
        let c1 = ctx.const_i32(1);
        let mag_flip = ctx.shift_right_u32(sign, c1);
        ctx.bitwise_xor(v, mag_flip)
    };
    let is_nan = |ctx: &mut EmitterContext<'_>, v: OperandId| -> OperandId {
        let cmask = ctx.const_i32(0x7fff_ffff);
        let abs = ctx.bitwise_and(v, cmask);
        let cinf = ctx.const_i32(0x7f80_0000);
        ctx.icompare_greater_unsigned(abs, cinf)
    };

    let ka = key(context, a);
    let kb = key(context, b);

    let p_const = context
        .arena
        .operand(p)
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value);
    let pick_a = match p_const {
        Some(val) if val != 0 => context.icompare_less(ka, kb),
        Some(_) => context.icompare_greater(ka, kb),
        None => {
            let lt = context.icompare_less(ka, kb);
            let not_p = context.bitwise_not(p);
            context.bitwise_xor(lt, not_p)
        }
    };

    let mut r = context.conditional_select(pick_a, a, b);
    let a_nan = is_nan(context, a);
    let b_nan = is_nan(context, b);
    let canon = context.const_i32(0x7fff_0000);

    if nan_wins {
        let any_nan = context.bitwise_or(a_nan, b_nan);
        return context.conditional_select(any_nan, canon, r);
    }

    let r_b = context.conditional_select(b_nan, a, r);
    r = context.conditional_select(a_nan, b, r_b);
    let both_nan = context.bitwise_and(a_nan, b_nan);
    context.conditional_select(both_nan, canon, r)
}
