// SPDX-License-Identifier: GPL-3.0-or-later
// Minecraft Dungeons II (Switch 1), main 1.1.3.0 (build ID c6b32f4d3d4243ff190b082b4f6aea18): the views
// follow a picture wider than 16:9 (Game settings > Aspect ratio / Screen shape; DM_VK_PICTURE_ASPECT=<w>:<h>,
// vka_present.c). See wide_shape.h. Only wider pictures are in scope (19.5:9..21:9 phones): 16:9 and narrower
// run no callback.
// Gate frame (entry.S dm_gate): x0..x30 at r[0..30], q0..q31 at r[32 + 2 * n]; a write to a register takes
// effect when the gate returns, and the gated instruction then executes.
//
// Unreal's per-view derived data is assembled by one function (main+0x1a5ada0; its three callers are the
// view setups at main+0x1a54ea8, main+0x1a638d4 and main+0x1d8b8ac): it copies the source view/camera
// fields into an output struct and computes the view aspect from the view rect -- (float)(maxX-minX) /
// (float)(maxY-minY) of the FIntRect at source+0x380 -- at main+0x1a5ae84 (`fdiv s0,s0,s1`), multiplied by
// the source's factor at +0x1984 into output+8, with the tan-based derived values (tan at main+0x1a5aed4)
// built from it. The gate sits on that fdiv and adjusts the divisor (the register in parameter bits 0-4,
// s1) so the ratio becomes the picture's when it is the frame's (16:9, or its 1.6 neighbour, in
// proportion); the factor and every other derived value keep their shipped form. Wider keeps the vertical
// field of view (Hor+): only the aspect in the division changes.
#include "wide_shape.h"

#define MCD2_MAIN_BUILD "c6b32f4d3d4243ff190b082b4f6aea18"
#define K169 WS_K169

static ws_cfg_t g_cfg = WS_CFG_INIT;
static _Atomic unsigned g_logs;

// The picture's shape, read once (restart to change it, as the launcher does); 0 unless this build and a
// shape wider than 16:9 (a narrower one keeps the shipped 16:9 views, so nothing here fires for it)
static double aspect(void) {
    if (strcmp(dm_main_build(), MCD2_MAIN_BUILD)) return 0;
    if (!atomic_load_explicit(&g_cfg.ready, memory_order_acquire)) {
        pthread_mutex_lock(&g_cfg.lock);
        if (!atomic_load_explicit(&g_cfg.ready, memory_order_relaxed)) {
            double a = ws_parse_aspect(getenv("DM_VK_PICTURE_ASPECT"));
            g_cfg.aspect = a > K169 ? a : 0;
            if (g_cfg.aspect) LOG("mcd2 wide: views follow the %.4f picture (Hor+; restart to change)", g_cfg.aspect);
            atomic_store_explicit(&g_cfg.ready, 1, memory_order_release);
        }
        pthread_mutex_unlock(&g_cfg.lock);
    }
    return g_cfg.aspect;
}

// The view aspect division about to execute: s0 the view width as a float, s<reg> the height. A frame
// ratio (16:9, or its 1.6 neighbour) becomes the picture's in the same proportion by way of the divisor;
// any other view keeps its own ratio.
static void cam(uint64_t *r, int reg) {
    double A = aspect();
    if (!A || reg < 0 || reg > 31 || reg == 0) return;
    float *num = (float *)(void *)&r[32];
    float *den = (float *)(void *)&r[32 + 2 * reg];
    float n = *num, d = *den;
    if (!(n > 0.1f && d > 0.1f) || !isfinite(n) || !isfinite(d)) return;
    double ratio = (double)n / (double)d;
    if (!ws_close_to(ratio, K169, 0.01) && !ws_close_to(ratio, 1.6, 0.01)) return;
    double out_ratio = ratio * (A / K169);
    float out_den = (float)((double)n / out_ratio);
    unsigned lg = atomic_load_explicit(&g_logs, memory_order_relaxed);
    if (lg < 8 && atomic_fetch_add_explicit(&g_logs, 1, memory_order_relaxed) < 8)
        LOG("mcd2 wide: view aspect %.4f -> %.4f (Hor+)", ratio, out_ratio);
    *den = out_den;
}

static void mcd2_wide_gate(uint64_t *r, int param) {
    if (param < 0) return;
    switch (param >> 5) {
    case 0: cam(r, param & 31); break;   // the view aspect fdiv: the divisor register in bits 0-4, the dividend in s0
    }
}

__attribute__((constructor)) static void mcd2_wide_attach(void) { gate_obs_set(OBS_MCD2_WIDE, mcd2_wide_gate); }
