// Pure descriptor push-stamp helper (vka_draw.c bind_sets): skips redundant memcpy + push_same()
// when every active stage is a clean g_swm memo hit whose (stage, slot stamp) tuple and layout match
// the last pushed set 0. Header-only, no Vulkan deps; tested by dm/host/tests/t_android_desc_stamp.c.
#ifndef VKA_DESC_STAMP_H
#define VKA_DESC_STAMP_H
#include <stdint.h>

enum { VKA_DS_MAX_ST = 8 };

typedef struct {
    int valid;
    uintptr_t set0;      // VkDescriptorSetLayout cast to uintptr_t
    uint32_t pc;         // push constant layout fingerprint
    int nst;
    uint8_t st[VKA_DS_MAX_ST];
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

static inline void vka_push_sig_set(vka_push_sig *s, uintptr_t set0, uint32_t pc,
                                    int nst, const uint8_t *st, const uint64_t *stamp) {
    if (!s || nst <= 0 || nst > VKA_DS_MAX_ST) {
        if (s) s->valid = 0;
        return;
    }
    s->set0 = set0;
    s->pc = pc;
    s->nst = nst;
    for (int i = 0; i < nst; i++) {
        s->st[i] = st[i];
        s->stamp[i] = stamp[i];
        if (!stamp[i]) { s->valid = 0; return; }
    }
    s->valid = 1;
}
#endif
