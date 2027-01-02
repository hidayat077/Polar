//! Matched `FRAME_STEP` / `MATCH_FRAME_STEP` emitters:
//! - Hyrule Warriors: Age of Calamity (`01002B00111A2000`)
//! - Hades II (`0100A00019DE0000`)
//! - The Legend of Zelda: Tears of the Kingdom (`0100F2C0115B6000`)

use polar_core::{PolarError, Result};

use crate::asm::{self, NOP};
use crate::engine::ue::rd_u32;
use crate::game_patches::primitives::{hex_word_le, is_1280x720_size_pair};
use crate::game_patches::procedural::LocatedPayload;
use crate::match_ir::{MatchError, MatchImage};
use crate::patch_nso::emit::StubCtx;

fn emit_aoc_stub(
    ctx: &mut StubCtx<'_, '_>,
    kids: usize,
    nn_main: usize,
    scene: usize,
    block: usize,
    device: usize,
    rate: Option<usize>,
) -> Result<()> {
    if !block.is_multiple_of(4) || (block & 0xfff) + 0xc >= 0x1000 || !device.is_multiple_of(8) {
        return Err(PolarError::InvalidInput(
            "Age of Calamity block/device alignment check failed".to_owned(),
        ));
    }
    let state = ctx.state_off as i64;
    let more: u32 = if rate.is_some() { 0 } else { 1 };
    let (s_task, s_steps, s_device) = (kids + 0x134, kids + 0x2e0, nn_main + 0x1e60);
    ctx.site(s_task, "68734339", "frame step")?;
    ctx.site(s_steps, "e83640b9", "frame step")?;
    ctx.site(s_device, "4900c0f2", "frame step")?;

    let start = ctx.here();
    ctx.emit(asm::adrp(16, ctx.here(), state)?);
    for w in [
        0xb940_0210,
        0x52a8_3e11,
        0x6b11_021f,
        0x5400_006d,
        0xf2c0_0029,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (s_device + 4) as i64)?);
    ctx.emit(0xf2c0_0049);
    ctx.emit(asm::b(ctx.here(), (s_device + 4) as i64)?);
    let br = asm::b(s_device as i64, start)?;
    ctx.put(
        s_device,
        &[br],
        "KTGL device config present interval: 1 above a 30 fps cap, else the game's 2 (state page target fps)",
        "frame_step",
    )?;

    let start2 = ctx.here();
    ctx.emit(asm::adrp(16, ctx.here(), state)?);
    for w in [
        0xbd40_0210,
        0x1e20_2208,
        0x5400_01ad,
        0x1e38_0208,
        0xb900_3268,
        0x5280_0791,
        0x1ac8_0a31,
        0xb900_2a11,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::adrp(16, ctx.here(), block as i64)?);
    let lo = (block & 0xfff) as u32;
    for w in [
        0xb900_0208 | ((lo / 4) << 10),
        0xb900_0211 | (((lo + 4) / 4) << 10),
        0xb900_0208 | (((lo + 8) / 4) << 10),
        0x1e22_0111,
        0xbd00_0211 | (((lo + 12) / 4) << 10),
        0x1400_0007,
        0xb900_2a1f,
        0xb940_3268,
        0x3400_0008 | ((12 + more) << 5),
        0x5280_0791,
        0x1ac8_0a31,
        0x3400_0011 | ((9 + more) << 5),
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::adrp(16, ctx.here(), device as i64)?);
    ctx.emit(0xf940_0210 | (((device & 0xfff) as u32 / 8) << 10));
    ctx.emit(0xb400_0010 | ((6 + more) << 5));
    if let Some(r_addr) = rate {
        ctx.emit(asm::adrp(8, ctx.here(), r_addr as i64)?);
        ctx.emit(0xbd40_0110 | (((r_addr & 0xfff) as u32 / 4) << 10));
    } else {
        let bits = 59.94f32.to_bits();
        ctx.emit(0x5280_0008 | ((bits & 0xffff) << 5));
        ctx.emit(0x72a0_0008 | ((bits >> 16) << 5));
        ctx.emit(0x1e27_0110);
    }
    for w in [0x1e23_0231, 0x1e31_1a10, 0xbd32_d210, 0x3943_7368] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (s_task + 4) as i64)?);
    let br2 = asm::b(s_task as i64, start2)?;
    ctx.put(
        s_task,
        &[br2],
        "KIDS frame task: fps and the frame-rate block = the cap, vsyncs per update marked; device frame rate 59.94 / vsyncs (state page target fps; 0 = the game's 30)",
        "frame_step",
    )?;

    let start3 = ctx.here();
    ctx.emit(0xbd40_36f0);
    ctx.emit(asm::adrp(16, ctx.here(), state)?);
    for w in [
        0xb940_2a11,
        0x3400_01f1,
        0xf940_1a08,
        0x8b31_4108,
        0xf900_1a08,
        0xb940_4ae8,
        0x3400_0148,
        0x1b08_7e31,
        0x1e23_0231,
        0x5280_0788,
        0x1e23_0112,
        0x1e32_1a31,
        0xbd40_46e0,
        0x1e31_0a10,
        0x1e31_0800,
        0x1400_0002,
        0xbd40_46e0,
        0x1e26_0208,
        0xb900_1a68,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (s_steps + 0xc) as i64)?);
    let br3 = asm::b(s_steps as i64, start3)?;
    ctx.put(
        s_steps,
        &[br3],
        "KIDS frame task: the frame-rate object's steps × its fps × vsyncs per update / 60 (state page target fps; 0 = as the game sets them)",
        "frame_step",
    )?;

    ctx.site(scene + 0x86c, "4a050011", "frame step")?;
    ctx.site(scene + 0x890, "4a050051", "frame step")?;
    for (site, step, what) in [
        (scene + 0x86c, 0x1100_054au32, "frame"),
        (scene + 0x890, 0x5100_054au32, "frames left"),
    ] {
        let s = ctx.here();
        ctx.emit(asm::adrp(16, ctx.here(), state)?);
        for w in [
            0xb940_2a11,
            0x7100_063f,
            0x5400_0061,
            0xf940_1a11,
            0x3700_0051,
            step,
        ] {
            ctx.emit(w);
        }
        ctx.emit(asm::b(ctx.here(), (site + 4) as i64)?);
        let b = asm::b(site as i64, s)?;
        let msg = format!(
            "event cutscene's {what}: stepped on every other update at a 60 fps cap (state page vsyncs per update; 30 fps frames, as on the Switch)"
        );
        ctx.put(site, &[b], &msg, "frame_step")?;
    }
    Ok(())
}

