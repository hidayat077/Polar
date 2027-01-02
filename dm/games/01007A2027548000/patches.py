# Trails in the Sky 2nd Chapter (01007A2027548000): the rewriter's patches of this game's own builds. dm/tools/patch_nso.py loads every profile's patches.py and applies those of a module's NSO build ID;
# CUTS, OBS and FRAME_STEP as described there ("Registered patches"). Patches of Nintendo SDK module builds are in dm/tools/sdk_patches.py
from nso_asm import ADRP, B


def frame_step(ctx):
    """Trails in the Sky 2nd Chapter 1.0.5 (v458752, main 8e4e0e0b4d5d763c5c18efb5a6310fe4):
    - DM_RENDER_SCALE (state +0x10, 0.5..1.0): scales the game's chosen 3D render target size at both the
      mode/init path (main+0x9728) and the per-frame dynamic-resolution path (main+0x94f0, which otherwise
      overwrites main+0x9728 on every frame) relative to the active resolution table entry at main+0x756ff8
      (960x540 handheld / 1280x720 alt / 1440x810 docked) while keeping HUD/UI sharp.
      1.0 = bit-exact original dynamic resolution.
    - Sets NO_FSTEP so display-mode FPS caps (fps_target 60 / present_interval display) remain active."""
    here, emit, fs_site, fs_put, state = ctx.here, ctx.emit, ctx.site, ctx.put, ctx.state

    # 1. Render scale stub at main+0x9728 (1 word: ldp w9, w8, [x8])
    # Note: s1 (1600.0f) and s2 (900.0f) are live here; use s3 and s4 as scratch.
    res_site = 0x9728
    fs_site(res_site, '09214029')
    start = here()
    emit(0x29402109)  # orig: ldp w9, w8, [x8]
    emit(ADRP(11, here(), state))
    for w in (
        0xbd401163,  # ldr s3, [x11, #0x10]      DM_RENDER_SCALE
        0x1e202068,  # fcmp s3, #0.0
        0x5400024d,  # b.le done (+18 insns)
        0x1e2e1004,  # fmov s4, #1.0
        0x1e242060,  # fcmp s3, s4
        0x540001e0,  # b.eq done (+15 insns)
        0x1e230124,  # ucvtf s4, w9
        0x1e230884,  # fmul s4, s4, s3
        0x1e390089,  # fcvtzu w9, s4
        0x121e7529,  # and w9, w9, #~3
        0x5280280c,  # mov w12, #320
        0x6b0c013f,  # cmp w9, w12
        0x1a89b189,  # csel w9, w12, w9, lt
        0x1e230104,  # ucvtf s4, w8
        0x1e230884,  # fmul s4, s4, s3
        0x1e390088,  # fcvtzu w8, s4
        0x121e7508,  # and w8, w8, #~3
        0x5280168c,  # mov w12, #180
        0x6b0c011f,  # cmp w8, w12
        0x1a88b188,  # csel w8, w12, w8, lt
    ):
        emit(w)
    emit(B(here(), 0x972c))
    fs_put(res_site, [B(res_site, start)], '3D render scale = host DM_RENDER_SCALE (1.0 = original resolution)')

    # 1b. Per-frame dynamic-res override at main+0x94f0 (1 word: fdiv s0, s0, s1)
    # Without this, the per-frame path overwrites main+0x9728 every frame.
    # Reads the active mode table index from [x19, #0x1e8] and looks up base_w in main+0x756ff8.
    drs_site = 0x94f0
    fs_site(drs_site, '0018211e')
    start_drs = here()
    emit(ADRP(10, here(), state))
    for w in (
        0xbd401142,  # ldr s2, [x10, #0x10]      DM_RENDER_SCALE
        0x1e202048,  # fcmp s2, #0.0
        0x540001ed,  # b.le orig (+15 insns)
        0x1e2e1003,  # fmov s3, #1.0
        0x1e232040,  # fcmp s2, s3
        0x54000180,  # b.eq orig (+12 insns)
        0xb941ea6a,  # ldr w10, [x19, #0x1e8]    mode index in res_table (2=960, 3=1280, 4=1440)
        0x71001d5f,  # cmp w10, #7
        0x54000128,  # b.hi orig (+9 insns)
    ):
        emit(w)
    emit(ADRP(11, here(), 0x756000))
    for w in (
        0x913fe16b,  # add x11, x11, #0xff8      res_table at main+0x756ff8
        0xd37df14a,  # lsl x10, x10, #3
        0xb86a696a,  # ldr w10, [x11, x10]       res_table[idx].w
        0x1e230143,  # ucvtf s3, w10
        0x1e220863,  # fmul s3, s3, s2           base_w * scale
        0x1e211860,  # fdiv s0, s3, s1           (base_w * scale) / s1 (1600.0)
    ):
        emit(w)
    emit(B(here(), 0x94f4))
    emit(0x1e211800)  # orig: fdiv s0, s0, s1
    emit(B(here(), 0x94f4))
    fs_put(drs_site, [B(drs_site, start_drs)], '3D dynamic-res scale = host DM_RENDER_SCALE (1.0 = original dynamic resolution)')
    ctx.render_scale = 1
    ctx.capabilities.add('NO_FSTEP')


FRAME_STEP = {'8e4e0e0b4d5d763c5c18efb5a6310fe4': frame_step}

# How general each patch is and could be (dm/tools/docs_patches.py "Binding", listed in docs/agents/game-patches.md)
BINDING = [
    {'what': '3D render scale override (DM_RENDER_SCALE) at main+0x9728 and main+0x94f0', 'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': "scales Trails in the Sky 2nd Chapter's internal 3D render target size on both init/mode-change and per-frame dynamic-res updates (with NO_FSTEP so display-mode FPS caps stay active) while keeping the UI sharp",
     'checked': 'disassembled main+0x9420..+0x97a4 in 1.0.5 main 8e4e0e0b4d5d763c5c18efb5a6310fe4; on-device check pending'},
]
