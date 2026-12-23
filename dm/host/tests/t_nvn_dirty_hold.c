// Unit test for range-scoped nvn_dirty_hold() / nvn_dirty_unhold(), lock-free mprotect() in
// nvn_dirty_protect(), nvn_dirty_remove_range() waiting for in-flight protects/holds, and
// nvn_dirty_prot_tls_read() sub-timers (ASan+UBSan).
#define _GNU_SOURCE
#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

#if !defined(__APPLE__) && !defined(__aarch64__)
#define T_NVN_DIRTY_X86_WRAP 1
#define __aarch64__ 1
#define _ASM_X86_SIGCONTEXT_H
#endif
#include "../../gfx/nvn/nvn_dirty.c"
#ifdef T_NVN_DIRTY_X86_WRAP
#undef __aarch64__
#undef _ASM_X86_SIGCONTEXT_H
#endif

#ifndef MAP_ANONYMOUS
#define MAP_ANONYMOUS MAP_ANON
#endif

void dm_fault_hook_register(int (*fn)(void *addr, int is_write, void *uc)) { (void)fn; }
void dm_fault_explain_register(void (*fn)(void *addr)) { (void)fn; }
void dm_guest_write_prep_register(void (*fn)(void *addr, size_t len)) { (void)fn; }

#if !PLAT_APPLE
uint64_t plat_abs_time(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
}
void plat_timebase(plat_timebase_t *tb) { tb->numer = 1; tb->denom = 1; }
#endif

static size_t g_test_pg;
static uint8_t *g_pool_a, *g_pool_b;
static size_t g_pool_sz;

static _Atomic int g_b_done;
static _Atomic int g_a_prot_entered;
static _Atomic int g_a_prot_done;
static _Atomic int g_remove_done;
static _Atomic int g_stress_stop;
static uint64_t g_a_hold_wait_ns;

static void *thr_protect_b(void *arg) {
    (void)arg;
    // Must complete WHILE poolA is held (no deadlock, no waiting on poolA's hold).
    nvn_dirty_protect(g_pool_b, 4 * g_test_pg);
    atomic_store_explicit(&g_b_done, 1, memory_order_release);
    return NULL;
}

static void *thr_protect_a(void *arg) {
    (void)arg;
    uint64_t mu0 = 0, hw0 = 0, bw0 = 0, mp0 = 0;
    nvn_dirty_prot_tls_read(&mu0, &hw0, &bw0, &mp0);
    atomic_store_explicit(&g_a_prot_entered, 1, memory_order_release);
    nvn_dirty_protect(g_pool_a, 4 * g_test_pg);
    uint64_t mu1 = 0, hw1 = 0, bw1 = 0, mp1 = 0;
    nvn_dirty_prot_tls_read(&mu1, &hw1, &bw1, &mp1);
    g_a_hold_wait_ns = hw1 - hw0;
    atomic_store_explicit(&g_a_prot_done, 1, memory_order_release);
    return NULL;
}

static void *thr_remove_a(void *arg) {
    (void)arg;
    nvn_dirty_remove_range(g_pool_a);
    atomic_store_explicit(&g_remove_done, 1, memory_order_release);
    return NULL;
}

static void *thr_stress_prot(void *arg) {
    uint8_t *pool = (uint8_t *)arg;
    while (!atomic_load_explicit(&g_stress_stop, memory_order_acquire)) {
        nvn_dirty_protect(pool, 4 * g_test_pg);
    }
    return NULL;
}

static void *thr_stress_hold(void *arg) {
    uint8_t *pool = (uint8_t *)arg;
    for (int i = 0; i < 64; i++) {
        int tok = nvn_dirty_hold(pool, 4 * g_test_pg);
        assert(tok >= 0);
        // Writing pool memory while held must never fault or race with protect().
        pool[0] = (uint8_t)i;
        nvn_dirty_unhold(tok);
    }
    return NULL;
}

