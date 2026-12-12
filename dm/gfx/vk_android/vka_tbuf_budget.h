// The buffer textures' sampled-image copies' (vka_tbuf.c timg) budget and eviction choice, free of Vulkan so the
// Linux unit test (dm/host/tests/t_android_tbuf_budget.c) can check it. A soft byte budget, not a hard cap on making
// one: a working set larger than the budget stays (evicting it would re-copy it every frame), and the hard ceiling
// is the NIMG slot count in vka_tbuf.c. Eviction is least recently used first and never takes an entry used in the
// current or the previous frame unless the caller allows the working set (the hard slot-exhaustion fallback).
#ifndef VKA_TBUF_BUDGET_H
#define VKA_TBUF_BUDGET_H
#include <stdint.h>

#define VKTB_MIB (1ull << 20)
#define VKTB_8GB (8704ULL << 20)   // the 8 GB class (<= 8.5 GiB), as vka_texlimit.h's VKTL_8GB
enum { VKTB_MIN_AGE = 2 };         // entries used within this many frames are the working set: cur_frame - last < 2
// The soft budget for the cached timg copies: 192 MiB on the 8 GB class, 384 MiB above it (0 = unknown: the larger)
static inline uint64_t vktb_budget_bytes(uint64_t mem_total) {
    return mem_total && mem_total <= VKTB_8GB ? 192ULL << 20 : 384ULL << 20;
}
// The best victim among n entries (lasts[i] = the frame each was last copied/used, 0 = never: evicted first;
// bytes[i] = its allocation, 0 = an empty slot, skipped), or -1 when none may go. Without allow_ws the working set
// (last >= cur_frame, or used < VKTB_MIN_AGE frames ago) is skipped. Oldest last wins; ties go to the larger entry.
static inline int vktb_pick_victim(const uint64_t *lasts, const uint64_t *bytes, int n, uint64_t cur_frame, int allow_ws) {
    if (!lasts || !bytes || n <= 0) return -1;
    int best = -1;
    for (int i = 0; i < n; i++) {
        if (!bytes[i]) continue;   // an empty slot
        if (!allow_ws && lasts[i] && (lasts[i] >= cur_frame || (cur_frame > lasts[i] && cur_frame - lasts[i] < (uint64_t)VKTB_MIN_AGE))) continue;
        if (best < 0 || lasts[i] < lasts[best] || (lasts[i] == lasts[best] && bytes[i] > bytes[best])) best = i;
    }
    return best;
}
#endif
