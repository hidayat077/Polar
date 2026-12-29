// SPDX-License-Identifier: MIT
//! Ampere SM86 (NVN2, Switch 2) instruction emitters (non-GPL MIT subset).
//!
//! Organized by Work Unit:
//! - WU-7.5.1: `mod` (`InstEmitAmpere.cs` operands, c[0]/stage-bank mapping, bindless cbufs,
//!   control flow) and `alu` (`InstEmitAmpereAlu.cs`)
//! - WU-7.5.2: `mem` (`InstEmitAmpereMem.cs`)
//! - WU-7.5.3: `tensor` (`InstEmitAmpereTensor.cs`)
//!
//! NVN2 task/mesh stage-memory opcodes (`0x923`/`0x927`, `InstEmitAmpereMesh.cs`) are strictly
//! isolated in the separate `polar-xlate-mesh-gpl` crate (`GPL-3.0-or-later`).

pub mod alu;
pub mod mem;
pub mod tensor;
#[cfg(test)]
mod tests;

use polar_xlate_decoders::{
    ampere_opcodes, ampere_target, is_ampere_jump_call, AmpereEmitter, AmpereOp, AmpereTable,
    EmitterKind, InstOp, AMPERE_INST_SIZE,
};
use polar_xlate_ir::{
    register_consts, Instruction, OperandId, RegisterType, StorageKind, XlateError, XlateResult,
};

use crate::{AmpereMeshDispatch, EmitterContext};

/// Source operand kind for an Ampere SM86 ALU instruction (`AKind` in `InstEmitAmpere.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AKind {
    Reg,
    UReg,
    Imm,
    Cbuf,
    /// `cx[URb][offset]`: `bank` holds `URb`, the uniform register pair containing the 64-bit
    /// bindless constant buffer handle (`a_bindless_constant`).
    BindlessCbuf,
}

/// Decoded Ampere ALU source operand with float/integer modifiers (`ASrc` in `InstEmitAmpere.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ASrc {
    pub kind: AKind,
    /// Register index, 32-bit immediate, or constant buffer byte offset.
    pub value: i32,
    pub bank: i32,
    pub neg: bool,
    pub abs: bool,
}

impl ASrc {
    #[inline]
    pub const fn new(kind: AKind, value: i32, bank: i32, neg: bool, abs: bool) -> Self {
        Self {
            kind,
            value,
            bank,
            neg,
            abs,
        }
    }

    #[inline]
    pub const fn with_mods(self, neg: bool, abs: bool) -> Self {
        Self { neg, abs, ..self }
    }

    #[inline]
    pub const fn is_zero_reg(self) -> bool {
        (matches!(self.kind, AKind::Reg) && self.value == register_consts::REGISTER_ZERO_INDEX)
            || (matches!(self.kind, AKind::UReg)
                && self.value == register_consts::UNIFORM_ZERO_INDEX)
    }
}

/// Dispatch and emit IR for a single decoded Ampere SM86 instruction, routing to
/// `mesh_dispatch` first when provided and `mesh_dispatch.handles_opcode(opcode)` is `true`.
pub fn emit_ampere_with_mesh(
    context: &mut EmitterContext<'_>,
    op: InstOp,
    mesh_dispatch: Option<&dyn AmpereMeshDispatch>,
) -> XlateResult<()> {
    if !op.is_ampere {
        return Err(XlateError::UnsupportedOpcode(format!(
            "Ampere emitter expects Ampere opcode, got {:?} at 0x{:x}",
            op.name, op.address
        )));
    }

    if let Some(dispatcher) = mesh_dispatch {
        let opcode12 = (op.raw_opcode & 0xfff) as u16;
        if dispatcher.handles_opcode(opcode12) {
            context.curr_op = Some(op);
            return dispatcher.emit_stage_memory(context, op);
        }
    }

    emit_ampere(context, op)
}