/// Age of Calamity 1.3.0 (`c3cf52bf2b05d7310884971b50bcccb8`).
pub fn emit_aoc_130(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    emit_aoc_stub(
        ctx,
        0x166_d980,
        0x8d_94b0 - 0x1e60,
        0x85_7510,
        0x269_e150,
        0x2ba_c798,
        Some(0x1ef_5f3c),
    )
}

/// Age of Calamity matched builds.
pub fn emit_aoc_matched(ctx: &mut StubCtx<'_, '_>, p: &LocatedPayload) -> Result<()> {
    let (Some(Some(nn_main)), Some(Some(scene)), Some(Some(writer))) = (
        p.others.get("nnMain"),
        p.others.get("scene update"),
        p.others.get("frame-rate block writer"),
    ) else {
        return Ok(());
    };
    let block = ctx.address(*writer + 0x3c, None, "frame step")? as usize;
    let device = ctx.address(p.base + 0xd70, None, "frame step")? as usize;
    emit_aoc_stub(ctx, p.base, *nn_main, *scene, block, device, None)
}

/// Hades II `CreateLayer` caller validator (`find_size`).
pub fn find_hades2_size(
    module: &MatchImage<'_>,
    fn_start: usize,
) -> std::result::Result<(usize, u32), MatchError> {
    let fn_end = *module
        .functions
        .get(&fn_start)
        .ok_or_else(|| MatchError(format!("unknown function end for {fn_start:#x}")))?;
    let n_fn = (fn_end - fn_start) / 4;
    let words: Vec<u32> = (0..n_fn)
        .map(|i| rd_u32(module.image, fn_start + 4 * i))
        .collect();
    let sites: Vec<(usize, u32)> = (0..n_fn)
        .filter_map(|i| is_1280x720_size_pair(&words, i).map(|rd| (4 * i, rd)))
        .collect();
    if sites.len() != 1 {
        return Err(MatchError(format!(
            "{} 1280x720 sizes in the function at {fn_start:#x} (need one)",
            sites.len()
        )));
    }
    let (off, rd) = sites[0];
    let calls: Vec<usize> = (0..n_fn)
        .filter(|&i| (words[i] & 0xfc00_0000) == 0x9400_0000)
        .map(|i| 4 * i)
        .collect();
    if calls.len() != 1 || calls[0] > off {
        return Err(MatchError(format!(
            "the size at {:#x} does not follow the one CreateLayer call ({} calls)",
            fn_start + off,
            calls.len()
        )));
    }
    let n_text = module.text_end / 4;
    let mut text_hits = 0usize;
    for i in 0..n_text.saturating_sub(1) {
        let w = rd_u32(module.image, 4 * i);
        let r = w & 31;
        if (w & 0xffff_ffe0) == 0xd280_a000
            && rd_u32(module.image, 4 * (i + 1)) == (0xf2c0_5a00 | r)
        {
            text_hits += 1;
        }
    }
    if text_hits != 1 {
        return Err(MatchError(format!(
            "{text_hits} 1280x720 sizes in main's text (need one)"
        )));
    }
    let bts = module.function_branch_targets(fn_start);
    if bts.contains(&(fn_start + off + 4)) {
        return Err(MatchError(format!(
            "a branch lands on the movk at {:#x}",
            fn_start + off + 4
        )));
    }
    Ok((off, rd))
}

