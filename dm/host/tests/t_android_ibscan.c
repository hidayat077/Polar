// Primitive restart index scan, direct rewrite, and dirty-tracked memoization cache (vka_ibscan.h).
#include <stdio.h>
#include <string.h>
#include "../../gfx/vk_android/vka_ibscan.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

static int ref_scan_u16(const uint16_t *src, uint32_t count, uint32_t rst) {
    int hit = 0, clash = 0;
    for (uint32_t k = 0; k < count; k++) {
        if ((uint32_t)src[k] == rst) hit = 1;
        else if ((uint32_t)src[k] == 0xffffu) clash = 1;
    }
    if (clash) return VKA_IBSCAN_CLASH;
    return hit ? VKA_IBSCAN_HIT : VKA_IBSCAN_NONE;
}

static int ref_scan_u32(const uint32_t *src, uint32_t count, uint32_t rst) {
    int hit = 0, clash = 0;
    for (uint32_t k = 0; k < count; k++) {
        if (src[k] == rst) hit = 1;
        else if (src[k] == 0xffffffffu) clash = 1;
    }
    if (clash) return VKA_IBSCAN_CLASH;
    return hit ? VKA_IBSCAN_HIT : VKA_IBSCAN_NONE;
}

int main(void) {
    // Case A: UINT16 with restart_idx > 0xffff is always a no-op
    CHECK(vka_ibscan_noop(1, 0xffffffffu) == 1, "u16 0xffffffff noop");
    CHECK(vka_ibscan_noop(1, 0x10000u) == 1, "u16 0x10000 noop");
    CHECK(vka_ibscan_noop(1, 0xffffu) == 0, "u16 0xffff not noop");
    CHECK(vka_ibscan_noop(1, 0x1234u) == 0, "u16 0x1234 not noop");
    CHECK(vka_ibscan_noop(2, 0xffffffffu) == 0, "u32 0xffffffff not noop");
    CHECK(vka_ibscan_mem(NULL, 100, 1, 0xffffffffu) == VKA_IBSCAN_NONE, "u16 >0xffff skips pointer deref");

    // Empty and error cases
    CHECK(vka_ibscan_mem(NULL, 0, 1, 0x1234u) == VKA_IBSCAN_NONE, "u16 empty");
    CHECK(vka_ibscan_mem(NULL, 0, 2, 0x1234u) == VKA_IBSCAN_NONE, "u32 empty");
    CHECK(vka_ibscan_mem(NULL, 4, 1, 0x1234u) == VKA_IBSCAN_ERR, "u16 null err");
    CHECK(vka_ibscan_mem(NULL, 4, 2, 0x1234u) == VKA_IBSCAN_ERR, "u32 null err");
    CHECK(vka_ibscan_mem((const uint16_t[]){1}, 1, 0, 0x12u) == VKA_IBSCAN_ERR, "unsupported itype err");

    // UINT16: none, single element, odd length, hit without clash, hit with clash, clash only
    {
        uint16_t none[] = {0, 1, 2, 3, 4};
        uint16_t one_none[] = {7};
        uint16_t one_hit[] = {0x8000};
        uint16_t hit[] = {1, 2, 0x8000, 4, 0x8000};
        uint16_t clash_after[] = {0x8000, 1, 0xffff};
        uint16_t clash_before[] = {0xffff, 1, 0x8000};
        uint16_t clash_only[] = {0, 0xffff, 2};
        uint16_t out[5] = {0}, ref[5] = {0};

        CHECK(vka_ibscan_mem(none, 5, 1, 0x8000) == ref_scan_u16(none, 5, 0x8000), "u16 none");
        CHECK(vka_ibscan_mem(one_none, 1, 1, 0x8000) == VKA_IBSCAN_NONE, "u16 single none");
        CHECK(vka_ibscan_mem(one_hit, 1, 1, 0x8000) == VKA_IBSCAN_HIT, "u16 single hit");
        CHECK(vka_ibscan_mem(hit, 5, 1, 0x8000) == ref_scan_u16(hit, 5, 0x8000), "u16 hit odd");
        CHECK(vka_ibscan_mem(clash_after, 3, 1, 0x8000) == VKA_IBSCAN_CLASH, "u16 clash after hit");
        CHECK(vka_ibscan_mem(clash_before, 3, 1, 0x8000) == VKA_IBSCAN_CLASH, "u16 clash before hit");
        CHECK(vka_ibscan_mem(clash_only, 3, 1, 0x8000) == VKA_IBSCAN_CLASH, "u16 clash only");
        CHECK(vka_ibscan_mem(clash_only, 3, 1, 0xffffffffu) == VKA_IBSCAN_NONE, "u16 >0xffff ignores clash");
        CHECK(vka_ibscan_mem(clash_only, 3, 1, 0xffffu) == VKA_IBSCAN_NONE, "u16 all-ones returns none");

        for (int k = 0; k < 5; k++) ref[k] = hit[k] == 0x8000 ? 0xffffu : hit[k];
        vka_ibscan_rewrite_mem(hit, out, 5, 1, 0x8000);
        CHECK(memcmp(out, ref, sizeof ref) == 0, "u16 rewrite equivalence");
    }

    // UINT32: none, single element, odd length, hit without clash, hit with clash, unaligned copy
    {
        uint32_t none[] = {10, 20, 30, 40, 50};
        uint32_t one_hit[] = {0xdeadbeefu};
        uint32_t hit[] = {1, 0xdeadbeefu, 3, 0xdeadbeefu, 5};
        uint32_t clash_hit[] = {0xdeadbeefu, 0xffffffffu, 3};
        uint32_t out[5] = {0}, ref[5] = {0};

        CHECK(vka_ibscan_mem(none, 5, 2, 0xdeadbeefu) == ref_scan_u32(none, 5, 0xdeadbeefu), "u32 none");
        CHECK(vka_ibscan_mem(one_hit, 1, 2, 0xdeadbeefu) == VKA_IBSCAN_HIT, "u32 single hit");
        CHECK(vka_ibscan_mem(hit, 5, 2, 0xdeadbeefu) == ref_scan_u32(hit, 5, 0xdeadbeefu), "u32 hit odd");
        CHECK(vka_ibscan_mem(clash_hit, 3, 2, 0xdeadbeefu) == VKA_IBSCAN_CLASH, "u32 clash+hit");
        CHECK(vka_ibscan_mem(clash_hit, 3, 2, 0xffffffffu) == VKA_IBSCAN_NONE, "u32 all-ones returns none");

        for (int k = 0; k < 5; k++) ref[k] = hit[k] == 0xdeadbeefu ? 0xffffffffu : hit[k];
        vka_ibscan_rewrite_mem(hit, out, 5, 2, 0xdeadbeefu);
        CHECK(memcmp(out, ref, sizeof ref) == 0, "u32 rewrite equivalence");

        // Unaligned byte buffer check (ASan/UBSan clean)
        uint8_t ubuf[sizeof(hit) + 1];
        uint8_t udst[sizeof(hit) + 1];
        memcpy(ubuf + 1, hit, sizeof hit);
        CHECK(vka_ibscan_mem(ubuf + 1, 5, 2, 0xdeadbeefu) == VKA_IBSCAN_HIT, "u32 unaligned scan");
        vka_ibscan_rewrite_mem(ubuf + 1, udst + 1, 5, 2, 0xdeadbeefu);
        CHECK(memcmp(udst + 1, ref, sizeof ref) == 0, "u32 unaligned rewrite");
    }

    // Memoization cache: hit, key mismatch, span mismatch, rw_gen invalidation, NULL span rejected
    {
        static vka_ibscan_cache c;
        int dummy_span_a = 1, dummy_span_b = 2;
        uint16_t buf[4] = {1, 2, 3, 4};

        vka_ibscan_cache_store(&c, 0x1000, buf, 4, 1, 0x8000, NULL, 10, 5);
        CHECK(vka_ibscan_cache_find(&c, 0x1000, buf, 4, 1, 0x8000, &dummy_span_a, 5) == NULL, "null span never stored");

        vka_ibscan_cache_store(&c, 0x1000, buf, 4, 1, 0x8000, &dummy_span_a, 10, 5);
        const vka_ibscan_ent *e = vka_ibscan_cache_find(&c, 0x1000, buf, 4, 1, 0x8000, &dummy_span_a, 5);
        CHECK(e != NULL && e->stamp == 10, "cache hit preserves stamp");
        CHECK(vka_ibscan_cache_find(&c, 0x1000, buf, 4, 1, 0x8001, &dummy_span_a, 5) == NULL, "restart_idx mismatch");
        CHECK(vka_ibscan_cache_find(&c, 0x1000, buf, 5, 1, 0x8000, &dummy_span_a, 5) == NULL, "count mismatch");
        CHECK(vka_ibscan_cache_find(&c, 0x1000, buf, 4, 2, 0x8000, &dummy_span_a, 5) == NULL, "itype mismatch");
        CHECK(vka_ibscan_cache_find(&c, 0x1000, buf, 4, 1, 0x8000, &dummy_span_b, 5) == NULL, "span mismatch");
        CHECK(vka_ibscan_cache_find(&c, 0x1000, buf, 4, 1, 0x8000, &dummy_span_a, 6) == NULL, "rw_gen invalidation");
        CHECK(vka_ibscan_cache_find(&c, 0x2000, buf, 4, 1, 0x8000, &dummy_span_a, 5) == NULL, "addr mismatch");
    }

    if (!fails) printf("t_android_ibscan: ok\n");
    return fails != 0;
}
