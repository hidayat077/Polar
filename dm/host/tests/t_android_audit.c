// Host unit tests for vka_audit.h (Milestone 3 one-shot deduplicated audit hash table).
#include "../../gfx/vk_android/vka_audit.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
    _Atomic uint64_t *slots = calloc(VKA_AUDIT_SLOTS, sizeof *slots);
    assert(slots != NULL);

    uint64_t s1 = vka_audit_sig(VKA_AUDIT_FEEDBACK_HAZARD, 0x123456789abcdef0ull, 0, 97, 126);
    uint64_t s2 = vka_audit_sig(VKA_AUDIT_FEEDBACK_HAZARD, 0x123456789abcdef0ull, 1, 97, 126);
    uint64_t s3 = vka_audit_sig(VKA_AUDIT_DEPTH_STATE_ODD, 0x123456789abcdef0ull, 0, 97, 126);
    assert(s1 != 0 && s1 != s2 && s1 != s3 && s2 != s3);

    // First insert succeeds; duplicate returns 0.
    assert(vka_audit_insert(slots, VKA_AUDIT_SLOTS, s1) == 1);
    assert(vka_audit_insert(slots, VKA_AUDIT_SLOTS, s1) == 0);
    assert(vka_audit_insert(slots, VKA_AUDIT_SLOTS, s2) == 1);
    assert(vka_audit_insert(slots, VKA_AUDIT_SLOTS, s3) == 1);

    // Category names are stable and non-empty.
    for (int i = 0; i < VKA_AUDIT_CAT_COUNT; i++) {
        assert(strcmp(vka_audit_cat_name(i), "UNKNOWN") != 0);
    }
    assert(strcmp(vka_audit_cat_name(999), "UNKNOWN") == 0);

    // Small table saturation returns 0 cleanly without infinite loop.
    _Atomic uint64_t tiny[8];
    memset(tiny, 0, sizeof tiny);
    for (int i = 0; i < 8; i++) assert(vka_audit_insert(tiny, 8, (uint64_t)(i + 1)) == 1);
    assert(vka_audit_insert(tiny, 8, 99) == 0);
    assert(vka_audit_insert(tiny, 8, 1) == 0);

    // Non-power-of-two table rejected cleanly.
    assert(vka_audit_insert(tiny, 7, 123) == 0);

    // Range overlap checks for ALIAS_HAZARD.
    assert(vka_audit_ranges_overlap(0x1000, 0x2000, 0x1800, 0x3000) == 1);
    assert(vka_audit_ranges_overlap(0x1000, 0x2000, 0x2000, 0x3000) == 0);
    assert(vka_audit_ranges_overlap(0x1000, 0x2000, 0x0500, 0x1000) == 0);
    assert(vka_audit_ranges_overlap(0x2000, 0x1000, 0x1200, 0x1800) == 0);
    assert(VKA_AUDIT_CAT_COUNT == 12);

    free(slots);
    printf("t_android_audit: OK\n");
    return 0;
}
