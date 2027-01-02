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
    // Under thermal 3, healthy Adreno host-DCVS load (GPU p90 14.4 ms <= 15.0 ms, span p90 15.6 ms) must stay
    // released (stops SMO tug-of-war), while near-budget pressure (15.3 ms > 15.0 ms) must re-engage in 1 frame.
    for (int i = 0; i < 35; i++) {
        vka_gpufloor_in in = {f++, 13.8, 14.4, 15.6, 16.67, 3, 1.00f, VKA_GF_MODE_SAFE};
        CHECK(vka_gpufloor_step(&s_th, &in) == 0 && s_th.engaged == 0, "thermal 3 healthy DCVS 14.4 ms must stay released (i=%d)", i);
    }
    {
        vka_gpufloor_in in = {f++, 14.5, 15.3, 16.2, 16.67, 3, 1.00f, VKA_GF_MODE_SAFE};
        CHECK(vka_gpufloor_step(&s_th, &in) == 1 && s_th.engaged == 1, "thermal 3 must immediately re-engage above 15.0 ms to protect FPS");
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

    // 10. Real SD870 thermal-3 scenarios (SMO, Dark Souls, LEGO JW, Trails) & thermal backoff cap (1200).
    {
        // 10a. Super Mario Odyssey (5.4 ms @ 16.67 ms, thermal 3): releases in 30 frames, stays released under DCVS 14.5 ms;
        // repeated thermal-3 bounces cap backoff at VKA_GF_BACKOFF_THERMAL_MAX (1200), not 4800.
        vka_gpufloor_state smo = {0};
        vka_gpufloor_init(&smo);
        uint64_t tf = 10000;
        for (int i = 0; i < 30; i++) {
            vka_gpufloor_in in = {tf++, 5.3, 5.4, 15.6, 16.67, 3, 1.05f, VKA_GF_MODE_SAFE};
            vka_gpufloor_step(&smo, &in);
        }
        CHECK(smo.engaged == 0, "SMO 5.4 ms thermal 3 must release after 30 frames");
        for (int i = 0; i < 120; i++) {
            vka_gpufloor_in in = {tf++, 14.1, 14.5, 15.6, 16.67, 3, 1.05f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&smo, &in) == 0 && smo.engaged == 0, "SMO DCVS 14.5 ms thermal 3 must stay released");
        }
        uint64_t want_th_bo[4] = {600, 1200, 1200, 1200};
        for (int cyc = 0; cyc < 4; cyc++) {
            if (smo.engaged) {
                uint64_t lim = (smo.hold_until > tf ? smo.hold_until : tf) + 35;
                while (tf <= lim && smo.engaged) {
                    vka_gpufloor_in in = {tf++, 5.3, 5.4, 15.6, 16.67, 3, 1.05f, VKA_GF_MODE_SAFE};
                    vka_gpufloor_step(&smo, &in);
                }
            }
            CHECK(smo.engaged == 0, "thermal backoff cycle %d: expected release", cyc);
            // Advance past the 24-frame DCVS settle window (still well inside VKA_GF_SHORT_RELEASE_FRAMES = 90).
            tf += VKA_GF_DCVS_SETTLE_FRAMES;
            // Ensure released_f is within short-release window for cycle 0 too by resetting on a fresh release if needed.
            if (cyc == 0) {
                // Force a fresh release cycle so released_f is recent (< 90 frames).
                vka_gpufloor_in spike0 = {tf++, 15.1, 15.5, 16.4, 16.67, 3, 1.05f, VKA_GF_MODE_SAFE};
                CHECK(vka_gpufloor_step(&smo, &spike0) == 1 && smo.engaged == 1, "initial re-engage");
                for (int i = 0; i < 30; i++) {
                    vka_gpufloor_in in = {tf++, 5.3, 5.4, 15.6, 16.67, 3, 1.05f, VKA_GF_MODE_SAFE};
                    vka_gpufloor_step(&smo, &in);
                }
                CHECK(smo.engaged == 0, "re-released after initial re-engage");
                tf += VKA_GF_DCVS_SETTLE_FRAMES;
            }
            vka_gpufloor_in spike = {tf++, 15.1, 15.5, 16.4, 16.67, 3, 1.05f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&smo, &spike) == 1 && smo.engaged == 1, "thermal backoff cycle %d: expected bounce", cyc);
            CHECK(smo.backoff == want_th_bo[cyc], "thermal backoff cycle %d: want %llu, got %llu",
                  cyc, (unsigned long long)want_th_bo[cyc], (unsigned long long)smo.backoff);
        }

        // 10b. DARK SOULS: REMASTERED (9.6/10.0 ms @ 16.67 ms, thermal 3): releases in 30 frames and stays released under DCVS 14.2 ms.
        vka_gpufloor_state ds = {0};
        vka_gpufloor_init(&ds);
        tf = 30000;
        for (int i = 0; i < 30; i++) {
            vka_gpufloor_in in = {tf++, 9.6, 10.0, 15.3, 16.67, 3, 1.29f, VKA_GF_MODE_SAFE};
            vka_gpufloor_step(&ds, &in);
        }
        CHECK(ds.engaged == 0, "Dark Souls 10.0 ms thermal 3 must release after 30 frames");
        for (int i = 0; i < 60; i++) {
            vka_gpufloor_in in = {tf++, 13.5, 14.2, 15.5, 16.67, 3, 1.29f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&ds, &in) == 0 && ds.engaged == 0, "Dark Souls DCVS 14.2 ms thermal 3 must stay released");
        }

        // 10c. LEGO Jurassic World (13.0/13.7 ms @ 33.333 ms): stays engaged when cool (30 fps guard),
        // releases at thermal 3 (< 24.0 ms), stays released at DCVS 27.0 ms, re-engages in 1 frame at 30.5 ms (> 30.0 ms).
        vka_gpufloor_state lego = {0};
        vka_gpufloor_init(&lego);
        tf = 40000;
        for (int i = 0; i < 100; i++) {
            vka_gpufloor_in in = {tf++, 13.0, 13.7, 26.5, 33.333, 0, 0.50f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&lego, &in) == 0 && lego.engaged == 1, "LEGO JW cool 30 fps must stay engaged");
        }
        for (int i = 0; i < 30; i++) {
            vka_gpufloor_in in = {tf++, 13.0, 13.7, 26.5, 33.333, 3, 1.13f, VKA_GF_MODE_SAFE};
            vka_gpufloor_step(&lego, &in);
        }
        CHECK(lego.engaged == 0, "LEGO JW 13.7 ms thermal 3 must release after 30 frames");
        for (int i = 0; i < 40; i++) {
            vka_gpufloor_in in = {tf++, 25.0, 27.0, 31.0, 33.333, 3, 1.13f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&lego, &in) == 0 && lego.engaged == 0, "LEGO JW DCVS 27.0 ms thermal 3 must stay released");
        }
        {
            vka_gpufloor_in spike = {tf++, 29.0, 30.5, 32.8, 33.333, 3, 1.13f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&lego, &spike) == 1 && lego.engaged == 1, "LEGO JW 30.5 ms thermal 3 must re-engage in 1 frame");
        }

        // 10d. Trails in the Sky 1st Chapter (32.7/35.1 ms @ 16.67 ms, thermal 3): GPU-bound, must stay engaged.
        vka_gpufloor_state trails = {0};
        vka_gpufloor_init(&trails);
        tf = 50000;
        for (int i = 0; i < 100; i++) {
            vka_gpufloor_in in = {tf++, 32.7, 35.1, 38.0, 16.67, 3, 1.33f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&trails, &in) == 0 && trails.engaged == 1, "Trails GPU-bound 35.1 ms must stay engaged at thermal 3");
        }
    }

    // 11. Pipelined 60 fps thermal-3 release and DCVS settle window (Phase 2 P2-A).
    {
        // 11a. DARK SOULS: REMASTERED pipelined 60 fps (GPU p50/p90 10.5/11.5 ms, span p90 19.5 ms, thermal 3):
        // must release after 30 frames and stay released despite pipelined span > 1.0 * budget.
        vka_gpufloor_state ds_pipe = {0};
        vka_gpufloor_init(&ds_pipe);
        uint64_t pf = 60000;
        for (int i = 0; i < 29; i++) {
            vka_gpufloor_in in = {pf++, 10.5, 11.5, 19.5, 16.67, 3, 1.32f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&ds_pipe, &in) == 0 && ds_pipe.engaged == 1, "DS pipelined must wait 30 frames");
        }
        {
            vka_gpufloor_in in = {pf++, 10.5, 11.5, 19.5, 16.67, 3, 1.32f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&ds_pipe, &in) == -1 && ds_pipe.engaged == 0, "DS pipelined thermal 3 must release at 30 frames");
        }
        for (int i = 0; i < 60; i++) {
            vka_gpufloor_in in = {pf++, 10.5, 11.5, 19.5, 16.67, 3, 1.32f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&ds_pipe, &in) == 0 && ds_pipe.engaged == 0, "DS pipelined must stay released (i=%d)", i);
        }

        // 11b. SMO post-release DCVS ramp transient: 12 frames at 15.4 ms (0.92 * b) then settles at 14.3 ms -> no bounce.
        vka_gpufloor_state smo_settle = {0};
        vka_gpufloor_init(&smo_settle);
        pf = 70000;
        for (int i = 0; i < 30; i++) {
            vka_gpufloor_in in = {pf++, 8.5, 9.8, 15.2, 16.67, 3, 1.13f, VKA_GF_MODE_SAFE};
            vka_gpufloor_step(&smo_settle, &in);
        }
        CHECK(smo_settle.engaged == 0, "SMO settle precondition: released");
        for (int i = 0; i < 12; i++) {
            vka_gpufloor_in in = {pf++, 14.8, 15.4, 16.5, 16.67, 3, 1.13f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&smo_settle, &in) == 0 && smo_settle.engaged == 0,
                  "SMO DCVS ramp 15.4 ms during 24-frame settle must not bounce (i=%d)", i);
        }
        for (int i = 0; i < 40; i++) {
            vka_gpufloor_in in = {pf++, 13.8, 14.3, 15.6, 16.67, 3, 1.13f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&smo_settle, &in) == 0 && smo_settle.engaged == 0,
                  "SMO settled at 14.3 ms must stay released (i=%d)", i);
        }

        // 11c. True overload (16.5 ms > 0.98 * b) at frame +3 post-release must still re-engage in 1 frame.
        vka_gpufloor_state ovl = {0};
        vka_gpufloor_init(&ovl);
        pf = 80000;
        for (int i = 0; i < 30; i++) {
            vka_gpufloor_in in = {pf++, 9.0, 10.0, 15.5, 16.67, 3, 1.13f, VKA_GF_MODE_SAFE};
            vka_gpufloor_step(&ovl, &in);
        }
        CHECK(ovl.engaged == 0, "overload precondition: released");
        pf += 2; // frame delta = 3 from release frame (pf was post-incremented by 1)
        {
            vka_gpufloor_in spike = {pf++, 15.8, 16.5, 17.5, 16.67, 3, 1.13f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&ovl, &spike) == 1 && ovl.engaged == 1,
                  "16.5 ms overload at +3 frames post-release must re-engage in 1 frame");
            CHECK(ovl.backoff == 600, "overload bounce must double backoff to 600, got %llu",
                  (unsigned long long)ovl.backoff);
        }

        // 11d. GPU-bound Trails (32 ms @ 16.67 ms), Witcher 3 (31 ms @ 33.333 ms), and 30 fps wide-span guard stay engaged.
        vka_gpufloor_state trails = {0};
        vka_gpufloor_init(&trails);
        vka_gpufloor_state w3 = {0};
        vka_gpufloor_init(&w3);
        vka_gpufloor_state lego_span = {0};
        vka_gpufloor_init(&lego_span);
        pf = 90000;
        for (int i = 0; i < 100; i++) {
            vka_gpufloor_in in_tr = {pf, 30.0, 32.0, 36.0, 16.67, 3, 1.22f, VKA_GF_MODE_SAFE};
            vka_gpufloor_in in_w3 = {pf, 28.0, 31.0, 33.2, 33.333, 3, 1.15f, VKA_GF_MODE_SAFE};
            vka_gpufloor_in in_ls = {pf, 13.0, 13.7, 32.5, 33.333, 3, 1.18f, VKA_GF_MODE_SAFE};
            pf++;
            CHECK(vka_gpufloor_step(&trails, &in_tr) == 0 && trails.engaged == 1, "Trails 32 ms must stay engaged");
            CHECK(vka_gpufloor_step(&w3, &in_w3) == 0 && w3.engaged == 1, "Witcher 3 31 ms @ 30 fps must stay engaged");
            CHECK(vka_gpufloor_step(&lego_span, &in_ls) == 0 && lego_span.engaged == 1,
                  "30 fps thermal 3 with span 32.5 ms (>= 0.95 * budget) must keep tighter release_span_frac");
        }
    }

    // 12. Echoes of Wisdom thermal-3 light 60 fps early break out of long hold_until backoff.
    // While thermal >= 3 at 60 fps, GPU 9.3 ms (< 62% of 16.67 ms = 10.33 ms) and span 15.8 ms (< 1.10 * b)
    // must break out of a 1200-frame hold_until after VKA_GF_LIGHT_THERMAL_FRAMES (120) consecutive frames,
    // without affecting slightly heavier 60 fps (LA 10.6 ms) or 30 fps games.
    {
        vka_gpufloor_state eow = {0};
        vka_gpufloor_init(&eow);
        uint64_t ef = 100000;
        eow.engaged = 1;
        eow.backoff = VKA_GF_BACKOFF_THERMAL_MAX;
        eow.hold_until = ef + VKA_GF_BACKOFF_THERMAL_MAX;
        for (int i = 0; i < VKA_GF_LIGHT_THERMAL_FRAMES - 1; i++) {
            vka_gpufloor_in in = {ef++, 9.2, 9.3, 15.8, 16.67, 3, 1.18f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&eow, &in) == 0 && eow.engaged == 1,
                  "EoW light thermal-3 hold break must wait 120 frames (i=%d)", i);
        }
        {
            vka_gpufloor_in in = {ef++, 9.2, 9.3, 15.8, 16.67, 3, 1.18f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&eow, &in) == -1 && eow.engaged == 0,
                  "EoW light thermal-3 (9.3 ms) must break out of 1200-frame hold_until at frame 120");
        }
        // Heavier 60 fps (LA 10.6 ms >= 10.33 ms) must NOT break hold_until early.
        vka_gpufloor_state la = {0};
        vka_gpufloor_init(&la);
        ef = 110000;
        la.engaged = 1;
        la.hold_until = ef + VKA_GF_BACKOFF_THERMAL_MAX;
        for (int i = 0; i < 200; i++) {
            vka_gpufloor_in in = {ef++, 10.5, 10.6, 16.2, 16.67, 3, 1.14f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&la, &in) == 0 && la.engaged == 1,
                  "LA 10.6 ms must respect hold_until (i=%d)", i);
        }
        // 30 fps light load under hold_until must NOT break hold_until early.
        vka_gpufloor_state g30 = {0};
        vka_gpufloor_init(&g30);
        ef = 120000;
        g30.engaged = 1;
        g30.hold_until = ef + VKA_GF_BACKOFF_THERMAL_MAX;
        for (int i = 0; i < 200; i++) {
            vka_gpufloor_in in = {ef++, 13.0, 14.0, 22.0, 33.333, 3, 1.18f, VKA_GF_MODE_SAFE};
            CHECK(vka_gpufloor_step(&g30, &in) == 0 && g30.engaged == 1,
                  "30 fps must respect hold_until (i=%d)", i);
        }
    }

    printf("t_android_gpufloor: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
