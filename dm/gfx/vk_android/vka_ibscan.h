// Zero-alloc primitive restart index scanner, direct rewriter, and conservative dirty-tracked
// cache for non-all-ones restart indices (dm/gfx/vk_android/vka_draw.c).
// Vulkan-free so host unit tests (dm/host/tests/t_android_ibscan.c) verify all cases directly.
#ifndef VKA_IBSCAN_H
#define VKA_IBSCAN_H
#include <stddef.h>
#include <stdint.h>
#include <string.h>

enum {
    VKA_IBSCAN_ERR   = -1,   // unreadable indices
    VKA_IBSCAN_NONE  = 0,    // no restart index present (or mathematically impossible)
    VKA_IBSCAN_HIT   = 1,    // restart index present and no all-ones clash -> safe to rewrite
    VKA_IBSCAN_CLASH = 2,    // all-ones index present in range -> keep warning, do not rewrite
};

// Case A: UINT16 indices are in [0..0xffff], so any restart_idx > 0xffffu (e.g. NVN default
// 0xffffffffu) can never match any element; the existing scan loop always leaves hit == 0.
static inline int vka_ibscan_noop(int itype, uint32_t restart_idx) {
    return itype == 1 && restart_idx > 0xffffu;
}

// Scans `count` 16-bit (itype == 1) or 32-bit (itype == 2) indices in `src` directly with no
// heap allocation. Uses memcpy so unaligned buffers stay UB-free. Early-exits on clash because
// clash always overrides hit in the caller.
static inline int vka_ibscan_mem(const void *src, uint32_t count, int itype, uint32_t restart_idx) {
    if (!count || vka_ibscan_noop(itype, restart_idx)) return VKA_IBSCAN_NONE;
    if (!src) return VKA_IBSCAN_ERR;
    const uint8_t *p = (const uint8_t *)src;
    int hit = 0;
    if (itype == 1) {
        const uint16_t rst = (uint16_t)restart_idx;
        if (rst == 0xffffu) return VKA_IBSCAN_NONE;
        for (uint32_t k = 0; k < count; k++) {
            uint16_t v;
            memcpy(&v, p + (size_t)k * 2, 2);
            if (v == rst) hit = 1;
            else if (v == 0xffffu) return VKA_IBSCAN_CLASH;
        }
        return hit ? VKA_IBSCAN_HIT : VKA_IBSCAN_NONE;
    }
    if (itype == 2) {
        if (restart_idx == 0xffffffffu) return VKA_IBSCAN_NONE;
        for (uint32_t k = 0; k < count; k++) {
            uint32_t v;
            memcpy(&v, p + (size_t)k * 4, 4);
            if (v == restart_idx) hit = 1;
            else if (v == 0xffffffffu) return VKA_IBSCAN_CLASH;
        }
        return hit ? VKA_IBSCAN_HIT : VKA_IBSCAN_NONE;
    }
    return VKA_IBSCAN_ERR;
}

// Direct rewrite from `src` into `dst`, replacing `restart_idx` with the format's all-ones value.
static inline void vka_ibscan_rewrite_mem(const void *src, void *dst, uint32_t count, int itype, uint32_t restart_idx) {
    const uint8_t *sp = (const uint8_t *)src;
    uint8_t *dp = (uint8_t *)dst;
    if (itype == 1) {
        const uint16_t rst = (uint16_t)restart_idx, all = 0xffffu;
        for (uint32_t k = 0; k < count; k++) {
            uint16_t v;
            memcpy(&v, sp + (size_t)k * 2, 2);
            if (v == rst) v = all;
            memcpy(dp + (size_t)k * 2, &v, 2);
        }
    } else if (itype == 2) {
        const uint32_t all = 0xffffffffu;
        for (uint32_t k = 0; k < count; k++) {
            uint32_t v;
            memcpy(&v, sp + (size_t)k * 4, 4);
            if (v == restart_idx) v = all;
            memcpy(dp + (size_t)k * 4, &v, 4);
        }
    }
}

// Fixed-size direct-mapped cache for VKA_IBSCAN_NONE results on strictly write-protected ranges.
// Callers must ONLY store/accept entries when `span != NULL` and all covered pages are verified
// PG_PROT (via nvn_dirty_span_all_protected) with `!nvn_dirty_since_span(..., stamp)` and matching
// `rw_gen` (covering host/GPU buffer writes that bypass CPU write protection).
enum { VKA_IBSCAN_CACHE_CAP = 1024, VKA_IBSCAN_CACHE_MASK = VKA_IBSCAN_CACHE_CAP - 1 };

typedef struct {
    uint64_t addr;
    uint32_t count;
    uint16_t itype;
    uint16_t valid;
    uint32_t restart_idx;
    uint32_t _pad;
    uint64_t stamp;
    uint64_t rw_gen;
    const void *span;
    const void *host_ptr;
} vka_ibscan_ent;

typedef struct {
    vka_ibscan_ent e[VKA_IBSCAN_CACHE_CAP];
} vka_ibscan_cache;

static inline uint32_t vka_ibscan_hash(uint64_t addr, uint32_t count, int itype, uint32_t restart_idx) {
    uint64_t h = addr ^ ((uint64_t)count * 0x9e3779b97f4a7c15ull) ^ ((uint64_t)restart_idx << 17) ^ (uint64_t)(uint32_t)itype;
    h ^= h >> 30;
    h *= 0xbf58476d1ce4e5b9ull;
    h ^= h >> 27;
    h *= 0x94d049bb133111ebull;
    h ^= h >> 31;
    return (uint32_t)h & VKA_IBSCAN_CACHE_MASK;
}

static inline const vka_ibscan_ent *vka_ibscan_cache_find(const vka_ibscan_cache *c, uint64_t addr, const void *host_ptr,
                                                          uint32_t count, int itype, uint32_t restart_idx,
                                                          const void *span, uint64_t rw_gen) {
    if (!c || !span || !host_ptr) return NULL;
    const vka_ibscan_ent *e = &c->e[vka_ibscan_hash(addr, count, itype, restart_idx)];
    if (!e->valid || e->span != span || e->host_ptr != host_ptr || e->addr != addr ||
        e->count != count || e->itype != (uint16_t)itype || e->restart_idx != restart_idx ||
        e->rw_gen != rw_gen)
        return NULL;
    return e;
}

static inline void vka_ibscan_cache_store(vka_ibscan_cache *c, uint64_t addr, const void *host_ptr,
                                          uint32_t count, int itype, uint32_t restart_idx,
                                          const void *span, uint64_t stamp, uint64_t rw_gen) {
    if (!c || !span || !host_ptr) return;
    vka_ibscan_ent *e = &c->e[vka_ibscan_hash(addr, count, itype, restart_idx)];
    e->addr = addr;
    e->count = count;
    e->itype = (uint16_t)itype;
    e->valid = 1;
    e->restart_idx = restart_idx;
    e->_pad = 0;
    e->stamp = stamp;
    e->rw_gen = rw_gen;
    e->span = span;
    e->host_ptr = host_ptr;
}

#endif
