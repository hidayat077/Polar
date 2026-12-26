// Host unit test for dm/gfx/vk_android/vka_sub_coalesce.h:
// verifies same-queue coalescing eligibility, all boundary stop conditions
// (non-J_SUB, serial, origin_ll, frame, waits, CPU-blocked fence, cap, disabled),
// qs_queue_parked(), and monotonic fence advancement across vka_sub_commit_fences().
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include "../../gfx/vk_android/vka_sub_coalesce.h"

static uint64_t g_fake_done, g_fake_now;
static uint64_t fake_done(void *c) { (void)c; return g_fake_done; }
static uint64_t fake_now(void *c) { (void)c; return g_fake_now; }
static int fake_run(void *c, qs_sub *s) {
    qs *sc = (qs *)c;
    if (s->w0kind == 2 && !sc->force) {
        s->wkind = 2; s->wfence = s->w0fence; s->t_park = g_fake_now;
        return 1;
    }
    qs_commit(sc, s->fence, 1);
    return 0;
}

int main(void) {
    vka_sub_meta head = { .serial = 1, .fence = 10, .frame = 5, .origin_ll = 0, .is_sub = 1, .has_wait = 0 };
    vka_sub_meta good = { .serial = 1, .fence = 11, .frame = 5, .origin_ll = 0, .is_sub = 1, .has_wait = 0 };

    // Compatible consecutive J_SUBs coalesce up to cap
    assert(vka_sub_can_coalesce(1, 1, VKA_SUB_COALESCE_MAX, &head, &good, 0, 10));
    assert(vka_sub_can_coalesce(1, VKA_SUB_COALESCE_MAX - 1, VKA_SUB_COALESCE_MAX, &head, &good, 0, 24));
    assert(!vka_sub_can_coalesce(1, VKA_SUB_COALESCE_MAX, VKA_SUB_COALESCE_MAX, &head, &good, 0, 25));

    // Disabled switch or invalid counts
    assert(!vka_sub_can_coalesce(0, 1, VKA_SUB_COALESCE_MAX, &head, &good, 0, 10));
    assert(!vka_sub_can_coalesce(1, 0, VKA_SUB_COALESCE_MAX, &head, &good, 0, 10));
    assert(!vka_sub_can_coalesce(1, 1, 1, &head, &good, 0, 10));
    assert(!vka_sub_can_coalesce(1, 1, VKA_SUB_COALESCE_MAX, NULL, &good, 0, 10));
    assert(!vka_sub_can_coalesce(1, 1, VKA_SUB_COALESCE_MAX, &head, NULL, 0, 10));

    // Stop on non-J_SUB (J_PRESENT, J_WAIT, J_FORGET, J_PROG_FORGET)
    vka_sub_meta non_sub = good; non_sub.is_sub = 0;
    assert(!vka_sub_can_coalesce(1, 1, VKA_SUB_COALESCE_MAX, &head, &non_sub, 0, 10));
    vka_sub_meta head_non = head; head_non.is_sub = 0;
    assert(!vka_sub_can_coalesce(1, 1, VKA_SUB_COALESCE_MAX, &head_non, &good, 0, 10));

    // Stop on different serial, origin_ll, or frame
    vka_sub_meta diff_q = good; diff_q.serial = 2;
    assert(!vka_sub_can_coalesce(1, 1, VKA_SUB_COALESCE_MAX, &head, &diff_q, 0, 10));
    vka_sub_meta diff_o = good; diff_o.origin_ll = 1;
    assert(!vka_sub_can_coalesce(1, 1, VKA_SUB_COALESCE_MAX, &head, &diff_o, 0, 10));
    vka_sub_meta diff_f = good; diff_f.frame = 6;
    assert(!vka_sub_can_coalesce(1, 1, VKA_SUB_COALESCE_MAX, &head, &diff_f, 0, 10));

    // Stop when head or next has any wait
    vka_sub_meta wait_next = good; wait_next.has_wait = 1;
    assert(!vka_sub_can_coalesce(1, 1, VKA_SUB_COALESCE_MAX, &head, &wait_next, 0, 10));
    vka_sub_meta wait_head = head; wait_head.has_wait = 1;
    assert(!vka_sub_can_coalesce(1, 1, VKA_SUB_COALESCE_MAX, &wait_head, &good, 0, 10));

    // Stop when a CPU thread is blocked waiting on a fence <= last_fence
    assert(!vka_sub_can_coalesce(1, 1, VKA_SUB_COALESCE_MAX, &head, &good, 9, 10));
    assert(!vka_sub_can_coalesce(1, 1, VKA_SUB_COALESCE_MAX, &head, &good, 10, 10));
    assert(vka_sub_can_coalesce(1, 1, VKA_SUB_COALESCE_MAX, &head, &good, 11, 10));

    // Monotonic fence advancement via vka_sub_commit_fences()
    qs sc = {0};
    sc.done = fake_done; sc.now = fake_now; sc.run = fake_run; sc.ctx = &sc;
    uint64_t batch1[] = {1, 2, 3, 4};
    uint64_t sig1 = vka_sub_commit_fences(&sc, batch1, 4, 1);
    assert(sig1 == 4);
    assert(sc.lo == 4 && sc.sig == 4 && sc.ndef == 0);
    assert(qs_whole(&sc, 1) && qs_whole(&sc, 2) && qs_whole(&sc, 3) && qs_whole(&sc, 4));

    // Parked earlier fence 5 holds back merged batch [6, 7, 8] until 5 commits
    qs_sub *parked = calloc(1, sizeof *parked);
    parked->serial = 2; parked->fence = 5; parked->w0kind = 2; parked->w0fence = 99;
    qs_submit(&sc, parked);
    assert(qs_queue_parked(&sc, 2));
    assert(!qs_queue_parked(&sc, 1));
    uint64_t batch2[] = {6, 7, 8};
    uint64_t sig2 = vka_sub_commit_fences(&sc, batch2, 3, 1);
    assert(sig2 == 0);
    assert(sc.lo == 4 && sc.sig == 4 && sc.ndef == 3);
    assert(qs_whole(&sc, 6) && qs_whole(&sc, 7) && qs_whole(&sc, 8) && !qs_whole(&sc, 5));
    // Releasing fence 5 advances sc.lo and sc.sig straight across 5..8
    uint64_t sig5 = qs_commit(&sc, 5, 1);
    assert(sig5 == 8 && sc.lo == 8 && sc.sig == 8 && sc.ndef == 0);

    // Edge cases
    assert(vka_sub_commit_fences(NULL, batch1, 4, 1) == 0);
    assert(vka_sub_commit_fences(&sc, NULL, 4, 1) == 0);
    assert(vka_sub_commit_fences(&sc, batch1, 0, 1) == 0);

    // Drain parked queue memory cleanly for ASan
    qs_force_all(&sc, QS_WHY_PRESENT);
    free(sc.ev);

    puts("t_android_sub_coalesce: PASS");
    return 0;
}
