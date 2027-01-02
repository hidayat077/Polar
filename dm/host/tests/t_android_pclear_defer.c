// Host unit test for dm/gfx/vk_android/vka_pclear_defer.h (C5 disjoint prep_clear deferral).
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include "../../gfx/vk_android/vka_pclear_defer.h"

int main(void) {
    vka_pcd_q q = {0};
    vka_pcd_span att0 = {0x1000, 0x100000, 0x110000};
    vka_pcd_span att1 = {0x2000, 0x200000, 0x210000};
    vka_pcd_span atts[2] = {att0, att1};

    vka_pcd_span disj = {0x3000, 0x300000, 0x310000};
    vka_pcd_span same_im = {0x1000, 0x900000, 0x910000};
    vka_pcd_span alias_mem = {0x4000, 0x108000, 0x118000};   // overlaps att0 storage [0x100000, 0x110000)
    vka_pcd_span seen0 = {0x5000, 0x500000, 0x510000};

    // Disjoint whole, unmasked, non-scissored, ready clear defers
    assert(vka_pcd_can_enqueue(&q, disj, 1, 1, 1, 1, atts, 2, &seen0, 1, 0));
    assert(vka_pcd_push(&q, disj) == 0);
    assert(q.n == 1);

    // Same attachment or guest storage alias rejected
    assert(!vka_pcd_can_enqueue(&q, same_im, 1, 1, 1, 1, atts, 2, NULL, 0, 0));
    assert(!vka_pcd_can_enqueue(&q, alias_mem, 1, 1, 1, 1, atts, 2, NULL, 0, 0));

    // Image already sampled/bound in open pass (or seen overflow) rejected
    assert(!vka_pcd_can_enqueue(&q, seen0, 1, 1, 1, 1, atts, 2, &seen0, 1, 0));
    assert(!vka_pcd_can_enqueue(&q, (vka_pcd_span){0x6000, 0x600000, 0x610000}, 1, 1, 1, 1, atts, 2, &seen0, 1, 1));

    // Partial / masked / scissored / not-ready clears rejected
    vka_pcd_span disj2 = {0x7000, 0x700000, 0x710000};
    assert(!vka_pcd_can_enqueue(&q, disj2, 0, 1, 1, 1, atts, 2, NULL, 0, 0));
    assert(!vka_pcd_can_enqueue(&q, disj2, 1, 0, 1, 1, atts, 2, NULL, 0, 0));
    assert(!vka_pcd_can_enqueue(&q, disj2, 1, 1, 0, 1, atts, 2, NULL, 0, 0));
    assert(!vka_pcd_can_enqueue(&q, disj2, 1, 1, 1, 0, atts, 2, NULL, 0, 0));

    // Duplicate target or aliased queued target rejected
    assert(!vka_pcd_can_enqueue(&q, disj, 1, 1, 1, 1, atts, 2, NULL, 0, 0));
    assert(!vka_pcd_can_enqueue(&q, (vka_pcd_span){0x8000, 0x308000, 0x320000}, 1, 1, 1, 1, atts, 2, NULL, 0, 0));

    // Subsequent draw overlap check catches pointer or storage alias
    assert(vka_pcd_overlaps_any(&q, disj));
    assert(vka_pcd_overlaps_any(&q, (vka_pcd_span){0x9000, 0x304000, 0x308000}));
    assert(!vka_pcd_overlaps_any(&q, disj2));

    // Fill queue to VKA_PCD_MAX; further pushes/enqueues fail cleanly
    for (int i = 1; i < VKA_PCD_MAX; i++) {
        vka_pcd_span s = {(uintptr_t)(0x10000 + i * 0x1000), (uint64_t)(0x1000000 + i * 0x10000), (uint64_t)(0x1001000 + i * 0x10000)};
        assert(vka_pcd_can_enqueue(&q, s, 1, 1, 1, 1, atts, 2, NULL, 0, 0));
        assert(vka_pcd_push(&q, s) == i);
    }
    vka_pcd_span extra = {0x99000, 0x9900000, 0x9910000};
    assert(!vka_pcd_can_enqueue(&q, extra, 1, 1, 1, 1, atts, 2, NULL, 0, 0));
    assert(vka_pcd_push(&q, extra) == -1);
    vka_pcd_reset(&q);
    assert(q.n == 0);
    assert(!vka_pcd_overlaps_any(&q, disj));

    // FIFO promotion split: [A, B, B] promotes [B, B] into PC only when PC is empty
    uint64_t tags1[3] = {11, 22, 22};
    assert(vka_pcd_split_promote(3, tags1, 1) == 1);
    assert(vka_pcd_split_promote(3, tags1, 0) == 3);
    uint64_t tags2[3] = {22, 11, 22};
    assert(vka_pcd_split_promote(3, tags2, 1) == 2);
    uint64_t tags3[2] = {33, 33};
    assert(vka_pcd_split_promote(2, tags3, 1) == 0);
    assert(vka_pcd_split_promote(0, tags3, 1) == 0);

    puts("t_android_pclear_defer: PASS");
    return 0;
}
