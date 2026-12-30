// Exception-safe C ABI bridge between vka_framegen.c and the C++20 ZeroFG 1.3 engine.
#include "vka_zerofg.h"

#include <cstdio>
#include <exception>
#include <memory>
#include <new>

#include "zerofg/zerofg.h"

struct vka_zfg {
    std::unique_ptr<zerofg::Interpolator> interp;
    zerofg::CreateInfo base_ci;
    bool auto_mode = false;
    bool compat = false;
};

namespace {

int status_to_rc(zerofg::Status st) noexcept {
    switch (st) {
        case zerofg::Status::kSuccess:         return VKA_ZFG_OK;
        case zerofg::Status::kInvalidArgument: return VKA_ZFG_ERR_INVALID_ARGUMENT;
        case zerofg::Status::kUnsupported:     return VKA_ZFG_ERR_UNSUPPORTED;
        case zerofg::Status::kOutOfMemory:     return VKA_ZFG_ERR_OUT_OF_MEMORY;
        case zerofg::Status::kVulkanError:     return VKA_ZFG_ERR_VULKAN;
    }
    return VKA_ZFG_ERR_VULKAN;
}

void write_err(char *err, size_t err_sz, const char *msg) noexcept {
    if (!err || err_sz == 0) return;
    std::snprintf(err, err_sz, "%s", msg ? msg : "unknown error");
}

zerofg::CreateInfo build_create_info(const vka_zfg_create_info *info, zerofg::Backend backend) noexcept {
    zerofg::CreateInfo ci;
    ci.vulkan.instance = info->instance;
    ci.vulkan.physical_device = info->physical_device;
    ci.vulkan.device = info->device;
    ci.vulkan.get_instance_proc_addr = info->get_instance_proc_addr;
    ci.vulkan.allocator = nullptr;

    ci.mode = zerofg::Mode::kReallyZero;
    ci.backend = backend;
    ci.frame_context_count = info->frame_context_count;

    ci.capabilities.effective_api_version = info->effective_api_version;
    ci.capabilities.synchronization2_enabled = info->synchronization2 != 0;
    ci.capabilities.shader_storage_image_extended_formats_enabled = info->storage_image_extended_formats != 0;
    ci.capabilities.shader_float16_supported = info->shader_float16 != 0;
    ci.capabilities.shader_float16_enabled = info->shader_float16 != 0;
    ci.capabilities.subgroup_size = info->subgroup_size;
    ci.capabilities.subgroup_min_size = info->subgroup_min_size;
    ci.capabilities.subgroup_max_size = info->subgroup_max_size;
    ci.capabilities.subgroup_supported_stages = info->subgroup_supported_stages;
    ci.capabilities.subgroup_supported_operations = info->subgroup_supported_operations;
    return ci;
}

zerofg::Image to_zfg_image(const vka_zfg_image *img) noexcept {
    zerofg::Image out;
    out.image = img->image;
    out.view = img->view;
    out.layout = img->layout;
    out.format = img->format;
    out.width = img->width;
    out.height = img->height;
    out.usage = img->usage;
    out.tiling = VK_IMAGE_TILING_OPTIMAL;
    out.create_flags = 0;
    out.view_type = VK_IMAGE_VIEW_TYPE_2D;
    out.creation_facts_known = true;
    out.sequence = img->sequence;
    return out;
}

}  // namespace

