// Host unit tests for lagged fence wait wakeup/deadline and transition guard semantics (vka_fence_wait.h).
#include <assert.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <time.h>
#include "../../gfx/vk_android/vka_fence_wait.h"

static uint64_t mono_ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000ull + (uint64_t)t.tv_nsec / 1000000ull;
}

static struct timespec realtime_after_ms(uint64_t ms) {
    struct timespec dl;
    clock_gettime(CLOCK_REALTIME, &dl);
    uint64_t ns = (uint64_t)dl.tv_nsec + ms * 1000000ull;
    dl.tv_sec += (time_t)(ns / 1000000000ull);
    dl.tv_nsec = (long)(ns % 1000000000ull);
    return dl;
}

static void sleep_ms(uint64_t ms) {
    struct timespec ts = {(time_t)(ms / 1000ull), (long)((ms % 1000ull) * 1000000ull)};
    nanosleep(&ts, NULL);
}

typedef struct {
    pthread_mutex_t mu;
    pthread_cond_t fcv, scv;
    uint64_t submitted, done, full_fence;
    int lag_waiters;
    uint64_t sub_delay_ms, sub_val, sub_full_val;
    uint64_t done_delay_ms, done_val;
} env_t;

static void *worker_advance(void *arg) {
    env_t *e = (env_t *)arg;
    if (e->sub_val) {
        sleep_ms(e->sub_delay_ms);
        pthread_mutex_lock(&e->mu);
        if (e->sub_full_val > e->full_fence) e->full_fence = e->sub_full_val;
        if (e->sub_val > e->submitted) e->submitted = e->sub_val;
        vka_fw_note_submitted_locked(&e->scv, &e->fcv, e->lag_waiters);
        pthread_mutex_unlock(&e->mu);
    }
    if (e->done_val) {
        sleep_ms(e->done_delay_ms);
        pthread_mutex_lock(&e->mu);
        if (e->done_val > e->done) e->done = e->done_val;
        pthread_cond_broadcast(&e->fcv);
        pthread_mutex_unlock(&e->mu);
    }
    return NULL;
}

static void test_target_clamp(void) {
    assert(vka_fw_lag_target(10, 1) == 9);
    assert(vka_fw_lag_target(10, 4) == 6);
    assert(vka_fw_lag_target(2, 4) == 0);
    assert(vka_fw_lag_target(0, 1) == 0);

    // Effective target with full_fence guard: max(fence - lag, min(fence, full_fence))
    assert(vka_fw_effective_target(100, 1, 0) == 99);
    assert(vka_fw_effective_target(100, 1, 90) == 99);
    assert(vka_fw_effective_target(100, 1, 99) == 99);
    assert(vka_fw_effective_target(100, 1, 100) == 100);
    assert(vka_fw_effective_target(100, 1, 105) == 100); // never waits past fence
    assert(vka_fw_effective_target(100, 4, 98) == 98);   // intermediate writeback fence with lag=4
    assert(vka_fw_effective_target(2, 4, 2) == 2);
}

// Regression test for the 1 ms slice early-timeout bug:
// done >= target is already satisfied, only submitted < fence needs waiting (> 1 ms).
static void test_wait_for_submitted_beyond_1ms(void) {
    env_t e = {PTHREAD_MUTEX_INITIALIZER, PTHREAD_COND_INITIALIZER, PTHREAD_COND_INITIALIZER,
               193, 193, 0, 0, 15, 194, 0, 0, 0};
    pthread_t th;
    assert(pthread_create(&th, NULL, worker_advance, &e) == 0);

    uint64_t t0 = mono_ms();
    struct timespec dl = realtime_after_ms(500);
    pthread_mutex_lock(&e.mu);
    int ok = vka_fw_wait_lagged_locked(&e.mu, &e.fcv, &e.submitted, &e.done, &e.full_fence,
                                       &e.lag_waiters, 194, 1, &dl);
    pthread_mutex_unlock(&e.mu);
    uint64_t dt = mono_ms() - t0;

    pthread_join(th, NULL);
    assert(ok == 1);
    assert(e.lag_waiters == 0);
    assert(dt >= 10 && dt < 400);
}

