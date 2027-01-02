// Lagged fence wait helpers and transition guard (DM_VK_CMDFENCE_PASS=2, vka_dev.c, vka_exec.c).
// Pure POSIX C (no Vulkan deps) so host unit tests can exercise the exact wait/wakeup and guard contract.
#pragma once
#include <pthread.h>
#include <stdint.h>
#include <time.h>

enum {
    VKA_FW_GR_BLWB      = 1u << 0,
    VKA_FW_GR_LOW_DRAWS = 1u << 1,
    VKA_FW_GR_WARMUP    = 1u << 2,
    VKA_FW_GR_NEW_IMG   = 1u << 3,
};

typedef struct {
    int inited;
    uint64_t cur_frame;
    uint64_t frame_draws;
    uint64_t prev_frame_draws;
    uint32_t warmup_rem;
} vka_fw_guard;

static inline uint64_t vka_fw_lag_target(uint64_t fence, uint64_t lag) {
    return fence > lag ? fence - lag : 0;
}

// Effective GPU completion target for a lagged wait on fence: max(fence - lag, min(fence, full_fence)).
// When a submission up to fence requires full GPU completion (e.g. block-linear GPU->CPU writeback,
// loading/menu screen, or scene-entry texture burst/warmup), full_fence >= that submission's fence
// forces the waiter to wait for GPU completion up to min(fence, full_fence) without ever waiting past fence.
static inline uint64_t vka_fw_effective_target(uint64_t fence, uint64_t lag, uint64_t full_fence) {
    uint64_t target = vka_fw_lag_target(fence, lag);
    uint64_t req = full_fence < fence ? full_fence : fence;
    return req > target ? req : target;
}

// Per-submission guard state machine (called on the replay thread at commit time).
// Tracks total draws per game frame (so multi-submission gameplay frames with a 0-draw compute
// submission followed by a 3D render submission do not falsely trigger low-draw/warmup guards).
// Returns 0 when lagged waits are allowed for this submission, or a non-zero VKA_FW_GR_* bitmask
// when this submission requires full GPU completion.
static inline unsigned vka_fw_guard_step(vka_fw_guard *g, uint64_t frame, uint64_t sub_draws,
                                         uint64_t sub_new_img, int has_blwb, int guard_on,
                                         uint32_t min_draws, uint32_t warmup_frames,
                                         uint32_t burst_images) {
    if (!g->inited) {
        g->inited = 1;
        g->cur_frame = frame;
        g->frame_draws = 0;
        g->prev_frame_draws = 0;
        g->warmup_rem = warmup_frames;
    } else if (frame != g->cur_frame) {
        if (min_draws && g->frame_draws < min_draws) {
            g->warmup_rem = warmup_frames;
        } else if (g->warmup_rem > 0) {
            g->warmup_rem--;
        }
        g->prev_frame_draws = g->frame_draws;
        g->cur_frame = frame;
        g->frame_draws = 0;
    }
    if (g->warmup_rem > warmup_frames) g->warmup_rem = warmup_frames;
    g->frame_draws += sub_draws;
    if (!guard_on) return 0;

    unsigned reason = 0;
    if (has_blwb) reason |= VKA_FW_GR_BLWB;
    if (burst_images && sub_new_img >= burst_images) {
        reason |= VKA_FW_GR_NEW_IMG;
        uint32_t tail = warmup_frames < 8u ? warmup_frames : 8u;
        if (tail > g->warmup_rem) g->warmup_rem = tail;
    }
    if (min_draws && g->frame_draws < min_draws && g->prev_frame_draws < min_draws) {
        reason |= VKA_FW_GR_LOW_DRAWS;
        if (warmup_frames > g->warmup_rem) g->warmup_rem = warmup_frames;
    }
    if (g->warmup_rem > 0) reason |= VKA_FW_GR_WARMUP;
    return reason;
}

// Called under the fence mutex after advancing *submitted (and *full_fence before it) in vka_fence_post_ex.
// Always wakes the completion thread (scv); also wakes lagged waiters on fcv when any are waiting.
static inline void vka_fw_note_submitted_locked(pthread_cond_t *scv, pthread_cond_t *fcv, int lag_waiters) {
    pthread_cond_broadcast(scv);
    if (lag_waiters > 0) pthread_cond_broadcast(fcv);
}

// Called under the fence mutex: waits until *submitted >= fence AND *done >= effective_target(fence, lag, *full_fence),
// or until dl expires. Re-evaluates effective_target after each wakeup so a submission marked need_full when posted
// upgrades an already-sleeping waiter to full GPU completion.
static inline int vka_fw_wait_lagged_locked(pthread_mutex_t *mu, pthread_cond_t *fcv,
                                            const uint64_t *submitted, const uint64_t *done,
                                            const uint64_t *full_fence,
                                            int *lag_waiters, uint64_t fence, uint64_t lag,
                                            const struct timespec *dl) {
    (*lag_waiters)++;
    for (;;) {
        uint64_t eff = vka_fw_effective_target(fence, lag, full_fence ? *full_fence : 0);
        if (*submitted >= fence && *done >= eff) break;
        if (pthread_cond_timedwait(fcv, mu, dl)) break;
    }
    (*lag_waiters)--;
    uint64_t eff = vka_fw_effective_target(fence, lag, full_fence ? *full_fence : 0);
    return *submitted >= fence && *done >= eff;
}
