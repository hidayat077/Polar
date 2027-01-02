//! Simple build-ID gated `FRAME_STEP` emitters:
//! - Metroid Dread (`010093801237C000`)
//! - Silver Pines (`0100D5B026844000`)
//! - Paper Mario: The Thousand-Year Door (`0100ECD018EBE000`)
//! - The Legend of Zelda: Breath of the Wild (`01007EF00011E000`)
//! - The Legend of Zelda: Ocarina of Time, Switch 2 (`0400486024DEC000`)

use polar_core::Result;

use crate::asm;
use crate::patch_nso::emit::StubCtx;

/// Metroid Dread 2.1.0 (`646761f643afebb379edd5e6a5151af2`).
pub fn emit_metroid_dread(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let state = ctx.state_off as i64;
    ctx.site(0x119_a320, "ff0305d1", "frame step")?;
    let start = ctx.here();
    ctx.emit(asm::adrp(16, ctx.here(), state)?);
    for w in [
        0xb940_0211,
        0x52a8_4e10,
        0x6b10_023f,
        0x5400_0061,
        0x2a1f_03e0,
        0xd65f_03c0,
        0xd105_03ff,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x119_a324)?);
    let br = asm::b(0x119_a320, start)?;
    ctx.put(
        0x119_a320,
        &[br],
        "cutscene frame time: the audio clock only below a 60 fps target (state page target fps; 0 and 30 = the original predicate)",
        "frame_step",
    )
}

/// Silver Pines 1.0.2 (`fde81dd4a0bef165765435c535342489`).
pub fn emit_silver_pines(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let state = ctx.state_off as i64;
    ctx.site(0x334_5360, "e923bd6d", "frame step")?;
    let start = ctx.here();
    ctx.emit(asm::adrp(16, ctx.here(), state)?);
    for w in [
        0xbd40_1202,
        0x1e20_2048,
        0x5400_00cd,
        0x1e2e_1003,
        0x1e23_2040,
        0x5400_0060,
        0x1e20_4040,
        0x1e20_4041,
        0x6dbd_23e9,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x334_5364)?);
    let br = asm::b(0x334_5360, start)?;
    ctx.put(
        0x334_5360,
        &[br],
        "ScalableBufferManager::ResizeBuffers: 3D scale = host DM_RENDER_SCALE (1.0 = game dynamic resolution)",
        "frame_step",
    )?;
    ctx.render_scale = 1;
    Ok(())
}

/// Paper Mario: The Thousand-Year Door 1.0.1 (`0effe4af1dec3a7966b934d4a7c3d2bf`).
pub fn emit_ttyd(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let state = ctx.state_off as i64;
    ctx.site(0x2e_77f8, "604600bd", "frame step")?;
    let start = ctx.here();
    ctx.emit(asm::adrp(16, ctx.here(), state)?);
    for w in [
        0xb940_0211,
        0x3400_0111,
        0xb940_2211,
        0x3400_00d1,
        0x1e23_0220,
        0xf940_1a10,
        0x8b11_0210,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::adrp(17, ctx.here(), state)?);
    ctx.emit(0xf900_1a30);
    ctx.emit(0xbd00_4660);
    ctx.emit(asm::b(ctx.here(), 0x2e_77fc)?);
    let br = asm::b(0x2e_77f8, start)?;
    ctx.put(
        0x2e_77f8,
        &[br],
        "frame step: the base clock steps by the host's vsyncs (state page target fps; 0 = the game's measured step)",
        "frame_step",
    )
}