/// Dispatch and emit IR for a single decoded MIT Ampere SM86 instruction.
///
/// Updates `context.curr_op` to `Some(op)` before dispatching. Returns
/// `Err(XlateError::UnsupportedOpcode)` for unsupported or non-Ampere opcodes.
pub fn emit_ampere(context: &mut EmitterContext<'_>, op: InstOp) -> XlateResult<()> {
    let EmitterKind::Ampere(emitter) = op.emitter else {
        return Err(XlateError::UnsupportedOpcode(format!(
            "Ampere emitter expects Ampere opcode, got {:?} at 0x{:x}",
            op.name, op.address
        )));
    };

    context.curr_op = Some(op);

    match emitter {
        // ---- InstEmitAmpere.cs ----
        AmpereEmitter::Unsupported => emit_unsupported(context),
        AmpereEmitter::ANop | AmpereEmitter::AErrbar => emit_nop(context),
        AmpereEmitter::ABra => emit_bra(context),
        AmpereEmitter::ABrx => emit_brx(context),
        AmpereEmitter::AExit => emit_exit(context),
        AmpereEmitter::AKill => emit_kill(context),
        AmpereEmitter::ARet => emit_ret(context),
        AmpereEmitter::ACall => emit_call(context),

        // ---- InstEmitAmpereAlu.cs (WU-7.5.1) ----
        AmpereEmitter::AFadd => alu::emit_fadd(context),
        AmpereEmitter::AFmul => alu::emit_fmul(context),
        AmpereEmitter::AFfma => alu::emit_ffma(context),
        AmpereEmitter::ADadd => alu::emit_dadd(context),
        AmpereEmitter::ADmul => alu::emit_dmul(context),
        AmpereEmitter::ADfma => alu::emit_dfma(context),
        AmpereEmitter::ADsetp => alu::emit_dsetp(context),
        AmpereEmitter::AFmnmx => alu::emit_fmnmx(context),
        AmpereEmitter::AFset => alu::emit_fset(context),
        AmpereEmitter::AFsetp => alu::emit_fsetp(context),
        AmpereEmitter::AFsel => alu::emit_fsel(context),
        AmpereEmitter::AMufu => alu::emit_mufu(context),
        AmpereEmitter::AF2i => alu::emit_f2i(context),
        AmpereEmitter::AI2f => alu::emit_i2f(context),
        AmpereEmitter::AF2i64 => alu::emit_f2i64(context),
        AmpereEmitter::AI2f64 => alu::emit_i2f64(context),
        AmpereEmitter::AI2fp => alu::emit_i2fp(context),
        AmpereEmitter::AF2ip => alu::emit_f2ip(context),
        AmpereEmitter::AFrnd => alu::emit_frnd(context),
        AmpereEmitter::AF2f => alu::emit_f2f(context),
        AmpereEmitter::AF2fp => alu::emit_f2fp(context),
        AmpereEmitter::AHadd2 => alu::emit_hadd2(context),
        AmpereEmitter::AHmul2 => alu::emit_hmul2(context),
        AmpereEmitter::AHfma2 => alu::emit_hfma2(context),
        AmpereEmitter::AMov => alu::emit_mov(context),
        AmpereEmitter::ASel => alu::emit_sel(context),
        AmpereEmitter::AIsetp => alu::emit_isetp(context),
        AmpereEmitter::AIadd3 => alu::emit_iadd3(context),
        AmpereEmitter::AImad => alu::emit_imad(context),
        AmpereEmitter::AImadWide => alu::emit_imad_wide(context),
        AmpereEmitter::AImadHi => alu::emit_imad_hi(context),
        AmpereEmitter::ALop3 => alu::emit_lop3(context),
        AmpereEmitter::AShf => alu::emit_shf(context),
        AmpereEmitter::ALea => alu::emit_lea(context),
        AmpereEmitter::AImnmx => alu::emit_imnmx(context),
        AmpereEmitter::AIabs => alu::emit_iabs(context),
        AmpereEmitter::AI2i => alu::emit_i2i(context),
        AmpereEmitter::APrmt => alu::emit_prmt(context),
        AmpereEmitter::APopc => alu::emit_popc(context),
        AmpereEmitter::AFlo => alu::emit_flo(context),
        AmpereEmitter::ABrev => alu::emit_brev(context),
        AmpereEmitter::ASgxt => alu::emit_sgxt(context),
        AmpereEmitter::ABmsk => alu::emit_bmsk(context),
        AmpereEmitter::AUMov => alu::emit_umov(context),
        AmpereEmitter::AUp2ur => alu::emit_up2ur(context),
        AmpereEmitter::ACs2r => alu::emit_cs2r(context),
        AmpereEmitter::AS2r => alu::emit_s2r(context),
        AmpereEmitter::APixelCovered => alu::emit_pixel_covered(context),
        AmpereEmitter::AR2ur => alu::emit_r2ur(context),
        AmpereEmitter::AUldc => alu::emit_uldc(context),
        AmpereEmitter::ALdc => alu::emit_ldc(context),
        AmpereEmitter::ALdcBindless => alu::emit_ldc_bindless(context),
        AmpereEmitter::AFswzadd => alu::emit_fswzadd(context),
        AmpereEmitter::AR2p => alu::emit_r2p(context),
        AmpereEmitter::AP2r => alu::emit_p2r(context),
        AmpereEmitter::APlop3 => alu::emit_plop3(context),
        AmpereEmitter::APlop3Sign => alu::emit_plop3_sign(context),
        AmpereEmitter::AGuardCull => alu::emit_guard_cull(context),
        AmpereEmitter::AVote => alu::emit_vote(context),
        AmpereEmitter::AShfl => alu::emit_shfl(context),

        // ---- InstEmitAmpereMem.cs (WU-7.5.2) ----
        AmpereEmitter::AIpa => mem::emit_ipa(context),
        AmpereEmitter::ALdTram => mem::emit_ld_tram(context),
        AmpereEmitter::AAld => mem::emit_ald(context),
        AmpereEmitter::AAst => mem::emit_ast(context),
        AmpereEmitter::AAl2p => mem::emit_al2p(context),
        AmpereEmitter::AOut => mem::emit_a_out(context),
        AmpereEmitter::AIsberd => mem::emit_isberd(context),
        AmpereEmitter::ALepc => mem::emit_lepc(context),
        AmpereEmitter::ALdg => mem::emit_ldg(context),
        AmpereEmitter::AStg => mem::emit_stg(context),
        AmpereEmitter::ARed => mem::emit_red(context),
        AmpereEmitter::AAtomg => mem::emit_atomg(context),
        AmpereEmitter::AAtomgCas => mem::emit_atomg_cas(context),
        AmpereEmitter::AMembar => mem::emit_membar(context),
        AmpereEmitter::AAtomsCas => mem::emit_atoms_cas(context),
        AmpereEmitter::ALdLocalShared => mem::emit_ld_local_shared(context),
        AmpereEmitter::AStLocalShared => mem::emit_st_local_shared(context),
        AmpereEmitter::AAtoms => mem::emit_atoms(context),
        AmpereEmitter::ASurface => mem::emit_surface(context),
        AmpereEmitter::ASured => mem::emit_sured(context),
        AmpereEmitter::ASuatom => mem::emit_suatom(context),
        AmpereEmitter::ASuatomCas => mem::emit_suatom_cas(context),
        AmpereEmitter::ABar => mem::emit_bar(context),
        AmpereEmitter::ATex => mem::emit_tex(context),
        AmpereEmitter::ATxq => mem::emit_txq(context),

        // ---- InstEmitAmpereTensor.cs (WU-7.5.3) ----
        AmpereEmitter::AHmma => tensor::emit_hmma(context),
        AmpereEmitter::AImma => tensor::emit_imma(context),
        AmpereEmitter::ALdsm => tensor::emit_ldsm(context),
        AmpereEmitter::AMovm => tensor::emit_movm(context),
        AmpereEmitter::AMatch => tensor::emit_match(context),
        AmpereEmitter::ARedux => tensor::emit_redux(context),
        AmpereEmitter::AHsetp2 => tensor::emit_hsetp2(context),
        AmpereEmitter::AHset2 => tensor::emit_hset2(context),
        AmpereEmitter::AHmnmx2 => tensor::emit_hmnmx2(context),
    }
}

