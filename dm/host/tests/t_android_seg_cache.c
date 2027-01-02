// Unit tests for Batch C-4C recording-thread UBO/SSBO segment cache (dm/gfx/vk_android/vka_seg_cache.h).
#include <stdio.h>
#include "../../gfx/vk_android/vka_seg_cache.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    vka_segc c;
    vka_segc_reset(&c);

    uint64_t buf = 0, off = 0, run = 0;
    int vm = -1;

    // Empty cache misses
    CHECK(!vka_segc_lookup(&c, 0x10000, 256, 1, &buf, &off, &run, &vm), "empty cache must miss");
    CHECK(!vka_segc_lookup(&c, 0, 256, 1, &buf, &off, &run, &vm), "zero addr must miss");

    // Invalid inserts ignored
    vka_segc_insert(&c, 0x20000, 0x10000, 1, 0xAAA, 0, 0);   // hi <= lo
    vka_segc_insert(&c, 0x10000, 0x20000, 1, 0, 0, 0);       // null buffer
    CHECK(!vka_segc_lookup(&c, 0x10000, 256, 1, &buf, &off, &run, &vm), "invalid inserts must be ignored");

    // Insert physical segment [0x10000, 0x20000) with base_off 0x400
    vka_segc_insert(&c, 0x10000, 0x20000, 5, 0xB001, 0x400, 0);
    CHECK(vka_segc_lookup(&c, 0x10200, 512, 5, &buf, &off, &run, &vm) == 1, "in-range lookup must hit");
    CHECK(buf == 0xB001 && off == 0x600 && run == 512 && vm == 0,
          "hit values: buf=%#llx off=%#llx run=%#llx vm=%d",
          (unsigned long long)buf, (unsigned long long)off, (unsigned long long)run, vm);

    // Exact boundary fit: addr = 0x1fe00, req = 0x200 == hi - addr -> hit
    CHECK(vka_segc_lookup(&c, 0x1fe00, 0x200, 5, &buf, &off, &run, &vm) == 1, "exact end fit must hit");
    CHECK(off == 0x10200 && run == 0x200, "exact end off/run mismatch");

    // Cross-boundary req > (hi - addr) -> MUST miss so caller falls back to slow path / truncation diagnostics
    CHECK(vka_segc_lookup(&c, 0x1fe00, 0x201, 5, &buf, &off, &run, &vm) == 0, "req > avail must miss");
    // Address at hi (exclusive) -> miss
    CHECK(vka_segc_lookup(&c, 0x20000, 1, 5, &buf, &off, &run, &vm) == 0, "addr == hi must miss");
    // Wrong memory generation -> miss
    CHECK(vka_segc_lookup(&c, 0x10200, 512, 6, &buf, &off, &run, &vm) == 0, "stale mg must miss");

    // req == 0 returns remaining segment bytes (hi - addr)
    CHECK(vka_segc_lookup(&c, 0x1f000, 0, 5, &buf, &off, &run, &vm) == 1, "req=0 in-range must hit");
    CHECK(run == 0x1000 && off == 0xf400, "req=0 run/off mismatch");

    // Virtual-pool mapping preserves is_vmap == 1
    vka_segc_insert(&c, 0x500000, 0x600000, 5, 0xB002, 0x8000, 1);
    CHECK(vka_segc_lookup(&c, 0x501000, 4096, 5, &buf, &off, &run, &vm) == 1, "vmap segment must hit");
    CHECK(buf == 0xB002 && off == 0x9000 && run == 4096 && vm == 1, "vmap hit values mismatch");

    // Fill all 4 slots + verify LRU eviction keeps recently used slots
    vka_segc_insert(&c, 0x700000, 0x800000, 5, 0xB003, 0, 0);
    vka_segc_insert(&c, 0x900000, 0xA00000, 5, 0xB004, 0, 0);
    // Touch slot 0 (0x10000) so slot 1 (0x500000) becomes LRU
    CHECK(vka_segc_lookup(&c, 0x10000, 64, 5, &buf, &off, &run, &vm) == 1, "touch slot 0");
    // Insert 5th segment -> evicts LRU (0x500000)
    vka_segc_insert(&c, 0xB00000, 0xC00000, 5, 0xB005, 0, 0);
    CHECK(vka_segc_lookup(&c, 0x501000, 64, 5, &buf, &off, &run, &vm) == 0, "LRU slot 0x500000 must be evicted");
    CHECK(vka_segc_lookup(&c, 0x10000, 64, 5, &buf, &off, &run, &vm) == 1, "recently touched slot 0x10000 must remain");
    CHECK(vka_segc_lookup(&c, 0xB00100, 64, 5, &buf, &off, &run, &vm) == 1 && buf == 0xB005, "new slot 0xB00000 must hit");

    // Duplicate segment insert refreshes in place without consuming another slot
    vka_segc_insert(&c, 0xB00000, 0xC00000, 5, 0xB005, 0x100, 0);
    CHECK(vka_segc_lookup(&c, 0xB00000, 64, 5, &buf, &off, &run, &vm) == 1 && off == 0x100, "refresh in place must update base_off");
    CHECK(vka_segc_lookup(&c, 0x700000, 64, 5, &buf, &off, &run, &vm) == 1, "other slots untouched on in-place refresh");

    // Reset clears all entries
    vka_segc_reset(&c);
    CHECK(!vka_segc_lookup(&c, 0x10000, 64, 5, &buf, &off, &run, &vm), "reset must clear cache");

    printf("t_android_seg_cache: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