/// The Legend of Zelda: Breath of the Wild 1.9.0 (`cd57b23fa4bbad65803d9788c01821ee`).
pub fn emit_botw(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let state = ctx.state_off as i64;
    ctx.site(0x112_69b8, "fd7bbea9", "frame step")?;
    ctx.site(0x151_d3d0, "fd7bbea9", "frame step")?;
    let start = ctx.here();
    ctx.emit(asm::adrp(16, ctx.here(), state)?);
    ctx.emit(0xb940_0211);
    ctx.emit(0x3400_0191);
    ctx.emit(asm::adrp(17, ctx.here(), 0x1e9_3890)?);
    ctx.emit(asm::ldrx(17, 17, 0x890 / 8));
    for w in [
        0xb400_0131,
        0x3940_a631,
        0x3500_00f1,
        0xb940_2211,
        0x3400_00b1,
        0x2a11_03e1,
        0xf940_1a11,
        0x8b21_4231,
        0xf900_1a11,
        0xa9be_7bfd,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x112_69bc)?);
    let br = asm::b(0x112_69b8, start)?;
    ctx.put(
        0x112_69b8,
        &[br],
        "setWaitVsyncInterval: the host's step unless the VFR override is set (state page target fps; 0 = the game's interval)",
        "frame_step",
    )?;

    let start2 = ctx.here();
    ctx.emit(asm::adrp(16, ctx.here(), state)?);
    for w in [
        0xb940_0211,
        0x3400_00b1,
        0x3940_a411,
        0x3400_0051,
        0xb940_2c11,
        0xb900_2611,
        0xa9be_7bfd,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x151_d3d4)?);
    let br2 = asm::b(0x151_d3d0, start2)?;
    ctx.put(
        0x151_d3d0,
        &[br2],
        "VFR::updateInterval: its own override published for the host (state page target fps; 0 = original)",
        "frame_step",
    )?;

    ctx.site(0xeb_0f80, "08f144f9", "frame step")?;
    ctx.site(0xeb_0f88, "080140bd", "frame step")?;
    let start3 = ctx.here();
    ctx.emit(0xbd40_0108);
    ctx.emit(asm::adrp(8, ctx.here(), 0x1e9_3890)?);
    ctx.emit(asm::ldrx(8, 8, 0x890 / 8));
    for w in [
        0xb400_00a8,
        0xbd40_3d00,
        0x1e20_2008,
        0x5400_004d,
        0x1e20_4008,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0xeb_0f8c)?);
    let br3 = asm::b(0xeb_0f88, start3)?;
    ctx.put(
        0xeb_0f88,
        &[br3],
        "held-button counts step by the VFR ratio (menu repeat in game time at any frame step)",
        "frame_step",
    )?;

    let orig_b = asm::b(0x126_686c, 0x126_6950)?;
    ctx.site(0x126_6880, "88ae40f9", "frame step")?;
    ctx.site(
        0x126_686c,
        &crate::game_patches::primitives::hex_word_le(orig_b),
        "frame step",
    )?;
    let apply = ctx.here();
    ctx.emit(asm::adrp(8, ctx.here(), state)?);
    for w in [
        0xbd40_1100,
        0x1e20_2008,
        0x5400_00ad,
        0x1e2e_1001,
        0x1e21_2000,
        0x5400_0040,
        0x1e20_4008,
        0xf940_ae88,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x126_6884)?);
    let br4 = asm::b(0x126_6880, apply)?;
    ctx.put(
        0x126_6880,
        &[br4],
        "3D view scale = the host render scale (1.0 = the game's dynamic resolution)",
        "frame_step",
    )?;
    ctx.render_scale = 1;

    let start5 = ctx.here();
    ctx.emit(asm::adrp(8, ctx.here(), state)?);
    for w in [0xb940_1108, 0x3400_0088, 0x5209_1908, 0x3400_0048] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x126_6880)?);
    ctx.emit(asm::b(ctx.here(), 0x126_6950)?);
    let br5 = asm::b(0x126_686c, start5)?;
    ctx.put(
        0x126_686c,
        &[br5],
        "scale apply block taken every frame when the host render scale is not 1.0",
        "frame_step",
    )
}

fn emit_oot_lichii_options(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let state = ctx.state_off as i64;
    let resolution = 0x80_5bd0usize;
    let full_scale = 0x80_640ci64;
    ctx.site(resolution, "e8410036", "frame step")?;
    let start = ctx.here();
    ctx.emit(0xa9bf_47f0);
    ctx.emit(asm::adrp(16, ctx.here(), state)?);
    ctx.emit(0xb940_3a10);
    ctx.emit(0x3700_0090);
    ctx.emit(0x3600_0068);
    ctx.emit(0xa8c1_47f0);
    ctx.emit(asm::b(ctx.here(), (resolution + 4) as i64)?);
    ctx.emit(0xa8c1_47f0);
    ctx.emit(asm::b(ctx.here(), full_scale)?);
    let br = asm::b(resolution as i64, start)?;
    ctx.put(
        resolution,
        &[br],
        "Max Resolution: optional full-scale branch of the dynamic resolution controller",
        "frame_step",
    )?;

    let texture_pool = 0xc2_a36cusize;
    ctx.site(texture_pool, "e82701a9", "frame step")?;
    let start2 = ctx.here();
    ctx.emit(0xa9bf_47f0);
    ctx.emit(asm::adrp(16, ctx.here(), state)?);
    ctx.emit(0xb940_3a10);
    ctx.emit(0x3608_0050);
    ctx.emit(0xd37f_f908);
    ctx.emit(0xa8c1_47f0);
    ctx.emit(0xa901_27e8);
    ctx.emit(asm::b(ctx.here(), (texture_pool + 4) as i64)?);
    let br2 = asm::b(texture_pool as i64, start2)?;
    ctx.put(
        texture_pool,
        &[br2],
        "Texture Pool x2: optional doubling of the initial graphics allocation",
        "frame_step",
    )?;

    let game_step = 0x6e_6cc4usize;
    ctx.site(game_step, "2818201e", "frame step")?;
    let start3 = ctx.here();
    ctx.emit(0x1e20_1828);
    ctx.emit(0xa9bd_2fea);
    ctx.emit(asm::adrp(10, ctx.here(), state)?);
    ctx.emit(0xb940_394a);
    ctx.emit(0x3710_006a);
    ctx.emit(0xa8c3_2fea);
    ctx.emit(asm::b(ctx.here(), (game_step + 4) as i64)?);
    ctx.emit(0xf900_0bec);
    ctx.emit(0x3d80_0bf0);
    ctx.counter(10, game_step)?;
    ctx.emit(asm::adrp(11, ctx.here(), state)?);
    for word in [
        0xf940_216c,
        0xf900_216a,
        0xb400_01cc,
        0xcb0c_014a,
        0x9e22_0148,
        0x528e_0beb,
        0x72a6_612b,
        0x1e27_0170,
        0x1e30_0908,
        0x1e27_03f0,
        0x1e30_6908,
        0x5299_99ab,
        0x72a7_b98b,
        0x1e27_0170,
        0x1e30_7908,
        0x1e21_0908,
        0x3dc0_0bf0,
        0xf940_0bec,
        0xa8c3_2fea,
    ] {
        ctx.emit(word);
    }
    ctx.emit(asm::b(ctx.here(), (game_step + 4) as i64)?);
    let br3 = asm::b(game_step as i64, start3)?;
    ctx.put(
        game_step,
        &[br3],
        "FPS Unlock: optional fractional update step from the host guest clock",
        "frame_step",
    )?;
    ctx.oot_patches = 1;
    Ok(())
}

