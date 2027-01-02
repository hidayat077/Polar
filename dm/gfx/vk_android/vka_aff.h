// CPU topology and auto-affinity helpers for the Vulkan replay (vka_worker.c, vka_enc.c).
// Header-only, no Vulkan headers: dm/host/tests/t_android_aff.c tests vka_aff_compute.
#ifndef VKA_AFF_H
#define VKA_AFF_H
#include <stdint.h>
#include <stdio.h>
#include <unistd.h>

typedef struct {
    uint32_t replay;   // default replay mask: exclusive prime cluster on 3-cluster SoCs (else fast cores, never little)
    uint32_t enc;      // big/mid cores when >= 2 exist, else fast (keeps encoder off prime contention on 1+3+4 SoCs)
    uint32_t mid;      // middle cluster (f > lo && f < hi); 0 on 1- or 2-cluster SoCs
    uint32_t prime;    // highest-clock cluster (f == hi); 0 on homogeneous/unknown
    uint32_t little;   // lowest-clock cluster (f == lo); 0 on homogeneous/unknown
    uint32_t fast;     // mid | prime (all non-little cores)
} vka_aff_masks;

// Computes CPU affinity masks from per-CPU max frequencies in kHz (entries <= 0 are ignored/offline).
// Returns all zeros when frequencies are unknown or homogeneous.
static inline vka_aff_masks vka_aff_compute(const long *khz, int n) {
    vka_aff_masks r = {0};
    if (!khz || n <= 0) return r;
    if (n > 32) n = 32;
    long hi = 0, lo = 0;
    for (int c = 0; c < n; c++) {
        long f = khz[c];
        if (f <= 0) continue;
        if (f > hi) hi = f;
        if (!lo || f < lo) lo = f;
    }
    if (!hi || hi == lo) return r;
    uint32_t fast = 0, mid = 0, prime = 0, little = 0;
    int nmid = 0;
    for (int c = 0; c < n; c++) {
        long f = khz[c];
        if (f <= 0) continue;
        if (f == lo) {
            little |= 1u << c;
        } else {
            fast |= 1u << c;
            if (f == hi) { prime |= 1u << c; }
            else { mid |= 1u << c; nmid++; }
        }
    }
    r.mid = mid;
    r.prime = prime;
    r.little = little;
    r.fast = fast;
    r.replay = prime ? prime : fast;
    r.enc = nmid >= 2 ? mid : fast;
    return r;
}

typedef struct {
    uint32_t crit;    // critical guest threads (main/JobThr/Render/Scene)
    uint32_t guest;   // non-critical guest threads ("0x*")
} vka_aff_guest_masks;

static inline int vka_aff_popcount32(uint32_t x) {
    int n = 0;
    while (x) { x &= x - 1u; n++; }
    return n;
}

// Default guest-thread placement masks for Native.pinThreads (nxlaunch.c) from cluster topology:
// - 3-cluster (prime + mid, e.g. 1+3+4 SD870): critical threads get MID|PRIME (0xf0). When MID is narrow
//   (<= 3 cores, shared with vk-replay/vk-enc/critical threads) and LITTLE exists, non-critical guest threads
//   get MID|LITTLE (0x7f on 1+3+4) so background/audio/worker guest threads can spill off the 3 MID cores.
//   Wider 3-cluster SoCs (>= 4 MID cores) keep non-critical guest threads on MID.
// - 2-cluster (big.LITTLE, mid == 0): narrow fast cluster (<= 3 cores, e.g. 2+6) puts critical on fast and
//   non-critical on fast|little; wide fast cluster (>= 4 cores, e.g. 4+4) keeps both on fast.
// - Homogeneous / unknown (fast == 0): returns {0, 0} (leave scheduler alone).
static inline vka_aff_guest_masks vka_aff_guest_compute(const vka_aff_masks *m) {
    vka_aff_guest_masks g = {0, 0};
    if (!m || !m->fast) return g;
    if (m->prime && m->mid) {
        g.crit = m->mid | m->prime;
        g.guest = (vka_aff_popcount32(m->mid) <= 3 && m->little) ? (m->mid | m->little) : m->mid;
    } else if (vka_aff_popcount32(m->fast) <= 3 && m->little) {
        g.crit = m->fast;
        g.guest = m->fast | m->little;
    } else {
        g.crit = m->fast;
        g.guest = m->fast;
    }
    return g;
}

// Reads /sys/devices/system/cpu/cpu*/cpufreq/cpuinfo_max_freq and returns computed affinity masks.
static inline vka_aff_masks vka_aff_topology(void) {
    long khz[32] = {0};
    long n = sysconf(_SC_NPROCESSORS_CONF);
    if (n <= 0) return (vka_aff_masks){0};
    if (n > 32) n = 32;
    for (long c = 0; c < n; c++) {
        char p[96];
        snprintf(p, sizeof p, "/sys/devices/system/cpu/cpu%ld/cpufreq/cpuinfo_max_freq", c);
        FILE *f = fopen(p, "r");
        if (f) {
            if (fscanf(f, "%ld", &khz[c]) != 1) khz[c] = 0;
            fclose(f);
        }
    }
    return vka_aff_compute(khz, (int)n);
}

