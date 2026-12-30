// Byte-aware mid-pass split decision for DM_VK_CHUNK_PASS_MB (vka_exec.c chunk_check).
// Vulkan-free so host unit tests (dm/host/tests/t_android_chunk.c) can verify thresholds directly.
#ifndef VKA_CHUNK_H
#define VKA_CHUNK_H
#include <stdint.h>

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
