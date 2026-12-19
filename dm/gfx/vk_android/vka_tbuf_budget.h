// The buffer textures' sampled-image copies' (vka_tbuf.c timg) budget and eviction choice, free of Vulkan so the
// Linux unit test (dm/host/tests/t_android_tbuf_budget.c) can check it. A soft byte budget, not a hard cap on making
// one: a working set larger than the budget stays (evicting it would re-copy it every frame), and the hard ceiling
// is the NIMG slot count in vka_tbuf.c. Eviction is least recently used first and never takes an entry used
// within the last VKTB_MIN_AGE frames unless the caller allows the working set (the hard slot-exhaustion fallback).
#ifndef VKA_TBUF_BUDGET_H
#define VKA_TBUF_BUDGET_H
#include <stdint.h>

#define VKTB_MIB (1ull << 20)
#define VKTB_8GB (8704ULL << 20)   // the 8 GB class (<= 8.5 GiB), as vka_texlimit.h's VKTL_8GB
#define VKTB_6GB (6144ULL << 20)   // the low-RAM boundary below the 8 GB class
enum { VKTB_MIN_AGE = 30, VKTB_PRUNE_HIGH = 6144, VKTB_PRUNE_LOW = 5632, VKTB_PRUNE_MAX = 64 };        // entries used within this many frames are the working set: cur_frame - last < 30
// (30, not 3: a live pool-sampled timg's PFB readback can lag its last-frame stamp by several frames, and a
// working set over the soft budget must not be evicted-and-recopied every ~2 s; idle entries still go within
// ~1 s at 30 fps, and vka_tex_prepare touches PFB-live ids before the prune regardless of age)
// Slot-count prune (vka_tbuf_prune_idle): when the live slot count exceeds VKTB_PRUNE_HIGH, evict idle
// (age >= VKTB_MIN_AGE) entries toward VKTB_PRUNE_LOW, at most VKTB_PRUNE_MAX per frame (no frame hitch).
// The soft budget for the cached timg copies: 192 MiB at or below the 6 GB class (low-RAM devices unchanged),
// 256 MiB on the 8 GB class (the working set it was measured at ~196 MiB thrashed at 192: evict-and-recopy
// entries used every 2-3 frames), 384 MiB above it (0 = unknown: the larger)
static inline uint64_t vktb_budget_bytes(uint64_t mem_total) {
    if (!mem_total) return 384ULL << 20;
    if (mem_total <= VKTB_6GB) return 192ULL << 20;
    return mem_total <= VKTB_8GB ? 256ULL << 20 : 384ULL << 20;
}
// An explicit soft budget (DM_VK_TBUF_BUDGET_MB, MiB) as bytes; <= 0 means auto (the caller then reads the
// RAM-class budget above). No clamping beyond the int->uint64 widening: the budget is soft (a working set
// past it stays), so an extreme value only ever under- or over-evicts idle copies, never the working set.
static inline uint64_t vktb_budget_override_mb(int mb) {
    return mb > 0 ? (uint64_t)(uint32_t)mb * VKTB_MIB : 0;
}
// The best victim among n entries (lasts[i] = the frame each was last copied/used, 0 = never: evicted first;
// bytes[i] = its allocation, 0 = an empty slot, skipped), or -1 when none may go. Entries used within
// min_age frames (last >= cur_frame, or cur_frame - last < min_age) are skipped when min_age > 0.
// Oldest last wins; ties go to the larger entry.
static inline int vktb_pick_victim_min_age(const uint64_t *lasts, const uint64_t *bytes, int n, uint64_t cur_frame, uint64_t min_age) {
    if (!lasts || !bytes || n <= 0) return -1;
    int best = -1;
    for (int i = 0; i < n; i++) {
        if (!bytes[i]) continue;   // an empty slot
        if (min_age && lasts[i] && (lasts[i] >= cur_frame || (cur_frame > lasts[i] && cur_frame - lasts[i] < min_age))) continue;
        if (best < 0 || lasts[i] < lasts[best] || (lasts[i] == lasts[best] && bytes[i] > bytes[best])) best = i;
    }
    return best;
}
static inline int vktb_pick_victim(const uint64_t *lasts, const uint64_t *bytes, int n, uint64_t cur_frame, int allow_ws) {
    return vktb_pick_victim_min_age(lasts, bytes, n, cur_frame, allow_ws ? 0 : (uint64_t)VKTB_MIN_AGE);
}
// Tiered victim at slot exhaustion (img_make, NIMG full): prefer an entry unused for at least 2 frames
// (age >= 2, silent under the conditional generation bumps), then age >= 1, and only then the current
// working set (age 0).
static inline int vktb_pick_victim_tiered(const uint64_t *lasts, const uint64_t *bytes, int n, uint64_t cur_frame) {
    int v = vktb_pick_victim_min_age(lasts, bytes, n, cur_frame, 2);
    if (v < 0) v = vktb_pick_victim_min_age(lasts, bytes, n, cur_frame, 1);
    if (v < 0) v = vktb_pick_victim_min_age(lasts, bytes, n, cur_frame, 0);
    return v;
}
// Idle slot prune: 0 below the high-water mark, else the number of entries to evict this pass
// (down toward VKTB_PRUNE_LOW, capped at VKTB_PRUNE_MAX per frame).
static inline int vktb_prune_count(int live) {
    if (live <= VKTB_PRUNE_HIGH) return 0;
    int n = live - VKTB_PRUNE_LOW;
    return n > VKTB_PRUNE_MAX ? VKTB_PRUNE_MAX : n;
}
#endif