/// Hades II `MATCH_FRAME_STEP` emitter (`render_size`).
pub fn emit_hades2_render_size(ctx: &mut StubCtx<'_, '_>, p: &LocatedPayload) -> Result<()> {
    let Some((off, rd)) = p.size_pair else {
        return Ok(());
    };
    let site = p.base + off;
    let orig = format!(
        "{}{}",
        hex_word_le(0xd280_a000 | rd),
        hex_word_le(0xf2c0_5a00 | rd)
    );
    ctx.site(site, &orig, "frame step")?;
    let start = ctx.here();
    ctx.emit(asm::adrp(16, ctx.here(), ctx.state_off as i64)?);
    for w in [
        0xbd40_1210,
        0x1e2e_1011,
        0x1e31_2200,
        0x5400_01e0,
        0x1e20_2208,
        0x5400_01ad,
        0x5280_2811,
        0x1e22_0231,
        0x1e30_0a31,
        0x1e20_0231,
        0x5280_1690,
        0x1e22_0212,
        0x1e30_0a52,
        0x1e20_0250,
        0x531e_7631,
        0x531e_7610,
        0xaa10_8220 | rd,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (site + 8) as i64)?);
    ctx.emit(0xd280_a000 | rd);
    ctx.emit(0xf2c0_5a00 | rd);
    ctx.emit(asm::b(ctx.here(), (site + 8) as i64)?);
    let br = asm::b(site as i64, start)?;
    ctx.put(
        site,
        &[br],
        "render size: 1280x720 times the host's render scale (state +0x10; 1.0 = the game's 1280x720) [function match]",
        "frame_step",
    )?;
    ctx.render_scale = 3;
    Ok(())
}