// Wait when submitted is ready first, then GPU done catches up later.
static void test_wait_for_submitted_then_done(void) {
    env_t e = {PTHREAD_MUTEX_INITIALIZER, PTHREAD_COND_INITIALIZER, PTHREAD_COND_INITIALIZER,
               193, 192, 0, 0, 10, 194, 0, 15, 193};
    pthread_t th;
    assert(pthread_create(&th, NULL, worker_advance, &e) == 0);

    uint64_t t0 = mono_ms();
    struct timespec dl = realtime_after_ms(500);
    pthread_mutex_lock(&e.mu);
    int ok = vka_fw_wait_lagged_locked(&e.mu, &e.fcv, &e.submitted, &e.done, &e.full_fence,
                                       &e.lag_waiters, 194, 1, &dl);
    pthread_mutex_unlock(&e.mu);
    uint64_t dt = mono_ms() - t0;

    pthread_join(th, NULL);
    assert(ok == 1);
    assert(e.submitted == 194 && e.done == 193);
    assert(e.lag_waiters == 0);
    assert(dt >= 20 && dt < 450);
}

// Dynamic upgrade race: waiter sleeps before fence 194 is submitted (done is already 193);
// replay submits fence 194 with need_full (full_fence=194). Waiter MUST stay blocked until done=194.
static void test_upgrade_to_full_on_submit(void) {
    env_t e = {PTHREAD_MUTEX_INITIALIZER, PTHREAD_COND_INITIALIZER, PTHREAD_COND_INITIALIZER,
               193, 193, 0, 0, 10, 194, 194, 15, 194};
    pthread_t th;
    assert(pthread_create(&th, NULL, worker_advance, &e) == 0);

    uint64_t t0 = mono_ms();
    struct timespec dl = realtime_after_ms(500);
    pthread_mutex_lock(&e.mu);
    int ok = vka_fw_wait_lagged_locked(&e.mu, &e.fcv, &e.submitted, &e.done, &e.full_fence,
                                       &e.lag_waiters, 194, 1, &dl);
    pthread_mutex_unlock(&e.mu);
    uint64_t dt = mono_ms() - t0;

    pthread_join(th, NULL);
    assert(ok == 1);
    assert(e.submitted == 194 && e.done == 194 && e.full_fence == 194);
    assert(e.lag_waiters == 0);
    assert(dt >= 20 && dt < 450);
}

// True deadline expiration returns 0 and restores lag_waiters.
static void test_true_timeout(void) {
    env_t e = {PTHREAD_MUTEX_INITIALIZER, PTHREAD_COND_INITIALIZER, PTHREAD_COND_INITIALIZER,
               193, 193, 0, 0, 0, 0, 0, 0, 0};
    uint64_t t0 = mono_ms();
    struct timespec dl = realtime_after_ms(15);
    pthread_mutex_lock(&e.mu);
    int ok = vka_fw_wait_lagged_locked(&e.mu, &e.fcv, &e.submitted, &e.done, &e.full_fence,
                                       &e.lag_waiters, 194, 1, &dl);
    pthread_mutex_unlock(&e.mu);
    uint64_t dt = mono_ms() - t0;

    assert(ok == 0);
    assert(e.lag_waiters == 0);
    assert(dt >= 10);
}

// Already satisfied returns immediately without blocking.
static void test_already_satisfied(void) {
    env_t e = {PTHREAD_MUTEX_INITIALIZER, PTHREAD_COND_INITIALIZER, PTHREAD_COND_INITIALIZER,
               194, 193, 0, 0, 0, 0, 0, 0, 0};
    struct timespec dl = realtime_after_ms(500);
    pthread_mutex_lock(&e.mu);
    int ok = vka_fw_wait_lagged_locked(&e.mu, &e.fcv, &e.submitted, &e.done, &e.full_fence,
                                       &e.lag_waiters, 194, 1, &dl);
    pthread_mutex_unlock(&e.mu);
    assert(ok == 1);
    assert(e.lag_waiters == 0);
}

