// Live one-frame graphics dump for Android (Milestone 1: passdump / texdump / framedump).
// The core structs, dimension scaling, dedup/budget rules, anomaly detection, CPU format decoding,
// and TSV/JSON/Markdown formatters are pure C with no Vulkan dependency so Linux host tests
// (dm/host/tests/t_android_framedump.c) exercise them directly under ASan/UBSan.
#pragma once
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>

// ---------- Constants & Modes ----------
enum {
    VKA_FD_IDLE = 0,
    VKA_FD_ARMED = 1,
    VKA_FD_RECORDING = 2,
    VKA_FD_FLUSHING = 3,
};

enum {
    VKA_FD_M_PASS = 1,
    VKA_FD_M_TEX = 2,
    VKA_FD_M_FRAME = (VKA_FD_M_PASS | VKA_FD_M_TEX),
};

enum {
    VKA_FD_MAX_EVENTS = 512,
    VKA_FD_MAX_SHADERS = 16,
    VKA_FD_DEFAULT_MAX_SNAPS = 64,
    VKA_FD_MAX_SNAPS_HARD = 128,
    VKA_FD_DEFAULT_MAX_DIM = 512,
    VKA_FD_STAGING_BUDGET_BYTES = (16u << 20), // 16 MiB bounded staging budget (8 GB RAM safe)
    VKA_FD_MAX_DEDUP = 256,
};

enum {
    VKA_FD_A_NONE = 0,
    VKA_FD_A_NAN = 1u << 0,
    VKA_FD_A_INF = 1u << 1,
    VKA_FD_A_ALL_ZERO = 1u << 2,
    VKA_FD_A_HUGE = 1u << 3,
    VKA_FD_A_SKIPPED = 1u << 4,
};

// Minimal VkFormat constants needed by the pure-C decoder (mirrors vulkan_core.h values).
enum {
    VKA_FD_FMT_R8_UNORM = 9,
    VKA_FD_FMT_R8_UINT = 13,
    VKA_FD_FMT_R8_SINT = 14,
    VKA_FD_FMT_R8G8_UNORM = 16,
    VKA_FD_FMT_R8G8B8A8_UNORM = 37,
    VKA_FD_FMT_R8G8B8A8_SRGB = 43,
    VKA_FD_FMT_R8G8B8A8_UINT = 41,
    VKA_FD_FMT_R8G8B8A8_SINT = 42,
    VKA_FD_FMT_B8G8R8A8_UNORM = 44,
    VKA_FD_FMT_B8G8R8A8_SRGB = 50,
    VKA_FD_FMT_A2B10G10R10_UNORM_PACK32 = 64,
    VKA_FD_FMT_R16_SFLOAT = 76,
    VKA_FD_FMT_R16G16_SFLOAT = 83,
    VKA_FD_FMT_R16G16B16A16_SFLOAT = 97,
    VKA_FD_FMT_R32_SFLOAT = 100,
    VKA_FD_FMT_R32G32_SFLOAT = 103,
    VKA_FD_FMT_R32G32B32A32_SFLOAT = 109,
    VKA_FD_FMT_B10G11R11_UFLOAT_PACK32 = 122,
    VKA_FD_FMT_D16_UNORM = 124,
    VKA_FD_FMT_X8_D24_UNORM_PACK32 = 125,
    VKA_FD_FMT_D32_SFLOAT = 126,
    VKA_FD_FMT_D24_UNORM_S8_UINT = 129,
    VKA_FD_FMT_D32_SFLOAT_S8_UINT = 130,
};

// ---------- Data Records ----------
typedef struct {
    uint64_t serial;
    uint32_t nvn_fmt;
    int32_t vk_fmt;
    uint32_t w, h, lv, l0, layers, samples;
    uint8_t load_op;   // 0=LOAD, 1=CLEAR, 2=DONT_CARE
    uint8_t store_op;  // 0=STORE, 1=DONT_CARE, 2=NONE
    uint8_t valid;
    uint8_t wrote;
    uint8_t is_depth;
    uint8_t is_stencil;
    uint8_t pad[2];
    float clear_f[4];
    float clear_d;
    uint32_t clear_s;
} vka_fd_att;

typedef struct {
    uint64_t vs, fs, gs, tcs, tes, ms;
    uint8_t topo, cull, dt, dw, dop;
    uint8_t blend_mask, write_mask, indirect;
    uint32_t draws;
} vka_fd_shpair;