int main(void) {
    g_test_pg = (size_t)getpagesize();
    g_pool_sz = 16 * g_test_pg;
    g_pool_a = mmap(NULL, g_pool_sz, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    g_pool_b = mmap(NULL, g_pool_sz, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    assert(g_pool_a != MAP_FAILED && g_pool_b != MAP_FAILED);

    // 1. No-op hold/unhold edge cases.
    assert(nvn_dirty_hold(NULL, 0) == -1);
    assert(nvn_dirty_hold(g_pool_a, 0) == -1);
    nvn_dirty_unhold(-1);

    nvn_dirty_add_range(g_pool_a, g_pool_sz);
    nvn_dirty_add_range(g_pool_b, g_pool_sz);

    // Pre-protect poolA so hold must release it.
    nvn_dirty_protect(g_pool_a, 4 * g_test_pg);
    const void *span_a = nvn_dirty_span(g_pool_a, 4 * g_test_pg);
    const void *span_b = nvn_dirty_span(g_pool_b, 4 * g_test_pg);
    assert(span_a && span_b);
    assert(nvn_dirty_span_all_protected(span_a, g_pool_a, 4 * g_test_pg) == 1);

    // 2. Non-overlapping concurrency: hold(poolA) must NOT block protect(poolB).
    int tok = nvn_dirty_hold(g_pool_a, 4 * g_test_pg);
    assert(tok >= 0);
    assert(nvn_dirty_span_all_protected(span_a, g_pool_a, 4 * g_test_pg) == 0);
    pthread_t tb;
    assert(pthread_create(&tb, NULL, thr_protect_b, NULL) == 0);
    assert(pthread_join(tb, NULL) == 0);
    assert(atomic_load_explicit(&g_b_done, memory_order_acquire) == 1);
    assert(nvn_dirty_span_all_protected(span_b, g_pool_b, 4 * g_test_pg) == 1);

    // 3. Overlapping serialization: protect(poolA) must wait until unhold(tok).
    atomic_store_explicit(&g_a_prot_entered, 0, memory_order_release);
    atomic_store_explicit(&g_a_prot_done, 0, memory_order_release);
    g_a_hold_wait_ns = 0;
    pthread_t ta;
    assert(pthread_create(&ta, NULL, thr_protect_a, NULL) == 0);
    while (!atomic_load_explicit(&g_a_prot_entered, memory_order_acquire)) sched_yield();
    struct timespec ts = {0, 10000000}; // 10 ms so overlapping protect visibly waits on g_slot_cv
    nanosleep(&ts, NULL);
    assert(atomic_load_explicit(&g_a_prot_done, memory_order_acquire) == 0);
    // poolA must still be writable while held!
    g_pool_a[0] = 0x5A;
    assert(nvn_dirty_span_all_protected(span_a, g_pool_a, 4 * g_test_pg) == 0);

    nvn_dirty_unhold(tok);
    assert(pthread_join(ta, NULL) == 0);
    assert(atomic_load_explicit(&g_a_prot_done, memory_order_acquire) == 1);
    assert(nvn_dirty_span_all_protected(span_a, g_pool_a, 4 * g_test_pg) == 1);
    assert(g_a_hold_wait_ns > 0);

    // 4. remove_range(poolA) waits cleanly for active hold(poolA).
    tok = nvn_dirty_hold(g_pool_a, 4 * g_test_pg);
    assert(tok >= 0);
    atomic_store_explicit(&g_remove_done, 0, memory_order_release);
    pthread_t tr;
    assert(pthread_create(&tr, NULL, thr_remove_a, NULL) == 0);
    nanosleep(&ts, NULL);
    assert(atomic_load_explicit(&g_remove_done, memory_order_acquire) == 0);
    nvn_dirty_unhold(tok);
    assert(pthread_join(tr, NULL) == 0);
    assert(atomic_load_explicit(&g_remove_done, memory_order_acquire) == 1);
    assert(nvn_dirty_span(g_pool_a, 4 * g_test_pg) == NULL);

    // 5. Re-add poolA and run concurrent protect/hold stress on A and B.
    nvn_dirty_add_range(g_pool_a, g_pool_sz);
    atomic_store_explicit(&g_stress_stop, 0, memory_order_release);
    pthread_t sp_a, sp_b, sh_a, sh_b;
    assert(pthread_create(&sp_a, NULL, thr_stress_prot, g_pool_a) == 0);
    assert(pthread_create(&sp_b, NULL, thr_stress_prot, g_pool_b) == 0);
    assert(pthread_create(&sh_a, NULL, thr_stress_hold, g_pool_a) == 0);
    assert(pthread_create(&sh_b, NULL, thr_stress_hold, g_pool_b) == 0);
    assert(pthread_join(sh_a, NULL) == 0);
    assert(pthread_join(sh_b, NULL) == 0);
    atomic_store_explicit(&g_stress_stop, 1, memory_order_release);
    assert(pthread_join(sp_a, NULL) == 0);
    assert(pthread_join(sp_b, NULL) == 0);

    nvn_dirty_remove_range(g_pool_a);
    nvn_dirty_remove_range(g_pool_b);
    munmap(g_pool_a, g_pool_sz);
    munmap(g_pool_b, g_pool_sz);

    printf("t_nvn_dirty_hold: PASS (hold_wait_ms=%.2f)\n", g_a_hold_wait_ns / 1e6);
    return 0;
}
