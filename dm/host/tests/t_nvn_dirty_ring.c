// Host unit test for the lock-free dirty-range summary ring in dm/gfx/nvn/nvn_dirty.c:
// verifies single/multi-range dirty hits, non-overlapping skips, coalesced fault runs,
// ring overflow fallback, pool add/remove epoch invalidation fallback, and concurrent
// sequential clock advances under ASan+UBSan.
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <pthread.h>
#include <signal.h>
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

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

static int overlaps_any(uintptr_t lo, uintptr_t hi, const nvn_dirty_range *rs, int n) {
    for (int i = 0; i < n; i++)
        if (lo < rs[i].hi && hi > rs[i].lo) return 1;
    return 0;
}

typedef struct {
    range_t *r;
    size_t np;
    _Atomic int stop;
    _Atomic int writes;
} writer_arg_t;

static void *stamp_thread(void *arg) {
    writer_arg_t *a = (writer_arg_t *)arg;
    size_t p = 0;
    while (!atomic_load_explicit(&a->stop, memory_order_relaxed)) {
        stamp_page(a->r, p);
        atomic_fetch_add_explicit(&a->writes, 1, memory_order_relaxed);
        p = (p + 7) % a->np;
        if ((p & 15) == 0) sched_yield();
    }
    return NULL;
}