typedef struct {
    uint32_t nan, inf, first, pad;
    uint32_t nz[4];
    uint32_t mx[4]; // float bits of max |channel|
    uint8_t valid;
    uint8_t pad2[3];
} vka_fd_stat;

typedef struct {
    char kind;         // 'R' = render pass, 'C' = compute dispatch
    uint8_t classic;   // 1 = VkRenderPass, 0 = dynamic rendering
    uint8_t area_cut;
    uint8_t indirect;
    uint32_t idx;
    uint32_t sub;
    uint32_t w, h, layers;
    uint32_t late_clears;
    uint32_t ncolor;
    uint8_t has_depth, has_stencil;
    uint8_t capped_sh; // 1 if > VKA_FD_MAX_SHADERS distinct shader pairs
    uint8_t pad;
    uint32_t draws, skipped, ind_draws;
    uint32_t gx, gy, gz;
    uint64_t cs_key;
    vka_fd_att c_att[8];
    vka_fd_att d_att;
    vka_fd_stat c_stat[8];
    vka_fd_stat d_stat;
    uint32_t nsh;
    vka_fd_shpair sh[VKA_FD_MAX_SHADERS];
    char c_png[8][96];
    char d_png[96];
} vka_fd_ev;

typedef struct {
    uint64_t serial;
    uint32_t lv, l0, write_gen;
    char png[96];
} vka_fd_dedup_ent;

typedef struct {
    vka_fd_dedup_ent e[VKA_FD_MAX_DEDUP];
    int n;
} vka_fd_dedup;

// ---------- Pure-C Helpers ----------
static inline const char *vka_fd_load_name(uint8_t op) {
    return op == 1 ? "CLR" : op == 2 ? "DC" : "LOAD";
}

static inline const char *vka_fd_store_name(uint8_t op) {
    return op == 1 ? "DC" : op == 2 ? "NONE" : "STORE";
}

static inline const char *vka_fd_vkfmt_name(int32_t f) {
    switch (f) {
    case VKA_FD_FMT_R8_UNORM: return "R8";
    case VKA_FD_FMT_R8_UINT: return "R8UI";
    case VKA_FD_FMT_R8_SINT: return "R8SI";
    case VKA_FD_FMT_R8G8_UNORM: return "RG8";
    case VKA_FD_FMT_R8G8B8A8_UNORM: return "RGBA8";
    case VKA_FD_FMT_R8G8B8A8_SRGB: return "RGBA8s";
    case VKA_FD_FMT_R8G8B8A8_UINT: return "RGBA8UI";
    case VKA_FD_FMT_R8G8B8A8_SINT: return "RGBA8SI";
    case VKA_FD_FMT_B8G8R8A8_UNORM: return "BGRA8";
    case VKA_FD_FMT_B8G8R8A8_SRGB: return "BGRA8s";
    case VKA_FD_FMT_A2B10G10R10_UNORM_PACK32: return "RGB10A2";
    case VKA_FD_FMT_R16_SFLOAT: return "R16F";
    case VKA_FD_FMT_R16G16_SFLOAT: return "RG16F";
    case VKA_FD_FMT_R16G16B16A16_SFLOAT: return "RGBA16F";
    case VKA_FD_FMT_R32_SFLOAT: return "R32F";
    case VKA_FD_FMT_R32G32_SFLOAT: return "RG32F";
    case VKA_FD_FMT_R32G32B32A32_SFLOAT: return "RGBA32F";
    case VKA_FD_FMT_B10G11R11_UFLOAT_PACK32: return "R11G11B10F";
    case VKA_FD_FMT_D16_UNORM: return "D16";
    case VKA_FD_FMT_X8_D24_UNORM_PACK32: return "X8D24";
    case VKA_FD_FMT_D32_SFLOAT: return "D32F";
    case VKA_FD_FMT_D24_UNORM_S8_UINT: return "D24S8";
    case VKA_FD_FMT_D32_SFLOAT_S8_UINT: return "D32FS8";
    default: return "UNK";
    }
}

