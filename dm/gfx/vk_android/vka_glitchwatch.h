// Temporal Glitch Watch (pure-C "A -> X -> A" sandwich detector + diff generator).
// Runs entirely on 320x180 RGB8 thumbnails so dm/host/tests/t_android_glitchwatch.c
// validates detection, classification, bbox, and cooldown under ASan/UBSan on Linux.
#pragma once
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

enum {
    VKA_GW_W = 320,
    VKA_GW_H = 180,
    VKA_GW_TILES_X = 16,
    VKA_GW_TILES_Y = 9,
    VKA_GW_TILE_W = VKA_GW_W / VKA_GW_TILES_X, // 20
    VKA_GW_TILE_H = VKA_GW_H / VKA_GW_TILES_Y, // 20
    VKA_GW_NTILES = VKA_GW_TILES_X * VKA_GW_TILES_Y, // 144
    VKA_GW_RGB_BYTES = VKA_GW_W * VKA_GW_H * 3,
    VKA_GW_MAX_EVENTS_HARD = 16,
    VKA_GW_DEFAULT_MAX_EVENTS = 5,
    VKA_GW_COOLDOWN_FRAMES = 3,
};

enum {
    VKA_GW_KIND_NONE = 0,
    VKA_GW_KIND_LOCAL_BLOB = 1,
    VKA_GW_KIND_BAND_OR_STRIPE = 2,
    VKA_GW_KIND_FULL_FLASH = 3,
    VKA_GW_KIND_MANUAL = 4,
};

typedef struct {
    int triggered;
    int kind;
    int hot_tiles;
    float d_prev, d_next, d_bridge;
    int x0, y0, x1, y1; // bounding box of hot tiles (pixel coords)
    uint8_t dom_r, dom_g, dom_b;
} vka_gw_result;

static inline const char *vka_gw_kind_name(int kind) {
    switch (kind) {
    case VKA_GW_KIND_LOCAL_BLOB:     return "LOCAL_BLOB";
    case VKA_GW_KIND_BAND_OR_STRIPE: return "BAND_OR_STRIPE";
    case VKA_GW_KIND_FULL_FLASH:     return "FULL_FLASH";
    case VKA_GW_KIND_MANUAL:         return "MANUAL";
    default:                         return "NONE";
    }
}

static inline int vka_gw_iabs(int x) { return x < 0 ? -x : x; }

// Sensitivity: 1 = balanced (default), 2 = sensitive, 3 = strict.
static inline void vka_gw_thresholds(int sens, float *tile_spike, float *frame_spike,
                                     float *bridge_ratio, int *min_hot_tiles) {
    if (sens == 2) {
        *tile_spike = 12.0f; *frame_spike = 10.0f; *bridge_ratio = 0.45f; *min_hot_tiles = 2;
    } else if (sens == 3) {
        *tile_spike = 26.0f; *frame_spike = 20.0f; *bridge_ratio = 0.30f; *min_hot_tiles = 3;
    } else {
        *tile_spike = 18.0f; *frame_spike = 14.0f; *bridge_ratio = 0.40f; *min_hot_tiles = 2;
    }
}

