// Host unit tests for lagged fence wait wakeup/deadline semantics (vka_fence_wait.h).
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
    uint64_t submitted, done;
    int lag_waiters;
    uint64_t sub_delay_ms, sub_val;
    uint64_t done_delay_ms, done_val;
} env_t;

static void *worker_advance(void *arg) {
    env_t *e = (env_t *)arg;
    if (e->sub_val) {
        sleep_ms(e->sub_delay_ms);
        pthread_mutex_lock(&e->mu);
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
}

// Regression test for the 1 ms slice early-timeout bug:
// done >= target is already satisfied, only submitted < fence needs waiting (> 1 ms).
static void test_wait_for_submitted_beyond_1ms(void) {
    env_t e = {PTHREAD_MUTEX_INITIALIZER, PTHREAD_COND_INITIALIZER, PTHREAD_COND_INITIALIZER,
               193, 193, 0, 15, 194, 0, 0};
    pthread_t th;
    assert(pthread_create(&th, NULL, worker_advance, &e) == 0);

    uint64_t t0 = mono_ms();
    struct timespec dl = realtime_after_ms(500);
    pthread_mutex_lock(&e.mu);
    int ok = vka_fw_wait_lagged_locked(&e.mu, &e.fcv, &e.submitted, &e.done,
                                       &e.lag_waiters, 194, vka_fw_lag_target(194, 1), &dl);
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
               193, 192, 0, 10, 194, 15, 193};
    pthread_t th;
    assert(pthread_create(&th, NULL, worker_advance, &e) == 0);

    uint64_t t0 = mono_ms();
    struct timespec dl = realtime_after_ms(500);
    pthread_mutex_lock(&e.mu);
    int ok = vka_fw_wait_lagged_locked(&e.mu, &e.fcv, &e.submitted, &e.done,
                                       &e.lag_waiters, 194, vka_fw_lag_target(194, 1), &dl);
    pthread_mutex_unlock(&e.mu);
    uint64_t dt = mono_ms() - t0;

    pthread_join(th, NULL);
    assert(ok == 1);
    assert(e.submitted == 194 && e.done == 193);
    assert(e.lag_waiters == 0);
    assert(dt >= 20 && dt < 450);
}

// True deadline expiration returns 0 and restores lag_waiters.
static void test_true_timeout(void) {
    env_t e = {PTHREAD_MUTEX_INITIALIZER, PTHREAD_COND_INITIALIZER, PTHREAD_COND_INITIALIZER,
               193, 193, 0, 0, 0, 0, 0};
    uint64_t t0 = mono_ms();
    struct timespec dl = realtime_after_ms(15);
    pthread_mutex_lock(&e.mu);
    int ok = vka_fw_wait_lagged_locked(&e.mu, &e.fcv, &e.submitted, &e.done,
                                       &e.lag_waiters, 194, vka_fw_lag_target(194, 1), &dl);
    pthread_mutex_unlock(&e.mu);
    uint64_t dt = mono_ms() - t0;

    assert(ok == 0);
    assert(e.lag_waiters == 0);
    assert(dt >= 10);
}

// Already satisfied returns immediately without blocking.
static void test_already_satisfied(void) {
    env_t e = {PTHREAD_MUTEX_INITIALIZER, PTHREAD_COND_INITIALIZER, PTHREAD_COND_INITIALIZER,
               194, 193, 0, 0, 0, 0, 0};
    struct timespec dl = realtime_after_ms(500);
    pthread_mutex_lock(&e.mu);
    int ok = vka_fw_wait_lagged_locked(&e.mu, &e.fcv, &e.submitted, &e.done,
                                       &e.lag_waiters, 194, vka_fw_lag_target(194, 1), &dl);
    pthread_mutex_unlock(&e.mu);
    assert(ok == 1);
    assert(e.lag_waiters == 0);
}

int main(void) {
    test_target_clamp();
    test_already_satisfied();
    test_wait_for_submitted_beyond_1ms();
    test_wait_for_submitted_then_done();
    test_true_timeout();
    printf("t_android_fence_wait: all passed\n");
    return 0;
}
