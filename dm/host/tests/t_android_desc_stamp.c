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

    puts("t_android_desc_stamp: PASS");
    return 0;
}
