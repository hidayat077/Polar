//! Dying Light: Platinum Edition (`01008C8012920000`) `MATCH_STUBS` emitter.
//!
//! 1-frame pipelined visibility readback for GPU culling pass F3 (`dl_s2_pipeline`),
//! with primed sentinel, null draw-call guard, and per-group descriptor bounds guards.

use polar_core::Result;

use crate::asm::{self, NOP};
use crate::game_patches::primitives::{
    cbz_w, cmp_w_imm, cmp_w_reg, ldr_w, ldr_w_post, ldr_w_reg, ldr_x_post, ldr_x_reg3, madd,
    mov_w_imm, mov_w_reg, movz64, str_w_reg, str_x_post, subs_w_imm, subs_x_imm, LabelAsm,
};
use crate::game_patches::procedural::LocatedPayload;
use crate::patch_nso::emit::StubCtx;

const RET: u32 = 0xd65f_03c0;
const MOVI_V0_16B_0: u32 = 0x4f00_0400;
const MOVZ_SAN: u32 = 0xd2a0_0211;
const SAVE8: &[(u32, u32)] = &[
    (8, 9),
    (10, 11),
    (12, 13),
    (14, 15),
    (16, 17),
    (23, 26),
    (19, 30),
];

fn emit_save(la: &mut LabelAsm) {
    for &(t, t2) in SAVE8 {
        la.emit(asm::stp_pre(t, t2, 31, -16));
    }
}

fn emit_restore(la: &mut LabelAsm) {
    for &(t, t2) in SAVE8.iter().rev() {
        la.emit(asm::ldp_post(t, t2, 31, 16));
    }
}

fn emit_prep_stub(ctx: &mut StubCtx<'_, '_>, prep_site: usize) -> Result<i64> {
    let start = ctx.here();
    let mut la = LabelAsm::new(start);
    la.emit(asm::ldrx(17, 31, 0xe0 / 8));
    emit_save(&mut la);
    la.emit(ldr_w(10, 9, 0x520));
    la.emit_cbnz_w_label(10, "primed");
    la.emit_all(&[
        mov_w_imm(10, 1),
        asm::strx(10, 9, 0x520 / 8),
        asm::strx(31, 9, 0x518 / 8),
    ]);
    la.emit_b_label("done");
    la.label("primed");
    la.emit(asm::ldrx(10, 9, 0x4b0 / 8));
    la.emit_cbz_x_label(10, "main");
    la.emit(asm::ldrx(11, 10, 15));
    la.emit_cbz_x_label(11, "main");
    la.emit_all(&[
        asm::ldrx(10, 11, 0),
        asm::strx(10, 9, 0x4a0 / 8),
        asm::ldrx(10, 11, 1),
        asm::strx(10, 9, 0x4a8 / 8),
    ]);
    la.label("main");
    la.emit(asm::ldrx(10, 9, 0x528 / 8));
    la.emit_cbz_x_label(10, "zero_done");
    la.emit(asm::ldrx(11, 10, 15));
    la.emit_cbz_x_label(11, "zero_done");
    la.emit(ldr_w(12, 11, 0));
    la.emit_cbz_w_label(12, "done");
    la.emit_all(&[
        mov_w_reg(14, 12),
        movz64(13, 0x38),
        madd(12, 17, 13, 28),
        ldr_w(15, 12, 0x400),
        cmp_w_reg(14, 15),
    ]);
    la.emit_b_cond_label(8, "zero_done"); // bhi
    la.emit_all(&[
        asm::ldrx(10, 11, 0),
        asm::strx(10, 9, 0x518 / 8),
        asm::ldrx(10, 11, 1),
        asm::strx(10, 9, 0x520 / 8),
        mov_w_imm(10, 1),
        asm::strx(10, 9, 0x520 / 8),
        asm::ldrx(13, 12, 0x410 / 8),
    ]);
    la.emit_cbz_x_label(13, "zero_done");
    la.emit(asm::ldrx(16, 13, 15));
    la.emit_cbz_x_label(16, "zero_done");
    la.emit(asm::ldrx(17, 12, 0x3f8 / 8));
    la.emit_cbz_x_label(17, "zero_done");
    la.emit_all(&[movz64(15, 0x30), madd(14, 14, 15, 31)]);
    la.emit_cbz_x_label(14, "done");
    la.label("copy");
    la.emit_all(&[
        ldr_x_post(10, 16, 8),
        str_x_post(10, 17, 8),
        subs_x_imm(14, 14, 8),
    ]);
    la.emit_b_cond_label(1, "copy"); // bne
    la.emit_b_label("done");
    la.label("zero_done");
    la.emit(asm::strx(31, 9, 0x518 / 8));
    la.label("done");
    emit_restore(&mut la);
    la.emit(asm::addi(23, 9, 0x4a0, 0));
    let ret = (prep_site + 4) as i64;
    la.emit_fixup(move |pc, _| asm::b(pc, ret));
    la.finish(ctx)?;
    Ok(start)
}