static inline int vka_fd_fmt_bpp(int32_t f) {
    switch (f) {
    case VKA_FD_FMT_R8_UNORM: case VKA_FD_FMT_R8_UINT: case VKA_FD_FMT_R8_SINT: return 1;
    case VKA_FD_FMT_R8G8_UNORM: case VKA_FD_FMT_R16_SFLOAT: case VKA_FD_FMT_D16_UNORM: return 2;
    case VKA_FD_FMT_R8G8B8A8_UNORM: case VKA_FD_FMT_R8G8B8A8_SRGB:
    case VKA_FD_FMT_R8G8B8A8_UINT: case VKA_FD_FMT_R8G8B8A8_SINT:
    case VKA_FD_FMT_B8G8R8A8_UNORM: case VKA_FD_FMT_B8G8R8A8_SRGB:
    case VKA_FD_FMT_A2B10G10R10_UNORM_PACK32: case VKA_FD_FMT_R16G16_SFLOAT:
    case VKA_FD_FMT_R32_SFLOAT: case VKA_FD_FMT_B10G11R11_UFLOAT_PACK32:
    case VKA_FD_FMT_X8_D24_UNORM_PACK32: case VKA_FD_FMT_D32_SFLOAT:
    case VKA_FD_FMT_D24_UNORM_S8_UINT: return 4;
    case VKA_FD_FMT_R16G16B16A16_SFLOAT: case VKA_FD_FMT_R32G32_SFLOAT: return 8;
    case VKA_FD_FMT_R32G32B32A32_SFLOAT: return 16;
    default: return 0;
    }
}

static inline void vka_fd_snap_dims(uint32_t w, uint32_t h, int max_dim, uint32_t *ow, uint32_t *oh) {
    if (!w) w = 1;
    if (!h) h = 1;
    if (max_dim <= 0 || (w <= (uint32_t)max_dim && h <= (uint32_t)max_dim)) {
        *ow = w; *oh = h; return;
    }
    uint32_t m = (uint32_t)max_dim;
    if (w >= h) {
        *ow = m;
        uint32_t nh = (uint32_t)(((uint64_t)h * m + w / 2) / w);
        *oh = nh ? nh : 1;
    } else {
        *oh = m;
        uint32_t nw = (uint32_t)(((uint64_t)w * m + h / 2) / h);
        *ow = nw ? nw : 1;
    }
}

static inline int vka_fd_should_snap(int snaps_used, int max_snaps, size_t budget_used, size_t need_bytes, size_t budget_cap) {
    if (max_snaps <= 0 || snaps_used >= max_snaps) return 0;
    if (!need_bytes || need_bytes > budget_cap) return 0;
    return budget_used + need_bytes <= budget_cap;
}

// Returns existing PNG name pointer if (serial, lv, l0, write_gen) was already snapped; else inserts and returns NULL.
static inline const char *vka_fd_dedup_lookup_or_add(vka_fd_dedup *d, uint64_t serial, uint32_t lv, uint32_t l0, uint32_t write_gen, const char *new_png) {
    for (int i = 0; i < d->n; i++) {
        if (d->e[i].serial == serial && d->e[i].lv == lv && d->e[i].l0 == l0 && d->e[i].write_gen == write_gen)
            return d->e[i].png;
    }
    if (d->n < VKA_FD_MAX_DEDUP) {
        vka_fd_dedup_ent *e = &d->e[d->n++];
        e->serial = serial; e->lv = lv; e->l0 = l0; e->write_gen = write_gen;
        snprintf(e->png, sizeof e->png, "%s", new_png ? new_png : "");
    }
    return NULL;
}

static inline float vka_fd_stat_max_val(const vka_fd_stat *s) {
    float mx = 0.0f;
    for (int c = 0; c < 4; c++) {
        float v = 0.0f; memcpy(&v, &s->mx[c], 4);
        if (v > mx) mx = v;
    }
    return mx;
}

static inline float vka_fd_stat_nz_pct(const vka_fd_stat *s, uint32_t w, uint32_t h) {
    uint64_t nt = (uint64_t)w * (uint64_t)h;
    if (!nt) return 0.0f;
    uint32_t nz = 0;
    for (int c = 0; c < 3; c++) if (s->nz[c] > nz) nz = s->nz[c];
    return (float)(100.0 * (double)nz / (double)nt);
}

