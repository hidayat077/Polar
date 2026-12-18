// Live render-pass attachment-write predicates (vka_draw.c bar_hazard / depth split, Batch 9):
// a sample of a pass attachment is a RAW feedback hazard only when the pass has written that
// attachment (colour: cwrote; depth/stencil: dwrote / swrote); a sample of a never-written
// attachment is a read-after-read and does not need the pass to end. Pure C, no Vulkan, so the
// host unit test (dm/host/tests/t_android_gw_opt.c) can check every case.
#pragma once
#include <stdint.h>

// in_pass_kind: 1 = colour attachment (vka_tex_id_in_pass_rec), 2 = depth / stencil attachment,
// 0 = not a pass attachment. cwrote: any colour target written/cleared in the pass so far;
// dwrote / swrote: depth / stencil written or cleared in the pass so far.
// 1 = the pass must end before the draw samples it (RAW), 0 = read-after-read (no split).
static inline int vka_pass_inpass_is_raw(int in_pass_kind, uint8_t cwrote, uint8_t dwrote, uint8_t swrote) {
    if (in_pass_kind == 1) return cwrote != 0;
    if (in_pass_kind == 2) return (dwrote || swrote) != 0;
    return 0;
}

// The depth pass-split predicate of draw_body (vka_draw.c):
//   (this draw samples the depth attachment && the pass continued over the same RT && the pass
//    wrote depth/stencil) = RAW, or (this draw writes depth/stencil && a draw of the pass sampled it)
//    = WAR. A sample with no depth/stencil write in the pass is a read-after-read (0).
static inline int vka_pass_depth_hazard(int ds_sampled, int rt_cont, int dw_this, int dread, uint8_t dwrote, uint8_t swrote) {
    return (ds_sampled && rt_cont && (dwrote || swrote)) || (dw_this && dread);
}