fn emit_postpoll_stub(ctx: &mut StubCtx<'_, '_>, merge: usize) -> Result<i64> {
    let start = ctx.here();
    let mut la = LabelAsm::new(start);
    emit_save(&mut la);
    for g in 0..3u32 {
        let hc = 0x518 + g * 0x28;
        let rc = 0x3f8 + g * 0x38;
        let fc = 0x300 + g * 0x18;
        let oc = 0x2b8 + g * 0x18;
        let (lp, nxt, zero, umax, omax, omin, omin2, setup) = (
            format!("loop{g}"),
            format!("next{g}"),
            format!("zero{g}"),
            format!("umax{g}"),
            format!("omax{g}"),
            format!("omin{g}"),
            format!("omin2{g}"),
            format!("loopsetup{g}"),
        );
        la.emit_all(&[ldr_w(12, 28, hc), cmp_w_imm(12, 1)]);
        la.emit_b_cond_label(3, &nxt); // blo
        la.emit_all(&[
            mov_w_reg(13, 12),
            asm::ldrx(10, 28, rc / 8),
            asm::ldrx(9, 22, fc / 8),
        ]);
        la.emit_cbz_x_label(9, &zero);
        la.emit_all(&[
            MOVZ_SAN,
            ldr_w(14, 22, fc + 8),
            ldr_w(15, 22, fc + 0xc),
            cmp_w_reg(15, 14),
        ]);
        la.emit_b_cond_label(3, &umax); // blo
        la.emit(asm::cmpr(14, 17));
        la.emit_b_cond_label(8, &umax); // bhi
        la.emit_b_label(&omin);
        la.label(&umax);
        la.emit(0xd2a0_002e);
        la.label(&omin);
        la.emit_all(&[
            ldr_w(16, 22, oc + 8),
            ldr_w(15, 22, oc + 0xc),
            cmp_w_reg(15, 16),
        ]);
        la.emit_b_cond_label(3, &omax); // blo
        la.emit(asm::cmpr(16, 17));
        la.emit_b_cond_label(8, &omax); // bhi
        la.emit_b_label(&omin2);
        la.label(&omax);
        la.emit(0xd2a0_0030);
        la.label(&omin2);
        la.emit(asm::cmpr(14, 16));
        la.emit_b_cond_label(9, &setup); // bls
        la.emit(asm::movx(14, 16));
        la.emit_b_label(&setup);
        la.label(&setup);
        la.emit_all(&[mov_w_imm(11, 7), asm::addi(10, 10, 0x20, 0)]);
        la.label(&lp);
        la.emit_all(&[ldr_w_post(12, 10, 0x30), cmp_w_reg(12, 14)]);
        la.emit_b_cond_label(2, &zero); // bhs
        la.emit_all(&[str_w_reg(11, 9, 12), subs_w_imm(13, 13, 1)]);
        la.emit_b_cond_label(1, &lp); // bne
        la.emit_b_label(&nxt);
        la.label(&zero);
        la.emit(asm::strx(31, 28, hc / 8));
        la.label(&nxt);
    }
    emit_restore(&mut la);
    la.emit_all(&[asm::addi(20, 28, 0x568, 0), asm::ldrx(21, 28, 0x480 / 8)]);
    la.emit_adrp_abs(19, 0x389_c000);
    let m = merge as i64;
    la.emit_fixup(move |pc, _| asm::b(pc, m));
    la.finish(ctx)?;
    Ok(start)
}