/// Extract the current [`AmpereOp`] from `context`.
#[inline]
pub fn curr_ampere_op(context: &EmitterContext<'_>) -> AmpereOp {
    AmpereOp::new(context.raw_opcode(), context.raw_opcode_hi())
}

/// Format an `UnsupportedOpcode` error for an unimplemented Ampere instruction (`AUnsupported`).
pub fn emit_unsupported(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = curr_ampere_op(context);
    let addr = context.curr_op.map_or(0, |o| o.address);
    Err(XlateError::UnsupportedOpcode(format!(
        "Ampere instruction {:x} at 0x{:x} ({:016x}{:016x}) is not implemented",
        op.opcode(),
        addr,
        op.hi,
        op.lo
    )))
}

/// Ampere no-op (`ANop`).
#[inline]
pub fn emit_nop(_context: &mut EmitterContext<'_>) -> XlateResult<()> {
    Ok(())
}

/// Format a structured Ampere emission failure (`AFail`).
pub fn a_fail(context: &EmitterContext<'_>, what: &str) -> XlateError {
    let op = curr_ampere_op(context);
    let addr = context.curr_op.map_or(0, |o| o.address);
    XlateError::UnsupportedOpcode(format!(
        "Ampere {:03x} at 0x{:x}: {what} ({:016x}{:016x})",
        op.opcode(),
        addr,
        op.hi,
        op.lo
    ))
}

/// Return whether the current Ampere instruction operates on the uniform datapath (`AUniform`).
#[inline]
pub fn a_uniform(context: &EmitterContext<'_>) -> bool {
    AmpereTable::has_uniform_guard(curr_ampere_op(context).opcode())
}

