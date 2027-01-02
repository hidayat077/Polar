// CPU topology and auto-affinity mask computation (dm/gfx/vk_android/vka_aff.h):
// big.LITTLE / 1+3+4 SoCs (Snapdragon 870, etc.), homogeneous CPUs, and unknown/zero frequencies.
#include <stdio.h>
#include "../../gfx/vk_android/vka_aff.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    // 1+3+4 SoC (Snapdragon 870: 4x1804 + 3x2419 + 1x3187 MHz)
    long sd870[8] = {1804800, 1804800, 1804800, 1804800, 2419200, 2419200, 2419200, 3187200};
    vka_aff_masks m = vka_aff_compute(sd870, 8);
    CHECK(m.replay == m.prime && m.replay == 0x80u, "SD870 replay mask: want 0x80 (exclusive prime), got %#x", m.replay);
    CHECK(m.enc == 0x70u, "SD870 enc mask: want 0x70, got %#x", m.enc);
    CHECK(m.mid == 0x70u, "SD870 mid mask: want 0x70, got %#x", m.mid);
    CHECK(m.prime == 0x80u, "SD870 prime mask: want 0x80, got %#x", m.prime);
    CHECK(m.little == 0x0fu, "SD870 little mask: want 0x0f, got %#x", m.little);
    CHECK(m.fast == 0xf0u, "SD870 fast mask: want 0xf0, got %#x", m.fast);
    vka_aff_guest_masks gm = vka_aff_guest_compute(&m);
    CHECK(gm.crit == 0xf0u && gm.guest == 0x7fu, "SD870 guest masks: want crit=0xf0 guest=0x7f, got %#x/%#x", gm.crit, gm.guest);

    // Wide 3-cluster SoC (1+4+3: >= 4 mid cores -> non-critical guest stays on mid, off little)
    long wide3[8] = {1800000, 1800000, 1800000, 2600000, 2600000, 2600000, 2600000, 3200000};
    m = vka_aff_compute(wide3, 8);
    gm = vka_aff_guest_compute(&m);
    CHECK(gm.crit == 0xf8u && gm.guest == 0x78u, "wide 1+4+3 guest masks: want crit=0xf8 guest=0x78, got %#x/%#x", gm.crit, gm.guest);

    // 4+4 big.LITTLE (only two tiers: 0 mid cores -> replay/enc both get fast_mask; wide fast keeps guest on fast)
    long bl44[8] = {1800000, 1800000, 1800000, 1800000, 2800000, 2800000, 2800000, 2800000};
    m = vka_aff_compute(bl44, 8);
    CHECK(m.replay == m.fast && m.replay == 0xf0u && m.enc == 0xf0u, "4+4 big.LITTLE: want replay=fast 0xf0, enc 0xf0, got %#x/%#x", m.replay, m.enc);
    CHECK(m.mid == 0 && m.prime == 0xf0u && m.little == 0x0fu && m.fast == 0xf0u,
          "4+4 tiers: mid=%#x prime=%#x little=%#x fast=%#x", m.mid, m.prime, m.little, m.fast);
    gm = vka_aff_guest_compute(&m);
    CHECK(gm.crit == 0xf0u && gm.guest == 0xf0u, "4+4 guest masks: want crit=0xf0 guest=0xf0, got %#x/%#x", gm.crit, gm.guest);

    // 2+6 big.LITTLE (narrow fast <= 3 cores -> critical on fast, non-critical spills to fast|little)
    long bl26[8] = {1800000, 1800000, 1800000, 1800000, 1800000, 1800000, 2600000, 2600000};
    m = vka_aff_compute(bl26, 8);
    gm = vka_aff_guest_compute(&m);
    CHECK(gm.crit == 0xc0u && gm.guest == 0xffu, "2+6 guest masks: want crit=0xc0 guest=0xff, got %#x/%#x", gm.crit, gm.guest);

    // 4+1+1 (3 clusters, only 1 mid core -> replay is the exclusive prime core, enc falls back to fast_mask)
    long t411[6] = {1500000, 1500000, 1500000, 1500000, 2400000, 3000000};
    m = vka_aff_compute(t411, 6);
    CHECK(m.replay == m.prime && m.replay == 0x20u && m.enc == 0x30u, "4+1+1: want replay=prime 0x20, enc 0x30, got %#x/%#x", m.replay, m.enc);
    CHECK(m.mid == 0x10u && m.prime == 0x20u && m.little == 0x0fu && m.fast == 0x30u,
          "4+1+1 tiers: mid=%#x prime=%#x little=%#x fast=%#x", m.mid, m.prime, m.little, m.fast);
    gm = vka_aff_guest_compute(&m);
    CHECK(gm.crit == 0x30u && gm.guest == 0x1fu, "4+1+1 guest masks: want crit=0x30 guest=0x1f, got %#x/%#x", gm.crit, gm.guest);

    // Homogeneous CPUs -> all zero (untouched)
    long homo[4] = {2000000, 2000000, 2000000, 2000000};
    m = vka_aff_compute(homo, 4);
    CHECK(m.replay == 0 && m.enc == 0 && m.mid == 0 && m.prime == 0 && m.little == 0 && m.fast == 0,
          "homogeneous: want 0, got %#x/%#x/%#x/%#x/%#x/%#x", m.replay, m.enc, m.mid, m.prime, m.little, m.fast);
    gm = vka_aff_guest_compute(&m);
    CHECK(gm.crit == 0 && gm.guest == 0, "homogeneous guest masks: want 0/0, got %#x/%#x", gm.crit, gm.guest);

    // Unknown / zero frequencies -> all zero
    long zeros[4] = {0, 0, 0, 0};
    m = vka_aff_compute(zeros, 4);
    CHECK(m.replay == 0 && m.enc == 0 && m.little == 0, "zeros: want 0, got %#x/%#x/%#x", m.replay, m.enc, m.little);
    m = vka_aff_compute(NULL, 4);
    CHECK(m.replay == 0 && m.enc == 0 && m.little == 0, "NULL: want 0, got %#x/%#x/%#x", m.replay, m.enc, m.little);

    // schedstat parser
    uint64_t wns = 0;
    CHECK(vka_aff_parse_schedstat_wait("123456 789012 42\n", &wns) && wns == 789012ull, "schedstat parse: got %llu", (unsigned long long)wns);
    CHECK(!vka_aff_parse_schedstat_wait("bad", &wns), "schedstat reject bad input");
    CHECK(!vka_aff_parse_schedstat_wait(NULL, &wns), "schedstat reject NULL");

    // Adaptive mid-first contention: XC2 Test E1 case (13.5 ms CPU + 4.0 ms runnable wait on 33.3 ms budget)
    // CPU alone is 40.5% (< 65%), wait > 2.5 ms must trigger expand to fast!
    vka_aff_mid_state ms = {0};
    double ac = 0, aw = 0; int hv = 0, act = 0;
    for (int i = 0; i < VKA_AFF_MID_MIN - 1; i++)
        CHECK(vka_aff_mid_step(&ms, 13.5, 4.0, 1, 33.3, &ac, &aw, &hv) == 0, "no expand before min window");
    act = vka_aff_mid_step(&ms, 13.5, 4.0, 1, 33.3, &ac, &aw, &hv);
    CHECK(act == 1 && ms.prime_on && hv, "contention wait 4.0 ms should expand: act=%d prime=%d hv=%d", act, ms.prime_on, hv);

    // High wait alone keeps it expanded even if CPU is low (must not shrink while wait >= 1.0 ms)
    for (int i = 0; i < VKA_AFF_MID_SHRINK_FRAMES + 20; i++)
        CHECK(vka_aff_mid_step(&ms, 10.0, 1.5, 1, 33.3, &ac, &aw, &hv) == 0, "must not shrink while wait >= 1.0 ms");
    CHECK(ms.prime_on, "still expanded while contended");

    // Low CPU and low wait (< 1.0 ms, sum < 45% of budget) for 60 consecutive frames shrinks back to mid
    int shrunk = 0;
    for (int i = 0; i < VKA_AFF_MID_SHRINK_FRAMES + VKA_AFF_MID_WIN; i++) {
        if (vka_aff_mid_step(&ms, 10.0, 0.2, 1, 33.3, &ac, &aw, &hv) == -1) { shrunk = 1; break; }
    }
    CHECK(shrunk && !ms.prime_on, "should shrink after sustained low CPU and low wait");

    // Combined cpu + wait > 65% of budget (e.g. 20.0 + 2.2 = 22.2 > 21.645 on 33.3 ms budget; wait < 2.5 ms alone)
    vka_aff_mid_state ms2 = {0};
    int exp2 = 0;
    for (int i = 0; i < VKA_AFF_MID_MIN; i++)
        if (vka_aff_mid_step(&ms2, 20.0, 2.2, 1, 33.3, &ac, &aw, &hv) == 1) exp2 = 1;
    CHECK(exp2 && ms2.prime_on, "cpu+wait > 65%% budget should expand");

    // Fallback when schedstat is unavailable (wait_valid = 0): expands on CPU > 65%, shrinks on CPU < 45%
    vka_aff_mid_state ms3 = {0};
    int exp3 = 0, shr3 = 0;
    for (int i = 0; i < VKA_AFF_MID_MIN; i++)
        if (vka_aff_mid_step(&ms3, 13.5, 9.9, 0, 33.3, &ac, &aw, &hv) == 1) exp3 = 1;
    CHECK(!exp3 && !ms3.prime_on, "unreadable wait must not trigger expand on low CPU");
    for (int i = 0; i < VKA_AFF_MID_WIN; i++)
        if (vka_aff_mid_step(&ms3, 25.0, 0.0, 0, 33.3, &ac, &aw, &hv) == 1) exp3 = 1;
    CHECK(exp3 && ms3.prime_on, "high CPU alone must expand when wait unreadable");
    for (int i = 0; i < VKA_AFF_MID_SHRINK_FRAMES + VKA_AFF_MID_WIN; i++)
        if (vka_aff_mid_step(&ms3, 10.0, 0.0, 0, 33.3, &ac, &aw, &hv) == -1) { shr3 = 1; break; }
    CHECK(shr3 && !ms3.prime_on, "low CPU alone must shrink when wait unreadable");

    // Encoder adaptive policy (TotK: 11.1 ms CPU + 8.3 ms runnable wait on 33.3 ms budget -> expand to fast;
    // light load 3.5 ms CPU + 0.1 ms wait -> return to mid)
    vka_aff_mid_state enc_ms = {0};
    int enc_exp = 0, enc_shr = 0;
    for (int i = 0; i < VKA_AFF_MID_MIN; i++)
        if (vka_aff_mid_step(&enc_ms, 11.1, 8.3, 1, 33.3, &ac, &aw, &hv) == 1) enc_exp = 1;
    CHECK(enc_exp && enc_ms.prime_on && hv, "TotK encoder 11.1 ms + 8.3 ms wait must expand to fast");
    for (int i = 0; i < VKA_AFF_MID_SHRINK_FRAMES + VKA_AFF_MID_WIN; i++)
        if (vka_aff_mid_step(&enc_ms, 3.5, 0.1, 1, 33.3, &ac, &aw, &hv) == -1) { enc_shr = 1; break; }
    CHECK(enc_shr && !enc_ms.prime_on, "light encoder load (< 4 ms) must return to mid");

    printf("t_android_aff: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
