// Host unit test for dm/gfx/vk_android/vka_fb_view_memo.h (C3 g_vm_fb pass-scoped memo).
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include "../../gfx/vk_android/vka_fb_view_memo.h"

int main(void) {
    vka_vmfb_ent tab[VKA_VMFB_SLOTS] = {0};
    uint32_t fb_gen = 1, mask = 0;

    // Empty table misses
    assert(!vka_vmfb_find(tab, 42, 7, 1, 0, 3, 5, 9, fb_gen, &mask));
    assert(mask == 0);

    // Store with non-zero fb_loop_mask and verify hit replays exact mask & fields
    assert(vka_vmfb_store(tab, 42, 7, 1, 0, 3, 5, 9, fb_gen, 11, 0x12340000u, 0xabcd1234ull, 5, 0x101u));
    vka_vmfb_ent *hit = vka_vmfb_find(tab, 42, 7, 1, 0, 3, 5, 9, fb_gen, &mask);
    assert(hit && hit->im_ptr == 0x12340000u && hit->view_handle == 0xabcd1234ull && hit->layout == 5 && hit->stamp_sub == 11);
    assert(mask == 0x101u);

    // fb_gen change (vka_tex_feedback / vka_tex_sub_begin) invalidates immediately
    uint32_t fb_gen2 = vka_vmfb_next_gen(fb_gen);
    assert(fb_gen2 != fb_gen && fb_gen2 != 0);
    assert(!vka_vmfb_find(tab, 42, 7, 1, 0, 3, 5, 9, fb_gen2, &mask));
    assert(mask == 0);

    // vka_vmfb_next_gen wraps past UINT32_MAX to 1 (never 0)
    assert(vka_vmfb_next_gen(UINT32_MAX) == 1u);

    // tgen, texture ver, and sampler sver changes invalidate immediately
    assert(!vka_vmfb_find(tab, 42, 7, 1, 0, 3, 5, 10, fb_gen, &mask));
    assert(!vka_vmfb_find(tab, 42, 7, 1, 0, 4, 5, 9, fb_gen, &mask));
    assert(!vka_vmfb_find(tab, 42, 7, 1, 0, 3, 6, 9, fb_gen, &mask));

    // sid, dim, and storage mismatches never alias
    assert(!vka_vmfb_find(tab, 42, 8, 1, 0, 3, 5, 9, fb_gen, &mask));
    assert(!vka_vmfb_find(tab, 42, 7, 2, 0, 3, 5, 9, fb_gen, &mask));
    assert(!vka_vmfb_find(tab, 42, 7, 1, 1, 3, 5, 9, fb_gen, &mask));
    assert(!vka_vmfb_store(tab, 42, 7, 1, 1, 3, 5, 9, fb_gen, 11, 0x12340000u, 0x9999ull, 5, 0));
    assert(vka_vmfb_find(tab, 42, 7, 1, 0, 3, 5, 9, fb_gen, &mask) != NULL);
    assert(mask == 0x101u);

    // Zero fb_gen / invalid id / zero view refused
    assert(!vka_vmfb_store(tab, 42, 7, 1, 0, 3, 5, 9, 0, 11, 0x12340000u, 0xabcdull, 5, 0));
    assert(!vka_vmfb_store(tab, 0, 7, 1, 0, 3, 5, 9, fb_gen, 11, 0x12340000u, 0xabcdull, 5, 0));
    assert(!vka_vmfb_store(tab, 42, 7, 1, 0, 3, 5, 9, fb_gen, 11, 0x12340000u, 0, 5, 0));

    puts("t_android_fb_view_memo: PASS");
    return 0;
}
