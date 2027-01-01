// Pure descriptor push-stamp helper (vka_draw.c bind_sets): skips redundant memcpy + push_same()
// when every active stage is a clean g_swm memo hit whose (stage, slot stamp) tuple and layout match
// the last pushed set 0. Header-only, no Vulkan deps; tested by dm/host/tests/t_android_desc_stamp.c.
#ifndef VKA_DESC_STAMP_H
#define VKA_DESC_STAMP_H
#include <stdatomic.h>
#include <stdint.h>

enum { VKA_DS_MAX_ST = 8 };

typedef struct {
    int valid;
    uintptr_t set0;      // VkDescriptorSetLayout cast to uintptr_t
    uint32_t pc;         // push constant layout fingerprint
    int nst;
    uint8_t st[VKA_DS_MAX_ST];
    uint16_t st_base[VKA_DS_MAX_ST];   // starting write index of each stage in g_pd[c].w
    uint16_t st_nw[VKA_DS_MAX_ST];     // descriptor write count of each stage in g_pd[c].w
    uint64_t stamp[VKA_DS_MAX_ST];
} vka_push_sig;

static inline void vka_push_sig_clear(vka_push_sig *s) {
    if (s) s->valid = 0;
}

static inline int vka_push_sig_match(const vka_push_sig *s, uintptr_t set0, uint32_t pc,
                                     int nst, const uint8_t *st, const uint64_t *stamp) {
    if (!s || !s->valid || s->set0 != set0 || s->pc != pc || s->nst != nst || nst <= 0 || nst > VKA_DS_MAX_ST)
        return 0;
    for (int i = 0; i < nst; i++) {
        if (s->st[i] != st[i] || !stamp[i] || s->stamp[i] != stamp[i]) return 0;
    }
    return 1;
}

static inline int vka_push_sig_ubo_elig(const vka_push_sig *s, uintptr_t set0, uint32_t pc,
                                        int nst, const uint8_t *st, const uint16_t *st_base,
                                        const uint16_t *st_nw, const uint64_t *stamp,
                                        const uint8_t *is_ubo_patch) {
    if (!s || !s->valid || s->set0 != set0 || s->pc != pc || s->nst != nst || nst <= 0 || nst > VKA_DS_MAX_ST)
        return 0;
    int any_patch = 0;
    for (int i = 0; i < nst; i++) {
        if (s->st[i] != st[i] || s->st_base[i] != st_base[i] || s->st_nw[i] != st_nw[i] ||
            !stamp[i] || s->stamp[i] != stamp[i])
            return 0;
        if (is_ubo_patch && is_ubo_patch[i]) any_patch = 1;
    }
    return any_patch;
}

static inline void vka_push_sig_set_ex(vka_push_sig *s, uintptr_t set0, uint32_t pc,
                                       int nst, const uint8_t *st, const uint16_t *st_base,
                                       const uint16_t *st_nw, const uint64_t *stamp) {
    if (!s || nst <= 0 || nst > VKA_DS_MAX_ST) {
        if (s) s->valid = 0;
        return;
    }
    s->set0 = set0;
    s->pc = pc;
    s->nst = nst;
    for (int i = 0; i < nst; i++) {
        s->st[i] = st[i];
        s->st_base[i] = st_base ? st_base[i] : 0;
        s->st_nw[i] = st_nw ? st_nw[i] : 0;
        s->stamp[i] = stamp[i];
        if (!stamp[i]) { s->valid = 0; return; }
    }
    s->valid = 1;
}

static inline void vka_push_sig_set(vka_push_sig *s, uintptr_t set0, uint32_t pc,
                                    int nst, const uint8_t *st, const uint64_t *stamp) {
    vka_push_sig_set_ex(s, set0, pc, nst, st, NULL, NULL, stamp);
}

// Pure render-pass generation check for g_swm descriptor-write memoization:
// entries built in the same pass always match; entries from another pass match ONLY when
// no bound image was in_fb / feedback-looped when cached AND none of its images is in the
// currently active render pass.
static inline int vka_swm_rp_ok(uint64_t entry_rp_gen, uint64_t cur_rp_gen,
                                uint8_t entry_in_fb_any, uint32_t entry_fb_loop,
                                int cur_ims_in_rp) {
    if (entry_rp_gen == cur_rp_gen) return 1;
    if (entry_in_fb_any || entry_fb_loop) return 0;
    return !cur_ims_in_rp;
}

// Pure submission-boundary check for g_swm descriptor-write memoization:
// entries that bind any per-submission scratch span (VKA_R_DRV, VKA_R_GMEM_MAP, VKA_R_GMEM_LOG,
// alpha-ref VKA_R_SUPPORT copy, unaligned/UB ubo_desc scratch copy, or texel buffer view) must
// stay within their submission; non-scratch entries safely persist across submissions while
// tgen/mgen/sgen/tw_gen/ub_op_gen/rp_gen match.
static inline int vka_swm_sub_ok(uint64_t entry_sub_id, uint64_t cur_sub_id, uint8_t uses_scratch) {
    return !uses_scratch || entry_sub_id == cur_sub_id;
}

// Pure draw-observed texture-ID tracking helpers (vka_tex.c treg / treg_seen_mark):
// Only IDs observed by a draw (or replacing a live image/tbuf mapping) bump g_treg_bound_gen,
// so registering brand-new unused IDs does not flush draw-side memos (g_swm, g_mi_memo, etc.).
// Ordering: treg() writes slot metadata, g_tver[id], and g_tisbuf[id] BEFORE clearing the seen bit
// with seq_cst and bumping bound_gen with release; readers mark seen with seq_cst BEFORE reading
// metadata/versions, so a concurrent treg() either bumps bound_gen (invalidating the memo) or
// publishes its new data before the reader loads it.
static inline void vka_treg_mark_seen_word(_Atomic uint64_t *word, uint64_t bit) {
    if (!word) return;
    if (atomic_load_explicit(word, memory_order_acquire) & bit) return;
    atomic_fetch_or_explicit(word, bit, memory_order_seq_cst);
}

static inline int vka_treg_bound_on_reg(_Atomic uint64_t *word, uint64_t bit, int had_live, _Atomic uint32_t *bound_gen) {
    int was_seen = 0;
    if (word) {
        uint64_t prev = atomic_fetch_and_explicit(word, ~bit, memory_order_seq_cst);
        was_seen = (prev & bit) != 0;
    }
    if (was_seen || had_live) {
        if (bound_gen) atomic_fetch_add_explicit(bound_gen, 1, memory_order_release);
        return 1;
    }
    return 0;
}
#endif
