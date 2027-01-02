# The Legend of Zelda: Tears of the Kingdom (0100F2C0115B6000): the rewriter's patches of this game's own builds. dm/tools/patch_nso.py loads every profile's patches.py and applies those of a module's NSO build ID;
# CUTS, OBS and FRAME_STEP as described there ("Registered patches"). Patches of Nintendo SDK module builds are in dm/tools/sdk_patches.py
import struct
from nso_asm import ADRP, B, NOP, STP_PRE

# Tears of the Kingdom picks a present interval each frame (main+0x2db174: 2 = 30 fps, 3 under load) and steps its game time by 60 / fps (int fps at timing +0x50, read at main+0x2daa54
# and main+0x3e562c). The stub replaces that logic: int fps = 60 / step, and the float fps (timing +0x24, unused, per masagrator's FPSLocker config for this build, which found the
# sites) the same, which the consumers read. Until the host has decided a step (the first frames) the step is the measured frame time (timing frame +0xd8, 19.2 MHz
# ticks), clamped to [1 / cap, 1 / 15 s]; game time that ran ahead after a short frame (the "lead", at most 0.25 s; totk-mobile) is paid back by later frames. Prerendered movies hold 30 (the host's movie flag, state +4, hle_movie.c
# dm_movie_hz), the D-pad menu fade starts at full rate (FPSLocker's fix at main+0x1fbc80) and the swapchain argument at main+0xbe14a8 becomes 1 as in FPSLocker
def stub(ctx, step, read1, read2, fade, swap, view):
    """The frame step at the frame-step function (step), the two readers of the integer fps (read1, read2), the D-pad menu fade (fade), the swapchain argument (swap) and
    the view render size (view): each patched at its own offsets"""
    here, emit, fs_site, fs_put, FS_STATE_OFF = ctx.here, ctx.emit, ctx.site, ctx.put, ctx.state
    # frame step (replaces ldrb w9,[x0,#0x58], the first instruction after the prologue)
    fs_site(step + 0x18, '09604139')
    start = here(); emit(ADRP(16, here(), FS_STATE_OFF))
    for w in (0xbd400200,   # ldr s0,[x16]           target fps
              0x1e202008,   # fcmp s0,#0.0
              0x54000640,   # b.eq off (+50)        target 0: original path
              0xb9402202,   # ldr w2,[x16,#0x20]     step in vsyncs
              0x340001a2,   # cbz w2,elapsed (+13)   not decided yet: by the measured frame time
              0x1e230041,   # ucvtf s1,w2
              0x1e27d003,   # fmov s3,#30.0
              0x1e211872,   # fdiv s18,s3,s1
              0x1e322a52,   # fadd s18,s18,s18       fps = 60 / step
              0xbd002412,   # str s18,[x0,#0x24]     float fps
              0x52800785,   # mov w5,#60
              0x1ac208a5,   # udiv w5,w5,w2
              0xb9005005,   # str w5,[x0,#0x50]      integer fps
              0xf9401a04,   # ldr x4,[x16,#0x30]
              0x8b224084,   # add x4,x4,w2,uxtw
              0xf9001a04):  # str x4,[x16,#0x30]     vsyncs stepped
        emit(w)
    emit(B(here(), step + 0x110))                                       # the original epilogue
    for w in (0xf9406c22,   # elapsed: ldr x2,[x1,#0xd8]  last frame time in 19.2 MHz ticks
              0x9e630041,   # ucvtf d1,x2
              0x529f0003,   # mov w3,#0xf800
              0x72a02483,   # movk w3,#0x124,lsl #16 (19,200,000)
              0x1e630062,   # ucvtf d2,w3
              0x1e621821,   # fdiv d1,d1,d2          elapsed seconds
              0xb9400604,   # ldr w4,[x16,#4]        movie flag
              0x1e27d003,   # fmov s3,#30.0
              0x7100009f,   # cmp w4,#0
              0x1e201c60,   # fcsel s0,s3,s0,ne      cap = movie ? 30 : target
              0x1e22c000,   # fcvt d0,s0
              0x1e6e1003,   # fmov d3,#1.0
              0x1e601864,   # fdiv d4,d3,d0          shortest step 1 / cap
              0x1e65d005,   # fmov d5,#15.0
              0x1e651865,   # fdiv d5,d3,d5          longest step 1 / 15
              0xfd400606,   # ldr d6,[x16,#8]        lead
              0x1e663827,   # fsub d7,d1,d6
              0x1e6448e7,   # fmax d7,d7,d4
              0x1e6558e7,   # fmin d7,d7,d5          step = clamp(elapsed - lead)
              0x1e6728c6,   # fadd d6,d6,d7
              0x1e6138c6,   # fsub d6,d6,d1          lead += step - elapsed
              0x2f00e410,   # movi d16,#0
              0x1e7048c6,   # fmax d6,d6,d16
              0x1e6a1011,   # fmov d17,#0.25
              0x1e7158c6,   # fmin d6,d6,d17         lead in [0, 0.25]
              0xfd000606,   # str d6,[x16,#8]
              0x1e671872,   # fdiv d18,d3,d7         fps = 1 / step
              0x1e624252,   # fcvt s18,d18
              0xbd002412,   # str s18,[x0,#0x24]     float fps
              0x1e380245,   # fcvtzs w5,s18
              0xb9005005,   # str w5,[x0,#0x50]      integer fps
              0xfd400e13,   # ldr d19,[x16,#0x18]
              0x1e672a73,   # fadd d19,d19,d7
              0xfd000e13):  # str d19,[x16,#0x18]    game seconds stepped
        emit(w)
    emit(B(here(), step + 0x110))                                       # the original epilogue
    emit(0x39416009); emit(B(here(), step + 0x1c))                     # off: ldrb w9,[x0,#0x58]; back
    fs_put(step + 0x18, [B(step + 0x18, start)], 'frame step from the host in whole vsyncs, by elapsed time until it has decided one (state page target fps; 0 = original interval logic)')
    # the two readers of the integer fps: float fps when on; the scvtf a few instructions later moves into the stub (s0 is not touched in between)
    for site, cvt, r in ((read1 + 0x34, read1 + 0x4c, 19), (read2 + 0x4c, read2 + 0x58, 22)):
        fs_site(site, struct.pack('<I', 0xbd425000 | r << 5).hex()); fs_site(cvt, '00d8215e')
        start = here(); emit(STP_PRE(16, 17, 31, -16)); emit(ADRP(16, here(), FS_STATE_OFF))
        for w in (0xb9400211,                # ldr w17,[x16]
                  0x34000071,                # cbz w17,off (+12)
                  0xbd422400 | r << 5,       # ldr s0,[xR,#0x224]  float fps
                  0x14000003,                # b done (+12)
                  0xbd425000 | r << 5,       # off: ldr s0,[xR,#0x250]  integer fps
                  0x5e21d800,                # scvtf s0,s0
                  0xa8c147f0):               # done: ldp x16,x17,[sp],#16
            emit(w)
        emit(B(here(), site + 4))
        fs_put(site, [B(site, start)], 'game step reads the float fps (original integer fps and scvtf when off)')
        fs_put(cvt, [NOP], 'scvtf moved into the stub at the load')
    # D-pad menu fade (w8 is overwritten right after the site)
    fs_site(fade + 0x130, '0820201e0a04081f')
    start = here(); emit(ADRP(8, here(), FS_STATE_OFF))
    for w in (0xb9400108, 0x340001a8,       # ldr w8,[x8]; cbz w8,off (+52)
              0x1e202028, 0x54000101,       # fcmp s1,#0.0; b.ne go
              0x785fa308, 0x7100151f, 0x540000a1,   # ldurh w8,[x24,#-6]; cmp w8,#5; b.ne go
              0x785f8308, 0x7100151f, 0x54000041,   # ldurh w8,[x24,#-8]; cmp w8,#5; b.ne go
              0x1e2e1008,                   # fmov s8,#1.0
              0x1f08040a, 0x1e202008, 0x14000003,   # go: fmadd s10,s0,s8,s1; fcmp s0,#0.0; b end
              0x1e202008, 0x1f08040a):      # off: the original fcmp s0,#0.0; fmadd s10,s0,s8,s1
        emit(w)
    emit(B(here(), fade + 0x138))
    fs_put(fade + 0x130, [B(fade + 0x130, start), NOP], 'D-pad menu fade starts at full rate under fractional steps (FPSLocker)')
    # swapchain argument (x16 is dead before the bl that follows)
    fs_site(swap + 0x1a4, '61a24039')
    start = here(); emit(ADRP(16, here(), FS_STATE_OFF))
    for w in (0xb9400210, 0x34000070, 0x52800021, 0x14000002, 0x3940a261):   # ldr w16,[x16]; cbz w16,off; mov w1,#1; b end; off: ldrb w1,[x19,#0x28]
        emit(w)
    emit(B(here(), swap + 0x1a8))
    fs_put(swap + 0x1a4, [B(swap + 0x1a4, start)], 'swapchain argument 1 when on (FPSLocker)')
    # Render scale (state +0x10, float written by the loader: DM_RENDER_SCALE, 1.0 by default). main+0xd5c24 sizes each view: screen size x the view's scale (5/6 for the scene: 1600x896
    # docked) x the dynamic-resolution multiplier, clamped to 8..16384 and floored to the view's alignment. The stub multiplies both extents by the factor (s6, w8 and the flags are dead
    # at main+0xd5cc0: s6 is set to 8.0 right after); any factor but 1.0 also replaces the dynamic multiplier (main+0xd5d80) with 1, so the size is fixed. 1.0 = bit-exact original
    fs_site(view + 0x9c, '08d0a8524008251e6108241e0401271e'); fs_site(view + 0x15c, '062940bd')
    start = here(); emit(ADRP(8, here(), FS_STATE_OFF))
    for w in (0xbd401106,   # ldr s6,[x8,#0x10]   render scale
              0x1e250840,   # fmul s0,s2,s5       (original)
              0x1e240861,   # fmul s1,s3,s4       (original)
              0x1e2020c8,   # fcmp s6,#0.0
              0x5400006d,   # b.le skip (+12)     not set
              0x1e260800,   # fmul s0,s0,s6
              0x1e260821,   # fmul s1,s1,s6
              0x52a8d008,   # skip: mov w8,#0x46800000 (original)
              0x1e270104):  # fmov s4,w8          (original)
        emit(w)
    emit(B(here(), view + 0xac))
    fs_put(view + 0x9c, [B(view + 0x9c, start)], 'view render size x the host render scale (1.0 = original)'); ctx.render_scale = 1
    start = here(); emit(0xbd402906); emit(ADRP(8, here(), FS_STATE_OFF))   # ldr s6,[x8,#0x28] (original: the dynamic multiplier); x8 is dead after it
    for w in (0xbd401107,   # ldr s7,[x8,#0x10]
              0x1e2e1010,   # fmov s16,#1.0
              0x1e3020e0,   # fcmp s7,s16
              0x54000080,   # b.eq done (+16)     scale 1: the game's dynamic resolution
              0x1e2020e8,   # fcmp s7,#0.0
              0x5400004d,   # b.le done (+8)      not set
              0x1e204206):  # fmov s6,s16         a fixed scale: no dynamic multiplier
        emit(w)
    emit(B(here(), view + 0x160))
    fs_put(view + 0x15c, [B(view + 0x15c, start)], 'dynamic resolution only at render scale 1.0')

