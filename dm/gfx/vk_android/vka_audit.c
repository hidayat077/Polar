// Runtime one-shot deduplicated graphics audit for NVN -> Vulkan (Milestone 3: DM_VK_AUDIT=1).
// Zero memory is allocated while DM_VK_AUDIT is off; the 32 KiB hash table is created lazily on
// the first audit hit. Every unique (cat, key, binding, fmt_a, fmt_b) is logged at most once.
#if defined(__ANDROID__)
#include "vka.h"
#include "vka_audit.h"
#include <stdarg.h>
#include <stdlib.h>

static _Atomic(_Atomic uint64_t *) g_slots;
static _Atomic uint32_t g_cat_counts[VKA_AUDIT_CAT_COUNT];
static pthread_mutex_t g_alloc_mu = PTHREAD_MUTEX_INITIALIZER;
static _Atomic uint64_t g_bar_gen = 1;

enum {
    AUDIT_IMG_SLOTS = 256,
    AUDIT_ALIAS_SLOTS = 64,
};

typedef struct {
    uint64_t serial;
    uint64_t discard_gen;
    uint8_t  discard_kind;    // 'L' load_dont_care, 'N' store_none/dc
    uint8_t  unbar_src;       // 'C' compute deferred barrier, 'B' bar_keep
    uint16_t pad;
    uint64_t unbar_write_gen; // barrier gen when written; hazard if > g_bar_gen
} audit_img_st;

typedef struct {
    uint64_t frame;
    uint64_t lo, hi;
    uint64_t serial;
    uint32_t w, h;
    int32_t  vk_fmt;
    uint8_t  ubwc;
} audit_alias_ent;

static pthread_mutex_t g_st_mu = PTHREAD_MUTEX_INITIALIZER;
static audit_img_st *g_img_st = NULL;
static audit_alias_ent *g_alias = NULL;
static uint32_t g_alias_pos = 0;

static audit_img_st *img_st_slot_locked(uint64_t serial, int create) {
    if (!serial) return NULL;
    if (!g_img_st) {
        if (!create) return NULL;
        g_img_st = (audit_img_st *)calloc(AUDIT_IMG_SLOTS, sizeof *g_img_st);
        if (!g_img_st) return NULL;
    }
    size_t idx = (size_t)vka_audit_mix(serial) & (AUDIT_IMG_SLOTS - 1);
    audit_img_st *s = &g_img_st[idx];
    if (create && s->serial != serial) {
        memset(s, 0, sizeof *s);
        s->serial = serial;
    }
    return (s->serial == serial) ? s : NULL;
}

void vka_audit_bump_barrier(void) {
    if (!VKA_ENV("DM_VK_AUDIT", 0)) return;
    atomic_fetch_add_explicit(&g_bar_gen, 1, memory_order_release);
}

void vka_audit_note_discard(uint64_t serial, uint8_t kind) {
    if (!VKA_ENV("DM_VK_AUDIT", 0) || !serial) return;
    pthread_mutex_lock(&g_st_mu);
    audit_img_st *s = img_st_slot_locked(serial, 1);
    if (s) {
        s->discard_gen = atomic_load_explicit(&g_bar_gen, memory_order_relaxed);
        s->discard_kind = kind;
    }
    pthread_mutex_unlock(&g_st_mu);
}

void vka_audit_clear_discard(uint64_t serial) {
    if (!VKA_ENV("DM_VK_AUDIT", 0) || !serial) return;
    pthread_mutex_lock(&g_st_mu);
    audit_img_st *s = img_st_slot_locked(serial, 0);
    if (s) { s->discard_gen = 0; s->discard_kind = 0; }
    pthread_mutex_unlock(&g_st_mu);
}

void vka_audit_note_write(uint64_t serial, uint8_t src) {
    if (!VKA_ENV("DM_VK_AUDIT", 0) || !serial) return;
    uint64_t bg = atomic_load_explicit(&g_bar_gen, memory_order_relaxed);
    pthread_mutex_lock(&g_st_mu);
    audit_img_st *s = img_st_slot_locked(serial, 1);
    if (s) {
        s->unbar_write_gen = bg + 1;
        s->unbar_src = src;
        s->discard_gen = 0;
        s->discard_kind = 0;
    }
    pthread_mutex_unlock(&g_st_mu);
}

void vka_audit_check_read(uint64_t serial, uint64_t sh_key, uint32_t binding, uint32_t w, uint32_t h, int32_t vk_fmt) {
    if (!VKA_ENV("DM_VK_AUDIT", 0) || !serial) return;
    uint64_t bg = atomic_load_explicit(&g_bar_gen, memory_order_acquire);
    uint8_t disc_k = 0, unbar_src = 0;
    pthread_mutex_lock(&g_st_mu);
    audit_img_st *s = img_st_slot_locked(serial, 0);
    if (s) {
        if (s->unbar_write_gen > bg) unbar_src = s->unbar_src;
        if (s->discard_gen && s->discard_kind == 'L') {
            disc_k = s->discard_kind;
            s->discard_gen = 0;
            s->discard_kind = 0;
        }
    }
    pthread_mutex_unlock(&g_st_mu);
    if (unbar_src) {
        vka_audit_log(VKA_AUDIT_SYNC_RAW_SUSPECT, sh_key, binding, (uint32_t)vk_fmt, (uint32_t)unbar_src,
                      "shader %016llx b=%u reads tex#%llu (%ux%u vk=%d) written by %s without intervening barrier",
                      (unsigned long long)sh_key, binding, (unsigned long long)serial, w, h, vk_fmt,
                      unbar_src == 'C' ? "compute_no_bar" : "bar_keep");
    }
    if (disc_k) {
        vka_audit_log(VKA_AUDIT_TBDR_DISCARD_HAZARD, sh_key, binding, (uint32_t)vk_fmt, (uint32_t)disc_k,
                      "shader %016llx b=%u reads tex#%llu (%ux%u vk=%d) after LOAD_OP_DONT_CARE without intervening write",
                      (unsigned long long)sh_key, binding, (unsigned long long)serial, w, h, vk_fmt);
    }
}

