// Adaptive hysteresis and thermal-aware backoff controller for KGSL host-DCVS mode 2
// (`DM_VK_GPU_FLOOR_AUTO=2`, `DM_VK_GPU_FLOOR_ADAPT=0|1|2`, `vka_dev.c`).
//
// Plain C, no Vulkan or Android headers: unit-tested on Linux/macOS by `dm/host/tests/t_android_gpufloor.c`.
//
// Why this exists (Snapdragon 870 / Adreno 650 host-DCVS):
// - Host-DCVS KGSL only supports `highest` (level 1) or `none` (level 0), never intermediate percentages.
// - Holding `highest` unconditionally on 60 fps games with GPU busy ~9-10.6 ms (e.g. Super Mario Odyssey)
//   drives thermal status from 0 to 3 (SEVERE) in ~75 s despite 6+ ms of GPU headroom.
// - Conversely, releasing too early on 30 fps games (or using only p50 / cold-starting disengaged / clamping
//   backoff to 300 frames, as in the earlier 054cbc6c controller reverted by ff01cea4) lets Adreno DCVS
//   clock down to ~305 MHz and drops 30 fps games to 20 fps.
//
// Design invariants:
// 1. Starts engaged (`engaged = 1`) so cold-start frames never drop GPU clocks before the rolling window fills.
// 2. Evaluates `gpu_p90` (not just `gpu_p50`) and `span_p90` against the active frame budget.
// 3. `DM_VK_GPU_FLOOR_ADAPT=2` (default on host-DCVS):
//    - On 60 fps budgets (<= 22 ms): releases when cool below 65% budget (`< 10.8 ms` at 60 fps) over 60 frames,
//      and under `thermal >= 3` (SEVERE, with `headroom < 0` or `>= 0.85` so Android 14 devices whose headroom
//      caps at `1.00` trigger reliably) releases below 72% budget (`< 12.0 ms` at 60 fps) over 30 frames even
//      when pipelined overlap lifts `span_p90` up to 130% budget (`< 21.7 ms` at 60 fps).
//    - On 30 fps budgets (> 22 ms): while cool (`thermal < 3`), stays engaged unless GPU load is trivial
//      (`< 38%` budget, `< 12.7 ms`, e.g. menus/2D), preventing 30 -> 20 fps host-DCVS drops. Under `thermal >= 3`,
//      releases below 72% budget (`< 24.0 ms`) when `span_p90` stays within 95% budget.
// 4. `DM_VK_GPU_FLOOR_ADAPT=1`: full adaptive mode (also releases cool 30 fps below 50% budget).
// 5. `DM_VK_GPU_FLOOR_ADAPT=0`: bypasses adaptive gating (always engages highest clock on draw submissions).
// 6. Immediate 1-frame re-engage on GPU-bound pressure (requiring `gpu_p90` near budget so pipelined 60 fps
//    overlap does not lock the clock high, with a 24-frame thermal>=3 60 fps DCVS ramp settle window that still
//    re-engages in 1 frame on >98% GPU or >125% span overload) + true exponential backoff (300 -> 600 -> 1200 ->
//    2400 -> 4800 frames) whenever a release has to be undone within 90 frames, eliminating periodic oscillation.
#ifndef VKA_GPUFLOOR_H
#define VKA_GPUFLOOR_H
#include <stdint.h>

enum {
    VKA_GF_MODE_OFF = 0,       // always-on level-1 tail floor (ff01cea4 fallback)
    VKA_GF_MODE_FULL = 1,      // aggressive adaptive (releases cool 30 fps below 50%)
    VKA_GF_MODE_SAFE = 2,      // default on host-DCVS: 60 fps light-load + thermal>=3 backoff, safe for 30 fps
};

enum {
    VKA_GF_BACKOFF_MIN = 300,
    VKA_GF_BACKOFF_THERMAL_MAX = 1200,
    VKA_GF_BACKOFF_MAX = 4800,
    VKA_GF_SHORT_RELEASE_FRAMES = 90,
    VKA_GF_STABLE_RELEASE_FRAMES = 600,
    VKA_GF_DCVS_SETTLE_FRAMES = 24,
    VKA_GF_LIGHT_THERMAL_FRAMES = 120,
};