static inline uint32_t vka_fd_ev_anomalies(const vka_fd_ev *ev, uint32_t *out_nan, uint32_t *out_inf, float *out_max, float *out_nz_pct) {
    uint32_t mask = 0, nan = 0, inf = 0;
    float mx = 0.0f, nzp = 0.0f;
    int any_stat = 0, all_zero_after_draw = 0;
    for (uint32_t i = 0; i < ev->ncolor && i < 8; i++) {
        const vka_fd_stat *s = &ev->c_stat[i];
        if (!s->valid) continue;
        any_stat = 1;
        nan += s->nan;
        inf += s->inf;
        float m = vka_fd_stat_max_val(s);
        if (m > mx) mx = m;
        float p = vka_fd_stat_nz_pct(s, ev->c_att[i].w, ev->c_att[i].h);
        if (p > nzp) nzp = p;
        if (ev->draws > 0 && s->nz[0] == 0 && s->nz[1] == 0 && s->nz[2] == 0 && s->nan == 0 && s->inf == 0)
            all_zero_after_draw = 1;
    }
    if (nan) mask |= VKA_FD_A_NAN;
    if (inf) mask |= VKA_FD_A_INF;
    if (any_stat && mx > 1000.0f) mask |= VKA_FD_A_HUGE;
    if (all_zero_after_draw) mask |= VKA_FD_A_ALL_ZERO;
    if (ev->skipped > 0) mask |= VKA_FD_A_SKIPPED;
    if (out_nan) *out_nan = nan;
    if (out_inf) *out_inf = inf;
    if (out_max) *out_max = mx;
    if (out_nz_pct) *out_nz_pct = nzp;
    return mask;
}

static inline void vka_fd_ev_add_shader(vka_fd_ev *ev, const vka_fd_shpair *p) {
    for (uint32_t i = 0; i < ev->nsh; i++) {
        vka_fd_shpair *q = &ev->sh[i];
        if (q->vs == p->vs && q->fs == p->fs && q->gs == p->gs && q->ms == p->ms &&
            q->dt == p->dt && q->dw == p->dw && q->dop == p->dop &&
            q->blend_mask == p->blend_mask && q->write_mask == p->write_mask &&
            q->indirect == p->indirect) {
            q->draws += p->draws ? p->draws : 1;
            return;
        }
    }
    if (ev->nsh < VKA_FD_MAX_SHADERS) {
        vka_fd_shpair *q = &ev->sh[ev->nsh++];
        *q = *p;
        if (!q->draws) q->draws = 1;
    } else {
        ev->capped_sh = 1;
    }
}

static inline size_t vka_fd_json_esc(const char *src, char *dst, size_t n) {
    size_t o = 0;
    if (!n) return 0;
    for (const char *p = src ? src : ""; *p && o + 2 < n; p++) {
        unsigned char c = (unsigned char)*p;
        if (c == '"' || c == '\\') { dst[o++] = '\\'; dst[o++] = (char)c; }
        else if (c == '\n') { dst[o++] = '\\'; dst[o++] = 'n'; }
        else if (c == '\r') { dst[o++] = '\\'; dst[o++] = 'r'; }
        else if (c == '\t') { dst[o++] = '\\'; dst[o++] = 't'; }
        else if (c >= 0x20) dst[o++] = (char)c;
    }
    dst[o] = 0;
    return o;
}

static inline float vka_fd_f16(uint16_t h) {
    uint32_t s = (uint32_t)(h >> 15) << 31;
    uint32_t e = (h >> 10) & 31u;
    uint32_t m = h & 1023u;
    if (e == 0) {
        if (!m) return s ? -0.0f : 0.0f;
        return (s ? -1.0f : 1.0f) * ((float)m / 16777216.0f);
    }
    if (e == 31) {
        uint32_t u = s | 0x7f800000u | (m << 13);
        float f; memcpy(&f, &u, 4); return f;
    }
    uint32_t u = s | ((e + 112u) << 23) | (m << 13);
    float f; memcpy(&f, &u, 4); return f;
}

static inline float vka_fd_u11f(uint32_t v) {
    uint32_t e = (v >> 6) & 31u, m = v & 63u;
    if (e == 0) return (float)m / 1048576.0f;
    if (e == 31) { uint32_t u = 0x7f800000u | (m << 17); float f; memcpy(&f, &u, 4); return f; }
    uint32_t u = ((e + 112u) << 23) | (m << 17);
    float f; memcpy(&f, &u, 4); return f;
}

static inline float vka_fd_u10f(uint32_t v) {
    uint32_t e = (v >> 5) & 31u, m = v & 31u;
    if (e == 0) return (float)m / 524288.0f;
    if (e == 31) { uint32_t u = 0x7f800000u | (m << 18); float f; memcpy(&f, &u, 4); return f; }
    uint32_t u = ((e + 112u) << 23) | (m << 18);
    float f; memcpy(&f, &u, 4); return f;
}

static inline uint8_t vka_fd_lin8(float v, int gamma) {
    if (isnan(v) || v <= 0.0f) return 0;
    if (isinf(v) || v >= 1.0f) return 255;
    if (gamma) v = powf(v, 1.0f / 2.2f);
    int x = (int)(v * 255.0f + 0.5f);
    return (uint8_t)(x < 0 ? 0 : x > 255 ? 255 : x);
}

