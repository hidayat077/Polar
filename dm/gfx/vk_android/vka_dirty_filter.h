// Pure sort, coalesce, and O(log n) overlap lookup for nvn_dirty_range buffers (vka_tex.c vka_tex_prepare).
// Allocation-free and recursion-free; tested by dm/host/tests/t_android_dirty_filter.c.
#ifndef VKA_DIRTY_FILTER_H
#define VKA_DIRTY_FILTER_H
#include <stdint.h>
#include "../nvn/nvn_dirty.h"

static inline int vka_df_less(const nvn_dirty_range *a, const nvn_dirty_range *b) {
    return a->lo < b->lo || (a->lo == b->lo && a->hi < b->hi);
}

static inline void vka_df_sift_down(nvn_dirty_range *r, int root, int end) {
    while (root * 2 + 1 < end) {
        int child = root * 2 + 1;
        if (child + 1 < end && vka_df_less(&r[child], &r[child + 1])) child++;
        if (!vka_df_less(&r[root], &r[child])) break;
        nvn_dirty_range tmp = r[root];
        r[root] = r[child];
        r[child] = tmp;
        root = child;
    }
}

// Sorts r[0..n-1] by (lo, hi) and coalesces overlapping or adjacent [lo, hi) ranges in place.
// Drops empty ranges (hi <= lo). Returns the number of disjoint sorted ranges (0..n).
static inline int vka_df_sort_coalesce(nvn_dirty_range *r, int n) {
    if (!r || n <= 0) return 0;
    // Compact out any empty ranges first.
    int w = 0;
    for (int i = 0; i < n; i++) {
        if (r[i].hi > r[i].lo) r[w++] = r[i];
    }
    n = w;
    if (n <= 1) return n;
    if (n <= 24) {
        for (int i = 1; i < n; i++) {
            nvn_dirty_range key = r[i];
            int j = i - 1;
            while (j >= 0 && vka_df_less(&key, &r[j])) {
                r[j + 1] = r[j];
                j--;
            }
            r[j + 1] = key;
        }
    } else {
        // Iterative heapsort: guaranteed O(n log n), zero stack recursion, zero allocation.
        for (int start = n / 2 - 1; start >= 0; start--) vka_df_sift_down(r, start, n);
        for (int end = n - 1; end > 0; end--) {
            nvn_dirty_range tmp = r[0];
            r[0] = r[end];
            r[end] = tmp;
            vka_df_sift_down(r, 0, end);
        }
    }
    int m = 0;
    for (int i = 1; i < n; i++) {
        if (r[i].lo <= r[m].hi) {
            if (r[i].hi > r[m].hi) r[m].hi = r[i].hi;
        } else {
            r[++m] = r[i];
        }
    }
    return m + 1;
}

// Returns 1 if [ilo, ihi) overlaps any range in the sorted, disjoint array r[0..n-1].
static inline int vka_df_overlaps(const nvn_dirty_range *r, int n, uintptr_t ilo, uintptr_t ihi) {
    if (!r || n <= 0 || ihi <= ilo) return 0;
    if (ihi <= r[0].lo || ilo >= r[n - 1].hi) return 0;
    // Find first index with r[idx].hi > ilo.
    int lo = 0, hi = n;
    while (lo < hi) {
        int mid = lo + (hi - lo) / 2;
        if (r[mid].hi <= ilo) lo = mid + 1;
        else hi = mid;
    }
    return lo < n && r[lo].lo < ihi;
}

// Filters a band [band_lo, band_hi) against either the sorted, disjoint dirty ranges r[0..n-1]
// (when r && n > 0) or a caller-provided dirty-span check (returns 1 when dirty).
// Also checks outer [win_lo, win_hi) first for O(1) rejection.
// Pure band-eligibility check: returns 1 if band [addr, addr+len) may be dirty given
// byte-offset dirty window [off_lo, off_hi) and optional sorted dirty ranges dr[0..ndr-1].
// Returns 2 if caller must query nvn_dirty_since_span() (no dr[] supplied).
static inline int vka_df_band_dirty(const nvn_dirty_range *dr, int ndr,
                                    uintptr_t mem_base, uint64_t boff, uint64_t blen,
                                    uint64_t win_lo, uint64_t win_hi, int force_range) {
    if (!blen) return 0;
    uint64_t bend = boff + blen;
    if (bend < boff || bend <= win_lo || boff >= win_hi) return 0;
    if (force_range) return 1;
    if (dr && ndr > 0) {
        uintptr_t alo = mem_base + (uintptr_t)boff;
        uintptr_t ahi = alo + (uintptr_t)blen;
        if (ahi < alo) return 2;   // overflow: conservative fallback
        return vka_df_overlaps(dr, ndr, alo, ahi);
    }
    return 2;
}

// Returns 1 if partial band upload saves bytes compared with a full upload (strictly less than total_bytes).
static inline int vka_df_bands_worth(uint64_t dirty_bytes, uint64_t total_bytes) {
    return dirty_bytes > 0 && total_bytes > 0 && dirty_bytes < total_bytes;
}
#endif
