// Host ASan/UBSan test for the pure-C 64-frame Blackbox Flight Recorder.
#include <assert.h>
#include <stdio.h>
#include <string.h>
#include "../gfx/vk_android/vka_blackbox.h"

int main(void) {
    vka_bb_ring ring;
    vka_bb_ring_reset(&ring);
    assert(vka_bb_ring_cur(&ring) == NULL);

    // Fill past wrap-around (100 frames into 64-slot ring)
    for (uint64_t f = 1; f <= 100; f++) {
        vka_bb_frame *e = vka_bb_ring_begin(&ring, f);
        assert(e && e->frame == f);
        e->draws = 1200;
        e->passes = 80;
        e->wp_faults = 20;
        vka_bb_note_rt(e, 1008, 568, 1008, 568);
        if (f == 98) {
            e->main_rt_w = 0; e->main_rt_h = 0;
            vka_bb_note_rt(e, 1064, 596, 1008, 568);
            assert(e->flags & VKA_BB_F_DRS_CHANGED);
            e->new_images = 5;
            e->last_new_tex_serial = 4812;
            e->wp_faults = 300;
            e->copyback_waits = 1;
            e->last_copyback_serial = 3530;
            e->ubwc_fallbacks = 1;
        }
    }

    // Old frame evicted by wrap-around
    assert(vka_bb_ring_find(&ring, 1) == NULL);
    assert(vka_bb_ring_find(&ring, 36) == NULL);
    assert(vka_bb_ring_find(&ring, 37) != NULL);
    assert(vka_bb_ring_find(&ring, 98) != NULL);

    char out[2048];
    size_t n = vka_bb_format_report(
        vka_bb_ring_find(&ring, 96),
        vka_bb_ring_find(&ring, 97),
        vka_bb_ring_find(&ring, 98),
        vka_bb_ring_find(&ring, 99),
        out, sizeof out);
    assert(n > 0);
    assert(strstr(out, "DRS_RESIZE(1008x568->1064x596)") != NULL);
    assert(strstr(out, "NEW_IMAGES(+5,last=#4812)") != NULL);
    assert(strstr(out, "WP_SPIKE(300 vs 20)") != NULL);
    assert(strstr(out, "COPYBACK_WAIT(1,tex#3530)") != NULL);
    assert(strstr(out, "UBWC_FALLBACK(1)") != NULL);

    // Normal frame reports no anomalies
    n = vka_bb_format_report(
        vka_bb_ring_find(&ring, 80),
        vka_bb_ring_find(&ring, 81),
        vka_bb_ring_find(&ring, 82),
        vka_bb_ring_find(&ring, 83),
        out, sizeof out);
    assert(n > 0);
    assert(strstr(out, "anomalies@F*: none") != NULL);

    printf("t_android_blackbox: OK\n");
    return 0;
}
