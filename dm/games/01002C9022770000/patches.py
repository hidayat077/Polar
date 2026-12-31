# Trails in the Sky 1st Chapter (01002C9022770000): the rewriter's patches of this game's own builds. dm/tools/patch_nso.py loads every profile's patches.py and applies those of a module's NSO build ID;
# CUTS, OBS and FRAME_STEP as described there ("Registered patches"). Patches of Nintendo SDK module builds are in dm/tools/sdk_patches.py
from nso_asm import ADRP, B


def _emit_postfx_cond(ctx, site, orig_hex, rebased_orig_word, taken_tgt, fall_tgt, skip_tgt, why, scratch=9):
    """Emit a 1-word branch stub for a conditional branch: if dm_fps_state+0x3c != 0 jump to skip_tgt;
    else run rebased_orig_word (whose branch target is +3 insns -> taken_tgt) or fall through to fall_tgt."""
    ctx.site(site, orig_hex)
    start = ctx.here()
    ctx.emit(ADRP(scratch, ctx.here(), ctx.state))
    ctx.emit(0xb9403c00 | (scratch << 5) | scratch)  # ldr wS, [xS, #0x3c]   DM_TR1_NO_POSTFX
    ctx.emit(0x35000060 | scratch)                   # cbnz wS, skip (+3 insns)
    ctx.emit(rebased_orig_word)                      # taken -> +3 insns
    ctx.emit(B(ctx.here(), fall_tgt))
    ctx.emit(B(ctx.here(), skip_tgt))
    ctx.emit(B(ctx.here(), taken_tgt))
    ctx.put(site, [B(site, start)], why)


