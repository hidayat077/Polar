# Unravel Two (0100E5D00CC0C000): changes to the game's own module, by NSO build ID.
# Nintendo SDK changes belong to dm/tools/sdk_patches.py.
from nso_asm import B


def fix_particle_readback(ctx):
    """Guard particle GPU-readback live count and uninitialized particle state in main.

    Root cause:
      The current shader library (built from Data.kit.0) has no compute shaders, so every
      particle-simulation compute dispatch is skipped on Vulkan. On frame 4 of a level (shore),
      +0x419d0..+0x41a90 maps the emitter's 4-frame GPU->CPU readback ring (+0x108 + slot*0x78)
      and reads the unwritten NVN pool memory (+0x41a8c: ldr w8, [x8]) into emitter+0x80
      (observed leftover floats 0x3f424000 / 0x3f6f4475 from title-screen pool data). +0x3f924
      adds emitter+0x80 into psys+0xc60; when total > 0x01000000, next_pow2 reaches >= 0x02000000
      and the BuildSortArgs bitonic-sort loop (+0x45b68..+0x45f54: k <<= 8; while (k <= limit))
      overflows 32-bit k to 0 and loops forever past mSortBuffers[32] (+0x1390..+0x1e8f) in
      0x58-byte strides, hitting psys+0x1eb0 in nvnBufferGetAddress and atomically incrementing
      *(addr + 4) += 1 across the heap (+0x694f30) until FMOD crashes on +0x100000000 pointers.

    Fix / workaround:
      - +0x41a90 (workaround while compute shaders are missing; open: extract/add the runtime
        compute shaders to the shader library): if the readback count is >= 0x10000 (65,536
        particles in one emitter — unwritten pool garbage), treat it as 0; valid counts pass
        through unchanged once compute shaders run.
      - +0xec40: zero the three uninitialized local float stack slots ([sp, #4..#0xc]) read when
        the curve evaluator (+0x2f3f00) returns non-zero.
      - +0x37760: zero the five uninitialized bucket counts mBucketCount[0..4] (+0xc60..+0xc73)
        omitted by the particle system constructor.
    """
    s0 = 0xec40
    ctx.site(s0, 'ff4302d1')  # sub sp, sp, #0x90
    st0 = ctx.here()
    for word in (
        0xd10243ff,  # sub sp, sp, #0x90 (original)
        0xa9007fff,  # stp xzr, xzr, [sp] (zero [sp, #4], [sp, #8], [sp, #0xc])
    ):
        ctx.emit(word)
    ctx.emit(B(ctx.here(), s0 + 4))
    ctx.put(s0, [B(s0, st0)], 'particle spawn evaluator: zero uninitialized stack slots [sp, #4..#0xc]')

    s1 = 0x37760
    ctx.site(s1, '7f5a20b9')  # str wzr, [x19, #0x2058]
    st1 = ctx.here()
    for word in (
        0xb9205a7f,  # str wzr, [x19, #0x2058] (original)
        0xf906327f,  # str xzr, [x19, #0xc60]  (mBucketCount[0..1] = 0)
        0xf906367f,  # str xzr, [x19, #0xc68]  (mBucketCount[2..3] = 0)
        0xb90c727f,  # str wzr, [x19, #0xc70]  (mBucketCount[4] = 0)
    ):
        ctx.emit(word)
    ctx.emit(B(ctx.here(), s1 + 4))
    ctx.put(s1, [B(s1, st1)], 'particle system constructor: zero uninitialized mBucketCount[0..4] (+0xc60..+0xc73)')

    s2 = 0x41a90
    ctx.site(s2, '488300b9')  # str w8, [x26, #0x80]
    st2 = ctx.here()
    for word in (
        0x7140411f,  # cmp w8, #0x10, lsl #12  (>= 65536: unwritten GPU readback buffer)
        0x1a8823e8,  # csel w8, wzr, w8, hs
        0xb9008348,  # str w8, [x26, #0x80] (original)
    ):
        ctx.emit(word)
    ctx.emit(B(ctx.here(), s2 + 4))
    ctx.put(s2, [B(s2, st2)], 'particle GPU readback: zero bogus live count >= 65536 when compute dispatch is skipped')