typedef struct {
    int engaged;               // 1 = KGSL floor allowed on draw submissions, 0 = bypassed (DCVS)
    int initialized;           // 0 until first init/step; ensures cold-start defaults to engaged=1
    uint64_t last_f;
    uint64_t below_cnt;
    uint64_t th_below_cnt;
    uint64_t th_light_cnt;
    uint64_t released_f;
    uint64_t hold_until;
    uint64_t backoff;
} vka_gpufloor_state;

typedef struct {
    uint64_t frame;
    double gpu_p50_ms;
    double gpu_p90_ms;
    double span_p90_ms;        // 0.0 when unavailable
    double budget_ms;          // active frame budget (16.67 ms for 60 fps, 33.33 ms for 30 fps)
    int thermal_status;        // Android PowerManager thermal status (0..6, or < 0 unknown)
    float thermal_headroom;    // getThermalHeadroom() (~0.0..1.0+, or < 0.0 unknown)
    int mode;                  // VKA_GF_MODE_*
} vka_gpufloor_in;

static inline void vka_gpufloor_init(vka_gpufloor_state *s) {
    s->engaged = 1;
    s->initialized = 1;
    s->last_f = 0;
    s->below_cnt = 0;
    s->th_below_cnt = 0;
    s->th_light_cnt = 0;
    s->released_f = 0;
    s->hold_until = 0;
    s->backoff = VKA_GF_BACKOFF_MIN;
}

// Classify Android thermal state:
// 0 = cool/normal (thermal <= 2 or unknown)
// 1 = severe (thermal == 3 with unknown headroom or headroom >= 0.85; catches Android 14 ROMs that cap headroom at 1.00)
// 2 = critical (thermal >= 4)
static inline int vka_gpufloor_thermal_level(int thermal_status, float thermal_headroom) {
    if (thermal_status >= 4) return 2;
    if (thermal_status >= 3 && (thermal_headroom < 0.0f || thermal_headroom >= 0.85f)) return 1;
    return 0;
}

