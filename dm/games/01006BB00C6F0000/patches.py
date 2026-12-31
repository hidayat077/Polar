# The Legend of Zelda: Link's Awakening (01006BB00C6F0000): the rewriter's patches of this game's own builds. dm/tools/patch_nso.py loads every profile's patches.py and applies those of a module's NSO build ID;
# CUTS, OBS and FRAME_STEP as described there ("Registered patches"). Patches of Nintendo SDK module builds are in dm/tools/sdk_patches.py
CUTS = {
  # The Legend of Zelda: Link's Awakening 1.1.0 (v131072) main: the physics step (main+0x15730, main thread) rebuilds each world's PhysX completion task in place
  # (a PxLightCpuTask at world+0xc8) and passes it to simulate. A worker runs it (main+0x10ccf80: fetchResults, world+0x1d8 done = 1, notify, unlock) and then calls its
  # release (main+0x10cd070), which calls the task's own destructor: vtable back to the PxLightCpuTask base, mTm = 0 (main+0x10cced0). At 30 fps the game steps twice
  # per frame (step, wait, step, wait); the unlock hands the world's mutex to the woken main thread, and when the worker is descheduled there the main thread's
  # next step rebuilds the task before the late destructor runs, which then wipes the new task. The next simulation's NpSceneCompletion::release reads its mTm = 0:
  # crash at main+0x10ccf28 (lr main+0x13c236c; seen on the iPhone and in 2 of 5 Mac runs, in every Mac run under CPU load). The workers can run on other cores:
  # unlock does not protect their later destructor writes. Actual-instruction replay confirms the guest lifetime race. The release becomes a plain ret: the destructor only resets the vtable and mTm (no resources), the step rebuilds every field, and this
  # release is used by this one vtable (main+0x1c51308 slot 7) only
  '909e904af78ac1b8deefe97ab2ccdb51': [
    (0x10cd070, '080040f9', 'c0035fd6', 'physics completion task release (calls its own destructor): ldr x8,[x0] → ret (no longer destroyed; the step function rebuilds it in place every step)'),
  ],
}

# How general each patch is and could be (dm/tools/docs_patches.py "Binding", listed in docs/agents/game-patches.md): what, its binding now, the loosest it could have (goal),
# purpose, why; blocked or kept: why the gap stays open (cannot close yet, or left open on purpose); checked: what was checked on game files (else a judgement)
from nso_asm import ADRP, B, NOP