/// The Legend of Zelda: Ocarina of Time, Switch 2 (`e0f3ccfaf50065ae4ea01eb5aeb13b1a`).
pub fn emit_oot_switch2(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let state = ctx.state_off as i64;
    let site = 0x3b4_f074usize;
    ctx.site(site, "e00314aa", "frame step")?;
    let start = ctx.here();
    ctx.emit(asm::adrp(16, ctx.here(), state)?);
    for w in [
        0xb940_0211,
        0x3400_0151,
        0xb940_2211,
        0x3400_0111,
        0xb900_4a91,
        0x5280_0789,
        0x1ad1_0929,
        0xb900_5a89,
        0xf940_1a09,
        0x8b31_4129,
        0xf900_1a09,
        0xaa14_03e0,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (site + 4) as i64)?);
    let br = asm::b(site as i64, start)?;
    ctx.put(
        site,
        &[br],
        "frame step: the frame-rate controller's interval and fps follow the host's vsyncs (state page target fps; 0 = the game's own choice)",
        "frame_step",
    )?;
    if ctx.build_id.is_empty()
        || ctx.build_id == "e0f3ccfaf50065ae4ea01eb5aeb13b1a45da3348000000000000000000000000"
    {
        emit_oot_lichii_options(ctx)?;
    }
    Ok(())
}

/// The Legend of Zelda: Link's Awakening 1.1.0 (`909e904af78ac1b8deefe97ab2ccdb51`).
pub fn emit_links_awakening(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let state = ctx.state_off as i64;
    let res_site = 0x102_3d38usize;
    ctx.site(
        res_site,
        "6a3400900001221e41a54bbd0008211e0a00381e",
        "frame step",
    )?;
    let start = ctx.here();
    ctx.emit(asm::adrp(10, ctx.here(), state)?);
    for w in [
        0xbd40_1141, // ldr s1, [x10, #0x10]   DM_RENDER_SCALE
        0x1e20_2028, // fcmp s1, #0.0
        0x5400_030d, // b.le orig (+24 insns)
        0x1e2e_1000, // fmov s0, #1.0
        0x1e20_2020, // fcmp s1, s0
        0x5400_02a0, // b.eq orig (+21 insns)
        0x528a_d50b, // mov w11, #0x56a8       opmode offset
        0xb86b_6aab, // ldr w11, [x21, x11]    1 = docked, 0 = handheld
        0x7100_057f, // cmp w11, #1
        0x5280_870a, // mov w10, #1080
        0x5280_5a0b, // mov w11, #720
        0x1a8b_0148, // csel w8, w10, w11, eq
        0x1e22_0100, // scvtf s0, w8
        0x1e21_0800, // fmul s0, s0, s1
        0x1e38_0008, // fcvtzs w8, s0
        0x121e_7508, // and w8, w8, #~3
        0x5280_168b, // mov w11, #180
        0x6b0b_011f, // cmp w8, w11
        0x1a88_b168, // csel w8, w11, w8, lt
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::adrp(10, ctx.here(), 0x16a_f000)?);
    for w in [
        0x1e22_0100, // scvtf s0, w8
        0xbd4b_a541, // ldr s1, [x10, #0xba4]  16.0/9.0
        0x1e21_0800, // fmul s0, s0, s1
        0x1e38_000a, // fcvtzs w10, s0
        0x121e_754a, // and w10, w10, #~3
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x102_3d4c)?);
    // orig:
    ctx.emit(asm::adrp(10, ctx.here(), 0x16a_f000)?);
    for w in [
        0x1e22_0100, // scvtf s0, w8
        0xbd4b_a541, // ldr s1, [x10, #0xba4]
        0x1e21_0800, // fmul s0, s0, s1
        0x1e38_000a, // fcvtzs w10, s0
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x102_3d4c)?);
    let br = asm::b(res_site as i64, start)?;
    ctx.put(
        res_site,
        &[br, asm::NOP, asm::NOP, asm::NOP, asm::NOP],
        "3D render scale = host DM_RENDER_SCALE (1.0 = original dynamic resolution)",
        "frame_step",
    )?;
    ctx.render_scale = 1;

    let pfx_site = 0x100_6724usize;
    ctx.site(pfx_site, "1f9d0071", "frame step")?;
    let start2 = ctx.here();
    ctx.emit(asm::adrp(9, ctx.here(), state)?);
    for w in [
        0xb940_3d2a, // ldr w10, [x9, #0x3c]   DM_LA_NO_POSTFX
        0x3400_016a, // cbz w10, orig (+11 insns)
        0x7100_891f, // cmp w8, #0x22          PostProcessBloom
        0x5400_0160, // b.eq skip (+11 insns)
        0x7100_8d1f, // cmp w8, #0x23          PostProcessSsao
        0x5400_0120, // b.eq skip (+9 insns)
        0x7100_911f, // cmp w8, #0x24          PostProcessFastSsao
        0x5400_00e0, // b.eq skip (+7 insns)
        0x7100_951f, // cmp w8, #0x25          PostProcessDepthOfField
        0x5400_00a0, // b.eq skip (+5 insns)
        0x7100_a11f, // cmp w8, #0x28          PostProcessFxaa
        0x5400_0060, // b.eq skip (+3 insns)
        0x7100_9d1f, // orig: cmp w8, #0x27    PostProcessFade
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x100_6728)?);
    ctx.emit(asm::b(ctx.here(), 0x100_6754)?);
    let br2 = asm::b(pfx_site as i64, start2)?;
    ctx.put(
        pfx_site,
        &[br2],
        "skip Bloom/SSAO/FastSSAO/DoF/FXAA when DM_LA_NO_POSTFX=1",
        "frame_step",
    )?;
    ctx.la_patches = 1;
    Ok(())
}

