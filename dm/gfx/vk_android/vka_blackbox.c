// Android singleton backing for the 64-frame Blackbox Flight Recorder.
// Zero allocation while disabled (only enabled when glitch_watch or DM_VK_AUDIT=1 is active).
#if defined(__ANDROID__)
#include "vka.h"
#include "vka_blackbox.h"

static pthread_mutex_t g_bb_mu = PTHREAD_MUTEX_INITIALIZER;
static vka_bb_ring *g_bb = NULL;
static uint32_t g_bb_prev_rt_w = 0, g_bb_prev_rt_h = 0;

static vka_bb_frame *bb_cur_locked(void) {
    if (!g_bb) {
        g_bb = (vka_bb_ring *)calloc(1, sizeof *g_bb);
        if (!g_bb) return NULL;
    }
    return vka_bb_ring_cur(g_bb);
}

void vka_bb_frame_begin(uint64_t f) {
    if (!vka_bb_on()) return;
    pthread_mutex_lock(&g_bb_mu);
    if (!g_bb) g_bb = (vka_bb_ring *)calloc(1, sizeof *g_bb);
    if (g_bb) {
        const vka_bb_frame *prev = vka_bb_ring_cur(g_bb);
        if (prev && prev->main_rt_w && prev->main_rt_h) {
            g_bb_prev_rt_w = prev->main_rt_w;
            g_bb_prev_rt_h = prev->main_rt_h;
        }
        vka_bb_ring_begin(g_bb, f);
    }
    pthread_mutex_unlock(&g_bb_mu);
}

void vka_bb_add_pass(uint32_t w, uint32_t h, uint32_t load_dc, uint32_t store_dc, uint32_t ds_none) {
    if (!vka_bb_on()) return;
    pthread_mutex_lock(&g_bb_mu);
    vka_bb_frame *e = bb_cur_locked();
    if (e) {
        e->passes++;
        e->tbdr_load_dc += load_dc;
        e->tbdr_store_dc += store_dc;
        e->tbdr_ds_store_none += ds_none;
        vka_bb_note_rt(e, w, h, g_bb_prev_rt_w, g_bb_prev_rt_h);
    }
    pthread_mutex_unlock(&g_bb_mu);
}

void vka_bb_add_draw(int is_hybrid) {
    if (!vka_bb_on()) return;
    pthread_mutex_lock(&g_bb_mu);
    vka_bb_frame *e = bb_cur_locked();
    if (e) {
        e->draws++;
        if (is_hybrid) e->hybrid_draws++;
    }
    pthread_mutex_unlock(&g_bb_mu);
}

void vka_bb_add_dispatch(int bar_skipped) {
    if (!vka_bb_on()) return;
    pthread_mutex_lock(&g_bb_mu);
    vka_bb_frame *e = bb_cur_locked();
    if (e) {
        e->dispatches++;
        if (bar_skipped) e->dispatch_bar_skipped++;
    }
    pthread_mutex_unlock(&g_bb_mu);
}

void vka_bb_add_barrier(int kind) {
    if (!vka_bb_on()) return;
    pthread_mutex_lock(&g_bb_mu);
    vka_bb_frame *e = bb_cur_locked();
    if (e) {
        if (kind == 0) e->full_barriers++;
        else if (kind == 1) e->bar_keep_kept++;
        else if (kind == 2) e->bar_keep_ended++;
    }
    pthread_mutex_unlock(&g_bb_mu);
}

void vka_bb_add_tex_event(int kind, uint32_t count, uint64_t serial) {
    if (!vka_bb_on()) return;
    pthread_mutex_lock(&g_bb_mu);
    vka_bb_frame *e = bb_cur_locked();
    if (e) {
        switch (kind) {
        case VKA_BB_EV_NEW_IMG:
            e->new_images += count;
            if (serial) e->last_new_tex_serial = serial;
            break;
        case VKA_BB_EV_EVICT:
            e->evicted_images += count;
            e->flags |= VKA_BB_F_HAS_EVICT;
            break;
        case VKA_BB_EV_ZERO_PROMOTE:
            e->zero_shared_promotes += count;
            e->flags |= VKA_BB_F_HAS_Z_PROMOTE;
            break;
        case VKA_BB_EV_UBWC_FB:
            e->ubwc_fallbacks += count;
            e->flags |= VKA_BB_F_HAS_UBWC_FB;
            break;
        case VKA_BB_EV_FIRST_UP:
            e->tex_first_uploads += count;
            break;
        case VKA_BB_EV_REUP:
            e->tex_reuploads += count;
            break;
        case VKA_BB_EV_WP_FAULT:
            e->wp_faults += count;
            break;
        case VKA_BB_EV_COPYBACK_WAIT:
            e->copyback_waits += count;
            e->flags |= VKA_BB_F_HAS_CB_WAIT;
            if (serial) e->last_copyback_serial = serial;
            break;
        }
    }
    pthread_mutex_unlock(&g_bb_mu);
}

void vka_bb_add_pso(uint64_t fs_key) {
    if (!vka_bb_on()) return;
    pthread_mutex_lock(&g_bb_mu);
    vka_bb_frame *e = bb_cur_locked();
    if (e) {
        e->new_pipelines++;
        e->flags |= VKA_BB_F_HAS_NEW_PSO;
        if (fs_key) e->last_new_fs_key = fs_key;
    }
    pthread_mutex_unlock(&g_bb_mu);
}

size_t vka_bb_snapshot_report(uint64_t center_frame, char *out, size_t cap) {
    if (!out || !cap) return 0;
    out[0] = 0;
    pthread_mutex_lock(&g_bb_mu);
    if (!g_bb) {
        pthread_mutex_unlock(&g_bb_mu);
        return (size_t)snprintf(out, cap, "  (blackbox ring empty)\n");
    }
    vka_bb_frame b[4];
    const vka_bb_frame *p[4];
    for (int i = 0; i < 4; i++) {
        uint64_t target = (center_frame + (uint64_t)i >= 2) ? (center_frame + (uint64_t)i - 2) : ~0ull;
        const vka_bb_frame *src = (target != ~0ull) ? vka_bb_ring_find(g_bb, target) : NULL;
        if (src) { b[i] = *src; p[i] = &b[i]; }
        else p[i] = NULL;
    }
    pthread_mutex_unlock(&g_bb_mu);
    return vka_bb_format_report(p[0], p[1], p[2], p[3], out, cap);
}
#endif
