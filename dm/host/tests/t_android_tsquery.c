// Host unit test for vka_rcm.h (render-condition report table) and vka_gwo_all_may_overlap (vka_gw_opt.h).
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#include "../gfx/vk_android/vka_rcm.h"
#include "../gfx/vk_android/vka_gw_opt.h"

static void test_rcm_collisions(void) {
    vka_rcm_tab m = {0};
    const uint64_t stride = 0x10000ull;   // 64 KiB stride: 100% collision under old (a >> 4) & 4095!
    const uint64_t base = 0x5020000000ull;
    const uint32_t N = 2000;
    for (uint32_t i = 0; i < N; i++) {
        uint64_t a = base + (uint64_t)i * stride;
        assert(vka_rcm_upsert(&m, a, 10, VKA_RCK_OQ, i, i + 1, 1, 0, 64, 0));
    }
    assert(m.n == N);
    assert(m.cap == VKA_RCM_INIT_CAP);
    // Reset probe stats and verify every lookup is O(1) even with 64 KiB stride.
    m.probes = 0; m.ops = 0; m.max_probe = 0;
    for (uint32_t i = 0; i < N; i++) {
        vka_rc_ent *e = vka_rcm_find(&m, base + (uint64_t)i * stride);
        assert(e != NULL);
        assert(vka_rc_kind(e) == VKA_RCK_OQ);
        assert(vka_rc_fresh(e) == 1 && vka_rc_lost(e) == 0);
        assert(e->oq_q0 == i && vka_rc_q1(e) == i + 1);
    }
    double avg = (double)m.probes / (double)m.ops;
    assert(avg < 3.0);
    assert(m.max_probe < 32);

    // 1 MiB stride update + miss checks.
    for (uint32_t i = 0; i < 100; i++) {
        uint64_t a = base + (uint64_t)i * 0x100000ull;
        assert(vka_rcm_upsert(&m, a, 12, VKA_RCK_TS, 0, 0, 0, 0, 64, 0));
        vka_rc_ent *e = vka_rcm_find(&m, a);
        assert(e && vka_rc_kind(e) == VKA_RCK_TS && e->sub == 12);
        assert(vka_rcm_find(&m, a + 0x10) == NULL);
    }
    vka_rcm_free(&m);
    assert(m.t == NULL && m.cap == 0 && m.n == 0);
}

static void test_rcm_prune_and_const(void) {
    vka_rcm_tab m = {0};
    const uint64_t base = 0x6000000000ull;
    // Grow table to 8192 by inserting 2500 fresh addresses at sub 1..10.
    for (uint32_t i = 0; i < 2500; i++) {
        uint32_t kind = (i < 50) ? VKA_RCK_CONST : VKA_RCK_OQ;
        assert(vka_rcm_upsert(&m, base + i * 32ull, 1 + (i % 10), kind, i, i + 1, 1, 0, 64, 1));
    }
    assert(m.cap == 8192);
    // Now add 3000 new addresses at sub 200 (all old entries have sub <= 10, so cur_sub > sub + 64).
    // With keep_const = 1, the 50 RCK_CONST entries must stay while the 2450 old RCK_OQ entries are pruned!
    for (uint32_t i = 0; i < 3000; i++) {
        assert(vka_rcm_upsert(&m, base + 0x1000000ull + i * 32ull, 200, VKA_RCK_TS, 0, 0, 0, 0, 64, 1));
    }
    assert(m.cap == 8192);   // stayed bounded via pruning instead of doubling!
    assert(m.pruned >= 2450);
    for (uint32_t i = 0; i < 50; i++) {
        vka_rc_ent *e = vka_rcm_find(&m, base + i * 32ull);
        assert(e != NULL && vka_rc_kind(e) == VKA_RCK_CONST);
    }
    for (uint32_t i = 50; i < 2500; i++) {
        assert(vka_rcm_find(&m, base + i * 32ull) == NULL);
    }
    // With keep_const = 0 at sub 500, RCK_CONST entries are pruned too.
    for (uint32_t i = 0; i < 2000; i++) {
        assert(vka_rcm_upsert(&m, base + 0x2000000ull + i * 32ull, 500, VKA_RCK_TS, 0, 0, 0, 0, 64, 0));
    }
    assert(m.cap == 8192);
    for (uint32_t i = 0; i < 50; i++) {
        assert(vka_rcm_find(&m, base + i * 32ull) == NULL);
    }
    vka_rcm_free(&m);
    // Verify same-capacity pruning also fires at initial capacity (4096) without doubling.
    vka_rcm_tab m4 = {0};
    for (uint32_t i = 0; i < 1800; i++)
        assert(vka_rcm_upsert(&m4, base + i * 32ull, 1, VKA_RCK_OQ, i, i + 1, 1, 0, 64, 1));
    assert(m4.cap == VKA_RCM_INIT_CAP && m4.n == 1800);
    for (uint32_t i = 0; i < 1000; i++)
        assert(vka_rcm_upsert(&m4, base + 0x3000000ull + i * 32ull, 200, VKA_RCK_TS, 0, 0, 0, 0, 64, 1));
    assert(m4.cap == VKA_RCM_INIT_CAP);
    assert(m4.pruned >= 1800);
    assert(m4.n == 1000);
    vka_rcm_free(&m4);
}

