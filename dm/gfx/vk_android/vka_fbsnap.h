// Barrier-scoped colour-feedback snapshots: pure policy shared by the Android backend and host tests.
// No Vulkan types or headers belong here. The backend stores VkImage handles in the uint64_t image key.
#ifndef VKA_FBSNAP_H
#define VKA_FBSNAP_H
#include <stdint.h>
#include <string.h>

#define VKA_FBSNAP_SLOTS 8
#define VKA_FBSNAP_NO_SDC_CAP 64
#define VKA_FBSNAP_COLOR_BIT 1u
#define VKA_FBSNAP_DEPTH_BIT 2u

enum { VKA_FBS_OFF = 0, VKA_FBS_REUSE = 1, VKA_FBS_ALL = 2 };
enum { VKA_FBS_DIRECT = 0, VKA_FBS_FRESH = 1, VKA_FBS_REUSED = 2, VKA_FBS_FALLBACK = 3 };

typedef struct {
    uint64_t serial, image;
    uint32_t level, layer, w, h;
    int32_t image_fmt;
} vka_fbs_key;

typedef struct {
    int valid;
    uint64_t serial, image;
    uint32_t level, layer, w, h;
    int32_t image_fmt;
    uint64_t bar_gen, sub_id, bytes;
} vka_fbs_slot;

typedef struct {
    uint64_t bar_gen, sub_id;
    uint8_t pass_wmask, pass_rmask;
    int prev_substituted;
    uint32_t next_slot;
    uint64_t live_bytes, retired_bytes;
    vka_fbs_slot slot[VKA_FBSNAP_SLOTS];
    uint64_t no_store_dc[VKA_FBSNAP_NO_SDC_CAP];
    uint32_t no_store_dc_n, no_store_dc_next;
} vka_fbs_state;

typedef struct {
    int kind, slot, evicted, split, fresh, substitute;
} vka_fbs_plan;

typedef struct {
    uint32_t unhandled;
    int audit_hit;
} vka_fbs_audit;

static inline int vka_fbs_mode(const char *env) {
    if (!env || !*env || !strcmp(env, "1")) return VKA_FBS_REUSE;
    if (!strcmp(env, "0")) return VKA_FBS_OFF;
    if (!strcmp(env, "all") || !strcmp(env, "2")) return VKA_FBS_ALL;
    return VKA_FBS_REUSE;
}
static inline uint64_t vka_fbs_cap_mib(uint64_t mib) {
    return mib > UINT64_MAX / (1024u * 1024u) ? UINT64_MAX : mib * (1024u * 1024u);
}
static inline void vka_fbs_init(vka_fbs_state *st, uint64_t sub_id) {
    memset(st, 0, sizeof *st); st->bar_gen = 1; st->sub_id = sub_id;
}
static inline void vka_fbs_pass_begin(vka_fbs_state *st) { st->pass_wmask = st->pass_rmask = 0; }
static inline void vka_fbs_pass_end(vka_fbs_state *st) { st->pass_wmask = st->pass_rmask = 0; }
static inline void vka_fbs_note_barrier(vka_fbs_state *st, uint32_t bits) {
    if (bits) { if (++st->bar_gen == 0) st->bar_gen = 1; }
}
static inline void vka_fbs_submission(vka_fbs_state *st, uint64_t sub_id) { st->sub_id = sub_id; }
static inline int vka_fbs_key_identity(const vka_fbs_key *k, const vka_fbs_slot *s) {
    return s->valid && s->serial == k->serial && s->image == k->image && s->level == k->level && s->layer == k->layer;
}
static inline int vka_fbs_key_match(const vka_fbs_key *k, const vka_fbs_slot *s) {
    return vka_fbs_key_identity(k, s) && s->w == k->w && s->h == k->h && s->image_fmt == k->image_fmt;
}
static inline int vka_fbs_direct(vka_fbs_state *st, int mode, unsigned colour_slot, uint8_t draw_wmask) {
    if (mode != VKA_FBS_REUSE || colour_slot >= 8) return 0;
    uint8_t bit = (uint8_t)(1u << colour_slot);
    if ((draw_wmask | st->pass_wmask) & bit) return 0;
    st->pass_rmask |= bit;
    return 1;
}
static inline int vka_fbs_war(const vka_fbs_state *st, int mode, uint8_t draw_wmask) {
    return mode && (draw_wmask & st->pass_rmask) != 0;
}
static inline int vka_fbs_reuse_war(const vka_fbs_state *st, unsigned colour_slot) {
    return colour_slot < 8 && (st->pass_rmask & (uint8_t)(1u << colour_slot)) != 0;
}
static inline void vka_fbs_note_write(vka_fbs_state *st, uint8_t draw_wmask) { st->pass_wmask |= draw_wmask; }
static inline void vka_fbs_draw_commit(vka_fbs_state *st, uint8_t draw_wmask, uint8_t draw_rmask) {
    st->pass_wmask |= draw_wmask;
    st->pass_rmask |= draw_rmask;
}