_TOTK_143_BUILD_ID = '277178b7dba1b6d4949a84778d4abc58'


def _emit_totk_gfx_options(ctx):
    """Build-ID gated (1.4.3 main 277178b7…) optional live graphics toggles packed in dm_fps_state + 0x3c:
    - bit 0 (DM_TOTK_NO_DOF): skips DepthOfField in gsys::ModelScene::drawDoF (+0xd7ee8) and dof_impl (+0xd8148)
    - bit 1 (DM_TOTK_NO_BLOOM): forces Bloom::mEnable=0 at drawBloom (+0xd7f68), hdr_compose bind (+0xa916c), and scene flags (+0x78248)
    - bit 2 (DM_TOTK_LOW_GRASS): scales grass distance factor by 0.45x in the 3 sorted grass patch draw loops (+0x1f064e4, +0x1f07240, +0x1f07f48)
    - bit 3 (DM_TOTK_LOW_SHADOW): clamps dynamic DepthShadow cascade count reads to <= 2 without mutating [DepthShadow+0x228] (+0x7b7b8..+0x568910)
      and clamps the final-cascade texture latch at +0xf5cd4 to active w26
    - bit 4 (DM_TOTK_THROTTLE_PROBES): updates environment cubemap probes at 1 face every 4 frames (+0xc0510, +0xc054c, counter at dm_fps_state + 0x40)
    - bit 5 (DM_TOTK_NO_SSAO): skips SSAO view flags, bind, draw, and lighting AO bind (+0xcbc04, +0xf0f10, +0xf12ac, +0xf6e38, +0xf36c0)"""
    here, emit, fs_site, fs_put, state = ctx.here, ctx.emit, ctx.site, ctx.put, ctx.state

    # 1. Disable Depth of Field (bit 0): x8 is dead right before `mov w8, #0x1110`
    for site, skip_tgt, why in (
        (0x00d7ee8, 0x00d7f4c, 'skip DepthOfField draw when DM_TOTK_NO_DOF=1'),
        (0x00d8148, 0x00d8228, 'skip DepthOfField impl when DM_TOTK_NO_DOF=1'),
    ):
        fs_site(site, '08228252')
        start = here()
        emit(ADRP(8, here(), state))
        emit(0xb9403d08)       # ldr w8, [x8, #0x3c]
        emit(0x37000068)       # tbnz w8, #0, skip (+3 insns)
        emit(0x52822208)       # mov w8, #0x1110 (orig)
        emit(B(here(), site + 4))
        emit(B(here(), skip_tgt))
        fs_put(site, [B(site, start)], why)

    # 2. Disable Bloom (bit 1): x11 is dead right before `ldrb w11, [xBase, #0x7c8]`; return w11 = 0 so callers take exact Bloom-disabled path
    for site, orig_hex, orig_word, why in (
        (0x00d7f68, '0b205f39', 0x395f200b, 'skip Bloom draw when DM_TOTK_NO_BLOOM=1'),
        (0x00a916c, '0b215f39', 0x395f210b, 'skip Bloom hdr_compose bind when DM_TOTK_NO_BLOOM=1'),
        (0x0078248, '2b215f39', 0x395f212b, 'clear Bloom scene flag when DM_TOTK_NO_BLOOM=1'),
    ):
        fs_site(site, orig_hex)
        start = here()
        emit(ADRP(11, here(), state))
        emit(0xb9403d6b)       # ldr w11, [x11, #0x3c]
        emit(0x3708006b)       # tbnz w11, #1, zero (+3 insns)
        emit(orig_word)        # ldrb w11, [xBase, #0x7c8] (orig)
        emit(B(here(), site + 4))
        emit(0x2a1f03eb)       # mov w11, wzr
        emit(B(here(), site + 4))
        fs_put(site, [B(site, start)], why)

    # 3. Reduce Grass Distance (bit 2): x12 is dead immediately after `ldr s1, [x12, #0x1a0]`, s16 is unused across all 3 grass loops
    for site in (0x1f064e4, 0x1f07240, 0x1f07f48):
        fs_site(site, '81a141bd')
        start = here()
        emit(0xbd41a181)       # ldr s1, [x12, #0x1a0] (orig)
        emit(ADRP(12, here(), state))
        emit(0xb9403d8c)       # ldr w12, [x12, #0x3c]
        emit(0x361000ac)       # tbz w12, #2, done (+5 insns)
        emit(0x528ccccc)       # mov w12, #0x6666
        emit(0x72a7dccc)       # movk w12, #0x3ee6, lsl #16 (0.45f)
        emit(0x1e270190)       # fmov s16, w12
        emit(0x1e300821)       # fmul s1, s1, s16
        emit(B(here(), site + 4))
        fs_put(site, [B(site, start)], 'scale grass draw distance x0.45 when DM_TOTK_LOW_GRASS=1')

    # 4. Reduce Shadow Cascades (bit 3): clamp per-frame mCascadeNum reads to <= 2 using scratch x16 without mutating [DepthShadow+0x228]
    for site, orig_hex, orig_word, reg in (
        (0x007b7b8, '0c2942b9', 0xb942290c, 12),
        (0x007b81c, '0a2942b9', 0xb942290a, 10),
        (0x00b3028, 'd62a42b9', 0xb9422ad6, 22),
        (0x00b3744, '142842b9', 0xb9422814, 20),
        (0x00c65f4, 'e82a42b9', 0xb9422ae8, 8),
        (0x00c6618, 'e82a82b9', 0xb9822ae8, 8),
        (0x00f57f0, 'c82a42b9', 0xb9422ac8, 8),
        (0x00f59fc, 'e82a42b9', 0xb9422ae8, 8),
        (0x00f5b74, '092842b9', 0xb9422809, 9),
        (0x00f6ce8, 'da2a42b9', 0xb9422ada, 26),
        (0x00f6f30, 'c82a42b9', 0xb9422ac8, 8),
        (0x0568078, 'b62a42b9', 0xb9422ab6, 22),
        (0x0568910, '688641f9', 0xf9418668, 23),
    ):
        fs_site(site, orig_hex)
        start = here()
        emit(orig_word)
        emit(ADRP(16, here(), state))
        emit(0xb9403e10)                         # ldr w16, [x16, #0x3c]
        emit(0x36180090)                         # tbz w16, #3, done (+4 insns)
        emit(0x7100081f | (reg << 5))            # cmp wR, #2
        emit(0x5400004d)                         # b.le done (+2 insns)
        emit(0x52800040 | reg)                   # mov wR, #2
        emit(B(here(), site + 4))
        fs_put(site, [B(site, start)], 'clamp dynamic shadow cascades to 2 when DM_TOTK_LOW_SHADOW=1')

    # Keep DepthShadow::draw final-cascade texture latch in sync with active cascade count w26
    fs_site(0x00f5cd4, '881a6c39')
    start = here()
    emit(0x396c1a88)           # ldrb w8, [x20, #0xb06] (orig)
    emit(ADRP(16, here(), state))
    emit(0xb9403e10)           # ldr w16, [x16, #0x3c]
    emit(0x36180090)           # tbz w16, #3, done (+4 insns)
    emit(0x6b1a011f)           # cmp w8, w26
    emit(0x5400004d)           # b.le done (+2 insns)
    emit(0x2a1a03e8)           # mov w8, w26
    emit(B(here(), 0x00f5cd8))
    fs_put(0x00f5cd4, [B(0x00f5cd4, start)], 'clamp DepthShadow final-cascade latch to active cascade count when DM_TOTK_LOW_SHADOW=1')

    # 5. Throttle GI / Environment Cubemap Probes (bit 4): 1 face every 4 frames via counter at dm_fps_state + 0x40
    # +0xc0510 (cbz w23, #0xc0fc0): x8, x9 and NZCV are dead on both fallthrough (+0xc0514) and skip (+0xc0fc0)
    fs_site(0x00c0510, '97550034')
    start = here()
    emit(0x34000157)           # cbz w23, skip (+10 insns)
    emit(ADRP(8, here(), state))
    emit(0xb9403d09)           # ldr w9, [x8, #0x3c]
    emit(0x362000c9)           # tbz w9, #4, go (+6 insns)
    emit(0xb9404109)           # ldr w9, [x8, #0x40]
    emit(0x7200053f)           # tst w9, #3
    emit(0x11000529)           # add w9, w9, #1
    emit(0xb9004109)           # str w9, [x8, #0x40]
    emit(0x54000041)           # b.ne skip (+2 insns)
    emit(B(here(), 0x00c0514))
    emit(B(here(), 0x00c0fc0))
    fs_put(0x00c0510, [B(0x00c0510, start)], 'run environment cubemap probe scheduler 1 of every 4 frames when DM_TOTK_THROTTLE_PROBES=1')

    # +0xc054c (ldr w10, [x19, #0x268]): x9 and NZCV are dead before ldrb w9, [x19, #0xb]
    fs_site(0x00c054c, '6a6a42b9')
    start = here()
    emit(0xb9426a6a)           # ldr w10, [x19, #0x268] (orig)
    emit(ADRP(9, here(), state))
    emit(0xb9403d29)           # ldr w9, [x9, #0x3c]
    emit(0x36200089)           # tbz w9, #4, done (+4 insns)
    emit(0x7100055f)           # cmp w10, #1
    emit(0x5400004d)           # b.le done (+2 insns)
    emit(0x5280002a)           # mov w10, #1
    emit(B(here(), 0x00c0550))
    fs_put(0x00c054c, [B(0x00c054c, start)], 'clamp environment cubemap probe face budget to 1 per active frame when DM_TOTK_THROTTLE_PROBES=1')

    # 6. Disable Ambient Occlusion / SSAO (bit 5): intercept all 5 reads of mEnableSSAO ([xEnv, #0x650]) in gsys::ModelScene
    # Sites followed by cbz wR, skip_tgt where wR is dead at both site+8 and skip_tgt (zero extra scratch registers)
    for site, orig_hex, orig_word, reg, skip_tgt, why in (
        (0x00cbc04, '31425939', 0x39594231, 17, 0x00cb9e0, 'skip SSAO view flags when DM_TOTK_NO_SSAO=1'),
        (0x00f0f10, '08415939', 0x39594108, 8, 0x00f0ce4, 'skip SSAO bind 1 when DM_TOTK_NO_SSAO=1'),
        (0x00f12ac, '08415939', 0x39594108, 8, 0x00f0904, 'skip SSAO bind 2 when DM_TOTK_NO_SSAO=1'),
        (0x00f6e38, '08415939', 0x39594108, 8, 0x00f6f08, 'clear SSAO lighting bind when DM_TOTK_NO_SSAO=1'),
    ):
        fs_site(site, orig_hex)
        start = here()
        emit(orig_word)                          # ldrb wR, [xR, #0x650] (orig)
        emit(0x340000a0 | reg)                   # cbz wR, skip (+5 insns)
        emit(ADRP(reg, here(), state))
        emit(0xb9403c00 | (reg << 5) | reg)      # ldr wR, [xR, #0x3c]
        emit(0x37280040 | reg)                   # tbnz wR, #5, skip (+2 insns)
        emit(B(here(), site + 8))                # enabled (past cbz wR)
        emit(B(here(), skip_tgt))                # disabled target
        fs_put(site, [B(site, start)], why)

    # +0xf36c0 (ldrb w10, [x9, #0x650]): x10 is distinct from base x9 and dead before load; return w10 = 0 when disabled
    fs_site(0x00f36c0, '2a415939')
    start = here()
    emit(ADRP(10, here(), state))
    emit(0xb9403d4a)           # ldr w10, [x10, #0x3c]
    emit(0x3728006a)           # tbnz w10, #5, zero (+3 insns)
    emit(0x3959412a)           # ldrb w10, [x9, #0x650] (orig)
    emit(B(here(), 0x00f36c4))
    emit(0x2a1f03ea)           # mov w10, wzr
    emit(B(here(), 0x00f36c4))
    fs_put(0x00f36c0, [B(0x00f36c0, start)], 'skip SSAO draw passes when DM_TOTK_NO_SSAO=1')
    ctx.totk_patches = 1