// Evaluates three consecutive RGB8 thumbnails (prev = F-1, cur = F, next = F+1).
static inline vka_gw_result vka_gw_detect(const uint8_t *prev, const uint8_t *cur, const uint8_t *next,
                                          int w, int h, int sens) {
    vka_gw_result res;
    memset(&res, 0, sizeof res);
    if (!prev || !cur || !next || w <= 0 || h <= 0) return res;

    int tx_n = (w >= 16) ? VKA_GW_TILES_X : 1;
    int ty_n = (h >= 9)  ? VKA_GW_TILES_Y : 1;
    int tw = w / tx_n;
    int th = h / ty_n;
    if (tw <= 0 || th <= 0) return res;

    float t_spike = 18.0f, f_spike = 14.0f, br_ratio = 0.40f;
    int min_hot = 2;
    vka_gw_thresholds(sens, &t_spike, &f_spike, &br_ratio, &min_hot);

    double sum_prev = 0.0, sum_next = 0.0, sum_bridge = 0.0;
    double hot_r = 0.0, hot_g = 0.0, hot_b = 0.0;
    uint64_t hot_px = 0;
    int ntiles = tx_n * ty_n;
    int bx0 = w, by0 = h, bx1 = 0, by1 = 0;

    for (int ty = 0; ty < ty_n; ty++) {
        for (int tx = 0; tx < tx_n; tx++) {
            int px0 = tx * tw, py0 = ty * th;
            int px1 = (tx == tx_n - 1) ? w : (px0 + tw);
            int py1 = (ty == ty_n - 1) ? h : (py0 + th);
            double tp = 0.0, tn = 0.0, tb = 0.0;
            double tr = 0.0, tg = 0.0, tbl = 0.0;
            uint32_t cnt = 0;
            for (int y = py0; y < py1; y++) {
                size_t row = (size_t)y * (size_t)w * 3u;
                for (int x = px0; x < px1; x++) {
                    size_t o = row + (size_t)x * 3u;
                    int pr = prev[o], pg = prev[o + 1], pb = prev[o + 2];
                    int cr = cur[o],  cg = cur[o + 1],  cb = cur[o + 2];
                    int nr = next[o], ng = next[o + 1], nb = next[o + 2];
                    tp += (double)(vka_gw_iabs(cr - pr) + vka_gw_iabs(cg - pg) + vka_gw_iabs(cb - pb)) / 3.0;
                    tn += (double)(vka_gw_iabs(cr - nr) + vka_gw_iabs(cg - ng) + vka_gw_iabs(cb - nb)) / 3.0;
                    tb += (double)(vka_gw_iabs(pr - nr) + vka_gw_iabs(pg - ng) + vka_gw_iabs(pb - nb)) / 3.0;
                    tr += (double)cr; tg += (double)cg; tbl += (double)cb;
                    cnt++;
                }
            }
            if (!cnt) continue;
            float mp = (float)(tp / cnt), mn = (float)(tn / cnt), mb = (float)(tb / cnt);
            sum_prev += mp; sum_next += mn; sum_bridge += mb;
            float mmin = (mp < mn) ? mp : mn;
            float br_max = mmin * br_ratio;
            if (br_max < 8.0f) br_max = 8.0f;
            if (mp >= t_spike && mn >= t_spike && mb <= br_max) {
                res.hot_tiles++;
                if (px0 < bx0) bx0 = px0;
                if (py0 < by0) by0 = py0;
                if (px1 > bx1) bx1 = px1;
                if (py1 > by1) by1 = py1;
                hot_r += tr; hot_g += tg; hot_b += tbl;
                hot_px += cnt;
            }
        }
    }

    res.d_prev = (float)(sum_prev / (double)ntiles);
    res.d_next = (float)(sum_next / (double)ntiles);
    res.d_bridge = (float)(sum_bridge / (double)ntiles);

    float fmin = (res.d_prev < res.d_next) ? res.d_prev : res.d_next;
    int full_flash = (res.d_prev >= f_spike && res.d_next >= f_spike &&
                      res.d_bridge <= fmin * 0.35f);

    if (res.hot_tiles >= min_hot || full_flash) {
        res.triggered = 1;
        if (res.hot_tiles == 0 && full_flash) {
            res.x0 = 0; res.y0 = 0; res.x1 = w; res.y1 = h;
            res.kind = VKA_GW_KIND_FULL_FLASH;
            double sr = 0.0, sg = 0.0, sb = 0.0;
            size_t npx = (size_t)w * (size_t)h;
            for (size_t i = 0; i < npx; i++) { sr += cur[i * 3]; sg += cur[i * 3 + 1]; sb += cur[i * 3 + 2]; }
            res.dom_r = (uint8_t)(sr / (double)npx + 0.5);
            res.dom_g = (uint8_t)(sg / (double)npx + 0.5);
            res.dom_b = (uint8_t)(sb / (double)npx + 0.5);
        } else {
            res.x0 = bx0; res.y0 = by0; res.x1 = bx1; res.y1 = by1;
            int bw = bx1 - bx0, bh = by1 - by0;
            if (full_flash || res.hot_tiles >= (ntiles * 7) / 10) {
                res.kind = VKA_GW_KIND_FULL_FLASH;
            } else if ((bh > 0 && bw >= bh * 4) || (bw > 0 && bh >= bw * 4)) {
                res.kind = VKA_GW_KIND_BAND_OR_STRIPE;
            } else {
                res.kind = VKA_GW_KIND_LOCAL_BLOB;
            }
            if (hot_px > 0) {
                res.dom_r = (uint8_t)(hot_r / (double)hot_px + 0.5);
                res.dom_g = (uint8_t)(hot_g / (double)hot_px + 0.5);
                res.dom_b = (uint8_t)(hot_b / (double)hot_px + 0.5);
            }
        }
    }
    return res;
}

// Builds a visual heatmap highlighting A -> X -> A pixels in bright magenta/red
// over a dimmed (30%) copy of cur.
static inline void vka_gw_make_diff_rgb(const uint8_t *prev, const uint8_t *cur, const uint8_t *next,
                                        uint8_t *out, int w, int h) {
    if (!prev || !cur || !next || !out || w <= 0 || h <= 0) return;
    size_t npx = (size_t)w * (size_t)h;
    for (size_t i = 0; i < npx; i++) {
        size_t o = i * 3u;
        int pr = prev[o], pg = prev[o + 1], pb = prev[o + 2];
        int cr = cur[o],  cg = cur[o + 1],  cb = cur[o + 2];
        int nr = next[o], ng = next[o + 1], nb = next[o + 2];
        int dp = (vka_gw_iabs(cr - pr) + vka_gw_iabs(cg - pg) + vka_gw_iabs(cb - pb)) / 3;
        int dn = (vka_gw_iabs(cr - nr) + vka_gw_iabs(cg - ng) + vka_gw_iabs(cb - nb)) / 3;
        int db = (vka_gw_iabs(pr - nr) + vka_gw_iabs(pg - ng) + vka_gw_iabs(pb - nb)) / 3;
        int mmin = (dp < dn) ? dp : dn;
        if (mmin >= 18 && db <= (mmin / 2 + 6)) {
            int amp = mmin * 3;
            if (amp > 255) amp = 255;
            out[o]     = (uint8_t)amp;
            out[o + 1] = (uint8_t)(amp / 8);
            out[o + 2] = (uint8_t)(amp / 2 + 80 > 255 ? 255 : amp / 2 + 80);
        } else {
            out[o]     = (uint8_t)((cr * 3) / 10);
            out[o + 1] = (uint8_t)((cg * 3) / 10);
            out[o + 2] = (uint8_t)((cb * 3) / 10);
        }
    }
}