// Decodes a packed raw image of format vk_fmt (src_w x src_h) directly into an RGB8 image (dst_w x dst_h),
// using nearest sampling when downsampling. NaN texels are highlighted in bright magenta (255,0,255)
// so broken pixels pop out visually when an agent inspects PNGs.
static inline int vka_fd_decode_to_rgb(const uint8_t *src, uint32_t src_w, uint32_t src_h, int32_t vk_fmt, int flip_y, uint8_t *dst, uint32_t dst_w, uint32_t dst_h) {
    int bpp = vka_fd_fmt_bpp(vk_fmt);
    if (!src || !dst || !bpp || !src_w || !src_h || !dst_w || !dst_h) return 0;
    // For depth targets, auto-normalize valid range so subtle depth buffers are readable.
    float dmin = 0.0f, dmax = 1.0f;
    int is_depth = (vk_fmt == VKA_FD_FMT_D32_SFLOAT || vk_fmt == VKA_FD_FMT_D16_UNORM ||
                    vk_fmt == VKA_FD_FMT_X8_D24_UNORM_PACK32 || vk_fmt == VKA_FD_FMT_D24_UNORM_S8_UINT);
    if (is_depth) {
        int found = 0; float lo = 1e30f, hi = -1e30f;
        uint32_t step = (src_w * src_h > 65536u) ? 4u : 1u;
        for (uint32_t y = 0; y < src_h; y += step) {
            for (uint32_t x = 0; x < src_w; x += step) {
                const uint8_t *p = src + ((size_t)y * src_w + x) * (size_t)bpp;
                float dv = 0.0f;
                if (vk_fmt == VKA_FD_FMT_D32_SFLOAT) memcpy(&dv, p, 4);
                else if (vk_fmt == VKA_FD_FMT_D16_UNORM) { uint16_t u; memcpy(&u, p, 2); dv = (float)u / 65535.0f; }
                else { uint32_t u; memcpy(&u, p, 4); dv = (float)(u & 0x00ffffffu) / 16777215.0f; }
                if (!isnan(dv) && !isinf(dv)) {
                    if (!found || dv < lo) lo = dv;
                    if (!found || dv > hi) hi = dv;
                    found = 1;
                }
            }
        }
        if (found && hi > lo + 1e-6f) { dmin = lo; dmax = hi; }
    }
    for (uint32_t y = 0; y < dst_h; y++) {
        uint32_t sy = (uint32_t)(((uint64_t)y * src_h) / dst_h);
        if (flip_y) sy = src_h - 1u - sy;
        uint8_t *out = dst + (size_t)y * dst_w * 3u;
        for (uint32_t x = 0; x < dst_w; x++) {
            uint32_t sx = (uint32_t)(((uint64_t)x * src_w) / dst_w);
            const uint8_t *p = src + ((size_t)sy * src_w + sx) * (size_t)bpp;
            uint8_t r = 0, g = 0, b = 0;
            switch (vk_fmt) {
            case VKA_FD_FMT_R8G8B8A8_UNORM: case VKA_FD_FMT_R8G8B8A8_SRGB:
            case VKA_FD_FMT_R8G8B8A8_UINT: case VKA_FD_FMT_R8G8B8A8_SINT:
                r = p[0]; g = p[1]; b = p[2]; break;
            case VKA_FD_FMT_B8G8R8A8_UNORM: case VKA_FD_FMT_B8G8R8A8_SRGB:
                r = p[2]; g = p[1]; b = p[0]; break;
            case VKA_FD_FMT_A2B10G10R10_UNORM_PACK32: {
                uint32_t u; memcpy(&u, p, 4);
                r = (uint8_t)((u & 1023u) >> 2);
                g = (uint8_t)(((u >> 10) & 1023u) >> 2);
                b = (uint8_t)(((u >> 20) & 1023u) >> 2);
                break;
            }
            case VKA_FD_FMT_R16G16B16A16_SFLOAT: {
                uint16_t h[4]; memcpy(h, p, 8);
                float fv[3] = {vka_fd_f16(h[0]), vka_fd_f16(h[1]), vka_fd_f16(h[2])};
                if (isnan(fv[0]) || isnan(fv[1]) || isnan(fv[2])) { r = 255; g = 0; b = 255; }
                else { r = vka_fd_lin8(fv[0], 1); g = vka_fd_lin8(fv[1], 1); b = vka_fd_lin8(fv[2], 1); }
                break;
            }
            case VKA_FD_FMT_B10G11R11_UFLOAT_PACK32: {
                uint32_t u; memcpy(&u, p, 4);
                float fv[3] = {vka_fd_u11f(u & 0x7ffu), vka_fd_u11f((u >> 11) & 0x7ffu), vka_fd_u10f((u >> 22) & 0x3ffu)};
                if (isnan(fv[0]) || isnan(fv[1]) || isnan(fv[2])) { r = 255; g = 0; b = 255; }
                else { r = vka_fd_lin8(fv[0], 1); g = vka_fd_lin8(fv[1], 1); b = vka_fd_lin8(fv[2], 1); }
                break;
            }
            case VKA_FD_FMT_R16G16_SFLOAT: {
                uint16_t h[2]; memcpy(h, p, 4);
                float fx = vka_fd_f16(h[0]), fy = vka_fd_f16(h[1]);
                if (isnan(fx) || isnan(fy)) { r = 255; g = 0; b = 255; }
                else { r = vka_fd_lin8(fabsf(fx), 0); g = vka_fd_lin8(fabsf(fy), 0); b = 0; }
                break;
            }
            case VKA_FD_FMT_R16_SFLOAT: {
                uint16_t h; memcpy(&h, p, 2);
                float fx = vka_fd_f16(h);
                if (isnan(fx)) { r = 255; g = 0; b = 255; }
                else { r = g = b = vka_fd_lin8(fabsf(fx), 0); }
                break;
            }
            case VKA_FD_FMT_R32_SFLOAT: {
                float fx; memcpy(&fx, p, 4);
                if (isnan(fx)) { r = 255; g = 0; b = 255; }
                else { r = g = b = vka_fd_lin8(fabsf(fx), 0); }
                break;
            }
            case VKA_FD_FMT_R32G32_SFLOAT: {
                float f[2]; memcpy(f, p, 8);
                if (isnan(f[0]) || isnan(f[1])) { r = 255; g = 0; b = 255; }
                else { r = vka_fd_lin8(fabsf(f[0]), 0); g = vka_fd_lin8(fabsf(f[1]), 0); b = 0; }
                break;
            }
            case VKA_FD_FMT_R32G32B32A32_SFLOAT: {
                float f[4]; memcpy(f, p, 16);
                if (isnan(f[0]) || isnan(f[1]) || isnan(f[2])) { r = 255; g = 0; b = 255; }
                else { r = vka_fd_lin8(f[0], 1); g = vka_fd_lin8(f[1], 1); b = vka_fd_lin8(f[2], 1); }
                break;
            }
            case VKA_FD_FMT_R8_UNORM: case VKA_FD_FMT_R8_UINT: case VKA_FD_FMT_R8_SINT:
                r = g = b = p[0]; break;
            case VKA_FD_FMT_R8G8_UNORM:
                r = p[0]; g = p[1]; b = 0; break;
            case VKA_FD_FMT_D32_SFLOAT: {
                float dv; memcpy(&dv, p, 4);
                if (isnan(dv)) { r = 255; g = 0; b = 255; }
                else { r = g = b = vka_fd_lin8((dv - dmin) / (dmax - dmin), 0); }
                break;
            }
            case VKA_FD_FMT_D16_UNORM: {
                uint16_t u; memcpy(&u, p, 2);
                float dv = (float)u / 65535.0f;
                r = g = b = vka_fd_lin8((dv - dmin) / (dmax - dmin), 0);
                break;
            }
            case VKA_FD_FMT_X8_D24_UNORM_PACK32: case VKA_FD_FMT_D24_UNORM_S8_UINT: {
                uint32_t u; memcpy(&u, p, 4);
                float dv = (float)(u & 0x00ffffffu) / 16777215.0f;
                r = g = b = vka_fd_lin8((dv - dmin) / (dmax - dmin), 0);
                break;
            }
            default:
                break;
            }
            out[3u * x] = r; out[3u * x + 1u] = g; out[3u * x + 2u] = b;
        }
    }
    return 1;
}