def matched_frame_step(ctx):
    """Any build whose six functions match: all or nothing, as the readers without the step (or the step without them) run the game at the wrong speed (the locator prints a
    red line for the one not found)"""
    o = ctx.others
    parts = [o.get(k) for k in ('game step reader 1', 'game step reader 2', 'menu fade', 'swapchain argument', 'view render size')]
    if None in parts: return
    stub(ctx, ctx.base, *parts)
    if (getattr(ctx, 'build_id', None) or '').startswith(_TOTK_143_BUILD_ID):
        _emit_totk_gfx_options(ctx)

# Placed by the functions they patch, on any build that keeps all six (checked on 1.4.3, 2026-11-09: rewritten byte-identical to the build entry it had until then,
# FRAME_STEP of build 277178b7…, at main+0x2db174, +0x2daa20, +0x3e55e0, +0x1fbb50, +0xbe1304 and +0xd5c24)
MATCH_FRAME_STEP = {'main': [
    {'name': '60 fps frame step and render scale', 'size': 664, 'fingerprints': ['568aa53f9c6cfb840d42343952d0607b8f591bd03371888da644cbff748c16a1'],   # 1.4.3 main+0x2db174
     'stub': matched_frame_step,
     'others': {'game step reader 1': {'size': 856, 'fingerprints': ['7bdc3508ead27be8afedb9ae131f5b84787fd8554014d7a84cffa445dfff560a']},   # main+0x2daa20
                'game step reader 2': {'size': 2076, 'fingerprints': ['52c8386b11109040366aa12d2bc2495893b58acd0eab2b1e8fbd603654ca0814']},   # main+0x3e55e0
                'menu fade': {'size': 956, 'fingerprints': ['ae7e76274536fcebaad185597bf35b805cc25290e73893eb1759627154390244']},   # main+0x1fbb50
                'swapchain argument': {'size': 2236, 'fingerprints': ['06b4cd07e8d1b00273acd822e623077bb88368e4b85183f7ee5d0f279fee1c35']},   # main+0xbe1304
                'view render size': {'size': 504, 'fingerprints': ['dbff3ac3e5a0cef5da139724cdb066bbff275cbe476afe82b1025246cbd7c18f']}}},   # main+0xd5c24
]}