// Adaptive mid-first replay affinity policy (DM_VK_AFF_MID_FIRST=1, vka_worker.c).
// Expands from mid to mid|prime (fast) when rolling replay CPU > 65% of budget, OR when schedstat runnable wait
// shows sustained mid-cluster contention (> 2.5 ms/frame or cpu + runnable_wait > 65% of budget). Returns to mid
// after 60 consecutive frames with both low CPU (< 45% of budget) and low runnable wait (< 1.0 ms/frame and
// cpu + runnable_wait < 45% of budget). Unreadable schedstat wait is never approximated as wall - cpu.
enum { VKA_AFF_MID_WIN = 30, VKA_AFF_MID_MIN = 20, VKA_AFF_MID_SHRINK_FRAMES = 60 };
typedef struct {
    double cpu_win[VKA_AFF_MID_WIN];
    double wait_win[VKA_AFF_MID_WIN];
    uint8_t wait_ok[VKA_AFF_MID_WIN];
    int n, i;
    int prime_on;
    int below_cnt;
} vka_aff_mid_state;

// Parses the runnable-wait nanoseconds (2nd field) from a Linux schedstat line ("<run_ns> <wait_ns> <slices>").
static inline int vka_aff_parse_schedstat_wait(const char *t, uint64_t *wait_ns) {
    unsigned long long r = 0, w = 0;
    if (!t || !wait_ns || sscanf(t, "%llu %llu", &r, &w) != 2) return 0;
    *wait_ns = (uint64_t)w;
    return 1;
}

// Updates the rolling window and returns: 1 = expand to fast, -1 = shrink back to mid, 0 = no change.
// When non-zero, *out_avg_cpu and *out_avg_wait report the rolling averages used for the decision (*out_wait_valid = 1 if wait samples exist).
static inline int vka_aff_mid_step(vka_aff_mid_state *s, double cpu_ms, double wait_ms, int wait_valid,
                                   double budget_ms, double *out_avg_cpu, double *out_avg_wait, int *out_wait_valid) {
    int slot = s->i;
    s->i = (s->i + 1) % VKA_AFF_MID_WIN;
    s->cpu_win[slot] = cpu_ms;
    s->wait_win[slot] = wait_valid ? wait_ms : 0.0;
    s->wait_ok[slot] = wait_valid ? 1 : 0;
    if (s->n < VKA_AFF_MID_WIN) s->n++;
    if (s->n < VKA_AFF_MID_MIN) return 0;
    double csum = 0.0, wsum = 0.0;
    int wn = 0;
    for (int k = 0; k < s->n; k++) {
        csum += s->cpu_win[k];
        if (s->wait_ok[k]) { wsum += s->wait_win[k]; wn++; }
    }
    double avg_cpu = csum / (double)s->n;
    int has_w = wn >= VKA_AFF_MID_MIN;
    double avg_wait = has_w ? wsum / (double)wn : 0.0;
    if (out_avg_cpu) *out_avg_cpu = avg_cpu;
    if (out_avg_wait) *out_avg_wait = avg_wait;
    if (out_wait_valid) *out_wait_valid = has_w;
    int expand = avg_cpu > budget_ms * 0.65 ||
                 (has_w && (avg_wait > 2.5 || avg_cpu + avg_wait > budget_ms * 0.65));
    int low = avg_cpu < budget_ms * 0.45 &&
              (!has_w || (avg_wait < 1.0 && avg_cpu + avg_wait < budget_ms * 0.45));
    if (!s->prime_on && expand) {
        s->prime_on = 1;
        s->below_cnt = 0;
        return 1;
    }
    if (s->prime_on) {
        if (low) {
            if (++s->below_cnt >= VKA_AFF_MID_SHRINK_FRAMES) {
                s->prime_on = 0;
                s->below_cnt = 0;
                return -1;
            }
        } else {
            s->below_cnt = 0;
        }
    }
    return 0;
}

#if defined(__ANDROID__)
#include <sched.h>
#include <sys/syscall.h>
static inline void vka_aff_pin_self(uint32_t mask) {
    if (!mask) return;
    cpu_set_t cs; CPU_ZERO(&cs);
    for (int c = 0; c < 32; c++) if (mask >> c & 1u) CPU_SET(c, &cs);
    sched_setaffinity(0, sizeof cs, &cs);
}
static inline int vka_aff_self_wait_ns(uint64_t *wait_ns) {
    int tid = (int)syscall(SYS_gettid);
    char p[64], b[256];
    snprintf(p, sizeof p, "/proc/self/task/%d/schedstat", tid);
    FILE *f = fopen(p, "re");
    if (!f) return 0;
    size_t k = fread(b, 1, sizeof b - 1, f);
    b[k] = 0;
    fclose(f);
    return vka_aff_parse_schedstat_wait(b, wait_ns);
}
#endif
#endif
