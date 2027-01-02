// SPDX-License-Identifier: MIT
//! Ampere SM86 attribute, geometry, global/local/shared memory, surface, barrier, and texture
//! instruction emitters.
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Instructions/InstEmitAmpereMem.cs` (including `NX-056`
//! 1D texture/tbuf row wrap `(x & 0x3FFF, x >> 14)` + `record_texel_fetch_1d`, `ATOMG.CAS`
//! `0x3a9`, `LDG` address-before-predicate-zeroing and `GlobalVectorGroup`, `LDTRAM` `0x3ad`,
//! `ASuatom`/`ASuatomCas`/`ASured` U64, and Banana Native TMML LOD clamp `>= 0`).
//!
//! Strictly MIT-licensed: native `SPV_EXT_mesh_shader` stage-memory decoding (`InstEmitAmpereMesh.cs`)
//! remains isolated in `polar-xlate-mesh-gpl` (`GPL-3.0-or-later`).

use polar_xlate_decoders::inst_decoders::{
    AtomOp, AtomSize, CacheOpLd, CacheOpSt, Clamp, IpaOp, LsSize, LsSize2, RedOp, SuDim, SuRgba,
    SuSize, SuatomOp, SuatomSize, TexDim,
};
use polar_xlate_decoders::{ampere_opcodes, AmpereOp};
use polar_xlate_ir::{
    attribute_consts, register_consts, Instruction, IoVariable, OperandId, RegisterType,
    SamplerType, SetBindingPair, StorageKind, TextureFlags, TextureFormat, TextureOpMeta,
    XlateError, XlateResult,
};

use super::{a_fail, a_gpr, a_map_c0, a_set, curr_ampere_op};
use crate::maxwell::attr::{emit_ald_inner, emit_ast_inner, emit_ipa_inner, emit_out};
use crate::maxwell::core::SAMPLE_1D_AS_2D;
use crate::maxwell::memory::{
    emit_atomic_op, emit_load, emit_store, get_storage_kind, get_vector_count,
};
use crate::maxwell::surface::{
    emit_suatom_inner, emit_suld_inner, emit_sured_inner, emit_sust_inner,
};
use crate::maxwell::texture::convert_sampler_type_dim;
use crate::EmitterContext;

// ============================================================================
// Attributes & Geometry (IPA / LDTRAM / OUT / ISBERD / LEPC / AL2P / ALD / AST)
// ============================================================================

/// `IPA Rd, a[addr]` (`0x326`) or `a[URa + addr]` (`0x526`) (`AIpa`).
pub fn emit_ipa(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let addr = x.bits(64, 72) << 2;

    let at = if x.bits(76, 78) == 2 {
        Some(context.register_parts(x.bits(32, 40), RegisterType::Gpr))
    } else {
        None
    };

    let idx_address = if x.opcode() == ampere_opcodes::IPA_IDX {
        let ura = context.register_parts(x.bits(24, 30), RegisterType::Uniform);
        let c_addr = context.const_i32(addr);
        Some(context.iadd(ura, c_addr))
    } else {
        None
    };

    let ipa_op = if x.bits(78, 80) == 1 {
        IpaOp::CONSTANT
    } else {
        IpaOp::PASS
    };

    emit_ipa_inner(
        context,
        idx_address,
        addr,
        ipa_op,
        register_consts::REGISTER_ZERO_INDEX,
        false,
        x.rd(),
        at,
    );
    Ok(())
}

/// `LDTRAM Rd, a[addr]` (`0x3ad`): uninterpolated per-vertex user attribute words (`ALdTram`).
pub fn emit_ld_tram(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let addr = x.bits(64, 72) << 2;
    let vertex_c = x.bits(72, 73) != 0;

    if !(attribute_consts::USER_ATTRIBUTE_BASE..attribute_consts::USER_ATTRIBUTE_END)
        .contains(&addr)
    {
        return Err(XlateError::UnsupportedOpcode(format!(
            "LDTRAM of a[0x{addr:x}], not a user attribute"
        )));
    }

    let location = (addr - attribute_consts::USER_ATTRIBUTE_BASE) >> 4;
    let component = (addr >> 2) & 3;
    let count = if vertex_c { 1 } else { 2 };

    for i in 0..count {
        if x.rd() + i >= register_consts::REGISTER_ZERO_INDEX {
            break;
        }

        let elem_idx = context.const_i32(location * 3 + if vertex_c { 2 } else { i });
        let comp = context.const_i32(component);
        let value = context.load_io_array(
            StorageKind::Input,
            IoVariable::UserDefinedPerVertex,
            None,
            elem_idx,
            comp,
        );
        let dst = context.register_parts(x.rd() + i, RegisterType::Gpr);
        context.copy(dst, value);
    }

    Ok(())
}

/// `OUT Rd, Ra, stream` (`0x124`, `AOut`).
pub fn emit_a_out(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let ty = x.bits(78, 80);

    if ty != 0 {
        emit_out(context, (ty & 1) != 0, (ty & 2) != 0);
    }

    if x.rd() < register_consts::REGISTER_ZERO_INDEX {
        let ra = a_gpr(context, x.ra());
        let dst = context.register_parts(x.rd(), RegisterType::Gpr);
        context.copy(dst, ra);
    }

    Ok(())
}

/// `ISBERD Rd, [Ra]` (`0x923`): geometry/tess passthrough or MIT compute-fallback stage memory
/// (`AIsberd`).
pub fn emit_isberd(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let stage: Option<Vec<i32>> = context
        .env()
        .and_then(|env| env.gpu_accessor.query_ampere_stage_memory())
        .map(|s| s.to_vec());

    if let Some(stage) = stage {
        let mode = x.bits(72, 80);
        let area = mode & !0x0c;
        let width = mode & 0x0c;

        if mode != 0x78 && (width == 0x0c || (area != 0x30 && area != 0xb0 && area != 0xf0)) {
            return Err(a_fail(
                context,
                &format!("ISBERD mode {mode:x} in a task or mesh shader"),
            ));
        }

        let size = match width {
            0 => LsSize2::U8,
            4 => LsSize2::U16,
            _ => LsSize2::B32,
        };
        let base_offset = if area == 0x30 { stage[1] } else { stage[2] };
        let imm = x.signed_field(40, 64) as i32;

        let addr = if mode == 0x78 {
            context.const_i32(stage[0])
        } else if area == 0xb0 && stage.len() >= 7 {
            let ra = a_gpr(context, x.ra());
            let c_imm = context.const_i32(imm);
            let off = context.iadd(ra, c_imm);
            let mapped = aos_to_soa(context, off, &stage, size != LsSize2::B32);
            let c_base = context.const_i32(stage[2]);
            context.iadd(c_base, mapped)
        } else {
            let ra = a_gpr(context, x.ra());
            let c_off = context.const_i32(base_offset.wrapping_add(imm));
            context.iadd(ra, c_off)
        };

        emit_load(context, StorageKind::SharedMemory, size, addr, x.rd(), 0);
        return Ok(());
    }

    if x.rd() < register_consts::REGISTER_ZERO_INDEX {
        let ra = a_gpr(context, x.ra());
        let dst = context.register_parts(x.rd(), RegisterType::Gpr);
        context.copy(dst, ra);
    }

    Ok(())
}

/// Compute-fallback task/mesh stage output store (`AStageOut` in `InstEmitAmpereMem.cs`).
pub fn emit_stage_out(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let stage: Option<Vec<i32>> = context
        .env()
        .and_then(|env| env.gpu_accessor.query_ampere_stage_memory())
        .map(|s| s.to_vec());
    let mode = x.bits(72, 80);
    let area = mode & !0x0c;
    let width = mode & 0x0c;

    let Some(stage) = stage else {
        return Err(a_fail(
            context,
            &format!("stage output store mode {mode:x} outside a task or mesh shader"),
        ));
    };

    if mode != 0x88 && mode != 0x80 && (width == 0x0c || (area != 0xb0 && area != 0xf0)) {
        return Err(a_fail(
            context,
            &format!("stage output store mode {mode:x} outside a task or mesh shader"),
        ));
    }

    if mode == 0x88 && x.rb() == register_consts::REGISTER_ZERO_INDEX {
        return Ok(());
    }

    let attr = area == 0xb0 || area == 0xf0;
    let size = if attr {
        match width {
            0 => LsSize2::U8,
            4 => LsSize2::U16,
            _ => LsSize2::B32,
        }
    } else {
        LsSize2::U8
    };
    let imm = x.signed_field(40, 64) as i32;

    let addr = if area == 0xb0 && stage.len() >= 7 {
        let ra = a_gpr(context, x.ra());
        let c_imm = context.const_i32(imm);
        let off = context.iadd(ra, c_imm);
        let mapped = aos_to_soa(context, off, &stage, size != LsSize2::B32);
        let c_base = context.const_i32(stage[2]);
        context.iadd(c_base, mapped)
    } else {
        let ra = a_gpr(context, x.ra());
        let base = if attr { stage[2] } else { stage[3] };
        let c_off = context.const_i32(base.wrapping_add(imm));
        context.iadd(ra, c_off)
    };

    emit_store(context, StorageKind::SharedMemory, size, addr, x.rb(), 0);
    Ok(())
}

/// Convert non-skew AoS mesh vertex record address to SoA plane offset (`AosToSoa`).
fn aos_to_soa(
    context: &mut EmitterContext<'_>,
    off: OperandId,
    stage: &[i32],
    subword: bool,
) -> OperandId {
    let n = stage[5].max(1);
    let c_aos = context.const_i32(stage[4]);
    let rel = context.isubtract(off, c_aos);
    let c_size = context.const_i32(stage[6]);
    let inside = context.icompare_less_unsigned(rel, c_size);
    let c2 = context.const_i32(2);
    let w = context.shift_right_u32(rel, c2);
    let words = (stage[6].max(0) as u32) / 4;
    let v = aos_vertex(context, w, n, words);
    let cn = context.const_i32(n);
    let vn = context.imultiply(v, cn);
    let c = context.isubtract(w, vn);

    let c5 = context.const_i32(5);
    let chunk = context.shift_right_u32(v, c5);
    let c_stride = context.const_i32(n * 0x80);
    let chunk_off = context.imultiply(chunk, c_stride);
    let c31 = context.const_i32(31);
    let lane = context.bitwise_and(v, c31);
    let c2_l = context.const_i32(2);
    let lane_off = context.shift_left(lane, c2_l);
    let c7 = context.const_i32(7);
    let comp_off = context.shift_left(c, c7);
    let p0 = context.iadd(chunk_off, lane_off);
    let mut soa = context.iadd(p0, comp_off);

    if subword {
        let c3 = context.const_i32(3);
        let byte_off = context.bitwise_and(rel, c3);
        soa = context.iadd(soa, byte_off);
    }

    context.conditional_select(inside, soa, off)
}

/// Compute `w / n` for all `w < words` via reciprocal multiply-shift when exact, else `Divide`
/// (`AosVertex`).
pub fn aos_vertex(context: &mut EmitterContext<'_>, w: OperandId, n: i32, words: u32) -> OperandId {
    let nu = n as u32;
    let m = (1u32 << 18).div_ceil(nu);
    let mut exact = (u64::from(words) * u64::from(m)) < (1u64 << 32);

    let mut k = 0u32;
    while exact && k < words {
        exact = ((k * m) >> 18) == (k / nu);
        k += 1;
    }

    if exact {
        let cm = context.const_i32(m as i32);
        let prod = context.imultiply(w, cm);
        let c18 = context.const_i32(18);
        context.shift_right_u32(prod, c18)
    } else {
        let dest = context.local();
        let cn = context.const_i32(n);
        context.add(Instruction::DIVIDE, dest, &[w, cn])
    }
}

pub fn emit_lepc(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let addr = context.curr_op.map_or(0, |o| o.address as i32);

    if x.rd() < register_consts::REGISTER_ZERO_INDEX {
        let dst = context.register_parts(x.rd(), RegisterType::Gpr);
        let val = context.const_i32(addr);
        context.copy(dst, val);
    }

    if x.rd() + 1 < register_consts::REGISTER_ZERO_INDEX {
        let dst = context.register_parts(x.rd() + 1, RegisterType::Gpr);
        let zero = context.const_i32(0);
        context.copy(dst, zero);
    }

    Ok(())
}

pub fn emit_al2p(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);

    if x.rd() < register_consts::REGISTER_ZERO_INDEX {
        let ra = a_gpr(context, x.ra());
        let c_addr = context.const_i32(x.bits(40, 50));
        let sum = context.iadd(ra, c_addr);
        let dst = context.register_parts(x.rd(), RegisterType::Gpr);
        context.copy(dst, sum);
    }

    Ok(())
}

pub fn emit_ald(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);

    if !x.bit(77) && x.ra() != register_consts::REGISTER_ZERO_INDEX {
        return Err(a_fail(
            context,
            "ALD with an offset register and an address",
        ));
    }

    emit_ald_inner(
        context,
        x.rd(),
        x.ra(),
        x.rb(),
        x.bits(40, 50),
        x.bits(74, 76),
        x.bit(76),
        x.bit(79),
        x.bit(77),
    );
    Ok(())
}

pub fn emit_ast(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);

    if !x.bit(77) && x.ra() != register_consts::REGISTER_ZERO_INDEX {
        return Err(a_fail(
            context,
            "AST with an offset register and an address",
        ));
    }

    emit_ast_inner(
        context,
        x.ra(),
        x.rb(),
        x.bits(40, 50),
        x.bits(74, 76),
        x.bit(76),
        x.bit(77),
    );
    Ok(())
}

// ============================================================================
// Global memory (LDG / STG / RED / ATOMG / ATOMG.CAS / MEMBAR)
// ============================================================================

/// Compute the 64-bit address `(lo, hi)` of a global memory access (`AGlobalAddress`).
fn a_global_address(
    context: &mut EmitterContext<'_>,
    x: AmpereOp,
    ra_pair_bit: u32,
    ur_lo: u32,
    extra_offset: i32,
    desc_bit: u32,
) -> (OperandId, OperandId) {
    let uniform_form = x.bit(91);
    let ra_pair = if uniform_form {
        x.bit(ra_pair_bit)
    } else {
        x.bit(72)
    };
    let offset = (x.signed_field(40, 64) as i32).wrapping_add(extra_offset);

    let mut lo = context.register_parts(x.ra(), RegisterType::Gpr);
    let mut hi = if ra_pair && x.ra() != register_consts::REGISTER_ZERO_INDEX {
        context.register_parts(x.ra() + 1, RegisterType::Gpr)
    } else {
        context.const_i32(0)
    };

    // desc[URb][Ra.64]: when desc_bit is set, URb is a cache descriptor rather than an address.
    if uniform_form && !x.bit(desc_bit) {
        let ur = x.bits(ur_lo, ur_lo + 6);
        if ur != register_consts::UNIFORM_ZERO_INDEX {
            let u_lo = context.register_parts(ur, RegisterType::Uniform);
            let u_hi = if x.bit(72) {
                context.register_parts(ur + 1, RegisterType::Uniform)
            } else {
                context.const_i32(0)
            };

            let sum = context.iadd(u_lo, lo);
            let lt = context.icompare_less_unsigned(sum, u_lo);
            let c1 = context.const_i32(1);
            let c0 = context.const_i32(0);
            let carry = context.conditional_select(lt, c1, c0);

            let hi_sum = context.iadd(u_hi, hi);
            hi = context.iadd(hi_sum, carry);
            lo = sum;
        }
    }

    if offset != 0 {
        let c_off = context.const_i32(offset);
        let sum = context.iadd(lo, c_off);
        let carry = if offset > 0 {
            let lt = context.icompare_less_unsigned(sum, lo);
            let c1 = context.const_i32(1);
            let c0 = context.const_i32(0);
            context.conditional_select(lt, c1, c0)
        } else {
            let gt = context.icompare_greater_unsigned(sum, lo);
            let cm1 = context.const_i32(-1);
            let c0 = context.const_i32(0);
            context.conditional_select(gt, cm1, c0)
        };
        hi = context.iadd(hi, carry);
        lo = sum;
    }

    (lo, hi)
}

/// `LDG Rd, [Ra + UR + offset]` (`0x981` / `0x381`, `ALdg`).
///
/// Evaluates and copies all word addresses BEFORE zeroing `Rd` under a false predicate (`0x981`),
/// so aliased destination/address registers (`LDG.P R5, [R5 + UR4]`) do not read from address 0.
/// Tags `LDG.64`/`LDG.128` loads with `global_vector_count`/`word`/`group`.
pub fn emit_ldg(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let size = LsSize(x.bits(73, 76) as u8);
    let count = get_vector_count(size);
    let storage_kind = get_storage_kind(size);

    let mut pred: Option<OperandId> = None;
    if x.opcode() == 0x981 {
        let p = 7 - x.bits(64, 67);
        if p != register_consts::PREDICATE_TRUE_INDEX || x.bit(67) {
            let pr = context.register_parts(p, RegisterType::Predicate);
            pred = Some(if x.bit(67) {
                context.bitwise_not(pr)
            } else {
                pr
            });
        }
    }

    // Read and snapshot all word addresses BEFORE writing any zeros or loaded results.
    let mut los = [OperandId::NONE; 4];
    let mut his = [OperandId::NONE; 4];
    for index in 0..count {
        let (lo, hi) = a_global_address(context, x, 90, 32, index * 4, 76);
        los[index as usize] = context.copy_to_local(lo);
        his[index as usize] = context.copy_to_local(hi);
    }

    let lbl_skip = if let Some(p) = pred {
        for index in 0..count {
            if x.rd() + index >= register_consts::REGISTER_ZERO_INDEX {
                break;
            }
            let dst = context.register_parts(x.rd() + index, RegisterType::Gpr);
            let zero = context.const_i32(0);
            context.copy(dst, zero);
        }
        let lbl = context.label();
        context.branch_if_false(lbl, p);
        Some(lbl)
    } else {
        None
    };

    let vector = count > 1
        && storage_kind == StorageKind::GlobalMemory
        && x.rd() + count <= register_consts::REGISTER_ZERO_INDEX;
    let group = if vector {
        context.global_vector_groups += 1;
        context.global_vector_groups
    } else {
        0
    };

    for index in 0..count {
        if x.rd() + index >= register_consts::REGISTER_ZERO_INDEX {
            break;
        }

        let value = context.load_raw(storage_kind, los[index as usize], his[index as usize]);
        if vector {
            if let Some(asg_node) = context.arena.operand(value).map(|o| o.asg_op) {
                if let Some(load) = context.arena.op_mut(asg_node) {
                    load.global_vector_count = count;
                    load.global_vector_word = index;
                    load.global_vector_group = group;
                }
            }
        }

        let dst = context.register_parts(x.rd() + index, RegisterType::Gpr);
        context.copy(dst, value);
    }

    if let Some(lbl) = lbl_skip {
        context.mark_label(lbl);
    }

    Ok(())
}

/// `STG [Ra + UR + offset], Rb` (`0x986` / `0x386`, `AStg`).
pub fn emit_stg(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let size = LsSize(x.bits(73, 76) as u8);

    if size.raw() > LsSize::B128.raw() {
        return Err(a_fail(context, &format!("STG size {}", size.raw())));
    }

    let count = get_vector_count(size);
    let storage_kind = get_storage_kind(size);

    for index in 0..count {
        let value = if x.rb() + index >= register_consts::REGISTER_ZERO_INDEX {
            context.const_i32(0)
        } else {
            context.register_parts(x.rb() + index, RegisterType::Gpr)
        };
        let (lo, hi) = a_global_address(context, x, 90, 64, index * 4, 76);
        context.store_raw(storage_kind, lo, hi, value);
    }

    Ok(())
}

/// `RED [Ra + UR + offset], Rb` (`0x98e`, `ARed`).
pub fn emit_red(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (lo, hi) = a_global_address(context, x, 90, 64, 0, 71);
    let op = AtomOp(x.bits(87, 90) as u8);
    let rb = context.register_parts(x.rb(), RegisterType::Gpr);

    if (op == AtomOp::INC || op == AtomOp::DEC) && matches!(x.bits(73, 75), 0 | 1) {
        let _ = a_global_inc_dec(context, op, lo, hi, rb);
        return Ok(());
    }

    let _ = emit_atomic_op(
        context,
        StorageKind::GlobalMemory,
        op,
        AtomSize(x.bits(73, 76) as u8),
        lo,
        hi,
        rb,
    );
    Ok(())
}

/// `ATOMG Rd, [Ra + UR + offset], Rb` (`0x9a8` / `0x3a8`, `AAtomg`).
pub fn emit_atomg(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (lo, hi) = a_global_address(context, x, 70, 64, 0, 71);
    let op = AtomOp(x.bits(87, 91) as u8);
    let value = a_gpr(context, x.rb());

    let res = if (op == AtomOp::INC || op == AtomOp::DEC) && matches!(x.bits(73, 75), 0 | 1) {
        a_global_inc_dec(context, op, lo, hi, value)
    } else {
        emit_atomic_op(
            context,
            StorageKind::GlobalMemory,
            op,
            AtomSize(x.bits(73, 76) as u8),
            lo,
            hi,
            value,
        )
    };

    a_set(context, x, res, false);
    Ok(())
}

/// Compare-and-swap retry loop for global `INC` / `DEC` (`AGlobalIncDec`).
fn a_global_inc_dec(
    context: &mut EmitterContext<'_>,
    op: AtomOp,
    lo: OperandId,
    hi: OperandId,
    value: OperandId,
) -> OperandId {
    let lbl_loop = context.label();
    context.mark_label(lbl_loop);
    let cur = context.load_raw(StorageKind::GlobalMemory, lo, hi);
    let next = if op == AtomOp::INC {
        let ge = context.icompare_greater_or_equal_unsigned(cur, value);
        let c0 = context.const_i32(0);
        let c1 = context.const_i32(1);
        let inc = context.iadd(cur, c1);
        context.conditional_select(ge, c0, inc)
    } else {
        let c0 = context.const_i32(0);
        let is_zero = context.icompare_equal(cur, c0);
        let gt = context.icompare_greater_unsigned(cur, value);
        let wrap = context.bitwise_or(is_zero, gt);
        let cm1 = context.const_i32(-1);
        let dec = context.iadd(cur, cm1);
        context.conditional_select(wrap, value, dec)
    };
    let prev = context.atomic_compare_and_swap_raw(StorageKind::GlobalMemory, lo, hi, cur, next);
    let ok = context.icompare_equal(prev, cur);
    context.branch_if_false(lbl_loop, ok);
    cur
}

/// `ATOMG.CAS Rd, [Ra + offset], Rb, Rc` (`0x3a9`, `AAtomgCas`): 32-bit global CAS only.
pub fn emit_atomg_cas(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);

    if x.bits(73, 76) != 0 {
        return Err(a_fail(
            context,
            &format!("ATOMG.CAS size {}", x.bits(73, 76)),
        ));
    }

    let (lo, hi) = a_global_address(context, x, 70, 64, 0, 71);
    let rb = a_gpr(context, x.rb());
    let expected = context.copy_to_local(rb);
    let value = a_gpr(context, x.bits(64, 72));
    let old =
        context.atomic_compare_and_swap_raw(StorageKind::GlobalMemory, lo, hi, expected, value);
    a_set(context, x, old, false);
    Ok(())
}

/// `MEMBAR` (`0x992`, `AMembar`).
pub fn emit_membar(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    context.memory_barrier();
    Ok(())
}

// ============================================================================
// Local & Shared memory (LDL / LDS / STL / STS / ATOMS / ATOMS.CAS)
// ============================================================================

/// Scale a shared/local address register by `1 << (stride + 1)` when bits `78..80 != 0` (`AStride`).
fn a_stride(context: &mut EmitterContext<'_>, x: AmpereOp, ra: OperandId) -> OperandId {
    let stride = x.bits(78, 80);
    if stride == 0 {
        ra
    } else {
        let shift = context.const_i32(stride + 1);
        context.shift_left(ra, shift)
    }
}

/// Compute a 32-bit local/shared base address with optional stride scaling and uniform offset
/// (`ALocalAddress`, also shared with WU-7.5.3 `LDSM` passing `stride = false`).
pub fn a_local_address(
    context: &mut EmitterContext<'_>,
    x: AmpereOp,
    ur_lo: u32,
    stride: bool,
) -> OperandId {
    let ra = context.register_parts(x.ra(), RegisterType::Gpr);
    let mut addr = if x.ra() == register_consts::REGISTER_ZERO_INDEX {
        context.const_i32(0)
    } else if stride {
        a_stride(context, x, ra)
    } else {
        ra
    };

    if x.bit(91) && x.bits(ur_lo, ur_lo + 6) != register_consts::UNIFORM_ZERO_INDEX {
        let ur = context.register_parts(x.bits(ur_lo, ur_lo + 6), RegisterType::Uniform);
        addr = context.iadd(addr, ur);
    }

    addr
}

/// `ATOMS.CAS` / `ATOMS.CAST[.SPIN]` (`0x38d`, `AAtomsCas`).
pub fn emit_atoms_cas(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let ra = if x.ra() >= register_consts::REGISTER_ZERO_INDEX {
        context.const_i32(0)
    } else {
        let reg = context.register_parts(x.ra(), RegisterType::Gpr);
        a_stride(context, x, reg)
    };
    let c_imm = context.const_i32(x.signed_field(40, 64) as i32);
    let byte_off = context.iadd(ra, c_imm);
    let c2 = context.const_i32(2);
    let offset = context.shift_right_u32(byte_off, c2);
    let rb = a_gpr(context, x.rb());
    let expected = context.copy_to_local(rb);
    let value = a_gpr(context, x.rc());

    let smem_id = context
        .resource_manager()
        .map_or(0, |rm| rm.shared_memory_id);
    let id = context.const_i32(smem_id);
    let old =
        context.atomic_compare_and_swap_raw(StorageKind::SharedMemory, id, offset, expected, value);

    let res = if !x.bit(87) {
        old
    } else {
        let swapped = context.icompare_equal(old, expected);
        let c1 = context.const_i32(1);
        let c0 = context.const_i32(0);
        context.conditional_select(swapped, c1, c0)
    };
    a_set(context, x, res, false);
    Ok(())
}

/// `LDL` (`0x983`) / `LDS` (`0x984`) (`ALdLocalShared`).
pub fn emit_ld_local_shared(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let kind = if x.opcode() == ampere_opcodes::LDL {
        StorageKind::LocalMemory
    } else {
        StorageKind::SharedMemory
    };
    let addr = a_local_address(context, x, 32, true);
    emit_load(
        context,
        kind,
        LsSize2(x.bits(73, 76) as u8),
        addr,
        x.rd(),
        x.signed_field(40, 64) as i32,
    );
    Ok(())
}

/// `STL` (`0x387` / `0x987`) / `STS` (`0x388` / `0x988`) (`AStLocalShared`).
pub fn emit_st_local_shared(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let kind = if matches!(x.opcode(), 0x387 | 0x987) {
        StorageKind::LocalMemory
    } else {
        StorageKind::SharedMemory
    };
    let addr = a_local_address(context, x, 64, true);
    emit_store(
        context,
        kind,
        LsSize2(x.bits(73, 76) as u8),
        addr,
        x.rb(),
        x.signed_field(40, 64) as i32,
    );
    Ok(())
}

/// `ATOMS` (`0x38c`) / `ATOMS.POPC.INC` (`0xf8c`) (`AAtoms`).
pub fn emit_atoms(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let one = x.opcode() == 0xf8c;

    let bad_uniform = if one {
        x.bits(87, 91) != 10 || !x.bit(91) || x.rd() != register_consts::REGISTER_ZERO_INDEX
    } else {
        x.bit(91)
    };
    if bad_uniform {
        return Err(a_fail(context, "ATOMS with a uniform register"));
    }

    let base = a_local_address(context, x, 64, true);
    let c_imm = context.const_i32(x.signed_field(40, 64) as i32);
    let byte_off = context.iadd(base, c_imm);
    let c2 = context.const_i32(2);
    let offset = context.shift_right_u32(byte_off, c2);
    let smem_id = context
        .resource_manager()
        .map_or(0, |rm| rm.shared_memory_id);
    let id = context.const_i32(smem_id);

    if one {
        let c1 = context.const_i32(1);
        let _ = emit_atomic_op(
            context,
            StorageKind::SharedMemory,
            AtomOp::ADD,
            AtomSize(x.bits(73, 76) as u8),
            id,
            offset,
            c1,
        );
        return Ok(());
    }

    let value = a_gpr(context, x.rb());
    let op = AtomOp(x.bits(87, 91) as u8);

    if (op == AtomOp::INC || op == AtomOp::DEC) && matches!(x.bits(73, 75), 0 | 1) {
        let lbl_loop = context.label();
        context.mark_label(lbl_loop);
        let cur = context.load_raw(StorageKind::SharedMemory, id, offset);
        let next = if op == AtomOp::INC {
            let ge = context.icompare_greater_or_equal_unsigned(cur, value);
            let c0 = context.const_i32(0);
            let c1 = context.const_i32(1);
            let inc = context.iadd(cur, c1);
            context.conditional_select(ge, c0, inc)
        } else {
            let c0 = context.const_i32(0);
            let is_zero = context.icompare_equal(cur, c0);
            let gt = context.icompare_greater_unsigned(cur, value);
            let wrap = context.bitwise_or(is_zero, gt);
            let cm1 = context.const_i32(-1);
            let dec = context.iadd(cur, cm1);
            context.conditional_select(wrap, value, dec)
        };
        let prev =
            context.atomic_compare_and_swap_raw(StorageKind::SharedMemory, id, offset, cur, next);
        let ok = context.icompare_equal(prev, cur);
        context.branch_if_false(lbl_loop, ok);
        a_set(context, x, cur, false);
        return Ok(());
    }

    let res = emit_atomic_op(
        context,
        StorageKind::SharedMemory,
        op,
        AtomSize(x.bits(73, 76) as u8),
        id,
        offset,
        value,
    );
    a_set(context, x, res, false);
    Ok(())
}

// ============================================================================
// Surfaces (SULD / SUST / SURED / SUATOM / SUATOM.CAS) & BAR
// ============================================================================

fn a_surface_handle(context: &EmitterContext<'_>, x: AmpereOp) -> XlateResult<(i32, i32, bool)> {
    if matches!(
        x.opcode(),
        0x394 | 0x396 | 0x3a0 | 0x998 | 0x99a | 0x99c | 0x99e
    ) {
        return Ok((0, TextureOpMeta::DEFAULT_CBUF_SLOT, true));
    }

    let (handle, cbuf_slot) = a_tex_handle(context, x)?;
    Ok((handle, cbuf_slot, false))
}

/// `SULD` (`0xb97`/`0xb99`/`0x998`/`0x99a`) and `SUST` (`0xb9b`/`0xb9d`/`0x99c`/`0x99e`)
/// (`ASurface`).
pub fn emit_surface(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (handle, cbuf_slot, bindless) = a_surface_handle(context, x)?;
    let formatted = matches!(x.opcode(), 0xb97 | 0xb9b | 0x998 | 0x99c);
    let dim = SuDim(x.bits(61, 64) as u8);
    let size = if formatted {
        SuSize(0)
    } else {
        SuSize(x.bits(73, 76) as u8)
    };
    let mask = if formatted {
        SuRgba(x.bits(72, 76) as u8)
    } else {
        SuRgba(0)
    };

    if matches!(x.opcode(), 0xb97 | 0xb99 | 0x998 | 0x99a) {
        emit_suld_inner(
            context,
            CacheOpLd::CA,
            dim,
            size,
            handle,
            mask,
            x.ra(),
            x.rd(),
            x.rc(),
            formatted,
            false,
            bindless,
            cbuf_slot,
        )?;
    } else {
        emit_sust_inner(
            context,
            CacheOpSt::WB,
            dim,
            size,
            handle,
            mask,
            x.ra(),
            x.rb(),
            x.rc(),
            formatted,
            false,
            bindless,
            cbuf_slot,
        )?;
    }

    Ok(())
}

/// `SURED` (`0x59f` / `0x3a0`, `ASured`): 32-bit reduction or `U64` visibility-buffer min/max.
pub fn emit_sured(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let size = SuatomSize(x.bits(73, 76) as u8);

    if x.bits(59, 61) != 0
        || (x.opcode() != 0x3a0 && x.bits(64, 72) != 0)
        || x.bit(72)
        || x.bit(76)
        || x.bits(81, 84) != 0
        || x.bits(90, 96) != 0
        || !(size == SuatomSize::U32 || size == SuatomSize::S32 || size == SuatomSize::U64)
    {
        return Err(a_fail(
            context,
            &format!("SURED form {:08x}", x.bits(64, 96)),
        ));
    }

    let (handle, cbuf_slot, bindless) = a_surface_handle(context, x)?;

    if size == SuatomSize::U64 {
        emit_suatom_inner(
            context,
            SuDim(x.bits(61, 64) as u8),
            Clamp(0),
            SuatomOp(x.bits(87, 90) as u8),
            SuatomSize::U64,
            handle,
            x.ra(),
            x.rb(),
            x.rc(),
            register_consts::REGISTER_ZERO_INDEX,
            false,
            bindless,
            false,
            false,
            cbuf_slot,
        )?;
        return Ok(());
    }

    emit_sured_inner(
        context,
        SuDim(x.bits(61, 64) as u8),
        Clamp(0),
        RedOp(x.bits(87, 90) as u8),
        size,
        handle,
        x.ra(),
        x.rb(),
        x.rc(),
        false,
        bindless,
        cbuf_slot,
    )
}

/// `SUATOM` (`0x593` / `0x394`, `ASuatom`).
pub fn emit_suatom(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (handle, cbuf_slot, bindless) = a_surface_handle(context, x)?;

    if x.bits(81, 84) != 7 {
        return Err(a_fail(context, "SUATOM with a predicate result"));
    }

    emit_suatom_inner(
        context,
        SuDim(x.bits(61, 64) as u8),
        Clamp(0),
        SuatomOp(x.bits(87, 91) as u8),
        SuatomSize(x.bits(73, 76) as u8),
        handle,
        x.ra(),
        x.rb(),
        x.rc(),
        x.rd(),
        false,
        bindless,
        false,
        false,
        cbuf_slot,
    )
}

/// `SUATOM.CAS` (`0x595` / `0x396`, `ASuatomCas`).
pub fn emit_suatom_cas(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let (handle, cbuf_slot, bindless) = a_surface_handle(context, x)?;

    if x.bits(81, 84) != 7 {
        return Err(a_fail(context, "SUATOM.CAS with a predicate result"));
    }

    emit_suatom_inner(
        context,
        SuDim(x.bits(61, 64) as u8),
        Clamp(0),
        SuatomOp(0),
        SuatomSize(x.bits(73, 76) as u8),
        handle,
        x.ra(),
        x.rb(),
        x.rc(),
        x.rd(),
        false,
        bindless,
        true,
        false,
        cbuf_slot,
    )
}

/// `BAR.SYNC` (`0xb1d`, `ABar`).
pub fn emit_bar(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let mode = x.bits(77, 80);

    if mode != 0 && mode != 4 {
        return Err(a_fail(context, &format!("BAR mode {mode}")));
    }

    context.barrier();
    Ok(())
}

// ============================================================================
// Textures (TEX / TLD / TLD4 / TMML / TXD / TXQ)
// ============================================================================

fn a_tex_dim(context: &EmitterContext<'_>, dim: i32) -> XlateResult<TexDim> {
    match dim {
        0 => Ok(TexDim::_1D),
        4 => Ok(TexDim::ARRAY1D),
        1 => Ok(TexDim::_2D),
        5 => Ok(TexDim::ARRAY2D),
        2 => Ok(TexDim::_3D),
        3 => Ok(TexDim::CUBE),
        7 => Ok(TexDim::ARRAY_CUBE),
        _ => Err(a_fail(context, &format!("texture dimension {dim}"))),
    }
}

fn a_tex_handle(context: &EmitterContext<'_>, x: AmpereOp) -> XlateResult<(i32, i32)> {
    let (bank, offset) = a_map_c0(context, x.bits(54, 59), x.bits(40, 54) * 4)?;
    let slot = if bank == 2 {
        TextureOpMeta::DEFAULT_CBUF_SLOT
    } else {
        bank
    };
    Ok((offset >> 2, slot))
}

fn a_tex_blocks(
    context: &mut EmitterContext<'_>,
    x: AmpereOp,
    n0: usize,
    n1: usize,
) -> XlateResult<(Vec<OperandId>, Vec<OperandId>)> {
    let mut seq = Vec::with_capacity(n0 + n1);

    let take = |ctx: &mut EmitterContext<'_>, seq: &mut Vec<OperandId>, reg: i32, n: usize| {
        for k in 0..n {
            let r = reg + k as i32;
            let opnd = if r >= register_consts::REGISTER_ZERO_INDEX {
                ctx.const_i32(0)
            } else {
                let gpr = ctx.register_parts(r, RegisterType::Gpr);
                ctx.copy_to_local(gpr)
            };
            seq.push(opnd);
        }
    };

    if x.bit(60) {
        let total = n0 + n1;
        if total > 4 {
            return Err(a_fail(context, "texture .SCR with more than four sources"));
        }
        let k0 = if total >= 3 { 2 } else { 1 };
        let first = k0.min(total);
        take(context, &mut seq, x.ra(), first);
        take(context, &mut seq, x.rb(), total - first);
    } else {
        take(context, &mut seq, x.ra(), n0);
        take(context, &mut seq, x.rb(), n1);
    }

    let b = seq.split_off(n0);
    Ok((seq, b))
}

fn a_tex_results(context: &mut EmitterContext<'_>, x: AmpereOp, results: &[OperandId], f16: bool) {
    let d0 = x.rd();
    let d1 = x.rc();
    let split = d1 != register_consts::REGISTER_ZERO_INDEX;

    if d0 == register_consts::REGISTER_ZERO_INDEX {
        return;
    }

    let write = |ctx: &mut EmitterContext<'_>, reg: i32, value: OperandId| {
        if reg < register_consts::REGISTER_ZERO_INDEX {
            let dst = ctx.register_parts(reg, RegisterType::Gpr);
            ctx.copy(dst, value);
        }
    };

    if f16 {
        let mut pair = 0usize;
        while pair * 2 < results.len() {
            let lo = results[pair * 2];
            let hi = if pair * 2 + 1 < results.len() {
                results[pair * 2 + 1]
            } else {
                context.const_f32(0.0)
            };
            let reg = if pair == 0 {
                d0
            } else if split {
                d1
            } else {
                d0 + 1
            };
            let packed = context.pack_half_2x16(lo, hi);
            write(context, reg, packed);
            pair += 1;
        }
        return;
    }

    for (i, &res) in results.iter().enumerate() {
        let reg = if !split || i < 2 {
            d0 + i as i32
        } else {
            d1 + i as i32 - 2
        };
        write(context, reg, res);
    }
}

/// `TEX`, `TLD`, `TLD4`, `TMML`, `TXD` (`ATex`, including `NX-056` 1D row wrap and
/// `record_texel_fetch_1d`).
pub fn emit_tex(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let mut opcode = x.opcode();

    let mut bound_handle: Option<OperandId> = None;
    let handle_in_b = matches!(opcode, 0x361 | 0x364 | 0x367 | 0x36a);
    let handle_in_a = opcode == 0x36d;
    let bindless =
        handle_in_b || handle_in_a || matches!(opcode, 0xf60 | 0xf63 | 0xf66 | 0xf6c | 0xf69);

    if matches!(opcode, 0xf60 | 0xf63 | 0xf66 | 0xf6c | 0xf69) {
        let ur = x.bits(40, 46);
        bound_handle = Some(if ur == register_consts::UNIFORM_ZERO_INDEX {
            context.const_i32(0)
        } else {
            let reg = context.register_parts(ur, RegisterType::Uniform);
            context.copy_to_local(reg)
        });
    }

    if bindless {
        opcode = match opcode {
            0xf63 | 0xf66 | 0xf6c | 0xf69 => opcode - 0x400,
            0x364 | 0x367 | 0x36a | 0x36d => opcode + 0x7ff,
            _ => 0xb60,
        };
    }

    let dim = a_tex_dim(context, x.bits(61, 64))?;
    let mut ty = convert_sampler_type_dim(dim)?;
    let is_array = ty.contains(SamplerType::ARRAY);
    let coords = ty.dimensions()? as usize;
    let mask = x.bits(72, 76);
    let f16 = x.bit(79) && opcode != 0xb6c;

    if x.bits(81, 84) != register_consts::PREDICATE_TRUE_INDEX && opcode != 0xb69 {
        return Err(a_fail(context, "texture residency predicate"));
    }

    let mut flags = TextureFlags::NONE;
    let mut lod = 0i32;
    let mut offset = false;
    let mut depth = false;
    let mut ms = false;
    let mut ptp = false;
    let mut n1 = 0usize;

    match opcode {
        0xb60 => {
            lod = x.bits(87, 90);
            offset = x.bit(76);
            depth = x.bit(78);
            if lod > 3 {
                return Err(a_fail(context, &format!("TEX lod mode {lod}")));
            }
            n1 = usize::from(lod >= 2) + usize::from(offset) + usize::from(depth);
        }
        0xb66 => {
            lod = x.bits(87, 90);
            offset = x.bit(76);
            ms = x.bit(78);
            if lod != 1 && lod != 3 {
                return Err(a_fail(context, &format!("TLD lod mode {lod}")));
            }
            flags |= TextureFlags::INT_COORDS;
            n1 = usize::from(lod == 3) + usize::from(offset) + usize::from(ms);
        }
        0xb63 => {
            let off_mode = x.bits(76, 78);
            depth = x.bit(78);
            if off_mode == 3 {
                return Err(a_fail(context, "TLD4 offset mode 3"));
            }
            offset = off_mode != 0;
            ptp = off_mode == 2;
            flags |= TextureFlags::GATHER;
            n1 = (if off_mode == 2 { 2 } else { off_mode as usize }) + usize::from(depth);
        }
        0xb6c => {
            offset = x.bit(76);
            flags |= TextureFlags::DERIVATIVES;
        }
        _ => {}
    }

    let (handle, cbuf_slot) = if bindless {
        (0, TextureOpMeta::DEFAULT_CBUF_SLOT)
    } else {
        a_tex_handle(context, x)?
    };
    let mut sources: Vec<OperandId> = Vec::new();
    let mut is_1d_to_2d = false;

    if bindless {
        flags |= TextureFlags::BINDLESS;
    }

    if opcode == 0xb6c {
        let n0 = coords + usize::from(is_array || offset);
        let (mut a, b) = a_tex_blocks(context, x, n0 + usize::from(handle_in_a), 2 * coords)?;

        if handle_in_a {
            bound_handle = Some(a.remove(0));
        }
        if let Some(bh) = bound_handle {
            sources.push(bh);
        }

        sources.extend_from_slice(&a[..coords]);

        if SAMPLE_1D_AS_2D && (ty & SamplerType::MASK) == SamplerType::TEXTURE_1D {
            sources.push(context.const_f32(0.0));
            ty = SamplerType::TEXTURE_2D | (ty & SamplerType::ARRAY);
            is_1d_to_2d = true;
        }

        if is_array {
            let c_ffff = context.const_i32(0xffff);
            let array_index = context.bitwise_and(a[coords], c_ffff);
            sources.push(array_index);
        }

        sources.extend_from_slice(&b);

        if is_1d_to_2d {
            sources.push(context.const_f32(0.0));
            sources.push(context.const_f32(0.0));
        }

        if offset {
            for i in 0..coords {
                let c_pos = context.const_i32(16 + (i as i32) * 4);
                let c4 = context.const_i32(4);
                let ext = context.bitfield_extract_s32(a[coords], c_pos, c4);
                sources.push(ext);
            }
            if is_1d_to_2d {
                sources.push(context.const_i32(0));
            }
            flags |= TextureFlags::OFFSET;
        }
    } else {
        let n0 = coords + usize::from(is_array);
        let (a, b) = a_tex_blocks(context, x, n0, n1 + usize::from(handle_in_b))?;
        let mut ia = 0usize;
        let mut ib = 0usize;

        if handle_in_b {
            bound_handle = Some(b[ib]);
            ib += 1;
        }
        if let Some(bh) = bound_handle {
            sources.push(bh);
        }

        let array_index = if is_array {
            let v = a[ia];
            ia += 1;
            Some(v)
        } else {
            None
        };

        for _ in 0..coords {
            sources.push(a[ia]);
            ia += 1;
        }

        // nxnative: (NX-056) 1D fetch row wrap (x & 0x3FFF, x >> 14) + RecordTexelFetch1D
        // for texture buffers bound as 2D rows of 16384 texels.
        if SAMPLE_1D_AS_2D && (ty & SamplerType::MASK) == SamplerType::TEXTURE_1D {
            let plain_fetch = opcode == 0xb66 && !is_array && lod == 1 && !offset && !ms;
            let queried_tbuf = plain_fetch
                && context.env_mut().is_some_and(|e| {
                    e.gpu_accessor
                        .query_sampler_type(handle, TextureOpMeta::DEFAULT_CBUF_SLOT)
                        == SamplerType::TEXTURE_BUFFER
                });

            if !queried_tbuf {
                if plain_fetch {
                    if let Some(last) = sources.last_mut() {
                        let fetch_x = *last;
                        let cmask = context.const_i32(0x3fff);
                        *last = context.bitwise_and(fetch_x, cmask);
                        let c14 = context.const_i32(14);
                        let row = context.shift_right_u32(fetch_x, c14);
                        sources.push(row);
                    }
                    if let Some(env) = context.env_mut() {
                        env.gpu_accessor.record_texel_fetch_1d(handle);
                    }
                } else {
                    let zero = if opcode == 0xb66 {
                        context.const_i32(0)
                    } else {
                        context.const_f32(0.0)
                    };
                    sources.push(zero);
                }

                ty = SamplerType::TEXTURE_2D | (ty & SamplerType::ARRAY);
                is_1d_to_2d = true;
            }
        }

        if let Some(ai) = array_index {
            sources.push(ai);
        }

        let lod_value = if (opcode == 0xb60 && lod >= 2) || (opcode == 0xb66 && lod == 3) {
            let v = b[ib];
            ib += 1;
            Some(v)
        } else {
            None
        };

        let off0 = if offset {
            let v = b[ib];
            ib += 1;
            Some(v)
        } else {
            None
        };
        let off1 = if ptp {
            let v = b[ib];
            ib += 1;
            Some(v)
        } else {
            None
        };

        if depth {
            sources.push(b[ib]);
            ib += 1;
            ty |= SamplerType::SHADOW;
        }

        if (opcode == 0xb60 || opcode == 0xb66) && !ms && (lod == 1 || lod == 3) {
            let lv = match lod_value {
                Some(v) => v,
                None => {
                    if opcode == 0xb66 {
                        context.const_i32(0)
                    } else {
                        context.const_f32(0.0)
                    }
                }
            };
            sources.push(lv);
            flags |= TextureFlags::LOD_LEVEL;
        }

        if ms {
            sources.push(b[ib]);
            ty |= SamplerType::MULTISAMPLE;
        }

        if offset && opcode != 0xb63 {
            if let Some(o0) = off0 {
                for i in 0..coords {
                    let c_pos = context.const_i32((i as i32) * 4);
                    let c4 = context.const_i32(4);
                    let ext = context.bitfield_extract_s32(o0, c_pos, c4);
                    sources.push(ext);
                }
            }
            if is_1d_to_2d {
                sources.push(context.const_i32(0));
            }
            flags |= TextureFlags::OFFSET;
        } else if offset {
            let texels = if ptp { 4 } else { 1 };
            for i in 0..(coords * texels) {
                let packed = if ((i >> 2) & 1) == 0 { off0 } else { off1 };
                if let Some(p) = packed {
                    let c_pos = context.const_i32(((i & 3) as i32) * 8);
                    let c6 = context.const_i32(6);
                    let ext = context.bitfield_extract_s32(p, c_pos, c6);
                    sources.push(ext);
                }
            }
            flags |= if ptp {
                TextureFlags::OFFSETS
            } else {
                TextureFlags::OFFSET
            };
        }

        if opcode == 0xb60 && lod == 2 {
            if let Some(lv) = lod_value {
                sources.push(lv);
            }
            flags |= TextureFlags::LOD_BIAS;
        }

        if opcode == 0xb63 && !depth {
            sources.push(context.const_i32(x.bits(87, 89)));
        }

        if opcode == 0xb66
            && ty == SamplerType::TEXTURE_1D
            && lod == 1
            && !offset
            && context.env_mut().is_some_and(|e| {
                e.gpu_accessor
                    .query_sampler_type(handle, TextureOpMeta::DEFAULT_CBUF_SLOT)
                    == SamplerType::TEXTURE_BUFFER
            })
        {
            ty = SamplerType::TEXTURE_BUFFER;
            sources.pop();
            flags = TextureFlags(flags.0 & !TextureFlags::LOD_LEVEL.0);
        }
    }

    let count = (mask as u32).count_ones() as usize;
    let mut results = Vec::with_capacity(count);
    for _ in 0..count {
        results.push(context.local());
    }

    if opcode == 0xb69 {
        a_tmml(
            context, ty, flags, handle, cbuf_slot, mask, &results, &sources,
        );
    } else {
        let set_and_binding = if bindless {
            SetBindingPair::default()
        } else {
            context.get_texture_or_image_binding(
                Instruction::TEXTURE_SAMPLE,
                ty,
                TextureFormat::Unknown,
                flags,
                cbuf_slot,
                handle,
                1,
                false,
            )
        };
        context.texture_sample(ty, flags, set_and_binding, mask, &results, &sources);
    }

    a_tex_results(context, x, &results, f16);
    Ok(())
}

/// `TMML` (`ATmml`): unsigned 24.8 LOD clamped to `>= 0` (Banana Native fix).
#[allow(clippy::too_many_arguments)]
fn a_tmml(
    context: &mut EmitterContext<'_>,
    ty: SamplerType,
    flags: TextureFlags,
    handle: i32,
    cbuf_slot: i32,
    mask: i32,
    results: &[OperandId],
    sources: &[OperandId],
) {
    let set_and_binding = context.get_texture_or_image_binding(
        Instruction::LOD,
        ty,
        TextureFormat::Unknown,
        flags,
        cbuf_slot,
        handle,
        1,
        false,
    );
    let mut r = 0usize;

    for comp in 0..4 {
        if (mask & (1 << comp)) == 0 {
            continue;
        }
        if comp >= 2 {
            let zero = context.const_i32(0);
            context.copy(results[r], zero);
            r += 1;
            continue;
        }

        let res = context.lod(ty, flags, set_and_binding, comp ^ 1, sources);
        let c0 = context.const_f32(0.0);
        let clamped = context.fp_maximum(res, c0);
        let c256 = context.const_f32(256.0);
        let scaled = context.fp_multiply(clamped, c256);
        let fixed = context.fp32_convert_to_u32(scaled);
        context.copy(results[r], fixed);
        r += 1;
    }
}

/// `TXQ` (`0xb6f` / `0x370` / `0xf6f`, `ATxq`).
pub fn emit_txq(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = curr_ampere_op(context);
    let query = x.bits(62, 64);
    let mask = x.bits(72, 76);
    let in_uniform = x.opcode() == 0xf6f;
    let bindless = x.opcode() == 0x370 || in_uniform;

    let (handle, cbuf_slot) = if bindless {
        (0, TextureOpMeta::DEFAULT_CBUF_SLOT)
    } else {
        a_tex_handle(context, x)?
    };
    let ty = if bindless {
        SamplerType::TEXTURE_2D
    } else {
        context.env_mut().map_or(SamplerType::TEXTURE_2D, |e| {
            e.gpu_accessor
                .query_sampler_type(handle, TextureOpMeta::DEFAULT_CBUF_SLOT)
        })
    };
    let flags = if bindless {
        TextureFlags::BINDLESS
    } else {
        TextureFlags::NONE
    };

    let count = (mask as u32).count_ones() as usize;
    let mut results = Vec::with_capacity(count);
    for _ in 0..count {
        results.push(context.local());
    }

    let copy_gpr = |ctx: &mut EmitterContext<'_>, reg: i32| -> OperandId {
        if reg >= register_consts::REGISTER_ZERO_INDEX {
            ctx.const_i32(0)
        } else {
            let r = ctx.register_parts(reg, RegisterType::Gpr);
            ctx.copy_to_local(r)
        }
    };
    let copy_ur = |ctx: &mut EmitterContext<'_>, ur: i32| -> OperandId {
        if ur == register_consts::UNIFORM_ZERO_INDEX {
            ctx.const_i32(0)
        } else {
            let r = ctx.register_parts(ur, RegisterType::Uniform);
            ctx.copy_to_local(r)
        }
    };

    let sources: Vec<OperandId> = if in_uniform {
        vec![copy_ur(context, x.bits(40, 46)), copy_gpr(context, x.ra())]
    } else if bindless {
        vec![copy_gpr(context, x.ra()), copy_gpr(context, x.ra() + 1)]
    } else {
        vec![copy_gpr(context, x.ra())]
    };

    if query == 0 {
        let set_and_binding = if bindless {
            SetBindingPair::default()
        } else {
            context.get_texture_or_image_binding(
                Instruction::TEXTURE_QUERY_SIZE,
                ty,
                TextureFormat::Unknown,
                TextureFlags::NONE,
                cbuf_slot,
                handle,
                1,
                false,
            )
        };
        let mut r = 0usize;
        for comp in 0..4 {
            if (mask & (1 << comp)) != 0 {
                let val = context.texture_query_size(ty, flags, set_and_binding, comp, &sources);
                context.copy(results[r], val);
                r += 1;
            }
        }
    } else if query == 1 {
        let set_and_binding = if bindless {
            SetBindingPair::default()
        } else {
            context.get_texture_or_image_binding(
                Instruction::TEXTURE_QUERY_SAMPLES,
                ty,
                TextureFormat::Unknown,
                TextureFlags::NONE,
                cbuf_slot,
                handle,
                1,
                false,
            )
        };
        let mut r = 0usize;
        for comp in 0..4 {
            if (mask & (1 << comp)) != 0 {
                let val = if comp == 2 {
                    context.texture_query_samples(ty, flags, set_and_binding, &sources)
                } else {
                    context.const_i32(0)
                };
                context.copy(results[r], val);
                r += 1;
            }
        }
    } else {
        return Err(a_fail(context, &format!("TXQ query {query}")));
    }

    a_tex_results(context, x, &results, false);
    Ok(())
}