/// The Legend of Zelda: Echoes of Wisdom 1.1.0 (`9f221e1afa65ba5443e955158ab97da8`).
pub fn emit_echoes_of_wisdom(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let state = ctx.state_off as i64;
    let res_site = 0x277_4870usize;
    ctx.site(res_site, "ff8301d1", "frame step")?;
    let start = ctx.here();
    ctx.emit(asm::adrp(10, ctx.here(), state)?);
    for w in [
        0xbd40_1141, // ldr s1, [x10, #0x10]   DM_RENDER_SCALE
        0x1e20_2028, // fcmp s1, #0.0
        0x5400_032d, // b.le orig (+25 insns)
        0x1e2e_1000, // fmov s0, #1.0
        0x1e20_2020, // fcmp s1, s0
        0x5400_02c0, // b.eq orig (+22 insns)
        0x528a_d50b, // mov w11, #0x56a8       opmode offset
        0xb86b_680b, // ldr w11, [x0, x11]     1 = docked, 0 = handheld
        0x7100_057f, // cmp w11, #1
        0x5280_f00a, // mov w10, #1920
        0x5280_a00b, // mov w11, #1280
        0x1a8b_0141, // csel w1, w10, w11, eq
        0x1e22_0020, // scvtf s0, w1
        0x1e21_0800, // fmul s0, s0, s1
        0x1e38_0001, // fcvtzs w1, s0
        0x121e_7421, // and w1, w1, #~3
        0x5280_280b, // mov w11, #320
        0x6b0b_003f, // cmp w1, w11
        0x1a81_b161, // csel w1, w11, w1, lt
        0x1e22_0020, // scvtf s0, w1
        0x1e2c_5001, // fmov s1, #0.5625       9.0/16.0
        0x1e21_0800, // fmul s0, s0, s1
        0x1e38_0002, // fcvtzs w2, s0
        0x121e_7442, // and w2, w2, #~3
        0x5280_168b, // mov w11, #180
        0x6b0b_005f, // cmp w2, w11
        0x1a82_b162, // csel w2, w11, w2, lt
        0xd101_83ff, // orig: sub sp, sp, #0x60
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x277_4874)?);
    let br = asm::b(res_site as i64, start)?;
    ctx.put(
        res_site,
        &[br],
        "3D render scale = host DM_RENDER_SCALE (1.0 = original dynamic resolution)",
        "frame_step",
    )?;
    ctx.render_scale = 1;

    let pfx_site = 0x27d_bac0usize;
    ctx.site(pfx_site, "1fd50071", "frame step")?;
    let start2 = ctx.here();
    ctx.emit(asm::adrp(9, ctx.here(), state)?);
    for w in [
        0xb940_3d29, // ldr w9, [x9, #0x3c]     EoW graphics bitmask
        0x3400_0149, // cbz w9, orig (+10 insns)
        0x7100_bd1f, // cmp w8, #0x2f           PostProcessBloom
        0x5400_0041, // b.ne +2
        0x3708_0129, // tbnz w9, #1, skip (+9)  DM_EOW_NO_BLOOM
        0x7100_c51f, // cmp w8, #0x31           PostProcessFastSsao
        0x5400_0041, // b.ne +2
        0x3710_00c9, // tbnz w9, #2, skip (+6)  DM_EOW_NO_SSAO
        0x7100_d91f, // cmp w8, #0x36           PostProcessFxaa
        0x5400_0041, // b.ne +2
        0x3718_0069, // tbnz w9, #3, skip (+3)  DM_EOW_NO_FXAA
        0x7100_d51f, // orig: cmp w8, #0x35     PostProcessFade
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x27d_bac4)?);
    ctx.emit(asm::b(ctx.here(), 0x27d_ba90)?);
    let br2 = asm::b(pfx_site as i64, start2)?;
    ctx.put(
        pfx_site,
        &[br2],
        "skip Bloom (bit 1), FastSSAO (bit 2), and FXAA (bit 3) in PostProcessPass::render",
        "frame_step",
    )?;

    // PostProcessDepthOfField::render early return at main+0x27bb310 (1 word: sub sp, sp, #0xf0)
    let dof_site = 0x27b_b310usize;
    ctx.site(dof_site, "ffc303d1", "frame step")?;
    let start3 = ctx.here();
    ctx.emit(asm::adrp(9, ctx.here(), state)?);
    for w in [
        0xb940_3d29, // ldr w9, [x9, #0x3c]     EoW graphics bitmask
        0x3600_0049, // tbz w9, #0, orig (+2)   bit 0 = DM_EOW_NO_DOF
        0xd65f_03c0, // ret
        0xd103_c3ff, // orig: sub sp, sp, #0xf0
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x27b_b314)?);
    let br3 = asm::b(dof_site as i64, start3)?;
    ctx.put(
        dof_site,
        &[br3],
        "skip PostProcessDepthOfField::render when DM_EOW_NO_DOF=1 (bit 0)",
        "frame_step",
    )?;

    // PostProcessSsao::render native white-clear disabled path at main+0x27c1b5c (1 word: ldrb w8, [x21, #0x818])
    let ssao_site = 0x27c_1b5cusize;
    ctx.site(ssao_site, "a8626039", "frame step")?;
    let start4 = ctx.here();
    ctx.emit(asm::adrp(9, ctx.here(), state)?);
    for w in [
        0xb940_3d29, // ldr w9, [x9, #0x3c]       EoW graphics bitmask
        0x3710_0069, // tbnz w9, #2, disabled (+3) bit 2 = DM_EOW_NO_SSAO
        0x3960_62a8, // orig: ldrb w8, [x21, #0x818]
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x27c_1b60)?);
    ctx.emit(asm::b(ctx.here(), 0x27c_1cf8)?);
    let br4 = asm::b(ssao_site as i64, start4)?;
    ctx.put(
        ssao_site,
        &[br4],
        "use PostProcessSsao native white-clear disabled path when DM_EOW_NO_SSAO=1 (bit 2)",
        "frame_step",
    )?;

    // PostProcessSsr::render native disabled path at main+0x27c3abc (1 word: ldrb w8, [x21, #0x480])
    let ssr_site = 0x27c_3abcusize;
    ctx.site(ssr_site, "a8025239", "frame step")?;
    let start5 = ctx.here();
    ctx.emit(asm::adrp(9, ctx.here(), state)?);
    for w in [
        0xb940_3d29, // ldr w9, [x9, #0x3c]       EoW graphics bitmask
        0x3720_0069, // tbnz w9, #4, disabled (+3) bit 4 = DM_EOW_NO_SSR
        0x3952_02a8, // orig: ldrb w8, [x21, #0x480]
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x27c_3ac0)?);
    ctx.emit(asm::b(ctx.here(), 0x27c_3acc)?);
    let br5 = asm::b(ssr_site as i64, start5)?;
    ctx.put(
        ssr_site,
        &[br5],
        "use PostProcessSsr native disabled path when DM_EOW_NO_SSR=1 (bit 4)",
        "frame_step",
    )?;
    ctx.eow_patches = 1;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_tr1_postfx_cond(
    ctx: &mut StubCtx<'_, '_>,
    site: usize,
    orig_hex: &str,
    rebased_orig_word: u32,
    taken_tgt: i64,
    fall_tgt: i64,
    skip_tgt: i64,
    why: &str,
    scratch: u32,
) -> Result<()> {
    ctx.site(site, orig_hex, "frame step")?;
    let start = ctx.here();
    let state = ctx.state_off as i64;
    ctx.emit(asm::adrp(scratch, ctx.here(), state)?);
    ctx.emit(0xb940_3c00 | (scratch << 5) | scratch); // ldr wS, [xS, #0x3c]  DM_TR1_NO_POSTFX
    ctx.emit(0x3500_0060 | scratch); // cbnz wS, skip (+3 insns)
    ctx.emit(rebased_orig_word); // taken -> +3 insns
    ctx.emit(asm::b(ctx.here(), fall_tgt)?);
    ctx.emit(asm::b(ctx.here(), skip_tgt)?);
    ctx.emit(asm::b(ctx.here(), taken_tgt)?);
    let br = asm::b(site as i64, start)?;
    ctx.put(site, &[br], why, "frame_step")?;
    Ok(())
}

