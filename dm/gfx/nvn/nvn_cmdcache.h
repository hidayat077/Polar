// Pooled cached (anonymous) NVN command-memory segments with exact interval-trimming reclamation (hle_nvn.c, Batch 8D).
// Used when the Vulkan device's placed/exported memory reads are slow (WC/uncached on KGSL/Turnip): command records are
// recorded into cached host RAM instead, while the guest grant range stays tracked for exact reclaim on re-grant.
// Pure header-only helpers, called under the caller's mutex; allocation failure returns NULL (caller falls back to guest RAM).
#pragma once
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

enum {
    NVN_CMDCACHE_MIN_ALLOC = 4096u,        // 4 KiB minimum bucket
    NVN_CMDCACHE_MAX_SEG = 16u << 20,      // 16 MiB max single cached grant
    NVN_CMDCACHE_CAP = 128u << 20,         // 128 MiB total pool cap
};

typedef struct {
    uint8_t *raw;            // malloc'd base (16-byte aligned)
    size_t alloc_n;          // power-of-2 bucket size >= grant_n + pad, min 4096
    uint8_t *base;           // raw + pad (pad = org_lo & 7, matching guest alignment)
    size_t grant_n;          // exact guest grant n
    uintptr_t org_lo, org_hi;   // original guest grant [pl->mem+off, pl->mem+off+n)
    uintptr_t live_lo, live_hi; // remaining un-overwritten guest range, [org_lo, org_hi) at take
    uint64_t free_seq;       // monotonic counter when marked free (oldest-first FIFO reuse)
    uint64_t free_fence;     // fence that must complete before reuse (0 = immediately reusable)
    uint8_t busy;            // 1 = live, 0 = free in pool
} nvn_cmdseg_t;

typedef struct {
    nvn_cmdseg_t *segs;
    int n, cap;
    uint64_t bytes, free_seq;
} nvn_cmdcache_t;

// Rounds need up to the next power of two >= 4096; 0 when need exceeds the single-grant cap
static inline size_t nvn_cmdcache_bucket(size_t need) {
    if (need > NVN_CMDCACHE_MAX_SEG) return 0;
    size_t b = NVN_CMDCACHE_MIN_ALLOC;
    while (b < need) {
        if (b > (SIZE_MAX >> 1)) return 0;
        b <<= 1;
    }
    return b;
}

// Trims a segment's live guest range by [lo, hi): full cover frees it (returns 1); a left/right overlap trims that side
// (returns 0); a strict interior sub-range (e.g. SMBW display list) leaves the surrounding live range untouched (returns 0)
static inline int nvn_cmdcache_trim(nvn_cmdseg_t *s, uintptr_t lo, uintptr_t hi) {
    if (!s->busy || hi <= s->live_lo || lo >= s->live_hi) return 0;
    if (lo <= s->live_lo && hi >= s->live_hi) { s->live_lo = s->live_hi = 0; s->busy = 0; return 1; }
    if (lo <= s->live_lo && hi > s->live_lo) { s->live_lo = hi; return 0; }
    if (lo < s->live_hi && hi >= s->live_hi) { s->live_hi = lo; return 0; }
    return 0;
}

static inline void nvn_cmdcache_release_at(nvn_cmdcache_t *c, uintptr_t lo, uintptr_t hi, uint64_t free_fence) {
    for (int i = 0; i < c->n; i++)
        if (nvn_cmdcache_trim(&c->segs[i], lo, hi)) {
            c->segs[i].free_seq = ++c->free_seq;
            c->segs[i].free_fence = free_fence;
        }
}
static inline void nvn_cmdcache_release(nvn_cmdcache_t *c, uintptr_t lo, uintptr_t hi) {
    nvn_cmdcache_release_at(c, lo, hi, 0);
}

// Takes a cached segment for guest grant [org_lo, org_lo + n): reuses the oldest free segment of the same bucket (FIFO)
// whose quarantine fence has completed (done_fence >= free_fence), else allocates one while within NVN_CMDCACHE_CAP;
// NULL when oversized or the cap is reached (caller falls back to guest)
static inline uint8_t *nvn_cmdcache_take_at(nvn_cmdcache_t *c, uintptr_t org_lo, size_t n, uint64_t done_fence) {
    if (!n) return NULL;
    size_t pad = (size_t)(org_lo & 7u);
    if (n > NVN_CMDCACHE_MAX_SEG - pad) return NULL;
    size_t need = n + pad;
    size_t alloc_n = nvn_cmdcache_bucket(need);
    if (!alloc_n) return NULL;
    nvn_cmdseg_t *best = NULL;
    for (int i = 0; i < c->n; i++) {
        nvn_cmdseg_t *s = &c->segs[i];
        if (!s->busy && s->alloc_n == alloc_n && done_fence >= s->free_fence && (!best || s->free_seq < best->free_seq)) best = s;
    }
    if (!best) {
        if (c->bytes > (uint64_t)NVN_CMDCACHE_CAP - alloc_n) return NULL;
        uint8_t *raw = (uint8_t *)malloc(alloc_n);
        if (!raw) return NULL;
        if (c->n == c->cap) {
            int nc = c->cap ? c->cap * 2 : 32;
            nvn_cmdseg_t *ns = (nvn_cmdseg_t *)realloc(c->segs, sizeof *ns * (size_t)nc);
            if (!ns) { free(raw); return NULL; }
            c->segs = ns; c->cap = nc;
        }
        best = &c->segs[c->n++];
        best->raw = raw; best->alloc_n = alloc_n;
        c->bytes += alloc_n;
    }
    best->base = best->raw + pad;
    best->grant_n = n;
    best->org_lo = org_lo; best->org_hi = org_lo + n;
    best->live_lo = org_lo; best->live_hi = org_lo + n;
    best->free_seq = 0;
    best->free_fence = 0;
    best->busy = 1;
    return best->base;
}
static inline uint8_t *nvn_cmdcache_take(nvn_cmdcache_t *c, uintptr_t org_lo, size_t n) {
    return nvn_cmdcache_take_at(c, org_lo, n, UINT64_MAX);
}

// Maps (begin, cur) inside a live cached segment back to its guest origin range [lo, hi); 0 if not in the cache
static inline int nvn_cmdcache_origin(const nvn_cmdcache_t *c, uintptr_t cur, const uint8_t *begin, const uint8_t *end, uintptr_t *out_lo, uintptr_t *out_hi) {
    for (int i = 0; i < c->n; i++) {
        const nvn_cmdseg_t *s = &c->segs[i];
        uintptr_t b = (uintptr_t)s->base;
        if (!s->busy || cur < b || end != s->base + s->grant_n) continue;
        uintptr_t off_lo = (begin && (uintptr_t)begin >= b && (uintptr_t)begin <= cur) ? (uintptr_t)begin - b : cur - b;
        uintptr_t off_hi = (cur - b) + 16u;
        if (off_hi > s->grant_n) off_hi = s->grant_n;
        *out_lo = s->org_lo + off_lo;
        *out_hi = s->org_lo + off_hi;
        return 1;
    }
    return 0;
}
