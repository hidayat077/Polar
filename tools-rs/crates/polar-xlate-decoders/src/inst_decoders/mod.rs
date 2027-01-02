// SPDX-License-Identifier: MIT
//! Maxwell (SM50/SM53) 64-bit instruction bitfield decoders ported from `Decoders/InstDecoders.cs`.
//!
//! Organized by subsystem:
//! - [`enums`] — all 78 Maxwell bitfield enums (lossless for sparse/flag encodings)
//! - [`maxwell_alu`] — ALU, Move, Predicate, Conversion, Video, Half/Double, XMAD (WU-7.2.2a)
//! - [`maxwell_bitwise`] — Bitwise, Shift, Permute, BFE/BFI, LOP/LOP3, FLO, POPC (WU-7.2.2a)
//! - [`maxwell_mem`] — Memory, Cache Control, Load/Store, Atomic (WU-7.2.2b)
//! - [`maxwell_tex`] — Texture & Surface (TEX/TLD/TLD4/TXD/TXQ/TMML/SULD/SUST/SUATOM/SURED) (WU-7.2.2b)
//! - [`maxwell_flow`] — Control Flow, Warp Shuffle/Vote, Barrier (WU-7.2.2c)
//! - [`maxwell_misc`] — Attribute, Geometry Out, Special Registers, Misc (WU-7.2.2c)

pub mod enums;
pub mod maxwell_alu;
pub mod maxwell_bitwise;
pub mod maxwell_flow;
pub mod maxwell_mem;
pub mod maxwell_misc;
pub mod maxwell_tex;