/// Trails in the Sky 1st Chapter 1.0.8 (`4cabd528adbc28e8f35ec047c0abc4cd`).
pub fn emit_trails_1st_chapter(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let state = ctx.state_off as i64;
    let res_site = 0x87ccusize;
    ctx.site(res_site, "2a254029", "frame step")?;
    let start = ctx.here();
    ctx.emit(0x2940_252a); // orig: ldp w10, w9, [x9]
    ctx.emit(asm::adrp(11, ctx.here(), state)?);
    for w in [
        0xbd40_1162, // ldr s2, [x11, #0x10]   DM_RENDER_SCALE
        0x1e20_2048, // fcmp s2, #0.0
        0x5400_024d, // b.le done (+18 insns)
        0x1e2e_1003, // fmov s3, #1.0
        0x1e23_2040, // fcmp s2, s3
        0x5400_01e0, // b.eq done (+15 insns)
        0x1e23_0143, // ucvtf s3, w10
        0x1e22_0863, // fmul s3, s3, s2
        0x1e39_006a, // fcvtzu w10, s3
        0x121e_754a, // and w10, w10, #~3
        0x5280_280c, // mov w12, #320
        0x6b0c_015f, // cmp w10, w12
        0x1a8a_b18a, // csel w10, w12, w10, lt
        0x1e23_0123, // ucvtf s3, w9
        0x1e22_0863, // fmul s3, s3, s2
        0x1e39_0069, // fcvtzu w9, s3
        0x121e_7529, // and w9, w9, #~3
        0x5280_168c, // mov w12, #180
        0x6b0c_013f, // cmp w9, w12
        0x1a89_b189, // csel w9, w12, w9, lt
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x87d0)?);
    let br = asm::b(res_site as i64, start)?;
    ctx.put(
        res_site,
        &[br],
        "3D render scale = host DM_RENDER_SCALE (1.0 = original resolution)",
        "frame_step",
    )?;

    // Per-frame dynamic-res override at main+0x8620 (1 word: fdiv s0, s0, s1)
    let drs_site = 0x8620usize;
    ctx.site(drs_site, "0018211e", "frame step")?;
    let start_drs = ctx.here();
    ctx.emit(asm::adrp(10, ctx.here(), state)?);
    for w in [
        0xbd40_1142, // ldr s2, [x10, #0x10]   DM_RENDER_SCALE
        0x1e20_2048, // fcmp s2, #0.0
        0x5400_01cd, // b.le orig (+14 insns)
        0x1e2e_1003, // fmov s3, #1.0
        0x1e23_2040, // fcmp s2, s3
        0x5400_0160, // b.eq orig (+11 insns)
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::adrp(10, ctx.here(), 0x72_7000)?);
    for w in [
        0xb948_214a, // ldr w10, [x10, #0x820] opmode (1 = docked, 0 = handheld)
        0x7100_055f, // cmp w10, #1
        0x5280_b40a, // mov w10, #1440         docked base_w
        0x5280_780b, // mov w11, #960          handheld base_w
        0x1a8b_014a, // csel w10, w10, w11, eq
        0x1e23_0143, // ucvtf s3, w10
        0x1e22_0863, // fmul s3, s3, s2        base_w * scale
        0x1e21_1860, // fdiv s0, s3, s1        (base_w * scale) / s1 (1600.0)
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x8624)?);
    ctx.emit(0x1e21_1800); // orig: fdiv s0, s0, s1
    ctx.emit(asm::b(ctx.here(), 0x8624)?);
    let br_drs = asm::b(drs_site as i64, start_drs)?;
    ctx.put(
        drs_site,
        &[br_drs],
        "3D dynamic-res scale = host DM_RENDER_SCALE (1.0 = original dynamic resolution)",
        "frame_step",
    )?;
    ctx.render_scale = 1;

    emit_tr1_postfx_cond(
        ctx,
        0x2e55f8,
        "a8011037",
        0x3710_0068,
        0x2e562c,
        0x2e55fc,
        0x2e55fc,
        "skip SSAO when DM_TR1_NO_POSTFX=1 (engine white clear)",
        9,
    )?;
    emit_tr1_postfx_cond(
        ctx,
        0x2e58e0,
        "a81700b4",
        0xb400_0068,
        0x2e5bd4,
        0x2e58e4,
        0x2e5bd4,
        "skip SSR when DM_TR1_NO_POSTFX=1",
        9,
    )?;
    emit_tr1_postfx_cond(
        ctx,
        0x2e5be8,
        "e803a836",
        0x36a8_0068,
        0x2e5c64,
        0x2e5bec,
        0x2e5c64,
        "skip Volumetric Fog when DM_TR1_NO_POSTFX=1",
        9,
    )?;
    emit_tr1_postfx_cond(
        ctx,
        0x2e63c0,
        "a1010054",
        0x5400_0061,
        0x2e63f4,
        0x2e63c4,
        0x2e63f4,
        "skip DoF when DM_TR1_NO_POSTFX=1",
        9,
    )?;
    emit_tr1_postfx_cond(
        ctx,
        0x2e6558,
        "68035836",
        0x3658_0068,
        0x2e65c4,
        0x2e655c,
        0x2e663c,
        "skip Glow/Bloom and God Rays when DM_TR1_NO_POSTFX=1",
        9,
    )?;
    emit_tr1_postfx_cond(
        ctx,
        0x2e6644,
        "c9020034",
        0x3400_0069,
        0x2e669c,
        0x2e6648,
        0x2e669c,
        "skip Motion Blur when DM_TR1_NO_POSTFX=1",
        10,
    )?;
    emit_tr1_postfx_cond(
        ctx,
        0x2e6798,
        "a801c036",
        0x36c0_0068,
        0x2e67cc,
        0x2e679c,
        0x2e67cc,
        "skip TAA when DM_TR1_NO_POSTFX=1",
        9,
    )?;
    emit_tr1_postfx_cond(
        ctx,
        0x2e6988,
        "200100b4",
        0xb400_0060,
        0x2e69ac,
        0x2e698c,
        0x2e69e4,
        "skip SMAA and FXAA when DM_TR1_NO_POSTFX=1",
        9,
    )?;
    ctx.tr1_patches = 1;
    Ok(())
}

