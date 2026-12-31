// One-shot deduplicated graphics audit for NVN -> Vulkan (Milestone 3: DM_VK_AUDIT=1).
// Pure-C hash-table core so Linux host tests (dm/host/tests/t_android_audit.c) exercise
// signature hashing, deduplication, and overflow bounds directly under ASan/UBSan.
#pragma once
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdatomic.h>

enum {
    VKA_AUDIT_CLASS_MISMATCH = 0,
    VKA_AUDIT_UNWRITTEN_SAMPLE = 1,
    VKA_AUDIT_NULL_BINDING = 2,
    VKA_AUDIT_FOUT_MASK_MISMATCH = 3,
    VKA_AUDIT_FEEDBACK_HAZARD = 4,
    VKA_AUDIT_SHADER_FALLBACK = 5,
    VKA_AUDIT_DEPTH_STATE_ODD = 6,
    VKA_AUDIT_BARRIER_SUSPECT = 7,
    VKA_AUDIT_TBDR_DISCARD_HAZARD = 8,
    VKA_AUDIT_SYNC_RAW_SUSPECT = 9,
    VKA_AUDIT_ALIAS_HAZARD = 10,
    VKA_AUDIT_INFLIGHT_CPU_WRITE = 11,
    VKA_AUDIT_CAT_COUNT = 12,
};

enum {
    VKA_AUDIT_SLOTS = 4096, // 4096 * 8 bytes = 32 KiB (lazy-allocated only when DM_VK_AUDIT=1)
    VKA_AUDIT_CAT_LOG_CAP = 16, // per-category log cap under DM_VK_AUDIT=1 (DM_VK_AUDIT=2 logs all)
};

static inline const char *vka_audit_cat_name(int cat) {
    static const char *const names[VKA_AUDIT_CAT_COUNT] = {
        "CLASS_MISMATCH",
        "UNWRITTEN_SAMPLE",
        "NULL_BINDING",
        "FOUT_MASK_MISMATCH",
        "FEEDBACK_HAZARD",
        "SHADER_FALLBACK",
        "DEPTH_STATE_ODD",
        "BARRIER_SUSPECT",
        "TBDR_DISCARD_HAZARD",
        "SYNC_RAW_SUSPECT",
        "ALIAS_HAZARD",
        "INFLIGHT_CPU_WRITE",
    };
    return (cat >= 0 && cat < VKA_AUDIT_CAT_COUNT) ? names[cat] : "UNKNOWN";
}

// Pure-C range-overlap check for ALIAS_HAZARD (shared with host unit tests).
static inline int vka_audit_ranges_overlap(uint64_t a_lo, uint64_t a_hi, uint64_t b_lo, uint64_t b_hi) {
    if (a_hi <= a_lo || b_hi <= b_lo) return 0;
    return (a_lo < b_hi) && (b_lo < a_hi);
}

static inline uint64_t vka_audit_mix(uint64_t x) {
    x ^= x >> 30;
    x *= 0xbf58476d1ce4e5b9ull;
    x ^= x >> 27;
    x *= 0x94d049bb133111ebull;
    x ^= x >> 31;
    return x;
}

static inline uint64_t vka_audit_sig(int cat, uint64_t key, uint32_t binding, uint32_t fmt_a, uint32_t fmt_b) {
    uint64_t h = vka_audit_mix((uint64_t)(uint32_t)cat * 0x9e3779b97f4a7c15ull);
    h = vka_audit_mix(h ^ key);
    h = vka_audit_mix(h ^ (((uint64_t)binding << 32) | fmt_a));
    h = vka_audit_mix(h ^ (uint64_t)fmt_b);
    return h ? h : 1ull; // 0 reserved for empty slot
}

// Lock-free open-addressing insert into a power-of-two table.
// Returns 1 if sig was newly inserted (caller should log once), 0 if duplicate or table full.
static inline int vka_audit_insert(_Atomic uint64_t *slots, size_t nslots, uint64_t sig) {
    if (!slots || !nslots || (nslots & (nslots - 1)) != 0) return 0;
    if (!sig) sig = 1ull;
    size_t mask = nslots - 1;
    size_t idx = (size_t)sig & mask;
    for (size_t step = 0; step < nslots; step++) {
        size_t s = (idx + step) & mask;
        uint64_t cur = atomic_load_explicit(&slots[s], memory_order_relaxed);
        if (cur == sig) return 0;
        if (cur == 0) {
            uint64_t expect = 0;
            if (atomic_compare_exchange_strong_explicit(&slots[s], &expect, sig, memory_order_relaxed, memory_order_relaxed))
                return 1;
            if (expect == sig) return 0;
        }
    }
    return 0;
}

// Per-category hit counter and log-cap gate (pure-C, shared with host tests).
// Always increments cat_counts[cat]. Returns 1 if this hit should be logged (all hits when verbose != 0,
// or first VKA_AUDIT_CAT_LOG_CAP hits otherwise). Sets *out_cap_hit = 1 on the exact hit that reaches the cap.
static inline int vka_audit_cat_should_log(_Atomic uint32_t *cat_counts, int cat, int verbose, int *out_cap_hit) {
    if (out_cap_hit) *out_cap_hit = 0;
    if (!cat_counts || cat < 0 || cat >= VKA_AUDIT_CAT_COUNT) return 1;
    uint32_t prev = atomic_fetch_add_explicit(&cat_counts[cat], 1u, memory_order_relaxed);
    if (verbose) return 1;
    if (prev + 1u == (uint32_t)VKA_AUDIT_CAT_LOG_CAP && out_cap_hit) *out_cap_hit = 1;
    return prev < (uint32_t)VKA_AUDIT_CAT_LOG_CAP;
}

// Format a compact 1-line summary of non-zero audit category totals. Writes "" when total == 0.
static inline size_t vka_audit_format_summary(const uint32_t counts[VKA_AUDIT_CAT_COUNT], char *out, size_t cap) {
    if (!out || !cap) return 0;
    out[0] = 0;
    uint64_t total = 0;
    for (int i = 0; i < VKA_AUDIT_CAT_COUNT; i++) total += counts[i];
    if (!total) return 0;
    size_t o = (size_t)snprintf(out, cap, "audit summary: %llu unique (", (unsigned long long)total);
    int first = 1;
    for (int i = 0; i < VKA_AUDIT_CAT_COUNT && o + 4 < cap; i++) {
        if (!counts[i]) continue;
        int w = snprintf(out + o, cap - o, "%s%s=%u", first ? "" : ", ", vka_audit_cat_name(i), counts[i]);
        if (w < 0) break;
        o += (size_t)w < cap - o ? (size_t)w : cap - o - 1;
        first = 0;
    }
    if (o + 1 < cap) { out[o++] = ')'; out[o] = 0; }
    return o;
}