extern "C" {

const char *vka_zfg_status_name(int rc) {
    switch (rc) {
        case VKA_ZFG_OK:                   return "ok";
        case VKA_ZFG_ERR_INVALID_ARGUMENT: return "invalid argument";
        case VKA_ZFG_ERR_UNSUPPORTED:      return "unsupported";
        case VKA_ZFG_ERR_OUT_OF_MEMORY:    return "out of memory";
        case VKA_ZFG_ERR_VULKAN:           return "vulkan error";
        case VKA_ZFG_ERR_EXCEPTION:        return "unexpected C++ exception";
        default:                           return "unknown error";
    }
}

vka_zfg *vka_zfg_create(const vka_zfg_create_info *info, int *used_compat, char *err, size_t err_sz) {
    if (used_compat) *used_compat = 0;
    if (!info || !info->instance || !info->physical_device || !info->device || !info->get_instance_proc_addr) {
        write_err(err, err_sz, "invalid create info");
        return nullptr;
    }
    if (info->frame_context_count == 0 || info->frame_context_count > 8) {
        write_err(err, err_sz, "frame_context_count out of range (1..8)");
        return nullptr;
    }

    try {
        const bool want_compat = (info->backend != 0);
        const zerofg::Backend primary = want_compat ? zerofg::Backend::kCompat : zerofg::Backend::kAuto;
        zerofg::CreateInfo ci = build_create_info(info, primary);
        zerofg::Status st = zerofg::Status::kSuccess;
        auto interp = zerofg::Interpolator::Create(ci, &st);
        bool running_compat = want_compat;

        if (!interp && !want_compat) {
            zerofg::CreateInfo compat_ci = build_create_info(info, zerofg::Backend::kCompat);
            zerofg::Status compat_st = zerofg::Status::kSuccess;
            interp = zerofg::Interpolator::Create(compat_ci, &compat_st);
            if (interp) {
                ci = compat_ci;
                running_compat = true;
            } else {
                st = compat_st;
            }
        }

        if (!interp) {
            if (err && err_sz > 0) {
                std::snprintf(err, err_sz, "ZeroFG create failed: %s", vka_zfg_status_name(status_to_rc(st)));
            }
            return nullptr;
        }

        auto z = std::make_unique<vka_zfg>();
        z->interp = std::move(interp);
        z->base_ci = ci;
        z->auto_mode = !want_compat;
        z->compat = running_compat;
        if (used_compat) *used_compat = running_compat ? 1 : 0;
        return z.release();
    } catch (const std::bad_alloc &) {
        write_err(err, err_sz, "ZeroFG create failed: out of memory");
        return nullptr;
    } catch (const std::exception &e) {
        write_err(err, err_sz, e.what());
        return nullptr;
    } catch (...) {
        write_err(err, err_sz, "ZeroFG create failed: unexpected C++ exception");
        return nullptr;
    }
}

void vka_zfg_destroy(vka_zfg *z) {
    if (!z) return;
    try {
        delete z;
    } catch (...) {
        // Never unwind across C boundary.
    }
}

int vka_zfg_resize(vka_zfg *z, uint32_t w, uint32_t h, VkFormat in_fmt, VkFormat out_fmt) {
    if (!z || !z->interp || w == 0 || h == 0) return VKA_ZFG_ERR_INVALID_ARGUMENT;
    try {
        zerofg::Status st = z->interp->Resize(w, h, in_fmt, out_fmt);
        if (st == zerofg::Status::kSuccess) return VKA_ZFG_OK;

        if (z->auto_mode && !z->compat) {
            zerofg::CreateInfo compat_ci = z->base_ci;
            compat_ci.backend = zerofg::Backend::kCompat;
            zerofg::Status cst = zerofg::Status::kSuccess;
            auto compat_interp = zerofg::Interpolator::Create(compat_ci, &cst);
            if (compat_interp) {
                const zerofg::Status rst = compat_interp->Resize(w, h, in_fmt, out_fmt);
                if (rst == zerofg::Status::kSuccess) {
                    z->interp = std::move(compat_interp);
                    z->base_ci = compat_ci;
                    z->compat = true;
                    return VKA_ZFG_OK;
                }
                return status_to_rc(rst);
            }
        }
        return status_to_rc(st);
    } catch (const std::bad_alloc &) {
        return VKA_ZFG_ERR_OUT_OF_MEMORY;
    } catch (...) {
        return VKA_ZFG_ERR_EXCEPTION;
    }
}

int vka_zfg_interpolate(vka_zfg *z, VkCommandBuffer cb, uint32_t ctx_idx,
                        const vka_zfg_image *prev, const vka_zfg_image *cur,
                        float phase, const vka_zfg_image *out) {
    if (!z || !z->interp || !cb || !prev || !cur || !out) return VKA_ZFG_ERR_INVALID_ARGUMENT;
    try {
        const zerofg::Image zprev = to_zfg_image(prev);
        const zerofg::Image zcur = to_zfg_image(cur);
        const zerofg::Image zout = to_zfg_image(out);
        return status_to_rc(z->interp->Interpolate(cb, ctx_idx, zprev, zcur, phase, zout));
    } catch (const std::bad_alloc &) {
        return VKA_ZFG_ERR_OUT_OF_MEMORY;
    } catch (...) {
        return VKA_ZFG_ERR_EXCEPTION;
    }
}

int vka_zfg_is_compat(const vka_zfg *z) {
    return (z && z->compat) ? 1 : 0;
}

}  // extern "C"
