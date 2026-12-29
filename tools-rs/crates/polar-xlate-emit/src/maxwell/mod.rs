// SPDX-License-Identifier: MIT
//! Maxwell (SM50/SM53) instruction emitters.
//!
//! Organized by Work Unit:
//! - WU-7.4.1: `core`, `move_pred`, `bitwise`
//! - WU-7.4.2a: `float_ops`
//! - WU-7.4.2b..7.4.5: integer, conversion/video, flow/warp/barrier/attr, memory/surface, texture

pub mod bitwise;
pub mod core;
pub mod float_ops;
pub mod move_pred;
#[cfg(test)]
mod tests;

use polar_xlate_decoders::{EmitterKind, InstOp, MaxwellEmitter};
use polar_xlate_ir::{XlateError, XlateResult};

use crate::EmitterContext;

/// Dispatch and emit IR for a single decoded Maxwell instruction.
///
/// Updates `context.curr_op` to `Some(op)` before dispatching. Returns
/// `Err(XlateError::UnsupportedOpcode)` for Maxwell emitters scheduled for later WUs
/// (WU-7.4.2a..7.4.5) or non-Maxwell instructions.
pub fn emit_maxwell(context: &mut EmitterContext<'_>, op: InstOp) -> XlateResult<()> {
    let EmitterKind::Maxwell(emitter) = op.emitter else {
        return Err(XlateError::UnsupportedOpcode(format!(
            "Maxwell emitter expects Maxwell opcode, got {:?} at 0x{:x}",
            op.name, op.address
        )));
    };

    context.curr_op = Some(op);

    match emitter {
        // ---- InstEmitNop.cs ----
        MaxwellEmitter::Nop => core::emit_nop(context),

        // ---- InstEmit.cs unimplemented stubs ----
        MaxwellEmitter::AtomCas => core::emit_unimplemented_stub(context, "AtomCas"),
        MaxwellEmitter::AtomsCas => core::emit_unimplemented_stub(context, "AtomsCas"),
        MaxwellEmitter::B2r => core::emit_unimplemented_stub(context, "B2r"),
        MaxwellEmitter::Bpt => core::emit_unimplemented_stub(context, "Bpt"),
        MaxwellEmitter::Cctl => core::emit_unimplemented_stub(context, "Cctl"),
        MaxwellEmitter::Cctll => core::emit_unimplemented_stub(context, "Cctll"),
        MaxwellEmitter::Cctlt => core::emit_unimplemented_stub(context, "Cctlt"),
        MaxwellEmitter::Cs2r => core::emit_unimplemented_stub(context, "Cs2r"),
        MaxwellEmitter::FchkR => core::emit_unimplemented_stub(context, "FchkR"),
        MaxwellEmitter::FchkI => core::emit_unimplemented_stub(context, "FchkI"),
        MaxwellEmitter::FchkC => core::emit_unimplemented_stub(context, "FchkC"),
        MaxwellEmitter::Getcrsptr => core::emit_unimplemented_stub(context, "Getcrsptr"),
        MaxwellEmitter::Getlmembase => core::emit_unimplemented_stub(context, "Getlmembase"),
        MaxwellEmitter::Ide => core::emit_unimplemented_stub(context, "Ide"),
        MaxwellEmitter::IdpR => core::emit_unimplemented_stub(context, "IdpR"),
        MaxwellEmitter::IdpC => core::emit_unimplemented_stub(context, "IdpC"),
        MaxwellEmitter::ImadspR => core::emit_unimplemented_stub(context, "ImadspR"),
        MaxwellEmitter::ImadspI => core::emit_unimplemented_stub(context, "ImadspI"),
        MaxwellEmitter::ImadspC => core::emit_unimplemented_stub(context, "ImadspC"),
        MaxwellEmitter::ImadspRc => core::emit_unimplemented_stub(context, "ImadspRc"),
        MaxwellEmitter::Jcal => core::emit_unimplemented_stub(context, "Jcal"),
        MaxwellEmitter::Jmp => core::emit_unimplemented_stub(context, "Jmp"),
        MaxwellEmitter::Jmx => core::emit_unimplemented_stub(context, "Jmx"),
        MaxwellEmitter::Ld => core::emit_unimplemented_stub(context, "Ld"),
        MaxwellEmitter::Lepc => core::emit_unimplemented_stub(context, "Lepc"),
        MaxwellEmitter::Longjmp => core::emit_unimplemented_stub(context, "Longjmp"),
        MaxwellEmitter::Pexit => core::emit_unimplemented_stub(context, "Pexit"),
        MaxwellEmitter::Plongjmp => core::emit_unimplemented_stub(context, "Plongjmp"),
        MaxwellEmitter::Pret => core::emit_unimplemented_stub(context, "Pret"),
        MaxwellEmitter::R2b => core::emit_unimplemented_stub(context, "R2b"),
        MaxwellEmitter::Ram => core::emit_unimplemented_stub(context, "Ram"),
        MaxwellEmitter::Rtt => core::emit_unimplemented_stub(context, "Rtt"),
        MaxwellEmitter::Sam => core::emit_unimplemented_stub(context, "Sam"),
        MaxwellEmitter::Setcrsptr => core::emit_unimplemented_stub(context, "Setcrsptr"),
        MaxwellEmitter::Setlmembase => core::emit_unimplemented_stub(context, "Setlmembase"),
        MaxwellEmitter::St => core::emit_unimplemented_stub(context, "St"),
        MaxwellEmitter::Stp => core::emit_unimplemented_stub(context, "Stp"),
        MaxwellEmitter::Txa => core::emit_unimplemented_stub(context, "Txa"),
        MaxwellEmitter::Vabsdiff => core::emit_unimplemented_stub(context, "Vabsdiff"),
        MaxwellEmitter::Vabsdiff4 => core::emit_unimplemented_stub(context, "Vabsdiff4"),
        MaxwellEmitter::Vadd => core::emit_unimplemented_stub(context, "Vadd"),
        MaxwellEmitter::Votevtg => core::emit_votevtg(context),
        MaxwellEmitter::Vset => core::emit_unimplemented_stub(context, "Vset"),
        MaxwellEmitter::Vshl => core::emit_unimplemented_stub(context, "Vshl"),
        MaxwellEmitter::Vshr => core::emit_unimplemented_stub(context, "Vshr"),

        // ---- InstEmitConditionCode.cs ----
        MaxwellEmitter::Cset => core::emit_cset(context),
        MaxwellEmitter::Csetp => core::emit_csetp(context),

        // ---- InstEmitMove.cs ----
        MaxwellEmitter::MovR => move_pred::emit_mov_r(context),
        MaxwellEmitter::MovI => move_pred::emit_mov_i(context),
        MaxwellEmitter::MovC => move_pred::emit_mov_c(context),
        MaxwellEmitter::Mov32i => move_pred::emit_mov32i(context),
        MaxwellEmitter::R2pR => move_pred::emit_r2p_r(context),
        MaxwellEmitter::R2pI => move_pred::emit_r2p_i(context),
        MaxwellEmitter::R2pC => move_pred::emit_r2p_c(context),
        MaxwellEmitter::Pixld => move_pred::emit_pixld(context),
        MaxwellEmitter::S2r => move_pred::emit_s2r(context),
        MaxwellEmitter::SelR => move_pred::emit_sel_r(context),
        MaxwellEmitter::SelI => move_pred::emit_sel_i(context),
        MaxwellEmitter::SelC => move_pred::emit_sel_c(context),

        // ---- InstEmitPredicate.cs ----
        MaxwellEmitter::Pset => move_pred::emit_pset(context),
        MaxwellEmitter::Psetp => move_pred::emit_psetp(context),
        MaxwellEmitter::P2rC => move_pred::emit_p2r_c(context),
        MaxwellEmitter::P2rI => move_pred::emit_p2r_i(context),
        MaxwellEmitter::P2rR => move_pred::emit_p2r_r(context),

        // ---- InstEmitIntegerLogical.cs ----
        MaxwellEmitter::LopR => bitwise::emit_lop_r(context),
        MaxwellEmitter::LopI => bitwise::emit_lop_i(context),
        MaxwellEmitter::LopC => bitwise::emit_lop_c(context),
        MaxwellEmitter::Lop32i => bitwise::emit_lop32i(context),
        MaxwellEmitter::Lop3R => bitwise::emit_lop3_r(context),
        MaxwellEmitter::Lop3I => bitwise::emit_lop3_i(context),
        MaxwellEmitter::Lop3C => bitwise::emit_lop3_c(context),

        // ---- InstEmitShift.cs ----
        MaxwellEmitter::ShfLR => bitwise::emit_shf_l_r(context),
        MaxwellEmitter::ShfRR => bitwise::emit_shf_r_r(context),
        MaxwellEmitter::ShfLI => bitwise::emit_shf_l_i(context),
        MaxwellEmitter::ShfRI => bitwise::emit_shf_r_i(context),
        MaxwellEmitter::ShlR => bitwise::emit_shl_r(context),
        MaxwellEmitter::ShlI => bitwise::emit_shl_i(context),
        MaxwellEmitter::ShlC => bitwise::emit_shl_c(context),
        MaxwellEmitter::ShrR => bitwise::emit_shr_r(context),
        MaxwellEmitter::ShrI => bitwise::emit_shr_i(context),
        MaxwellEmitter::ShrC => bitwise::emit_shr_c(context),

        // ---- InstEmitBitfield.cs ----
        MaxwellEmitter::BfeR => bitwise::emit_bfe_r(context),
        MaxwellEmitter::BfeI => bitwise::emit_bfe_i(context),
        MaxwellEmitter::BfeC => bitwise::emit_bfe_c(context),
        MaxwellEmitter::BfiR => bitwise::emit_bfi_r(context),
        MaxwellEmitter::BfiI => bitwise::emit_bfi_i(context),
        MaxwellEmitter::BfiC => bitwise::emit_bfi_c(context),
        MaxwellEmitter::BfiRc => bitwise::emit_bfi_rc(context),
        MaxwellEmitter::FloR => bitwise::emit_flo_r(context),
        MaxwellEmitter::FloI => bitwise::emit_flo_i(context),
        MaxwellEmitter::FloC => bitwise::emit_flo_c(context),
        MaxwellEmitter::PopcR => bitwise::emit_popc_r(context),
        MaxwellEmitter::PopcI => bitwise::emit_popc_i(context),
        MaxwellEmitter::PopcC => bitwise::emit_popc_c(context),

        // ---- InstEmitPermute.cs ----
        MaxwellEmitter::PrmtR => bitwise::emit_prmt_r(context),
        MaxwellEmitter::PrmtI => bitwise::emit_prmt_i(context),
        MaxwellEmitter::PrmtC => bitwise::emit_prmt_c(context),
        MaxwellEmitter::PrmtRc => bitwise::emit_prmt_rc(context),

        // ---- InstEmitFloatArithmetic.cs ----
        MaxwellEmitter::DaddR => float_ops::emit_dadd_r(context),
        MaxwellEmitter::DaddI => float_ops::emit_dadd_i(context),
        MaxwellEmitter::DaddC => float_ops::emit_dadd_c(context),
        MaxwellEmitter::DfmaR => float_ops::emit_dfma_r(context),
        MaxwellEmitter::DfmaI => float_ops::emit_dfma_i(context),
        MaxwellEmitter::DfmaC => float_ops::emit_dfma_c(context),
        MaxwellEmitter::DfmaRc => float_ops::emit_dfma_rc(context),
        MaxwellEmitter::DmulR => float_ops::emit_dmul_r(context),
        MaxwellEmitter::DmulI => float_ops::emit_dmul_i(context),
        MaxwellEmitter::DmulC => float_ops::emit_dmul_c(context),
        MaxwellEmitter::FaddR => float_ops::emit_fadd_r(context),
        MaxwellEmitter::FaddI => float_ops::emit_fadd_i(context),
        MaxwellEmitter::FaddC => float_ops::emit_fadd_c(context),
        MaxwellEmitter::Fadd32i => float_ops::emit_fadd32i(context),
        MaxwellEmitter::FfmaR => float_ops::emit_ffma_r(context),
        MaxwellEmitter::FfmaI => float_ops::emit_ffma_i(context),
        MaxwellEmitter::FfmaC => float_ops::emit_ffma_c(context),
        MaxwellEmitter::FfmaRc => float_ops::emit_ffma_rc(context),
        MaxwellEmitter::Ffma32i => float_ops::emit_ffma32i(context),
        MaxwellEmitter::FmulR => float_ops::emit_fmul_r(context),
        MaxwellEmitter::FmulI => float_ops::emit_fmul_i(context),
        MaxwellEmitter::FmulC => float_ops::emit_fmul_c(context),
        MaxwellEmitter::Fmul32i => float_ops::emit_fmul32i(context),
        MaxwellEmitter::Hadd2R => float_ops::emit_hadd2_r(context),
        MaxwellEmitter::Hadd2I => float_ops::emit_hadd2_i(context),
        MaxwellEmitter::Hadd2C => float_ops::emit_hadd2_c(context),
        MaxwellEmitter::Hadd232i => float_ops::emit_hadd2_32i(context),
        MaxwellEmitter::Hfma2R => float_ops::emit_hfma2_r(context),
        MaxwellEmitter::Hfma2I => float_ops::emit_hfma2_i(context),
        MaxwellEmitter::Hfma2C => float_ops::emit_hfma2_c(context),
        MaxwellEmitter::Hfma2Rc => float_ops::emit_hfma2_rc(context),
        MaxwellEmitter::Hfma232i => float_ops::emit_hfma2_32i(context),
        MaxwellEmitter::Hmul2R => float_ops::emit_hmul2_r(context),
        MaxwellEmitter::Hmul2I => float_ops::emit_hmul2_i(context),
        MaxwellEmitter::Hmul2C => float_ops::emit_hmul2_c(context),
        MaxwellEmitter::Hmul232i => float_ops::emit_hmul2_32i(context),

        // ---- InstEmitFloatComparison.cs ----
        MaxwellEmitter::DsetR => float_ops::emit_dset_r(context),
        MaxwellEmitter::DsetI => float_ops::emit_dset_i(context),
        MaxwellEmitter::DsetC => float_ops::emit_dset_c(context),
        MaxwellEmitter::DsetpR => float_ops::emit_dsetp_r(context),
        MaxwellEmitter::DsetpI => float_ops::emit_dsetp_i(context),
        MaxwellEmitter::DsetpC => float_ops::emit_dsetp_c(context),
        MaxwellEmitter::FcmpR => float_ops::emit_fcmp_r(context),
        MaxwellEmitter::FcmpI => float_ops::emit_fcmp_i(context),
        MaxwellEmitter::FcmpC => float_ops::emit_fcmp_c(context),
        MaxwellEmitter::FcmpRc => float_ops::emit_fcmp_rc(context),
        MaxwellEmitter::FsetR => float_ops::emit_fset_r(context),
        MaxwellEmitter::FsetC => float_ops::emit_fset_c(context),
        MaxwellEmitter::FsetI => float_ops::emit_fset_i(context),
        MaxwellEmitter::FsetpR => float_ops::emit_fsetp_r(context),
        MaxwellEmitter::FsetpI => float_ops::emit_fsetp_i(context),
        MaxwellEmitter::FsetpC => float_ops::emit_fsetp_c(context),
        MaxwellEmitter::Hset2R => float_ops::emit_hset2_r(context),
        MaxwellEmitter::Hset2I => float_ops::emit_hset2_i(context),
        MaxwellEmitter::Hset2C => float_ops::emit_hset2_c(context),
        MaxwellEmitter::Hsetp2R => float_ops::emit_hsetp2_r(context),
        MaxwellEmitter::Hsetp2I => float_ops::emit_hsetp2_i(context),
        MaxwellEmitter::Hsetp2C => float_ops::emit_hsetp2_c(context),

        // ---- InstEmitFloatMinMax.cs ----
        MaxwellEmitter::DmnmxR => float_ops::emit_dmnmx_r(context),
        MaxwellEmitter::DmnmxI => float_ops::emit_dmnmx_i(context),
        MaxwellEmitter::DmnmxC => float_ops::emit_dmnmx_c(context),
        MaxwellEmitter::FmnmxR => float_ops::emit_fmnmx_r(context),
        MaxwellEmitter::FmnmxI => float_ops::emit_fmnmx_i(context),
        MaxwellEmitter::FmnmxC => float_ops::emit_fmnmx_c(context),

        // ---- InstEmitMultifunction.cs ----
        MaxwellEmitter::RroR => float_ops::emit_rro_r(context),
        MaxwellEmitter::RroI => float_ops::emit_rro_i(context),
        MaxwellEmitter::RroC => float_ops::emit_rro_c(context),
        MaxwellEmitter::Mufu => float_ops::emit_mufu(context),

        other => Err(XlateError::UnsupportedOpcode(format!(
            "Maxwell emitter {other:?} ({:?}) at 0x{:x} not yet implemented",
            op.name, op.address
        ))),
    }
}