/// The Elder Scrolls V: Skyrim 1.1.404 (`0c0cac3fcf0f0beb9dcf79cb68e30739`).
///
/// Overrides `BSGraphics::State::dynamicWidthRatio` (`+0xf4`) and `dynamicHeightRatio` (`+0xf8`)
/// in `BSGraphics::State::UpdateDynamicResolution` (`main+0xbe1704`) from `DM_RENDER_SCALE`
/// (`dm_fps_state + 0x10`, `0.5..1.0`) using Creation Engine's 4-pixel quantization against
/// `base * lowPowerRatio` (1280×720 handheld / 1600×900 docked). Sets `NO_FSTEP` so display-mode
/// FPS caps stay active without host frame-step stubs.
pub fn emit_skyrim_render_scale(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let state = ctx.state_off as i64;
    let site = 0xbe_1704usize;
    ctx.site(site, "091001b9", "frame step")?;
    let start = ctx.here();
    ctx.emit(0xb901_1009); // orig: str w9, [x0, #0x110]
    ctx.emit(asm::adrp(11, ctx.here(), state)?);
    for w in [
        0xbd40_1161, // ldr s1, [x11, #0x10]       DM_RENDER_SCALE
        0x1e20_2028, // fcmp s1, #0.0
        0x5400_046d, // b.le orig (+35 insns)
        0x1e2e_1003, // fmov s3, #1.0
        0x1e23_2020, // fcmp s1, s3
        0x5400_0400, // b.eq orig (+32 insns)
        0x2944_a80b, // ldp w11, w10, [x0, #0x24]  baseW (1600), baseH (900)
        0xbd41_0003, // ldr s3, [x0, #0x100]       lowPowerW
        0xbd41_0404, // ldr s4, [x0, #0x104]       lowPowerH
        0x1e23_0160, // ucvtf s0, w11
        0x1e23_0800, // fmul s0, s0, s3
        0x1e38_0008, // fcvtzs w8, s0
        0x5302_7d08, // lsr w8, w8, #2             qBaseW
        0x3400_02e8, // cbz w8, ret_early (+23 insns)
        0x1e23_0100, // ucvtf s0, w8
        0x1e21_0802, // fmul s2, s0, s1
        0x1e38_0048, // fcvtzs w8, s2
        0x1e23_0102, // ucvtf s2, w8
        0x5298_b588, // mov w8, #0xc5ac
        0x72a6_e4e8, // movk w8, #0x3727, lsl #16  1e-5f
        0x1e27_0105, // fmov s5, w8
        0x1e25_2842, // fadd s2, s2, s5
        0x1e20_1840, // fdiv s0, s2, s0            quantized dynamicWidthRatio
        0x1e23_0142, // ucvtf s2, w10
        0x1e24_0842, // fmul s2, s2, s4
        0x1e38_0049, // fcvtzs w9, s2
        0x5302_7d29, // lsr w9, w9, #2             qBaseH
        0x3400_0129, // cbz w9, ret_early (+9 insns)
        0x1e23_0122, // ucvtf s2, w9
        0x1e21_0843, // fmul s3, s2, s1
        0x1e38_0069, // fcvtzs w9, s3
        0x1e23_0123, // ucvtf s3, w9
        0x1e25_2863, // fadd s3, s3, s5
        0x1e22_1862, // fdiv s2, s3, s2            quantized dynamicHeightRatio
        0x2d1e_8800, // stp s0, s2, [x0, #0xf4]    store dynamicWidthRatio / dynamicHeightRatio
        0xb901_141f, // str wzr, [x0, #0x114]      framesSinceChange = 0
        0xd65f_03c0, // ret
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (site + 4) as i64)?);
    let br = asm::b(site as i64, start)?;
    ctx.put(
        site,
        &[br],
        "3D render scale = host DM_RENDER_SCALE (1.0 = original dynamic resolution)",
        "frame_step",
    )?;
    ctx.render_scale = 1;
    ctx.capabilities.insert("NO_FSTEP".to_owned());
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_tr2_postfx_bit(
    ctx: &mut StubCtx<'_, '_>,
    site: usize,
    orig_hex: &str,
    rebased_orig_word: u32,
    bit: u32,
    taken_tgt: i64,
    fall_tgt: i64,
    skip_tgt: i64,
    why: &str,
    scratch: u32,
) -> Result<()> {
    ctx.site(site, orig_hex, "frame step")?;
    let start = ctx.here();
    ctx.emit(asm::adrp(scratch, ctx.here(), ctx.state_off as i64)?);
    ctx.emit(0xb940_3c00 | (scratch << 5) | scratch); // ldr wS, [xS, #0x3c]
    ctx.emit(0x3700_0060 | ((bit & 0x1f) << 19) | scratch); // tbnz wS, #bit, skip (+3 insns)
    ctx.emit(rebased_orig_word); // taken -> +3 insns
    ctx.emit(asm::b(ctx.here(), fall_tgt)?);
    ctx.emit(asm::b(ctx.here(), skip_tgt)?);
    ctx.emit(asm::b(ctx.here(), taken_tgt)?);
    let br = asm::b(site as i64, start)?;
    ctx.put(site, &[br], why, "frame_step")?;
    Ok(())
}

