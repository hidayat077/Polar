// Pass-scoped feedback-attachment view memo (vka_tex.c g_vm_fb): caches sampled views of images
// bound in the open render pass (in_fb), keyed by (id, sid, dim, storage, ver, sver, tgen, fb_gen).
// Replays the exact captured feedback-loop aspect mask on every hit and invalidates immediately
// on vka_tex_feedback() / vka_tex_sub_begin() (fb_gen), image remap/eviction (tgen), or texture/
// sampler re-registration (ver/sver). Header-only, no Vulkan deps; tested by t_android_fb_view_memo.c.
#ifndef VKA_FB_VIEW_MEMO_H
#define VKA_FB_VIEW_MEMO_H
#include <stdint.h>
#include <string.h>

enum { VKA_VMFB_SLOTS = 64 };   // power of two

typedef struct {
    int id;
    int sid;
    uint8_t dim;
    uint8_t storage;        // 0 = sampled only (kept in key so storage never aliases sampled)
    uint32_t ver;           // per-texture-ID registration version
    uint32_t sver;          // per-sampler-ID registration version (fb_view_levels pin depends on sampler)
    uint32_t tgen;          // g_tgen (image destruction / remap)
    uint32_t fb_gen;        // bumped on every vka_tex_feedback() and vka_tex_sub_begin()
    uint32_t stamp_sub;     // submission stamp for last_frame/last_fence refresh
    uint32_t fb_loop_mask;  // exact t_fb_loop aspect bits recorded by view_of() on the miss
    uintptr_t im_ptr;
    uint64_t view_handle;
    uint32_t layout;
} vka_vmfb_ent;

static inline uint32_t vka_vmfb_idx(int id, int sid, uint8_t dim, uint8_t storage) {
    uint32_t h = (uint32_t)id * 2654435761u ^ (uint32_t)sid * 1597334677u ^
                 (uint32_t)dim * 2246822519u ^ (uint32_t)storage * 3266489917u;
    return (h >> 26) & (VKA_VMFB_SLOTS - 1u);
}

static inline uint32_t vka_vmfb_next_gen(uint32_t gen) {
    return ++gen ? gen : 1u;   // never 0 (0 means uninitialized / empty slot)
}

static inline vka_vmfb_ent *vka_vmfb_find(vka_vmfb_ent *tab, int id, int sid, uint8_t dim, uint8_t storage,
                                          uint32_t ver, uint32_t sver, uint32_t tgen, uint32_t fb_gen,
                                          uint32_t *out_fb_loop_mask) {
    if (out_fb_loop_mask) *out_fb_loop_mask = 0;
    if (!tab || storage || id <= 0 || !fb_gen) return NULL;
    vka_vmfb_ent *e = &tab[vka_vmfb_idx(id, sid, dim, storage)];
    if (e->id == id && e->sid == sid && e->dim == dim && e->storage == storage &&
        e->ver == ver && e->sver == sver && e->tgen == tgen && e->fb_gen == fb_gen &&
        e->view_handle && e->im_ptr) {
        if (out_fb_loop_mask) *out_fb_loop_mask = e->fb_loop_mask;
        return e;
    }
    return NULL;
}

static inline int vka_vmfb_store(vka_vmfb_ent *tab, int id, int sid, uint8_t dim, uint8_t storage,
                                 uint32_t ver, uint32_t sver, uint32_t tgen, uint32_t fb_gen,
                                 uint32_t stamp_sub, uintptr_t im_ptr, uint64_t view_handle,
                                 uint32_t layout, uint32_t fb_loop_mask) {
    if (!tab || storage || id <= 0 || !fb_gen || !view_handle || !im_ptr) return 0;
    vka_vmfb_ent *e = &tab[vka_vmfb_idx(id, sid, dim, storage)];
    e->id = id;
    e->sid = sid;
    e->dim = dim;
    e->storage = storage;
    e->ver = ver;
    e->sver = sver;
    e->tgen = tgen;
    e->fb_gen = fb_gen;
    e->stamp_sub = stamp_sub;
    e->im_ptr = im_ptr;
    e->view_handle = view_handle;
    e->layout = layout;
    e->fb_loop_mask = fb_loop_mask;
    return 1;
}
#endif
