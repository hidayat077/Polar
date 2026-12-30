// Adaptive hysteresis and thermal-aware backoff controller for KGSL host-DCVS mode 2
// (dm/gfx/vk_android/vka_gpufloor.h): cold-start safety, SD870 Android 14 thermal headroom (<= 1.00),
// 60 fps light-load & thermal>=3 release (Super Mario Odyssey), 30 fps protection (Hogwarts / DKB),
// immediate 1-frame GPU-bound re-engage, exponential backoff (300..4800), and live mode=0 fallback.
#include <stdio.h>
#include "../../gfx/vk_android/vka_gpufloor.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    // 1. Cold-start safety: starts engaged so GPU clocks never drop before rolling window fills.
    vka_gpufloor_state s = {0};
    vka_gpufloor_init(&s);
    CHECK(s.engaged == 1 && s.backoff == VKA_GF_BACKOFF_MIN, "cold start must be engaged with backoff 300");

    // 2. Thermal level classification: Android 14 RMX3371 caps headroom at 1.00 at thermal 3 (SEVERE).
    CHECK(vka_gpufloor_thermal_level(0, 0.20f) == 0, "thermal 0 -> level 0");
    CHECK(vka_gpufloor_thermal_level(2, 0.90f) == 0, "thermal 2 -> level 0");
    CHECK(vka_gpufloor_thermal_level(3, 0.97f) == 1, "thermal 3, hr 0.97 (SD870 Odyssey) -> level 1");
    CHECK(vka_gpufloor_thermal_level(3, 1.00f) == 1, "thermal 3, hr 1.00 (SD870 cap) -> level 1");
    CHECK(vka_gpufloor_thermal_level(3, -1.0f) == 1, "thermal 3, unknown hr -> level 1");
    CHECK(vka_gpufloor_thermal_level(3, 0.50f) == 0, "thermal 3, cool hr 0.50 -> level 0");
    CHECK(vka_gpufloor_thermal_level(4, 0.50f) == 2, "thermal 4 (critical) -> level 2");

    // 3. Super Mario Odyssey 60 fps cool scenario (budget 16.67 ms, GPU p50/p90 9.9/10.6 ms, span p90 14.9 ms):
    // must hold for 59 frames and release on frame 60.
    uint64_t f = 100;
    for (int i = 0; i < 59; i++) {
        vka_gpufloor_in in = {f++, 9.9, 10.6, 14.9, 16.67, 0, 0.40f, VKA_GF_MODE_SAFE};
        CHECK(vka_gpufloor_step(&s, &in) == 0 && s.engaged == 1, "Odyssey cool must not release before 60 frames (i=%d)", i);
    }
    {
        vka_gpufloor_in in = {f++, 9.9, 10.6, 14.9, 16.67, 0, 0.40f, VKA_GF_MODE_SAFE};
        CHECK(vka_gpufloor_step(&s, &in) == -1 && s.engaged == 0, "Odyssey cool must release at frame 60");
    }

    // 4. CPU-bound span spike (frame 2036 in Odyssey log: GPU p50/p90 9.2/9.4 ms, span p90 18.5 ms):
    // gpu_p50 / span_p90 = 0.497 < 0.55 -> must NOT falsely re-engage!
    for (int i = 0; i < 10; i++) {
        vka_gpufloor_in in = {f++, 9.2, 9.4, 18.5, 16.67, 0, 0.88f, VKA_GF_MODE_SAFE};
        CHECK(vka_gpufloor_step(&s, &in) == 0 && s.engaged == 0, "CPU-bound span spike must stay released");
    }

    // 5. GPU-bound pressure spike (GPU p90 13.5 ms > 16.67 * 0.78 = 13.0 ms): must re-engage in 1 frame!
    // Because this happens within 90 frames of release, exponential backoff must double (300 -> 600).
    {
        vka_gpufloor_in in = {f++, 12.2, 13.5, 15.8, 16.67, 0, 0.88f, VKA_GF_MODE_SAFE};
        CHECK(vka_gpufloor_step(&s, &in) == 1 && s.engaged == 1, "GPU spike must re-engage immediately");
        CHECK(s.backoff == 600 && s.hold_until == (f - 1) + 300,
              "short-release bounce must arm hold_until and double backoff: backoff=%llu", (unsigned long long)s.backoff);
    }

    // 6. Thermal >= 3 backoff on 60 fps (GPU p90 11.5 ms < 12.0 ms = 16.67 * 0.72, headroom 1.00):
    // respects hold_until first, then releases once hold_until passes.
    vka_gpufloor_state s_th = {0};
    vka_gpufloor_init(&s_th);
    f = 1000;
    for (int i = 0; i < 29; i++) {
        vka_gpufloor_in in = {f++, 10.5, 11.5, 14.8, 16.67, 3, 1.00f, VKA_GF_MODE_SAFE};
        CHECK(vka_gpufloor_step(&s_th, &in) == 0 && s_th.engaged == 1, "thermal 3 must wait 30 frames before release");
    }
    {
        vka_gpufloor_in in = {f++, 10.5, 11.5, 14.8, 16.67, 3, 1.00f, VKA_GF_MODE_SAFE};
        CHECK(vka_gpufloor_step(&s_th, &in) == -1 && s_th.engaged == 0, "thermal 3 (hr 1.00, gpu p90 11.5 ms < 12.0 ms) must release at 30 frames");
    }
    // Under thermal 3, if DCVS raises GPU p90 to 14.5 ms (> 16.67 * 0.84 = 14.0 ms), must immediately re-engage.
    {
        vka_gpufloor_in in = {f++, 13.0, 14.5, 16.2, 16.67, 3, 1.00f, VKA_GF_MODE_SAFE};
        CHECK(vka_gpufloor_step(&s_th, &in) == 1 && s_th.engaged == 1, "thermal 3 must still re-engage above 14.0 ms to protect FPS");
    }

    // 7. 30 fps protection (ff01cea4 regression guard):
    // Cool 30 fps game with GPU p50/p90 = 16.0/19.0 ms (budget 33.33 ms): SAFE mode MUST stay engaged!
    vka_gpufloor_state s30 = {0};
    vka_gpufloor_init(&s30);
    f = 2000;
    for (int i = 0; i < 200; i++) {
        vka_gpufloor_in in = {f++, 16.0, 19.0, 26.0, 33.333, 0, 0.50f, VKA_GF_MODE_SAFE};
        CHECK(vka_gpufloor_step(&s30, &in) == 0 && s30.engaged == 1, "cool 30 fps game at 19 ms must stay engaged in SAFE mode");
    }
    // Hogwarts Legacy GPU-bound 30 fps even at thermal 3 (GPU p50/p90 = 30.6/31.3 ms): MUST stay engaged!
    for (int i = 0; i < 100; i++) {
        vka_gpufloor_in in = {f++, 30.6, 31.3, 33.0, 33.333, 3, 1.00f, VKA_GF_MODE_SAFE};
        CHECK(vka_gpufloor_step(&s30, &in) == 0 && s30.engaged == 1, "GPU-bound 30 fps (Hogwarts 31.3 ms) must stay engaged even at thermal 3");
    }
    // Trivial 30 fps menu (GPU p90 = 10.0 ms < 33.33 * 0.38 = 12.67 ms): SAFE mode may release after 60 frames.
    int rel_menu = 0;
    for (int i = 0; i < 65; i++) {
        vka_gpufloor_in in = {f++, 8.0, 10.0, 15.0, 33.333, 0, 0.30f, VKA_GF_MODE_SAFE};
        if (vka_gpufloor_step(&s30, &in) == -1) { rel_menu = 1; break; }
    }
    CHECK(rel_menu && s30.engaged == 0, "trivial 30 fps menu (< 12.67 ms) should release");

    // 8. True exponential backoff progression (300 -> 600 -> 1200 -> 2400 -> 4800 -> 4800) and stable reset.
    vka_gpufloor_state sb = {0};
    vka_gpufloor_init(&sb);
    f = 5000;
    uint64_t expected_bo[5] = {600, 1200, 2400, 4800, 4800};
    for (int cycle = 0; cycle < 5; cycle++) {
        // Wait out any hold_until plus 60 release frames.
        uint64_t target_rel = (sb.hold_until > f ? sb.hold_until : f) + 65;
        while (f <= target_rel && sb.engaged) {
            vka_gpufloor_in in = {f++, 8.0, 9.0, 12.0, 16.67, 0, 0.30f, VKA_GF_MODE_SAFE};
            vka_gpufloor_step(&sb, &in);
        }
        CHECK(sb.engaged == 0, "cycle %d: expected release", cycle);
        // Bounce 10 frames later (< 90 frames).
        f += 10;
        vka_gpufloor_in spike = {f++, 13.5, 14.2, 16.5, 16.67, 0, 0.30f, VKA_GF_MODE_SAFE};
        CHECK(vka_gpufloor_step(&sb, &spike) == 1 && sb.engaged == 1, "cycle %d: expected bounce re-engage", cycle);
        CHECK(sb.backoff == expected_bo[cycle], "cycle %d: want backoff %llu, got %llu",
              cycle, (unsigned long long)expected_bo[cycle], (unsigned long long)sb.backoff);
    }
    // After a stable release lasting > 600 frames, backoff must reset to 300.
    f = sb.hold_until + 1;
    for (int i = 0; i < 65 && sb.engaged; i++) {
        vka_gpufloor_in in = {f++, 8.0, 9.0, 12.0, 16.67, 0, 0.30f, VKA_GF_MODE_SAFE};
        vka_gpufloor_step(&sb, &in);
    }
    CHECK(sb.engaged == 0, "expected release before stability check");
    f += VKA_GF_STABLE_RELEASE_FRAMES + 5;
    {
        vka_gpufloor_in in = {f++, 8.0, 9.0, 12.0, 16.67, 0, 0.30f, VKA_GF_MODE_SAFE};
        vka_gpufloor_step(&sb, &in);
        CHECK(sb.backoff == VKA_GF_BACKOFF_MIN, "stable release > 600 frames must reset backoff to 300, got %llu",
              (unsigned long long)sb.backoff);
    }

    // 9. Live mode toggle to VKA_GF_MODE_OFF immediately re-engages.
    CHECK(sb.engaged == 0, "precondition: released");
    {
        vka_gpufloor_in off = {f++, 8.0, 9.0, 12.0, 16.67, 0, 0.30f, VKA_GF_MODE_OFF};
        CHECK(vka_gpufloor_step(&sb, &off) == 1 && sb.engaged == 1, "live MODE_OFF must immediately re-engage");
    }

    printf("t_android_gpufloor: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