CUTS = {
    # Unravel Two 1.0.1 (v65536) main: 60 fps (30 on the Switch). PhyreEngine's PRendering asks for
    # present interval 2 at window creation -- nvnWindowBuilderSetPresentInterval(builder, 2) in the
    # window-init function at main+0x71e160 (arg at +0x71ed08), then nvnWindowSetPresentInterval(window, 2)
    # at +0x71f100 -- and its operation-mode handler (main+0x6ed30, nn::oe::GetOperationMode) repeats 2 for
    # handheld (csel at +0x6edf4 picks 2 there, or the cinc result for docked) through the setter wrapper at
    # main+0x720b80. All three hardcode the interval, so each becomes 1. The window-recreate path
    # (main+0x720ba0) instead preserves the current interval (nvnWindowGetPresentInterval into the builder
    # call at +0x720ffc), so it follows these cuts with no cut of its own. The mov w1, #2 at +0x71ed24 and
    # +0x721024 is nvnWindowBuilderSetTextures's texture count, not the interval, and stays. The game steps
    # by the time that passed (its present at +0x71f908 is followed by nn::os::GetSystemTick), so 60 fps
    # keeps the game's speed; FPSLocker Warehouse marks this build as needing no patch above its own
    # interval change (no internal lock or gameplay-speed/physics flag). The profile's present_interval
    # display and fps_limit 60 (game.tsv) keep the host presenting every display tick at up to 60.
    'f04d4fe8bf580369c4a44a810645ece7': [
        (0x71ed08, 'e1031f32', 'e1030032', 'window builder present interval: mov w1, #2 → mov w1, #1 (nvnWindowBuilderSetPresentInterval at window creation)'),
        (0x71f100, 'e1031f32', 'e1030032', 'window present interval: mov w1, #2 → mov w1, #1 (nvnWindowSetPresentInterval after window creation)'),
        (0x6edf4, 'e102941a', 'e1030032', 'operation-mode present interval: csel w1, w23, w20, eq → mov w1, #1 (PhyreEngine handler asks interval 1 in handheld and docked alike)'),
    ],
}

STUBS = {
    'f04d4fe8bf580369c4a44a810645ece7': fix_particle_readback,  # 1.0.1 (v65536) main
}

# Unravel Two 1.0.1 main: the cameras follow a picture wider than 16:9 (Game settings > Aspect ratio / Screen
# shape; dm/host/android/unravel_wide.c, GPL-3.0-or-later). Five observation gates, the kind in the parameter's
# bits from 5 up (0 the builder's entry and the persistent camera's aspect store, s0 in the register of bits
# 0-4; 1 a stack camera's aspect store, s8). The callback does nothing unless DM_VK_PICTURE_ASPECT is wider
# than 16:9, and then only on a frame aspect (16:9 or the getter's snapped 1.6). PhyreEngine's aspect getter
# (main+0x209c40) and the screen-size fitter on it (main+0x391cd0) are deliberately not gated, so the frame
# stays 16:9 and only the projections widen (Hor+). Every original word is position independent and checked.
_UNR_WIDE = 41   # OBS_UNR_WIDE in dm/host/dm.h
OBS = {
    'f04d4fe8bf580369c4a44a810645ece7': [
        (0x2ac2c0, _UNR_WIDE, 'fc190fe8', 'projection builder entry (str d8,[sp,#-0x70]!); the aspect in s0 widened before the prologue saves it'),
        (0x2abe9c, _UNR_WIDE, 'bd013260', 'persistent camera apply: aspect store (str s0,[x19,#0x130], m_aspect from the getter at +0x2abe94); s0 widened before the store'),
        (0x2ad168, _UNR_WIDE | 8 << 8 | 1 << 13, 'bd01f3e8', 'stack camera: aspect store (str s8,[sp,#0x1f0], struct+0x130); s8 widened before the store'),
        (0x2e19d8, _UNR_WIDE | 8 << 8 | 1 << 13, 'bd0203e8', 'stack camera: aspect store (str s8,[sp,#0x200], struct+0x130); s8 widened before the store'),
        (0x2d9a74, _UNR_WIDE | 8 << 8 | 1 << 13, 'bd01f3e8', 'stack camera: aspect store (str s8,[sp,#0x1f0], struct+0x130); s8 widened before the store'),
    ],
}

