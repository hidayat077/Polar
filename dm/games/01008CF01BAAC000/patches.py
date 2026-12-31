# The Legend of Zelda: Echoes of Wisdom (01008CF01BAAC000): the rewriter's patches of this game's own builds. dm/tools/patch_nso.py loads every profile's patches.py and applies those of a module's NSO build ID;
# CUTS, OBS and FRAME_STEP as described there ("Registered patches"). Patches of Nintendo SDK module builds are in dm/tools/sdk_patches.py
from nso_asm import ADRP, B


def frame_step(ctx):
    """Echoes of Wisdom 1.1.0 (v196608, main 9f221e1afa65ba5443e955158ab97da8):
    - DM_RENDER_SCALE (state +0x10, 0.5..1.0): fixes 3D render target width at floor((docked ? 1920 : 1280) * scale) & ~3
      (height = floor(w * 9/16) & ~3, min 320x180) at apply_resolution (main+0x2774870) while keeping the window/UI crop
      (SetLayerCrop in main+0x27743d0) sharp. 1.0 = bit-exact original dynamic resolution.
    - DM_EOW_NO_POSTFX (state +0x3c, 0/1): skips PostProcessBloom (0x2f), PostProcessSsao (0x30), PostProcessFastSsao (0x31),
      PostProcessDepthOfField/tilt-shift (0x32), PostProcessFxaa (0x36), and PostProcessSsr (0x38) at both
      PostProcessPass::render (main+0x27dbac0) and the render-graph pass executor (main+0x27e1ad4);
      keeps GrayScale (0x2d), ColorFilter (0x33), Fade (0x35), and Silhouette (0x37)."""
    here, emit, fs_site, fs_put, state = ctx.here, ctx.emit, ctx.site, ctx.put, ctx.state

    # 1. Render scale stub at apply_resolution entry (main+0x2774870, 1 word: sub sp, sp, #0x60)
    res_site = 0x2774870
    fs_site(res_site, 'ff8301d1')
    start = here()
    emit(ADRP(10, here(), state))
    for w in (
        0xbd401141,  # ldr s1, [x10, #0x10]      DM_RENDER_SCALE
        0x1e202028,  # fcmp s1, #0.0
        0x5400032d,  # b.le orig (+25 insns)
        0x1e2e1000,  # fmov s0, #1.0
        0x1e202020,  # fcmp s1, s0
        0x540002c0,  # b.eq orig (+22 insns)
        0x528ad50b,  # mov w11, #0x56a8          opmode offset
        0xb86b680b,  # ldr w11, [x0, x11]        1 = docked, 0 = handheld
        0x7100057f,  # cmp w11, #1
        0x5280f00a,  # mov w10, #1920
        0x5280a00b,  # mov w11, #1280
        0x1a8b0141,  # csel w1, w10, w11, eq
        0x1e220020,  # scvtf s0, w1
        0x1e210800,  # fmul s0, s0, s1
        0x1e380001,  # fcvtzs w1, s0
        0x121e7421,  # and w1, w1, #~3
        0x5280280b,  # mov w11, #320
        0x6b0b003f,  # cmp w1, w11
        0x1a81b161,  # csel w1, w11, w1, lt
        0x1e220020,  # scvtf s0, w1
        0x1e2c5001,  # fmov s1, #0.5625          9.0/16.0
        0x1e210800,  # fmul s0, s0, s1
        0x1e380002,  # fcvtzs w2, s0
        0x121e7442,  # and w2, w2, #~3
        0x5280168b,  # mov w11, #180
        0x6b0b005f,  # cmp w2, w11
        0x1a82b162,  # csel w2, w11, w2, lt
        0xd10183ff,  # orig: sub sp, sp, #0x60
    ):
        emit(w)
    emit(B(here(), 0x2774874))
    fs_put(res_site, [B(res_site, start)], '3D render scale = host DM_RENDER_SCALE (1.0 = original dynamic resolution)')
    ctx.render_scale = 1

    # 2. Optional post-processing disable stub at PostProcessPass::render (main+0x27dbac0, 1 word: cmp w8, #0x35)
    pfx_site = 0x27dbac0
    fs_site(pfx_site, '1fd50071')
    start2 = here()
    emit(ADRP(9, here(), state))
    for w in (
        0xb9403d29,  # ldr w9, [x9, #0x3c]       DM_EOW_NO_POSTFX
        0x340001a9,  # cbz w9, orig (+13 insns)
        0x7100bd1f,  # cmp w8, #0x2f             PostProcessBloom
        0x540001a0,  # b.eq skip (+13 insns)
        0x7100c11f,  # cmp w8, #0x30             PostProcessSsao
        0x54000160,  # b.eq skip (+11 insns)
        0x7100c51f,  # cmp w8, #0x31             PostProcessFastSsao
        0x54000120,  # b.eq skip (+9 insns)
        0x7100c91f,  # cmp w8, #0x32             PostProcessDepthOfField (incl. tilt-shift blur)
        0x540000e0,  # b.eq skip (+7 insns)
        0x7100d91f,  # cmp w8, #0x36             PostProcessFxaa
        0x540000a0,  # b.eq skip (+5 insns)
        0x7100e11f,  # cmp w8, #0x38             PostProcessSsr
        0x54000060,  # b.eq skip (+3 insns)
        0x7100d51f,  # orig: cmp w8, #0x35       PostProcessFade (original)
    ):
        emit(w)
    emit(B(here(), 0x27dbac4))
    emit(B(here(), 0x27dba90))  # skip
    fs_put(pfx_site, [B(pfx_site, start2)], 'skip Bloom/SSAO/FastSSAO/DoF/FXAA/SSR when DM_EOW_NO_POSTFX=1')

    # 3. Render-graph pass executor skip stub at main+0x27e1ad4 (1 word: ldrb w8, [x19, #9])
    # EoW dispatches PostProcess* passes (including DoF/tilt-shift) through this wrapper, bypassing main+0x27dbac0.
    rg_site = 0x27e1ad4
    fs_site(rg_site, '68264039')
    start3 = here()
    emit(ADRP(9, here(), state))
    for w in (
        0xb9403d29,  # ldr w9, [x9, #0x3c]       DM_EOW_NO_POSTFX
        0x340001c9,  # cbz w9, orig (+14 insns)
        0x39402268,  # ldrb w8, [x19, #8]        pass->type
        0x7100bd1f,  # cmp w8, #0x2f             PostProcessBloom
        0x540001a0,  # b.eq skip (+13 insns)
        0x7100c11f,  # cmp w8, #0x30             PostProcessSsao
        0x54000160,  # b.eq skip (+11 insns)
        0x7100c51f,  # cmp w8, #0x31             PostProcessFastSsao
        0x54000120,  # b.eq skip (+9 insns)
        0x7100c91f,  # cmp w8, #0x32             PostProcessDepthOfField (incl. tilt-shift blur)
        0x540000e0,  # b.eq skip (+7 insns)
        0x7100d91f,  # cmp w8, #0x36             PostProcessFxaa
        0x540000a0,  # b.eq skip (+5 insns)
        0x7100e11f,  # cmp w8, #0x38             PostProcessSsr
        0x54000060,  # b.eq skip (+3 insns)
        0x39402668,  # orig: ldrb w8, [x19, #9]  pass->enabled
    ):
        emit(w)
    emit(B(here(), 0x27e1ad8))
    emit(B(here(), 0x27e1b9c))  # skip (same epilogue as !pass->enabled)
    fs_put(rg_site, [B(rg_site, start3)], 'skip Bloom/SSAO/FastSSAO/DoF/FXAA/SSR in render-graph node when DM_EOW_NO_POSTFX=1')
    ctx.eow_patches = 1