// Advance controller by one frame sample. Returns:
//   0 = no state transition, +1 = engaged (0 -> 1), -1 = released (1 -> 0).
static inline int vka_gpufloor_step(vka_gpufloor_state *s, const vka_gpufloor_in *in) {
    if (!s->initialized) vka_gpufloor_init(s);
    if (in->mode == VKA_GF_MODE_OFF) {
        int was = s->engaged;
        s->engaged = 1;
        s->below_cnt = 0;
        s->th_below_cnt = 0;
        s->th_light_cnt = 0;
        return !was ? 1 : 0;
    }
    if (in->frame == s->last_f) return 0;
    s->last_f = in->frame;
    if (in->budget_ms <= 0.0 || in->gpu_p90_ms <= 0.0) return 0;

    int th_lvl = vka_gpufloor_thermal_level(in->thermal_status, in->thermal_headroom);
    int is_30fps = in->budget_ms > 22.0;
    double b = in->budget_ms;

    // Engage thresholds (immediate 1-frame reaction to protect FPS).
    // Under thermal >= 3, Adreno host-DCVS settles near ~85-88% utilization (~14.2-14.7 ms at 60 fps) while
    // holding full frame rate (span_p90 ~15.6 ms, 0 drops), so 0.90 (15.0 ms @ 60 fps, 30.0 ms @ 30 fps)
    // avoids KGSL vs host-DCVS tug-of-war while still re-engaging in 1 frame before a budget miss.
    double engage_gpu_frac = th_lvl >= 2 ? 0.94 : th_lvl == 1 ? 0.90 : 0.78;
    double span_miss_frac  = th_lvl >= 2 ? 1.00 : th_lvl == 1 ? 0.98 : 0.96;
    // Require GPU busy near budget before classifying a pipelined span > budget as GPU-bound.
    double span_gpu_min_frac = th_lvl >= 2 ? 0.88 : th_lvl == 1 ? 0.84 : 0.72;
    // Release thresholds (sustained headroom required before handing control back to DCVS).
    double release_gpu_frac;
    uint64_t release_frames;
    if (th_lvl >= 2) {
        release_gpu_frac = 0.78;   // < 13.0 ms @ 60 fps, < 26.0 ms @ 30 fps
        release_frames = 20;
    } else if (th_lvl == 1) {
        release_gpu_frac = 0.72;   // < 12.0 ms @ 60 fps, < 24.0 ms @ 30 fps
        release_frames = 30;
    } else if (is_30fps) {
        release_gpu_frac = (in->mode == VKA_GF_MODE_FULL) ? 0.50 : 0.38;   // safe default holds 30 fps games unless trivial
        release_frames = 60;
    } else {
        release_gpu_frac = 0.65;   // < 10.8 ms @ 60 fps (e.g. Odyssey ~9.3-10.6 ms)
        release_frames = 60;
    }
    // Under thermal >= 1 on 60 fps, pipelined CPU+GPU overlap commonly pushes span_p90 past 1.0 * budget
    // even while gpu_p90 stays below release_gpu_frac; keep the tighter 0.95/0.92 limit for 30 fps and cool paths.
    double release_span_frac = (th_lvl >= 1 && !is_30fps) ? 1.30 : (th_lvl >= 1 ? 0.95 : 0.92);

    int span_gpu_bound = in->span_p90_ms > b * span_miss_frac &&
                         in->gpu_p50_ms > in->span_p90_ms * 0.55 &&
                         in->gpu_p90_ms > b * span_gpu_min_frac;
    int want_on = in->gpu_p90_ms > b * engage_gpu_frac || span_gpu_bound;
    int span_ok = in->span_p90_ms <= 0.0 || in->span_p90_ms < b * release_span_frac;
    int can_release = in->gpu_p90_ms < b * release_gpu_frac && span_ok;

    int cur = s->engaged, next = cur;
    if (!cur && th_lvl >= 1 && !is_30fps && s->released_f &&
        in->frame >= s->released_f && in->frame - s->released_f < VKA_GF_DCVS_SETTLE_FRAMES) {
        // After a thermal-3 60 fps release, host-DCVS briefly dips before climbing to a mid OPP:
        // tolerate mild 0.90..0.98 * b transients for 24 frames while keeping 1-frame emergency re-engage.
        want_on = in->gpu_p90_ms > b * 0.98 || in->span_p90_ms > b * 1.25;
    }
    if (want_on) {
        s->below_cnt = 0;
        s->th_below_cnt = 0;
        s->th_light_cnt = 0;
        if (!cur) {
            next = 1;
            if (s->released_f && in->frame >= s->released_f && in->frame - s->released_f < VKA_GF_SHORT_RELEASE_FRAMES) {
                uint64_t bo_max = th_lvl >= 1 ? VKA_GF_BACKOFF_THERMAL_MAX : VKA_GF_BACKOFF_MAX;
                uint64_t hold = s->backoff > bo_max ? bo_max : s->backoff;
                s->hold_until = in->frame + hold;
                uint64_t nb = hold * 2;
                s->backoff = nb > bo_max ? bo_max : nb;
                s->released_f = 0;
            }
        }
    } else if (cur) {
        int light_th_60 = th_lvl >= 1 && !is_30fps &&
                          in->gpu_p90_ms < b * 0.62 &&
                          (in->span_p90_ms <= 0.0 || in->span_p90_ms < b * 1.10);
        if (light_th_60) s->th_light_cnt++;
        else s->th_light_cnt = 0;
        if (can_release) {
            uint64_t *cnt = th_lvl >= 1 ? &s->th_below_cnt : &s->below_cnt;
            if (th_lvl >= 1) s->below_cnt = 0;
            else s->th_below_cnt = 0;
            // On thermal >= 3 at 60 fps, holding KGSL 100% through a 1200-frame backoff while GPU busy is very light
            // (< 62% budget, e.g. Echoes of Wisdom at 9.2-9.3 ms) bakes thermal headroom upward and starves the CPU.
            // Break out of hold_until after VKA_GF_LIGHT_THERMAL_FRAMES consecutive light frames.
            if (++(*cnt) >= release_frames &&
                (in->frame >= s->hold_until || s->th_light_cnt >= VKA_GF_LIGHT_THERMAL_FRAMES)) {
                next = 0;
                s->below_cnt = 0;
                s->th_below_cnt = 0;
                s->th_light_cnt = 0;
                s->released_f = in->frame;
            }
        } else {
            s->below_cnt = 0;
            s->th_below_cnt = 0;
        }
    } else {
        s->below_cnt = 0;
        s->th_below_cnt = 0;
        s->th_light_cnt = 0;
        if (s->released_f && in->frame >= s->released_f && in->frame - s->released_f > VKA_GF_STABLE_RELEASE_FRAMES) {
            s->backoff = VKA_GF_BACKOFF_MIN;
            s->released_f = 0;
        }
    }

    s->engaged = next;
    return next - cur;
}

#endif
