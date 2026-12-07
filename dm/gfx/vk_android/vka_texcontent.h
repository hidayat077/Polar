// Which texture first used as a sample takes its content from its pool storage (vka_tex.c storage_mode),
// free of Android and Vulkan headers so host unit tests can exercise the predicate.
// Both Switch 2 (NVN2) and Switch 1 (NVN1): a sampled texture in a CPU-accessible pool without render-target
// or image flags is tracked from its storage even when all-zero at first use, so asynchronous CPU texture
// streamers (e.g. UE3 .tfc streaming in Outlast) that write mipmaps after the first sample are caught by
// dirty-page tracking instead of staying black. All-zero storage has no stale leftovers to upload, and if
// the GPU later writes to it, gpu_owned = 1 disables CPU tracking.
// Render targets (COMPRESSIBLE) and shader images are GPU content on both: their storage may hold an earlier
// frame's picture, which must not be uploaded into a texture object the game has not drawn into yet.
#ifndef VKA_TEXCONTENT_H
#define VKA_TEXCONTENT_H
#include "../nvn/include/nvn.h"

static inline int vka_tc_sampled_content(int nvn2, unsigned texflags, unsigned poolflags, int has_layout, int compressed_fmt, int fmt_kind, int sampled, int has_data) {
    (void)nvn2; (void)has_data;
    if (!sampled || has_layout || compressed_fmt || fmt_kind >= 3) return 0;
    if (poolflags & (NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS | NVN_MEMORY_POOL_FLAGS_VIRTUAL)) return 0;
    if (texflags & (NVN_TEXTURE_FLAGS_IMAGE | NVN_TEXTURE_FLAGS_COMPRESSIBLE | NVN_TEXTURE_FLAGS_LINEAR |
                    NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET | NVN_TEXTURE_FLAGS_SPARSE)) return 0;
    return 1;
}
#endif