static inline size_t vka_fd_fmt_subres(const vka_fd_att *a, char *out, size_t cap) {
    if (!a || (!a->lv && !a->l0 && a->layers <= 1)) {
        if (cap) out[0] = 0;
        return 0;
    }
    int w = 0;
    if (a->lv && (a->l0 || a->layers > 1)) {
        if (a->layers > 1) w = snprintf(out, cap, "[m%u,a%u+%u]", a->lv, a->l0, a->layers);
        else w = snprintf(out, cap, "[m%u,a%u]", a->lv, a->l0);
    } else if (a->lv) {
        w = snprintf(out, cap, "[m%u]", a->lv);
    } else if (a->layers > 1) {
        w = snprintf(out, cap, "[a%u+%u]", a->l0, a->layers);
    } else {
        w = snprintf(out, cap, "[a%u]", a->l0);
    }
    return w > 0 ? ((size_t)w < cap ? (size_t)w : cap - 1) : 0;
}

static inline size_t vka_fd_format_passes_tsv(const vka_fd_ev *evs, int nev, char *out, size_t cap) {
    size_t o = 0;
    if (!cap) return 0;
    o += (size_t)snprintf(out + o, cap - o, "idx\tkind\tsub\tw\th\tdraws\tskip\ttargets\tshaders\tnan\tinf\tnz_pct\tmax_val\tflags\tpng\n");
    for (int i = 0; i < nev && o + 16 < cap; i++) {
        const vka_fd_ev *ev = &evs[i];
        uint32_t nan = 0, inf = 0; float mx = 0.0f, nzp = 0.0f;
        uint32_t am = vka_fd_ev_anomalies(ev, &nan, &inf, &mx, &nzp);
        char tg[256] = "", sh[128] = "", fl[96] = "", pn[96] = "-";
        size_t to = 0, fo = 0;
        if (ev->kind == 'R') {
            for (uint32_t c = 0; c < ev->ncolor && c < 8 && to + 24 < sizeof tg; c++) {
                if (!ev->c_att[c].valid) continue;
                char sub[24]; vka_fd_fmt_subres(&ev->c_att[c], sub, sizeof sub);
                to += (size_t)snprintf(tg + to, sizeof tg - to, "%sc%u:s%llu%s(%s,%s)",
                    to ? "," : "", c, (unsigned long long)ev->c_att[c].serial, sub,
                    vka_fd_vkfmt_name(ev->c_att[c].vk_fmt), vka_fd_load_name(ev->c_att[c].load_op));
                if (pn[0] == '-' && !pn[1] && ev->c_png[c][0]) snprintf(pn, sizeof pn, "%s", ev->c_png[c]);
            }
            if ((ev->has_depth || ev->has_stencil) && to + 24 < sizeof tg) {
                char sub[24]; vka_fd_fmt_subres(&ev->d_att, sub, sizeof sub);
                to += (size_t)snprintf(tg + to, sizeof tg - to, "%sds:s%llu%s(%s,%s)",
                    to ? "," : "", (unsigned long long)ev->d_att.serial, sub,
                    vka_fd_vkfmt_name(ev->d_att.vk_fmt), vka_fd_load_name(ev->d_att.load_op));
                if (pn[0] == '-' && !pn[1] && ev->d_png[0]) snprintf(pn, sizeof pn, "%s", ev->d_png);
            }
            if (ev->nsh > 0) {
                const vka_fd_shpair *p = &ev->sh[0];
                snprintf(sh, sizeof sh, "%s:%016llx/fs:%016llx%s",
                    p->ms ? "ms" : "vs", (unsigned long long)(p->ms ? p->ms : p->vs),
                    (unsigned long long)p->fs, ev->nsh > 1 || ev->capped_sh ? "(+)" : "");
            } else snprintf(sh, sizeof sh, "-");
        } else {
            to += (size_t)snprintf(tg, sizeof tg, "groups:%ux%ux%u%s", ev->gx, ev->gy, ev->gz, ev->indirect ? "(ind)" : "");
            snprintf(sh, sizeof sh, "cs:%016llx", (unsigned long long)ev->cs_key);
            if (ev->c_png[0][0]) snprintf(pn, sizeof pn, "%s", ev->c_png[0]);
        }
        if (ev->kind == 'R' && fo + 8 < sizeof fl) fo += (size_t)snprintf(fl + fo, sizeof fl - fo, "%s%s", fo ? "," : "", ev->classic ? "rp" : "dyn");
        if (ev->kind == 'R' && ev->ind_draws > 0) fo += (size_t)snprintf(fl + fo, sizeof fl - fo, "%sIND", fo ? "," : "");
        if (am & VKA_FD_A_NAN) fo += (size_t)snprintf(fl + fo, sizeof fl - fo, "%sNAN", fo ? "," : "");
        if (am & VKA_FD_A_INF) fo += (size_t)snprintf(fl + fo, sizeof fl - fo, "%sINF", fo ? "," : "");
        if (am & VKA_FD_A_HUGE) fo += (size_t)snprintf(fl + fo, sizeof fl - fo, "%sHUGE", fo ? "," : "");
        if (am & VKA_FD_A_ALL_ZERO) fo += (size_t)snprintf(fl + fo, sizeof fl - fo, "%sZERO", fo ? "," : "");
        if (am & VKA_FD_A_SKIPPED) fo += (size_t)snprintf(fl + fo, sizeof fl - fo, "%sSKIP", fo ? "," : "");
        if (!fl[0]) strcpy(fl, "-");
        if (!tg[0]) strcpy(tg, "-");
        int w = snprintf(out + o, cap - o, "%u\t%s\t%u\t%u\t%u\t%u\t%u\t%s\t%s\t%u\t%u\t%.1f\t%.3g\t%s\t%s\n",
            ev->idx, ev->kind == 'R' ? "RP" : "CS", ev->sub, ev->w, ev->h, ev->draws, ev->skipped,
            tg, sh, nan, inf, nzp, mx, fl, pn);
        if (w < 0) break;
        if ((size_t)w >= cap - o) { o = cap - 1; break; }
        o += (size_t)w;
    }
    out[o] = 0;
    return o;
}

