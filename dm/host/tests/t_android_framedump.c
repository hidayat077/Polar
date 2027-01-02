// Host unit tests for vka_framedump.h (Milestone 1 pure-C core: dimension scaling, staging budget,
// RT deduplication, anomaly classification, shader aggregation, format decoding, and TSV/JSON formatting).
#define VKA_FD_CORE_ONLY 1
#include "../../gfx/vk_android/vka_framedump.h"
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

static void test_snap_dims(void) {
    uint32_t ow = 0, oh = 0;
    vka_fd_snap_dims(1280, 720, 512, &ow, &oh);
    assert(ow == 512 && oh == 288);

    vka_fd_snap_dims(720, 1280, 512, &ow, &oh);
    assert(ow == 288 && oh == 512);

    vka_fd_snap_dims(256, 128, 512, &ow, &oh);
    assert(ow == 256 && oh == 128);

    vka_fd_snap_dims(1920, 1080, 0, &ow, &oh);
    assert(ow == 1920 && oh == 1080);

    vka_fd_snap_dims(4096, 2, 512, &ow, &oh);
    assert(ow == 512 && oh == 1);

    vka_fd_snap_dims(0, 0, 512, &ow, &oh);
    assert(ow == 1 && oh == 1);
}

static void test_budget_and_dedup(void) {
    size_t cap = VKA_FD_STAGING_BUDGET_BYTES;
    assert(vka_fd_should_snap(0, 64, 0, 1u << 20, cap) == 1);
    assert(vka_fd_should_snap(64, 64, 0, 1u << 20, cap) == 0);
    assert(vka_fd_should_snap(0, 64, cap - 512, 1024, cap) == 0);
    assert(vka_fd_should_snap(0, 64, 0, 0, cap) == 0);
    assert(vka_fd_should_snap(0, 64, 0, cap + 1, cap) == 0);

    vka_fd_dedup d;
    memset(&d, 0, sizeof d);
    assert(vka_fd_dedup_lookup_or_add(&d, 101, 0, 0, 1, "p000_c0_s101.png") == NULL);
    const char *hit = vka_fd_dedup_lookup_or_add(&d, 101, 0, 0, 1, "p001_c0_s101.png");
    assert(hit && strcmp(hit, "p000_c0_s101.png") == 0);
    assert(vka_fd_dedup_lookup_or_add(&d, 101, 0, 0, 2, "p002_c0_s101.png") == NULL);
    assert(vka_fd_dedup_lookup_or_add(&d, 101, 1, 0, 1, "p003_c0_s101.png") == NULL);
}

