// Byte-aware mid-pass split decision for DM_VK_CHUNK_PASS_MB (vka_exec.c chunk_check).
// Vulkan-free so host unit tests (dm/host/tests/t_android_chunk.c) can verify thresholds directly.
#ifndef VKA_CHUNK_H
#define VKA_CHUNK_H
#include <stdint.h>

// Returns the draw threshold before ending the current part between render passes.
// For the first part (part_idx == 0), a smaller chunk_first lets the GPU start sooner
// on medium-sized frames without adding extra submits across the rest of the frame.
static inline int vka_chunk_draw_limit(int chunk_draws, int chunk_first, int part_idx) {
    if (chunk_draws <= 0) return 0;
    if (part_idx == 0 && chunk_first > 0 && chunk_first < chunk_draws) return chunk_first;
    return chunk_draws;
}

// Returns 1 when an open render pass may be ended and split into a new part mid-pass.
// Targets with >= 16M pixels are always blocked to avoid catastrophic TBDR roundtrips.
// When cap_mb > 0 and att_bytes > 0 fits within cap_mb MiB, MRT passes are allowed to
// split mid-pass; otherwise the legacy guard (nc >= 3 || (nc >= 2 && in < 900)) applies.
static inline int vka_chunk_pass_split_ok(uint32_t w, uint32_t h, int nc, uint64_t in, uint64_t att_bytes, int cap_mb) {
    if ((uint64_t)w * h >= (16ull << 20)) return 0;
    if (cap_mb > 0 && att_bytes > 0 && att_bytes <= ((uint64_t)cap_mb << 20)) return 1;
    if (nc >= 3 || (nc >= 2 && in < 900)) return 0;
    return 1;
}
#endif
