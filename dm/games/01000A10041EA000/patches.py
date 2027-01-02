"""Compatibility patches for Skyrim's main module."""

from functools import partial

from nso_asm import ADDI, ADRP, B, BEQ, CMPR, LDRX, SUBI


def havok_startup_threads(ctx, *, frame_size, file_io_ref, input_member):
    # Both startup singletons normally enter BSThread before its Havok listener is
    # installed. If both reach it late, they leave no router for the SaveLoad thread.
    # Ignore these objects in Havok's listener for both entry and exit events.
    startup = ctx.others['game startup']
    input_init = ctx.others['input singleton initializer']
    if startup is None or input_init is None:
        return
    file_io_slot = ctx.address(startup + file_io_ref)
    input_thread = ctx.address(input_init + 0x10) + input_member
    listener = ctx.base
    prologue = SUBI(31, 31, frame_size)
    ctx.site(listener, prologue.to_bytes(4, 'little').hex())
    start = ctx.here()
    skip = start + 4 * 13
    ctx.emit(LDRX(8, 1))  # event.thread
    ctx.emit(ADRP(9, ctx.here(), file_io_slot))
    ctx.emit(LDRX(9, 9, (file_io_slot & 0xfff) // 8))  # GOT -> file I/O singleton
    ctx.emit(ADDI(9, 9, 1, sh=1))
    ctx.emit(ADDI(9, 9, 0x310))  # AsyncFileIOThread member at +0x1310
    ctx.emit(CMPR(8, 9))
    ctx.emit(BEQ(ctx.here(), skip))
    ctx.emit(ADRP(9, ctx.here(), input_thread))
    ctx.emit(ADDI(9, 9, input_thread & 0xfff))
    ctx.emit(CMPR(8, 9))
    ctx.emit(BEQ(ctx.here(), skip))
    ctx.emit(prologue)
    ctx.emit(B(ctx.here(), listener + 4))
    assert ctx.here() == skip
    ctx.emit(0x2a1f03e0)  # mov w0, wzr (continue to other listeners)
    ctx.emit(0xd65f03c0)  # ret
    ctx.put(listener, [B(listener, start)], description)


description = 'keep startup input and file I/O outside the Havok router table'


def frame_step(ctx):
    """Skyrim 1.1.404 (v393216, main 0c0cac3fcf0f0beb9dcf79cb68e30739):
    - DM_RENDER_SCALE (state +0x10, 0.5..1.0): overrides BSGraphics::State::dynamicWidthRatio (+0xf4)
      and dynamicHeightRatio (+0xf8) in BSGraphics::State::UpdateDynamicResolution (main+0xbe16ec,
      hooked at +0xbe1704 after dynamicResDisableCount and previous-ratio save) using the engine's
      exact 4-pixel quantization against base * lowPowerRatio (1280x720 handheld / 1600x900 docked).
      ISUpsampleDynamicResolution upscales 3D to full display resolution while keeping HUD/menus crisp.
      1.0 or <=0 keeps the game's original dynamic resolution unchanged."""
    here, emit, fs_site, fs_put, state = ctx.here, ctx.emit, ctx.site, ctx.put, ctx.state
    site = 0xbe1704
    fs_site(site, '091001b9')  # str w9, [x0, #0x110]
    start = here()
    emit(0xb9011009)  # orig: str w9, [x0, #0x110]
    emit(ADRP(11, here(), state))
    for w in (
        0xbd401161,  # ldr s1, [x11, #0x10]       DM_RENDER_SCALE
        0x1e202028,  # fcmp s1, #0.0
        0x5400046d,  # b.le orig (+35 insns)
        0x1e2e1003,  # fmov s3, #1.0
        0x1e232020,  # fcmp s1, s3
        0x54000400,  # b.eq orig (+32 insns)
        0x2944a80b,  # ldp w11, w10, [x0, #0x24]  baseW (1600), baseH (900)
        0xbd410003,  # ldr s3, [x0, #0x100]       lowPowerW (0.8 handheld / 1.0 docked)
        0xbd410404,  # ldr s4, [x0, #0x104]       lowPowerH
        0x1e230160,  # ucvtf s0, w11
        0x1e230800,  # fmul s0, s0, s3
        0x1e380008,  # fcvtzs w8, s0
        0x53027d08,  # lsr w8, w8, #2             qBaseW = (int)(baseW * lowPowerW) >> 2
        0x340002e8,  # cbz w8, ret_early (+23 insns)
        0x1e230100,  # ucvtf s0, w8
        0x1e210802,  # fmul s2, s0, s1
        0x1e380048,  # fcvtzs w8, s2
        0x1e230102,  # ucvtf s2, w8
        0x5298b588,  # mov w8, #0xc5ac
        0x72a6e4e8,  # movk w8, #0x3727, lsl #16  1e-5f
        0x1e270105,  # fmov s5, w8
        0x1e252842,  # fadd s2, s2, s5
        0x1e201840,  # fdiv s0, s2, s0            quantized dynamicWidthRatio
        0x1e230142,  # ucvtf s2, w10
        0x1e240842,  # fmul s2, s2, s4
        0x1e380049,  # fcvtzs w9, s2
        0x53027d29,  # lsr w9, w9, #2             qBaseH = (int)(baseH * lowPowerH) >> 2
        0x34000129,  # cbz w9, ret_early (+9 insns)
        0x1e230122,  # ucvtf s2, w9
        0x1e210843,  # fmul s3, s2, s1
        0x1e380069,  # fcvtzs w9, s3
        0x1e230123,  # ucvtf s3, w9
        0x1e252863,  # fadd s3, s3, s5
        0x1e221862,  # fdiv s2, s3, s2            quantized dynamicHeightRatio
        0x2d1e8800,  # stp s0, s2, [x0, #0xf4]    store dynamicWidthRatio / dynamicHeightRatio
        0xb901141f,  # str wzr, [x0, #0x114]      framesSinceChange = 0
        0xd65f03c0,  # ret
    ):
        emit(w)
    emit(B(here(), site + 4))
    fs_put(site, [B(site, start)], '3D render scale = host DM_RENDER_SCALE (1.0 = original dynamic resolution)')
    ctx.render_scale = 1
    ctx.capabilities.add('NO_FSTEP')


FRAME_STEP = {'0c0cac3fcf0f0beb9dcf79cb68e30739': frame_step}

# The two listener implementations have different stack frames. Each startup
# fingerprint checks the call to the file I/O constructor, which places the
# thread at +0x1310. The input initializer places its thread in static storage.
MATCH_STUBS = {'main': [
    {'name': description, 'size': 864,  # v0 (1.0.12.517175)
     'fingerprints': ['3cacce1d53cede34e974d96b9862d7ce30edce8969c17358b392ca1c18583d7d'],
     'stub': partial(havok_startup_threads, frame_size=0x50, file_io_ref=0x84, input_member=0x498),
     'others': {
         'game startup': {'size': 6164, 'fingerprints': ['044ca04724bdb8103c3dd107310f41ec7ec81f0f323771a5d2b3b84dd928a877']},
         'input singleton initializer': {'size': 252, 'fingerprints': ['62360440d22409d9aea11a473be76ebd7909a90bb1fcad529bbde067378708b7']},
     }},
    {'name': description, 'size': 856,  # update 1.1.404.0
     'fingerprints': ['d38dcdd2abbcfd0c2a84bce18b3a72fa2e6074151c259827f9dcb5295cdf3947'],
     'stub': partial(havok_startup_threads, frame_size=0x60, file_io_ref=0x88, input_member=0x490),
     'others': {
         'game startup': {'size': 6760, 'fingerprints': ['2c14c257b4994a5c5c2656956b50e6219229fc0fc42d88771eebf95c37577114']},
         'input singleton initializer': {'size': 268, 'fingerprints': ['411c3ef2f0cf0268d40416be0c16b16916b3802d19bd793b5fa6bfdf1efc6b68']},
     }},
]}

BINDING = [
    {'what': description, 'now': 'game', 'goal': 'game', 'purpose': 'race',
     'why': 'Skyrim starts the two helper threads before installing its Havok listener and their entry notifications can arrive after it is installed. The guard follows Skyrim’s singleton initializers',
     'checked': 'listener and singleton initialization on v0 and 1.1.404.0, a new build-ID copy of the update, and delayed-thread boot tests in upstream nxnative'},
    {'what': '3D render scale override (DM_RENDER_SCALE) in BSGraphics::State::UpdateDynamicResolution (main+0xbe1704)', 'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': 'overrides Creation Engine dynamicWidthRatio/dynamicHeightRatio (+0xf4/+0xf8) with 4-pixel quantization against 1600x900 docked / 1280x720 handheld while keeping HUD/menus native',
     'checked': 'disassembled UpdateDynamicResolution (main+0xbe16ec..+0xbe1960), SetViewport (+0xbf6288), and ISUpsampleDynamicResolution (+0xe08060, +0xe2b4a0) in 1.1.404 main 0c0cac3fcf0f0beb9dcf79cb68e30739; on-device check pending'},
]