void vka_audit_check_alias(uint64_t frame, uint64_t lo, uint64_t hi, uint64_t serial,
                           uint32_t w, uint32_t h, uint8_t ubwc, int32_t vk_fmt) {
    if (!VKA_ENV("DM_VK_AUDIT", 0) || !serial || hi <= lo) return;
    int hit = 0;
    audit_alias_ent other;
    memset(&other, 0, sizeof other);
    pthread_mutex_lock(&g_st_mu);
    if (!g_alias) g_alias = (audit_alias_ent *)calloc(AUDIT_ALIAS_SLOTS, sizeof *g_alias);
    if (g_alias) {
        for (int i = 0; i < AUDIT_ALIAS_SLOTS; i++) {
            const audit_alias_ent *e = &g_alias[i];
            if (e->frame == frame && e->serial && e->serial != serial &&
                vka_audit_ranges_overlap(lo, hi, e->lo, e->hi)) {
                other = *e;
                hit = 1;
                break;
            }
        }
        g_alias[g_alias_pos % AUDIT_ALIAS_SLOTS] = (audit_alias_ent){
            .frame = frame, .lo = lo, .hi = hi, .serial = serial,
            .w = w, .h = h, .vk_fmt = vk_fmt, .ubwc = ubwc
        };
        g_alias_pos++;
    }
    pthread_mutex_unlock(&g_st_mu);
    if (hit) {
        vka_audit_log(VKA_AUDIT_ALIAS_HAZARD, serial ^ other.serial, ((uint32_t)ubwc << 1) | other.ubwc,
                      (uint32_t)vk_fmt, (uint32_t)other.vk_fmt,
                      "tex#%llu (%ux%u vk=%d ubwc=%u [%#llx..%#llx)) overlaps live RT tex#%llu (%ux%u vk=%d ubwc=%u [%#llx..%#llx)) at frame %llu",
                      (unsigned long long)serial, w, h, vk_fmt, (unsigned)ubwc,
                      (unsigned long long)lo, (unsigned long long)hi,
                      (unsigned long long)other.serial, other.w, other.h, other.vk_fmt, (unsigned)other.ubwc,
                      (unsigned long long)other.lo, (unsigned long long)other.hi,
                      (unsigned long long)frame);
    }
}

static _Atomic uint64_t *ensure_slots(void) {
    _Atomic uint64_t *p = atomic_load_explicit(&g_slots, memory_order_acquire);
    if (p) return p;
    pthread_mutex_lock(&g_alloc_mu);
    p = atomic_load_explicit(&g_slots, memory_order_relaxed);
    if (!p) {
        p = (_Atomic uint64_t *)calloc(VKA_AUDIT_SLOTS, sizeof *p);
        if (p) atomic_store_explicit(&g_slots, p, memory_order_release);
    }
    pthread_mutex_unlock(&g_alloc_mu);
    return p;
}

void vka_audit_summary(char *out, size_t cap) {
    if (!out || !cap) return;
    uint32_t counts[VKA_AUDIT_CAT_COUNT];
    for (int i = 0; i < VKA_AUDIT_CAT_COUNT; i++)
        counts[i] = atomic_load_explicit(&g_cat_counts[i], memory_order_relaxed);
    (void)vka_audit_format_summary(counts, out, cap);
}

void vka_audit_log(int cat, uint64_t key, uint32_t binding, uint32_t fmt_a, uint32_t fmt_b, const char *fmt, ...) {
    int mode = VKA_ENV("DM_VK_AUDIT", 0);
    if (!mode) return;
    _Atomic uint64_t *slots = ensure_slots();
    if (!slots) return;
    uint64_t sig = vka_audit_sig(cat, key, binding, fmt_a, fmt_b);
    if (!vka_audit_insert(slots, VKA_AUDIT_SLOTS, sig)) return;

    int cap_hit = 0;
    if (!vka_audit_cat_should_log(g_cat_counts, cat, mode >= 2, &cap_hit)) return;

    char msg[512];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(msg, sizeof msg, fmt, ap);
    va_end(ap);
    VLOG("audit [%s]: %s", vka_audit_cat_name(cat), msg);
    if (cap_hit)
        VLOG("audit [%s]: log cap (%d) reached; further hits counted in stats (DM_VK_AUDIT=2 for all)",
             vka_audit_cat_name(cat), VKA_AUDIT_CAT_LOG_CAP);
}
#endif
