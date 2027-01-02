# The Legend of Zelda: Echoes of Wisdom (01008CF01BAAC000): the rewriter's patches of this game's own builds. dm/tools/patch_nso.py loads every profile's patches.py and applies those of a module's NSO build ID;
# CUTS, OBS and FRAME_STEP as described there ("Registered patches"). Patches of Nintendo SDK module builds are in dm/tools/sdk_patches.py
from nso_asm import ADRP, B


def frame_step(ctx):
    """Echoes of Wisdom 1.1.0 (v196608, main 9f221e1afa65ba5443e955158ab97da8):
    - DM_RENDER_SCALE (state +0x10, 0.5..1.0): fixes 3D render target width at floor((docked ? 1920 : 1280) * scale) & ~3
      (height = floor(w * 9/16) & ~3, min 320x180) at apply_resolution (main+0x2774870) while keeping the window/UI crop
      (SetLayerCrop in main+0x27743d0) sharp. 1.0 = bit-exact original dynamic resolution.
    - Per-effect live graphics toggles in state +0x3c bitmask (or DM_EOW_NO_POSTFX=1 for all 5 bits):
      - bit 0 (DM_EOW_NO_DOF): returns early from PostProcessDepthOfField::render (main+0x27bb310) so the render-graph
        worker still runs BeginRecording/EndRecording with a valid empty command buffer for clean live ON/OFF toggling.
      - bit 1 (DM_EOW_NO_BLOOM): skips PostProcessBloom (0x2f) in PostProcessPass::render (main+0x27dbac0).
      - bit 2 (DM_EOW_NO_SSAO): takes PostProcessSsao::render's native disabled path (main+0x27c1b5c -> +0x27c1cf8,
        clearing the SSAO target to white {1,1,1,1} so lit 3D geometry stays bright) and skips PostProcessFastSsao (0x31)
        in PostProcessPass::render (main+0x27dbac0).
      - bit 3 (DM_EOW_NO_FXAA): skips PostProcessFxaa (0x36) in PostProcessPass::render (main+0x27dbac0).
      - bit 4 (DM_EOW_NO_SSR): takes PostProcessSsr::render's native disabled path (main+0x27c3abc -> +0x27c3acc,
        clearing the reflection buffer to {0,0,0,1} without raymarching while still drawing reflective geometry).
      Keeps GrayScale (0x2d), ColorFilter (0x33), Fade (0x35), and Silhouette (0x37) intact."""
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

    # 2. Per-effect PostProcessPass::render filter at main+0x27dbac0 (1 word: cmp w8, #0x35)
    # Bit 1 = Bloom (0x2f), bit 2 = FastSSAO (0x31), bit 3 = FXAA (0x36).
    pfx_site = 0x27dbac0
    fs_site(pfx_site, '1fd50071')
    start2 = here()
    emit(ADRP(9, here(), state))
    for w in (
        0xb9403d29,  # ldr w9, [x9, #0x3c]       EoW graphics bitmask
        0x34000149,  # cbz w9, orig (+10 insns)
        0x7100bd1f,  # cmp w8, #0x2f             PostProcessBloom
        0x54000041,  # b.ne +2
        0x37080129,  # tbnz w9, #1, skip (+9)    DM_EOW_NO_BLOOM
        0x7100c51f,  # cmp w8, #0x31             PostProcessFastSsao
        0x54000041,  # b.ne +2
        0x371000c9,  # tbnz w9, #2, skip (+6)    DM_EOW_NO_SSAO
        0x7100d91f,  # cmp w8, #0x36             PostProcessFxaa
        0x54000041,  # b.ne +2
        0x37180069,  # tbnz w9, #3, skip (+3)    DM_EOW_NO_FXAA
        0x7100d51f,  # orig: cmp w8, #0x35       PostProcessFade (original)
    ):
        emit(w)
    emit(B(here(), 0x27dbac4))
    emit(B(here(), 0x27dba90))  # skip
    fs_put(pfx_site, [B(pfx_site, start2)], 'skip Bloom (bit 1), FastSSAO (bit 2), and FXAA (bit 3) in PostProcessPass::render')

    # 3. PostProcessDepthOfField::render early return at main+0x27bb310 (1 word: sub sp, sp, #0xf0)
    # Runs inside the render-graph worker (main+0x27e1ab8) between BeginRecording and EndRecording so live toggling
    # overwrites pass->cmdbufs[frameIdx] cleanly every frame instead of leaving stale or zero command handles.
    dof_site = 0x27bb310
    fs_site(dof_site, 'ffc303d1')
    start3 = here()
    emit(ADRP(9, here(), state))
    for w in (
        0xb9403d29,  # ldr w9, [x9, #0x3c]       EoW graphics bitmask
        0x36000049,  # tbz w9, #0, orig (+2)     bit 0 = DM_EOW_NO_DOF
        0xd65f03c0,  # ret
        0xd103c3ff,  # orig: sub sp, sp, #0xf0
    ):
        emit(w)
    emit(B(here(), 0x27bb314))
    fs_put(dof_site, [B(dof_site, start3)], 'skip PostProcessDepthOfField::render when DM_EOW_NO_DOF=1 (bit 0)')

    # 4. PostProcessSsao::render native disabled path at main+0x27c1b5c (1 word: ldrb w8, [x21, #0x818])
    # Branches to main+0x27c1cf8 (the engine's !ssao->enabled path) which clears the SSAO target to white {1,1,1,1}
    # with 0 draws so opaque 3D lighting stays bright and the worker command buffer stays valid on live toggle.
    ssao_site = 0x27c1b5c
    fs_site(ssao_site, 'a8626039')
    start4 = here()
    emit(ADRP(9, here(), state))
    for w in (
        0xb9403d29,  # ldr w9, [x9, #0x3c]       EoW graphics bitmask
        0x37100069,  # tbnz w9, #2, disabled (+3) bit 2 = DM_EOW_NO_SSAO
        0x396062a8,  # orig: ldrb w8, [x21, #0x818]
    ):
        emit(w)
    emit(B(here(), 0x27c1b60))
    emit(B(here(), 0x27c1cf8))  # disabled: ClearColor(ssaoRT, white)
    fs_put(ssao_site, [B(ssao_site, start4)], 'use PostProcessSsao native white-clear disabled path when DM_EOW_NO_SSAO=1 (bit 2)')

    # 5. PostProcessSsr::render native disabled path at main+0x27c3abc (1 word: ldrb w8, [x21, #0x480])
    # Branches to main+0x27c3acc (the engine's !ssr->enabled path) which clears the SSR reflection buffer to {0,0,0,1}
    # without raymarching while still drawing reflective geometry in main+0x27c4304..+0x27c44f8.
    ssr_site = 0x27c3abc
    fs_site(ssr_site, 'a8025239')
    start5 = here()
    emit(ADRP(9, here(), state))
    for w in (
        0xb9403d29,  # ldr w9, [x9, #0x3c]       EoW graphics bitmask
        0x37200069,  # tbnz w9, #4, disabled (+3) bit 4 = DM_EOW_NO_SSR
        0x395202a8,  # orig: ldrb w8, [x21, #0x480]
    ):
        emit(w)
    emit(B(here(), 0x27c3ac0))
    emit(B(here(), 0x27c3acc))  # disabled: ClearColor(ssrRT, {0,0,0,1})
    fs_put(ssr_site, [B(ssr_site, start5)], 'use PostProcessSsr native disabled path when DM_EOW_NO_SSR=1 (bit 4)')
    ctx.eow_patches = 1


