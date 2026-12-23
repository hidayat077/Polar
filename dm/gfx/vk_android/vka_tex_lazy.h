// Pure eligibility and wake-state helpers for opt-in lazy idle CPU-tracked texture re-uploads
// (DM_VK_TEX_LAZY_IDLE, default 0; vka_tex.c vka_tex_prepare / cpu_lazy_wake_locked).
// No Vulkan headers: tested by dm/host/tests/t_android_tex_lazy.c.
#ifndef VKA_TEX_LAZY_H
#define VKA_TEX_LAZY_H
#include <stdint.h>

// Idle margin (frames) before a CPU-tracked image may defer re-upload and stop re-protecting:
// always covers both normal frame latency (16 frames) and PFB backoff stride + 8 frames.
static inline uint64_t vka_tl_idle_margin(uint32_t pfb_stride) {
    uint64_t by_pfb = (uint64_t)pfb_stride + 8u;
    return by_pfb > 16u ? by_pfb : 16u;
}

// Returns 1 iff a dirty CPU-tracked image is eligible to transition to cpu_lazy = 1
// (skip re-upload and skip nvn_dirty_protect, batch-null binding-0 slots, set PFB_NULL).
// Strict safety guards:
// - Must be opt-in enabled (lazy_on != 0), CPU-tracked (track != 0), and not GPU-owned.
// - Must not be video, sparse virtual pool, level child, level parent, or hot-polled.
// - Must not be storage-capable (binding-2 IMG_POOL slots cannot wake via PFB_WANT).
// - Must have PFB active so a nulled binding-0 slot wakes via pfb_hit -> PFB_WANT -> write_tex.
// - Must have last_frame > 0 and be strictly older than cur_frame - idle_margin.
static inline int vka_tl_should_defer(int lazy_on, int track, int gpu_owned,
                                      int is_video, int is_vpool, int is_par, int has_kids,
                                      int is_hot, int is_stor, int pfb_active,
                                      uint64_t last_frame, uint64_t cur_frame, uint32_t pfb_stride) {
    if (!lazy_on || !track || gpu_owned) return 0;
    if (is_video || is_vpool || is_par || has_kids || is_hot || is_stor || !pfb_active) return 0;
    if (!last_frame) return 0;
    uint64_t margin = vka_tl_idle_margin(pfb_stride);
    return cur_frame > last_frame && (cur_frame - last_frame) > margin;
}

// Action returned when checking a cpu_lazy image at a read/use site:
enum {
    VKA_TL_ACT_NONE = 0,     // not cpu_lazy: nothing to do
    VKA_TL_ACT_CLEAR = 1,    // clear cpu_lazy without uploading (dead pool, gpu_owned, or untracked)
    VKA_TL_ACT_UPLOAD = 2,   // clear cpu_lazy and re-upload + re-protect from current guest storage
};

static inline int vka_tl_wake_action(int cpu_lazy, int track, int gpu_owned, int pool_dead, int has_mem) {
    if (!cpu_lazy) return VKA_TL_ACT_NONE;
    if (pool_dead || gpu_owned || !track || !has_mem) return VKA_TL_ACT_CLEAR;
    return VKA_TL_ACT_UPLOAD;
}

#endif