fn emit_bounds(la: &mut LabelAsm, oc: u32, fc: u32, idreg: u32) {
    la.emit_all(&[
        MOVZ_SAN,
        ldr_w(14, 22, oc + 8),
        ldr_w(15, 22, oc + 0xc),
        cmp_w_reg(15, 14),
    ]);
    la.emit_b_cond_label(3, "ofb");
    la.emit(asm::cmpr(14, 17));
    la.emit_b_cond_label(8, "ofb");
    la.emit_b_label("ochk");
    la.label("ofb");
    la.emit(0xd2a0_002e);
    la.label("ochk");
    la.emit_all(&[
        ldr_w(15, 22, fc + 8),
        ldr_w(13, 22, fc + 0xc),
        cmp_w_reg(13, 15),
    ]);
    la.emit_b_cond_label(3, "ffb");
    la.emit(asm::cmpr(15, 17));
    la.emit_b_cond_label(8, "ffb");
    la.emit_b_label("min");
    la.label("ffb");
    la.emit(0xd2a0_002f);
    la.label("min");
    la.emit(asm::cmpr(14, 15));
    la.emit_b_cond_label(9, "idchk");
    la.emit(asm::movx(14, 15));
    la.label("idchk");
    la.emit(asm::cmpr(idreg, 14));
    la.emit_b_cond_label(2, "tail");
}

fn emit_cons_guard(
    ctx: &mut StubCtx<'_, '_>,
    oc: u32,
    fc: u32,
    tail: usize,
    rejoin: usize,
) -> Result<i64> {
    let start = ctx.here();
    let mut la = LabelAsm::new(start);
    la.emit(ldr_w_reg(11, 24, 8));
    la.emit(asm::ldrx(12, 22, oc / 8));
    la.emit_cbz_x_label(12, "tail");
    la.emit(asm::ldrx(13, 22, fc / 8));
    la.emit_cbz_x_label(13, "tail");
    emit_bounds(&mut la, oc, fc, 11);
    la.emit_all(&[asm::ldrx(12, 22, oc / 8), ldr_x_reg3(12, 12, 11)]);
    la.emit_cbz_x_label(12, "tail");
    let r = rejoin as i64;
    la.emit_fixup(move |pc, _| asm::b(pc, r));
    la.label("tail");
    let t = tail as i64;
    la.emit_fixup(move |pc, _| asm::b(pc, t));
    la.finish(ctx)?;
    Ok(start)
}

fn emit_final_guard(
    ctx: &mut StubCtx<'_, '_>,
    oc: u32,
    fc: u32,
    tailnext: usize,
    rejoin: usize,
) -> Result<i64> {
    let start = ctx.here();
    let mut la = LabelAsm::new(start);
    la.emit_cbz_x_label(9, "tail");
    la.emit(asm::ldrx(12, 22, oc / 8));
    la.emit_cbz_x_label(12, "tail");
    emit_bounds(&mut la, oc, fc, 8);
    la.emit(ldr_w_reg(9, 9, 8));
    la.emit_tbz0_label(9, "tail");
    let r = rejoin as i64;
    la.emit_fixup(move |pc, _| asm::b(pc, r));
    la.label("tail");
    let t = tailnext as i64;
    la.emit_fixup(move |pc, _| asm::b(pc, t));
    la.finish(ctx)?;
    Ok(start)
}