def frame_step(ctx):
    """Link's Awakening 1.1.0 (v131072, main 909e904af78ac1b8deefe97ab2ccdb51):
    - DM_RENDER_SCALE (state +0x10, 0.5..1.0): fixes 3D render target height at floor((docked ? 1080 : 720) * scale) & ~3
      (width = floor(h * 16/9) & ~3) inside main+0x1023ce0 while keeping window/UI crop sharp. 1.0 = bit-exact original.
    - DM_LA_NO_POSTFX (state +0x3c, 0/1): skips PostProcessBloom (0x22), PostProcessSsao (0x23), PostProcessFastSsao (0x24),
      PostProcessDepthOfField/tilt-shift (0x25), and PostProcessFxaa (0x28) in PostProcessPass::render (main+0x1006724);
      keeps GrayScale (0x20), ColorFilter (0x26), and Fade (0x27)."""
    here, emit, fs_site, fs_put, state = ctx.here, ctx.emit, ctx.site, ctx.put, ctx.state

    # 1. Render scale stub at main+0x1023d38 (5 words: adrp x10,#0x16af000; scvtf s0,w8; ldr s1,[x10,#0xba4]; fmul s0,s0,s1; fcvtzs w10,s0)
    res_site = 0x1023d38
    fs_site(res_site, '6a3400900001221e41a54bbd0008211e0a00381e')
    start = here()
    emit(ADRP(10, here(), state))
    for w in (
        0xbd401141,  # ldr s1, [x10, #0x10]      DM_RENDER_SCALE
        0x1e202028,  # fcmp s1, #0.0
        0x5400030d,  # b.le orig (+24 insns)
        0x1e2e1000,  # fmov s0, #1.0
        0x1e202020,  # fcmp s1, s0
        0x540002a0,  # b.eq orig (+21 insns)
        0x528ad50b,  # mov w11, #0x56a8          opmode offset
        0xb86b6aab,  # ldr w11, [x21, x11]       1 = docked, 0 = handheld
        0x7100057f,  # cmp w11, #1
        0x5280870a,  # mov w10, #1080
        0x52805a0b,  # mov w11, #720
        0x1a8b0148,  # csel w8, w10, w11, eq
        0x1e220100,  # scvtf s0, w8
        0x1e210800,  # fmul s0, s0, s1
        0x1e380008,  # fcvtzs w8, s0
        0x121e7508,  # and w8, w8, #~3
        0x5280168b,  # mov w11, #180
        0x6b0b011f,  # cmp w8, w11
        0x1a88b168,  # csel w8, w11, w8, lt
    ):
        emit(w)
    emit(ADRP(10, here(), 0x16af000))
    for w in (
        0x1e220100,  # scvtf s0, w8
        0xbd4ba541,  # ldr s1, [x10, #0xba4]     16.0/9.0
        0x1e210800,  # fmul s0, s0, s1
        0x1e38000a,  # fcvtzs w10, s0
        0x121e754a,  # and w10, w10, #~3
    ):
        emit(w)
    emit(B(here(), 0x1023d4c))
    # orig:
    emit(ADRP(10, here(), 0x16af000))
    for w in (
        0x1e220100,  # scvtf s0, w8
        0xbd4ba541,  # ldr s1, [x10, #0xba4]
        0x1e210800,  # fmul s0, s0, s1
        0x1e38000a,  # fcvtzs w10, s0
    ):
        emit(w)
    emit(B(here(), 0x1023d4c))
    fs_put(res_site, [B(res_site, start), NOP, NOP, NOP, NOP], '3D render scale = host DM_RENDER_SCALE (1.0 = original dynamic resolution)')
    ctx.render_scale = 1

    # 2. Optional post-processing disable stub at main+0x1006724 (1 word: cmp w8, #0x27)
    pfx_site = 0x1006724
    fs_site(pfx_site, '1f9d0071')
    start2 = here()
    emit(ADRP(9, here(), state))
    for w in (
        0xb9403d2a,  # ldr w10, [x9, #0x3c]      DM_LA_NO_POSTFX
        0x3400016a,  # cbz w10, orig (+11 insns)
        0x7100891f,  # cmp w8, #0x22             PostProcessBloom
        0x54000160,  # b.eq skip (+11 insns)
        0x71008d1f,  # cmp w8, #0x23             PostProcessSsao
        0x54000120,  # b.eq skip (+9 insns)
        0x7100911f,  # cmp w8, #0x24             PostProcessFastSsao
        0x540000e0,  # b.eq skip (+7 insns)
        0x7100951f,  # cmp w8, #0x25             PostProcessDepthOfField (incl. tilt-shift blur)
        0x540000a0,  # b.eq skip (+5 insns)
        0x7100a11f,  # cmp w8, #0x28             PostProcessFxaa
        0x54000060,  # b.eq skip (+3 insns)
        0x71009d1f,  # orig: cmp w8, #0x27       PostProcessFade (original)
    ):
        emit(w)
    emit(B(here(), 0x1006728))
    emit(B(here(), 0x1006754))  # skip
    fs_put(pfx_site, [B(pfx_site, start2)], 'skip Bloom/SSAO/FastSSAO/DoF/FXAA when DM_LA_NO_POSTFX=1')
    ctx.la_patches = 1

FRAME_STEP = {'909e904af78ac1b8deefe97ab2ccdb51': frame_step}

BINDING = [
    {'what': 'PhysX completion task release', 'now': 'build', 'goal': 'game', 'purpose': 'race',
     'why': "a lifetime race in the game's own completion task (its release slot serves this one vtable)"},
    {'what': '3D render scale override (DM_RENDER_SCALE) in set_res_level (main+0x1023d38)', 'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': "scales Link's Awakening's internal 3D render target size while keeping the window crop sharp",
     'checked': 'disassembled main+0x1023730, +0x10238c0, +0x1023ce0 in 1.1.0 main 909e904af78ac1b8deefe97ab2ccdb51; on-device check pending'},
    {'what': 'optional post-processing toggle (DM_LA_NO_POSTFX) in PostProcessPass::render (main+0x1006724)', 'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': 'skips Bloom (0x22), SSAO (0x23), FastSSAO (0x24), DoF/tilt-shift (0x25), and FXAA (0x28) while keeping GrayScale/ColorFilter/Fade',
     'checked': 'disassembled all PostProcess* ctors, vtables, and PostProcessPass::render (+0x10066a0..+0x1006760) in 1.1.0 main 909e904af78ac1b8deefe97ab2ccdb51; on-device check pending'},
]