static void test_rcm_value_and_bounds(void) {
    vka_rcm_tab m = {0};
    // RCK_CONST stores payload value in oq_q0 with q1 = 0 (must not underflow delta).
    assert(vka_rcm_upsert(&m, 0x1000, 1, VKA_RCK_CONST, 0xdeadbeefull, 0, 0, 0, 64, 1));
    vka_rc_ent *e = vka_rcm_find(&m, 0x1000);
    assert(e && vka_rc_kind(e) == VKA_RCK_CONST && e->oq_q0 == 0xdeadbeefull && e->oq_delta == 0);
    // RCK_VAL (OP_REPORT_VALUE) stays distinct from RCK_CONST and is not pinned by keep_const.
    assert(vka_rcm_upsert(&m, 0x2000, 1, VKA_RCK_VAL, 0, 0, 0, 0, 64, 1));
    vka_rc_ent *ev = vka_rcm_find(&m, 0x2000);
    assert(ev && vka_rc_kind(ev) == VKA_RCK_VAL && ev->oq_q0 == 0 && ev->oq_delta == 0);
    assert(vka_rcm_keep_entry(ev, 200, 64, 1) == 0);
    assert(vka_rcm_keep_entry(e, 200, 64, 1) == 1);
    // Zero address is ignored cleanly.
    assert(vka_rcm_upsert(&m, 0, 1, VKA_RCK_TS, 0, 0, 0, 0, 64, 0));
    assert(vka_rcm_find(&m, 0) == NULL);
    assert(m.n == 2);
    vka_rcm_free(&m);
}

static void test_rc_oq_range(void) {
    uint64_t q0 = 0, q1 = 0;
    int zside = 99;
    vka_rc_ent oq1 = {0x1000, 10, 100, 1, VKA_RCK_OQ | VKA_RCM_META_FRESH};
    vka_rc_ent oq3 = {0x1000, 10, 200, 3, VKA_RCK_OQ | VKA_RCM_META_FRESH};
    vka_rc_ent oq_next = {0x1010, 10, 203, 2, VKA_RCK_OQ};
    vka_rc_ent oq_gap = {0x1010, 10, 204, 2, VKA_RCK_OQ};
    vka_rc_ent oq_lost = {0x1000, 10, 300, 1, VKA_RCK_OQ | VKA_RCM_META_FRESH | VKA_RCM_META_LOST};
    vka_rc_ent val0 = {0x1010, 10, 0, 0, VKA_RCK_VAL};
    vka_rc_ent val5 = {0x1010, 10, 5, 0, VKA_RCK_VAL};
    vka_rc_ent cnst0 = {0x1010, 10, 0, 0, VKA_RCK_CONST};
    vka_rc_ent ts = {0x1010, 10, 0, 0, VKA_RCK_TS};

    // Single-query fresh OQ paired with NULL asks caller to verify side 1 == 0.
    assert(vka_rc_oq_range(&oq1, NULL, &q0, &q1, &zside) == 1);
    assert(q0 == 100 && q1 == 101 && zside == 1);
    // Symmetric single-query on side 1 asks caller to verify side 0 == 0.
    assert(vka_rc_oq_range(NULL, &oq1, &q0, &q1, &zside) == 1);
    assert(q0 == 100 && q1 == 101 && zside == 0);
    // Multi-query fresh OQ (delta = 3) paired with RCK_VAL(0) needs no empty-slot read.
    assert(vka_rc_oq_range(&oq3, &val0, &q0, &q1, &zside) == 1);
    assert(q0 == 200 && q1 == 203 && zside == -1);
    assert(vka_rc_oq_range(&val0, &oq3, &q0, &q1, &zside) == 1);
    assert(q0 == 200 && q1 == 203 && zside == -1);
    // Consecutive multi-query delta (e0 ends at 203, e1 is [203, 205), not fresh).
    assert(vka_rc_oq_range(&oq3, &oq_next, &q0, &q1, &zside) == 1);
    assert(q0 == 203 && q1 == 205 && zside == -1);
    // Non-consecutive, lost, RCK_VAL(5), RCK_CONST(0), and RCK_TS must all be rejected.
    assert(vka_rc_oq_range(&oq3, &oq_gap, &q0, &q1, &zside) == 0);
    assert(vka_rc_oq_range(&oq_lost, NULL, &q0, &q1, &zside) == 0);
    assert(vka_rc_oq_range(&oq3, &val5, &q0, &q1, &zside) == 0);
    assert(vka_rc_oq_range(&val5, &oq3, &q0, &q1, &zside) == 0);
    assert(vka_rc_oq_range(&oq3, &cnst0, &q0, &q1, &zside) == 0);
    assert(vka_rc_oq_range(&cnst0, &oq3, &q0, &q1, &zside) == 0);
    assert(vka_rc_oq_range(&oq3, &ts, &q0, &q1, &zside) == 0);
}