// ============================================================================
// Operand decoding & NVN2 constant-buffer / bindless-handle mapping
// ============================================================================

/// Read GPR `r`, returning `Const(0)` when `r >= REGISTER_ZERO_INDEX` (`AGpr`).
#[inline]
pub fn a_gpr(context: &mut EmitterContext<'_>, r: i32) -> OperandId {
    if r >= register_consts::REGISTER_ZERO_INDEX {
        context.const_i32(0)
    } else {
        context.register_parts(r, RegisterType::Gpr)
    }
}

/// Decode the three ALU source operands `(A, B, C)` according to the instruction's operand form
/// (`AAluSrcs` in `InstEmitAmpere.cs`).
pub fn a_alu_srcs(
    context: &EmitterContext<'_>,
    x: AmpereOp,
    uniform: bool,
    neg: bool,
    abs: bool,
) -> XlateResult<(ASrc, ASrc, ASrc)> {
    let rk = if uniform { AKind::UReg } else { AKind::Reg };
    let rbits = if uniform { 6 } else { 8 };

    let reg = |lo: u32, neg_bit: u32, abs_bit: u32| -> ASrc {
        ASrc::new(
            rk,
            x.bits(lo, lo + rbits),
            0,
            neg && x.bit(neg_bit),
            abs && x.bit(abs_bit),
        )
    };

    let a = reg(24, 72, 73);
    let c64 = reg(64, 75, 74);

    let slot1 = |kind: AKind| -> XlateResult<ASrc> {
        match kind {
            AKind::Reg => Ok(reg(32, 63, 62)),
            AKind::Imm => Ok(ASrc::new(AKind::Imm, x.imm32() as i32, 0, false, false)),
            AKind::Cbuf => a_cbuf_operand(context, x, neg && x.bit(63), abs && x.bit(62)),
            AKind::UReg | AKind::BindlessCbuf => Ok(ASrc::new(
                AKind::UReg,
                x.bits(32, 38),
                0,
                neg && x.bit(63),
                abs && x.bit(62),
            )),
        }
    };

    let form = x.form();

    if uniform {
        return match form {
            1 => Ok((a, slot1(AKind::Reg)?, c64)),
            2 => Ok((a, c64, slot1(AKind::Imm)?)),
            4 => Ok((a, slot1(AKind::Imm)?, c64)),
            _ => Err(a_fail(context, &format!("uniform ALU form {form}"))),
        };
    }

    match form {
        1 => Ok((a, slot1(AKind::Reg)?, c64)),
        2 => Ok((a, c64, slot1(AKind::Imm)?)),
        3 => Ok((a, c64, slot1(AKind::Cbuf)?)),
        4 => Ok((a, slot1(AKind::Imm)?, c64)),
        5 => Ok((a, slot1(AKind::Cbuf)?, c64)),
        6 => Ok((a, slot1(AKind::UReg)?, c64)),
        7 => Ok((a, c64, slot1(AKind::UReg)?)),
        _ => Err(a_fail(context, &format!("ALU form {form}"))),
    }
}

/// Decode the two sources of a binary ALU op: `B` in forms 1/4/5/6, `C` in forms 2/3/7 (`ASecond`).
pub fn a_second(
    context: &EmitterContext<'_>,
    x: AmpereOp,
    uniform: bool,
    neg: bool,
    abs: bool,
) -> XlateResult<(ASrc, ASrc)> {
    let (a, b, c) = a_alu_srcs(context, x, uniform, neg, abs)?;
    let second = if matches!(x.form(), 1 | 4 | 5 | 6) {
        b
    } else {
        c
    };
    Ok((a, second))
}

/// Decode the single source of a unary ALU op (`AOne`, reads slot `B`).
pub fn a_one(
    context: &EmitterContext<'_>,
    x: AmpereOp,
    uniform: bool,
    neg: bool,
    abs: bool,
) -> XlateResult<ASrc> {
    Ok(a_alu_srcs(context, x, uniform, neg, abs)?.1)
}

/// Decode a constant buffer or bindless constant buffer (`cx[URb][offset]`) operand (`ACbufOperand`).
pub fn a_cbuf_operand(
    context: &EmitterContext<'_>,
    x: AmpereOp,
    neg: bool,
    abs: bool,
) -> XlateResult<ASrc> {
    if x.bit(91) {
        return Ok(ASrc::new(
            AKind::BindlessCbuf,
            x.bits(38, 54),
            x.bits(32, 38),
            neg,
            abs,
        ));
    }

    let (bank, offset) = a_map_c0(context, x.bits(54, 59), x.bits(38, 54))?;
    Ok(ASrc::new(AKind::Cbuf, offset, bank, neg, abs))
}

