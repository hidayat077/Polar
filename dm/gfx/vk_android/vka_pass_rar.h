// Live render-pass attachment-write predicates (vka_draw.c bar_hazard / depth split, Batch 9/9B):
// a sample of a pass attachment is a RAW feedback hazard only when the pass has written that exact
// attachment (colour slot 0..7, depth aspect, or stencil aspect) at the sampled mip level; a sample
// of a never-written slot/aspect is a read-after-read and does not need the pass to end. Pure C, no
// Vulkan, so the host unit test (dm/host/tests/t_android_gw_opt.c) can check every case.
#pragma once
#include <stdint.h>

// Bitmask of the open pass's attachments a texture view can name (vka_tex.c in_fb_mask).
enum {
    VKA_IP_COLOR_MASK = 0x0FFu,   // bits 0..7: colour attachment slots 0..7
    VKA_IP_DEPTH      = 0x100u,   // bit 8: depth aspect of pass DS attachment
    VKA_IP_STENCIL    = 0x200u,   // bit 9: stencil aspect of pass DS attachment
};
// vka_pass_depth_hazard_ex's result bits.
enum {
    VKA_DH_RAW = 1,
    VKA_DH_WAR = 2,
};

// Exact live write set of the open pass: per-colour-slot bits plus the depth / stencil aspects.
static inline uint32_t vka_pass_rwmask(uint8_t cwrote_mask, uint8_t dwrote, uint8_t swrote) {
    return (uint32_t)cwrote_mask | (dwrote ? VKA_IP_DEPTH : 0u) | (swrote ? VKA_IP_STENCIL : 0u);
}

// Returns non-zero subset of (ip_mask & rwmask) when a sampled attachment slot/aspect was written in
// the open pass (RAW). 0 = read-after-read, no pass split.
static inline uint32_t vka_pass_inpass_raw_mask(uint32_t ip_mask, uint32_t rwmask) {
    return ip_mask & rwmask;
}

// Bitmask of VKA_DH_RAW / VKA_DH_WAR for the separate depth and stencil aspects:
// RAW: this draw samples an aspect the pass already wrote (and a SET_RT continued that pass);
// WAR: this draw writes an aspect an earlier draw of the pass sampled. Depth and stencil are
// checked independently, so a stencil write never forces a depth split (and vice versa).
static inline int vka_pass_depth_hazard_ex(uint32_t ds_mask, int rt_cont, int dw_this, int sw_this,
                                           uint8_t dread, uint8_t sread, uint8_t dwrote, uint8_t swrote) {
    int h = 0;
    int d_samp = (ds_mask & VKA_IP_DEPTH) != 0;
    int s_samp = (ds_mask & VKA_IP_STENCIL) != 0;
    if (rt_cont && ((d_samp && dwrote) || (s_samp && swrote))) h |= VKA_DH_RAW;
    if ((dw_this && dread) || (sw_this && sread)) h |= VKA_DH_WAR;
    return h;
}