static inline int vka_fd_format_anomalies(const vka_fd_ev *evs, int nev, char *out, size_t cap, int *out_count) {
    size_t o = 0; int cnt = 0;
    if (!cap) return 0;
    out[0] = 0;
    for (int i = 0; i < nev && o + 32 < cap; i++) {
        const vka_fd_ev *ev = &evs[i];
        uint32_t nan = 0, inf = 0; float mx = 0.0f, nzp = 0.0f;
        uint32_t am = vka_fd_ev_anomalies(ev, &nan, &inf, &mx, &nzp);
        if (!am) continue;
        cnt++;
        uint64_t key = ev->kind == 'C' ? ev->cs_key : (ev->nsh ? ev->sh[0].fs : 0);
        int w = snprintf(out + o, cap - o,
            "pass %u (%s %ux%u draws=%u skip=%u key=%016llx):%s%s%s%s%s nan=%u inf=%u max=%.4g nz=%.1f%%\n",
            ev->idx, ev->kind == 'R' ? "RP" : "CS", ev->w, ev->h, ev->draws, ev->skipped,
            (unsigned long long)key,
            (am & VKA_FD_A_NAN) ? " [NAN]" : "",
            (am & VKA_FD_A_INF) ? " [INF]" : "",
            (am & VKA_FD_A_HUGE) ? " [HUGE]" : "",
            (am & VKA_FD_A_ALL_ZERO) ? " [ALL_ZERO]" : "",
            (am & VKA_FD_A_SKIPPED) ? " [SKIPPED]" : "",
            nan, inf, mx, nzp);
        if (w < 0) break;
        if ((size_t)w >= cap - o) { o = cap - 1; break; }
        o += (size_t)w;
    }
    if (!cnt && cap > 1) snprintf(out, cap, "none\n");
    if (out_count) *out_count = cnt;
    return cnt;
}