/// Map NVN2 compute `c[0]` driver constants and NVN2 graphics stage push banks (`c[25+stage]`)
/// onto the host's NVN ABI slots (`AMapC0` in `InstEmitAmpere.cs`).
pub fn a_map_c0(context: &EmitterContext<'_>, bank: i32, offset: i32) -> XlateResult<(i32, i32)> {
    if bank > 24 {
        if !(0..0x100).contains(&offset) {
            return Err(a_fail(
                context,
                &format!("stage buffer bank c[{bank}] read at 0x{offset:x}, past its push block"),
            ));
        }

        return Ok((24, a_stage_block(context, bank)? * 0x100 + offset));
    }

    let layout = if bank == 0 {
        context
            .env()
            .and_then(|env| env.gpu_accessor.query_ampere_compute_c0_layout())
    } else {
        None
    };

    let Some(layout) = layout.filter(|l| l.len() >= 5) else {
        return Ok((bank, offset));
    };

    let ubos = layout[0];
    let ssbos = layout[1];
    let textures = layout[2];
    let size = layout[3];
    let push = (layout[4] + 0xf) & !0xf;
    let pushed = if layout.len() > 7 {
        (layout[7] + 0xf) & !0xf
    } else {
        0
    };

    let pb = 0x10 + push;
    let ub = pb + pushed;
    let sb = ub + 0x10 * ubos;
    let hb = sb + 0x10 * ssbos;
    let sep_textures = hb + 8 * textures;
    let sep_samplers = sep_textures + 8 * layout.get(5).copied().unwrap_or(0);
    let ib = sep_samplers + 8 * layout.get(6).copied().unwrap_or(0);

    if offset >= 0x10 && offset < pb {
        return Ok((24, offset - 0x10));
    }

    if offset >= ub && offset < sb {
        if offset - ub >= 0x100 {
            return Err(a_fail(
                context,
                &format!(
                    "compute uniform slot {}, past the host's 16",
                    (offset - ub) >> 4
                ),
            ));
        }
        return Ok((0, 0x210 + (offset - ub)));
    }

    if offset >= pb && offset < ub {
        return Ok((24, 0x100 + (offset - pb)));
    }

    if offset >= sb && offset < hb {
        return Ok((0, 0x310 + (offset - sb)));
    }

    if offset >= hb && offset < sep_textures {
        return Ok((2, 0x20 + (offset - hb)));
    }

    if offset >= sep_textures && offset < sep_samplers {
        return Ok((2, 0x168 + (offset - sep_textures)));
    }

    if offset >= sep_samplers && offset < ib {
        return Ok((2, 0x568 + (offset - sep_samplers)));
    }

    if offset >= ib && offset < size {
        return Ok((2, 0x120 + (offset - ib)));
    }

    Ok((bank, offset))
}

/// Validate and map an NVN2 graphics stage buffer bank (`c[25 + stage]`) to its push block index
/// in `c[24]` (`AStageBlock`).
pub fn a_stage_block(context: &EmitterContext<'_>, bank: i32) -> XlateResult<i32> {
    let expected = context
        .env()
        .map_or(-1, |env| env.gpu_accessor.query_ampere_stage_bank());
    if bank != expected {
        return Err(a_fail(
            context,
            &format!("constant bank c[{bank}], which is not this stage's buffer bank"),
        ));
    }

    Ok(bank - 24)
}

/// Map an indexed constant read's bank and immediate offset (`AIndexedBank`).
pub fn a_indexed_bank(
    context: &EmitterContext<'_>,
    bank: i32,
    offset: i32,
) -> XlateResult<(i32, i32)> {
    if bank > 24 {
        Ok((24, a_stage_block(context, bank)? * 0x100 + offset))
    } else {
        Ok((bank, offset))
    }
}

/// Emit the raw 32-bit IR value of `s` without applying modifiers (`AGet`).
pub fn a_get(context: &mut EmitterContext<'_>, s: ASrc) -> XlateResult<OperandId> {
    match s.kind {
        AKind::Reg => Ok(context.register_parts(s.value, RegisterType::Gpr)),
        AKind::UReg => Ok(context.register_parts(s.value, RegisterType::Uniform)),
        AKind::Imm => Ok(context.const_i32(s.value)),
        AKind::BindlessCbuf => {
            let zero = context.const_i32(0);
            Ok(a_bindless_constant(context, s.bank, zero, s.value))
        }
        AKind::Cbuf => {
            if (s.value & 3) != 0 {
                return Err(a_fail(context, "unaligned constant buffer operand"));
            }
            Ok(context.cbuf(s.bank, s.value >> 2))
        }
    }
}

