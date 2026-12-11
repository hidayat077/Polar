// SPDX-License-Identifier: GPL-3.0-or-later
// Mewgenics (Switch 2), main 1.1.21220 (build ID 2b5b50dd34e74ff21c7488a7507523bd): the view follows a
// picture wider than 16:9 (Game settings > Aspect ratio / Screen shape; DM_VK_PICTURE_ASPECT=<w>:<h>,
// vka_present.c). See wide_shape.h. Only wider pictures are in scope (19.5:9..21:9 phones): 16:9 and
// narrower run no callback.
// Gate frame (entry.S dm_gate): x0..x30 at r[0..30], q0..q31 at r[32 + 2 * n]; a write to a register
// takes effect when the gate returns, and the gated instruction then executes. The gated divisions are
// double divisions: the register's low lane holds the double.
//
// Nicalis' video setup fits the render size to the window (the app struct's +0xc10/+0xc14, 1920x1080)
// times its render scale (+0xc18) at the logical aspect -- the window's own when the size flag at
// +0xbc7 is clear, the logical size fields (+0xbd0/+0xbd8) when it is set. The fit is computed twice:
// the render-size getter (main+0xa45920, returning the fitted size packed) and the resize handler
// (main+0xa43ab0, which also fits the logical rect and publishes the sizes), each dividing the logical
// height over width (`fdiv d4,d1,d0`, kind 0: the dividend d1 scaled) in one arm and the logical width
// over height (`fdiv d0,d0,d1`, kind 1: the divisor d1 scaled) in the other, so the same widened aspect
// reaches the render size whichever arm the fit takes. On a frame ratio (16:9, or its 1.6 neighbour, in
// proportion) the adjusted register makes the logical aspect the picture's; the scale factors
// (window/logical) and every other computed size keep their shipped form. Wider keeps the vertical
// logical extent (Hor+): only the horizontal reach changes. The guest-Vulkan present then aspect-fits
// the widened framebuffer into the phone window (vka_guest.c) with no stretch.
//
// The framebuffer itself follows the SDL window the game creates (1920x1080 from its fields), so the
// window size is widened too: kind 2 rewrites the width the window creation is about to use -- at the
// height selection just before the SDL_CreateWindow call (main+0xa42454, `csel w2,w9,w8,lt`: the width
// already selected in w1, the height candidates in w8 (field) and w9 (global)) -- to selected height *
// picture when the requested shape is the frame's, and kind 3 rewrites the packed 1920x1080 the init
// stores into the window fields at the end (main+0xa42358, `str x8,[x19,#0xc10]`) the same way, so the
// fields the fit reads carry the picture's shape as well. Kind 4 rewrites the logical width default
// the app constructor stores (1280.0 into +0xbd0 at main+0x7b2e4c, beside the 720.0 height at +0xbd8):
// the rendering viewport is laid out at that logical size, so widening the window alone left the
// 16:9 logical rect anchored at the left of the wider framebuffer (seen on device 2026-12-11). And
// kind 5 rewrites the render-scale store (main+0xa422c4, `str x8,[x19,#0xc18]`): on Android the
// viewport is the window times the render scale (the host perf patch's 0.75 default, loader.c
// mew_perf_apply), so in the widened window it would cover only the left-top 75% -- on a wider
// picture the default scale is restored to 1.0 so the viewport fills the window (an explicit
// DM_MEW_SCALE choice is left alone).
#include "wide_shape.h"

#define MEW_MAIN_BUILD "2b5b50dd34e74ff21c7488a7507523bd"
#define K169 WS_K169

static ws_cfg_t g_cfg = WS_CFG_INIT;
static _Atomic unsigned g_logs;