FRAME_STEP = {'9f221e1afa65ba5443e955158ab97da8': frame_step}

# How general each patch is and could be (dm/tools/docs_patches.py "Binding", listed in docs/agents/game-patches.md)
BINDING = [
    {'what': '3D render scale override (DM_RENDER_SCALE) in apply_resolution (main+0x2774870)', 'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': "scales Echoes of Wisdom's internal 3D render target size while keeping the window crop sharp",
     'checked': 'disassembled main+0x27743d0, +0x2774870, +0x27ef490, and +0x2752e84 in 1.1.0 main 9f221e1afa65ba5443e955158ab97da8; on-device check pending'},
    {'what': 'optional post-processing toggle (DM_EOW_NO_POSTFX) in PostProcessPass::render (main+0x27dbac0) and render-graph node (main+0x27e1ad4)', 'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': 'skips Bloom (0x2f), SSAO (0x30), FastSSAO (0x31), DoF/tilt-shift (0x32), FXAA (0x36), and SSR (0x38) while keeping GrayScale/ColorFilter/Fade/Silhouette',
     'checked': 'disassembled all PostProcess* ctors, vtables, PostProcessPass::render (+0x27dba60..+0x27dc080), and render-graph executor (+0x27e1ab8..+0x27e1bac) in 1.1.0 main 9f221e1afa65ba5443e955158ab97da8; on-device check pending'},
]