/// Emit the upper 32-bit word of a 64-bit operand pair (`AGetHigh`).
pub fn a_get_high(context: &mut EmitterContext<'_>, s: ASrc) -> OperandId {
    match s.kind {
        AKind::Reg => {
            if s.value == register_consts::REGISTER_ZERO_INDEX {
                context.const_i32(0)
            } else {
                context.register_parts(s.value + 1, RegisterType::Gpr)
            }
        }
        AKind::UReg => {
            if s.value == register_consts::UNIFORM_ZERO_INDEX {
                context.const_i32(0)
            } else {
                context.register_parts(s.value + 1, RegisterType::Uniform)
            }
        }
        AKind::Imm => context.const_i32(if s.value < 0 { -1 } else { 0 }),
        AKind::BindlessCbuf => {
            let zero = context.const_i32(0);
            a_bindless_constant(context, s.bank, zero, s.value.wrapping_add(4))
        }
        AKind::Cbuf => context.cbuf(s.bank, (s.value >> 2) + 1),
    }
}

/// Emit a bindless constant buffer load `cx[URb][index + offset]` through `GlobalMemory`
/// (`ABindlessConstant`).
///
/// The 64-bit handle in `{URb + 1, URb}` stores `(address >> 4)` in bits `0..45` and
/// `(size >> 4)` in bits `45..64`, yielding a 49-bit byte address `(handle & (2^45 - 1)) << 4`.
pub fn a_bindless_constant(
    context: &mut EmitterContext<'_>,
    ur: i32,
    index: OperandId,
    offset: i32,
) -> OperandId {
    if ur == register_consts::UNIFORM_ZERO_INDEX {
        return context.const_i32(0);
    }

    let lo = context.register_parts(ur, RegisterType::Uniform);
    let hi = context.register_parts(ur + 1, RegisterType::Uniform);

    let c4_a = context.const_i32(4);
    let base_lo = context.shift_left(lo, c4_a);
    let c4_b = context.const_i32(4);
    let hi_shl = context.shift_left(hi, c4_b);
    let c28 = context.const_i32(28);
    let lo_shr = context.shift_right_u32(lo, c28);
    let base_hi_raw = context.bitwise_or(hi_shl, lo_shr);
    let c_mask = context.const_i32(0x1ffff);
    let base_hi = context.bitwise_and(base_hi_raw, c_mask);

    let c_off = context.const_i32(offset);
    let add = context.iadd(index, c_off);
    let sum = context.iadd(base_lo, add);
    let lt = context.icompare_less_unsigned(sum, base_lo);
    let c1 = context.const_i32(1);
    let c0 = context.const_i32(0);
    let carry = context.conditional_select(lt, c1, c0);
    let addr_hi = context.iadd(base_hi, carry);

    context.load_raw(StorageKind::GlobalMemory, sum, addr_hi)
}

/// Emit a floating-point source operand with `abs` / `neg` applied (`AFloat`).
pub fn a_float(
    context: &mut EmitterContext<'_>,
    s: ASrc,
    fp_type: Instruction,
) -> XlateResult<OperandId> {
    let val = a_get(context, s)?;
    Ok(context.fp_abs_neg_t(val, s.abs, s.neg, fp_type))
}

/// Emit an FP64 source operand (`ADouble`).
///
/// A 32-bit immediate supplies the high word with the low word zero (matching Maxwell);
/// registers, uniform registers, and constant buffers supply `{hi, lo}` low word first.
pub fn a_double(context: &mut EmitterContext<'_>, s: ASrc) -> XlateResult<OperandId> {
    let raw = if matches!(s.kind, AKind::Imm) {
        let lo = context.const_i32(0);
        let hi = context.const_i32(s.value);
        context.pack_double_2x32(lo, hi)
    } else {
        let lo = a_get(context, s)?;
        let hi = a_get_high(context, s);
        context.pack_double_2x32(lo, hi)
    };
    Ok(context.fp_abs_neg_t(raw, s.abs, s.neg, Instruction::FP64))
}

/// Emit an integer source operand with optional negation (`AInt`).
pub fn a_int(context: &mut EmitterContext<'_>, s: ASrc) -> XlateResult<OperandId> {
    if s.abs {
        return Err(a_fail(context, "integer absolute value modifier"));
    }
    let v = a_get(context, s)?;
    Ok(if s.neg { context.inegate(v) } else { v })
}

