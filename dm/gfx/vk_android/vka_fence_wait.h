// Lagged fence wait helpers (DM_VK_CMDFENCE_PASS=2, vka_dev.c).
// Pure POSIX C (no Vulkan deps) so host unit tests can exercise the exact wait/wakeup contract.
#pragma once
#include <pthread.h>
#include <stdint.h>
#include <time.h>

static inline uint64_t vka_fw_lag_target(uint64_t fence, uint64_t lag) {
    return fence > lag ? fence - lag : 0;
}

// Called under the fence mutex after advancing *submitted (vka_fence_post).
// Always wakes the completion thread (scv); also wakes lagged waiters on fcv when any are waiting.
static inline void vka_fw_note_submitted_locked(pthread_cond_t *scv, pthread_cond_t *fcv, int lag_waiters) {
    pthread_cond_broadcast(scv);
    if (lag_waiters > 0) pthread_cond_broadcast(fcv);
}

// Called under the fence mutex: waits until *submitted >= fence AND *done >= target, or until dl expires.
// Never returns early while *submitted < fence unless dl itself expires (returning 0), preventing callers
// that ignore TIMEOUT_EXPIRED on infinite waits from reusing command memory while vk-replay is still reading it.
static inline int vka_fw_wait_lagged_locked(pthread_mutex_t *mu, pthread_cond_t *fcv,
                                            const uint64_t *submitted, const uint64_t *done,
                                            int *lag_waiters, uint64_t fence, uint64_t target,
                                            const struct timespec *dl) {
    (*lag_waiters)++;
    while (*submitted < fence || *done < target)
        if (pthread_cond_timedwait(fcv, mu, dl)) break;
    (*lag_waiters)--;
    return *submitted >= fence && *done >= target;
}
