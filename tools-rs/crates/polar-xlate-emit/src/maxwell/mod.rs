// SPDX-License-Identifier: MIT
//! Maxwell (SM50/SM53) instruction emitters.
//!
//! Organized by Work Unit:
//! - WU-7.4.1: `core`, `move_pred`, `bitwise`
//! - WU-7.4.2a: `float_ops`
//! - WU-7.4.2b: `int_ops`, `conv_video`
//! - WU-7.4.3: `flow`, `warp_barrier`, `attr`
//! - WU-7.4.4: `memory`, `surface`
//! - WU-7.4.5: `texture` (completes 100% of Maxwell emitters)

pub mod attr;
pub mod bitwise;
pub mod conv_video;
pub mod core;
pub mod float_ops;
pub mod flow;
pub mod int_ops;
pub mod memory;
pub mod move_pred;
pub mod surface;
#[cfg(test)]
mod tests;
pub mod texture;
pub mod warp_barrier;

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

        // ---- InstEmitIntegerArithmetic.cs ----
        MaxwellEmitter::IaddR => int_ops::emit_iadd_r(context),
        MaxwellEmitter::IaddI => int_ops::emit_iadd_i(context),
        MaxwellEmitter::IaddC => int_ops::emit_iadd_c(context),
        MaxwellEmitter::Iadd32i => int_ops::emit_iadd32i(context),
        MaxwellEmitter::Iadd3R => int_ops::emit_iadd3_r(context),
        MaxwellEmitter::Iadd3I => int_ops::emit_iadd3_i(context),
        MaxwellEmitter::Iadd3C => int_ops::emit_iadd3_c(context),
        MaxwellEmitter::ImadR => int_ops::emit_imad_r(context),
        MaxwellEmitter::ImadI => int_ops::emit_imad_i(context),
        MaxwellEmitter::ImadC => int_ops::emit_imad_c(context),
        MaxwellEmitter::ImadRc => int_ops::emit_imad_rc(context),
        MaxwellEmitter::Imad32i => int_ops::emit_imad32i(context),
        MaxwellEmitter::ImulR => int_ops::emit_imul_r(context),
        MaxwellEmitter::ImulI => int_ops::emit_imul_i(context),
        MaxwellEmitter::ImulC => int_ops::emit_imul_c(context),
        MaxwellEmitter::Imul32i => int_ops::emit_imul32i(context),
        MaxwellEmitter::IscaddR => int_ops::emit_iscadd_r(context),
        MaxwellEmitter::IscaddI => int_ops::emit_iscadd_i(context),
        MaxwellEmitter::IscaddC => int_ops::emit_iscadd_c(context),
        MaxwellEmitter::Iscadd32i => int_ops::emit_iscadd32i(context),
        MaxwellEmitter::LeaR => int_ops::emit_lea_r(context),
        MaxwellEmitter::LeaI => int_ops::emit_lea_i(context),
        MaxwellEmitter::LeaC => int_ops::emit_lea_c(context),
        MaxwellEmitter::LeaHiR => int_ops::emit_lea_hi_r(context),
        MaxwellEmitter::LeaHiC => int_ops::emit_lea_hi_c(context),
        MaxwellEmitter::XmadR => int_ops::emit_xmad_r(context),
        MaxwellEmitter::XmadI => int_ops::emit_xmad_i(context),
        MaxwellEmitter::XmadC => int_ops::emit_xmad_c(context),
        MaxwellEmitter::XmadRc => int_ops::emit_xmad_rc(context),

        // ---- InstEmitIntegerComparison.cs ----
        MaxwellEmitter::IcmpR => int_ops::emit_icmp_r(context),
        MaxwellEmitter::IcmpI => int_ops::emit_icmp_i(context),
        MaxwellEmitter::IcmpC => int_ops::emit_icmp_c(context),
        MaxwellEmitter::IcmpRc => int_ops::emit_icmp_rc(context),
        MaxwellEmitter::IsetR => int_ops::emit_iset_r(context),
        MaxwellEmitter::IsetI => int_ops::emit_iset_i(context),
        MaxwellEmitter::IsetC => int_ops::emit_iset_c(context),
        MaxwellEmitter::IsetpR => int_ops::emit_isetp_r(context),
        MaxwellEmitter::IsetpI => int_ops::emit_isetp_i(context),
        MaxwellEmitter::IsetpC => int_ops::emit_isetp_c(context),

        // ---- InstEmitIntegerMinMax.cs ----
        MaxwellEmitter::ImnmxR => int_ops::emit_imnmx_r(context),
        MaxwellEmitter::ImnmxI => int_ops::emit_imnmx_i(context),
        MaxwellEmitter::ImnmxC => int_ops::emit_imnmx_c(context),

        // ---- InstEmitConversion.cs ----
        MaxwellEmitter::F2fR => conv_video::emit_f2f_r(context),
        MaxwellEmitter::F2fI => conv_video::emit_f2f_i(context),
        MaxwellEmitter::F2fC => conv_video::emit_f2f_c(context),
        MaxwellEmitter::F2iR => conv_video::emit_f2i_r(context),
        MaxwellEmitter::F2iI => conv_video::emit_f2i_i(context),
        MaxwellEmitter::F2iC => conv_video::emit_f2i_c(context),
        MaxwellEmitter::I2fR => conv_video::emit_i2f_r(context),
        MaxwellEmitter::I2fI => conv_video::emit_i2f_i(context),
        MaxwellEmitter::I2fC => conv_video::emit_i2f_c(context),
        MaxwellEmitter::I2iR => conv_video::emit_i2i_r(context),
        MaxwellEmitter::I2iI => conv_video::emit_i2i_i(context),
        MaxwellEmitter::I2iC => conv_video::emit_i2i_c(context),

        // ---- InstEmitVideoArithmetic.cs & InstEmitVideoMinMax.cs ----
        MaxwellEmitter::Vmad => conv_video::emit_vmad(context),
        MaxwellEmitter::Vmnmx => conv_video::emit_vmnmx(context),
        MaxwellEmitter::Vsetp => conv_video::emit_vsetp(context),

        // ---- InstEmitFlowControl.cs ----
        MaxwellEmitter::Bra => flow::emit_bra(context),
        MaxwellEmitter::Brk => flow::emit_brk(context),
        MaxwellEmitter::Brx => flow::emit_brx(context),
        MaxwellEmitter::Cal => flow::emit_cal(context),
        MaxwellEmitter::Cont => flow::emit_cont(context),
        MaxwellEmitter::Exit => flow::emit_exit(context),
        MaxwellEmitter::Kil => flow::emit_kil(context),
        MaxwellEmitter::Pbk => flow::emit_pbk(context),
        MaxwellEmitter::Pcnt => flow::emit_pcnt(context),
        MaxwellEmitter::Ret => flow::emit_ret(context),
        MaxwellEmitter::Ssy => flow::emit_ssy(context),
        MaxwellEmitter::Sync => flow::emit_sync(context),

        // ---- InstEmitWarp.cs ----
        MaxwellEmitter::Fswzadd => warp_barrier::emit_fswzadd(context),
        MaxwellEmitter::Shfl => warp_barrier::emit_shfl(context),
        MaxwellEmitter::Vote => warp_barrier::emit_vote(context),

        // ---- InstEmitBarrier.cs ----
        MaxwellEmitter::Bar => warp_barrier::emit_bar(context),
        MaxwellEmitter::Depbar => warp_barrier::emit_depbar(context),
        MaxwellEmitter::Membar => warp_barrier::emit_membar(context),

        // ---- InstEmitAttribute.cs ----
        MaxwellEmitter::Al2p => attr::emit_al2p(context),
        MaxwellEmitter::Ald => attr::emit_ald(context),
        MaxwellEmitter::Ast => attr::emit_ast(context),
        MaxwellEmitter::Ipa => attr::emit_ipa(context),
        MaxwellEmitter::Isberd => attr::emit_isberd(context),
        MaxwellEmitter::OutR => attr::emit_out_r(context),
        MaxwellEmitter::OutI => attr::emit_out_i(context),
        MaxwellEmitter::OutC => attr::emit_out_c(context),

        // ---- InstEmitMemory.cs ----
        MaxwellEmitter::Atom => memory::emit_atom(context),
        MaxwellEmitter::Atoms => memory::emit_atoms(context),
        MaxwellEmitter::Ldc => memory::emit_ldc(context),
        MaxwellEmitter::Ldg => memory::emit_ldg(context),
        MaxwellEmitter::Ldl => memory::emit_ldl(context),
        MaxwellEmitter::Lds => memory::emit_lds(context),
        MaxwellEmitter::Red => memory::emit_red(context),
        MaxwellEmitter::Stg => memory::emit_stg(context),
        MaxwellEmitter::Stl => memory::emit_stl(context),
        MaxwellEmitter::Sts => memory::emit_sts(context),

        // ---- InstEmitSurface.cs ----
        MaxwellEmitter::SuatomB => surface::emit_suatom_b(context),
        MaxwellEmitter::Suatom => surface::emit_suatom(context),
        MaxwellEmitter::SuatomB2 => surface::emit_suatom_b2(context),
        MaxwellEmitter::SuatomCasB => surface::emit_suatom_cas_b(context),
        MaxwellEmitter::SuatomCas => surface::emit_suatom_cas(context),
        MaxwellEmitter::SuldDB => surface::emit_suld_db(context),
        MaxwellEmitter::SuldD => surface::emit_suld_d(context),
        MaxwellEmitter::SuldB => surface::emit_suld_b(context),
        MaxwellEmitter::Suld => surface::emit_suld(context),
        MaxwellEmitter::SuredB => surface::emit_sured_b(context),
        MaxwellEmitter::Sured => surface::emit_sured(context),
        MaxwellEmitter::SustDB => surface::emit_sust_db(context),
        MaxwellEmitter::SustD => surface::emit_sust_d(context),
        MaxwellEmitter::SustB => surface::emit_sust_b(context),
        MaxwellEmitter::Sust => surface::emit_sust(context),

        // ---- InstEmitTexture.cs ----
        MaxwellEmitter::Tex => texture::emit_tex(context),
        MaxwellEmitter::TexB => texture::emit_tex_b(context),
        MaxwellEmitter::Texs => texture::emit_texs(context),
        MaxwellEmitter::TexsF16 => texture::emit_texs_f16(context),
        MaxwellEmitter::Tld => texture::emit_tld(context),
        MaxwellEmitter::TldB => texture::emit_tld_b(context),
        MaxwellEmitter::Tlds => texture::emit_tlds(context),
        MaxwellEmitter::TldsF16 => texture::emit_tlds_f16(context),
        MaxwellEmitter::Tld4 => texture::emit_tld4(context),
        MaxwellEmitter::Tld4B => texture::emit_tld4_b(context),
        MaxwellEmitter::Tld4s => texture::emit_tld4s(context),
        MaxwellEmitter::Tld4sF16 => texture::emit_tld4s_f16(context),
        MaxwellEmitter::Tmml => texture::emit_tmml(context),
        MaxwellEmitter::TmmlB => texture::emit_tmml_b(context),
        MaxwellEmitter::Txd => texture::emit_txd(context),
        MaxwellEmitter::TxdB => texture::emit_txd_b(context),
        MaxwellEmitter::Txq => texture::emit_txq(context),
        MaxwellEmitter::TxqB => texture::emit_txq_b(context),

        MaxwellEmitter::Invalid => Err(XlateError::UnsupportedOpcode(format!(
            "Invalid Maxwell emitter ({:?}) at 0x{:x}",
            op.name, op.address
        ))),
    }
}
