#include "../../gfx/vk_android/vka_rpopt.h"
#include <limits.h>
#include <stdio.h>

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    vka_rpopt_mask z = {0}, m = {0x315, 0x2a5, 0x282};
    CHECK(sizeof(vka_rpopt_mask) == 8, "mask has no tail padding: %zu\n", sizeof(vka_rpopt_mask));
    CHECK(!vka_rpopt_any(&z), "empty mask\n");
    CHECK(vka_rpopt_any(&m), "nonempty mask\n");
    CHECK(vka_rpopt_same(&z, &z) && !vka_rpopt_same(&z, &m), "mask equality\n");
    CHECK(vka_rpopt_popcount(m.load_dc) == 5, "load_dc slots\n");
    CHECK(vka_rpopt_popcount(m.store_none) == 5, "store_none slots\n");
    CHECK(vka_rpopt_popcount(m.store_dc) == 3, "store_dc slots\n");
    for (unsigned n = 0; n < VKA_RPOPT_VARIANTS; n++)
        CHECK(vka_rpopt_variant_ok(n, &m), "bounded variant %u accepted\n", n);
    for (unsigned n = VKA_RPOPT_VARIANTS; n < VKA_RPOPT_VARIANTS + 4; n++)
        CHECK(!vka_rpopt_variant_ok(n, &m), "saturated variant %u rejected\n", n);
    CHECK(vka_rpopt_variant_ok(UINT_MAX, &z), "empty variant always available\n");
    for (unsigned type = 0; type < 3; type++) {
        vka_rpopt_mask t = {0};
        (&t.load_dc)[type] = 1u << 9;
        CHECK(vka_rpopt_any(&t) && !vka_rpopt_variant_ok(VKA_RPOPT_VARIANTS, &t), "type %u saturation\n", type);
        CHECK(vka_rpopt_popcount((&t.load_dc)[type]) == 1, "stencil bit in type %u\n", type);
    }
    if (fails) { printf("t_android_rpopt: %d FAILED\n", fails); return 1; }
    printf("t_android_rpopt: ok\n");
    return 0;
}