static inline size_t vka_fd_format_manifest_json(uint64_t frame, int mode, int nev, int nsnaps, int nanomalies,
                                                 const char *driver_name, uint32_t vendor_id, uint32_t device_id,
                                                 int max_dim, int max_snaps, int capped_snaps,
                                                 char *out, size_t cap) {
    char drv[128];
    vka_fd_json_esc(driver_name ? driver_name : "unknown", drv, sizeof drv);
    int w = snprintf(out, cap,
        "{\n"
        "  \"frame\": %llu,\n"
        "  \"mode\": %d,\n"
        "  \"events\": %d,\n"
        "  \"images\": %d,\n"
        "  \"anomalies\": %d,\n"
        "  \"max_dim\": %d,\n"
        "  \"max_snaps\": %d,\n"
        "  \"snaps_capped\": %s,\n"
        "  \"driver\": \"%s\",\n"
        "  \"vendor_id\": \"0x%x\",\n"
        "  \"device_id\": \"0x%x\"\n"
        "}\n",
        (unsigned long long)frame, mode, nev, nsnaps, nanomalies,
        max_dim, max_snaps, capped_snaps ? "true" : "false",
        drv, vendor_id, device_id);
    return w > 0 ? ((size_t)w < cap ? (size_t)w : cap - 1) : 0;
}
