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

enum { VKA_TBDR_CKPT_MAX = 256 };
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
