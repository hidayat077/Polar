// Host ASan/UBSan test for the pure-C "A -> X -> A" Temporal Glitch Watch core.
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "../gfx/vk_android/vka_glitchwatch.h"

static void fill_solid(uint8_t *buf, int w, int h, uint8_t r, uint8_t g, uint8_t b) {
    size_t n = (size_t)w * (size_t)h;
    for (size_t i = 0; i < n; i++) { buf[i * 3] = r; buf[i * 3 + 1] = g; buf[i * 3 + 2] = b; }
}

static void fill_rect(uint8_t *buf, int w, int h, int x0, int y0, int x1, int y1, uint8_t r, uint8_t g, uint8_t b) {
    if (x0 < 0) x0 = 0; if (y0 < 0) y0 = 0;
    if (x1 > w) x1 = w; if (y1 > h) y1 = h;
    for (int y = y0; y < y1; y++) {
        for (int x = x0; x < x1; x++) {
            size_t o = ((size_t)y * (size_t)w + (size_t)x) * 3u;
            buf[o] = r; buf[o + 1] = g; buf[o + 2] = b;
        }
    }
}

static void fill_pan(uint8_t *buf, int w, int h, int shift) {
    for (int y = 0; y < h; y++) {
        for (int x = 0; x < w; x++) {
            int v = ((x + shift) % 64 < 32) ? 200 : 40;
            size_t o = ((size_t)y * (size_t)w + (size_t)x) * 3u;
            buf[o] = (uint8_t)v; buf[o + 1] = (uint8_t)v; buf[o + 2] = (uint8_t)v;
        }
    }
}

int main(void) {
    uint8_t *a = calloc(1, VKA_GW_RGB_BYTES);
    uint8_t *b = calloc(1, VKA_GW_RGB_BYTES);
    uint8_t *c = calloc(1, VKA_GW_RGB_BYTES);
    uint8_t *d = calloc(1, VKA_GW_RGB_BYTES);
    assert(a && b && c && d);

    // 1. Steady scene -> no trigger
    fill_solid(a, VKA_GW_W, VKA_GW_H, 50, 60, 70);
    fill_solid(b, VKA_GW_W, VKA_GW_H, 50, 60, 70);
    fill_solid(c, VKA_GW_W, VKA_GW_H, 50, 60, 70);
    vka_gw_result r = vka_gw_detect(a, b, c, VKA_GW_W, VKA_GW_H, 1);
    assert(!r.triggered);

    // 2. Scene cut (A -> B -> B) -> no trigger
    fill_solid(a, VKA_GW_W, VKA_GW_H, 20, 20, 20);
    fill_solid(b, VKA_GW_W, VKA_GW_H, 220, 220, 220);
    fill_solid(c, VKA_GW_W, VKA_GW_H, 220, 220, 220);
    r = vka_gw_detect(a, b, c, VKA_GW_W, VKA_GW_H, 1);
    assert(!r.triggered);

    // 3. Steady linear pan -> bridge is large, no trigger
    fill_pan(a, VKA_GW_W, VKA_GW_H, 0);
    fill_pan(b, VKA_GW_W, VKA_GW_H, 16);
    fill_pan(c, VKA_GW_W, VKA_GW_H, 32);
    r = vka_gw_detect(a, b, c, VKA_GW_W, VKA_GW_H, 1);
    assert(!r.triggered);

    // 4. Full-screen 1-frame white flash -> FULL_FLASH
    fill_solid(a, VKA_GW_W, VKA_GW_H, 30, 35, 40);
    fill_solid(b, VKA_GW_W, VKA_GW_H, 250, 250, 250);
    fill_solid(c, VKA_GW_W, VKA_GW_H, 31, 35, 41);
    r = vka_gw_detect(a, b, c, VKA_GW_W, VKA_GW_H, 1);
    assert(r.triggered && r.kind == VKA_GW_KIND_FULL_FLASH);
    assert(r.dom_r >= 245 && r.dom_g >= 245 && r.dom_b >= 245);

    // 5. Horizontal stripe (10 tiles wide x 1 tile tall) -> BAND_OR_STRIPE
    fill_solid(a, VKA_GW_W, VKA_GW_H, 40, 40, 40);
    fill_solid(b, VKA_GW_W, VKA_GW_H, 40, 40, 40);
    fill_solid(c, VKA_GW_W, VKA_GW_H, 40, 40, 40);
    fill_rect(b, VKA_GW_W, VKA_GW_H, 40, 60, 240, 80, 255, 0, 255);
    r = vka_gw_detect(a, b, c, VKA_GW_W, VKA_GW_H, 1);
    assert(r.triggered && r.kind == VKA_GW_KIND_BAND_OR_STRIPE);
    assert(r.hot_tiles == 10);
    assert(r.x0 == 40 && r.y0 == 60 && r.x1 == 240 && r.y1 == 80);

    // 6. Localized 2x2 tile blob -> LOCAL_BLOB
    fill_solid(a, VKA_GW_W, VKA_GW_H, 50, 50, 50);
    fill_solid(b, VKA_GW_W, VKA_GW_H, 50, 50, 50);
    fill_solid(c, VKA_GW_W, VKA_GW_H, 50, 50, 50);
    fill_rect(b, VKA_GW_W, VKA_GW_H, 100, 40, 140, 80, 240, 20, 20);
    r = vka_gw_detect(a, b, c, VKA_GW_W, VKA_GW_H, 1);
    assert(r.triggered && r.kind == VKA_GW_KIND_LOCAL_BLOB);
    assert(r.hot_tiles == 4);
    assert(r.x0 == 100 && r.y0 == 40 && r.x1 == 140 && r.y1 == 80);

    // 7. Sensitivity check: small 15-unit spike ignored by balanced (1), caught by sensitive (2)
    fill_solid(a, VKA_GW_W, VKA_GW_H, 50, 50, 50);
    fill_solid(b, VKA_GW_W, VKA_GW_H, 50, 50, 50);
    fill_solid(c, VKA_GW_W, VKA_GW_H, 50, 50, 50);
    fill_rect(b, VKA_GW_W, VKA_GW_H, 0, 0, 40, 20, 65, 65, 65);
    assert(!vka_gw_detect(a, b, c, VKA_GW_W, VKA_GW_H, 1).triggered);
    assert(vka_gw_detect(a, b, c, VKA_GW_W, VKA_GW_H, 2).triggered);

    // 8. Diff RGB heatmap highlights changed pixels & dims unchanged pixels
    vka_gw_make_diff_rgb(a, b, c, d, VKA_GW_W, VKA_GW_H);
    assert(d[0] == 19 && d[1] == 19 && d[2] == 19); // 65 * 3 / 10 = 19 (under diff threshold 18)
    fill_rect(b, VKA_GW_W, VKA_GW_H, 0, 0, 20, 20, 220, 220, 220);
    vka_gw_make_diff_rgb(a, b, c, d, VKA_GW_W, VKA_GW_H);
    assert(d[0] == 255 && d[2] > 100);

    free(a); free(b); free(c); free(d);
    printf("t_android_glitchwatch: OK\n");
    return 0;
}
