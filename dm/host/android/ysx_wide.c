// SPDX-License-Identifier: GPL-3.0-or-later
// Ys X: Nordics (Switch 1), main 1.0.3 (build ID c55f6b8aefa54324c8e3debe0912c57c): the perspective cameras
// follow a picture wider than 16:9 (Game settings > Aspect ratio / Screen shape; DM_VK_PICTURE_ASPECT=<w>:<h>,
// vka_present.c). See wide_shape.h. Only wider pictures are in scope (19.5:9..21:9 phones): 16:9 and narrower
// run no callback.
// Gate frame (entry.S dm_gate): x0..x30 at r[0..30], q0..q31 at r[32 + 2 * n]; a write to a register takes
// effect when the gate returns, and the gated instruction then executes.
//
// Falcom's camera update (main+0x8ff49c) switches on the camera's mode field (+0x84, loaded from the scene's
// "mode" key by the camera loader at main+0x8ffdb0, which also fills width/height (+0xa8/+0xac), cam_fov
// (+0x88) and cam_dist (+0x8c)):
//   mode 1 (perspective, gated here): aspect = (float)width / (float)height (fdiv at main+0x8ff698), stored
//     to the stack parameter block at main+0x8ff6bc (`str s8,[sp,#0x354]`; fov at +0x350 from +0x88, near 0.1
//     and far 1000.0 at +0x358) and kept in s8 to scale the frustum corners (main+0x8ff738); the resulting
//     matrix is stored to the camera at +0x0. The gate runs before the store, so s8 is still ours to change.
//   mode 0 (orthographic: a matrix from 1/width and 1/height at main+0x8ff54c/main+0x8ff554) and mode 2
//     (the matrix copied from the child camera at +0x90, whose own update built it) are not gated, and neither
//     is the presenter's window/crop fitting (the window builder's sizes from the display singleton at
//     main+0x8a44e4, the crop rect at main+0x434624/main+0x8a4d24): the frame stays 16:9 and only the
//     perspective projections widen.
//
// Wider keeps the vertical field of view (Hor+): only the aspect changes, never the fov the scene carries.
// The gate sets the aspect outright from the frame aspect, so any other view (a camera whose width/height
// give another ratio) keeps its own.
#include "wide_shape.h"

#define YSX_MAIN_BUILD "c55f6b8aefa54324c8e3debe0912c57c"
#define K169 WS_K169

static ws_cfg_t g_cfg = WS_CFG_INIT;
static _Atomic unsigned g_logs;

// The picture's shape, read once (restart to change it, as the launcher does); 0 unless this build and a
// shape wider than 16:9 (a narrower one keeps the shipped 16:9 cameras, so nothing here fires for it)
static double aspect(void) {
    if (strcmp(dm_main_build(), YSX_MAIN_BUILD)) return 0;
    if (!atomic_load_explicit(&g_cfg.ready, memory_order_acquire)) {
        pthread_mutex_lock(&g_cfg.lock);
        if (!atomic_load_explicit(&g_cfg.ready, memory_order_relaxed)) {
            double a = ws_parse_aspect(getenv("DM_VK_PICTURE_ASPECT"));
            g_cfg.aspect = a > K169 ? a : 0;
            if (g_cfg.aspect) LOG("ysx wide: cameras follow the %.4f picture (Hor+; restart to change)", g_cfg.aspect);
            atomic_store_explicit(&g_cfg.ready, 1, memory_order_release);
        }
        pthread_mutex_unlock(&g_cfg.lock);
    }
    return g_cfg.aspect;
}

// A camera aspect in s<reg> about to be stored: the frame's (16:9, or its 1.6 neighbour) becomes the
// picture's in the same proportion; any other view keeps its own aspect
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
        LOG("ysx wide: camera aspect %.4f -> %.4f (Hor+)", in, out);
    *s = out;
}

static void ysx_wide_gate(uint64_t *r, int param) {
    if (param < 0) return;
    switch (param >> 5) {
    case 0: cam(r, param & 31); break;   // the perspective camera's aspect store: the register holds s8
    }
}

__attribute__((constructor)) static void ysx_wide_attach(void) { gate_obs_set(OBS_YSX_WIDE, ysx_wide_gate); }