static void test_gw_all_may_overlap(void) {
    uint64_t rlo[VKA_GWO_ALL_MAX], rhi[VKA_GWO_ALL_MAX];
    // Empty set -> 0.
    assert(vka_gwo_all_may_overlap(0, 0, 0, rlo, rhi, VKA_GWO_ALL_MAX, 0x1000, 24) == 0);
    // Two disjoint ranges [0x1000, 0x1100) and [0x5000, 0x5100), box [0x1000, 0x5100).
    rlo[0] = 0x1000; rhi[0] = 0x1100;
    rlo[1] = 0x5000; rhi[1] = 0x5100;
    assert(vka_gwo_all_may_overlap(2, 0x1000, 0x5100, rlo, rhi, VKA_GWO_ALL_MAX, 0x2000, 24) == 0);   // inside gap!
    assert(vka_gwo_all_may_overlap(2, 0x1000, 0x5100, rlo, rhi, VKA_GWO_ALL_MAX, 0x1100, 24) == 0);   // adjacent exclusive end
    assert(vka_gwo_all_may_overlap(2, 0x1000, 0x5100, rlo, rhi, VKA_GWO_ALL_MAX, 0x0fe8, 24) == 0);   // just before
    assert(vka_gwo_all_may_overlap(2, 0x1000, 0x5100, rlo, rhi, VKA_GWO_ALL_MAX, 0x0ff0, 24) == 1);   // overlaps start
    assert(vka_gwo_all_may_overlap(2, 0x1000, 0x5100, rlo, rhi, VKA_GWO_ALL_MAX, 0x50f0, 24) == 1);   // overlaps end
    assert(vka_gwo_all_may_overlap(2, 0x1000, 0x5100, rlo, rhi, VKA_GWO_ALL_MAX, UINT64_MAX - 8, 24) == 1);   // wraparound
    assert(vka_gwo_all_may_overlap(2, 0x1000, 0x5100, rlo, rhi, VKA_GWO_ALL_MAX, 0x2000, 0) == 0);    // zero length
    // Overflowed table: outside box -> 0, inside box (even gap) -> 1 (conservative fallback).
    assert(vka_gwo_all_may_overlap(VKA_GWO_ALL_MAX + 1, 0x1000, 0x5100, rlo, rhi, VKA_GWO_ALL_MAX, 0x2000, 24) == 1);
    assert(vka_gwo_all_may_overlap(VKA_GWO_ALL_MAX + 1, 0x1000, 0x5100, rlo, rhi, VKA_GWO_ALL_MAX, 0x6000, 24) == 0);
}

int main(void) {
    test_rcm_collisions();
    test_rcm_prune_and_const();
    test_rcm_value_and_bounds();
    test_rc_oq_range();
    test_gw_all_may_overlap();
    puts("t_android_tsquery: PASS");
    return 0;
}