pub use enums::*;
pub use maxwell_alu::*;
pub use maxwell_bitwise::*;
pub use maxwell_flow::*;
pub use maxwell_mem::*;
pub use maxwell_misc::*;
pub use maxwell_tex::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imm20_split_bit_and_imm32_wrapping_sign_parity() {
        // Maxwell Imm20 packs bit 19 at opcode bit 56 and bits 0..18 at opcode bits 20..38.
        let word_neg_imm20 = (1u64 << 56) | (0x7_ffffu64 << 20) | (5u64 << 8) | 3u64;
        let shl = InstShlI(word_neg_imm20);
        assert_eq!(shl.dest(), 3);
        assert_eq!(shl.src_a(), 5);
        assert_eq!(shl.imm20(), 0xf_ffff); // full 20-bit unsigned mask = 1_048_575

        let imnmx = InstImnmxI(word_neg_imm20 | (7u64 << 39) | (1u64 << 48));
        assert_eq!(imnmx.imm20(), 0xf_ffff);
        assert_eq!(imnmx.src_pred(), 7);
        assert!(imnmx.signed());

        // Maxwell Imm32 packs signed/wrapping 32-bit payload at opcode bits 20..51.
        let payload: i32 = -0x1234_5678;
        let word_imm32 = ((payload as u32 as u64) << 20) | (12u64 << 8) | 9u64;
        let fadd32i = InstFadd32i(word_imm32);
        assert_eq!(fadd32i.dest(), 9);
        assert_eq!(fadd32i.src_a(), 12);
        assert_eq!(fadd32i.imm32(), payload);

        let mov32i = InstMov32i(word_imm32);
        assert_eq!(mov32i.imm32(), payload);

        let lop32i = InstLop32i(word_imm32);
        assert_eq!(lop32i.imm32(), payload);

        // Edge case: i32::MIN (0x8000_0000) and -1 (0xffff_ffff) wrap cleanly without overflow.
        let min_word = (0x8000_0000u64 << 20) | 1;
        assert_eq!(InstIadd32i(min_word).imm32(), i32::MIN);
        let ones_word = (0xffff_ffffu64 << 20) | 1;
        assert_eq!(InstIadd32i(ones_word).imm32(), -1);
    }

    #[test]
    fn split_bit_conversion_enums_and_sparse_flags_parity() {
        // InstI2fR: ISrcFmt = ((_opcode >> 11) & 0x4) | ((_opcode >> 10) & 0x3)
        let i2f_s32 = InstI2fR((1u64 << 13) | (2u64 << 10));
        assert_eq!(i2f_s32.i_src_fmt(), ISrcFmt::S32);
        let i2f_u64 = InstI2fR(3u64 << 10);
        assert_eq!(i2f_u64.i_src_fmt(), ISrcFmt::U64);

        // InstI2iR: IDstFmt = ((_opcode >> 10) & 0x4) | ((_opcode >> 8) & 0x3)
        //           ISrcFmt = ((_opcode >> 11) & 0x4) | ((_opcode >> 10) & 0x3)
        let i2i = InstI2iR((1u64 << 12) | (1u64 << 8) | (1u64 << 13) | (2u64 << 10));
        assert_eq!(i2i.i_dst_fmt(), ISrcDstFmt::S16);
        assert_eq!(i2i.i_src_fmt(), ISrcDstFmt::S32);

        // Sparse enum XMode preserves raw 0 (no mode) without panic or data loss.
        let imnmx_plain = InstImnmxI(0);
        assert_eq!(imnmx_plain.x_mode(), XMode(0));
        assert_ne!(imnmx_plain.x_mode(), XMode::XLO);
        let imnmx_xlo = InstImnmxI(1u64 << 43);
        assert_eq!(imnmx_xlo.x_mode(), XMode::XLO);

        // [Flags] VectorSelect supports bitwise composition and containment queries.
        let vs = VectorSelect::U8_B1 | VectorSelect::U8_B2;
        assert!(vs.contains(VectorSelect::U8_B1));
        assert!(vs.contains(VectorSelect::U8_B2));
        assert!(!vs.contains(VectorSelect::S8_B0));
        assert_eq!(vs.raw(), 0b0011);

        // InstCs2r resolves known and unknown SReg encodings safely without panicking.
        let cs2r_clock = InstCs2r((SReg::ClockLo as u64) << 20);
        assert_eq!(cs2r_clock.s_reg(), Some(SReg::ClockLo));
        let cs2r_unknown = InstCs2r(0xffu64 << 20);
        assert_eq!(cs2r_unknown.s_reg(), None);
        assert_eq!(cs2r_unknown.s_reg_raw(), 0xff);
    }

    #[test]
    fn bitwise_shift_lop3_bfe_bfi_prmt_shf_bitfields() {
        // InstLop3I: Dest=0..7, SrcA=8..15, Imm20=(bit56<<19)|20..38, SrcC=39..46, Imm(LUT)=48..55
        let lop3_word =
            5u64 | (6u64 << 8) | (0x123u64 << 20) | (7u64 << 39) | (0xCAu64 << 48) | (1u64 << 56);
        let lop3 = InstLop3I(lop3_word);
        assert_eq!(lop3.dest(), 5);
        assert_eq!(lop3.src_a(), 6);
        assert_eq!(lop3.src_c(), 7);
        assert_eq!(lop3.imm20(), 0x8_0123);
        assert_eq!(lop3.imm(), 0xCA);

        // InstBfeR: Dest=0..7, SrcA=8..15, SrcB=20..27, Brev=bit40, Signed=bit48
        let bfe = InstBfeR(2 | (3 << 8) | (4 << 20) | (1u64 << 40) | (1u64 << 48));
        assert_eq!(bfe.dest(), 2);
        assert_eq!(bfe.src_a(), 3);
        assert_eq!(bfe.src_b(), 4);
        assert!(bfe.brev());
        assert!(bfe.signed());

        // InstShfLR: Dest=0..7, SrcA=8..15, SrcB=20..27, SrcC=39..46, MaxShift=37..38, XModeShf=48..49
        let shf = InstShfLR(10 | (11 << 8) | (12 << 20) | (13 << 39) | (3u64 << 37) | (1u64 << 48));
        assert_eq!(shf.dest(), 10);
        assert_eq!(shf.src_a(), 11);
        assert_eq!(shf.src_b(), 12);
        assert_eq!(shf.src_c(), 13);
        assert_eq!(shf.max_shift(), MaxShift::S64);
        assert_eq!(shf.x_mode_shf(), XModeShf::HI);

        // InstPrmtR: PMode at bits 48..51
        let prmt = InstPrmtR(1 | (2 << 8) | (3 << 20) | (4 << 39) | (6u64 << 48));
        assert_eq!(prmt.dest(), 1);
        assert_eq!(prmt.src_a(), 2);
        assert_eq!(prmt.src_b(), 3);
        assert_eq!(prmt.src_c(), 4);
        assert_eq!(prmt.p_mode(), PMode::RC16);
    }

    #[test]
    fn alu_xmad_half_and_predicate_bitfields() {
        // InstXmadR: Dest, SrcA, SrcB, SrcC, Psl=bit36, Mrg=bit37, HiloA=bit53, XmadCop=50..52
        let xmad = InstXmadR(
            1 | (2 << 8)
                | (3 << 20)
                | (4 << 39)
                | (1u64 << 36)
                | (1u64 << 37)
                | (1u64 << 53)
                | (4u64 << 50),
        );
        assert_eq!(xmad.dest(), 1);
        assert_eq!(xmad.src_a(), 2);
        assert_eq!(xmad.src_b(), 3);
        assert_eq!(xmad.src_c(), 4);
        assert!(xmad.psl());
        assert!(xmad.mrg());
        assert!(xmad.hilo_a());
        assert_eq!(xmad.xmad_cop(), XmadCop::CBCC);

        // InstHfma2R: ASwizzle (bits 47..48), Sat (bit 32)
        let hfma2 = InstHfma2R(2 | (3 << 8) | (4 << 20) | (5 << 39) | (1u64 << 32) | (2u64 << 47));
        assert_eq!(hfma2.dest(), 2);
        assert_eq!(hfma2.src_a(), 3);
        assert_eq!(hfma2.src_b(), 4);
        assert_eq!(hfma2.src_c(), 5);
        assert!(hfma2.sat());
        assert_eq!(hfma2.a_swizzle(), HalfSwizzle::H0_H0);

        // InstPsetp: DestPred=3..5, DestPredInv=0..2, Src2Pred=12..14, Src1Pred=29..31, BoolOpC=45..46
        let psetp = InstPsetp((3u64 << 3) | 4u64 | (1u64 << 12) | (2u64 << 29) | (1u64 << 45));
        assert_eq!(psetp.dest_pred(), 3);
        assert_eq!(psetp.dest_pred_inv(), 4);
        assert_eq!(psetp.src2_pred(), 1);
        assert_eq!(psetp.src1_pred(), 2);
        assert_eq!(psetp.bool_op_c(), BoolOp::OR);
    }

    #[test]
    fn memory_load_store_and_atomic_bitfields() {
        // InstLdc: Dest=0..7, SrcA=8..15, CbufOffset=20..35, CbufSlot=36..40, AddressMode=44..45, LsSize2=48..50
        let ldc = InstLdc(
            4u64 | (5u64 << 8)
                | (0x0120u64 << 20)
                | (2u64 << 36)
                | ((LsSize2::B64.raw() as u64) << 48),
        );
        assert_eq!(ldc.dest(), 4);
        assert_eq!(ldc.src_a(), 5);
        assert_eq!(ldc.cbuf_offset(), 0x0120);
        assert_eq!(ldc.cbuf_slot(), 2);
        assert_eq!(ldc.address_mode(), AddressMode(0));
        assert_eq!(ldc.ls_size(), LsSize2::B64);

        // InstLdg: Dest, SrcA, Imm24=20..43, E=bit45, CacheOpLd=46..47, LsSize=48..50
        let ldg = InstLdg(
            7u64 | (8u64 << 8)
                | (0x0012_3456u64 << 20)
                | (1u64 << 45)
                | ((CacheOpLd::CG.raw() as u64) << 46)
                | ((LsSize::B128.raw() as u64) << 48),
        );
        assert_eq!(ldg.dest(), 7);
        assert_eq!(ldg.src_a(), 8);
        assert_eq!(ldg.imm24(), 0x0012_3456);
        assert!(ldg.e());
        assert_eq!(ldg.cache_op(), CacheOpLd::CG);
        assert_eq!(ldg.ls_size(), LsSize::B128);

        // InstStg: CacheOpSt=46..47, LsSize2=48..50
        let stg = InstStg(
            9u64 | (10u64 << 8)
                | (0x40u64 << 20)
                | (1u64 << 45)
                | ((CacheOpSt::WT.raw() as u64) << 46)
                | ((LsSize2::B32.raw() as u64) << 48),
        );
        assert_eq!(stg.dest(), 9);
        assert_eq!(stg.src_a(), 10);
        assert_eq!(stg.imm24(), 0x40);
        assert!(stg.e());
        assert_eq!(stg.cache_op(), CacheOpSt::WT);
        assert_eq!(stg.ls_size(), LsSize2::B32);

        // InstAtom: Dest, SrcA, SrcB, Imm20=28..47, E=bit48, AtomSize=49..51, AtomOp=52..55
        let atom = InstAtom(
            1u64 | (2u64 << 8)
                | (3u64 << 20)
                | (0x1234u64 << 28)
                | (1u64 << 48)
                | ((AtomSize::U64.raw() as u64) << 49)
                | ((AtomOp::EXCH.raw() as u64) << 52),
        );
        assert_eq!(atom.dest(), 1);
        assert_eq!(atom.src_a(), 2);
        assert_eq!(atom.src_b(), 3);
        assert_eq!(atom.imm20(), 0x1234);
        assert!(atom.e());
        assert_eq!(atom.size(), AtomSize::U64);
        assert_eq!(atom.op(), AtomOp::EXCH);
    }

    #[test]
    fn texture_and_surface_bitfields() {
        // InstTex: Dim=28..30, WMask=31..34, Ndv=bit35, TidB=36..48, Nodep=bit49, Dc=bit50,
        //          DestPred=51..53, Aoffi=bit54, Lod=55..57, Lc=bit58
        let tex = InstTex(
            1u64 | (2u64 << 8)
                | (3u64 << 20)
                | ((TexDim::ARRAY2D.raw() as u64) << 28)
                | (0xfu64 << 31)
                | (1u64 << 35)
                | (0x42u64 << 36)
                | (1u64 << 50)
                | (5u64 << 51)
                | (1u64 << 54)
                | ((Lod::LL.raw() as u64) << 55)
                | (1u64 << 58),
        );
        assert_eq!(tex.dest(), 1);
        assert_eq!(tex.src_a(), 2);
        assert_eq!(tex.src_b(), 3);
        assert_eq!(tex.dim(), TexDim::ARRAY2D);
        assert_eq!(tex.w_mask(), 0xf);
        assert!(tex.ndv());
        assert_eq!(tex.tid_b(), 0x42);
        assert!(tex.dc());
        assert_eq!(tex.dest_pred(), 5);
        assert!(tex.aoffi());
        assert_eq!(tex.lod(), Lod::LL);
        assert!(tex.lc());

        // InstTld4: TexOffset=54..55, TexComp=56..57
        let tld4 = InstTld4(
            ((TexDim::_2D.raw() as u64) << 28)
                | ((TexOffset::PTP.raw() as u64) << 54)
                | ((TexComp::A.raw() as u64) << 56),
        );
        assert_eq!(tld4.dim(), TexDim::_2D);
        assert_eq!(tld4.toff(), TexOffset::PTP);
        assert_eq!(tld4.tex_comp(), TexComp::A);

        // InstTxq: TexQuery=22..27, WMask=31..34, TidB=36..48
        let txq = InstTxq(
            ((TexQuery::TEX_HEADER_DIMENSION.raw() as u64) << 22)
                | (0x7u64 << 31)
                | (0x10u64 << 36),
        );
        assert_eq!(txq.tex_query(), TexQuery::TEX_HEADER_DIMENSION);
        assert_eq!(txq.w_mask(), 0x7);
        assert_eq!(txq.tid_b(), 0x10);

        // InstSuldD: SuSize=20..22, Ba=bit23, CacheOpLd=24..25, DestPred2=30..32, SuDim=33..35, Clamp=49..50
        let suld = InstSuldD(
            ((SuSize::B128.raw() as u64) << 20)
                | (1u64 << 23)
                | ((CacheOpLd::CV.raw() as u64) << 24)
                | (4u64 << 30)
                | ((SuDim::_2D_ARRAY.raw() as u64) << 33)
                | (0x25u64 << 36)
                | ((Clamp::TRAP.raw() as u64) << 49),
        );
        assert_eq!(suld.size(), SuSize::B128);
        assert!(suld.ba());
        assert_eq!(suld.cache_op(), CacheOpLd::CV);
        assert_eq!(suld.dest_pred2(), 4);
        assert_eq!(suld.dim(), SuDim::_2D_ARRAY);
        assert_eq!(suld.tid_b(), 0x25);
        assert_eq!(suld.clamp(), Clamp::TRAP);

        // InstSuatomB: Ba=bit28, SuatomOp=29..32, SuDim=33..35, SuatomSize=36..38, SrcC=39..46, Clamp=49..50
        let suatom = InstSuatomB(
            (1u64 << 28)
                | ((SuatomOp::MAX.raw() as u64) << 29)
                | ((SuDim::_3D.raw() as u64) << 33)
                | ((SuatomSize::S32.raw() as u64) << 36)
                | (12u64 << 39)
                | ((Clamp::IGN.raw() as u64) << 49),
        );
        assert!(suatom.ba());
        assert_eq!(suatom.op(), SuatomOp::MAX);
        assert_eq!(suatom.dim(), SuDim::_3D);
        assert_eq!(suatom.size(), SuatomSize::S32);
        assert_eq!(suatom.src_c(), 12);
        assert_eq!(suatom.clamp(), Clamp::IGN);
    }

    #[test]
    fn flow_warp_barrier_and_attr_misc_bitfields() {
        // InstBra: Ccc=0..4, Ca=bit5, Lmt=bit6, U=bit7, Pred=16..18, PredInv=bit19, Imm24=20..43
        let bra = InstBra((Ccc::T as u64) | (1u64 << 7) | (7u64 << 16) | (0x0000_0040u64 << 20));
        assert_eq!(bra.ccc(), Ccc::T);
        assert!(bra.u());
        assert!(!bra.ca());
        assert_eq!(bra.pred(), 7);
        assert_eq!(bra.imm24(), 0x40);

        // InstShfl: BFixShfl=bit28, CFixShfl=bit29, ShflMode=30..31, SrcBImm=20..24, SrcCImm=34..46, DestPred=48..50
        let shfl = InstShfl(
            2u64 | (3u64 << 8)
                | (15u64 << 20)
                | (1u64 << 28)
                | (1u64 << 29)
                | ((ShflMode::BFLY.raw() as u64) << 30)
                | (0x1fu64 << 34)
                | (4u64 << 48),
        );
        assert_eq!(shfl.dest(), 2);
        assert_eq!(shfl.src_a(), 3);
        assert_eq!(shfl.src_b_imm(), 15);
        assert!(shfl.b_fix_shfl());
        assert!(shfl.c_fix_shfl());
        assert_eq!(shfl.shfl_mode(), ShflMode::BFLY);
        assert_eq!(shfl.src_c_imm(), 0x1f);
        assert_eq!(shfl.dest_pred(), 4);

        // InstVote: SrcPred=39..41, SrcPredInv=bit42, VpDest=45..47, VoteMode=48..49
        let vote = InstVote(
            1u64 | (2u64 << 39)
                | (1u64 << 42)
                | (3u64 << 45)
                | ((VoteMode::ANY.raw() as u64) << 48),
        );
        assert_eq!(vote.dest(), 1);
        assert_eq!(vote.src_pred(), 2);
        assert!(vote.src_pred_inv());
        assert_eq!(vote.vp_dest(), 3);
        assert_eq!(vote.vote_mode(), VoteMode::ANY);

        // InstAld / InstAst Phys computation (!P && Imm11 == 0 && SrcA != 255)
        let ald_phys = InstAld(1u64 | (5u64 << 8) | (2u64 << 47));
        assert!(ald_phys.phys());
        assert_eq!(ald_phys.al_size(), AlSize::_96);
        let ald_rz = InstAld(1u64 | (255u64 << 8));
        assert!(!ald_rz.phys());
        let ald_patch = InstAld(1u64 | (5u64 << 8) | (1u64 << 31));
        assert!(!ald_patch.phys());
        assert!(ald_patch.p());

        // InstIpa: Imm10=28..37, Idx=bit38, Msi=52..53, IpaOp=54..55
        let ipa = InstIpa(
            (0x80u64 << 28) | (1u64 << 38) | (2u64 << 52) | ((IpaOp::MULTIPLY.raw() as u64) << 54),
        );
        assert_eq!(ipa.imm10(), 0x80);
        assert!(ipa.idx());
        assert_eq!(ipa.msi(), 2);
        assert_eq!(ipa.ipa_op(), IpaOp::MULTIPLY);

        // InstOutR: OutType=39..40
        let out_r = InstOutR(
            1u64 | (2u64 << 8) | (3u64 << 20) | ((OutType::EMIT_THEN_CUT.raw() as u64) << 39),
        );
        assert_eq!(out_r.out_type(), OutType::EMIT_THEN_CUT);

        // InstS2r: SReg resolution
        let s2r = InstS2r(4u64 | ((SReg::DirectCbeWriteAddressLow as u64) << 20));
        assert_eq!(s2r.dest(), 4);
        assert_eq!(s2r.s_reg(), Some(SReg::DirectCbeWriteAddressLow));
    }
}