static void test_shader_agg_and_anomalies(void) {
    vka_fd_ev ev;
    memset(&ev, 0, sizeof ev);
    ev.kind = 'R'; ev.idx = 4; ev.sub = 0; ev.w = 1280; ev.h = 720; ev.layers = 1;
    ev.ncolor = 1; ev.draws = 5; ev.skipped = 1;
    ev.c_att[0].valid = 1; ev.c_att[0].serial = 1042; ev.c_att[0].vk_fmt = VKA_FD_FMT_R16G16B16A16_SFLOAT;
    ev.c_att[0].w = 1280; ev.c_att[0].h = 720; ev.c_att[0].load_op = 1;
    strcpy(ev.c_png[0], "p004_c0_s1042_1280x720_RGBA16F.png");

    vka_fd_shpair p1 = {.vs = 0x1111, .fs = 0xaaaa, .dt = 1, .dw = 1, .dop = 2, .write_mask = 1};
    vka_fd_ev_add_shader(&ev, &p1);
    vka_fd_ev_add_shader(&ev, &p1);
    assert(ev.nsh == 1 && ev.sh[0].draws == 2);

    vka_fd_shpair p2 = {.vs = 0x2222, .fs = 0xbbbb, .dt = 1, .dw = 0, .dop = 2, .write_mask = 1};
    vka_fd_ev_add_shader(&ev, &p2);
    assert(ev.nsh == 2);

    // Direct vs indirect draws of the same shader pair stay distinct.
    vka_fd_shpair p2_ind = p2;
    p2_ind.indirect = 1;
    vka_fd_ev_add_shader(&ev, &p2_ind);
    assert(ev.nsh == 3 && ev.sh[2].indirect == 1);

    // Trigger NAN + HUGE + SKIPPED + IND + non-zero depth layer/mip formatting.
    ev.ind_draws = 1;
    ev.has_depth = 1;
    ev.d_att.valid = 1; ev.d_att.serial = 219; ev.d_att.vk_fmt = VKA_FD_FMT_D16_UNORM;
    ev.d_att.lv = 0; ev.d_att.l0 = 2; ev.d_att.layers = 1;
    float big = 2048.5f;
    uint32_t big_bits = 0;
    memcpy(&big_bits, &big, 4);
    ev.c_stat[0].valid = 1;
    ev.c_stat[0].nan = 12;
    ev.c_stat[0].nz[0] = 92160; // 10%
    ev.c_stat[0].mx[0] = big_bits;

    uint32_t nan = 0, inf = 0; float mx = 0.0f, nzp = 0.0f;
    uint32_t am = vka_fd_ev_anomalies(&ev, &nan, &inf, &mx, &nzp);
    assert((am & VKA_FD_A_NAN) && (am & VKA_FD_A_HUGE) && (am & VKA_FD_A_SKIPPED));
    assert(!(am & VKA_FD_A_ALL_ZERO));
    assert(nan == 12 && inf == 0 && fabsf(mx - 2048.5f) < 0.1f && nzp > 9.9f && nzp < 10.1f);

    // Trigger ALL_ZERO after draw
    vka_fd_ev ez;
    memset(&ez, 0, sizeof ez);
    ez.kind = 'R'; ez.idx = 5; ez.ncolor = 1; ez.draws = 3;
    ez.c_att[0].valid = 1; ez.c_att[0].w = 64; ez.c_att[0].h = 64;
    ez.c_stat[0].valid = 1;
    assert(vka_fd_ev_anomalies(&ez, NULL, NULL, NULL, NULL) == VKA_FD_A_ALL_ZERO);

    char tsv[4096], anom[1024], man[1024];
    int acnt = 0;
    vka_fd_ev list[2] = {ev, ez};
    size_t tn = vka_fd_format_passes_tsv(list, 2, tsv, sizeof tsv);
    assert(tn > 0 && strstr(tsv, "idx\tkind\tsub\t") != NULL);
    assert(strstr(tsv, "p004_c0_s1042_1280x720_RGBA16F.png") != NULL);
    assert(strstr(tsv, "ds:s219[a2](D16,LOAD)") != NULL);
    assert(strstr(tsv, "IND") != NULL);
    assert(strstr(tsv, "NAN") != NULL && strstr(tsv, "ZERO") != NULL);

    vka_fd_format_anomalies(list, 2, anom, sizeof anom, &acnt);
    assert(acnt == 2 && strstr(anom, "[NAN]") != NULL && strstr(anom, "[ALL_ZERO]") != NULL);

    size_t mn = vka_fd_format_manifest_json(2673, VKA_FD_M_FRAME, 2, 1, acnt, "Turnip \"Adreno\"\\650", 0x5143, 0x06050002, 512, 64, 0, man, sizeof man);
    assert(mn > 0 && strstr(man, "\"frame\": 2673") != NULL);
    assert(strstr(man, "Turnip \\\"Adreno\\\"\\\\650") != NULL);
}

static void test_decode_to_rgb(void) {
    // 2x1 RGBA16F: pixel 0 = (1.0, 0.0, 0.0, 1.0), pixel 1 = NaN -> magenta (255, 0, 255)
    uint16_t src16[8] = {0x3c00, 0x0000, 0x0000, 0x3c00, 0x7e00, 0x0000, 0x0000, 0x3c00};
    uint8_t rgb[6] = {0};
    assert(vka_fd_decode_to_rgb((const uint8_t *)src16, 2, 1, VKA_FD_FMT_R16G16B16A16_SFLOAT, 0, rgb, 2, 1) == 1);
    assert(rgb[0] == 255 && rgb[1] == 0 && rgb[2] == 0);
    assert(rgb[3] == 255 && rgb[4] == 0 && rgb[5] == 255);

    // 2x1 BGRA8 -> RGB8
    uint8_t bgra[8] = {10, 20, 30, 255, 40, 50, 60, 255};
    assert(vka_fd_decode_to_rgb(bgra, 2, 1, VKA_FD_FMT_B8G8R8A8_UNORM, 0, rgb, 2, 1) == 1);
    assert(rgb[0] == 30 && rgb[1] == 20 && rgb[2] == 10);

    // 2x1 D32F auto-normalized [0.25, 0.75] -> [0, 255]
    float depth[2] = {0.25f, 0.75f};
    assert(vka_fd_decode_to_rgb((const uint8_t *)depth, 2, 1, VKA_FD_FMT_D32_SFLOAT, 0, rgb, 2, 1) == 1);
    assert(rgb[0] == 0 && rgb[3] == 255);
}

int main(void) {
    test_snap_dims();
    test_budget_and_dedup();
    test_shader_agg_and_anomalies();
    test_decode_to_rgb();
    printf("t_android_framedump: OK\n");
    return 0;
}
