// Per-frame Blackbox Flight Recorder (pure-C ring + anomaly delta formatter).
// Kept Vulkan-free so dm/host/tests/t_android_blackbox.c tests wrap-around and
// delta anomaly detection directly under ASan/UBSan.
#pragma once
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

enum {
    VKA_BB_SLOTS = 64, // 64 frames * ~128 bytes = ~8 KiB

    VKA_BB_F_DRS_CHANGED   = 1u << 0,
    VKA_BB_F_HAS_NEW_PSO   = 1u << 1,
    VKA_BB_F_HAS_EVICT     = 1u << 2,
    VKA_BB_F_HAS_CB_WAIT   = 1u << 3,
    VKA_BB_F_HAS_UBWC_FB   = 1u << 4,
    VKA_BB_F_HAS_Z_PROMOTE = 1u << 5,
};

typedef struct {
    uint64_t frame;
    uint32_t draws, passes, dispatches, full_barriers;
    uint32_t bar_keep_kept, bar_keep_ended;
    uint32_t tbdr_load_dc, tbdr_store_dc, tbdr_ds_store_none;
    uint32_t dispatch_bar_skipped;
    uint32_t new_images, evicted_images, zero_shared_promotes, ubwc_fallbacks;
    uint32_t tex_first_uploads, tex_reuploads, wp_faults, copyback_waits;
    uint32_t new_pipelines, hybrid_draws;
    uint32_t main_rt_w, main_rt_h;
    uint64_t last_new_tex_serial;
    uint64_t last_copyback_serial;
    uint64_t last_new_fs_key;
    uint32_t flags;
} vka_bb_frame;

typedef struct {
    vka_bb_frame slots[VKA_BB_SLOTS];
    uint64_t cur_frame;
    int has_cur;
} vka_bb_ring;

static inline void vka_bb_ring_reset(vka_bb_ring *r) {
    if (r) memset(r, 0, sizeof *r);
}

static inline vka_bb_frame *vka_bb_ring_begin(vka_bb_ring *r, uint64_t frame) {
    if (!r) return NULL;
    vka_bb_frame *e = &r->slots[frame % VKA_BB_SLOTS];
    uint32_t prev_w = 0, prev_h = 0;
    if (r->has_cur && frame > 0) {
        const vka_bb_frame *prev = &r->slots[(frame - 1) % VKA_BB_SLOTS];
        if (prev->frame == frame - 1) { prev_w = prev->main_rt_w; prev_h = prev->main_rt_h; }
    }
    memset(e, 0, sizeof *e);
    e->frame = frame;
    r->cur_frame = frame;
    r->has_cur = 1;
    (void)prev_w; (void)prev_h;
    return e;
}

static inline vka_bb_frame *vka_bb_ring_cur(vka_bb_ring *r) {
    if (!r || !r->has_cur) return NULL;
    return &r->slots[r->cur_frame % VKA_BB_SLOTS];
}

static inline const vka_bb_frame *vka_bb_ring_find(const vka_bb_ring *r, uint64_t frame) {
    if (!r || !r->has_cur) return NULL;
    const vka_bb_frame *e = &r->slots[frame % VKA_BB_SLOTS];
    return (e->frame == frame) ? e : NULL;
}

static inline void vka_bb_note_rt(vka_bb_frame *e, uint32_t w, uint32_t h, uint32_t prev_w, uint32_t prev_h) {
    if (!e) return;
    if ((uint64_t)w * h > (uint64_t)e->main_rt_w * e->main_rt_h) {
        e->main_rt_w = w;
        e->main_rt_h = h;
    }
    if (prev_w && prev_h && e->main_rt_w && e->main_rt_h &&
        (e->main_rt_w != prev_w || e->main_rt_h != prev_h)) {
        e->flags |= VKA_BB_F_DRS_CHANGED;
    }
}

static inline void vka_bb_fmt_row(const char *tag, const vka_bb_frame *e, char *out, size_t cap) {
    if (!out || !cap) return;
    if (!e) {
        snprintf(out, cap, "  %-4s (missing)", tag);
        return;
    }
    snprintf(out, cap,
             "  %-4s (%llu): rt=%ux%u draws=%u passes=%u disp=%u bar_keep=%u/%u ds_none=%u load_dc=%u "
             "disp_skip=%u new_img=%u evict=%u zprom=%u ubwc_fb=%u up=%u/%u wp=%u cb_wait=%u pso=%u hybrid=%u",
             tag, (unsigned long long)e->frame, e->main_rt_w, e->main_rt_h,
             e->draws, e->passes, e->dispatches, e->bar_keep_kept, e->bar_keep_ended,
             e->tbdr_ds_store_none, e->tbdr_load_dc, e->dispatch_bar_skipped,
             e->new_images, e->evicted_images, e->zero_shared_promotes, e->ubwc_fallbacks,
             e->tex_first_uploads, e->tex_reuploads, e->wp_faults, e->copyback_waits,
             e->new_pipelines, e->hybrid_draws);
}

