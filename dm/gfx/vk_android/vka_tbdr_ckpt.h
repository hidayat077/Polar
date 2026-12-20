// Pure suffix back-propagation helper for the TBDR pass look-ahead checkpoint cache (vka_exec.c tbdr_pass_scan).
// Each segment holds one draw's own attachment usage inside a clean pass; vka_tbdr_suffix_propagate() folds the
// segments from the last draw backwards, starting from the tail ops after the last draw, so seg[i] ends up with
// the usage of the whole suffix starting at draw i (what a mid-pass split re-opening the pass there must see).
#pragma once
#include <stdint.h>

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
