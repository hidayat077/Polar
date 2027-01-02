// Unit tests for Batch C-3C pure helpers:
// 1. vka_vb_batch.h: vertex-buffer non-contiguous gap-bridging (vka_draw.c vb_set)
// 2. vka_tbdr_ckpt.h: TBDR pass-scan early-stop & post-pass limits + suffix propagation (vka_exec.c tbdr_pass_scan)
#include <stdio.h>
#include <string.h>
#include "../../gfx/vk_android/vka_vb_batch.h"
#include "../../gfx/vk_android/vka_tbdr_ckpt.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

typedef struct { uint64_t b, o, sz; } sim_vb;

static int sim_bind_run(int vb_valid, sim_vb bound[33], uint64_t *bound_mask,
                        const sim_vb want[33], const uint8_t active[33],
                        sim_vb hw[33]) {
    uint32_t n0 = 0, nn = 0;
    sim_vb r[33];
    int calls = 0;
    for (uint32_t slot = 0; slot < 33; slot++) {
        if (!active[slot]) continue;
        sim_vb v = want[slot];
        if (vb_valid && bound[slot].b == v.b && bound[slot].o == v.o && bound[slot].sz == v.sz) continue;
        bound[slot] = v;
        if (v.b) *bound_mask |= 1ull << slot;
        else *bound_mask &= ~(1ull << slot);
        if (nn && n0 + nn != slot) {
            uint32_t end = n0 + nn;
            if (vka_vb_can_bridge(vb_valid, end, slot, 33, *bound_mask)) {
                for (uint32_t g = end; g < slot; g++) r[nn++] = bound[g];
            } else {
                for (uint32_t i = 0; i < nn; i++) hw[n0 + i] = r[i];
                calls++;
                nn = 0;
            }
        }
        if (!nn) n0 = slot;
        r[nn++] = v;
    }
    if (nn) {
        for (uint32_t i = 0; i < nn; i++) hw[n0 + i] = r[i];
        calls++;
    }
    return calls;
}

static void test_vb_bridge(void) {
    // Basic predicate checks
    uint64_t mask = (1ull << 0) | (1ull << 1) | (1ull << 2) | (1ull << 3);
    CHECK(vka_vb_can_bridge(1, 1, 2, 33, mask) == 1, "gap=1 with bound bit set must bridge");
    CHECK(vka_vb_can_bridge(1, 1, 3, 33, mask) == 1, "gap=2 with both bound bits set must bridge");
    CHECK(vka_vb_can_bridge(1, 1, 4, 33, mask) == 0, "gap=3 (> VKA_VB_BRIDGE_MAX) must split");
    CHECK(vka_vb_can_bridge(0, 1, 2, 33, mask) == 0, "!vb_valid must never bridge");
    CHECK(vka_vb_can_bridge(1, 1, 2, 33, mask & ~(1ull << 1)) == 0, "null intermediate buffer must split");
    CHECK(vka_vb_can_bridge(1, 1, 3, 33, mask & ~(1ull << 2)) == 0, "partial null gap must split");
    CHECK(vka_vb_can_bridge(1, 2, 2, 33, mask) == 0, "zero gap must return 0");
    CHECK(vka_vb_can_bridge(1, 3, 2, 33, mask) == 0, "out-of-order slot must return 0");
    CHECK(vka_vb_can_bridge(1, 31, 33, 33, ~0ull) == 0, "slot >= max_slots must return 0");

    // End-to-end simulation: draw 1 binds slots 0..3; draw 2 changes slots 0 & 2 (gap=1 bridged -> 1 call)
    sim_vb bound[33] = {0}, hw[33] = {0}, want[33] = {0};
    uint8_t active[33] = {0};
    uint64_t bmask = 0;
    for (int i = 0; i < 4; i++) { active[i] = 1; want[i] = (sim_vb){100 + (uint64_t)i, (uint64_t)(i * 64), 4096}; }
    int c1 = sim_bind_run(0, bound, &bmask, want, active, hw);
    CHECK(c1 == 1, "initial contiguous 0..3: want 1 call, got %d", c1);

    // Change slots 0 and 2 (slot 1 unchanged & non-null) -> bridged into 1 call, slot 1 preserved verbatim
    want[0].o = 128; want[2].o = 512;
    int c2 = sim_bind_run(1, bound, &bmask, want, active, hw);
    CHECK(c2 == 1, "gap=1 bridged: want 1 call, got %d", c2);
    for (int i = 0; i < 4; i++)
        CHECK(hw[i].b == want[i].b && hw[i].o == want[i].o && hw[i].sz == want[i].sz, "slot %d mismatch after gap=1 bridge", i);

    // Change slots 0 and 3 (slots 1, 2 unchanged & non-null, gap=2) -> bridged into 1 call
    want[0].o = 256; want[3].o = 1024;
    int c3 = sim_bind_run(1, bound, &bmask, want, active, hw);
    CHECK(c3 == 1, "gap=2 bridged: want 1 call, got %d", c3);
    for (int i = 0; i < 4; i++)
        CHECK(hw[i].b == want[i].b && hw[i].o == want[i].o && hw[i].sz == want[i].sz, "slot %d mismatch after gap=2 bridge", i);

    // Change slots 0 and 16 (gap > 2 and uninitialized slots in between) -> must split into 2 calls
    active[16] = 1; want[0].o = 320; want[16] = (sim_vb){200, 0, 65536};
    int c4 = sim_bind_run(1, bound, &bmask, want, active, hw);
    CHECK(c4 == 2, "wide gap 0..16 must split: want 2 calls, got %d", c4);
    CHECK(hw[16].b == 200 && hw[5].b == 0, "wide split must not touch unbound slot 5");
}