# How general each patch is and could be (dm/tools/docs_patches.py "Binding", listed in docs/agents/game-patches.md): what, its binding now, the loosest it could have (goal),
# purpose, why; blocked or kept: why the gap stays open (cannot close yet, or left open on purpose); checked: what was checked on game files (else a judgement)
BINDING = [
    {'what': '60 fps frame step and render scale', 'now': 'game', 'goal': 'game', 'purpose': 'frame rate',
     'why': "the game's own timing object, found by its six functions' fingerprints on any build that keeps them; no engine sibling shares the code (BotW, SMO, MK8D, ACNH, "
            'Splatoon 2 / 3, Kirby, Mario Party, Ocarina, Smash, Metroid Dread, Origami King: no exact match, 2026-11-09)',
     'checked': '1.4.3 main: one function of each fingerprint; the rule rewrites it byte-identical to its former build entry (2026-11-09)'},
    {'what': 'optional live graphics toggles (DM_TOTK_NO_DOF, DM_TOTK_NO_BLOOM, DM_TOTK_LOW_GRASS, DM_TOTK_LOW_SHADOW, DM_TOTK_THROTTLE_PROBES, DM_TOTK_NO_SSAO)', 'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': 'six independent live toggles in dm_fps_state +0x3c for DoF (+0xd7ee8, +0xd8148), Bloom (+0xd7f68, +0xa916c, +0x78248), 0.45x grass draw distance (+0x1f064e4, +0x1f07240, +0x1f07f48), '
            '2-cascade dynamic shadow clamp (+0x7b7b8..+0x568910, +0xf5cd4), GI cubemap probe throttle (+0xc0510, +0xc054c, counter +0x40), and SSAO disable (+0xcbc04, +0xf0f10, +0xf12ac, +0xf6e38, +0xf36c0)',
     'checked': 'disassembled all 29 sites and verified register liveness and zero rewriter conflicts on 1.4.3 main 277178b7dba1b6d4949a84778d4abc58; DoF/Bloom/Grass/Shadow verified on RMX3371, Probes/SSAO pending'},
]
