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
#endif
