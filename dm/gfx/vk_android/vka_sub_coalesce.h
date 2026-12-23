// Pure same-queue submission coalescing policy and timeline fence commit helper
// (vka_worker.c, vka_exec.c). Header-only, no Vulkan deps: tested by
// dm/host/tests/t_android_sub_coalesce.c.
#ifndef VKA_SUB_COALESCE_H
#define VKA_SUB_COALESCE_H
#include <stdint.h>
#include "vka_qsched.h"

enum { VKA_SUB_COALESCE_MAX = 16 };

typedef struct {
    uint64_t serial;
    uint64_t fence;
    uint64_t frame;
    int origin_ll;
    int is_sub;
    int has_wait;   // 1 if w0kind != 0, nws > 0, or any OP_WAIT_EVENT / OP_WAIT_SYNC exists in the command lists
} vka_sub_meta;

// Returns 1 when next may be merged into the open Vulkan command buffer started by head.
// Stops before non-J_SUB jobs, cross-queue/origin/frame boundaries, any job with waits,
// any CPU-blocked fence <= last_fence, or once max_merge jobs are in the batch.
static inline int vka_sub_can_coalesce(int enabled, int merged_count, int max_merge,
                                       const vka_sub_meta *head, const vka_sub_meta *next,
                                       uint64_t cpu_blocked_fence, uint64_t last_fence) {
    if (!enabled || !head || !next) return 0;
    if (merged_count <= 0 || max_merge <= 1 || merged_count >= max_merge) return 0;
    if (!head->is_sub || !next->is_sub) return 0;
    if (head->has_wait || next->has_wait) return 0;
    if (head->serial != next->serial || head->origin_ll != next->origin_ll) return 0;
    if (head->frame != next->frame) return 0;
    if (cpu_blocked_fence && cpu_blocked_fence <= last_fence) return 0;
    return 1;
}

// Advances the queue scheduler timeline across every fence of a merged batch in order.
// Returns the highest timeline signal covering the batch (0 if an earlier parked fence holds it back).
static inline uint64_t vka_sub_commit_fences(qs *sc, const uint64_t *fences, int n, int final) {
    if (!sc || !fences || n <= 0) return 0;
    uint64_t sig = 0;
    for (int i = 0; i < n; i++) {
        uint64_t s = qs_commit(sc, fences[i], final);
        if (s > sig) sig = s;
    }
    return sig;
}

#endif
