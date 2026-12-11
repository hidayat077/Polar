// SPDX-License-Identifier: GPL-3.0-or-later
// Minecraft Dungeons II (Switch 1), main 1.1.3.0 (build ID c6b32f4d3d4243ff190b082b4f6aea18): the views
// follow a picture wider than 16:9 (Game settings > Aspect ratio / Screen shape; DM_VK_PICTURE_ASPECT=<w>:<h>,
// vka_present.c). See wide_shape.h. Only wider pictures are in scope (19.5:9..21:9 phones): 16:9 and narrower
// run no callback.
// Gate frame (entry.S dm_gate): x0..x30 at r[0..30], q0..q31 at r[32 + 2 * n]; a write to a register takes
// effect when the gate returns, and the gated instruction then executes.
//
// The per-view projection setup (main+0x2963a0c, called from the scene view creation at main+0x2964260)
// builds the projection matrix from the view info (x20: fov field +0x40, aspect fields +0x58/+0x5c, mode
// byte +0x69, constrain flag byte +0x68 bit 0) and the view (x19, its rect at +0x120) in two paths:
//   unconstrained (the shipped cameras): the view rect's aspect is divided from its ints --
//     width/height at main+0x2963aac (`fdiv s1,s0,s1`) in the perspective arm, height/width at
//     main+0x2963b28 (`fdiv s8,s0,s1`) in the other axis arm -- and the divisions at main+0x2963b58/
//     main+0x2963b60 turn them into the matrix's x/y scales (the aspect built in double at the matrix
//     stores that follow). The gates adjust the divisor (kind 0) and the dividend (kind 1) so the ratio
//     becomes the picture's when it is the frame's (16:9, or its 1.6 neighbour, in proportion).
//   constrained (flag bit set): the shared projection helper (main+0x2963800) reads the aspect from the
//     view info's field at +0x5c -- 1.0/aspect at main+0x2963840 (`fdiv s0,s5,s0`, divisor adjusted,
//     kind 2) and aspect/tan at main+0x296396c (`fdiv d0,d9,d0`, the aspect in d9 adjusted, kind 3).
// Fov, the tan divisions and the clip planes keep their shipped form. Wider keeps the vertical field of
// view (Hor+): only the aspect changes.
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

static void note(const char *what, double in, double out) {
    unsigned lg = atomic_load_explicit(&g_logs, memory_order_relaxed);
    if (lg < 8 && atomic_fetch_add_explicit(&g_logs, 1, memory_order_relaxed) < 8)
        LOG("mcd2 wide: %s aspect %.4f -> %.4f (Hor+)", what, in, out);
}

// Kind 0: the rect aspect division about to execute: s0 the rect width as a float, s<reg> the height. A
// frame ratio (16:9, or its 1.6 neighbour) becomes the picture's in the same proportion by way of the
// divisor; any other rect keeps its own ratio.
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
    note("view", ratio, out_ratio);
    *den = out_den;
}

// Kind 1: the other axis arm's inverse aspect division about to execute: s<reg> (s0) the rect height as
// a float, s1 the width. The inverse frame ratio (9:16, or its neighbour) is scaled by 16:9 over the
// picture by way of the dividend (which is what the width over height ratio must shrink by), keeping the
// same widened view as kind 0's arm.
static void cam_inv(uint64_t *r, int reg) {
    double A = aspect();
    if (!A || reg < 0 || reg > 31) return;
    float *num = (float *)(void *)&r[32 + 2 * reg];
    float *den = (float *)(void *)&r[34];   // s1: the width (fixed by the instruction)
    float n = *num, d = *den;
    if (!(n > 0.1f && d > 0.1f) || !isfinite(n) || !isfinite(d)) return;
    double ratio = (double)n / (double)d;   // height / width
    if (!ws_close_to(ratio, 1.0 / K169, 0.01) && !ws_close_to(ratio, 1.0 / 1.6, 0.01)) return;
    double out_ratio = ratio * (K169 / A);
    float out_num = (float)((double)n * (K169 / A));
    note("view", 1.0 / ratio, 1.0 / out_ratio);
    *num = out_num;
}

// Kind 2: the constrained helper's reciprocal division about to execute: s5 the 1.0 dividend, s<reg>
// (s0) the aspect field itself. A frame aspect there becomes the picture's by scaling the divisor by
// the picture over 16:9 (the division's result is its reciprocal).
static void constrained_recip(uint64_t *r, int reg) {
    double A = aspect();
    if (!A || reg < 0 || reg > 31) return;
    float *num = (float *)(void *)&r[42];   // s5: the 1.0 dividend (fixed by the instruction)
    float *den = (float *)(void *)&r[32 + 2 * reg];
    float n = *num, d = *den;
    if (!(n > 0.1f && n < 10.0f) || !(d > 0.1f && d < 10.0f) || !isfinite(n) || !isfinite(d)) return;
    double asp = (double)d / (double)n;     // the aspect field (the dividend is 1.0)
    if (!ws_close_to(asp, K169, 0.01) && !ws_close_to(asp, 1.6, 0.01)) return;
    double out_asp = asp * (A / K169);
    float out_den = (float)((double)d * (A / K169));
    note("constrained camera", asp, out_asp);
    *den = out_den;
}

// Kind 3: the constrained helper's aspect-over-tan division about to execute: d<reg> (d9) the aspect
// field as a double (its bits in the q register's low lane), d0 the tan. A frame aspect there becomes
// the picture's by scaling the dividend by the picture over 16:9.
static void constrained_dbl(uint64_t *r, int reg) {
    double A = aspect();
    if (!A || reg < 0 || reg > 31) return;
    double *asp = (double *)(void *)&r[32 + 2 * reg];
    double a = *asp;
    if (!(a > 0.1 && a < 10.0) || !isfinite(a)) return;
    if (!ws_close_to(a, K169, 0.01) && !ws_close_to(a, 1.6, 0.01)) return;
    note("constrained camera", a, a * (A / K169));
    *asp = a * (A / K169);
}

static void mcd2_wide_gate(uint64_t *r, int param) {
    if (param < 0) return;
    switch (param >> 5) {
    case 0: cam(r, param & 31); break;              // rect aspect fdiv: divisor register in bits 0-4, dividend in s0
    case 1: cam_inv(r, param & 31); break;          // inverse rect aspect fdiv: dividend register in bits 0-4, divisor in s1
    case 2: constrained_recip(r, param & 31); break; // constrained reciprocal fdiv: divisor register in bits 0-4, dividend in s5
    case 3: constrained_dbl(r, param & 31); break;   // constrained aspect/tan fdiv: dividend register in bits 0-4, divisor in d0
    }
}

__attribute__((constructor)) static void mcd2_wide_attach(void) { gate_obs_set(OBS_MCD2_WIDE, mcd2_wide_gate); }