int main(void) {
    size_t pg = (size_t)getpagesize();
    size_t np = 64;
    size_t sz = np * pg;
    uint8_t *mem = mmap(NULL, sz, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(mem != MAP_FAILED, "mmap failed");
    if (mem == MAP_FAILED) return 1;

    nvn_dirty_add_range(mem, sz);
    range_t *r = (range_t *)nvn_dirty_span(mem, sz);
    CHECK(r != NULL, "range registered");

    nvn_dirty_range buf[DIRTY_RING_CAP];
    nvn_dirty_cursor c0 = {0}, c1 = {0};

    // Invalid initial cursor must fall back to full scan (-1).
    int n = nvn_dirty_ranges_since(&c0, &c1, buf, DIRTY_RING_CAP);
    CHECK(n == -1 && c1.valid, "invalid since cursor must return -1 and produce valid snapshot");
    c0 = c1;

    // 1. No writes -> 0 ranges.
    n = nvn_dirty_ranges_since(&c0, &c1, buf, DIRTY_RING_CAP);
    CHECK(n == 0, "no dirty writes -> 0 ranges, got %d", n);
    c0 = c1;

    // 2. Single-range dirty hit + non-overlapping skip.
    stamp_page(r, 5);
    n = nvn_dirty_ranges_since(&c0, &c1, buf, DIRTY_RING_CAP);
    CHECK(n == 1, "single stamp -> 1 range, got %d", n);
    CHECK(overlaps_any((uintptr_t)(mem + 5 * pg), (uintptr_t)(mem + 6 * pg), buf, n), "page 5 must hit");
    CHECK(!overlaps_any((uintptr_t)(mem + 4 * pg), (uintptr_t)(mem + 5 * pg), buf, n), "page 4 must skip");
    CHECK(!overlaps_any((uintptr_t)(mem + 6 * pg), (uintptr_t)(mem + 7 * pg), buf, n), "page 6 must skip");
    c0 = c1;

    // 3. Multi-range dirty hits + gap skip.
    stamp_page(r, 2);
    stamp_page(r, 40);
    n = nvn_dirty_ranges_since(&c0, &c1, buf, DIRTY_RING_CAP);
    CHECK(n == 2, "two stamps -> 2 ranges, got %d", n);
    CHECK(overlaps_any((uintptr_t)(mem + 2 * pg), (uintptr_t)(mem + 3 * pg), buf, n), "page 2 must hit");
    CHECK(overlaps_any((uintptr_t)(mem + 40 * pg), (uintptr_t)(mem + 41 * pg), buf, n), "page 40 must hit");
    CHECK(!overlaps_any((uintptr_t)(mem + 10 * pg), (uintptr_t)(mem + 35 * pg), buf, n), "gap [10..35) must skip");
    c0 = c1;

    // 4. Coalesced release_pages run pushes 1 range covering all released pages.
    nvn_dirty_protect(mem + 16 * pg, 16 * pg);
    nvn_dirty_cursor_snap(&c0);
    prep_write(mem + 16 * pg, 16 * pg);
    n = nvn_dirty_ranges_since(&c0, &c1, buf, DIRTY_RING_CAP);
    CHECK(n == 1, "16-page contiguous release should coalesce into 1 ring entry, got %d", n);
    CHECK(overlaps_any((uintptr_t)(mem + 16 * pg), (uintptr_t)(mem + 17 * pg), buf, n), "start of run must hit");
    CHECK(overlaps_any((uintptr_t)(mem + 31 * pg), (uintptr_t)(mem + 32 * pg), buf, n), "end of run must hit");
    CHECK(!overlaps_any((uintptr_t)(mem + 15 * pg), (uintptr_t)(mem + 16 * pg), buf, n), "before run must skip");
    c0 = c1;

    // 5. Ring overflow (> DIRTY_RING_CAP distinct entries) must return -1, then recover on next cursor.
    for (int i = 0; i < DIRTY_RING_CAP + 5; i++) stamp_page(r, (uintptr_t)(i % np));
    n = nvn_dirty_ranges_since(&c0, &c1, buf, DIRTY_RING_CAP);
    CHECK(n == -1 && c1.valid, "overflow must return -1 and produce valid snapshot, got %d", n);
    c0 = c1;
    stamp_page(r, 9);
    n = nvn_dirty_ranges_since(&c0, &c1, buf, DIRTY_RING_CAP);
    CHECK(n == 1 && overlaps_any((uintptr_t)(mem + 9 * pg), (uintptr_t)(mem + 10 * pg), buf, n),
          "ring must recover after overflow, got n=%d", n);
    c0 = c1;

    // 6. Smaller caller cap must also trigger fallback (-1).
    for (int i = 0; i < 4; i++) stamp_page(r, (uintptr_t)i);
    n = nvn_dirty_ranges_since(&c0, &c1, buf, 2);
    CHECK(n == -1 && c1.valid, "caller cap < pending entries must return -1, got %d", n);
    c0 = c1;

    // 7. Pool add/remove invalidates epoch -> fallback (-1).
    uint8_t *mem2 = mmap(NULL, 4 * pg, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(mem2 != MAP_FAILED, "mmap2 failed");
    if (mem2 != MAP_FAILED) {
        nvn_dirty_add_range(mem2, 4 * pg);
        n = nvn_dirty_ranges_since(&c0, &c1, buf, DIRTY_RING_CAP);
        CHECK(n == -1 && c1.valid, "add_range must invalidate epoch, got %d", n);
        c0 = c1;
        nvn_dirty_remove_range(mem2);
        n = nvn_dirty_ranges_since(&c0, &c1, buf, DIRTY_RING_CAP);
        CHECK(n == -1 && c1.valid, "remove_range must invalidate epoch, got %d", n);
        c0 = c1;
        munmap(mem2, 4 * pg);
    }

    // 8. Two concurrent writer threads + reader: exercises simultaneous writers and wrap collisions.
    // Whenever nvn_dirty_ranges_since succeeds (n >= 0), every page whose generation advanced past c0.now
    // up to c1.now MUST be covered by buf[0..n-1].
    writer_arg_t wa1 = { .r = r, .np = np };
    writer_arg_t wa2 = { .r = r, .np = np };
    atomic_init(&wa1.stop, 0); atomic_init(&wa1.writes, 0);
    atomic_init(&wa2.stop, 0); atomic_init(&wa2.writes, 0);
    pthread_t th1, th2;
    CHECK(pthread_create(&th1, NULL, stamp_thread, &wa1) == 0, "pthread_create 1 failed");
    CHECK(pthread_create(&th2, NULL, stamp_thread, &wa2) == 0, "pthread_create 2 failed");
    uint64_t *prev_gen = calloc(np, sizeof *prev_gen);
    int exact_ok = 0, fallbacks = 0;
    nvn_dirty_cursor_snap(&c0);
    for (size_t p = 0; p < np; p++) prev_gen[p] = atomic_load(&r->gen[p]);
    for (int iter = 0; iter < 4000 || atomic_load_explicit(&wa1.writes, memory_order_relaxed) < 50 || atomic_load_explicit(&wa2.writes, memory_order_relaxed) < 50; iter++) {
        if (iter > 100000) break;
        n = nvn_dirty_ranges_since(&c0, &c1, buf, DIRTY_RING_CAP);
        if (n < 0) {
            fallbacks++;
            if (c1.valid) {
                c0 = c1;
                for (size_t p = 0; p < np; p++) prev_gen[p] = atomic_load(&r->gen[p]);
            }
            continue;
        }
        exact_ok++;
        // Verify every page whose generation is in (c0.now, c1.now] is covered by buf[0..n-1].
        for (size_t p = 0; p < np; p++) {
            uint64_t g = atomic_load(&r->gen[p]);
            if (g > c0.now && g <= c1.now) {
                CHECK(overlaps_any((uintptr_t)(mem + p * pg), (uintptr_t)(mem + (p + 1) * pg), buf, n),
                      "concurrent miss: page %zu gen=%llu in (%llu..%llu] not covered by %d ranges",
                      p, (unsigned long long)g, (unsigned long long)c0.now, (unsigned long long)c1.now, n);
            }
            prev_gen[p] = g;
        }
        c0 = c1;
        if ((iter & 31) == 0) sched_yield();
    }
    atomic_store(&wa1.stop, 1);
    atomic_store(&wa2.stop, 1);
    pthread_join(th1, NULL);
    pthread_join(th2, NULL);
    int tot_writes = atomic_load(&wa1.writes) + atomic_load(&wa2.writes);
    CHECK(atomic_load(&wa1.writes) > 0 && atomic_load(&wa2.writes) > 0, "both writer threads made progress");
    (void)exact_ok; (void)fallbacks;
    free(prev_gen);

    nvn_dirty_remove_range(mem);
    munmap(mem, sz);
    printf("t_nvn_dirty_ring: %s (concurrent exact=%d, fallback=%d, writes=%d)\n",
           fails ? "FAILED" : "PASS", exact_ok, fallbacks, tot_writes);
    return fails != 0;
}
