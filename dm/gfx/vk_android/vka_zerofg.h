// C ABI wrapper around the C++20 ZeroFG 1.3 frame generation engine (dm/third_party/zerofg).
#pragma once

#include <stddef.h>
#include <stdint.h>
#include <vulkan/vulkan.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct vka_zfg vka_zfg;

typedef struct {
    VkInstance instance;
    VkPhysicalDevice physical_device;
    VkDevice device;
    PFN_vkGetInstanceProcAddr get_instance_proc_addr;
    uint32_t effective_api_version;   // min(VK_API_VERSION_1_3, V.props.apiVersion)
    uint32_t frame_context_count;     // 1..8 (ZeroFG max; NFG=2 x max 3 phases = 6 live slots <= 8)
    int backend;                      // 0 = auto (fallback to compat on failure), 1 = compat
    int synchronization2;
    int storage_image_extended_formats;
    int shader_float16;
    uint32_t subgroup_size;
    uint32_t subgroup_min_size;
    uint32_t subgroup_max_size;
    uint32_t subgroup_supported_stages;
    uint32_t subgroup_supported_operations;
} vka_zfg_create_info;

typedef struct {
    VkImage image;
    VkImageView view;
    VkImageLayout layout;
    VkFormat format;
    uint32_t width;
    uint32_t height;
    VkImageUsageFlags usage;
    uint64_t sequence;
} vka_zfg_image;

// Negative error codes returned by vka_zfg_resize() and vka_zfg_interpolate().
enum {
    VKA_ZFG_OK = 0,
    VKA_ZFG_ERR_INVALID_ARGUMENT = -1,
    VKA_ZFG_ERR_UNSUPPORTED = -2,
    VKA_ZFG_ERR_OUT_OF_MEMORY = -3,
    VKA_ZFG_ERR_VULKAN = -4,
    VKA_ZFG_ERR_EXCEPTION = -5,
};

// Creates an interpolator instance. On failure returns NULL and writes a short
// diagnostic into err (when non-NULL and err_sz > 0).
// If backend == 0 (auto) and modern backend creation fails, retries once with
// kCompat and sets *used_compat = 1 (when non-NULL).
vka_zfg *vka_zfg_create(const vka_zfg_create_info *info, int *used_compat, char *err, size_t err_sz);
void     vka_zfg_destroy(vka_zfg *z);

// Allocates or reallocates working resources for frames of size w x h.
// If backend was auto and Resize() fails on the modern backend, recreates the
// interpolator with kCompat and retries once.
int      vka_zfg_resize(vka_zfg *z, uint32_t w, uint32_t h, VkFormat in_fmt, VkFormat out_fmt);

// Records temporal interpolation into cb. Returns VKA_ZFG_OK or a negative VKA_ZFG_ERR_*.
int      vka_zfg_interpolate(vka_zfg *z, VkCommandBuffer cb, uint32_t ctx_idx,
                             const vka_zfg_image *prev, const vka_zfg_image *cur,
                             float phase, const vka_zfg_image *out);

// Non-zero when the active interpolator is running on Backend::kCompat.
int         vka_zfg_is_compat(const vka_zfg *z);
const char *vka_zfg_status_name(int rc);

#ifdef __cplusplus
}
#endif
