// Host unit tests for vka_cap_slim.h (Milestone 4: pool-diff run coalescing/sorting/TSV and CAP_ZLIB compression).
#include "../../gfx/vk_android/vka_cap_slim.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
    // 1. Coalescing adjacent 4 KiB blocks and sorting descending.
    vka_cap_diff_run runs[16];
    int n = 0;
    vka_cap_diff_push(runs, &n, 16, 0, 0x1000, 4096, VKA_CAP_DIFF_REP_ONLY);
    vka_cap_diff_push(runs, &n, 16, 0, 0x2000, 4096, VKA_CAP_DIFF_REP_ONLY);
    vka_cap_diff_push(runs, &n, 16, 0, 0x3000, 4096, VKA_CAP_DIFF_LIVE_ONLY);
    vka_cap_diff_push(runs, &n, 16, 1, 0x8000, 16384, VKA_CAP_DIFF_BOTH);
    assert(n == 3);
    assert(runs[0].addr_lo == 0x1000 && runs[0].addr_hi == 0x3000);
    strcpy(runs[2].owner, "ser=42 512x512 nvn=0x25");
    vka_cap_diff_sort_desc(runs, n);
    assert(runs[0].region == 1 && (runs[0].addr_hi - runs[0].addr_lo) == 16384);

    char tsv[1024];
    size_t tn = vka_cap_diff_format_tsv(runs, n, tsv, sizeof tsv);
    assert(tn > 0 && strstr(tsv, "region\taddr_lo\taddr_hi\tbytes\tkind\towner") != NULL);
    assert(strstr(tsv, "ser=42 512x512 nvn=0x25") != NULL);
    assert(strstr(tsv, "rep_only") != NULL && strstr(tsv, "live_only") != NULL);

    // 2. Compressible zero/pattern chunk compresses with zlib level 1 and roundtrips cleanly.
    size_t raw_len = 65536;
    uint8_t *raw = calloc(1, raw_len);
    assert(raw != NULL);
    for (size_t i = 0; i < raw_len; i += 256) raw[i] = (uint8_t)(i >> 8);
    size_t stored = 0;
    uint8_t *z = vka_cap_slim_compress(raw, raw_len, &stored);
    assert(z != NULL && stored < raw_len / 4);
    uint8_t *dec = calloc(1, raw_len);
    assert(dec != NULL && vka_cap_slim_decompress(z, stored, dec, raw_len) == 1);
    assert(memcmp(raw, dec, raw_len) == 0);
    free(z);
    free(dec);
    free(raw);

    // 3. Tiny chunks bypass compression.
    uint8_t tiny[64] = {0};
    assert(vka_cap_slim_compress(tiny, sizeof tiny, &stored) == NULL);

    printf("t_android_cap_slim: OK\n");
    return 0;
}
