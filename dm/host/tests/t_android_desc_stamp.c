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

    // vka_push_sig_set_ex() and vka_push_sig_ubo_elig(): delta-UBO fast path checks
    uint16_t base2[2] = {0, 12}, nw2[2] = {12, 8};
    uint8_t patch_none[2] = {0, 0}, patch_vs[2] = {1, 0};
    vka_push_sig_set_ex(&s, 0x100, 7, 2, st2, base2, nw2, sp2);
    assert(s.valid && s.st_base[0] == 0 && s.st_base[1] == 12 && s.st_nw[0] == 12 && s.st_nw[1] == 8);
    assert(!vka_push_sig_ubo_elig(&s, 0x100, 7, 2, st2, base2, nw2, sp2, patch_none));
    assert(vka_push_sig_ubo_elig(&s, 0x100, 7, 2, st2, base2, nw2, sp2, patch_vs));
    uint16_t base2_bad[2] = {0, 11}, nw2_bad[2] = {12, 9};
    assert(!vka_push_sig_ubo_elig(&s, 0x100, 7, 2, st2, base2_bad, nw2, sp2, patch_vs));
    assert(!vka_push_sig_ubo_elig(&s, 0x100, 7, 2, st2, base2, nw2_bad, sp2, patch_vs));
    assert(!vka_push_sig_ubo_elig(&s, 0x100, 7, 2, st2, base2, nw2, sp2_diff, patch_vs));
    assert(!vka_push_sig_ubo_elig(&s, 0x100, 8, 2, st2, base2, nw2, sp2, patch_vs));
    assert(!vka_push_sig_ubo_elig(&s, 0x200, 7, 2, st2, base2, nw2, sp2, patch_vs));
    assert(!vka_push_sig_ubo_elig(&s, 0x100, 7, 2, st2_diff, base2, nw2, sp2, patch_vs));

    // vka_treg_mark_seen_word() / vka_treg_bound_on_reg(): narrowed treg() invalidation
    _Atomic uint64_t seen_word = 0;
    _Atomic uint32_t bound_gen = 0;
    const uint64_t bit_a = 1ull << 3, bit_b = 1ull << 17;
    // (a) registering a never-seen ID does not bump bound_gen (NULL chunk or unset bit)
    assert(vka_treg_bound_on_reg(NULL, bit_a, 0, &bound_gen) == 0);
    assert(atomic_load(&bound_gen) == 0);
    assert(vka_treg_bound_on_reg(&seen_word, bit_a, 0, &bound_gen) == 0);
    assert(atomic_load(&bound_gen) == 0);
    // (b) overwriting a previously seen ID bumps bound_gen and clears its seen bit
    vka_treg_mark_seen_word(&seen_word, bit_a);
    assert((atomic_load(&seen_word) & bit_a) != 0);
    vka_treg_mark_seen_word(&seen_word, bit_b);
    assert(vka_treg_bound_on_reg(&seen_word, bit_a, 0, &bound_gen) == 1);
    assert(atomic_load(&bound_gen) == 1);
    assert((atomic_load(&seen_word) & bit_a) == 0);
    assert((atomic_load(&seen_word) & bit_b) != 0);   // unrelated bit untouched
    // Subsequent overwrite without re-observing does not bump again
    assert(vka_treg_bound_on_reg(&seen_word, bit_a, 0, &bound_gen) == 0);
    assert(atomic_load(&bound_gen) == 1);
    // (c) replacing a live image/tbuf mapping bumps bound_gen even if not seen
    assert(vka_treg_bound_on_reg(NULL, bit_a, 1, &bound_gen) == 1);
    assert(atomic_load(&bound_gen) == 2);
    assert(vka_treg_bound_on_reg(&seen_word, bit_a, 1, &bound_gen) == 1);
    assert(atomic_load(&bound_gen) == 3);
    // (d) high 32-bit g_tgen change always changes packed draw gen
    uint64_t g0 = ((uint64_t)1u << 32) | atomic_load(&bound_gen);
    uint64_t g1 = ((uint64_t)2u << 32) | atomic_load(&bound_gen);
    assert(g0 != g1);

    puts("t_android_desc_stamp: PASS");
    return 0;
}