#[inline]
pub fn a_dest_reg(context: &mut EmitterContext<'_>, rd: i32, uniform: bool) -> OperandId {
    context.register_parts(
        rd,
        if uniform {
            RegisterType::Uniform
        } else {
            RegisterType::Gpr
        },
    )
}

/// Extract destination register index: bits `16..24` for vector, `16..22` for uniform (`ARd`).
#[inline]
pub const fn a_rd(x: AmpereOp, uniform: bool) -> i32 {
    if uniform {
        x.bits(16, 22)
    } else {
        x.rd()
    }
}

/// Copy `value` into the instruction's destination register (`ASet`).
#[inline]
pub fn a_set(context: &mut EmitterContext<'_>, x: AmpereOp, value: OperandId, uniform: bool) {
    let dest = a_dest_reg(context, a_rd(x, uniform), uniform);
    context.copy(dest, value);
}

#[inline]
pub fn a_pred_reg(context: &mut EmitterContext<'_>, index: i32, uniform: bool) -> OperandId {
    context.register_parts(
        index,
        if uniform {
            RegisterType::UniformPredicate
        } else {
            RegisterType::Predicate
        },
    )
}

/// Read a predicate source (3 bits at `lo`, invert bit at `not_bit`, `APred`).
#[inline]
pub fn a_pred(
    context: &mut EmitterContext<'_>,
    x: AmpereOp,
    lo: u32,
    not_bit: u32,
    uniform: bool,
) -> OperandId {
    let p = a_pred_reg(context, x.bits(lo, lo + 3), uniform);
    if x.bit(not_bit) {
        context.bitwise_not(p)
    } else {
        p
    }
}

/// Write a predicate destination, ignoring `PT` (`ASetPred`).
#[inline]
pub fn a_set_pred(context: &mut EmitterContext<'_>, index: i32, value: OperandId, uniform: bool) {
    if index != register_consts::PREDICATE_TRUE_INDEX {
        let dst = a_pred_reg(context, index, uniform);
        context.copy(dst, value);
    }
}

/// Write both `Pd0` (`81..84`) and `Pd1` (`84..87`) predicate results (`ASetPredPair`).
#[inline]
pub fn a_set_pred_pair(
    context: &mut EmitterContext<'_>,
    x: AmpereOp,
    r0: OperandId,
    r1: OperandId,
    uniform: bool,
) {
    a_set_pred(context, x.bits(81, 84), r0, uniform);
    a_set_pred(context, x.bits(84, 87), r1, uniform);
}

// ============================================================================
// Control flow (InstEmitAmpere.cs)
// ============================================================================

/// `BRA [.U] target` (`ABra`): taken when both guard (`12..15`) and condition predicate
/// (`87..90`, uniform when bit `91` is set) hold.
pub fn emit_bra(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let Some(curr_op) = context.curr_op else {
        return Ok(());
    };
    let op = AmpereOp::from_inst_op(curr_op);
    let target = ampere_target(curr_op);

    if target == curr_op.address.wrapping_add(AMPERE_INST_SIZE) {
        return Ok(());
    }

    let label = context.get_label(target);
    let cond = a_guard_and_condition(context, op, op.bit(91));

    match cond {
        None => {
            context.branch(label);
        }
        Some(c) => {
            context.branch_if_true(label, c);
        }
    }
    Ok(())
}

/// Combine guard (`12..15`) and condition predicate (`87..90`), returning `None` when always true
/// (`AGuardAndCondition`).
pub fn a_guard_and_condition(
    context: &mut EmitterContext<'_>,
    op: AmpereOp,
    uniform_condition: bool,
) -> Option<OperandId> {
    let mut result: Option<OperandId> = None;

    if op.pred() != register_consts::PREDICATE_TRUE_INDEX || op.pred_inv() {
        let g = a_pred_reg(
            context,
            op.pred(),
            AmpereTable::has_uniform_guard(op.opcode()),
        );
        result = Some(if op.pred_inv() {
            context.bitwise_not(g)
        } else {
            g
        });
    }

    if op.bits(87, 90) != register_consts::PREDICATE_TRUE_INDEX || op.bit(90) {
        let c = a_pred(context, op, 87, 90, uniform_condition);
        result = Some(match result {
            None => c,
            Some(prev) => context.bitwise_and(prev, c),
        });
    }

    result
}

