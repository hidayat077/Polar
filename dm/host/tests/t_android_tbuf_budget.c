// The buffer-texture timg cache's budget and victim choice (dm/gfx/vk_android/vka_tbuf_budget.h; vka_tbuf.c):
// 192 MiB on the 8 GB class, 384 MiB above it (and when MemTotal is unknown); an entry used in the current or the
// previous frame (age < 2) is the working set and is skipped unless allow_ws; a never-copied entry (last 0) goes
// first; the oldest goes otherwise, ties by the larger entry; empty slots and a NULL/empty table give no victim
#include "../../gfx/vk_android/vka_tbuf_budget.h"
#include <stdio.h>

static int g_fail;
#define CHECK(c, ...) do { if (!(c)) { g_fail++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
#define MIB (1ull << 20)

int main(void) {
    // The budget: the 8 GB class (8704 MiB, as VKTL_8GB) and under it 192 MiB; above it, and for unknown, 384 MiB
    CHECK(VKTB_8GB == (8704ULL << 20), "8GB class %llu", (unsigned long long)VKTB_8GB);
    CHECK(vktb_budget_bytes(8 * 1024 * MIB) == 192ULL * MIB, "8 GiB device: %llu", (unsigned long long)vktb_budget_bytes(8 * 1024 * MIB));
    CHECK(vktb_budget_bytes(VKTB_8GB) == 192ULL * MIB, "the 8 GB class boundary: %llu", (unsigned long long)vktb_budget_bytes(VKTB_8GB));
    CHECK(vktb_budget_bytes(VKTB_8GB + MIB) == 384ULL * MIB, "just above the class: %llu", (unsigned long long)vktb_budget_bytes(VKTB_8GB + MIB));
    CHECK(vktb_budget_bytes(16 * 1024 * MIB) == 384ULL * MIB, "16 GiB device: %llu", (unsigned long long)vktb_budget_bytes(16 * 1024 * MIB));
    CHECK(vktb_budget_bytes(0) == 384ULL * MIB, "unknown MemTotal: %llu", (unsigned long long)vktb_budget_bytes(0));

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

    // Working set: age < 2 (current frame, previous frame, or stamped in the future) is skipped without allow_ws
    uint64_t lw[] = {100, 99, 98, 150}, bw[] = {MIB, MIB, MIB, MIB};   // cur 100: ages 0, 1, 2, future
    CHECK(vktb_pick_victim(lw, bw, 4, 100, 0) == 2, "only the age-2 entry may go");
    CHECK(vktb_pick_victim(lw, bw, 4, 100, 1) == 2, "allow_ws: the oldest (98) still goes first");
    uint64_t lws[] = {100, 99}, bws[] = {MIB, 9 * MIB};
    CHECK(vktb_pick_victim(lws, bws, 2, 100, 0) == -1, "all working set: no victim");
    CHECK(vktb_pick_victim(lws, bws, 2, 100, 1) == 1, "allow_ws fallback: the older of the working set (99)");
    uint64_t lnow[] = {100}, bnow[] = {MIB};
    CHECK(vktb_pick_victim(lnow, bnow, 1, 100, 0) == -1, "used this frame: protected");
    CHECK(vktb_pick_victim(lnow, bnow, 1, 101, 0) == -1, "used last frame (age 1): protected");
    CHECK(vktb_pick_victim(lnow, bnow, 1, 102, 0) == 0, "age 2: evictable");

    // last 0 is never the working set, even at frame 1
    uint64_t lz[] = {0}, bz[] = {MIB};
    CHECK(vktb_pick_victim(lz, bz, 1, 1, 0) == 0, "never copied at frame 1: evictable");

    // Ties on last go to the larger entry; a full tie keeps the lower index
    uint64_t lt[] = {10, 10, 10}, bt[] = {2 * MIB, 8 * MIB, 4 * MIB};
    CHECK(vktb_pick_victim(lt, bt, 3, 100, 0) == 1, "tie on age: the largest entry");
    uint64_t lt2[] = {10, 10}, bt2[] = {4 * MIB, 4 * MIB};
    CHECK(vktb_pick_victim(lt2, bt2, 2, 100, 0) == 0, "tie on age and size: the lower index");

    if (g_fail) { printf("t_android_tbuf_budget: %d FAILED\n", g_fail); return 1; }
    printf("PASS: tbuf budget (vka_tbuf_budget.h): 192/384 MiB by RAM class, working set (age < 2) protected, LRU with size tie-break\n");
    return 0;
}