FRAME_STEP = {'9f221e1afa65ba5443e955158ab97da8': frame_step}

# How general each patch is and could be (dm/tools/docs_patches.py "Binding", listed in docs/agents/game-patches.md)
BINDING = [
    {'what': '3D render scale override (DM_RENDER_SCALE) in apply_resolution (main+0x2774870)', 'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': "scales Echoes of Wisdom's internal 3D render target size while keeping the window crop sharp",
     'checked': 'disassembled main+0x27743d0, +0x2774870, +0x27ef490, and +0x2752e84 in 1.1.0 main 9f221e1afa65ba5443e955158ab97da8; on-device check pending'},
    {'what': 'optional live graphics toggles (DM_EOW_NO_DOF, DM_EOW_NO_BLOOM, DM_EOW_NO_SSAO, DM_EOW_NO_FXAA, DM_EOW_NO_SSR)', 'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': 'five independent live toggles in dm_fps_state +0x3c for DoF/tilt-shift (+0x27bb310), Bloom/FastSSAO/FXAA (+0x27dbac0), SSAO native white-clear (+0x27c1b5c -> +0x27c1cf8), and SSR native clear (+0x27c3abc -> +0x27c3acc) while keeping GrayScale/ColorFilter/Fade/Silhouette and valid worker command buffers',
     'checked': 'disassembled PostProcessPass::render (+0x27dba40), PostProcessDepthOfField::render (+0x27bb310), PostProcessSsao::render (+0x27c1b20..+0x27c1fdc), PostProcessSsr::render (+0x27c3a70..+0x27c451c), and render-graph worker (+0x27e1ab8) in 1.1.0 main 9f221e1afa65ba5443e955158ab97da8; on-device check pending'},
]