/// `BRX Ra, imm` / `BRXU URa, imm` (`ABrx`): indirect jump through `c[1]` jump-table targets
/// discovered by `decode_ampere`.
pub fn emit_brx(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let Some(curr_op) = context.curr_op else {
        return Ok(());
    };
    let op = AmpereOp::from_inst_op(curr_op);

    let (curr_block_addr, fall_through_id, mut targets) = {
        let Some(func) = context.curr_function() else {
            return Err(a_fail(context, "BRX without current function"));
        };
        let Some(curr_block) = context.curr_block() else {
            return Err(a_fail(context, "BRX without current block"));
        };
        let start_index = usize::from(curr_block.has_next());
        if curr_block.successors.len() <= start_index {
            return Err(a_fail(
                context,
                "BRX with no target found in the c1 jump table",
            ));
        }

        let fall_through_id = if start_index != 0 {
            Some(curr_block.successors[0])
        } else {
            None
        };
        let targets: Vec<(u64, polar_xlate_decoders::DecodedBlockId, usize)> = curr_block
            .successors[start_index..]
            .iter()
            .map(|&succ_id| {
                let b = func.block(succ_id);
                (b.address, succ_id, b.predecessors.len())
            })
            .collect();
        (curr_block.address, fall_through_id, targets)
    };

    let next = (curr_op.address as i64)
        .wrapping_add(AMPERE_INST_SIZE as i64)
        .wrapping_add(op.branch_offset());
    let ra_ty = if op.opcode() == ampere_opcodes::BRXU {
        RegisterType::Uniform
    } else {
        RegisterType::Gpr
    };
    let ra = context.register_parts(op.ra(), ra_ty);
    let c_next = context.const_i32(next as i32);
    let address = context.iadd(ra, c_next);

    targets.sort_by_key(|&(addr, _, _)| addr);
    targets.dedup_by_key(|t| t.0);

    let mut chain = true;
    for &(addr, id, pred_count) in targets.iter().take(targets.len().saturating_sub(1)) {
        if pred_count != 1 || addr <= curr_block_addr || Some(id) == fall_through_id {
            chain = false;
            break;
        }
    }

    if chain {
        for pair in targets.windows(2) {
            context.set_brx_target(pair[0].0, address, pair[0].0 as i32, pair[1].0);
        }
        let first_label = context.get_label(targets[0].0);
        context.branch(first_label);
        return Ok(());
    }

    for (idx, &(addr, _, _)) in targets.iter().enumerate().rev() {
        let label = context.get_label(addr);
        if idx == 0 {
            context.branch(label);
        } else {
            let c_addr = context.const_i32(addr as i32);
            let is_target = context.icompare_equal(address, c_addr);
            context.branch_if_true(label, is_target);
        }
    }

    Ok(())
}

/// `EXIT` (`AExit`).
pub fn emit_exit(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = curr_ampere_op(context);

    if context.is_non_main {
        return Err(a_fail(context, "EXIT inside a called function"));
    }

    let lbl_skip = if op.bits(87, 90) != register_consts::PREDICATE_TRUE_INDEX || op.bit(90) {
        let lbl = context.label();
        let pred = a_pred(context, op, 87, 90, false);
        context.branch_if_false(lbl, pred);
        Some(lbl)
    } else {
        None
    };

    if context.prepare_for_return() {
        context.return_void();
    }

    if let Some(lbl) = lbl_skip {
        context.mark_label(lbl);
    }

    Ok(())
}

/// `KILL` (`AKill`).
pub fn emit_kill(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = curr_ampere_op(context);

    if op.bits(87, 90) != register_consts::PREDICATE_TRUE_INDEX || op.bit(90) {
        let lbl_skip = context.label();
        let pred = a_pred(context, op, 87, 90, false);
        context.branch_if_false(lbl_skip, pred);
        context.discard();
        context.mark_label(lbl_skip);
    } else {
        context.discard();
    }

    Ok(())
}

/// `CALL.REL.NOINC` (`ACall`).
pub fn emit_call(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let Some(curr_op) = context.curr_op else {
        return Ok(());
    };
    let target = ampere_target(curr_op);

    let call_target = context.program().map(|prog| {
        if is_ampere_jump_call(prog, curr_op) {
            None
        } else {
            prog.get_function_by_address(target).map(|f| f.id)
        }
    });

    match call_target {
        Some(Some(func_id)) => {
            context.call(func_id, false, &[]);
            Ok(())
        }
        Some(None) => {
            let lbl = context.get_label(target);
            context.branch(lbl);
            Ok(())
        }
        None => Err(a_fail(context, "CALL without decoded program")),
    }
}

/// `RET.REL.NODEC` (`ARet`).
pub fn emit_ret(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    if !context.is_non_main {
        return Err(a_fail(context, "RET in the main function"));
    }

    context.return_void();
    Ok(())
}
