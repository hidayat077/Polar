// Host unit test for dm/gfx/vk_android/vka_tex_lazy.h:
// verifies idle margin scaling with PFB backoff stride, strict deferral guards, and wake-up actions.
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include "../../gfx/vk_android/vka_tex_lazy.h"

int main(void) {
    // 1. Idle margin scales with PFB backoff stride, floored at 16 frames
    assert(vka_tl_idle_margin(0) == 16);
    assert(vka_tl_idle_margin(1) == 16);
    assert(vka_tl_idle_margin(8) == 16);
    assert(vka_tl_idle_margin(9) == 17);
    assert(vka_tl_idle_margin(60) == 68);

    // 2. Basic deferral when all guards pass
    assert(vka_tl_should_defer(1, 1, 0, 0, 0, 0, 0, 0, 0, 1, 100, 117, 1) == 1);
    // Exact boundary: cur - last == 16 is NOT enough (strictly > margin)
    assert(vka_tl_should_defer(1, 1, 0, 0, 0, 0, 0, 0, 0, 1, 100, 116, 1) == 0);
    // cur < last (underflow guard)
    assert(vka_tl_should_defer(1, 1, 0, 0, 0, 0, 0, 0, 0, 1, 200, 100, 1) == 0);
    // last_frame == 0 never defers (uninitialized/just made)
    assert(vka_tl_should_defer(1, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 500, 1) == 0);

    // 3. Respects elevated PFB backoff stride
    assert(vka_tl_should_defer(1, 1, 0, 0, 0, 0, 0, 0, 0, 1, 100, 168, 60) == 0);
    assert(vka_tl_should_defer(1, 1, 0, 0, 0, 0, 0, 0, 0, 1, 100, 169, 60) == 1);

    // 4. Every individual safety guard blocks deferral
    assert(vka_tl_should_defer(0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 10, 500, 1) == 0);   // lazy off
    assert(vka_tl_should_defer(1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 10, 500, 1) == 0);   // untracked
    assert(vka_tl_should_defer(1, 1, 1, 0, 0, 0, 0, 0, 0, 1, 10, 500, 1) == 0);   // gpu_owned
    assert(vka_tl_should_defer(1, 1, 0, 1, 0, 0, 0, 0, 0, 1, 10, 500, 1) == 0);   // video
    assert(vka_tl_should_defer(1, 1, 0, 0, 1, 0, 0, 0, 0, 1, 10, 500, 1) == 0);   // vpool
    assert(vka_tl_should_defer(1, 1, 0, 0, 0, 1, 0, 0, 0, 1, 10, 500, 1) == 0);   // level child
    assert(vka_tl_should_defer(1, 1, 0, 0, 0, 0, 1, 0, 0, 1, 10, 500, 1) == 0);   // level parent
    assert(vka_tl_should_defer(1, 1, 0, 0, 0, 0, 0, 1, 0, 1, 10, 500, 1) == 0);   // hot.dyn
    assert(vka_tl_should_defer(1, 1, 0, 0, 0, 0, 0, 0, 1, 1, 10, 500, 1) == 0);   // storage image
    assert(vka_tl_should_defer(1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 10, 500, 1) == 0);   // PFB inactive

    // 5. Wake actions
    assert(vka_tl_wake_action(0, 1, 0, 0, 1) == VKA_TL_ACT_NONE);
    assert(vka_tl_wake_action(1, 1, 0, 0, 1) == VKA_TL_ACT_UPLOAD);
    assert(vka_tl_wake_action(1, 1, 0, 1, 1) == VKA_TL_ACT_CLEAR);   // pool finalized
    assert(vka_tl_wake_action(1, 1, 1, 0, 1) == VKA_TL_ACT_CLEAR);   // became gpu_owned
    assert(vka_tl_wake_action(1, 0, 0, 0, 1) == VKA_TL_ACT_CLEAR);   // no longer tracked
    assert(vka_tl_wake_action(1, 1, 0, 0, 0) == VKA_TL_ACT_CLEAR);   // no mem

    puts("t_android_tex_lazy: PASS");
    return 0;
}
