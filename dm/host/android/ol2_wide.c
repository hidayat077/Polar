// SPDX-License-Identifier: GPL-3.0-or-later
// Outlast 2 (Switch 1), main 1.0.0 (build ID f18acda7a11cb2875beda73d69d915a1): the view follows a picture
// wider than 16:9 (Game settings > Aspect ratio / Screen shape; DM_VK_PICTURE_ASPECT=<w>:<h>,
// vka_present.c). See wide_shape.h. Only wider pictures are in scope (19.5:9..21:9 phones): 16:9 and narrower
// run no callback.
// Gate frame (entry.S dm_gate): x0..x30 at r[0..30], q0..q31 at r[32 + 2 * n]; a write to a register takes
// effect when the gate returns, and the gated instruction then executes.
//
// ULocalPlayer::CalcSceneView (main+0x760b1c) builds the view and projection matrices each frame. The view
// rect fractions (this+0xb0..0xbc) times the viewport's size (the GetSizeX/GetSizeY virtuals) give the rect
// ints on the stack, and the projection is built at main+0x7610c8..0x761220 in one of two arms:
//   default arm: the rect aspect (float)width/(float)height is divided at main+0x761100
//     (`fdiv s0,s0,s1`), then sx = (1.6/aspect)/tan(half-fov) at main+0x761110 and sy = 1.6/tan at
//     main+0x76111c (half-fov = the view's FOV in s8 -- from the camera's default at +0x4cc or the script
//     CalcView -- scaled by the pi/360 pair at main+0x7610e4/main+0x7610e8), into the matrix at sp+0x350.
//   constrained arm (the PlayerCamera at [[this+0x70]+0x460] with bit 1 of its flag byte at +0x26c set):
//     sx = 1.0/tan(half-fov) at main+0x7611b4 (`fdiv s12,s1,s0`) and sy = customAspect/tan at
//     main+0x7611c0, customAspect the field at camera+0x274 (still in s10 at the first division).
// The gates widen the horizontal reach the same way in both arms -- the aspect division's divisor in the
// default arm, the 1.0 dividend of the sx division in the constrained arm (which scales sx by 16:9 over
// the picture's, as the default arm's aspect does) -- only on a frame ratio (16:9, or its 1.6 neighbour,
// in proportion); fov, near/far and every other derived value keep their shipped form. Wider keeps the
// vertical field of view (Hor+): only the horizontal scale changes.
#include "wide_shape.h"

#define OL2_MAIN_BUILD "f18acda7a11cb2875beda73d69d915a1"
#define K169 WS_K169

static ws_cfg_t g_cfg = WS_CFG_INIT;
static _Atomic unsigned g_logs;

// The picture's shape, read once (restart to change it, as the launcher does); 0 unless this build and a
// shape wider than 16:9 (a narrower one keeps the shipped 16:9 view, so nothing here fires for it)
static double aspect(void) {
    if (strcmp(dm_main_build(), OL2_MAIN_BUILD)) return 0;
    if (!atomic_load_explicit(&g_cfg.ready, memory_order_acquire)) {
        pthread_mutex_lock(&g_cfg.lock);
        if (!atomic_load_explicit(&g_cfg.ready, memory_order_relaxed)) {
            double a = ws_parse_aspect(getenv("DM_VK_PICTURE_ASPECT"));
            g_cfg.aspect = a > K169 ? a : 0;
            if (g_cfg.aspect) LOG("ol2 wide: view follows the %.4f picture (Hor+; restart to change)", g_cfg.aspect);
            atomic_store_explicit(&g_cfg.ready, 1, memory_order_release);
        }
        pthread_mutex_unlock(&g_cfg.lock);
    }
    return g_cfg.aspect;
}

// The default arm's rect aspect division about to execute: s0 the rect width as a float, s<reg> the
// height. A frame ratio (16:9, or its 1.6 neighbour) becomes the picture's in the same proportion by way
// of the divisor; any other rect keeps its own ratio.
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
        LOG("ol2 wide: view aspect %.4f -> %.4f (Hor+)", ratio, out_ratio);
    *den = out_den;
}

// The constrained arm's horizontal scale division about to execute: s12 = 1.0/tan in s1/s0, the custom
// aspect still in s10. On a frame custom aspect the dividend is scaled by 16:9 over the picture's, as the
// rect aspect scales sx in the default arm; any other custom aspect keeps its shipped scale.
static void constrained(uint64_t *r, int reg) {
    double A = aspect();
    if (!A || reg < 0 || reg > 31) return;
    float ca = *(float *)(void *)&r[32 + 2 * 10];   // s10: the camera's custom aspect (camera+0x274)
    if (!(ca > 0.1f && ca < 10.0f) || !isfinite(ca)) return;
    if (!ws_close_to(ca, K169, 0.01) && !ws_close_to(ca, 1.6, 0.01)) return;
    float *num = (float *)(void *)&r[32 + 2 * reg]; // s1: the 1.0 dividend
    float n = *num;
    if (!(n > 0.1f && n < 10.0f) || !isfinite(n)) return;
    unsigned lg = atomic_load_explicit(&g_logs, memory_order_relaxed);
    if (lg < 8 && atomic_fetch_add_explicit(&g_logs, 1, memory_order_relaxed) < 8)
        LOG("ol2 wide: constrained camera aspect %.4f -> %.4f (Hor+)", (double)ca, (double)ca * (A / K169));
    *num = (float)((double)n * (K169 / A));
}

static void ol2_wide_gate(uint64_t *r, int param) {
    if (param < 0) return;
    switch (param >> 5) {
    case 0: cam(r, param & 31); break;          // the rect aspect fdiv: divisor register in bits 0-4, dividend in s0
    case 1: constrained(r, param & 31); break;  // the constrained arm's sx fdiv: dividend register in bits 0-4, divisor in s0
    }
}

__attribute__((constructor)) static void ol2_wide_attach(void) { gate_obs_set(OBS_OL2_WIDE, ol2_wide_gate); }