/// Trails in the Sky 2nd Chapter 1.0.5 (`8e4e0e0b4d5d763c5c18efb5a6310fe4`).
///
/// Scales the internal 3D render target size at both the mode/init path (`main+0x9728`) and
/// the per-frame dynamic-resolution path (`main+0x94f0`) using `DM_RENDER_SCALE`
/// (`dm_fps_state + 0x10`, `0.5..1.0`) against the active resolution table entry at
/// `main+0x756ff8` (`960x540` handheld / `1280x720` alt / `1440x810` docked), and adds
/// 9 independent live post-processing toggle stubs gated by bits `0..8` of `dm_fps_state + 0x3c`.
/// Sets `TR2_PATCHES` and `NO_FSTEP` so display-mode FPS caps remain active.
pub fn emit_trails_2nd_chapter(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let state = ctx.state_off as i64;
    // 1. Render scale stub at main+0x9728 (1 word: ldp w9, w8, [x8])
    // Note: s1 (1600.0f) and s2 (900.0f) are live here; use s3 and s4 as scratch.
    let res_site = 0x9728usize;
    ctx.site(res_site, "09214029", "frame step")?;
    let start = ctx.here();
    ctx.emit(0x2940_2109); // orig: ldp w9, w8, [x8]
    ctx.emit(asm::adrp(11, ctx.here(), state)?);
    for w in [
        0xbd40_1163, // ldr s3, [x11, #0x10]      DM_RENDER_SCALE
        0x1e20_2068, // fcmp s3, #0.0
        0x5400_024d, // b.le done (+18 insns)
        0x1e2e_1004, // fmov s4, #1.0
        0x1e24_2060, // fcmp s3, s4
        0x5400_01e0, // b.eq done (+15 insns)
        0x1e23_0124, // ucvtf s4, w9
        0x1e23_0884, // fmul s4, s4, s3
        0x1e39_0089, // fcvtzu w9, s4
        0x121e_7529, // and w9, w9, #~3
        0x5280_280c, // mov w12, #320
        0x6b0c_013f, // cmp w9, w12
        0x1a89_b189, // csel w9, w12, w9, lt
        0x1e23_0104, // ucvtf s4, w8
        0x1e23_0884, // fmul s4, s4, s3
        0x1e39_0088, // fcvtzu w8, s4
        0x121e_7508, // and w8, w8, #~3
        0x5280_168c, // mov w12, #180
        0x6b0c_011f, // cmp w8, w12
        0x1a88_b188, // csel w8, w12, w8, lt
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x972c)?);
    let br = asm::b(res_site as i64, start)?;
    ctx.put(
        res_site,
        &[br],
        "3D render scale = host DM_RENDER_SCALE (1.0 = original resolution)",
        "frame_step",
    )?;

    // 1b. Per-frame dynamic-res override at main+0x94f0 (1 word: fdiv s0, s0, s1)
    let drs_site = 0x94f0usize;
    ctx.site(drs_site, "0018211e", "frame step")?;
    let start_drs = ctx.here();
    ctx.emit(asm::adrp(10, ctx.here(), state)?);
    for w in [
        0xbd40_1142, // ldr s2, [x10, #0x10]      DM_RENDER_SCALE
        0x1e20_2048, // fcmp s2, #0.0
        0x5400_01ed, // b.le orig (+15 insns)
        0x1e2e_1003, // fmov s3, #1.0
        0x1e23_2040, // fcmp s2, s3
        0x5400_0180, // b.eq orig (+12 insns)
        0xb941_ea6a, // ldr w10, [x19, #0x1e8]    mode index in res_table
        0x7100_1d5f, // cmp w10, #7
        0x5400_0128, // b.hi orig (+9 insns)
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::adrp(11, ctx.here(), 0x75_6000)?);
    for w in [
        0x913f_e16b, // add x11, x11, #0xff8      res_table at main+0x756ff8
        0xd37d_f14a, // lsl x10, x10, #3
        0xb86a_696a, // ldr w10, [x11, x10]       res_table[idx].w
        0x1e23_0143, // ucvtf s3, w10
        0x1e22_0863, // fmul s3, s3, s2           base_w * scale
        0x1e21_1860, // fdiv s0, s3, s1           (base_w * scale) / s1 (1600.0)
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), 0x94f4)?);
    ctx.emit(0x1e21_1800); // orig: fdiv s0, s0, s1
    ctx.emit(asm::b(ctx.here(), 0x94f4)?);
    let br_drs = asm::b(drs_site as i64, start_drs)?;
    ctx.put(
        drs_site,
        &[br_drs],
        "3D dynamic-res scale = host DM_RENDER_SCALE (1.0 = original dynamic resolution)",
        "frame_step",
    )?;
    ctx.render_scale = 1;

    // 2. Independent per-effect post-processing skip stubs (bits 0..8 of dm_fps_state + 0x3c)
    emit_tr2_postfx_bit(
        ctx,
        0x36_8460,
        "a8011037",
        0x3710_0068,
        0,
        0x36_8494,
        0x36_8464,
        0x36_8464,
        "skip SSAO when DM_TR2_NO_SSAO=1 (engine white clear)",
        9,
    )?;
    emit_tr2_postfx_bit(
        ctx,
        0x36_8730,
        "682000b4",
        0xb400_0068,
        1,
        0x36_8b3c,
        0x36_8734,
        0x36_8b3c,
        "skip SSR when DM_TR2_NO_SSR=1",
        9,
    )?;
    emit_tr2_postfx_bit(
        ctx,
        0x36_93d0,
        "01020054",
        0x5400_0061,
        2,
        0x36_9410,
        0x36_93d4,
        0x36_9410,
        "skip DoF when DM_TR2_NO_DOF=1",
        9,
    )?;
    emit_tr2_postfx_bit(
        ctx,
        0x36_95f0,
        "c8055836",
        0x3658_0068,
        3,
        0x36_96a8,
        0x36_95f4,
        0x36_96a8,
        "skip Glow/Bloom when DM_TR2_NO_GLOW=1",
        9,
    )?;
    emit_tr2_postfx_bit(
        ctx,
        0x36_96a8,
        "e8037836",
        0x3678_0068,
        4,
        0x36_9724,
        0x36_96ac,
        0x36_9724,
        "skip God Rays when DM_TR2_NO_GODRAY=1",
        9,
    )?;
    emit_tr2_postfx_bit(
        ctx,
        0x36_972c,
        "c9020034",
        0x3400_0069,
        5,
        0x36_9784,
        0x36_9730,
        0x36_9784,
        "skip Motion Blur when DM_TR2_NO_MOTION_BLUR=1",
        10,
    )?;
    emit_tr2_postfx_bit(
        ctx,
        0x36_7840,
        "4801a836",
        0x36a8_0068,
        6,
        0x36_7868,
        0x36_7844,
        0x36_7868,
        "skip Volumetric Fog when DM_TR2_NO_FOG=1 (engine disabled path)",
        9,
    )?;
    emit_tr2_postfx_bit(
        ctx,
        0x36_9b10,
        "8801b836",
        0x36b8_0068,
        7,
        0x36_9b40,
        0x36_9b14,
        0x36_9b40,
        "skip SMAA when DM_TR2_NO_SMAA=1",
        9,
    )?;
    emit_tr2_postfx_bit(
        ctx,
        0x36_9b44,
        "c8018036",
        0x3680_0068,
        8,
        0x36_9b7c,
        0x36_9b48,
        0x36_9b7c,
        "skip FXAA when DM_TR2_NO_FXAA=1",
        9,
    )?;

    ctx.tr2_patches = 1;
    ctx.capabilities.insert("NO_FSTEP".to_owned());
    Ok(())
}