/// Tears of the Kingdom `MATCH_FRAME_STEP` emitter.
pub fn emit_totk_matched(ctx: &mut StubCtx<'_, '_>, p: &LocatedPayload) -> Result<()> {
    let (
        Some(Some(read1)),
        Some(Some(read2)),
        Some(Some(fade)),
        Some(Some(swap)),
        Some(Some(view)),
    ) = (
        p.others.get("game step reader 1"),
        p.others.get("game step reader 2"),
        p.others.get("menu fade"),
        p.others.get("swapchain argument"),
        p.others.get("view render size"),
    )
    else {
        return Ok(());
    };
    let (step, read1, read2, fade, swap, view) = (p.base, *read1, *read2, *fade, *swap, *view);
    let state = ctx.state_off as i64;

    ctx.site(step + 0x18, "09604139", "frame step")?;
    let start = ctx.here();
    ctx.emit(asm::adrp(16, ctx.here(), state)?);
    for w in [
        0xbd40_0200,
        0x1e20_2008,
        0x5400_0640,
        0xb940_2202,
        0x3400_01a2,
        0x1e23_0041,
        0x1e27_d003,
        0x1e21_1872,
        0x1e32_2a52,
        0xbd00_2412,
        0x5280_0785,
        0x1ac2_08a5,
        0xb900_5005,
        0xf940_1a04,
        0x8b22_4084,
        0xf900_1a04,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (step + 0x110) as i64)?);
    for w in [
        0xf940_6c22,
        0x9e63_0041,
        0x529f_0003,
        0x72a0_2483,
        0x1e63_0062,
        0x1e62_1821,
        0xb940_0604,
        0x1e27_d003,
        0x7100_009f,
        0x1e20_1c60,
        0x1e22_c000,
        0x1e6e_1003,
        0x1e60_1864,
        0x1e65_d005,
        0x1e65_1865,
        0xfd40_0606,
        0x1e66_3827,
        0x1e64_48e7,
        0x1e65_58e7,
        0x1e67_28c6,
        0x1e61_38c6,
        0x2f00_e410,
        0x1e70_48c6,
        0x1e6a_1011,
        0x1e71_58c6,
        0xfd00_0606,
        0x1e67_1872,
        0x1e62_4252,
        0xbd00_2412,
        0x1e38_0245,
        0xb900_5005,
        0xfd40_0e13,
        0x1e67_2a73,
        0xfd00_0e13,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (step + 0x110) as i64)?);
    ctx.emit(0x3941_6009);
    ctx.emit(asm::b(ctx.here(), (step + 0x1c) as i64)?);
    let br = asm::b((step + 0x18) as i64, start)?;
    ctx.put(
        step + 0x18,
        &[br],
        "frame step from the host in whole vsyncs, by elapsed time until it has decided one (state page target fps; 0 = original interval logic) [function match]",
        "frame_step",
    )?;

    for (site, cvt, r) in [
        (read1 + 0x34, read1 + 0x4c, 19u32),
        (read2 + 0x4c, read2 + 0x58, 22u32),
    ] {
        ctx.site(site, &hex_word_le(0xbd42_5000 | (r << 5)), "frame step")?;
        ctx.site(cvt, "00d8215e", "frame step")?;
        let st = ctx.here();
        ctx.emit(asm::stp_pre(16, 17, 31, -16));
        ctx.emit(asm::adrp(16, ctx.here(), state)?);
        for w in [
            0xb940_0211,
            0x3400_0071,
            0xbd42_2400 | (r << 5),
            0x1400_0003,
            0xbd42_5000 | (r << 5),
            0x5e21_d800,
            0xa8c1_47f0,
        ] {
            ctx.emit(w);
        }
        ctx.emit(asm::b(ctx.here(), (site + 4) as i64)?);
        let b = asm::b(site as i64, st)?;
        ctx.put(
            site,
            &[b],
            "game step reads the float fps (original integer fps and scvtf when off) [function match]",
            "frame_step",
        )?;
        ctx.put(
            cvt,
            &[NOP],
            "scvtf moved into the stub at the load [function match]",
            "frame_step",
        )?;
    }

    ctx.site(fade + 0x130, "0820201e0a04081f", "frame step")?;
    let st_fade = ctx.here();
    ctx.emit(asm::adrp(8, ctx.here(), state)?);
    for w in [
        0xb940_0108,
        0x3400_01a8,
        0x1e20_2028,
        0x5400_0101,
        0x785f_a308,
        0x7100_151f,
        0x5400_00a1,
        0x785f_8308,
        0x7100_151f,
        0x5400_0041,
        0x1e2e_1008,
        0x1f08_040a,
        0x1e20_2008,
        0x1400_0003,
        0x1e20_2008,
        0x1f08_040a,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (fade + 0x138) as i64)?);
    let b_fade = asm::b((fade + 0x130) as i64, st_fade)?;
    ctx.put(
        fade + 0x130,
        &[b_fade, NOP],
        "D-pad menu fade starts at full rate under fractional steps (FPSLocker) [function match]",
        "frame_step",
    )?;

    ctx.site(swap + 0x1a4, "61a24039", "frame step")?;
    let st_swap = ctx.here();
    ctx.emit(asm::adrp(16, ctx.here(), state)?);
    for w in [
        0xb940_0210,
        0x3400_0070,
        0x5280_0021,
        0x1400_0002,
        0x3940_a261,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (swap + 0x1a8) as i64)?);
    let b_swap = asm::b((swap + 0x1a4) as i64, st_swap)?;
    ctx.put(
        swap + 0x1a4,
        &[b_swap],
        "swapchain argument 1 when on (FPSLocker) [function match]",
        "frame_step",
    )?;

    ctx.site(
        view + 0x9c,
        "08d0a8524008251e6108241e0401271e",
        "frame step",
    )?;
    ctx.site(view + 0x15c, "062940bd", "frame step")?;
    let st_v1 = ctx.here();
    ctx.emit(asm::adrp(8, ctx.here(), state)?);
    for w in [
        0xbd40_1106,
        0x1e25_0840,
        0x1e24_0861,
        0x1e20_20c8,
        0x5400_006d,
        0x1e26_0800,
        0x1e26_0821,
        0x52a8_d008,
        0x1e27_0104,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (view + 0xac) as i64)?);
    let b_v1 = asm::b((view + 0x9c) as i64, st_v1)?;
    ctx.put(
        view + 0x9c,
        &[b_v1],
        "view render size x the host render scale (1.0 = original) [function match]",
        "frame_step",
    )?;
    ctx.render_scale = 1;

    let st_v2 = ctx.here();
    ctx.emit(0xbd40_2906);
    ctx.emit(asm::adrp(8, ctx.here(), state)?);
    for w in [
        0xbd40_1107,
        0x1e2e_1010,
        0x1e30_20e0,
        0x5400_0080,
        0x1e20_20e8,
        0x5400_004d,
        0x1e20_4206,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (view + 0x160) as i64)?);
    let b_v2 = asm::b((view + 0x15c) as i64, st_v2)?;
    ctx.put(
        view + 0x15c,
        &[b_v2],
        "dynamic resolution only at render scale 1.0 [function match]",
        "frame_step",
    )?;
    if ctx.build_id.starts_with("277178b7dba1b6d4949a84778d4abc58") {
        emit_totk_gfx_options(ctx)?;
    }
    Ok(())
}

