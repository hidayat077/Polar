// Host unit test for dm/gfx/vk_android/vka_desc_stamp.h:
// verifies exact matching, invalidation on layout/pc/stage/stamp change, zero-stamp rejection, and clear.
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include "../../gfx/vk_android/vka_desc_stamp.h"

int main(void) {
    vka_push_sig s = {0};
    uint8_t st2[2] = {0, 1};
    uint64_t sp2[2] = {10, 20};
    uint64_t sp2_bad[2] = {10, 0};

    // Initially invalid
    assert(!vka_push_sig_match(&s, 0x100, 0, 2, st2, sp2));

    // Set & exact match
    vka_push_sig_set(&s, 0x100, 7, 2, st2, sp2);
    assert(s.valid);
    assert(vka_push_sig_match(&s, 0x100, 7, 2, st2, sp2));

    // Mismatch on set0, pc, nst, stage id, stamp
    assert(!vka_push_sig_match(&s, 0x200, 7, 2, st2, sp2));
    assert(!vka_push_sig_match(&s, 0x100, 8, 2, st2, sp2));
    assert(!vka_push_sig_match(&s, 0x100, 7, 1, st2, sp2));
    uint8_t st2_diff[2] = {0, 2};
    assert(!vka_push_sig_match(&s, 0x100, 7, 2, st2_diff, sp2));
    uint64_t sp2_diff[2] = {10, 21};
    assert(!vka_push_sig_match(&s, 0x100, 7, 2, st2, sp2_diff));

    // Zero stamp invalidates / never matches
    assert(!vka_push_sig_match(&s, 0x100, 7, 2, st2, sp2_bad));
    vka_push_sig_set(&s, 0x100, 7, 2, st2, sp2_bad);
    assert(!s.valid);

    // Bounds check & clear
    vka_push_sig_set(&s, 0x100, 7, 0, st2, sp2);
    assert(!s.valid);
    vka_push_sig_set(&s, 0x100, 7, VKA_DS_MAX_ST + 1, st2, sp2);
    assert(!s.valid);
    vka_push_sig_set(&s, 0x100, 7, 2, st2, sp2);
    assert(s.valid);
    vka_push_sig_clear(&s);
    assert(!s.valid);
    assert(!vka_push_sig_match(&s, 0x100, 7, 2, st2, sp2));

    // vka_swm_rp_ok(): all 5 cases
    // 1. Same rp_gen always hits (even if in_fb_any / fb_loop / cur_ims_in_rp set)
    assert(vka_swm_rp_ok(10, 10, 0, 0, 0));
    assert(vka_swm_rp_ok(10, 10, 1, 1, 1));
    // 2. Different rp_gen, clean entry and none of its images in current RP -> hit
    assert(vka_swm_rp_ok(10, 11, 0, 0, 0));
    // 3. Different rp_gen, entry had in_fb_any when cached -> miss
    assert(!vka_swm_rp_ok(10, 11, 1, 0, 0));
    // 4. Different rp_gen, entry had fb_loop != 0 when cached -> miss
    assert(!vka_swm_rp_ok(10, 11, 0, 0x1u, 0));
    // 5. Different rp_gen, clean entry whose image just entered current RP -> miss
    assert(!vka_swm_rp_ok(10, 11, 0, 0, 1));

    // vka_swm_sub_ok(): cross-submission safety
    // 1. Non-scratch entry persists across submissions
    assert(vka_swm_sub_ok(1, 1, 0));
    assert(vka_swm_sub_ok(1, 2, 0));
    assert(vka_swm_sub_ok(1, 999, 0));
    // 2. Scratch-backed entry stays valid only inside its own submission
    assert(vka_swm_sub_ok(7, 7, 1));
    assert(!vka_swm_sub_ok(7, 8, 1));
    assert(!vka_swm_sub_ok(0, 1, 1));

    puts("t_android_desc_stamp: PASS");
    return 0;
}