BINDING = [
    {'what': 'guard particle GPU readback count (+0x41a90) and zero uninitialized particle state (+0xec40, +0x37760)',
     'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': "Unravel Two's particle compute shaders are missing from the Data.kit.0 shader library, so the GPU->CPU particle count readback buffer (+0x41a8c) holds unwritten pool floats (e.g. 0x3f424000); that overflows BuildSortArgs's k <<= 8 loop (+0x45f44) to 0 and corrupts the heap in 0x58-byte strides. +0xec40 and +0x37760 also fix uninitialized stack/bucket fields",
     'checked': 'disassembled +0xec40..+0xf000, +0x37468..+0x37764, +0x3f8e0..+0x3f964, +0x419d0..+0x41a90, +0x45ae4..+0x461c0 in 1.0.1 (v65536)'},
    {'what': 'present interval 2 → 1 at window creation (+0x71ed08, +0x71f100) and in the operation-mode handler (+0x6edf4)',
     'now': 'build', 'goal': 'game', 'purpose': 'frame rate',
     'why': "PhyreEngine's hardcoded present interval: PRendering's window creation asks for 2 through the builder and the setter (main+0x71e160) and its operation-mode handler (main+0x6ed30) repeats 2 for handheld and a cinc value for docked through the setter wrapper (main+0x720b80, sole caller +0x6edf8); the recreate path (main+0x720ba0) preserves the current interval, so these three sites are every place the ask is set. 60 fps is the profile's present_interval display + fps_limit 60 in game.tsv",
     'checked': 'disassembled the NVN fetch loader (main+0x178060, nvn_slots_got.py: builder and setter slots with 2 use sites each), window creation at +0x71e160, the operation-mode handler at +0x6ed30 and the recreate path at +0x720ba0 in 1.0.1 (v65536); FPSLocker Warehouse marks build f04d4fe8bf580369 as needing no patch (no internal-lock or speed flag). On device 2026-12-11 (Adreno 650): runs smoothly at 60 and at a 30 cap, no graphical bugs observed'},
    {'what': 'camera aspect: the cameras follow a picture wider than 16:9 (Game settings > Aspect ratio / Screen shape)',
     'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': 'PhyreEngine\'s projection builder (main+0x2ac2c0, aspect in s0) and the camera aspect stores (the persistent camera apply at main+0x2abe9c, m_aspect at +0x130; three stack cameras storing s8 to struct+0x130 at main+0x2ad168/+0x2e19d8/+0x2d9a74) are this build\'s code; the aspect getter (main+0x209c40) and the screen-size fitter on it (main+0x391cd0) stay ungated, so the frame remains 16:9 and only the projections widen (Hor+, the vertical field kept). A UI camera built at 16:9 through the same builder widens with the world; the non-projection aspect uses (framing arithmetic, the editor stream writer) keep the frame aspect',
     'blocked': 'one build on hand; the builder entry and the aspect stores could be found by function fingerprint (the getter call feeding the store/builder)',
     'checked': 'disassembled in 1.0.1 (v65536) main f04d4fe8bf580369c4a44a810645ece7, read in place from the user .nup: the aspect getter (main+0x209c40: window ints at +0xbd94/+0xbd98, snapped to 1.6/16:9 unless -no_letterbox) and all 14 of its callers, the projection builder (main+0x2ac2c0, its five call/tail sites), the persistent camera apply (main+0x2abe20: m_aspect +0x130, doubled tan +0x134, vtable +0x10 updates) and the three stack-camera builders (aspect stores at main+0x2ad168/+0x2e19d8/+0x2d9a74). On-device check pending'},
]
