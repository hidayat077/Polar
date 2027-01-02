// Byte-aware mid-pass split decision for DM_VK_CHUNK_PASS_MB (dm/gfx/vk_android/vka_chunk.h).
#include <stdio.h>
#include "../../gfx/vk_android/vka_chunk.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    const uint64_t b560 = 560ull * 630ull * 22ull;      // 7.40 MiB (5-MRT + D32)
    const uint64_t b640 = 640ull * 720ull * 22ull;      // 9.67 MiB (5-MRT + D32)
    const uint64_t b1080 = 1920ull * 1080ull * 22ull;   // 43.51 MiB (5-MRT + D32)
    const uint64_t b12m = 12ull << 20;

    // cap_mb == 0 (default) and negative: exact legacy guard
    CHECK(vka_chunk_pass_split_ok(1280, 720, 1, 250, 1280ull * 720ull * 8ull, 0) == 1, "nc=1 legacy allow");
    CHECK(vka_chunk_pass_split_ok(1280, 720, 2, 899, 1280ull * 720ull * 12ull, 0) == 0, "nc=2 in<900 legacy block");
    CHECK(vka_chunk_pass_split_ok(1280, 720, 2, 900, 1280ull * 720ull * 12ull, 0) == 1, "nc=2 in>=900 legacy allow");
    CHECK(vka_chunk_pass_split_ok(560, 630, 5, 250, b560, 0) == 0, "nc=5 cap=0 block");
    CHECK(vka_chunk_pass_split_ok(560, 630, 5, 250, b560, -1) == 0, "nc=5 cap<0 block");

    // cap_mb == 12: allows small 5-MRT+depth passes, blocks 1080p 5-MRT+depth
    CHECK(vka_chunk_pass_split_ok(560, 630, 5, 250, b560, 12) == 1, "560x630 5-MRT allowed at 12 MiB");
    CHECK(vka_chunk_pass_split_ok(640, 720, 5, 250, b640, 12) == 1, "640x720 5-MRT allowed at 12 MiB");
    CHECK(vka_chunk_pass_split_ok(1920, 1080, 5, 250, b1080, 12) == 0, "1080p 5-MRT blocked at 12 MiB");

    // Exact boundary and zero-bytes fallback
    CHECK(vka_chunk_pass_split_ok(1000, 1000, 5, 250, b12m, 12) == 1, "exact 12 MiB boundary allowed");
    CHECK(vka_chunk_pass_split_ok(1000, 1000, 5, 250, b12m + 1, 12) == 0, "12 MiB + 1 blocked for nc=5");
    CHECK(vka_chunk_pass_split_ok(1000, 1000, 2, 900, b12m + 1, 12) == 1, "nc=2 in>=900 still allowed above cap");
    CHECK(vka_chunk_pass_split_ok(560, 630, 5, 250, 0, 12) == 0, "unknown bytes falls back to legacy guard");

    // >= 16M pixels always blocked regardless of cap_mb or nc
    CHECK(vka_chunk_pass_split_ok(4096, 4096, 1, 1000, 16ull << 20, 1024) == 0, "4096x4096 blocked");
    CHECK(vka_chunk_pass_split_ok(6400, 6400, 1, 1000, 1, 1024) == 0, "6400x6400 blocked even with tiny bytes");

    // Adaptive first-part draw limit (DM_VK_CHUNK_FIRST)
    CHECK(vka_chunk_draw_limit(500, 150, 0) == 150, "part 0 uses smaller chunk_first");
    CHECK(vka_chunk_draw_limit(500, 150, 1) == 500, "part 1 restores full chunk_draws");
    CHECK(vka_chunk_draw_limit(500, 150, 4) == 500, "later parts use full chunk_draws");
    CHECK(vka_chunk_draw_limit(500, 0, 0) == 500, "chunk_first=0 uses chunk_draws");
    CHECK(vka_chunk_draw_limit(500, -1, 0) == 500, "chunk_first<0 uses chunk_draws");
    CHECK(vka_chunk_draw_limit(100, 150, 0) == 100, "chunk_first never inflates smaller chunk_draws");
    CHECK(vka_chunk_draw_limit(150, 150, 0) == 150, "equal chunk_first and chunk_draws");
    CHECK(vka_chunk_draw_limit(0, 150, 0) == 0, "chunk_draws=0 disables chunking");
    CHECK(vka_chunk_draw_limit(-1, 150, 0) == 0, "chunk_draws<0 disables chunking");

    if (!fails) printf("t_android_chunk: ok\n");
    return fails != 0;
}
