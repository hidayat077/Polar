// Host unit test for dm/gfx/vk_android/vka_dirty_filter.h:
// sort, coalesce overlapping/adjacent ranges, drop empty ranges, and O(log n) overlap equivalence vs linear scan.
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include "../../gfx/vk_android/vka_dirty_filter.h"

static int ref_overlaps(const nvn_dirty_range *r, int n, uintptr_t ilo, uintptr_t ihi) {
    if (ihi <= ilo) return 0;
    for (int i = 0; i < n; i++)
        if (r[i].hi > r[i].lo && ilo < r[i].hi && ihi > r[i].lo) return 1;
    return 0;
}

static uint64_t rng(uint64_t *s) {
    uint64_t x = *s;
    x ^= x >> 12; x ^= x << 25; x ^= x >> 27;
    *s = x;
    return x * 0x2545F4914F6CDD1Dull;
}

int main(void) {
    // 1. Empty / NULL
    assert(vka_df_sort_coalesce(NULL, 0) == 0);
    nvn_dirty_range empty[2] = {{10, 10}, {20, 5}};
    assert(vka_df_sort_coalesce(empty, 2) == 0);
    assert(vka_df_overlaps(empty, 0, 0, 100) == 0);

    // 2. Single range
    nvn_dirty_range one[1] = {{100, 200}};
    assert(vka_df_sort_coalesce(one, 1) == 1);
    assert(vka_df_overlaps(one, 1, 50, 100) == 0);
    assert(vka_df_overlaps(one, 1, 200, 250) == 0);
    assert(vka_df_overlaps(one, 1, 99, 101) == 1);
    assert(vka_df_overlaps(one, 1, 199, 201) == 1);
    assert(vka_df_overlaps(one, 1, 120, 180) == 1);
    assert(vka_df_overlaps(one, 1, 50, 250) == 1);
    assert(vka_df_overlaps(one, 1, 150, 150) == 0);

    // 3. Unsorted, overlapping, adjacent, nested, disjoint
    nvn_dirty_range rs[] = {
        {500, 600}, {100, 150}, {150, 200}, {120, 180}, {300, 400},
        {320, 350}, {50, 50}, {600, 700}, {800, 900}, {UINTPTR_MAX - 10, UINTPTR_MAX}
    };
    int orig_n = (int)(sizeof rs / sizeof rs[0]);
    nvn_dirty_range copy[16];
    for (int i = 0; i < orig_n; i++) copy[i] = rs[i];
    int m = vka_df_sort_coalesce(rs, orig_n);
    assert(m == 5);
    assert(rs[0].lo == 100 && rs[0].hi == 200);
    assert(rs[1].lo == 300 && rs[1].hi == 400);
    assert(rs[2].lo == 500 && rs[2].hi == 700);
    assert(rs[3].lo == 800 && rs[3].hi == 900);
    assert(rs[4].lo == UINTPTR_MAX - 10 && rs[4].hi == UINTPTR_MAX);
    // Verify disjointness & sorting
    for (int i = 1; i < m; i++) assert(rs[i].lo > rs[i - 1].hi);
    // Gap and edge checks
    assert(vka_df_overlaps(rs, m, 200, 300) == 0);
    assert(vka_df_overlaps(rs, m, 400, 500) == 0);
    assert(vka_df_overlaps(rs, m, 700, 800) == 0);
    assert(vka_df_overlaps(rs, m, 699, 701) == 1);
    assert(vka_df_overlaps(rs, m, UINTPTR_MAX - 1, UINTPTR_MAX) == 1);
    // Equivalence on all original edges
    for (int i = 0; i < orig_n; i++) {
        assert(vka_df_overlaps(rs, m, copy[i].lo, copy[i].hi) == ref_overlaps(copy, orig_n, copy[i].lo, copy[i].hi));
    }

    // 4. Randomized stress (exercises heapsort path n > 24 and binary search)
    uint64_t seed = 0x123456789abcdef0ull;
    nvn_dirty_range raw[512], merged[512];
    for (int trial = 0; trial < 50; trial++) {
        int n = (trial == 0) ? 25 : (int)(rng(&seed) % 512u) + 1;
        for (int i = 0; i < n; i++) {
            uintptr_t a = (uintptr_t)(rng(&seed) % 4096u) * 64u;
            uintptr_t len = (uintptr_t)(rng(&seed) % 16u) * 64u;
            raw[i] = (nvn_dirty_range){a, a + len};
            merged[i] = raw[i];
        }
        int mn = vka_df_sort_coalesce(merged, n);
        for (int i = 1; i < mn; i++) assert(merged[i].lo > merged[i - 1].hi);
        for (int q = 0; q < 200; q++) {
            uintptr_t qa = (uintptr_t)(rng(&seed) % 4500u) * 64u;
            uintptr_t ql = (uintptr_t)(rng(&seed) % 20u) * 64u;
            assert(vka_df_overlaps(merged, mn, qa, qa + ql) == ref_overlaps(raw, n, qa, qa + ql));
        }
    }

    // 5. Band filtering helper (disjoint dirty ranges inside outer [win_lo, win_hi) skip clean middle bands)
    {
        uintptr_t base = 0x10000000u;
        nvn_dirty_range dr[2] = {{base + 0x0000, base + 0x4000}, {base + 0x30000, base + 0x34000}};
        // Outer window covers [0, 0x34000)
        assert(vka_df_band_dirty(dr, 2, base, 0x0000, 0x10000, 0, 0x34000, 0) == 1);     // hits first range
        assert(vka_df_band_dirty(dr, 2, base, 0x10000, 0x10000, 0, 0x34000, 0) == 0);    // clean gap!
        assert(vka_df_band_dirty(dr, 2, base, 0x20000, 0x10000, 0, 0x34000, 0) == 0);    // clean gap!
        assert(vka_df_band_dirty(dr, 2, base, 0x30000, 0x10000, 0, 0x34000, 0) == 1);    // hits second range
        assert(vka_df_band_dirty(dr, 2, base, 0x40000, 0x10000, 0, 0x34000, 0) == 0);    // outside window
        assert(vka_df_band_dirty(dr, 2, base, 0x10000, 0x10000, 0, 0x34000, 1) == 1);    // force_range overrides
        assert(vka_df_band_dirty(NULL, 0, base, 0x10000, 0x10000, 0, 0x34000, 0) == 2);  // fallback to nvn_dirty_since_span
        assert(vka_df_band_dirty(dr, 2, base, 0x10000, 0, 0, 0x34000, 0) == 0);          // empty band
        assert(vka_df_band_dirty(dr, 2, UINTPTR_MAX - 0x2000, 0x1000, 0x4000, 0, 0x10000, 0) == 2); // overflow fallback
        assert(vka_df_bands_worth(0, 1024) == 0);
        assert(vka_df_bands_worth(1024, 1024) == 0);
        assert(vka_df_bands_worth(2048, 1024) == 0);
        assert(vka_df_bands_worth(256, 1024) == 1);
    }

    // 6. fault_run radius policy: placed KGSL & high-map fallback keep full radius; anonymous uses bounded radius
    {
        assert(nvn_dirty_fault_run_pages(0, 0, 256, 16) == 16);   // anonymous: 64 KiB
        assert(nvn_dirty_fault_run_pages(1, 0, 256, 16) == 256);  // placed KGSL: 1024 KiB
        assert(nvn_dirty_fault_run_pages(2, 0, 256, 16) == 256);  // overlapping placed refcount: 1024 KiB
        assert(nvn_dirty_fault_run_pages(0, 1, 256, 16) == 256);  // high maps guard: 1024 KiB
        assert(nvn_dirty_fault_run_pages(0, 0, 256, 0) == 256);   // anon=0: use placed radius
        assert(nvn_dirty_fault_run_pages(0, 0, 8, 16) == 8);      // anon never exceeds placed radius
    }

    puts("t_android_dirty_filter: PASS");
    return 0;
}
