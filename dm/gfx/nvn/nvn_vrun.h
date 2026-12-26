// Dynamic sorted, disjoint, coalesced run table for NVN sparse virtual pools (hle_nvn.c, t_nvn_vrun.c).
// Runs [lo, hi) are kept sorted by lo:
// - mapped=1 merges overlapping or adjacent runs (prev.hi == lo or hi == next.lo).
// - mapped=0 punches out [lo, hi), splitting a run in two if needed and leaving adjacent runs untouched.
// Returns 0 on success (including no-ops), -1 if growing past max_runs (no existing run is dropped).
#ifndef NVN_VRUN_H
#define NVN_VRUN_H
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

enum { NVN_VRUN_MAX = 65536 };

typedef struct { uint64_t lo, hi; } nvn_vrun;
typedef struct { nvn_vrun *run; int n, cap; } nvn_vrun_tab;

typedef void (*nvn_vrun_cb)(void *ctx, uint64_t lo, uint64_t hi);

static inline void nvn_vrun_free(nvn_vrun_tab *t) {
    free(t->run);
    t->run = NULL;
    t->n = t->cap = 0;
}

static inline int nvn_vrun_grow(nvn_vrun_tab *t, int need, int max_runs) {
    if (need <= t->cap) return 1;
    if (need > max_runs) return 0;
    int nc = t->cap ? t->cap : 64;
    while (nc < need) nc = nc > max_runs / 2 ? max_runs : nc * 2;
    nvn_vrun *nr = (nvn_vrun *)realloc(t->run, (size_t)nc * sizeof *nr);
    if (!nr) return 0;
    t->run = nr;
    t->cap = nc;
    return 1;
}

// First index i in [0, n) with run[i].hi > x (strict=1) or run[i].hi >= x (strict=0).
static inline int nvn_vrun_lb_hi(const nvn_vrun *r, int n, uint64_t x, int strict) {
    int lo = 0, hi = n;
    while (lo < hi) {
        int m = lo + ((hi - lo) >> 1);
        if (strict ? (r[m].hi <= x) : (r[m].hi < x)) lo = m + 1;
        else hi = m;
    }
    return lo;
}

// First index i in [start, n) with run[i].lo >= x (strict=0) or run[i].lo > x (strict=1).
static inline int nvn_vrun_lb_lo(const nvn_vrun *r, int start, int n, uint64_t x, int strict) {
    int lo = start, hi = n;
    while (lo < hi) {
        int m = lo + ((hi - lo) >> 1);
        if (strict ? (r[m].lo <= x) : (r[m].lo < x)) lo = m + 1;
        else hi = m;
    }
    return lo;
}

static inline int nvn_vrun_contains(const nvn_vrun_tab *t, uint64_t o, uint64_t n) {
    if (!t->n) return 0;
    int i = nvn_vrun_lb_hi(t->run, t->n, o, 1);
    return i < t->n && o >= t->run[i].lo && o + n <= t->run[i].hi;
}

static inline int nvn_vrun_set(nvn_vrun_tab *t, uint64_t lo, uint64_t hi, int mapped,
                               int max_runs, nvn_vrun_cb on_del, nvn_vrun_cb on_add, void *ctx) {
    if (hi <= lo) return 0;
    if (max_runs <= 0) max_runs = NVN_VRUN_MAX;
    if (mapped) {
        int i0 = nvn_vrun_lb_hi(t->run, t->n, lo, 0);
        int i1 = nvn_vrun_lb_lo(t->run, i0, t->n, hi, 1);
        uint64_t mlo = lo, mhi = hi;
        if (i0 < i1) {
            if (t->run[i0].lo < mlo) mlo = t->run[i0].lo;
            if (t->run[i1 - 1].hi > mhi) mhi = t->run[i1 - 1].hi;
            if (i1 - i0 == 1 && mlo == t->run[i0].lo && mhi == t->run[i0].hi) return 0;
        }
        int new_n = t->n - (i1 - i0) + 1;
        if (new_n > max_runs) return -1;
        if (on_del) for (int k = i0; k < i1; k++) on_del(ctx, t->run[k].lo, t->run[k].hi);
        if (!nvn_vrun_grow(t, new_n, max_runs)) return -1;
        if (i1 != i0 + 1 && i1 < t->n)
            memmove(&t->run[i0 + 1], &t->run[i1], (size_t)(t->n - i1) * sizeof *t->run);
        t->run[i0] = (nvn_vrun){mlo, mhi};
        t->n = new_n;
        if (on_add) on_add(ctx, mlo, mhi);
        return 0;
    } else {
        int i0 = nvn_vrun_lb_hi(t->run, t->n, lo, 1);
        int i1 = nvn_vrun_lb_lo(t->run, i0, t->n, hi, 0);
        if (i0 == i1) return 0;
        uint64_t l_lo = t->run[i0].lo, r_hi = t->run[i1 - 1].hi;
        int has_l = l_lo < lo, has_r = r_hi > hi;
        int keep = has_l + has_r;
        int new_n = t->n - (i1 - i0) + keep;
        if (new_n > max_runs) return -1;
        if (on_del) for (int k = i0; k < i1; k++) on_del(ctx, t->run[k].lo, t->run[k].hi);
        if (keep > (i1 - i0) && !nvn_vrun_grow(t, new_n, max_runs)) return -1;
        if (i1 != i0 + keep && i1 < t->n)
            memmove(&t->run[i0 + keep], &t->run[i1], (size_t)(t->n - i1) * sizeof *t->run);
        int pos = i0;
        if (has_l) {
            t->run[pos++] = (nvn_vrun){l_lo, lo};
            if (on_add) on_add(ctx, l_lo, lo);
        }
        if (has_r) {
            t->run[pos++] = (nvn_vrun){hi, r_hi};
            if (on_add) on_add(ctx, hi, r_hi);
        }
        t->n = new_n;
        return 0;
    }
}

#endif