static inline size_t vka_bb_append_anom(char *dst, size_t cap, size_t pos, int *count, const char *fmt_msg) {
    if (!dst || pos >= cap) return pos;
    int n = snprintf(dst + pos, cap - pos, "%s%s", (*count > 0) ? " " : "", fmt_msg);
    if (n > 0) pos += ((size_t)n < cap - pos) ? (size_t)n : (cap - pos - 1);
    (*count)++;
    return pos;
}

// Formats F-2, F-1, F*, F+1 summary + unique anomaly deltas at F*.
static inline size_t vka_bb_format_report(const vka_bb_frame *fm2, const vka_bb_frame *fm1,
                                          const vka_bb_frame *fc, const vka_bb_frame *fp1,
                                          char *out, size_t cap) {
    if (!out || cap < 64) return 0;
    size_t pos = 0;
    char row[320];
    const vka_bb_frame *rows[4] = {fm2, fm1, fc, fp1};
    const char *tags[4] = {"F-2", "F-1", "F*", "F+1"};
    for (int i = 0; i < 4; i++) {
        vka_bb_fmt_row(tags[i], rows[i], row, sizeof row);
        int n = snprintf(out + pos, cap - pos, "%s\n", row);
        if (n > 0) pos += ((size_t)n < cap - pos) ? (size_t)n : (cap - pos - 1);
    }

    char anom[512]; anom[0] = 0;
    size_t apos = 0;
    int acnt = 0;
    if (fc) {
        char tmp[128];
        uint32_t pw = fm1 ? fm1->main_rt_w : 0, ph = fm1 ? fm1->main_rt_h : 0;
        if (pw && ph && fc->main_rt_w && fc->main_rt_h && (fc->main_rt_w != pw || fc->main_rt_h != ph)) {
            snprintf(tmp, sizeof tmp, "DRS_RESIZE(%ux%u->%ux%u)", pw, ph, fc->main_rt_w, fc->main_rt_h);
            apos = vka_bb_append_anom(anom, sizeof anom, apos, &acnt, tmp);
        }
        uint32_t nb_prev = fm1 ? fm1->new_images : 0, nb_next = fp1 ? fp1->new_images : 0;
        if (fc->new_images > 0 && fc->new_images > nb_prev * 2u && fc->new_images > nb_next * 2u) {
            snprintf(tmp, sizeof tmp, "NEW_IMAGES(+%u,last=#%llu)", fc->new_images, (unsigned long long)fc->last_new_tex_serial);
            apos = vka_bb_append_anom(anom, sizeof anom, apos, &acnt, tmp);
        }
        if (fc->evicted_images > 0 && (!fm1 || fm1->evicted_images == 0 || fc->evicted_images > fm1->evicted_images * 2u)) {
            snprintf(tmp, sizeof tmp, "EVICT(%u)", fc->evicted_images);
            apos = vka_bb_append_anom(anom, sizeof anom, apos, &acnt, tmp);
        }
        if (fc->zero_shared_promotes > 0) {
            snprintf(tmp, sizeof tmp, "ZERO_PROMOTE(%u)", fc->zero_shared_promotes);
            apos = vka_bb_append_anom(anom, sizeof anom, apos, &acnt, tmp);
        }
        if (fc->ubwc_fallbacks > 0) {
            snprintf(tmp, sizeof tmp, "UBWC_FALLBACK(%u)", fc->ubwc_fallbacks);
            apos = vka_bb_append_anom(anom, sizeof anom, apos, &acnt, tmp);
        }
        if (fc->copyback_waits > 0) {
            snprintf(tmp, sizeof tmp, "COPYBACK_WAIT(%u,tex#%llu)", fc->copyback_waits, (unsigned long long)fc->last_copyback_serial);
            apos = vka_bb_append_anom(anom, sizeof anom, apos, &acnt, tmp);
        }
        if (fc->new_pipelines > 0) {
            snprintf(tmp, sizeof tmp, "NEW_PSO(%u,fs=%016llx)", fc->new_pipelines, (unsigned long long)fc->last_new_fs_key);
            apos = vka_bb_append_anom(anom, sizeof anom, apos, &acnt, tmp);
        }
        uint32_t wp_avg = ((fm1 ? fm1->wp_faults : 0) + (fp1 ? fp1->wp_faults : 0)) / 2u;
        if (fc->wp_faults >= 64u && fc->wp_faults > (wp_avg * 2u + 32u)) {
            snprintf(tmp, sizeof tmp, "WP_SPIKE(%u vs %u)", fc->wp_faults, wp_avg);
            apos = vka_bb_append_anom(anom, sizeof anom, apos, &acnt, tmp);
        }
        uint32_t hd_prev = fm1 ? fm1->hybrid_draws : 0;
        if (fc->hybrid_draws > 0 && fc->hybrid_draws > hd_prev * 2u + 2u) {
            snprintf(tmp, sizeof tmp, "HYBRID_SPIKE(%u vs %u)", fc->hybrid_draws, hd_prev);
            apos = vka_bb_append_anom(anom, sizeof anom, apos, &acnt, tmp);
        }
    }
    int n = snprintf(out + pos, cap - pos, "  anomalies@F*: %s\n", acnt ? anom : "none");
    if (n > 0) pos += ((size_t)n < cap - pos) ? (size_t)n : (cap - pos - 1);
    return pos;
}
