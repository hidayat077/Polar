// SPDX-License-Identifier: GPL-3.0-or-later
// Unravel Two (Switch 1), main 1.0.1 (build ID f04d4fe8bf580369c4a44a810645ece7): the cameras follow a picture
// wider than 16:9 (Game settings > Aspect ratio / Screen shape; DM_VK_PICTURE_ASPECT=<w>:<h>, vka_present.c).
// See wide_shape.h. Only wider pictures are in scope (19.5:9..21:9 phones): 16:9 and narrower run no callback.
// Gate frame (entry.S dm_gate): x0..x30 at r[0..30], q0..q31 at r[32 + 2 * n]; a write to a register takes
// effect when the gate returns, and the gated instruction then executes.
//
// PhyreEngine gets its frame aspect from one getter (main+0x209c40: the window ints at +0xbd94/+0xbd98 of the
// PRendering object the chain main+0x8e8b30/main+0x8e78b0 returns, snapped to 1.6 or 16:9 unless the
// -no_letterbox config is present). That getter is deliberately not gated: the screen-size fitter built on it
// (main+0x391cd0 and its inline copy at main+0x390d10, feeding UI layout sizes) must keep the snapped frame
// aspect. The aspect reaches a projection at three places, all gated here with the same rule (a frame aspect,
// 16:9 or its snapped neighbour 1.6, becomes the picture's, in proportion; any other aspect keeps its own):
//
//   kind 0 (register in parameter bits 0-4) runs before the gated instruction:
//   - main+0x2ac2c0, the projection builder's entry (`str d8,[sp,#-0x70]!`): s0 is the aspect (saved to s8 at
//     +0x58, the matrix built into the x8 output). Its five callers pass the getter's result (the tail wrappers
//     main+0x2ac280/main+0x2abf30 and the calls at main+0x2acc10/main+0x2acd00/main+0x2acdf0).
//   - main+0x2abe9c (`str s0,[x19,#0x130]`), the persistent camera apply (main+0x2abe20): the getter's aspect
//     (main+0x2abe94) stored to the camera's m_aspect (+0x130; the reflection registration at main+0x7b4568
//     names the same offset), the doubled tan of the half fovy at +0x134 left alone, the vtable +0x10 update
//     after each store.
//   kind 1 (register in bits 0-4, s8 at all three): the stack-built cameras. Each loads the getter through s8
//     and stores it to its struct's +0x130 (main+0x2ad168 `str s8,[sp,#0x1f0]`, struct at sp+0xc0;
//     main+0x2e19d8 `str s8,[sp,#0x200]`, struct at sp+0xd0; main+0x2d9a74 `str s8,[sp,#0x1f0]`, struct at
//     sp+0xc0), the tan at +0x134, then the vtable +0x10 update twice.
//
// Wider keeps the vertical field of view (Hor+): only the aspect changes, never the tanhalf the scenes carry.
// The gates set the aspect outright from a frame aspect, so a downstream gate that receives the picture's
// aspect already (a store feeding the builder) does nothing. Not gated: the aspect uses that are not
// projections (the framing arithmetic at main+0x2e1148/main+0x2e4274, the editor stream writer at
// main+0x2d1b1c), which keep the frame aspect; a UI camera built at 16:9 through the same builder widens
// with the world (its elements keep their size, spread over the wider view).
#include "wide_shape.h"

#define UNR_MAIN_BUILD "f04d4fe8bf580369c4a44a810645ece7"
#define K169 WS_K169

static ws_cfg_t g_cfg = WS_CFG_INIT;
static _Atomic unsigned g_logs;

// The picture's shape, read once (restart to change it, as the launcher does); 0 unless this build and a
// shape wider than 16:9 (a narrower one keeps the shipped 16:9 cameras, so nothing here fires for it)
static double aspect(void) {
    if (strcmp(dm_main_build(), UNR_MAIN_BUILD)) return 0;
    if (!atomic_load_explicit(&g_cfg.ready, memory_order_acquire)) {
        pthread_mutex_lock(&g_cfg.lock);
        if (!atomic_load_explicit(&g_cfg.ready, memory_order_relaxed)) {
            double a = ws_parse_aspect(getenv("DM_VK_PICTURE_ASPECT"));
            g_cfg.aspect = a > K169 ? a : 0;
            if (g_cfg.aspect) LOG("unravel wide: cameras follow the %.4f picture (Hor+; restart to change)", g_cfg.aspect);
            atomic_store_explicit(&g_cfg.ready, 1, memory_order_release);
        }
        pthread_mutex_unlock(&g_cfg.lock);
    }
    return g_cfg.aspect;
}

// A camera aspect in s<reg> about to be used or stored: the frame's (16:9, or the getter's snapped 1.6
// neighbour) becomes the picture's in the same proportion; any other view keeps its own aspect
static void cam(uint64_t *r, int reg) {
    double A = aspect();
    if (!A || reg < 0 || reg > 31) return;
    float *s = (float *)(void *)&r[32 + 2 * reg];
    float in = *s;
    if (!(in > 0.1f && in < 10.0f)) return;
    if (!ws_close_to(in, K169, 0.01) && !ws_close_to(in, 1.6, 0.01)) return;
    float out = (float)(in * (A / K169));
    unsigned n = atomic_load_explicit(&g_logs, memory_order_relaxed);
    if (n < 8 && atomic_fetch_add_explicit(&g_logs, 1, memory_order_relaxed) < 8)
        LOG("unravel wide: camera aspect %.4f -> %.4f (Hor+)", in, out);
    *s = out;
}

static void unravel_wide_gate(uint64_t *r, int param) {
    if (param < 0) return;
    switch (param >> 5) {
    case 0: cam(r, param & 31); break;   // the builder's entry and the persistent camera's aspect store: the register holds s0
    case 1: cam(r, param & 31); break;   // a stack camera's aspect store: the register holds s8
    }
}

__attribute__((constructor)) static void unravel_wide_attach(void) { gate_obs_set(OBS_UNR_WIDE, unravel_wide_gate); }
