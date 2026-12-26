# Silver Pines (0100D5B026844000): the rewriter's patches of this game's own builds. dm/tools/patch_nso.py loads every profile's patches.py and applies those of a module's NSO build ID;
# CUTS, OBS and FRAME_STEP as described there ("Registered patches"). Patches of Nintendo SDK module builds are in dm/tools/sdk_patches.py
from nso_asm import ADRP, B

# Silver Pines 1.0.2 (v131072, main fde81dd4a0bef165765435c535342489): Unity 6000.3.15f1 IL2CPP with URP.
# The game's dynamic-resolution scaler (main+0x1b8a494..0x1b8a4ec) clamps ScalableBufferManager.ResizeBuffers(s, s) to [0.80, 1.00]
# (1024x576 to 1280x720 in handheld mode), which still leaves two URP forward soft-shadow shaders (90 Dref taps each) at ~37.5 ms on Adreno 650.
# Every dynamic-resolution update and reset (10 callers: 0x1b8a4ec, 0x1b8a858, 0x1b8a8c8, 0x1b8ab2c, 0x1b8ae84, 0x1b8b0fc, 0x2fa06c8,
# 0x317b868, 0x32cdf24, 0x32ce218) goes through ScalableBufferManager::ResizeBuffers(float widthScaleFactor, float heightScaleFactor) at main+0x3345360.
# State page +0x10 (float, written by dm/host/loader.c from DM_RENDER_SCALE, 0.5..1.0): 1.0 or <=0 keeps the game's dynamic resolution unchanged;
# any value below 1.0 overrides both s0 and s1 at entry so 3D views stay fixed at that scale while UI (1920x1080) stays sharp.
# x16, s2 and s3 are caller-saved/free at this static wrapper entry (args are s0, s1; x0 is unused).
def frame_step(ctx):
    here, emit, fs_site, fs_put, FS_STATE_OFF = ctx.here, ctx.emit, ctx.site, ctx.put, ctx.state
    fs_site(0x3345360, 'e923bd6d')   # stp d9, d8, [sp, #-0x30]!
    start = here(); emit(ADRP(16, here(), FS_STATE_OFF))
    for w in (0xbd401202,   # ldr  s2, [x16, #0x10]     DM_RENDER_SCALE
              0x1e202048,   # fcmp s2, #0.0
              0x540000cd,   # b.le orig (+6)            not set
              0x1e2e1003,   # fmov s3, #1.0
              0x1e232040,   # fcmp s2, s3
              0x54000060,   # b.eq orig (+3)            1.0: keep dynamic resolution
              0x1e204040,   # fmov s0, s2               widthScaleFactor = host scale
              0x1e204041,   # fmov s1, s2               heightScaleFactor = host scale
              0x6dbd23e9):  # orig: stp d9, d8, [sp, #-0x30]!
        emit(w)
    emit(B(here(), 0x3345364))
    fs_put(0x3345360, [B(0x3345360, start)], 'ScalableBufferManager::ResizeBuffers: 3D scale = host DM_RENDER_SCALE (1.0 = game dynamic resolution)')
    ctx.render_scale = 1

FRAME_STEP = {'fde81dd4a0bef165765435c535342489': frame_step}

# How general each patch is and could be (dm/tools/docs_patches.py "Binding", listed in docs/agents/game-patches.md)
BINDING = [
    {'what': '3D render scale override at ScalableBufferManager::ResizeBuffers (DM_RENDER_SCALE)', 'now': 'build', 'goal': 'engine', 'purpose': 'rendering',
     'blocked': 'one build on hand; the icall wrapper name is engine code and could be located by string xref',
     'checked': 'disassembled in 1.0.2 main fde81dd4a0bef165765435c535342489: ScalableBufferManager::ResizeBuffers wrapper at main+0x3345360 and its 10 callers including the [0.80, 1.00] dynamic-res scaler at main+0x1b8a494..0x1b8a4ec. On-device check pending',
     'why': 'Unity 6000.3 ScalableBufferManager::ResizeBuffers icall wrapper; the game clamps its dynamic resolution to [0.80, 1.00]'},
]
