// The buffer-texture timg cache's budget and victim choice (dm/gfx/vk_android/vka_tbuf_budget.h; vka_tbuf.c):
// 192 MiB at or below the 6 GB class, 256 MiB on the 8 GB class, 384 MiB above it (and when MemTotal is
// unknown), or an explicit DM_VK_TBUF_BUDGET_MB override; an entry used within the last 30 frames
// (age < 30) is the working set and is skipped unless allow_ws; a never-copied entry (last 0) goes
// first; the oldest goes otherwise, ties by the larger entry; empty slots and a NULL/empty table give no victim
#include "../../gfx/vk_android/vka_tbuf_budget.h"
#include <stdio.h>

static int g_fail;
#define CHECK(c, ...) do { if (!(c)) { g_fail++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
#define MIB (1ull << 20)

int main(void) {
    // The budget: at/below the 6 GB class 192 MiB (low-RAM unchanged); the 8 GB class (8704 MiB, as VKTL_8GB) 256 MiB; above it, and for unknown, 384 MiB
    CHECK(VKTB_8GB == (8704ULL << 20), "8GB class %llu", (unsigned long long)VKTB_8GB);
    CHECK(VKTB_6GB == (6144ULL << 20), "6GB boundary %llu", (unsigned long long)VKTB_6GB);
    CHECK(vktb_budget_bytes(8 * 1024 * MIB) == 256ULL * MIB, "8 GiB device: %llu", (unsigned long long)vktb_budget_bytes(8 * 1024 * MIB));
    CHECK(vktb_budget_bytes(VKTB_8GB) == 256ULL * MIB, "the 8 GB class boundary: %llu", (unsigned long long)vktb_budget_bytes(VKTB_8GB));
    CHECK(vktb_budget_bytes(VKTB_8GB + MIB) == 384ULL * MIB, "just above the class: %llu", (unsigned long long)vktb_budget_bytes(VKTB_8GB + MIB));
    CHECK(vktb_budget_bytes(16 * 1024 * MIB) == 384ULL * MIB, "16 GiB device: %llu", (unsigned long long)vktb_budget_bytes(16 * 1024 * MIB));
    CHECK(vktb_budget_bytes(0) == 384ULL * MIB, "unknown MemTotal: %llu", (unsigned long long)vktb_budget_bytes(0));
    CHECK(vktb_budget_bytes(VKTB_6GB) == 192ULL * MIB, "the 6 GB boundary stays 192: %llu", (unsigned long long)vktb_budget_bytes(VKTB_6GB));
    CHECK(vktb_budget_bytes(VKTB_6GB + MIB) == 256ULL * MIB, "just above 6 GB joins the 8 GB class: %llu", (unsigned long long)vktb_budget_bytes(VKTB_6GB + MIB));
    CHECK(vktb_budget_bytes(4 * 1024 * MIB) == 192ULL * MIB, "4 GiB device: %llu", (unsigned long long)vktb_budget_bytes(4 * 1024 * MIB));

    // The explicit override (DM_VK_TBUF_BUDGET_MB): MiB as bytes, <= 0 = auto (0 sentinel for the caller)
    CHECK(VKTB_MIN_AGE == 30, "working-set age %d", VKTB_MIN_AGE);
    CHECK(vktb_budget_override_mb(0) == 0, "override 0 = auto");
    CHECK(vktb_budget_override_mb(-5) == 0, "override negative = auto");
    CHECK(vktb_budget_override_mb(1) == MIB, "override 1 MiB: %llu", (unsigned long long)vktb_budget_override_mb(1));
    CHECK(vktb_budget_override_mb(256) == 256ULL * MIB, "override 256 MiB: %llu", (unsigned long long)vktb_budget_override_mb(256));
    CHECK(vktb_budget_override_mb(512) == 512ULL * MIB, "override 512 MiB: %llu", (unsigned long long)vktb_budget_override_mb(512));

    // No victim: empty table, NULL arrays, every slot empty
    uint64_t one_last[] = {7}, one_bytes[] = {MIB};
    CHECK(vktb_pick_victim(one_last, one_bytes, 0, 10, 0) == -1, "n=0");
    CHECK(vktb_pick_victim(NULL, one_bytes, 1, 10, 0) == -1, "NULL lasts");
    CHECK(vktb_pick_victim(one_last, NULL, 1, 10, 0) == -1, "NULL bytes");
    uint64_t z_last[] = {1, 2}, z_bytes[] = {0, 0};
    CHECK(vktb_pick_victim(z_last, z_bytes, 2, 10, 1) == -1, "all slots empty");

    // LRU order, and an empty slot between live ones never picked
    uint64_t lasts[] = {50, 30, 0, 40}, bytes[] = {4 * MIB, 2 * MIB, 0, 8 * MIB};
    CHECK(vktb_pick_victim(lasts, bytes, 4, 100, 0) == 1, "oldest live entry (30) first, empty slot 2 skipped");

    // last 0 (never copied) outranks every stamped entry, whatever its size
    uint64_t l0[] = {90, 0, 10}, b0[] = {64 * MIB, MIB, 32 * MIB};
    CHECK(vktb_pick_victim(l0, b0, 3, 100, 0) == 1, "never-copied entry first");

    // Working set: age < 30 (current frame through 29 frames ago, or stamped in the future) is skipped
    // without allow_ws; age 30 is the first evictable age. (30 frames span a PFB readback lag plus the
    // multi-frame cadence of pool-sampled buffers, so the active working set is not churned every ~2 s.)
    uint64_t lw[] = {100, 99, 97, 150}, bw[] = {MIB, MIB, MIB, MIB};   // cur 100: ages 0, 1, 3, future: all protected
    CHECK(vktb_pick_victim(lw, bw, 4, 100, 0) == -1, "ages 0/1/3/future: all working set, no victim");
    CHECK(vktb_pick_victim(lw, bw, 4, 100, 1) == 2, "allow_ws: the oldest (97) still goes first");
    uint64_t lb[] = {71, 70}, bb[] = {MIB, MIB};   // cur 100: ages 29 (protected), 30 (evictable)
    CHECK(vktb_pick_victim(lb, bb, 2, 100, 0) == 1, "only the age-30 entry may go");
    CHECK(vktb_pick_victim(lb, bb, 2, 100, 1) == 1, "allow_ws: the oldest (70, age 30) still goes first");
    uint64_t lws[] = {100, 99}, bws[] = {MIB, 9 * MIB};
    CHECK(vktb_pick_victim(lws, bws, 2, 100, 0) == -1, "all working set: no victim");
    CHECK(vktb_pick_victim(lws, bws, 2, 100, 1) == 1, "allow_ws fallback: the older of the working set (99)");
    uint64_t lnow[] = {100}, bnow[] = {MIB};
    CHECK(vktb_pick_victim(lnow, bnow, 1, 100, 0) == -1, "used this frame (age 0): protected");
    for (uint64_t age = 1; age < 30; age++)
        CHECK(vktb_pick_victim(lnow, bnow, 1, 100 + age, 0) == -1, "age %llu: protected", (unsigned long long)age);
    CHECK(vktb_pick_victim(lnow, bnow, 1, 130, 0) == 0, "age 30: evictable");
    CHECK(vktb_pick_victim(lnow, bnow, 1, 131, 0) == 0, "age 31: evictable");
    CHECK(vktb_pick_victim(lnow, bnow, 1, 129, 1) == 0, "allow_ws evicts even at age 29");

    // last 0 is never the working set, even at frame 1
    uint64_t lz[] = {0}, bz[] = {MIB};
    CHECK(vktb_pick_victim(lz, bz, 1, 1, 0) == 0, "never copied at frame 1: evictable");

    // Ties on last go to the larger entry; a full tie keeps the lower index
    uint64_t lt[] = {10, 10, 10}, bt[] = {2 * MIB, 8 * MIB, 4 * MIB};
    CHECK(vktb_pick_victim(lt, bt, 3, 100, 0) == 1, "tie on age: the largest entry");
    uint64_t lt2[] = {10, 10}, bt2[] = {4 * MIB, 4 * MIB};
    CHECK(vktb_pick_victim(lt2, bt2, 2, 100, 0) == 0, "tie on age and size: the lower index");

    // Tiered victim at slot exhaustion: age >= 2 first, then age >= 1, then age 0
    uint64_t tier_l[] = {100, 99, 98}, tier_b[] = {MIB, MIB, MIB};
    CHECK(vktb_pick_victim_tiered(tier_l, tier_b, 3, 100) == 2, "tiered: age 2 preferred over age 0/1");
    uint64_t tier1_l[] = {100, 99}, tier1_b[] = {MIB, 9 * MIB};
    CHECK(vktb_pick_victim_tiered(tier1_l, tier1_b, 2, 100) == 1, "tiered: age 1 preferred over age 0");
    uint64_t tier0_l[] = {100}, tier0_b[] = {MIB};
    CHECK(vktb_pick_victim_tiered(tier0_l, tier0_b, 1, 100) == 0, "tiered: age 0 only as last resort");
    uint64_t tier_old_l[] = {99, 50}, tier_old_b[] = {MIB, MIB};
    CHECK(vktb_pick_victim_tiered(tier_old_l, tier_old_b, 2, 100) == 1, "tiered: oldest of the age >= 2 entries");
    CHECK(vktb_pick_victim_tiered(tier_l, tier_b, 0, 100) == -1, "tiered: empty table");
    uint64_t tier_none_b[] = {0, 0};
    CHECK(vktb_pick_victim_tiered(tier_l, tier_none_b, 2, 100) == -1, "tiered: all slots empty");

    // Slot-count prune: none at/below the high-water mark, capped at VKTB_PRUNE_MAX per frame above it
    CHECK(VKTB_PRUNE_HIGH > VKTB_PRUNE_LOW && VKTB_PRUNE_LOW < 8192 && VKTB_PRUNE_MAX == 64, "prune marks: high %d low %d max %d", VKTB_PRUNE_HIGH, VKTB_PRUNE_LOW, VKTB_PRUNE_MAX);
    CHECK(vktb_prune_count(0) == 0 && vktb_prune_count(VKTB_PRUNE_LOW) == 0, "prune count: empty/low -> 0");
    CHECK(vktb_prune_count(VKTB_PRUNE_HIGH) == 0, "prune count: at high-water -> 0");
    CHECK(vktb_prune_count(VKTB_PRUNE_HIGH + 1) == VKTB_PRUNE_MAX, "prune count: above high-water capped at max");
    CHECK(vktb_prune_count(8192) == VKTB_PRUNE_MAX, "prune count: full slot table capped at max");

    if (g_fail) { printf("t_android_tbuf_budget: %d FAILED\n", g_fail); return 1; }
    printf("PASS: tbuf budget (vka_tbuf_budget.h): 192/256/384 MiB by RAM class (+ explicit MB override), working set (age < 30) protected, LRU with size tie-break\n");
    return 0;
}