pub fn emit_dl_s2_pipeline(ctx: &mut StubCtx<'_, '_>, p: &LocatedPayload) -> Result<()> {
    let base = p.base;
    let prep_site = base + 0x970;
    let post_site = base + 0x2650;
    let merge = base + 0x2a8c;
    ctx.site(prep_site, "37811291", "stub")?;
    ctx.site(base + 0x97c, "3f5502f9", "stub")?;
    ctx.site(base + 0x980, "3f5102f9", "stub")?;
    ctx.site(base + 0x994, "e002c03d", "stub")?;
    ctx.site(base + 0x9dc, "3f9102f9", "stub")?;
    ctx.site(base + 0x9e0, "3f8d02f9", "stub")?;
    ctx.site(base + 0x9f4, "e002c03d", "stub")?;
    ctx.site(post_site, "a85001b0", "stub")?;
    for off in [0x3198, 0x31ec, 0x3240] {
        ctx.site(base + off, "e0023fd6", "stub")?;
    }
    for off in [0x2d18, 0x2ed8, 0x3090] {
        ctx.site(base + off, "0b7b68b8", "stub")?;
    }
    for off in [0x3184, 0x31d8, 0x322c] {
        ctx.site(base + off, "297968b8", "stub")?;
    }

    let prep_start = emit_prep_stub(ctx, prep_site)?;
    let post_start = emit_postpoll_stub(ctx, merge)?;

    let guard_start = ctx.here();
    ctx.emit(cbz_w(0, 0, 8)? | 0x8000_0000); // cbz x0, +8
    ctx.emit(asm::br(23));
    ctx.emit(RET);

    let cons_defs = [
        (0x2d18usize, 0x2d88usize, 0x2d24usize),
        (0x2ed8, 0x2f48, 0x2ee4),
        (0x3090, 0x3100, 0x309c),
    ];
    let fin_defs = [
        (0x3184usize, 0x3168usize, 0x318cusize),
        (0x31d8, 0x31bc, 0x31e0),
        (0x322c, 0x3210, 0x3234),
    ];
    let mut cons_starts = Vec::with_capacity(3);
    for (g, (site_off, tail_off, rejoin_off)) in cons_defs.into_iter().enumerate() {
        let g = g as u32;
        let st = emit_cons_guard(
            ctx,
            0x2b8 + g * 0x18,
            0x300 + g * 0x18,
            base + tail_off,
            base + rejoin_off,
        )?;
        cons_starts.push((base + site_off, st));
    }
    let mut fin_starts = Vec::with_capacity(3);
    for (g, (site_off, tail_off, rejoin_off)) in fin_defs.into_iter().enumerate() {
        let g = g as u32;
        let st = emit_final_guard(
            ctx,
            0x2b8 + g * 0x18,
            0x300 + g * 0x18,
            base + tail_off,
            base + rejoin_off,
        )?;
        fin_starts.push((base + site_off, st));
    }

    for off in [0x97c, 0x980, 0x9dc, 0x9e0] {
        ctx.put(
            base + off,
            &[NOP],
            "s2 pipeline: preserve CPU header copy at prep [function match]",
            "stub",
        )?;
    }
    for off in [0x994, 0x9f4] {
        ctx.put(
            base + off,
            &[MOVI_V0_16B_0],
            "s2 pipeline: zero GPU header from immediate, not the CPU copy [function match]",
            "stub",
        )?;
    }
    ctx.put(
        prep_site,
        &[asm::b(prep_site as i64, prep_start)?],
        "s2 pipeline: copy previous frame header+records before prep zeroing [function match]",
        "stub",
    )?;
    ctx.put(
        post_site,
        &[asm::b(post_site as i64, post_start)?],
        "s2 pipeline: flags from CPU copies instead of raced GPU readback [function match]",
        "stub",
    )?;
    for off in [0x3198, 0x31ec, 0x3240] {
        ctx.put(
            base + off,
            &[asm::bl((base + off) as i64, guard_start)?],
            "s2 pipeline: null-guard draw call on stale ids [function match]",
            "stub",
        )?;
    }
    for (site, st) in cons_starts {
        ctx.put(
            site,
            &[asm::b(site as i64, st)?],
            "s2 pipeline: bounds/null-guard consumption obj load [function match]",
            "stub",
        )?;
    }
    for (site, st) in fin_starts {
        ctx.put(
            site,
            &[asm::b(site as i64, st)?],
            "s2 pipeline: bounds-guard final-loop flags/obj loads [function match]",
            "stub",
        )?;
    }
    Ok(())
}
