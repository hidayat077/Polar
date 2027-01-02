// Recording-thread 4-slot segment cache for UBO/SSBO buffer descriptors (vka_draw.c ubo_desc_ex / ssbo_desc).
// Caches single contiguous placed/vmap segments [lo, hi) tagged by vka_mem_gen() so repeated draws sliding
// offsets inside 1-2 ring-buffer segments avoid touching vka_mem.c's 64 KiB lookup table.
// Strictly misses when req > (hi - addr) so cross-boundary / truncation diagnostics stay on the slow path.
#pragma once
#include <stdint.h>
#include <string.h>

enum { VKA_SEGC_SLOTS = 4 };

typedef struct {
    uint64_t lo, hi;
    uint64_t mg;
    uint64_t buf_u64;
    uint64_t base_off;
    uint64_t tick;
    uint8_t valid;
    uint8_t is_vmap;
} vka_segc_ent;

typedef struct {
    vka_segc_ent e[VKA_SEGC_SLOTS];
    uint64_t tick;
    uint8_t mru;
} vka_segc;

static inline void vka_segc_reset(vka_segc *c) {
    if (!c) return;
    memset(c, 0, sizeof *c);
}

// Lookup: returns 1 on hit (sets *out_buf, *out_off, *out_run, *out_is_vmap) ONLY when:
//   valid && mg == cur_mg && addr >= lo && addr < hi && req <= (hi - addr).
// On hit: *out_off = base_off + (addr - lo), *out_run = req ? req : (hi - addr), *out_is_vmap = is_vmap.
// On req > (hi - addr): returns 0 so the caller falls back to vka_addr_seg_ex() / vka_addr_run_ex().
static inline int vka_segc_lookup(vka_segc *c, uint64_t addr, uint64_t req, uint64_t cur_mg,
                                  uint64_t *out_buf, uint64_t *out_off, uint64_t *out_run, int *out_is_vmap) {
    if (!c || !addr) return 0;
    unsigned mru = c->mru < VKA_SEGC_SLOTS ? c->mru : 0u;
    vka_segc_ent *em = &c->e[mru];
    if (em->valid && em->mg == cur_mg && addr >= em->lo && addr < em->hi) {
        uint64_t avail = em->hi - addr;
        if (req > avail) return 0;
        if (out_buf) *out_buf = em->buf_u64;
        if (out_off) *out_off = em->base_off + (addr - em->lo);
        if (out_run) *out_run = req ? req : avail;
        if (out_is_vmap) *out_is_vmap = (int)em->is_vmap;
        return 1;
    }
    for (unsigned i = 0; i < VKA_SEGC_SLOTS; i++) {
        if (i == mru) continue;
        vka_segc_ent *e = &c->e[i];
        if (e->valid && e->mg == cur_mg && addr >= e->lo && addr < e->hi) {
            uint64_t avail = e->hi - addr;
            if (req > avail) return 0;
            e->tick = ++c->tick;
            c->mru = (uint8_t)i;
            if (out_buf) *out_buf = e->buf_u64;
            if (out_off) *out_off = e->base_off + (addr - e->lo);
            if (out_run) *out_run = req ? req : avail;
            if (out_is_vmap) *out_is_vmap = (int)e->is_vmap;
            return 1;
        }
    }
    return 0;
}

// Insert or refresh a single contiguous segment [lo, hi) at generation cur_mg.
static inline void vka_segc_insert(vka_segc *c, uint64_t lo, uint64_t hi, uint64_t cur_mg,
                                   uint64_t buf_u64, uint64_t base_off, int is_vmap) {
    if (!c || !buf_u64 || hi <= lo) return;
    unsigned slot = 0;
    uint64_t best_tick = UINT64_MAX;
    for (unsigned i = 0; i < VKA_SEGC_SLOTS; i++) {
        vka_segc_ent *e = &c->e[i];
        if (e->valid && e->lo == lo && e->hi == hi && e->mg == cur_mg) {
            e->buf_u64 = buf_u64;
            e->base_off = base_off;
            e->is_vmap = (uint8_t)(is_vmap != 0);
            e->tick = ++c->tick;
            c->mru = (uint8_t)i;
            return;
        }
        if (!e->valid || e->mg != cur_mg) {
            slot = i;
            break;
        }
        if (e->tick < best_tick) {
            best_tick = e->tick;
            slot = i;
        }
    }
    vka_segc_ent *dst = &c->e[slot];
    dst->lo = lo;
    dst->hi = hi;
    dst->mg = cur_mg;
    dst->buf_u64 = buf_u64;
    dst->base_off = base_off;
    dst->is_vmap = (uint8_t)(is_vmap != 0);
    dst->tick = ++c->tick;
    dst->valid = 1;
    c->mru = (uint8_t)slot;
}
