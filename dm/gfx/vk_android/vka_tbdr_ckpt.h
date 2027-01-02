// Pure suffix back-propagation helper for the TBDR pass look-ahead checkpoint cache (vka_exec.c tbdr_pass_scan).
// Each segment holds one draw's own attachment usage inside a clean pass; vka_tbdr_suffix_propagate() folds the
// segments from the last draw backwards, starting from the tail ops after the last draw, so seg[i] ends up with
// the usage of the whole suffix starting at draw i (what a mid-pass split re-opening the pass there must see).
#pragma once
#include <stddef.h>
#include <stdint.h>
#include <string.h>

// Strict-aliasing-safe 64-bit word hash (tail bytes folded bytewise) used by tbdr_rt_sig / tbdr_state_sig.
static inline uint64_t vka_tbdr_mix64(uint64_t h) {
    h ^= h >> 29;
    h *= 0xbf58476d1ce4e5b9ull;
    h ^= h >> 32;
    return h;
}
static inline uint64_t vka_tbdr_hash_u64(uint64_t h, uint64_t v) {
    return vka_tbdr_mix64((h ^ v) * 0x100000001b3ull);
}
static inline uint64_t vka_tbdr_hash_bytes(uint64_t h, const void *p, size_t n) {
    const uint8_t *b = (const uint8_t *)p;
    size_t i = 0;
    while (i + 8 <= n) {
        uint64_t w;
        memcpy(&w, b + i, 8);
        h ^= w;
        h *= 0x100000001b3ull;
        i += 8;
    }
    if (i < n) {
        uint64_t tail = 0;
        memcpy(&tail, b + i, n - i);
        h ^= tail;
        h *= 0x100000001b3ull;
    }
    return vka_tbdr_mix64(h);
}

enum {
    VKA_TBDR_CKPT_MAX = 256,
    VKA_TBDR_ALLWR_OPS = 512,     // in-pass op cap once every attachment is already written (only store_dc remains)
    VKA_TBDR_POST_OPS = 32,       // post-pass op cap when clean_end is not waiting on ended_by_rt for store_none
    VKA_TBDR_POST_RT_OPS = 128,   // post-pass op cap when !all_wr && ended_by_rt (preserves ds/color_store_none across state setup)
};

// Derives which depth/stencil aspects exist on the bound depth target from vka_fmt.kind
// (3 = depth-only, 4 = stencil-only, 5 = depth+stencil; unknown format falls back conservatively to both).
static inline void vka_tbdr_ds_aspects(int has_depth_rt, int fmt_ok, uint8_t kind, int *out_has_d, int *out_has_s) {
    int hd = 0, hs = 0;
    if (has_depth_rt) {
        if (!fmt_ok) { hd = 1; hs = 1; }
        else { hd = (kind == 3u || kind == 5u); hs = (kind == 4u || kind == 5u); }
    }
    if (out_has_d) *out_has_d = hd;
    if (out_has_s) *out_has_s = hs;
}

// Returns 1 when every existing depth/stencil aspect and every bound colour attachment has been written.
static inline int vka_tbdr_all_written(int has_d, int has_s, int d_wrote, int s_wrote, uint8_t c_wrote, uint8_t all_c) {
    return (!has_d || d_wrote) && (!has_s || s_wrote) && (c_wrote & all_c) == all_c;
}

// Returns 1 if tbdr_pass_scan() can stop scanning the in-pass stream early without losing any store_none
// hint (while preserving store_dc coverage for short/medium passes up to VKA_TBDR_ALLWR_OPS ops).
static inline int vka_tbdr_inpass_stop(int all_wr, int no_dc, int dc_possible, int guard) {
    if (!all_wr) return 0;
    if (no_dc || !dc_possible) return 1;
    return guard >= VKA_TBDR_ALLWR_OPS;
}

// Returns the post-pass op cap after pass_ended becomes 1:
// - 0 (stop immediately) when neither store_dc nor ended_by_rt needs post-pass lookahead;
// - VKA_TBDR_POST_RT_OPS (128) when !all_wr && ended_by_rt so long state setup after OP_SET_RT cannot
//   falsely drop clean_end (and thus ds_store_none / color_store_none);
// - VKA_TBDR_POST_OPS (32) otherwise (short window catches immediate post-pass discards/clears).
static inline int vka_tbdr_post_limit(int all_wr, int no_dc, int ended_by_rt, int dc_possible) {
    int want_dc = !no_dc && dc_possible;
    int need_rt_clean = ended_by_rt && !all_wr;
    if (!want_dc && !need_rt_clean) return 0;
    return need_rt_clean ? VKA_TBDR_POST_RT_OPS : VKA_TBDR_POST_OPS;
}
typedef struct {
    uint8_t d_wrote, s_wrote, d_read, s_read, c_wrote;
    uint8_t no_dc;   // 1 if OP_UPDATE_UB or (OP_BARRIER followed by a draw) occurred in this segment AFTER this draw's entry
} vka_tbdr_seg;

static inline void vka_tbdr_suffix_propagate(vka_tbdr_seg *seg, int n, uint8_t tail_dw, uint8_t tail_sw, uint8_t tail_cw, uint8_t tail_no_dc) {
    uint8_t dw = tail_dw ? 1u : 0u, sw = tail_sw ? 1u : 0u, cw = tail_cw, ndc = tail_no_dc ? 1u : 0u;
    uint8_t dr = 0, sr = 0;
    for (int i = n - 1; i >= 0; i--) {
        dw |= seg[i].d_wrote ? 1u : 0u;
        sw |= seg[i].s_wrote ? 1u : 0u;
        dr |= seg[i].d_read ? 1u : 0u;
        sr |= seg[i].s_read ? 1u : 0u;
        cw |= seg[i].c_wrote;
        ndc |= seg[i].no_dc ? 1u : 0u;
        seg[i].d_wrote = dw; seg[i].s_wrote = sw; seg[i].d_read = dr; seg[i].s_read = sr;
        seg[i].c_wrote = cw; seg[i].no_dc = ndc;
    }
}
