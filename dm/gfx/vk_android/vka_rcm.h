// Pure open-addressing render-condition report table (vka_exec.c g_rcm).
// No Vulkan or pthread dependencies: unit-tested directly in dm/host/tests/t_android_tsquery.c.
//
// Properties:
// - 32-byte rc_ent (exact half ARM64 cache line; down from 48 bytes).
// - Splitmix64 hash mixer (eliminates power-of-2 stride clustering on 4 KiB / 64 KiB / 1 MiB aligned addresses).
// - Single-probe upsert (avoids walking the probe chain twice on insert).
// - Rehash-pruning of stale completed entries before growing, with a bounded memory ceiling
//   (VKA_RCM_MAX = 1u << 18 -> max 512 Ki slots * 32 B = 16 MiB, down from 96 MiB).
#pragma once
#include <stdint.h>
#include <stdlib.h>

enum { VKA_RCK_TS = 1, VKA_RCK_CONST = 2, VKA_RCK_OQ = 3, VKA_RCK_VAL = 4 };
enum { VKA_RCM_META_FRESH = 1u << 4, VKA_RCM_META_LOST = 1u << 5 };
enum { VKA_RCM_INIT_CAP = 4096u, VKA_RCM_MAX = 1u << 18 };   // max 262,144 entries (512 Ki slots * 32 B = 16 MiB)

typedef struct {
    uint64_t addr;      // 0 = empty slot
    uint64_t sub;       // submission number that recorded this entry
    uint64_t oq_q0;     // first query sequence number (or value for RCK_CONST / RCK_VAL)
    uint32_t oq_delta;  // oq_q1 - oq_q0 for RCK_OQ (<= OQ_N; 0 for non-OQ)
    uint32_t meta;      // low 4 bits: kind (VKA_RCK_*); bit 4: fresh; bit 5: lost
} vka_rc_ent;

_Static_assert(sizeof(vka_rc_ent) == 32, "vka_rc_ent should stay 32 bytes");

static inline uint32_t vka_rc_kind(const vka_rc_ent *e) { return e->meta & 0xfu; }
static inline uint32_t vka_rc_fresh(const vka_rc_ent *e) { return (e->meta & VKA_RCM_META_FRESH) != 0; }
static inline uint32_t vka_rc_lost(const vka_rc_ent *e) { return (e->meta & VKA_RCM_META_LOST) != 0; }
static inline uint64_t vka_rc_q1(const vka_rc_ent *e) { return e->oq_q0 + (uint64_t)e->oq_delta; }

static inline uint32_t vka_rcm_hash(uint64_t a, uint32_t cap) {
    uint64_t x = a;
    x ^= x >> 30;
    x *= 0xbf58476d1ce4e5b9ull;
    x ^= x >> 27;
    x *= 0x94d049bb133111ebull;
    x ^= x >> 31;
    return (uint32_t)x & (cap - 1u);
}

typedef struct {
    vka_rc_ent *t;
    uint32_t cap, n;
    uint32_t max_probe;
    uint64_t probes, ops, pruned;
    int full_warned;
} vka_rcm_tab;

static inline vka_rc_ent *vka_rcm_find(vka_rcm_tab *m, uint64_t a) {
    if (!m->cap || !a) return NULL;
    uint32_t mask = m->cap - 1u, i = vka_rcm_hash(a, m->cap), p = 1;
    for (;; i = (i + 1u) & mask, p++) {
        vka_rc_ent *e = &m->t[i];
        if (e->addr == a) {
            m->probes += p; m->ops++;
            if (p > m->max_probe) m->max_probe = p;
            return e;
        }
        if (!e->addr) {
            m->probes += p; m->ops++;
            if (p > m->max_probe) m->max_probe = p;
            return NULL;
        }
    }
}

static inline int vka_rcm_keep_entry(const vka_rc_ent *e, uint64_t cur_sub, uint64_t keep_age, int keep_const) {
    if (keep_const && vka_rc_kind(e) == VKA_RCK_CONST) return 1;
    return cur_sub <= e->sub + keep_age;
}

static inline void vka_rcm_rehash_into(vka_rc_ent *dst, uint32_t nc, const vka_rc_ent *src, uint32_t oc,
                                       uint64_t cur_sub, uint64_t keep_age, int keep_const, int prune,
                                       uint32_t *out_n, uint64_t *out_pruned) {
    uint32_t mask = nc - 1u, nn = 0;
    uint64_t pr = 0;
    for (uint32_t k = 0; k < oc; k++) {
        if (!src[k].addr) continue;
        if (prune && !vka_rcm_keep_entry(&src[k], cur_sub, keep_age, keep_const)) { pr++; continue; }
        uint32_t i = vka_rcm_hash(src[k].addr, nc);
        while (dst[i].addr) i = (i + 1u) & mask;
        dst[i] = src[k];
        nn++;
    }
    *out_n = nn;
    *out_pruned = pr;
}