// The picture's shape, read once (restart to change it, as the launcher does); 0 unless this build and a
// shape wider than 16:9 (a narrower one keeps the shipped 16:9 view, so nothing here fires for it)
static double aspect(void) {
    if (strcmp(dm_main_build(), MEW_MAIN_BUILD)) return 0;
    if (!atomic_load_explicit(&g_cfg.ready, memory_order_acquire)) {
        pthread_mutex_lock(&g_cfg.lock);
        if (!atomic_load_explicit(&g_cfg.ready, memory_order_relaxed)) {
            double a = ws_parse_aspect(getenv("DM_VK_PICTURE_ASPECT"));
            g_cfg.aspect = a > K169 ? a : 0;
            if (g_cfg.aspect) LOG("mew wide: view follows the %.4f picture (Hor+; restart to change)", g_cfg.aspect);
            atomic_store_explicit(&g_cfg.ready, 1, memory_order_release);
        }
        pthread_mutex_unlock(&g_cfg.lock);
    }
    return g_cfg.aspect;
}

static void note(const char *what, double in, double out) {
    unsigned lg = atomic_load_explicit(&g_logs, memory_order_relaxed);
    if (lg < 8 && atomic_fetch_add_explicit(&g_logs, 1, memory_order_relaxed) < 8)
        LOG("mew wide: %s aspect %.4f -> %.4f (Hor+)", what, in, out);
}

// Kind 0: a logical height/width division about to execute (`fdiv d4,d1,d0`): d<reg> (d1) the logical
// height as a double, d0 the logical width. The inverse frame ratio (9:16, or its 1/1.6 neighbour) is
// scaled by 16:9 over the picture by way of the dividend.
static void log_inv(uint64_t *r, int reg) {
    double A = aspect();
    if (!A || reg < 0 || reg > 31) return;
    double *num = (double *)(void *)&r[32 + 2 * reg];
    double *den = (double *)(void *)&r[32];   // d0: the logical width (fixed by the instruction)
    double n = *num, d = *den;
    if (!(n > 0.1 && d > 0.1) || !isfinite(n) || !isfinite(d)) return;
    double ratio = n / d;   // logical height / width
    if (!ws_close_to(ratio, 1.0 / K169, 0.01) && !ws_close_to(ratio, 1.0 / 1.6, 0.01)) return;
    double out_ratio = ratio * (K169 / A);
    note("logical", 1.0 / ratio, 1.0 / out_ratio);
    *num = n * (K169 / A);
}

// Kind 1: a logical width/height division about to execute (`fdiv d0,d0,d1`): d0 the logical width as
// a double, d<reg> (d1) the logical height. A frame ratio (16:9, or its 1.6 neighbour) becomes the
// picture's in the same proportion by way of the divisor.
static void log_fwd(uint64_t *r, int reg) {
    double A = aspect();
    if (!A || reg < 0 || reg > 31) return;
    double *num = (double *)(void *)&r[32];   // d0: the logical width (fixed by the instruction)
    double *den = (double *)(void *)&r[32 + 2 * reg];
    double n = *num, d = *den;
    if (!(n > 0.1 && d > 0.1) || !isfinite(n) || !isfinite(d)) return;
    double ratio = n / d;   // logical width / height
    if (!ws_close_to(ratio, K169, 0.01) && !ws_close_to(ratio, 1.6, 0.01)) return;
    double out_ratio = ratio * (A / K169);
    note("logical", ratio, out_ratio);
    *den = n / out_ratio;
}

// Kind 2: the height selection just before the window creation about to execute (`csel w2,w9,w8,lt`
// before `bl` SDL_CreateWindow): w<reg> (w1) already holds the selected width, w8 the field height and
// w9 the global height the csel picks between (field when it is not negative, global otherwise). A
// frame shape there becomes the picture's by widening the width to selected height * picture (the
// height is the frame's own); any other requested shape keeps its own.
static void win_create(uint64_t *r, int reg) {
    double A = aspect();
    if (!A || reg < 0 || reg > 31) return;
    uint32_t *wp = (uint32_t *)(void *)&r[reg];
    int32_t fh = (int32_t)(uint32_t)r[8];   // w8: the field height (csel's second candidate)
    uint32_t gh = (uint32_t)r[9];           // w9: the global height (csel's first candidate)
    uint32_t w = *wp, h = fh < 0 ? gh : (uint32_t)fh;
    if (!w || !h) return;
    double ratio = (double)w / (double)h;
    if (!ws_close_to(ratio, K169, 0.01) && !ws_close_to(ratio, 1.6, 0.01)) return;
    uint32_t out_w = (uint32_t)((double)h * ratio * (A / K169) + 0.5);
    note("window", ratio, (double)out_w / (double)h);
    r[reg] = out_w;
}

