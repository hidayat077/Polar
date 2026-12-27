// Pure-C helpers for Android frame capture slimming (CAP_ZLIB) and replay pool-diff diagnostics
// (Milestone 4: DM_NVN_CAPTURE_SLIM=1, nxreplay --diff-pools <out.tsv>).
// Kept Vulkan-free so Linux host tests (dm/host/tests/t_android_cap_slim.c) verify them under ASan/UBSan.
#pragma once
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <zlib.h>

enum {
    VKA_CAP_DIFF_LIVE_ONLY = 1,
    VKA_CAP_DIFF_REP_ONLY = 2,
    VKA_CAP_DIFF_BOTH = 3,
    VKA_CAP_DIFF_MAX_RUNS = 4096,
    VKA_CAP_SLIM_MIN_BYTES = 4096,
    VKA_CAP_SLIM_MAX_BYTES = (64u << 20), // bounded 64 MiB cap per chunk for 8 GB RAM safety
};

typedef struct {
    uint32_t region;
    uint32_t kind;
    uint64_t addr_lo;
    uint64_t addr_hi;
    char owner[96];
} vka_cap_diff_run;

static inline const char *vka_cap_diff_kind_name(uint32_t k) {
    return k == VKA_CAP_DIFF_LIVE_ONLY ? "live_only" : k == VKA_CAP_DIFF_REP_ONLY ? "rep_only" : "both";
}

static inline void vka_cap_diff_push(vka_cap_diff_run *runs, int *nruns, int max_runs,
                                     uint32_t region, uint64_t addr_lo, uint64_t len, uint32_t kind) {
    if (!runs || !nruns || !len) return;
    uint64_t addr_hi = addr_lo + len;
    if (*nruns > 0) {
        vka_cap_diff_run *prev = &runs[*nruns - 1];
        if (prev->region == region && prev->kind == kind && prev->addr_hi == addr_lo) {
            prev->addr_hi = addr_hi;
            return;
        }
    }
    if (*nruns < max_runs) {
        vka_cap_diff_run *cur = &runs[(*nruns)++];
        cur->region = region;
        cur->kind = kind;
        cur->addr_lo = addr_lo;
        cur->addr_hi = addr_hi;
        cur->owner[0] = 0;
    }
}

static inline int vka_cap_diff_cmp_desc(const void *a, const void *b) {
    const vka_cap_diff_run *ra = (const vka_cap_diff_run *)a;
    const vka_cap_diff_run *rb = (const vka_cap_diff_run *)b;
    uint64_t sa = ra->addr_hi > ra->addr_lo ? ra->addr_hi - ra->addr_lo : 0;
    uint64_t sb = rb->addr_hi > rb->addr_lo ? rb->addr_hi - rb->addr_lo : 0;
    return sa < sb ? 1 : (sa > sb ? -1 : 0);
}

static inline void vka_cap_diff_sort_desc(vka_cap_diff_run *runs, int nruns) {
    if (runs && nruns > 1) qsort(runs, (size_t)nruns, sizeof *runs, vka_cap_diff_cmp_desc);
}

static inline size_t vka_cap_diff_format_tsv(const vka_cap_diff_run *runs, int nruns, char *out, size_t cap) {
    if (!out || !cap) return 0;
    size_t o = (size_t)snprintf(out, cap, "region\taddr_lo\taddr_hi\tbytes\tkind\towner\n");
    for (int i = 0; i < nruns && o + 32 < cap; i++) {
        const vka_cap_diff_run *r = &runs[i];
        uint64_t bytes = r->addr_hi > r->addr_lo ? r->addr_hi - r->addr_lo : 0;
        int w = snprintf(out + o, cap - o, "%u\t0x%llx\t0x%llx\t%llu\t%s\t%s\n",
            r->region, (unsigned long long)r->addr_lo, (unsigned long long)r->addr_hi,
            (unsigned long long)bytes, vka_cap_diff_kind_name(r->kind),
            r->owner[0] ? r->owner : "pool");
        if (w < 0) break;
        if ((size_t)w >= cap - o) { o = cap - 1; break; }
        o += (size_t)w;
    }
    out[o] = 0;
    return o;
}

// Compresses src[0..raw_len) with zlib level 1 (Z_BEST_SPEED) if it shrinks below 95% of raw_len.
// Returns malloc'd buffer + *out_stored on success, or NULL if caller should store CAP_RAW.
static inline uint8_t *vka_cap_slim_compress(const void *src, size_t raw_len, size_t *out_stored) {
    if (!src || !out_stored || raw_len < VKA_CAP_SLIM_MIN_BYTES || raw_len > VKA_CAP_SLIM_MAX_BYTES)
        return NULL;
    uLongf cap = compressBound((uLong)raw_len);
    uint8_t *dst = (uint8_t *)malloc((size_t)cap);
    if (!dst) return NULL;
    uLongf zn = cap;
    if (compress2(dst, &zn, (const Bytef *)src, (uLong)raw_len, 1) != Z_OK || (size_t)zn >= (raw_len * 19u) / 20u) {
        free(dst);
        return NULL;
    }
    *out_stored = (size_t)zn;
    return dst;
}

static inline int vka_cap_slim_decompress(const void *src, size_t stored_len, void *dst, size_t raw_len) {
    if (!src || !dst) return 0;
    uLongf dn = (uLongf)raw_len;
    return uncompress((Bytef *)dst, &dn, (const Bytef *)src, (uLong)stored_len) == Z_OK && (size_t)dn == raw_len;
}
