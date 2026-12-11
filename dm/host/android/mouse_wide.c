// SPDX-License-Identifier: GPL-3.0-or-later
// MOUSE P.I. For Hire (Switch 2), main 1.2.2 (build ID bf453c0d862d3629012d027e04c0957c): the view
// follows a picture wider than 16:9 (Game settings > Aspect ratio / Screen shape;
// DM_VK_PICTURE_ASPECT=<w>:<h>, vka_present.c). See wide_shape.h. Only wider pictures are in scope
// (19.5:9..21:9 phones): 16:9 and narrower run no callback.
// Gate frame (entry.S dm_gate): x0..x30 at r[0..30], q0..q31 at r[32 + 2 * n]; a write to a register
// takes effect when the gate returns, and the gated instruction then executes.
//
// The per-camera projection builder (main+0x1a62c00, called per camera from main+0x1a182d8 with the
// camera's aspect float and a second float from its fields at +0x3c/+0x48, and its screen size pair) fills
// a projection-parameter struct: in the perspective arm it takes tan(fov * pi/360) of the view info's fov
// field (+0x10), forms the camera aspect's double (2*aspect in s1) at main+0x1a62ca8 (`fdiv s1,s1,s10`,
// over the info field at +0x1c4), and divides the reciprocal tan by it into output+0x5c
// (main+0x1a62cb4) -- the horizontal scale, proportional to 1/(aspect*tan). The gate sits on that fdiv
// and scales the dividend by the picture over 16:9 when the halved dividend is the frame's aspect (or,
// read the other way, its reciprocal), so the horizontal scale becomes the picture's; fov, the ortho arm
// and every other derived value keep their shipped form. Wider keeps the vertical field of view (Hor+).
#include "wide_shape.h"

#define MOUSE_MAIN_BUILD "bf453c0d862d3629012d027e04c0957c"
#define K169 WS_K169

static ws_cfg_t g_cfg = WS_CFG_INIT;
static _Atomic unsigned g_logs;

// The picture's shape, read once (restart to change it, as the launcher does); 0 unless this build and a
// shape wider than 16:9 (a narrower one keeps the shipped 16:9 views, so nothing here fires for it)
static double aspect(void) {
    if (strcmp(dm_main_build(), MOUSE_MAIN_BUILD)) return 0;
    if (!atomic_load_explicit(&g_cfg.ready, memory_order_acquire)) {
        pthread_mutex_lock(&g_cfg.lock);
        if (!atomic_load_explicit(&g_cfg.ready, memory_order_relaxed)) {
            double a = ws_parse_aspect(getenv("DM_VK_PICTURE_ASPECT"));
            g_cfg.aspect = a > K169 ? a : 0;
            if (g_cfg.aspect) LOG("mouse wide: camera follows the %.4f picture (Hor+; restart to change)", g_cfg.aspect);
            atomic_store_explicit(&g_cfg.ready, 1, memory_order_release);
        }
        pthread_mutex_unlock(&g_cfg.lock);
    }
    return g_cfg.aspect;
}

// The perspective arm's aspect division about to execute: s<reg> (s1) holds twice the camera aspect
// (formed by fadd s1,s9,s9 at main+0x1a62c9c), s10 the info field it is divided by. A frame aspect
// (16:9, or its 1.6 neighbour) is widened in proportion by scaling the dividend; the same value read
// as the reciprocal aspect is widened the other way. Anything else keeps its shipped scale.
static void cam(uint64_t *r, int reg) {
    double A = aspect();
    if (!A || reg < 0 || reg > 31) return;
    float *num = (float *)(void *)&r[32 + 2 * reg];
    float *den = (float *)(void *)&r[52];   // s10: the info field (fixed by the instruction)
    float n = *num, d = *den;
    if (!(n > 0.1f) || !isfinite(n) || !isfinite(d) || d == 0.0f) return;
    double a0 = (double)n * 0.5;            // the camera aspect (or its reciprocal) itself
    double factor, eff_in;
    if (ws_close_to(a0, K169, 0.01) || ws_close_to(a0, 1.6, 0.01)) { factor = A / K169; eff_in = a0; }
    else if (ws_close_to(a0, 1.0 / K169, 0.01) || ws_close_to(a0, 1.0 / 1.6, 0.01)) { factor = K169 / A; eff_in = 1.0 / a0; }
    else return;
    unsigned lg = atomic_load_explicit(&g_logs, memory_order_relaxed);
    if (lg < 8 && atomic_fetch_add_explicit(&g_logs, 1, memory_order_relaxed) < 8)
        LOG("mouse wide: camera aspect %.4f -> %.4f (Hor+)", eff_in, eff_in * (A / K169));
    *num = (float)((double)n * factor);
}

static void mouse_wide_gate(uint64_t *r, int param) {
    if (param < 0) return;
    switch (param >> 5) {
    case 0: cam(r, param & 31); break;   // the perspective arm's aspect fdiv: dividend register in bits 0-4 (s1), divisor in s10
    }
}

__attribute__((constructor)) static void mouse_wide_attach(void) { gate_obs_set(OBS_MOUSE_WIDE, mouse_wide_gate); }