// Kind 3: the init's packed window-size store about to execute (`str x8,[x19,#0xc10]`): x<reg> holds
// width in its low half and height in its high half (1920x1080 as shipped). A frame shape there is
// widened the same way (the width becomes height * picture); anything else keeps its own.
static void win_store(uint64_t *r, int reg) {
    double A = aspect();
    if (!A || reg < 0 || reg > 31) return;
    uint64_t v = r[reg];
    uint32_t w = (uint32_t)v, h = (uint32_t)(v >> 32);
    if (!w || !h) return;
    double ratio = (double)w / (double)h;
    if (!ws_close_to(ratio, K169, 0.01) && !ws_close_to(ratio, 1.6, 0.01)) return;
    uint32_t out_w = (uint32_t)((double)h * ratio * (A / K169) + 0.5);
    note("window", ratio, (double)out_w / (double)h);
    r[reg] = (uint64_t)out_w | ((uint64_t)h << 32);
}

// Kind 4: the constructor's logical-width store about to execute (`str x8,[x19,#0xbd0]`): x<reg> holds
// the shipped logical width default as a double (1280.0, beside the 720.0 height at +0xbd8). On that
// exact default the width becomes the picture's (1280 * picture / 16:9), so the logical rect the
// rendering viewport is laid out at widens with the window; anything else keeps its own.
static void log_width(uint64_t *r, int reg) {
    double A = aspect();
    if (!A || reg < 0 || reg > 31) return;
    double *v = (double *)(void *)&r[reg];
    if (!ws_close_to(*v, 1280.0, 0.01)) return;
    double out = *v * (A / K169);
    unsigned lg = atomic_load_explicit(&g_logs, memory_order_relaxed);
    if (lg < 8 && atomic_fetch_add_explicit(&g_logs, 1, memory_order_relaxed) < 8)
        LOG("mew wide: logical width %.0f -> %.0f (Hor+)", *v, out);
    *v = out;
}

// Kind 5: the render-scale store about to execute (`str x8,[x19,#0xc18]`): x<reg> holds the scale as
// a double's bits (the shipped 1.0, or the host perf patch's 0.75 default on Android). On that 0.75
// default a wider picture restores 1.0, so the viewport (window * scale) fills the widened window
// instead of covering its left-top 75%; an explicit DM_MEW_SCALE choice (any other value) is kept.
static void render_scale(uint64_t *r, int reg) {
    double A = aspect();
    if (!A || reg < 0 || reg > 30) return;
    uint64_t *bits = &r[reg];
    double v;
    memcpy(&v, bits, sizeof v);
    if (!ws_close_to(v, 0.75, 0.001)) return;
    unsigned lg = atomic_load_explicit(&g_logs, memory_order_relaxed);
    if (lg < 8 && atomic_fetch_add_explicit(&g_logs, 1, memory_order_relaxed) < 8)
        LOG("mew wide: render scale %.2f -> 1.00 for the %.4f picture (Hor+)", v, A);
    *bits = 0x3ff0000000000000ULL;   // 1.0
}

static void mew_wide_gate(uint64_t *r, int param) {
    if (param < 0) return;
    switch (param >> 5) {
    case 0: log_inv(r, param & 31); break;   // logical height/width fdiv: dividend register in bits 0-4 (d1), divisor in d0
    case 1: log_fwd(r, param & 31); break;   // logical width/height fdiv: divisor register in bits 0-4 (d1), dividend in d0
    case 2: win_create(r, param & 31); break; // before SDL_CreateWindow: width register in bits 0-4 (w1), height candidates in w8/w9
    case 3: win_store(r, param & 31); break;  // packed window-size store: packed register in bits 0-4 (x8)
    case 4: log_width(r, param & 31); break;  // logical width default store: double register in bits 0-4 (x8)
    case 5: render_scale(r, param & 31); break; // render-scale store: double-bits register in bits 0-4 (x8)
    }
}

__attribute__((constructor)) static void mew_wide_attach(void) { gate_obs_set(OBS_MEW_WIDE, mew_wide_gate); }