// Rebuilds the table, pruning completed entries older than keep_age submissions first (when cap >= VKA_RCM_INIT_CAP or at cap limit).
// Returns 1 if space is available for a new entry, 0 if the table is at its hard ceiling and cannot make room.
static inline int vka_rcm_make_room(vka_rcm_tab *m, uint64_t cur_sub, uint64_t keep_age, int keep_const) {
    uint32_t nc = m->cap ? m->cap : VKA_RCM_INIT_CAP;
    int try_prune = (m->cap >= VKA_RCM_INIT_CAP);
    if (m->cap && try_prune) {
        // First pass: rebuild at the same capacity dropping stale entries so steady-state rings never grow unboundedly.
        vka_rc_ent *t = (vka_rc_ent *)calloc(m->cap, sizeof *t);
        if (!t) return 0;
        uint32_t nn = 0; uint64_t pr = 0;
        vka_rcm_rehash_into(t, m->cap, m->t, m->cap, cur_sub, keep_age, keep_const, 1, &nn, &pr);
        if ((nn + 1u) * 2u <= m->cap) {
            free(m->t); m->t = t; m->n = nn; m->pruned += pr;
            return 1;
        }
        free(t);
    }
    if (m->cap) nc = m->cap * 2u;
    if (nc > 2u * VKA_RCM_MAX) return 0;
    vka_rc_ent *t = (vka_rc_ent *)calloc(nc, sizeof *t);
    if (!t) return 0;
    uint32_t nn = 0; uint64_t pr = 0;
    if (m->cap) vka_rcm_rehash_into(t, nc, m->t, m->cap, cur_sub, keep_age, keep_const, try_prune, &nn, &pr);
    free(m->t); m->t = t; m->cap = nc; m->n = nn; m->pruned += pr;
    return 1;
}

// Single-probe upsert. Returns 1 if inserted/updated, 0 if refused at ceiling (caller may log once).
static inline int vka_rcm_upsert(vka_rcm_tab *m, uint64_t a, uint64_t sub, uint32_t kind,
                                 uint64_t q0, uint64_t q1, uint32_t fresh, uint32_t lost,
                                 uint64_t keep_age, int keep_const) {
    if (!a) return 1;
    if (!m->cap) {
        if (!vka_rcm_make_room(m, sub, keep_age, keep_const)) return 0;
    }
    uint32_t mask = m->cap - 1u, i = vka_rcm_hash(a, m->cap), p = 1;
    vka_rc_ent *e = NULL;
    for (;; i = (i + 1u) & mask, p++) {
        if (m->t[i].addr == a) { e = &m->t[i]; break; }
        if (!m->t[i].addr) {
            if ((m->n + 1u) * 2u > m->cap) {
                if (!vka_rcm_make_room(m, sub, keep_age, keep_const)) return 0;
                mask = m->cap - 1u;
                i = vka_rcm_hash(a, m->cap);
                while (m->t[i].addr && m->t[i].addr != a) i = (i + 1u) & mask;
                if (m->t[i].addr == a) { e = &m->t[i]; break; }
            }
            e = &m->t[i];
            e->addr = a;
            m->n++;
            break;
        }
    }
    m->probes += p; m->ops++;
    if (p > m->max_probe) m->max_probe = p;
    uint32_t delta = (kind == VKA_RCK_OQ && q1 >= q0 && (q1 - q0) <= UINT32_MAX) ? (uint32_t)(q1 - q0) : 0u;
    uint32_t meta = (kind & 0xfu) | (fresh ? VKA_RCM_META_FRESH : 0u) | (lost ? VKA_RCM_META_LOST : 0u);
    e->sub = sub;
    e->oq_q0 = q0;
    e->oq_delta = delta;
    e->meta = meta;
    return 1;
}

// Extract a contiguous occlusion query range [out_q0, out_q1) for non-blocking CPU peek (or GPU conditional
// rendering when out_q1 - out_q0 == 1). Supports oq_delta >= 1 and explicit VKA_RCK_VAL(0) pairings (from
// OP_REPORT_VALUE), while keeping VKA_RCK_CONST (uncounted counters) and VKA_RCK_TS rejected.
// Sets *need_zero_side to 0 (addr) or 1 (addr+16) when the paired slot has no table entry and the caller
// must confirm guest memory holds 0 with no pending GPU write, or -1 when no empty-slot read is needed.
static inline int vka_rc_oq_range(const vka_rc_ent *e0, const vka_rc_ent *e1,
                                  uint64_t *out_q0, uint64_t *out_q1, int *need_zero_side) {
    *out_q0 = UINT64_MAX;
    *out_q1 = UINT64_MAX;
    *need_zero_side = -1;
    int k0 = e0 ? (int)vka_rc_kind(e0) : 0;
    int k1 = e1 ? (int)vka_rc_kind(e1) : 0;
    if (k0 == VKA_RCK_OQ && vka_rc_fresh(e0) && !vka_rc_lost(e0) && e0->oq_delta >= 1u) {
        if (!e1) {
            *out_q0 = e0->oq_q0; *out_q1 = vka_rc_q1(e0); *need_zero_side = 1;
            return 1;
        }
        if (k1 == VKA_RCK_VAL && e1->oq_q0 == 0) {
            *out_q0 = e0->oq_q0; *out_q1 = vka_rc_q1(e0);
            return 1;
        }
    }
    if (k0 == VKA_RCK_OQ && k1 == VKA_RCK_OQ && !vka_rc_fresh(e1) && !vka_rc_lost(e1) &&
        e1->oq_q0 == vka_rc_q1(e0) && e1->oq_delta >= 1u) {
        *out_q0 = e1->oq_q0; *out_q1 = vka_rc_q1(e1);
        return 1;
    }
    if (k1 == VKA_RCK_OQ && vka_rc_fresh(e1) && !vka_rc_lost(e1) && e1->oq_delta >= 1u) {
        if (!e0) {
            *out_q0 = e1->oq_q0; *out_q1 = vka_rc_q1(e1); *need_zero_side = 0;
            return 1;
        }
        if (k0 == VKA_RCK_VAL && e0->oq_q0 == 0) {
            *out_q0 = e1->oq_q0; *out_q1 = vka_rc_q1(e1);
            return 1;
        }
    }
    return 0;
}

static inline void vka_rcm_free(vka_rcm_tab *m) {
    free(m->t);
    *m = (vka_rcm_tab){0};
}
