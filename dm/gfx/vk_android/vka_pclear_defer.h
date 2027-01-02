// Pure disjoint whole-target prep_clear deferral policy (vka_draw.c / vka_exec.c, DM_VK_PREP_CLEAR_DEFER).
// Keeps whole-target, unmasked, non-scissored clears of targets strictly disjoint from the open render pass
// (attachments, memory aliases, and images already bound/sampled in the pass) in a small bounded FIFO queue
// instead of ending the pass immediately. Header-only, no Vulkan deps; tested by t_android_pclear_defer.c.
#ifndef VKA_PCLEAR_DEFER_H
#define VKA_PCLEAR_DEFER_H
#include <stdint.h>

enum { VKA_PCD_MAX = 16 };

typedef struct {
    uintptr_t im;
    uint64_t lo, hi;   // guest storage range [lo, hi), or hi == lo when none/unknown
} vka_pcd_span;

typedef struct {
    int n;
    vka_pcd_span sp[VKA_PCD_MAX];
} vka_pcd_q;

static inline int vka_pcd_span_overlap(vka_pcd_span a, vka_pcd_span b) {
    if (a.im && b.im && a.im == b.im) return 1;
    if (a.hi > a.lo && b.hi > b.lo && a.lo < b.hi && b.lo < a.hi) return 1;
    return 0;
}

static inline int vka_pcd_overlaps_any(const vka_pcd_q *q, vka_pcd_span cand) {
    if (!q || q->n <= 0) return 0;
    for (int i = 0; i < q->n; i++) {
        if (vka_pcd_span_overlap(q->sp[i], cand)) return 1;
    }
    return 0;
}

static inline int vka_pcd_can_enqueue(const vka_pcd_q *q, vka_pcd_span cand,
                                      int whole, int unmasked, int non_scissored, int ready,
                                      const vka_pcd_span *rp_atts, int n_atts,
                                      const vka_pcd_span *seen, int n_seen, int seen_ovf) {
    if (!q || q->n < 0 || q->n >= VKA_PCD_MAX) return 0;
    if (!whole || !unmasked || !non_scissored || !ready || seen_ovf || !cand.im) return 0;
    for (int i = 0; i < n_atts; i++) {
        if (vka_pcd_span_overlap(rp_atts[i], cand)) return 0;
    }
    for (int i = 0; i < n_seen; i++) {
        if (vka_pcd_span_overlap(seen[i], cand)) return 0;
    }
    if (vka_pcd_overlaps_any(q, cand)) return 0;
    return 1;
}

static inline int vka_pcd_push(vka_pcd_q *q, vka_pcd_span cand) {
    if (!q || q->n < 0 || q->n >= VKA_PCD_MAX) return -1;
    int idx = q->n++;
    q->sp[idx] = cand;
    return idx;
}

static inline void vka_pcd_reset(vka_pcd_q *q) {
    if (q) q->n = 0;
}

// FIFO promotion split at pass end: entries [0, ret) must be flushed outside-pass in order;
// entries [ret, n) share a single non-zero rt_tag and may be promoted into PC when pc_empty != 0.
static inline int vka_pcd_split_promote(int n, const uint64_t *rt_tags, int pc_empty) {
    if (n <= 0) return 0;
    if (!pc_empty || !rt_tags || !rt_tags[n - 1]) return n;
    uint64_t tag = rt_tags[n - 1];
    int start = n - 1;
    while (start > 0 && rt_tags[start - 1] == tag) start--;
    return start;
}
#endif