static void test_guard_state_machine(void) {
    vka_fw_guard g = {0};
    // Loading screen frames (24 draws < 400): full wait with low_draws + warmup held at 60
    for (uint64_t f = 0; f < 10; f++) {
        unsigned r = vka_fw_guard_step(&g, f, 24, 0, 0, 1, 400, 60, 16);
        assert((r & VKA_FW_GR_LOW_DRAWS) != 0);
        assert((r & VKA_FW_GR_WARMUP) != 0);
        assert(g.warmup_rem == 60);
    }

    // Scene entry: 60 gameplay frames stay full-wait (first frame also has new_img burst)
    for (uint64_t f = 10; f < 70; f++) {
        uint64_t new_img = (f == 10) ? 250 : 2;
        unsigned r = vka_fw_guard_step(&g, f, 2500, new_img, 0, 1, 400, 60, 16);
        assert((r & VKA_FW_GR_WARMUP) != 0);
        if (f == 10) assert((r & VKA_FW_GR_NEW_IMG) != 0);
        else assert((r & VKA_FW_GR_NEW_IMG) == 0);
    }

    // Frame 70: warmup reaches 0 -> lagged waits enabled!
    unsigned r70 = vka_fw_guard_step(&g, 70, 2500, 3, 0, 1, 400, 60, 16);
    assert(r70 == 0);
    assert(g.warmup_rem == 0);

    // Multi-submission gameplay frame (e.g. 0-draw compute sub followed by 1500-draw render sub):
    // must NOT falsely trigger low_draws or re-arm warmup because prev_frame_draws >= 400.
    assert(vka_fw_guard_step(&g, 71, 0, 0, 0, 1, 400, 60, 16) == 0);
    assert(vka_fw_guard_step(&g, 71, 1500, 1, 0, 1, 400, 60, 16) == 0);
    assert(vka_fw_guard_step(&g, 72, 2500, 0, 0, 1, 400, 60, 16) == 0);

    // Single-frame block-linear writeback forces full wait only on that submission, no 60-frame warmup
    unsigned r73 = vka_fw_guard_step(&g, 73, 2500, 0, 1, 1, 400, 60, 16);
    assert(r73 == VKA_FW_GR_BLWB);
    assert(g.warmup_rem == 0);
    assert(vka_fw_guard_step(&g, 74, 2500, 0, 0, 1, 400, 60, 16) == 0);

    // Mid-gameplay new-image burst (>= 16) triggers full wait + 8-frame settle tail
    unsigned r75 = vka_fw_guard_step(&g, 75, 2500, 24, 0, 1, 400, 60, 16);
    assert((r75 & VKA_FW_GR_NEW_IMG) != 0);
    assert(g.warmup_rem == 8);
    for (uint64_t f = 76; f < 83; f++)
        assert((vka_fw_guard_step(&g, f, 2500, 0, 0, 1, 400, 60, 16) & VKA_FW_GR_WARMUP) != 0);
    // Frame 83: 8 frames elapsed (75..82) -> warmup_rem hits 0 -> lagged resumes
    assert(vka_fw_guard_step(&g, 83, 2500, 0, 0, 1, 400, 60, 16) == 0);

    // Mid-session fast-travel loading screen re-arms 60-frame warmup
    (void)vka_fw_guard_step(&g, 84, 24, 0, 0, 1, 400, 60, 16);
    unsigned r85 = vka_fw_guard_step(&g, 85, 24, 0, 0, 1, 400, 60, 16);
    assert((r85 & (VKA_FW_GR_LOW_DRAWS | VKA_FW_GR_WARMUP)) == (VKA_FW_GR_LOW_DRAWS | VKA_FW_GR_WARMUP));
    assert(g.warmup_rem == 60);

    // Live kill-switch (guard_on=0) disables guard immediately
    assert(vka_fw_guard_step(&g, 86, 24, 200, 1, 0, 400, 60, 16) == 0);

    // Live warmup reduction clamps warmup_rem immediately
    assert(vka_fw_guard_step(&g, 87, 2500, 0, 0, 1, 400, 0, 16) == 0);
    assert(g.warmup_rem == 0);
}

int main(void) {
    test_target_clamp();
    test_already_satisfied();
    test_wait_for_submitted_beyond_1ms();
    test_wait_for_submitted_then_done();
    test_upgrade_to_full_on_submit();
    test_true_timeout();
    test_guard_state_machine();
    printf("t_android_fence_wait: all passed\n");
    return 0;
}