static void test_tbdr_policy(void) {
    // Depth/stencil aspect derivation from vka_fmt.kind (C-4A)
    int hd = -1, hs = -1;
    vka_tbdr_ds_aspects(0, 1, 5, &hd, &hs);
    CHECK(hd == 0 && hs == 0, "no depth RT: want 0/0, got %d/%d", hd, hs);
    vka_tbdr_ds_aspects(1, 1, 3, &hd, &hs);   // D32F / D16 depth-only
    CHECK(hd == 1 && hs == 0, "depth-only (kind 3): want 1/0, got %d/%d", hd, hs);
    vka_tbdr_ds_aspects(1, 1, 4, &hd, &hs);   // S8 stencil-only
    CHECK(hd == 0 && hs == 1, "stencil-only (kind 4): want 0/1, got %d/%d", hd, hs);
    vka_tbdr_ds_aspects(1, 1, 5, &hd, &hs);   // D24S8 / D32S8
    CHECK(hd == 1 && hs == 1, "depth+stencil (kind 5): want 1/1, got %d/%d", hd, hs);
    vka_tbdr_ds_aspects(1, 0, 0, &hd, &hs);   // unknown format -> conservative fallback
    CHECK(hd == 1 && hs == 1, "unknown depth fmt fallback: want 1/1, got %d/%d", hd, hs);

    // all_written on depth-only vs depth+stencil vs colour-only
    CHECK(vka_tbdr_all_written(1, 0, 1, 0, 0x3, 0x3) == 1, "depth-only with d_wrote=1, s_wrote=0 must be all_wr=1");
    CHECK(vka_tbdr_all_written(1, 0, 0, 0, 0x3, 0x3) == 0, "depth-only with d_wrote=0 must be all_wr=0");
    CHECK(vka_tbdr_all_written(1, 1, 1, 0, 0x3, 0x3) == 0, "depth+stencil with s_wrote=0 must stay all_wr=0");
    CHECK(vka_tbdr_all_written(1, 1, 1, 1, 0x3, 0x3) == 1, "depth+stencil with d+s+color written must be all_wr=1");
    CHECK(vka_tbdr_all_written(0, 1, 0, 1, 0x0, 0x0) == 1, "stencil-only with s_wrote=1 must be all_wr=1");
    CHECK(vka_tbdr_all_written(0, 0, 0, 0, 0x1, 0x3) == 0, "missing colour target write must be all_wr=0");

    // In-pass early stop: NEVER stop when !all_wr (preserves ds_store_none / color_store_none / load_dont_care)
    CHECK(vka_tbdr_inpass_stop(0, 0, 1, 0) == 0, "!all_wr must not stop");
    CHECK(vka_tbdr_inpass_stop(0, 1, 1, 4000) == 0, "!all_wr with no_dc must not stop");
    CHECK(vka_tbdr_inpass_stop(0, 0, 0, 4000) == 0, "!all_wr with !dc_possible must not stop");

    // In-pass early stop when all_wr == 1:
    CHECK(vka_tbdr_inpass_stop(1, 1, 1, 1) == 1, "all_wr + no_dc stops immediately");
    CHECK(vka_tbdr_inpass_stop(1, 0, 0, 1) == 1, "all_wr + !dc_possible stops immediately");
    CHECK(vka_tbdr_inpass_stop(1, 0, 1, VKA_TBDR_ALLWR_OPS - 1) == 0, "all_wr short/medium pass keeps scanning for store_dc");
    CHECK(vka_tbdr_inpass_stop(1, 0, 1, VKA_TBDR_ALLWR_OPS) == 1, "all_wr long pass stops at VKA_TBDR_ALLWR_OPS");

    // Post-pass op limit:
    CHECK(vka_tbdr_post_limit(0, 0, 1, 1) == VKA_TBDR_POST_RT_OPS, "!all_wr + ended_by_rt keeps full 128-op window");
    CHECK(vka_tbdr_post_limit(0, 1, 1, 1) == VKA_TBDR_POST_RT_OPS, "!all_wr + no_dc + ended_by_rt still keeps 128-op window for store_none");
    CHECK(vka_tbdr_post_limit(0, 1, 1, 0) == VKA_TBDR_POST_RT_OPS, "!all_wr + !dc_possible + ended_by_rt keeps 128-op window");
    CHECK(vka_tbdr_post_limit(0, 1, 0, 1) == 0, "no_dc + !ended_by_rt stops immediately");
    CHECK(vka_tbdr_post_limit(0, 0, 0, 0) == 0, "!dc_possible + !ended_by_rt stops immediately");
    CHECK(vka_tbdr_post_limit(0, 0, 0, 1) == VKA_TBDR_POST_OPS, "!all_wr + !ended_by_rt + want_dc uses short 32-op window");
    CHECK(vka_tbdr_post_limit(1, 0, 1, 1) == VKA_TBDR_POST_OPS, "all_wr + ended_by_rt + want_dc uses short 32-op window");
    CHECK(vka_tbdr_post_limit(1, 1, 1, 1) == 0, "all_wr + no_dc + ended_by_rt stops immediately");
    CHECK(vka_tbdr_post_limit(1, 0, 1, 0) == 0, "all_wr + !dc_possible + ended_by_rt stops immediately");

    // Suffix propagation sanity check
    vka_tbdr_seg seg[3] = {
        {.d_wrote = 1, .d_read = 1, .c_wrote = 0x1},
        {.d_read = 1, .c_wrote = 0x2},
        {.s_wrote = 1, .no_dc = 1},
    };
    vka_tbdr_suffix_propagate(seg, 3, 0, 0, 0x4, 0);
    CHECK(seg[2].d_wrote == 0 && seg[2].s_wrote == 1 && seg[2].c_wrote == 0x4 && seg[2].no_dc == 1, "seg[2] propagation");
    CHECK(seg[1].d_wrote == 0 && seg[1].s_wrote == 1 && seg[1].d_read == 1 && seg[1].c_wrote == 0x6 && seg[1].no_dc == 1, "seg[1] propagation");
    CHECK(seg[0].d_wrote == 1 && seg[0].s_wrote == 1 && seg[0].d_read == 1 && seg[0].c_wrote == 0x7 && seg[0].no_dc == 1, "seg[0] propagation");
}

int main(void) {
    test_vb_bridge();
    test_tbdr_policy();
    printf("t_android_vb_tbdr: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
