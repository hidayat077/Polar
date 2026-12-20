// Host equivalence test for the 64 KiB (16-page) hierarchical generation summary sgen[] in
// dm/gfx/nvn/nvn_dirty.c: verifies nvn_dirty_since_span() and nvn_dirty_bounds_since() match a
// reference per-page scan byte-for-byte across unaligned partial blocks, multi-block spans, random
// page stamps, GEN_UNPROT, range re-registrations, OOM sgen==NULL fallback, and concurrent sgen_raise.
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

static int (*g_test_fault_hook)(void *, int, void *);
void dm_fault_hook_register(int (*fn)(void *addr, int is_write, void *uc)) { g_test_fault_hook = fn; }
void dm_fault_explain_register(void (*fn)(void *addr)) { (void)fn; }
void dm_guest_write_prep_register(void (*fn)(void *addr, size_t len)) { (void)fn; }

static void fault_sig_handler(int sig, siginfo_t *info, void *uc) {
    if (g_test_fault_hook && g_test_fault_hook(info->si_addr, 1, uc)) return;
    _exit(128 + sig);
}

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

// Reference per-page implementation matching pre-sgen nvn_dirty.c exactly.
static int ref_since_span(const range_t *r, uintptr_t a, size_t len, uint64_t stamp) {
    if (!len) return 0;
    if (!r) return 1;
    if (stamp < atomic_load_explicit(&r->born, memory_order_relaxed)) return 1;
    uintptr_t p = (a - r->base) >> g_shift, q = (a + len - 1 - r->base) >> g_shift;
    for (uintptr_t i = p; i <= q; i++) if (atomic_load(&r->gen[i]) > stamp) return 1;
    return 0;
}

static int ref_bounds_since(const range_t *r, uintptr_t a, size_t len, uint64_t stamp, size_t *lo, size_t *hi) {
    *lo = 0; *hi = len;
    if (!len) return 0;
    if (!r) return 1;
    if (stamp < atomic_load_explicit(&r->born, memory_order_relaxed)) return 1;
    uintptr_t p = (a - r->base) >> g_shift, q = (a + len - 1 - r->base) >> g_shift, f = UINTPTR_MAX, l = 0;
    for (uintptr_t i = p; i <= q; i++) if (atomic_load(&r->gen[i]) > stamp) { if (f == UINTPTR_MAX) f = i; l = i; }
    if (f == UINTPTR_MAX) return 0;
    uintptr_t b0 = r->base + (f << g_shift), b1 = r->base + ((l + 1) << g_shift);
    *lo = b0 > a ? b0 - a : 0; *hi = b1 - a < len ? b1 - a : len;
    return 1;
}

static uint64_t rng_next(uint64_t *s) {
    uint64_t x = *s;
    x ^= x >> 12; x ^= x << 25; x ^= x >> 27;
    *s = x;
    return x * 0x2545F4914F6CDD1Dull;
}

static void verify_all_subspans(const range_t *r, const uint8_t *buf, size_t np, uint64_t stamp) {
    size_t pg = (size_t)g_pg;
    // Test deterministic unaligned edges + every block boundary combination.
    const size_t offs[] = {0, 1, 7, pg - 1, pg, pg + 13, 15 * pg, 16 * pg - 1, 16 * pg, 16 * pg + 1, 31 * pg + 5, 32 * pg};
    for (size_t i = 0; i < sizeof offs / sizeof offs[0]; i++) {
        if (offs[i] >= np * pg) continue;
        for (size_t j = i; j < sizeof offs / sizeof offs[0]; j++) {
            size_t end = offs[j] + 1;
            if (end > np * pg) end = np * pg;
            if (end <= offs[i]) continue;
            size_t len = end - offs[i];
            const uint8_t *p = buf + offs[i];
            int r1 = ref_since_span(r, (uintptr_t)p, len, stamp);
            int g1 = nvn_dirty_since_span(r, p, len, stamp);
            CHECK(r1 == g1, "since_span off=%zu len=%zu stamp=%llu: ref=%d got=%d",
                  offs[i], len, (unsigned long long)stamp, r1, g1);
            size_t rlo = 0, rhi = 0, glo = 0, ghi = 0;
            int r2 = ref_bounds_since(r, (uintptr_t)p, len, stamp, &rlo, &rhi);
            int g2 = nvn_dirty_bounds_since(r, p, len, stamp, &glo, &ghi);
            CHECK(r2 == g2 && rlo == glo && rhi == ghi,
                  "bounds_since off=%zu len=%zu stamp=%llu: ref=(%d,%zu,%zu) got=(%d,%zu,%zu)",
                  offs[i], len, (unsigned long long)stamp, r2, rlo, rhi, g2, glo, ghi);
        }
    }
}

typedef struct {
    range_t *r;
    size_t page;
    uint64_t base_v;
    int iters;
} raise_arg_t;

static void *raise_worker(void *arg) {
    raise_arg_t *a = (raise_arg_t *)arg;
    for (int i = 0; i < a->iters; i++) {
        sgen_raise(a->r, a->page, a->base_v + (uint64_t)i);
    }
    return NULL;
}