/// Optional live graphics toggles for Tears of the Kingdom 1.4.3 (`277178b7…`), packed in
/// `dm_fps_state + 0x3c` (bit 0 = DoF, bit 1 = Bloom, bit 2 = 0.45x grass distance, bit 3 = 2-cascade shadow clamp,
/// bit 4 = GI cubemap probe throttle, bit 5 = SSAO disable; probe tick counter at `+0x40`).
fn emit_totk_gfx_options(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let state = ctx.state_off as i64;

    // 1. Disable Depth of Field (bit 0)
    for (site, skip_tgt, why) in [
        (
            0x00d_7ee8usize,
            0x00d_7f4ci64,
            "skip DepthOfField draw when DM_TOTK_NO_DOF=1 [function match]",
        ),
        (
            0x00d_8148usize,
            0x00d_8228i64,
            "skip DepthOfField impl when DM_TOTK_NO_DOF=1 [function match]",
        ),
    ] {
        ctx.site(site, "08228252", "frame step")?;
        let st = ctx.here();
        ctx.emit(asm::adrp(8, ctx.here(), state)?);
        ctx.emit(0xb940_3d08); // ldr w8, [x8, #0x3c]
        ctx.emit(0x3700_0068); // tbnz w8, #0, skip (+3 insns)
        ctx.emit(0x5282_2208); // mov w8, #0x1110 (orig)
        ctx.emit(asm::b(ctx.here(), (site + 4) as i64)?);
        ctx.emit(asm::b(ctx.here(), skip_tgt)?);
        let b = asm::b(site as i64, st)?;
        ctx.put(site, &[b], why, "frame_step")?;
    }

    // 2. Disable Bloom (bit 1)
    for (site, orig_hex, orig_word, why) in [
        (
            0x00d_7f68usize,
            "0b205f39",
            0x395f_200bu32,
            "skip Bloom draw when DM_TOTK_NO_BLOOM=1 [function match]",
        ),
        (
            0x00a_916cusize,
            "0b215f39",
            0x395f_210bu32,
            "skip Bloom hdr_compose bind when DM_TOTK_NO_BLOOM=1 [function match]",
        ),
        (
            0x007_8248usize,
            "2b215f39",
            0x395f_212bu32,
            "clear Bloom scene flag when DM_TOTK_NO_BLOOM=1 [function match]",
        ),
    ] {
        ctx.site(site, orig_hex, "frame step")?;
        let st = ctx.here();
        ctx.emit(asm::adrp(11, ctx.here(), state)?);
        ctx.emit(0xb940_3d6b); // ldr w11, [x11, #0x3c]
        ctx.emit(0x3708_006b); // tbnz w11, #1, zero (+3 insns)
        ctx.emit(orig_word); // ldrb w11, [xBase, #0x7c8] (orig)
        ctx.emit(asm::b(ctx.here(), (site + 4) as i64)?);
        ctx.emit(0x2a1f_03eb); // mov w11, wzr
        ctx.emit(asm::b(ctx.here(), (site + 4) as i64)?);
        let b = asm::b(site as i64, st)?;
        ctx.put(site, &[b], why, "frame_step")?;
    }

    // 3. Reduce Grass Distance (bit 2): multiply distance scale s1 by 0.45f
    for site in [0x1f0_64e4usize, 0x1f0_7240usize, 0x1f0_7f48usize] {
        ctx.site(site, "81a141bd", "frame step")?;
        let st = ctx.here();
        ctx.emit(0xbd41_a181); // ldr s1, [x12, #0x1a0] (orig)
        ctx.emit(asm::adrp(12, ctx.here(), state)?);
        ctx.emit(0xb940_3d8c); // ldr w12, [x12, #0x3c]
        ctx.emit(0x3610_00ac); // tbz w12, #2, done (+5 insns)
        ctx.emit(0x528c_cccc); // mov w12, #0x6666
        ctx.emit(0x72a7_dccc); // movk w12, #0x3ee6, lsl #16 (0.45f)
        ctx.emit(0x1e27_0190); // fmov s16, w12
        ctx.emit(0x1e30_0821); // fmul s1, s1, s16
        ctx.emit(asm::b(ctx.here(), (site + 4) as i64)?);
        let b = asm::b(site as i64, st)?;
        ctx.put(
            site,
            &[b],
            "scale grass draw distance x0.45 when DM_TOTK_LOW_GRASS=1 [function match]",
            "frame_step",
        )?;
    }

    // 4. Reduce Shadow Cascades (bit 3): clamp per-frame mCascadeNum reads to <= 2
    for (site, orig_hex, orig_word, reg) in [
        (0x007_b7b8usize, "0c2942b9", 0xb942_290cu32, 12u32),
        (0x007_b81cusize, "0a2942b9", 0xb942_290au32, 10u32),
        (0x00b_3028usize, "d62a42b9", 0xb942_2ad6u32, 22u32),
        (0x00b_3744usize, "142842b9", 0xb942_2814u32, 20u32),
        (0x00c_65f4usize, "e82a42b9", 0xb942_2ae8u32, 8u32),
        (0x00c_6618usize, "e82a82b9", 0xb982_2ae8u32, 8u32),
        (0x00f_57f0usize, "c82a42b9", 0xb942_2ac8u32, 8u32),
        (0x00f_59fcusize, "e82a42b9", 0xb942_2ae8u32, 8u32),
        (0x00f_5b74usize, "092842b9", 0xb942_2809u32, 9u32),
        (0x00f_6ce8usize, "da2a42b9", 0xb942_2adau32, 26u32),
        (0x00f_6f30usize, "c82a42b9", 0xb942_2ac8u32, 8u32),
        (0x056_8078usize, "b62a42b9", 0xb942_2ab6u32, 22u32),
        (0x056_8910usize, "688641f9", 0xf941_8668u32, 23u32),
    ] {
        ctx.site(site, orig_hex, "frame step")?;
        let st = ctx.here();
        ctx.emit(orig_word);
        ctx.emit(asm::adrp(16, ctx.here(), state)?);
        ctx.emit(0xb940_3e10); // ldr w16, [x16, #0x3c]
        ctx.emit(0x3618_0090); // tbz w16, #3, done (+4 insns)
        ctx.emit(0x7100_081f | (reg << 5)); // cmp wR, #2
        ctx.emit(0x5400_004d); // b.le done (+2 insns)
        ctx.emit(0x5280_0040 | reg); // mov wR, #2
        ctx.emit(asm::b(ctx.here(), (site + 4) as i64)?);
        let b = asm::b(site as i64, st)?;
        ctx.put(
            site,
            &[b],
            "clamp dynamic shadow cascades to 2 when DM_TOTK_LOW_SHADOW=1 [function match]",
            "frame_step",
        )?;
    }

    // Keep DepthShadow::draw final-cascade texture latch in sync with active cascade count w26
    ctx.site(0x00f_5cd4, "881a6c39", "frame step")?;
    let st = ctx.here();
    ctx.emit(0x396c_1a88); // ldrb w8, [x20, #0xb06] (orig)
    ctx.emit(asm::adrp(16, ctx.here(), state)?);
    ctx.emit(0xb940_3e10); // ldr w16, [x16, #0x3c]
    ctx.emit(0x3618_0090); // tbz w16, #3, done (+4 insns)
    ctx.emit(0x6b1a_011f); // cmp w8, w26
    ctx.emit(0x5400_004d); // b.le done (+2 insns)
    ctx.emit(0x2a1a_03e8); // mov w8, w26
    ctx.emit(asm::b(ctx.here(), 0x00f_5cd8)?);
    let b = asm::b(0x00f_5cd4, st)?;
    ctx.put(
        0x00f_5cd4,
        &[b],
        "clamp DepthShadow final-cascade latch to active cascade count when DM_TOTK_LOW_SHADOW=1 [function match]",
        "frame_step",
    )?;

    // 5. Throttle GI / Environment Cubemap Probes (bit 4): 1 face every 4 frames via counter at dm_fps_state + 0x40
    ctx.site(0x00c_0510, "97550034", "frame step")?;
    let st = ctx.here();
    ctx.emit(0x3400_0157); // cbz w23, skip (+10 insns)
    ctx.emit(asm::adrp(8, ctx.here(), state)?);
    ctx.emit(0xb940_3d09); // ldr w9, [x8, #0x3c]
    ctx.emit(0x3620_00c9); // tbz w9, #4, go (+6 insns)
    ctx.emit(0xb940_4109); // ldr w9, [x8, #0x40]
    ctx.emit(0x7200_053f); // tst w9, #3
    ctx.emit(0x1100_0529); // add w9, w9, #1
    ctx.emit(0xb900_4109); // str w9, [x8, #0x40]
    ctx.emit(0x5400_0041); // b.ne skip (+2 insns)
    ctx.emit(asm::b(ctx.here(), 0x00c_0514)?);
    ctx.emit(asm::b(ctx.here(), 0x00c_0fc0)?);
    let b = asm::b(0x00c_0510, st)?;
    ctx.put(
        0x00c_0510,
        &[b],
        "run environment cubemap probe scheduler 1 of every 4 frames when DM_TOTK_THROTTLE_PROBES=1 [function match]",
        "frame_step",
    )?;

    ctx.site(0x00c_054c, "6a6a42b9", "frame step")?;
    let st = ctx.here();
    ctx.emit(0xb942_6a6a); // ldr w10, [x19, #0x268] (orig)
    ctx.emit(asm::adrp(9, ctx.here(), state)?);
    ctx.emit(0xb940_3d29); // ldr w9, [x9, #0x3c]
    ctx.emit(0x3620_0089); // tbz w9, #4, done (+4 insns)
    ctx.emit(0x7100_055f); // cmp w10, #1
    ctx.emit(0x5400_004d); // b.le done (+2 insns)
    ctx.emit(0x5280_002a); // mov w10, #1
    ctx.emit(asm::b(ctx.here(), 0x00c_0550)?);
    let b = asm::b(0x00c_054c, st)?;
    ctx.put(
        0x00c_054c,
        &[b],
        "clamp environment cubemap probe face budget to 1 per active frame when DM_TOTK_THROTTLE_PROBES=1 [function match]",
        "frame_step",
    )?;

    // 6. Disable Ambient Occlusion / SSAO (bit 5): intercept all 5 reads of mEnableSSAO ([xEnv, #0x650])
    for (site, orig_hex, orig_word, reg, skip_tgt, why) in [
        (
            0x00c_bc04usize,
            "31425939",
            0x3959_4231u32,
            17u32,
            0x00c_b9e0i64,
            "skip SSAO view flags when DM_TOTK_NO_SSAO=1 [function match]",
        ),
        (
            0x00f_0f10usize,
            "08415939",
            0x3959_4108u32,
            8u32,
            0x00f_0ce4i64,
            "skip SSAO bind 1 when DM_TOTK_NO_SSAO=1 [function match]",
        ),
        (
            0x00f_12acusize,
            "08415939",
            0x3959_4108u32,
            8u32,
            0x00f_0904i64,
            "skip SSAO bind 2 when DM_TOTK_NO_SSAO=1 [function match]",
        ),
        (
            0x00f_6e38usize,
            "08415939",
            0x3959_4108u32,
            8u32,
            0x00f_6f08i64,
            "clear SSAO lighting bind when DM_TOTK_NO_SSAO=1 [function match]",
        ),
    ] {
        ctx.site(site, orig_hex, "frame step")?;
        let st = ctx.here();
        ctx.emit(orig_word);
        ctx.emit(0x3400_00a0 | reg); // cbz wR, skip (+5 insns)
        ctx.emit(asm::adrp(reg, ctx.here(), state)?);
        ctx.emit(0xb940_3c00 | (reg << 5) | reg); // ldr wR, [xR, #0x3c]
        ctx.emit(0x3728_0040 | reg); // tbnz wR, #5, skip (+2 insns)
        ctx.emit(asm::b(ctx.here(), (site + 8) as i64)?);
        ctx.emit(asm::b(ctx.here(), skip_tgt)?);
        let b = asm::b(site as i64, st)?;
        ctx.put(site, &[b], why, "frame_step")?;
    }

    ctx.site(0x00f_36c0, "2a415939", "frame step")?;
    let st = ctx.here();
    ctx.emit(asm::adrp(10, ctx.here(), state)?);
    ctx.emit(0xb940_3d4a); // ldr w10, [x10, #0x3c]
    ctx.emit(0x3728_006a); // tbnz w10, #5, zero (+3 insns)
    ctx.emit(0x3959_412a); // ldrb w10, [x9, #0x650] (orig)
    ctx.emit(asm::b(ctx.here(), 0x00f_36c4)?);
    ctx.emit(0x2a1f_03ea); // mov w10, wzr
    ctx.emit(asm::b(ctx.here(), 0x00f_36c4)?);
    let b = asm::b(0x00f_36c0, st)?;
    ctx.put(
        0x00f_36c0,
        &[b],
        "skip SSAO draw passes when DM_TOTK_NO_SSAO=1 [function match]",
        "frame_step",
    )?;
    ctx.totk_patches = 1;
    Ok(())
}
