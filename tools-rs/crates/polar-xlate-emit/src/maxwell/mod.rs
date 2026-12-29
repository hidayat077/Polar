// SPDX-License-Identifier: MIT
//! Maxwell (SM50/SM53) instruction emitters.
//!
//! Organized by Work Unit:
//! - WU-7.4.1: `core`, `move_pred`, `bitwise`
//! - WU-7.4.2a..7.4.5: float, integer, conversion/video, flow/warp/barrier/attr, memory/surface, texture

pub mod bitwise;
pub mod core;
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

        other => Err(XlateError::UnsupportedOpcode(format!(
            "Maxwell emitter {other:?} ({:?}) at 0x{:x} not yet implemented",
            op.name, op.address
        ))),
    }
}