def frame_step(ctx):
    """Trails in the Sky 1st Chapter 1.0.8 (v458752, main 4cabd528adbc28e8f35ec047c0abc4cd):
    - DM_RENDER_SCALE (state +0x10, 0.5..1.0): scales the game's chosen 3D render target size at both the
      mode/init path (main+0x87cc) and the per-frame dynamic-resolution path (main+0x8620, which otherwise
      overwrites main+0x87cc on every frame) relative to 960x540 handheld / 1440x810 docked while keeping
      the window/UI crop (SetLayerCrop) sharp. 1.0 = bit-exact original dynamic resolution.
    - DM_TR1_NO_POSTFX (state +0x3c, 0/1): skips SSAO (main+0x2e55f8, engine white clear), SSR (main+0x2e58e0),
      Volumetric Fog (main+0x2e5be8), DoF (main+0x2e63c0), Glow/Bloom + God Rays (main+0x2e6558),
      Motion Blur (main+0x2e6644), TAA (main+0x2e6798), and SMAA + FXAA (main+0x2e6988);
      keeps ToneMap, ColorCorrect, Deferred shading/shadows, Outline, Sky, and UI."""
    here, emit, fs_site, fs_put, state = ctx.here, ctx.emit, ctx.site, ctx.put, ctx.state

    # 1. Render scale stub at main+0x87cc (1 word: ldp w10, w9, [x9])
    res_site = 0x87cc
    fs_site(res_site, '2a254029')
    start = here()
    emit(0x2940252a)  # orig: ldp w10, w9, [x9]
    emit(ADRP(11, here(), state))
    for w in (
        0xbd401162,  # ldr s2, [x11, #0x10]      DM_RENDER_SCALE
        0x1e202048,  # fcmp s2, #0.0
        0x5400024d,  # b.le done (+18 insns)
        0x1e2e1003,  # fmov s3, #1.0
        0x1e232040,  # fcmp s2, s3
        0x540001e0,  # b.eq done (+15 insns)
        0x1e230143,  # ucvtf s3, w10
        0x1e220863,  # fmul s3, s3, s2
        0x1e39006a,  # fcvtzu w10, s3
        0x121e754a,  # and w10, w10, #~3
        0x5280280c,  # mov w12, #320
        0x6b0c015f,  # cmp w10, w12
        0x1a8ab18a,  # csel w10, w12, w10, lt
        0x1e230123,  # ucvtf s3, w9
        0x1e220863,  # fmul s3, s3, s2
        0x1e390069,  # fcvtzu w9, s3
        0x121e7529,  # and w9, w9, #~3
        0x5280168c,  # mov w12, #180
        0x6b0c013f,  # cmp w9, w12
        0x1a89b189,  # csel w9, w12, w9, lt
    ):
        emit(w)
    emit(B(here(), 0x87d0))
    fs_put(res_site, [B(res_site, start)], '3D render scale = host DM_RENDER_SCALE (1.0 = original resolution)')

    # 1b. Per-frame dynamic-res override at main+0x8620 (1 word: fdiv s0, s0, s1)
    # Without this, the per-frame path (0x8604..0x8650 -> 0x8710 -> 0x8750 early return) overwrites 0x87cc every frame.
    drs_site = 0x8620
    fs_site(drs_site, '0018211e')
    start_drs = here()
    emit(ADRP(10, here(), state))
    for w in (
        0xbd401142,  # ldr s2, [x10, #0x10]      DM_RENDER_SCALE
        0x1e202048,  # fcmp s2, #0.0
        0x540001cd,  # b.le orig (+14 insns)
        0x1e2e1003,  # fmov s3, #1.0
        0x1e232040,  # fcmp s2, s3
        0x54000160,  # b.eq orig (+11 insns)
    ):
        emit(w)
    emit(ADRP(10, here(), 0x727000))
    for w in (
        0xb948214a,  # ldr w10, [x10, #0x820]    opmode (1 = docked, 0 = handheld)
        0x7100055f,  # cmp w10, #1
        0x5280b40a,  # mov w10, #1440            docked base_w
        0x5280780b,  # mov w11, #960             handheld base_w
        0x1a8b014a,  # csel w10, w10, w11, eq
        0x1e230143,  # ucvtf s3, w10
        0x1e220863,  # fmul s3, s3, s2           base_w * scale
        0x1e211860,  # fdiv s0, s3, s1           (base_w * scale) / s1 (1600.0)
    ):
        emit(w)
    emit(B(here(), 0x8624))
    emit(0x1e211800)  # orig: fdiv s0, s0, s1
    emit(B(here(), 0x8624))
    fs_put(drs_site, [B(drs_site, start_drs)], '3D dynamic-res scale = host DM_RENDER_SCALE (1.0 = original dynamic resolution)')
    ctx.render_scale = 1

    # 2. Optional post-processing skip stubs (all gated by dm_fps_state +0x3c = DM_TR1_NO_POSTFX)
    # SSAO: tbnz w8, #2, #0x2e562c (skip -> 0x2e55fc engine white clear)
    _emit_postfx_cond(ctx, 0x2e55f8, 'a8011037', 0x37100068, 0x2e562c, 0x2e55fc, 0x2e55fc, 'skip SSAO when DM_TR1_NO_POSTFX=1 (engine white clear)')
    # SSR: cbz x8, #0x2e5bd4 (skip -> 0x2e5bd4)
    _emit_postfx_cond(ctx, 0x2e58e0, 'a81700b4', 0xb4000068, 0x2e5bd4, 0x2e58e4, 0x2e5bd4, 'skip SSR when DM_TR1_NO_POSTFX=1')
    # Volumetric Fog: tbz w8, #0x15, #0x2e5c64 (skip -> 0x2e5c64)
    _emit_postfx_cond(ctx, 0x2e5be8, 'e803a836', 0x36a80068, 0x2e5c64, 0x2e5bec, 0x2e5c64, 'skip Volumetric Fog when DM_TR1_NO_POSTFX=1')
    # DoF: b.ne #0x2e63f4 (NZCV preserved by adrp/ldr/cbnz; skip -> 0x2e63f4)
    _emit_postfx_cond(ctx, 0x2e63c0, 'a1010054', 0x54000061, 0x2e63f4, 0x2e63c4, 0x2e63f4, 'skip DoF when DM_TR1_NO_POSTFX=1')
    # Glow/Bloom + God Rays: tbz w8, #0xb, #0x2e65c4 (skip -> 0x2e663c bypasses both)
    _emit_postfx_cond(ctx, 0x2e6558, '68035836', 0x36580068, 0x2e65c4, 0x2e655c, 0x2e663c, 'skip Glow/Bloom and God Rays when DM_TR1_NO_POSTFX=1')
    # Motion Blur: cbz w9, #0x2e669c (w9 is live; use scratch x10)
    _emit_postfx_cond(ctx, 0x2e6644, 'c9020034', 0x34000069, 0x2e669c, 0x2e6648, 0x2e669c, 'skip Motion Blur when DM_TR1_NO_POSTFX=1', scratch=10)
    # TAA: tbz w8, #0x18, #0x2e67cc (skip -> 0x2e67cc)
    _emit_postfx_cond(ctx, 0x2e6798, 'a801c036', 0x36c00068, 0x2e67cc, 0x2e679c, 0x2e67cc, 'skip TAA when DM_TR1_NO_POSTFX=1')
    # SMAA + FXAA: cbz x0, #0x2e69ac (skip -> 0x2e69e4 bypasses both)
    _emit_postfx_cond(ctx, 0x2e6988, '200100b4', 0xb4000060, 0x2e69ac, 0x2e698c, 0x2e69e4, 'skip SMAA and FXAA when DM_TR1_NO_POSTFX=1')
    ctx.tr1_patches = 1


FRAME_STEP = {'4cabd528adbc28e8f35ec047c0abc4cd': frame_step}

# How general each patch is and could be (dm/tools/docs_patches.py "Binding", listed in docs/agents/game-patches.md)
BINDING = [
    {'what': '3D render scale override (DM_RENDER_SCALE) at main+0x87cc and main+0x8620', 'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': "scales Trails in the Sky 1st Chapter's internal 3D render target size on both init/mode-change and per-frame dynamic-res updates while keeping the window crop sharp",
     'checked': 'disassembled main+0x8604..+0x8828 in 1.0.8 main 4cabd528adbc28e8f35ec047c0abc4cd; verified on device (RMX3371, exp@c404e42: 55-56 fps at 0.75x PostFX on, 60.0 fps at 0.50x NoPostFX)'},
    {'what': 'optional post-processing toggle (DM_TR1_NO_POSTFX) in frame renderer (main+0x2e55f8..+0x2e6988)', 'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': 'skips SSAO, SSR, Volumetric Fog, DoF, Glow/Bloom, God Rays, Motion Blur, TAA, SMAA, and FXAA while keeping ToneMap/ColorCorrect/Deferred/Outline/UI',
     'checked': 'disassembled all debug-marked post-processing guards and skip targets in 1.0.8 main 4cabd528adbc28e8f35ec047c0abc4cd; live toggle verified on device (RMX3371, exp@c404e42)'},
]