static void *g_retained_old_arrays[4];   // nvn_dirty.c intentionally keeps old page tables unfreed on growth for stale signal-handler readers

int main(void) {
    const size_t np = 85;   // 5 full 16-page blocks + 5-page partial tail block
    size_t pg = (size_t)getpagesize();
    size_t sz = np * pg;
    uint8_t *mem = mmap(NULL, sz, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(mem != MAP_FAILED, "mmap failed");
    if (mem == MAP_FAILED) return 1;

    nvn_dirty_add_range(mem, sz);
    range_t *r = (range_t *)nvn_dirty_span(mem, sz);
    CHECK(r != NULL && r->sgen != NULL, "range and sgen allocated");

    // 1. Freshly registered range: all gen/sgen 0, born > 0.
    uint64_t st0 = nvn_dirty_now();
    CHECK(nvn_dirty_since_span(r, mem, 0, st0) == 0, "zero-length span is clean");
    verify_all_subspans(r, mem, np, 0);
    verify_all_subspans(r, mem, np, st0);

    // 2. False-positive block summary: dirty page at 0 and 15 (edges of block 0), check inner [1..14].
    stamp_page(r, 0);
    stamp_page(r, 15);
    uint64_t st_edges = nvn_dirty_now();
    verify_all_subspans(r, mem, np, st0);
    verify_all_subspans(r, mem, np, st_edges);
    CHECK(nvn_dirty_since_span(r, mem + pg, 14 * pg, st0) == 0, "inner pages clean even though block 0 sgen > st0");

    // 3. Random page stamps across all 85 pages, checking equivalence after every batch.
    uint64_t rng = 0x123456789abcdef0ull;
    uint64_t stamps[16];
    int nst = 0;
    stamps[nst++] = st0;
    stamps[nst++] = st_edges;
    for (int step = 0; step < 12; step++) {
        for (int k = 0; k < 7; k++) {
            size_t p = (size_t)(rng_next(&rng) % np);
            stamp_page(r, p);
        }
        if (nst < 16) stamps[nst++] = nvn_dirty_now();
        for (int s = 0; s < nst; s++) verify_all_subspans(r, mem, np, stamps[s]);
        verify_all_subspans(r, mem, np, GEN_UNPROT);
    }

    // Random subspan fuzzing against reference over 2000 trials.
    for (int t = 0; t < 2000; t++) {
        size_t o = (size_t)(rng_next(&rng) % sz);
        size_t rem = sz - o;
        size_t len = 1 + (size_t)(rng_next(&rng) % rem);
        uint64_t st = (t % 11 == 0) ? GEN_UNPROT : stamps[rng_next(&rng) % (uint64_t)nst];
        int r1 = ref_since_span(r, (uintptr_t)(mem + o), len, st);
        int g1 = nvn_dirty_since_span(r, mem + o, len, st);
        CHECK(r1 == g1, "fuzz since_span t=%d o=%zu len=%zu st=%llu", t, o, len, (unsigned long long)st);
        size_t rlo = 0, rhi = 0, glo = 0, ghi = 0;
        int r2 = ref_bounds_since(r, (uintptr_t)(mem + o), len, st, &rlo, &rhi);
        int g2 = nvn_dirty_bounds_since(r, mem + o, len, st, &glo, &ghi);
        CHECK(r2 == g2 && rlo == glo && rhi == ghi, "fuzz bounds_since t=%d o=%zu len=%zu", t, o, len);
    }

    // 4. GEN_UNPROT on one page in block 2 (pages 32..47), sibling clean, then re-stamp page 33 without lowering sgen[2].
    sgen_raise(r, 33, GEN_UNPROT);
    atomic_store_explicit(&r->gen[33], GEN_UNPROT, memory_order_release);
    sgen_raise(r, 35, GEN_UNPROT);
    atomic_store_explicit(&r->gen[35], GEN_UNPROT, memory_order_release);
    uint64_t st_after_unprot = nvn_dirty_now();
    CHECK(atomic_load(&r->sgen[33 >> 4]) == GEN_UNPROT, "sgen raised to GEN_UNPROT");
    verify_all_subspans(r, mem, np, st_after_unprot);
    verify_all_subspans(r, mem, np, GEN_UNPROT);
    // Re-protect page 33 only (leaves page 35 at GEN_UNPROT and sgen[2] at GEN_UNPROT).
    stamp_page(r, 33);
    CHECK(atomic_load(&r->sgen[33 >> 4]) == GEN_UNPROT, "sgen stays monotonic on single-page re-protect");
    verify_all_subspans(r, mem, np, nvn_dirty_now());
    // Also clear page 35 so gen[] has no GEN_UNPROT, sgen[2] still GEN_UNPROT: equivalence still holds.
    stamp_page(r, 35);
    uint64_t st_clean_after = nvn_dirty_now();
    CHECK(atomic_load(&r->sgen[33 >> 4]) == GEN_UNPROT, "sgen stays monotonic until range reset");
    verify_all_subspans(r, mem, np, st_clean_after);

    // 5. Real mprotect + prep_write path + OOM sgen==NULL fallback.
    nvn_dirty_protect(mem + 16 * pg, 20 * pg);
    uint64_t st_prot = nvn_dirty_now();
    CHECK(nvn_dirty_since_span(r, mem + 16 * pg, 20 * pg, st_prot) == 0, "protected span is clean");
    prep_write(mem + 18 * pg, pg);
    CHECK(nvn_dirty_since_span(r, mem + 16 * pg, 20 * pg, st_prot) == 1, "prep_write dirties span");
    size_t blo = 0, bhi = 0;
    CHECK(nvn_dirty_bounds_since(r, mem + 16 * pg, 20 * pg, st_prot, &blo, &bhi) == 1 && blo == 2 * pg && bhi == 3 * pg,
          "prep_write bounds_since exact (%zu, %zu)", blo, bhi);

    // 5b. Real SIGSEGV write-fault -> on_fault -> stamp_page -> sgen_raise path.
    struct sigaction sa = {0}, old_sa = {0};
    sa.sa_sigaction = fault_sig_handler;
    sa.sa_flags = SA_SIGINFO;
    sigaction(SIGSEGV, &sa, &old_sa);
    uint64_t st_flt = nvn_dirty_now();
    mem[33 * pg + 7] = 0x5a;
    sigaction(SIGSEGV, &old_sa, NULL);
    CHECK(nvn_dirty_since_span(r, mem + 32 * pg, 4 * pg, st_flt) == 1, "real write fault dirties via sgen");
    CHECK(atomic_load(&r->sgen[33 >> 4]) > st_flt, "real write fault raised sgen[2]");

    _Atomic uint64_t *saved_sgen = r->sgen;
    r->sgen = NULL;
    verify_all_subspans(r, mem, np, st_prot);
    verify_all_subspans(r, mem, np, st_clean_after);
    r->sgen = saved_sgen;

    // 6. Retire and re-register: smaller/equal (memset branch) then larger (calloc branch).
    nvn_dirty_remove_range(mem);
    nvn_dirty_add_range(mem, 40 * pg);   // cap >= 40: takes memset reset branch
    range_t *r2 = (range_t *)nvn_dirty_span(mem, 40 * pg);
    CHECK(r2 == r && r2->sgen != NULL, "slot reused with memset reset");
    for (size_t b = 0; b < ((40 + 15) >> 4); b++) CHECK(atomic_load(&r2->sgen[b]) == 0, "sgen[%zu] zeroed on reuse", b);
    uint64_t st_re = nvn_dirty_now();
    verify_all_subspans(r2, mem, 40, st_re);
    verify_all_subspans(r2, mem, 40, 0);   // born > 0 -> all dirty for stamp 0, matching reference

    nvn_dirty_remove_range(mem);
    g_retained_old_arrays[0] = (void *)r->state;
    g_retained_old_arrays[1] = (void *)r->gen;
    g_retained_old_arrays[2] = (void *)r->sgen;
    g_retained_old_arrays[3] = (void *)r->ever;
    uint8_t *mem_big = mmap(NULL, 128 * pg, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(mem_big != MAP_FAILED, "mmap big failed");
    if (mem_big != MAP_FAILED) {
        nvn_dirty_add_range(mem_big, 128 * pg);   // cap < 128: takes calloc reallocation branch
        range_t *r3 = (range_t *)nvn_dirty_span(mem_big, 128 * pg);
        CHECK(r3 == r && r3->sgen != NULL, "slot grown with calloc");
        for (size_t b = 0; b < ((128 + 15) >> 4); b++) CHECK(atomic_load(&r3->sgen[b]) == 0, "grown sgen[%zu] zeroed", b);
        stamp_page(r3, 127);
        uint64_t st_b = nvn_dirty_now();
        verify_all_subspans(r3, mem_big, 128, st_re);
        verify_all_subspans(r3, mem_big, 128, st_b);

        // 7. Concurrent sgen_raise monotonicity stress test on block 0.
        pthread_t th[4];
        raise_arg_t args[4] = {
            {r3, 0, 1000000ull, 2000},
            {r3, 3, 2000000ull, 2000},
            {r3, 7, 1500000ull, 2000},
            {r3, 15, 2500000ull, 2000},
        };
        for (int i = 0; i < 4; i++) pthread_create(&th[i], NULL, raise_worker, &args[i]);
        for (int i = 0; i < 4; i++) pthread_join(th[i], NULL);
        CHECK(atomic_load(&r3->sgen[0]) == 2501999ull, "concurrent sgen_raise kept max (got %llu)", (unsigned long long)atomic_load(&r3->sgen[0]));

        nvn_dirty_remove_range(mem_big);
        munmap(mem_big, 128 * pg);
    }

    munmap(mem, sz);
    printf("t_nvn_dirty_sgen: %d failures\n", fails);
    return fails != 0;
}