// Reserve a cache slot and its byte budget. The caller performs allocation/copy afterwards.
// evicted is -1, or the old slot index whose Vulkan objects must be retired through vka_after().
// bytes is 0 for an in-place same-shape refresh, otherwise the new image's memory-requirement size.
static inline vka_fbs_plan vka_fbs_reserve(vka_fbs_state *st, int mode, const vka_fbs_key *k,
                                            uint64_t sub_id, unsigned colour_slot,
                                            uint8_t draw_wmask, uint64_t bytes, uint64_t cap_bytes) {
    vka_fbs_plan p = {VKA_FBS_FALLBACK, -1, -1, 0, 0, 0};
    (void)draw_wmask;
    if (mode != VKA_FBS_REUSE && mode != VKA_FBS_ALL) return p;
    st->sub_id = sub_id;
    int idx = -1;
    for (int i = 0; i < VKA_FBSNAP_SLOTS; i++) if (vka_fbs_key_identity(k, &st->slot[i])) { idx = i; break; }
    if (idx >= 0 && mode != VKA_FBS_ALL && vka_fbs_key_match(k, &st->slot[idx]) &&
        st->slot[idx].bar_gen == st->bar_gen && st->slot[idx].sub_id == sub_id) {
        p.kind = VKA_FBS_REUSED; p.slot = idx; p.substitute = 1;
        p.split = vka_fbs_reuse_war(st, colour_slot);
        return p;
    }
    if (idx < 0) {
        idx = (int)(st->next_slot++ % VKA_FBSNAP_SLOTS);
        if (st->slot[idx].valid) p.evicted = idx;
    } else if (!vka_fbs_key_match(k, &st->slot[idx]) || st->slot[idx].bytes != bytes) {
        // A changed image identity, shape/format, or allocation size replaces its device object.
        // For a same-shape byte refresh bytes is 0 and the existing object is overwritten.
        if (bytes || !vka_fbs_key_match(k, &st->slot[idx])) p.evicted = idx;
    }
    if (bytes && cap_bytes && (bytes > cap_bytes || st->live_bytes > cap_bytes - bytes || st->retired_bytes > cap_bytes - st->live_bytes - bytes)) {
        p.evicted = -1;
        return p;
    }
    vka_fbs_slot *s = &st->slot[idx];
    if (p.evicted >= 0) {
        st->live_bytes -= s->bytes;
        st->retired_bytes += s->bytes;
    }
    s->valid = 1; s->serial = k->serial; s->image = k->image; s->level = k->level; s->layer = k->layer;
    s->w = k->w; s->h = k->h; s->image_fmt = k->image_fmt; s->bar_gen = st->bar_gen; s->sub_id = sub_id;
    if (bytes) { s->bytes = bytes; st->live_bytes += bytes; }
    p.kind = VKA_FBS_FRESH; p.slot = idx; p.split = 1; p.fresh = 1; p.substitute = 1;
    return p;
}
static inline void vka_fbs_retired(vka_fbs_state *st, uint64_t bytes) {
    st->retired_bytes = bytes < st->retired_bytes ? st->retired_bytes - bytes : 0;
}
static inline int vka_fbs_rebind(vka_fbs_state *st, int substituted_this_draw) {
    int r = st->prev_substituted || substituted_this_draw;
    st->prev_substituted = substituted_this_draw != 0;
    return r;
}
static inline uint64_t vka_fbs_mix64(uint64_t x) {
    x += 0x9e3779b97f4a7c15ull;
    x = (x ^ (x >> 30)) * 0xbf58476d1ce4e5b9ull;
    x = (x ^ (x >> 27)) * 0x94d049bb133111ebull;
    return x ^ (x >> 31);
}
static inline uint64_t vka_fbs_pass_sig(uint32_t ncolor, uint32_t w, uint32_t h,
                                        int32_t df, int32_t sf, const int32_t cf[8]) {
    uint64_t h0 = vka_fbs_mix64(((uint64_t)w << 32) | (uint64_t)h);
    h0 = vka_fbs_mix64(h0 ^ (uint64_t)ncolor);
    h0 = vka_fbs_mix64(h0 ^ (((uint64_t)(uint32_t)df << 32) | (uint64_t)(uint32_t)sf));
    uint32_t lim = ncolor < 8 ? ncolor : 8;
    if (cf) for (uint32_t i = 0; i < lim; i++)
        h0 = vka_fbs_mix64(h0 ^ ((uint64_t)(uint32_t)cf[i] + ((uint64_t)i << 32)));
    return h0 ? h0 : 1;
}
static inline int vka_fbs_no_store_dc_has(const vka_fbs_state *st, uint64_t sig) {
    if (!st->no_store_dc_n || !sig) return 0;
    for (uint32_t i = 0; i < st->no_store_dc_n && i < VKA_FBSNAP_NO_SDC_CAP; i++)
        if (st->no_store_dc[i] == sig) return 1;
    return 0;
}
static inline void vka_fbs_no_store_dc_add(vka_fbs_state *st, uint64_t sig) {
    if (!sig || vka_fbs_no_store_dc_has(st, sig)) return;
    uint32_t idx = st->no_store_dc_next % VKA_FBSNAP_NO_SDC_CAP;
    st->no_store_dc[idx] = sig;
    st->no_store_dc_next = (idx + 1u) % VKA_FBSNAP_NO_SDC_CAP;
    if (st->no_store_dc_n < VKA_FBSNAP_NO_SDC_CAP) st->no_store_dc_n++;
}
// Remaining aspects for the dynamic feedback-loop state / audit. Colour is cleared only when every
// colour binding was handled and no pool read, allocation/view error or other residual feedback remains.
static inline vka_fbs_audit vka_fbs_audit_gate(uint32_t seen, int handled_color_all, int pool_reads,
                                                int fb_loop, int audit_on) {
    uint32_t left = seen;
    if (handled_color_all && !pool_reads) left &= ~VKA_FBSNAP_COLOR_BIT;
    return (vka_fbs_audit){left, !fb_loop && audit_on && left != 0};
}
#endif
