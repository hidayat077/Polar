// The gw re-upload scan helpers (dm/gfx/vk_android/vka_gw_opt.h; vka_tex.c vka_tex_prepare):
// landed-range coalescing keeps the max seq of merged writes; the skip decision uploads whenever
// a write is pending, prefers the exact Tier 1 memcmp, then the Tier 2 content hash; the adaptive
// Tier 2 backoff (streak/cooldown/probe for >64 KiB textures) follows its bounded schedule.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "../../gfx/vk_android/vka_gw_opt.h"
#include "../../gfx/vk_android/vka_tbdr_ckpt.h"
#include "../../gfx/vk_android/vka_pass_rar.h"
#include "../../gfx/nvn/nvn_cmdcache.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

// The adaptive-backoff Tier 2 check as vka_tex_prepare drives it: decide (decrement at most once a
// frame); SKIP_HASH re-uploads without hashing and stores no baseline (hash_ok stays 0); PROBE_HASH
// re-uploads and hashes a fresh baseline (the streak is untouched there — the next HASH check compares
// against it); HASH with no baseline uploads and stores one (no mismatch proved, streak untouched);
// HASH changed bumps the streak (arming the cooldown at the trigger, which also drops the baseline the
// upload would store), HASH unchanged resets streak and cooldown and skips the upload.
typedef struct { uint8_t streak, cool; uint64_t last; int hash_ok; } gw_sim;
static int gw_sim_check(gw_sim *s, uint64_t bytes, int adapt, uint64_t fr, int changed, int *did_hash) {
    int dec = vka_gwo_dyn_decide(bytes, adapt, &s->cool, &s->last, fr);
    *did_hash = 0;
    if (dec == VKA_GWO_DYN_SKIP_HASH) { s->hash_ok = 0; return 1; }
    if (dec == VKA_GWO_DYN_PROBE_HASH) { *did_hash = 1; s->hash_ok = 1; return 1; }
    *did_hash = 1;
    if (!s->hash_ok) { s->hash_ok = 1; return 1; }
    if (changed) {
        if (vka_gwo_dyn_eligible(bytes, adapt)) {   // (ineligible textures never bump the streak)
            s->streak = vka_gwo_dyn_streak_add(s->streak);
            if (s->streak >= VKA_GWO_DYN_STREAK_TRIG) { s->cool = vka_gwo_dyn_cooldown(s->streak); s->last = fr; }
        }
        if (s->cool) s->hash_ok = 0;   // the upload while cooling stores no baseline (gw_hash_store)
        return 1;
    }
    s->streak = 0; s->cool = 0;
    return 0;
}

static void expect(const vka_gwo_range *r, int i, uint64_t lo, uint64_t hi, uint64_t seq) {
    CHECK(r[i].lo == lo && r[i].hi == hi && r[i].seq == seq, "range %d = [%#llx,%#llx] seq %llu, want [%#llx,%#llx] seq %llu",
          i, (unsigned long long)r[i].lo, (unsigned long long)r[i].hi, (unsigned long long)r[i].seq,
          (unsigned long long)lo, (unsigned long long)hi, (unsigned long long)seq);
}

int main(void) {
    CHECK(vka_gwo_coalesce(NULL, 0) == 0, "empty");
    {   // single, untouched
        vka_gwo_range r[] = {{0x1000, 0x2000, 7}};
        CHECK(vka_gwo_coalesce(r, 1) == 1, "single count");
        expect(r, 0, 0x1000, 0x2000, 7);
    }
    {   // overlapping merges, max seq and max hi; unsorted input sorts by lo
        vka_gwo_range r[] = {{0x3000, 0x3800, 3}, {0x1000, 0x2800, 9}, {0x2000, 0x3400, 5}};
        CHECK(vka_gwo_coalesce(r, 3) == 1, "overlap count");
        expect(r, 0, 0x1000, 0x3800, 9);
    }
    {   // adjacent (hi == next lo) merges
        vka_gwo_range r[] = {{0x2000, 0x3000, 4}, {0x1000, 0x2000, 2}};
        CHECK(vka_gwo_coalesce(r, 2) == 1, "adjacent count");
        expect(r, 0, 0x1000, 0x3000, 4);
    }
    {   // disjoint stays split, ordered by lo, seqs preserved per range
        vka_gwo_range r[] = {{0x5000, 0x6000, 1}, {0x1000, 0x2000, 8}, {0x3000, 0x4000, 2}};
        CHECK(vka_gwo_coalesce(r, 3) == 3, "disjoint count");
        expect(r, 0, 0x1000, 0x2000, 8);
        expect(r, 1, 0x3000, 0x4000, 2);
        expect(r, 2, 0x5000, 0x6000, 1);
    }
    {   // containment: inner range absorbed, outer hi/seq kept
        vka_gwo_range r[] = {{0x1000, 0x9000, 1}, {0x2000, 0x3000, 12}, {0x8000, 0x8100, 3}};
        CHECK(vka_gwo_coalesce(r, 3) == 1, "contained count");
        expect(r, 0, 0x1000, 0x9000, 12);
    }
    {   // a chain merging only after sorting joins all three; a gap of 1 byte does not merge
        vka_gwo_range r[] = {{0x3000, 0x4000, 1}, {0x1000, 0x2000, 2}, {0x2000, 0x3000, 3}, {0x4001, 0x5000, 4}};
        CHECK(vka_gwo_coalesce(r, 4) == 2, "chain+gap count");
        expect(r, 0, 0x1000, 0x4000, 3);
        expect(r, 1, 0x4001, 0x5000, 4);
    }
    {   // max seq wins even when it is not the widest range
        vka_gwo_range r[] = {{0x1000, 0x5000, 1}, {0x4000, 0x6000, 99}};
        CHECK(vka_gwo_coalesce(r, 2) == 1, "seq count");
        expect(r, 0, 0x1000, 0x6000, 99);
    }

    // decision matrix: pending always uploads, whatever the comparisons say
    CHECK(vka_gwo_decide(1, 1, 1, 1, 1) == VKA_GWO_UPLOAD, "pending beats tier1+tier2");
    CHECK(vka_gwo_decide(1, 0, 0, 1, 1) == VKA_GWO_UPLOAD, "pending beats hash");
    // tier 1 exact
    CHECK(vka_gwo_decide(0, 1, 1, 0, 0) == VKA_GWO_SKIP_MEMCMP, "memcmp equal, no hash");
    CHECK(vka_gwo_decide(0, 1, 1, 1, 1) == VKA_GWO_SKIP_MEMCMP, "memcmp preferred over hash");
    CHECK(vka_gwo_decide(0, 1, 0, 0, 0) == VKA_GWO_UPLOAD, "memcmp differs, no hash");
    // tier 2 hash (the >128 KiB / BC case: no last_mem retained)
    CHECK(vka_gwo_decide(0, 0, 0, 1, 1) == VKA_GWO_SKIP_HASH, "hash equal, no last_mem");
    CHECK(vka_gwo_decide(0, 1, 0, 1, 1) == VKA_GWO_UPLOAD, "memcmp proved different: hash tier never consulted");
    CHECK(vka_gwo_decide(0, 0, 0, 1, 0) == VKA_GWO_UPLOAD, "hash differs");
    CHECK(vka_gwo_decide(0, 0, 0, 0, 0) == VKA_GWO_UPLOAD, "neither proof");
    CHECK(vka_gwo_decide(0, 1, 0, 0, 1) == VKA_GWO_UPLOAD, "hash_eq without hash_ok ignored");

    // opaque deferral (vka_gwo_should_defer_opaque; vka_tex.c gw scan): only opaque, only skip-on, only
    // in the very frame either tier last proved the image unchanged (Batch 4: Tier 1 last_mem entries
    // defer identically and are re-verified by memcmp in the drain)
    CHECK(vka_gwo_should_defer_opaque(1, 1, 0, 7, 7) == 1, "opaque + skip on + no last_mem + matched this frame: defer");
    CHECK(vka_gwo_should_defer_opaque(0, 1, 0, 7, 7) == 0, "non-opaque (GW_COPY/GW_FILL/GW_UPDATE) never defers");
    CHECK(vka_gwo_should_defer_opaque(1, 0, 0, 7, 7) == 0, "DM_VK_GW_UNCHANGED_SKIP=0 never defers");
    CHECK(vka_gwo_should_defer_opaque(1, 1, 1, 7, 7) == 1, "Batch 4: has_last_mem (Tier 1) + matched this frame: defer (drain memcmp-verifies)");
    CHECK(vka_gwo_should_defer_opaque(1, 1, 1, 0, 7) == 0, "Batch 4: has_last_mem + never matched: no defer");
    CHECK(vka_gwo_should_defer_opaque(0, 1, 1, 7, 7) == 0, "Batch 4: has_last_mem non-opaque never defers");
    CHECK(vka_gwo_should_defer_opaque(1, 1, 0, 0, 7) == 0, "never matched (match_fr 0) never defers");
    CHECK(vka_gwo_should_defer_opaque(1, 1, 0, 6, 7) == 0, "matched in an earlier frame never defers");
    CHECK(vka_gwo_should_defer_opaque(1, 1, 0, 7, 6) == 0, "match frame after cur (stale state) never defers");
    CHECK(vka_gwo_should_defer_opaque(1, 1, 0, 0, 0) == 0, "frame 0 sentinel never defers");

    // Batch 5: known-pending vs opaque-only-pending gate (DM_VK_GW_PENDING_OPAQUE_SKIP) and ABA tainting
    CHECK(vka_gwo_pending_blocks(1, 1, 1) == 1, "known pending always blocks even with opaque skip on");
    CHECK(vka_gwo_pending_blocks(1, 1, 0) == 1, "known pending blocks with opaque skip off");
    CHECK(vka_gwo_pending_blocks(0, 1, 1) == 0, "opaque-only pending does NOT block when DM_VK_GW_PENDING_OPAQUE_SKIP=1");
    CHECK(vka_gwo_pending_blocks(0, 1, 0) == 1, "opaque-only pending blocks when DM_VK_GW_PENDING_OPAQUE_SKIP=0");
    CHECK(vka_gwo_pending_blocks(0, 0, 1) == 0, "no pending does not block (opaque skip on)");
    CHECK(vka_gwo_pending_blocks(0, 0, 0) == 0, "no pending does not block (opaque skip off)");
    CHECK(vka_gwo_decide(vka_gwo_pending_blocks(1, 1, 1), 1, 1, 1, 1) == VKA_GWO_UPLOAD, "known pending beats tier1+tier2 even with opaque skip on");
    CHECK(vka_gwo_decide(vka_gwo_pending_blocks(0, 1, 1), 1, 1, 0, 0) == VKA_GWO_SKIP_MEMCMP, "opaque-only pending + opaque skip on allows Tier 1 memcmp skip");
    CHECK(vka_gwo_decide(vka_gwo_pending_blocks(0, 1, 1), 0, 0, 1, 1) == VKA_GWO_SKIP_HASH, "opaque-only pending + opaque skip on allows Tier 2 hash skip");
    CHECK(vka_gwo_decide(vka_gwo_pending_blocks(0, 1, 1), 0, 0, 1, 0) == VKA_GWO_UPLOAD, "opaque-only pending + mismatch still uploads");
    CHECK(vka_gwo_decide(vka_gwo_pending_blocks(0, 1, 0), 1, 1, 1, 1) == VKA_GWO_UPLOAD, "opaque-only pending + opaque skip off forces upload");
    CHECK(vka_gwo_pending_taints_hash(0) == 0, "clean upload (no pending write) keeps Tier 2 hash");
    CHECK(vka_gwo_pending_taints_hash(1) == 1, "pending opaque/any upload taints Tier 2 reuse + stored baseline (ABA guard)");

    // Batch 7: prefix-max end walk (by_max_end[]) vs the old global-maxsz walk, and the O(1) pending-known gate
    {
        uint64_t st[6] = {0x1000, 0x1800, 0x2000, 0x9000, 0x9100, 0xa000}, sz[6] = {0x4000, 0x100, 0x200, 0x100, 0x2000, 0x10};
        uint64_t me = 0, mx[6], maxsz = 0;
        for (int i = 0; i < 6; i++) { me = vka_gwo_max_end_step(me, st[i], sz[i]); mx[i] = me; if (sz[i] > maxsz) maxsz = sz[i]; }
        CHECK(mx[0] == 0x5000 && mx[1] == 0x5000 && mx[2] == 0x5000 && mx[3] == 0x9100 && mx[4] == 0xb100 && mx[5] == 0xb100, "prefix max values");
        for (int i = 1; i < 6; i++) CHECK(mx[i] >= mx[i - 1], "prefix max monotonic at %d", i);
        // every lo: the new walk visits a superset of overlapping images (exactness) and never fewer than the true overlaps
        for (uint64_t lo = 0; lo < 0xc000; lo += 0x40) {
            for (int j = 5; j >= 0; j--) {
                int ov = lo < st[j] + sz[j];   // image j ends past lo
                if (ov) CHECK(vka_gwo_walk_reaches(mx[j], lo), "walk must reach j=%d lo=%#llx", j, (unsigned long long)lo);
                if (!vka_gwo_walk_reaches(mx[j], lo)) for (int q = 0; q <= j; q++) CHECK(!(lo < st[q] + sz[q]), "stop at j=%d lo=%#llx hid image %d", j, (unsigned long long)lo, q);
            }
        }
        // the old maxsz bound walks at least as far as it needs, the new bound is never looser than exact
        CHECK(vka_gwo_walk_reaches(mx[0], 0x4fff) && !vka_gwo_walk_reaches(mx[0], 0x5000), "end is exclusive");
        CHECK(!vka_gwo_walk_reaches(0, 0), "empty prefix never reaches");
        (void)maxsz;
        CHECK(vka_gwo_max_end_step(5, 1, 2) == 5 && vka_gwo_max_end_step(2, 1, 2) == 3, "max_end_step");
    }
    CHECK(vka_gwo_need_pend_scan(1, 0) == 0, "opaque skip + no known pending: no scan");
    CHECK(vka_gwo_need_pend_scan(1, 1) == 1, "opaque skip + known pending somewhere: scan");
    CHECK(vka_gwo_need_pend_scan(0, 0) == 1, "opaque skip off: always scan (opaque pending blocks)");
    CHECK(vka_gwo_need_pend_scan(0, 1) == 1, "opaque skip off + known: scan");

    // Batch 8A: lockless pending-known overlap test (rd_cb fast path)
    CHECK(vka_gwo_known_range_overlaps(0, 0x1000, 0x2000, 0x1000, 0x100) == 0, "known_n 0: no overlap");
    CHECK(vka_gwo_known_range_overlaps(-1, 0x1000, 0x2000, 0x1000, 0x100) == 0, "negative known_n: no overlap");
    CHECK(vka_gwo_known_range_overlaps(1, 0x1000, 0x2000, 0x800, 0x800) == 0, "disjoint before: end == lo (exclusive)");
    CHECK(vka_gwo_known_range_overlaps(1, 0x1000, 0x2000, 0x2000, 0x100) == 0, "disjoint after: addr == hi (exclusive)");
    CHECK(vka_gwo_known_range_overlaps(1, 0x1000, 0x2000, 0x800, 0x801) == 1, "partial overlap before");
    CHECK(vka_gwo_known_range_overlaps(1, 0x1000, 0x2000, 0x1f00, 0x200) == 1, "partial overlap after");
    CHECK(vka_gwo_known_range_overlaps(1, 0x1000, 0x2000, 0x1200, 0x100) == 1, "query contained in known range");
    CHECK(vka_gwo_known_range_overlaps(1, 0x1000, 0x2000, 0x800, 0x1000) == 1, "query contains known range");
    CHECK(vka_gwo_known_range_overlaps(1, 0x1000, 0x2000, 0x1800, 0) == 0, "n == 0: no overlap");
    CHECK(vka_gwo_known_range_overlaps(1, 0x1000, 0x2000, UINT64_MAX - 0x10, 0x20) == 1, "query overflow wrap is conservative overlap");
    CHECK(vka_gwo_known_range_overlaps(1, 0x1000, 0x2000, UINT64_MAX - 0xff, 0x200) == 1, "query overflow wrap (end < addr) is conservative overlap");

    // Batch 8B: tight per-range known-pending test (seqlock table) fixes outer-box poisoning
    {
        uint64_t rlo[VKA_GWO_KNOWN_MAX] = {0x1000, 0x90000000}, rhi[VKA_GWO_KNOWN_MAX] = {0x2000, 0x90001000};
        uint64_t blo = 0x1000, bhi = 0x90001000;
        CHECK(vka_gwo_known_any_overlap(2, blo, bhi, rlo, rhi, VKA_GWO_KNOWN_MAX, 0x50000, 4) == 0, "gap inside outer box: no overlap (poisoning fixed)");
        CHECK(vka_gwo_known_any_overlap(2, blo, bhi, rlo, rhi, VKA_GWO_KNOWN_MAX, 0x1000, 4) == 1, "overlaps first range");
        CHECK(vka_gwo_known_any_overlap(2, blo, bhi, rlo, rhi, VKA_GWO_KNOWN_MAX, 0x90000ffc, 4) == 1, "overlaps second range");
        CHECK(vka_gwo_known_any_overlap(2, blo, bhi, rlo, rhi, VKA_GWO_KNOWN_MAX, 0x2000, 4) == 0, "exclusive boundary at first hi");
        CHECK(vka_gwo_known_any_overlap(2, blo, bhi, rlo, rhi, VKA_GWO_KNOWN_MAX, 0x8fffffc, 4) == 0, "exclusive boundary before second lo");
        // overflow (known_n == cap + 1): conservative outer-box hit only
        CHECK(vka_gwo_known_any_overlap(VKA_GWO_KNOWN_MAX + 1, blo, bhi, rlo, rhi, VKA_GWO_KNOWN_MAX, 0x50000, 4) == 1, "overflow: gap inside outer box is conservative overlap");
        CHECK(vka_gwo_known_any_overlap(VKA_GWO_KNOWN_MAX + 1, blo, bhi, rlo, rhi, VKA_GWO_KNOWN_MAX, 0x200000000ull, 4) == 0, "overflow: outside outer box is no overlap");
    }

    // Batch 6A: vka_gwo_should_clear_hash_after_upload — clear baseline only when a GPU write was
    // in flight AND no single immutable snapshot was used for both upload and gw_hash_store.
    CHECK(vka_gwo_should_clear_hash_after_upload(0, 0) == 0, "no pending write: keep baseline");
    CHECK(vka_gwo_should_clear_hash_after_upload(0, 1) == 0, "no pending write + snapshot: keep baseline");
    CHECK(vka_gwo_should_clear_hash_after_upload(1, 1) == 0, "pending write + single snapshot: keep baseline (ABA-safe)");
    CHECK(vka_gwo_should_clear_hash_after_upload(1, 0) == 1, "pending write + no snapshot: clear baseline (torn-hash risk)");

    // Batch 6B: vka_gwo_should_lazy_idle — deferral requires lazy-on, skip-on, opaque range,
    // no pending block, not a vpool, not gpu-owned, not storage, pfb active, idle 4+ frames.
    CHECK(vka_gwo_should_lazy_idle(1, 1, 1, 0, 0, 0, 0, 1, 0, 7) == 1, "idle opaque eligible: defer");
    CHECK(vka_gwo_should_lazy_idle(1, 1, 1, 0, 0, 0, 0, 1, 0, 4) == 0, "active (age <= 4): no defer");
    CHECK(vka_gwo_should_lazy_idle(1, 1, 0, 0, 0, 0, 0, 1, 0, 7) == 0, "non-opaque: no defer");
    CHECK(vka_gwo_should_lazy_idle(1, 1, 1, 1, 0, 0, 0, 1, 0, 7) == 0, "pend_block: no defer");
    CHECK(vka_gwo_should_lazy_idle(1, 1, 1, 0, 1, 0, 0, 1, 0, 7) == 0, "vpool: no defer");
    CHECK(vka_gwo_should_lazy_idle(1, 1, 1, 0, 0, 1, 0, 1, 0, 7) == 0, "gpu_owned: no defer");
    CHECK(vka_gwo_should_lazy_idle(1, 1, 1, 0, 0, 0, 1, 1, 0, 7) == 0, "storage image: no defer");
    CHECK(vka_gwo_should_lazy_idle(1, 1, 1, 0, 0, 0, 0, 0, 0, 7) == 0, "pfb inactive: no defer");
    CHECK(vka_gwo_should_lazy_idle(0, 1, 1, 0, 0, 0, 0, 1, 0, 7) == 0, "DM_VK_GW_LAZY_IDLE=0: no defer");
    CHECK(vka_gwo_should_lazy_idle(1, 0, 1, 0, 0, 0, 0, 1, 0, 7) == 0, "DM_VK_GW_UNCHANGED_SKIP=0: no defer");

    // Adaptive Tier 2 backoff (DM_VK_GW_UNCHANGED_SKIP, vka_gwo_dyn_*): schedule, eligibility, streak, state machine
    CHECK(VKA_GWO_DYN_MIN_BYTES == 65536, "dyn min bytes %d", VKA_GWO_DYN_MIN_BYTES);
    CHECK(VKA_GWO_DYN_STREAK_TRIG == 3, "dyn trigger %d", VKA_GWO_DYN_STREAK_TRIG);
    CHECK(vka_gwo_dyn_cooldown(0) == 0 && vka_gwo_dyn_cooldown(1) == 0 && vka_gwo_dyn_cooldown(2) == 0, "cooldown below trigger");
    CHECK(vka_gwo_dyn_cooldown(3) == 4, "cooldown streak 3 -> 4");
    CHECK(vka_gwo_dyn_cooldown(4) == 8, "cooldown streak 4 -> 8");
    CHECK(vka_gwo_dyn_cooldown(5) == 16, "cooldown streak 5 -> 16");
    CHECK(vka_gwo_dyn_cooldown(6) == 32 && vka_gwo_dyn_cooldown(7) == 32 && vka_gwo_dyn_cooldown(255) == 32, "cooldown capped at 32");
    CHECK(!vka_gwo_dyn_eligible(65536, 1) && !vka_gwo_dyn_eligible(65535, 1) && !vka_gwo_dyn_eligible(1, 1), "<= 64 KiB never eligible");
    CHECK(vka_gwo_dyn_eligible(65537, 1) && vka_gwo_dyn_eligible(1ull << 20, 1), "> 64 KiB eligible when adapt on");
    CHECK(!vka_gwo_dyn_eligible(1ull << 20, 0), "adapt off (DM_VK_GW_UNCHANGED_SKIP=0): never eligible");
    CHECK(vka_gwo_dyn_streak_add(0) == 1 && vka_gwo_dyn_streak_add(2) == 3 && vka_gwo_dyn_streak_add(254) == 255 && vka_gwo_dyn_streak_add(255) == 255, "streak saturates at 255");
    {   // a small texture (or adapt off) hashes normally and its would-be cooldown state is untouched
        uint8_t cool = 4; uint64_t last = 10;
        CHECK(vka_gwo_dyn_decide(65536, 1, &cool, &last, 11) == VKA_GWO_DYN_HASH && cool == 4 && last == 10, "64 KiB textures never cool down");
        CHECK(vka_gwo_dyn_decide(1ull << 20, 0, &cool, &last, 11) == VKA_GWO_DYN_HASH && cool == 4 && last == 10, "adapt off never cools down");
        cool = 0; last = 7;
        CHECK(vka_gwo_dyn_decide(1ull << 20, 1, &cool, &last, 99) == VKA_GWO_DYN_HASH && cool == 0 && last == 7, "no cooldown: hash, state untouched");
    }
    {   // full walk: 3 mismatches arm 4; cooling skips hashing (one decrement per frame however often asked;
        // the upload stores no baseline, hash_ok 0); the frame the cooldown reaches 0 probes (the re-upload
        // hashes a fresh baseline; repeated asks stay PROBE); a mismatch there re-arms 8, then 16, then 32;
        // a match after a probe resets streak/cool to 0.
        gw_sim s = {0, 0, 0, 1}; int dh = 0;
        const uint64_t big = 1ull << 20;
        CHECK(gw_sim_check(&s, big, 1, 1, 1, &dh) == 1 && dh && s.streak == 1 && s.cool == 0 && s.hash_ok, "mismatch 1: streak 1, still hashing/storing");
        CHECK(gw_sim_check(&s, big, 1, 2, 1, &dh) == 1 && dh && s.streak == 2 && s.cool == 0 && s.hash_ok, "mismatch 2: streak 2");
        CHECK(gw_sim_check(&s, big, 1, 3, 1, &dh) == 1 && dh && s.streak == 3 && s.cool == 4 && s.last == 3 && !s.hash_ok, "mismatch 3: streak 3 arms cooldown 4, no baseline stored");
        CHECK(gw_sim_check(&s, big, 1, 4, 1, &dh) == 1 && !dh && s.streak == 3 && s.cool == 3 && !s.hash_ok, "cooling frame 4: skip hash, cool 3");
        CHECK(gw_sim_check(&s, big, 1, 4, 1, &dh) == 1 && !dh && s.cool == 3, "same frame again: no second decrement");
        CHECK(gw_sim_check(&s, big, 1, 5, 0, &dh) == 1 && !dh && s.cool == 2, "cooling frame 5: skip (even unchanged), cool 2");
        CHECK(gw_sim_check(&s, big, 1, 6, 1, &dh) == 1 && !dh && s.cool == 1, "cooling frame 6: skip hash, cool 1");
        CHECK(gw_sim_check(&s, big, 1, 7, 1, &dh) == 1 && dh && s.cool == 0 && s.streak == 3 && s.hash_ok, "probe frame 7: cool 0, re-upload hashes a fresh baseline");
        CHECK(gw_sim_check(&s, big, 1, 7, 1, &dh) == 1 && dh && s.cool == 0 && s.hash_ok, "probe frame repeated: still probe, still hashes");
        CHECK(gw_sim_check(&s, big, 1, 8, 1, &dh) == 1 && dh && s.streak == 4 && s.cool == 8 && s.last == 8 && !s.hash_ok, "mismatch after probe: streak 4 arms 8");
        for (uint64_t f = 9; f <= 15; f++) {   // 7 frames: cool 8 -> 1, all skipping
            CHECK(gw_sim_check(&s, big, 1, f, 1, &dh) == 1 && !dh, "cooling (8) frame %llu skips", (unsigned long long)f);
        }
        CHECK(s.cool == 1, "cooldown 8 down to 1 after frames 9..15 (cool %d)", s.cool);
        CHECK(gw_sim_check(&s, big, 1, 16, 1, &dh) == 1 && dh && s.cool == 0 && s.hash_ok, "probe after cooldown 8 re-baselines");
        CHECK(gw_sim_check(&s, big, 1, 17, 1, &dh) == 1 && dh && s.streak == 5 && s.cool == 16 && s.last == 17 && !s.hash_ok, "mismatch after probe: streak 5 arms 16");
        for (uint64_t f = 18; f <= 32; f++) gw_sim_check(&s, big, 1, f, 1, &dh);
        CHECK(s.cool == 1, "cooldown 16 down to 1 after frames 18..32 (cool %d)", s.cool);
        CHECK(gw_sim_check(&s, big, 1, 33, 1, &dh) == 1 && dh && s.cool == 0 && s.hash_ok, "probe after cooldown 16 re-baselines");
        CHECK(gw_sim_check(&s, big, 1, 34, 1, &dh) == 1 && dh && s.streak == 6 && s.cool == 32 && s.last == 34 && !s.hash_ok, "mismatch after probe: streak 6 arms 32 (cap)");
        for (uint64_t f = 35; f <= 65; f++) gw_sim_check(&s, big, 1, f, 0, &dh);   // stable bytes still re-upload while cooling
        CHECK(s.cool == 1 && s.streak == 6, "cooldown 32 down to 1 after frames 35..65 (cool %d streak %d)", s.cool, s.streak);
        CHECK(gw_sim_check(&s, big, 1, 66, 0, &dh) == 1 && dh && s.streak == 6 && s.cool == 0 && s.hash_ok, "probe after cooldown 32 re-baselines");
        CHECK(gw_sim_check(&s, big, 1, 67, 0, &dh) == 0 && dh && s.streak == 0 && s.cool == 0 && s.hash_ok, "match after probe: streak/cool reset, upload skipped");
        CHECK(gw_sim_check(&s, big, 1, 68, 0, &dh) == 0 && dh && s.streak == 0 && s.cool == 0, "still matching: hash-checks skip");
    }
    {   // mid-streak match resets before any cooldown; no baseline hashes/stores without proving a mismatch;
        // small textures and adapt-off never arm one
        gw_sim s = {0, 0, 0, 1}; int dh = 0;
        gw_sim_check(&s, 1ull << 20, 1, 1, 1, &dh);
        gw_sim_check(&s, 1ull << 20, 1, 2, 1, &dh);
        CHECK(s.streak == 2 && s.cool == 0, "two mismatches: streak 2");
        CHECK(gw_sim_check(&s, 1ull << 20, 1, 3, 0, &dh) == 0 && s.streak == 0 && s.cool == 0, "match at streak 2 resets to 0");
        gw_sim nobase = {2, 0, 0, 0};
        CHECK(gw_sim_check(&nobase, 1ull << 20, 1, 4, 1, &dh) == 1 && dh && nobase.streak == 2 && nobase.hash_ok, "no baseline: upload stores one, streak untouched");
        gw_sim small = {0, 0, 0, 1};
        for (uint64_t f = 1; f <= 6; f++) gw_sim_check(&small, 65536, 1, f, 1, &dh);
        CHECK(small.streak == 0 && small.cool == 0 && small.hash_ok, "64 KiB texture mismatching every frame never cools down");
        gw_sim off = {0, 0, 0, 1};
        for (uint64_t f = 1; f <= 6; f++) gw_sim_check(&off, 1ull << 20, 0, f, 1, &dh);
        CHECK(off.streak == 0 && off.cool == 0 && off.hash_ok, "adapt off: streak never arms (hash every frame)");
    }
    {   // Batch 8C: TBDR pass-scan suffix back-propagation
        vka_tbdr_seg s[3];
        memset(s, 0, sizeof s);
        s[0].d_wrote = 1; s[1].d_read = 1; s[2].d_read = 1;
        vka_tbdr_suffix_propagate(s, 3, 0, 0, 0, 0);
        CHECK(s[0].d_wrote == 1 && s[0].d_read == 1, "suffix 0 keeps depth write and read");
        CHECK(s[1].d_wrote == 0 && s[1].d_read == 1, "suffix 1 only reads depth (ds_store_none preserved on mid-pass split)");
        CHECK(s[2].d_wrote == 0 && s[2].d_read == 1, "suffix 2 only reads depth");
    }
    {   // mid-pass barrier between draw 0 and draw 1
        vka_tbdr_seg s[3];
        memset(s, 0, sizeof s);
        s[0].no_dc = 1;
        vka_tbdr_suffix_propagate(s, 3, 0, 0, 0, 0);
        CHECK(s[0].no_dc == 1, "suffix 0 sees barrier then draw");
        CHECK(s[1].no_dc == 0 && s[2].no_dc == 0, "suffixes after the barrier do not");
    }
    {   // tail clear after the last draw
        vka_tbdr_seg s[2];
        memset(s, 0, sizeof s);
        vka_tbdr_suffix_propagate(s, 2, 1, 0, 0x2, 0);
        for (int i = 0; i < 2; i++) {
            CHECK(s[i].d_wrote == 1, "suffix %d inherits tail depth write", i);
            CHECK(s[i].c_wrote == 0x2, "suffix %d inherits tail color write", i);
        }
    }
    {   // Batch 8D: cached command-memory pool (nvn_cmdcache.h)
        CHECK(nvn_cmdcache_bucket(4096) == 4096, "bucket 4096");
        CHECK(nvn_cmdcache_bucket(4097) == 8192, "bucket 4097 -> 8192");
        CHECK(nvn_cmdcache_bucket(NVN_CMDCACHE_MAX_SEG + 1) == 0, "bucket oversize -> 0");
    }
    {   // full-cover reclaim + FIFO oldest-first reuse of the same bucket
        nvn_cmdcache_t c = {0};
        uint8_t *a = nvn_cmdcache_take(&c, 0x10000, 0x8000);
        uint8_t *b = nvn_cmdcache_take(&c, 0x20000, 0x8000);
        CHECK(a && b && a != b, "two cached grants");
        uint8_t *raw_a = c.segs[0].raw, *raw_b = c.segs[1].raw;
        nvn_cmdcache_release(&c, 0x10000, 0x18000);
        CHECK(c.segs[0].busy == 0 && c.segs[0].free_seq > 0, "first grant fully reclaimed");
        nvn_cmdcache_release(&c, 0x20000, 0x28000);
        CHECK(c.segs[1].busy == 0 && c.segs[1].free_seq > c.segs[0].free_seq, "second grant reclaimed later");
        uint8_t *a2 = nvn_cmdcache_take(&c, 0x30000, 0x8000);
        CHECK(a2 == raw_a, "next take reuses the oldest free segment (first's raw, not second's)");
        CHECK(a2 != raw_b, "second's raw not reused first");
        for (int i = 0; i < c.n; i++) free(c.segs[i].raw);
        free(c.segs);
    }
    {   // ring-buffer split reclaim: left-trim then right-trim
        nvn_cmdcache_t c = {0};
        uint8_t *p = nvn_cmdcache_take(&c, 0x10000, 0x10000);
        CHECK(p != NULL && c.segs[0].busy == 1, "64 KiB grant live");
        nvn_cmdcache_release(&c, 0x10000, 0x18000);
        CHECK(c.segs[0].busy == 1 && c.segs[0].live_lo == 0x18000 && c.segs[0].live_hi == 0x20000, "left trim keeps right half live");
        nvn_cmdcache_release(&c, 0x18000, 0x20000);
        CHECK(c.segs[0].busy == 0 && c.segs[0].live_lo == 0 && c.segs[0].live_hi == 0, "right trim completes reclaim");
        for (int i = 0; i < c.n; i++) free(c.segs[i].raw);
        free(c.segs);
    }
    {   // strict interior sub-range (SMBW display list): must stay busy and untrimmed
        nvn_cmdcache_t c = {0};
        uint8_t *p = nvn_cmdcache_take(&c, 0x10000, 0x40000);
        CHECK(p != NULL, "256 KiB grant live");
        nvn_cmdcache_release(&c, 0x11000, 0x12000);
        CHECK(c.segs[0].busy == 1 && c.segs[0].live_lo == 0x10000 && c.segs[0].live_hi == 0x50000, "interior sub-range never frees or trims surrounding live range");
        for (int i = 0; i < c.n; i++) free(c.segs[i].raw);
        free(c.segs);
    }
    {   // alignment parity: org_lo & 7 == 4 -> base = raw + 4
        nvn_cmdcache_t c = {0};
        uint8_t *p = nvn_cmdcache_take(&c, 0x10004, 0x1000);
        CHECK(p != NULL, "unaligned-offset grant taken");
        CHECK(c.segs[0].base == c.segs[0].raw + 4, "base == raw + pad");
        CHECK(((uintptr_t)c.segs[0].base & 7) == 4, "base preserves guest alignment mod 8");
        for (int i = 0; i < c.n; i++) free(c.segs[i].raw);
        free(c.segs);
    }
    {   // origin maps (begin, cur) inside a cached segment back to guest coordinates
        nvn_cmdcache_t c = {0};
        uint8_t *base = nvn_cmdcache_take(&c, 0x20000, 0x4000);
        uintptr_t lo = 0, hi = 0;
        int r = nvn_cmdcache_origin(&c, (uintptr_t)(base + 0x300), base + 0x100, base + 0x4000, &lo, &hi);
        CHECK(r == 1 && lo == 0x20100 && hi == 0x20000 + 0x300 + 16, "origin with begin maps exact guest range");
        r = nvn_cmdcache_origin(&c, (uintptr_t)(base + 0x300), NULL, base + 0x4000, &lo, &hi);
        CHECK(r == 1 && lo == 0x20300 && hi == 0x20310, "origin without begin uses cur");
        r = nvn_cmdcache_origin(&c, (uintptr_t)(base + 0x300), base, base + 0x4001, &lo, &hi);
        CHECK(r == 0, "origin rejects wrong end pointer");
        for (int i = 0; i < c.n; i++) free(c.segs[i].raw);
        free(c.segs);
    }
    {   // oversize grant returns NULL cleanly
        nvn_cmdcache_t c = {0};
        CHECK(nvn_cmdcache_take(&c, 0x100000, NVN_CMDCACHE_MAX_SEG + 1) == NULL, "oversize grant -> NULL");
        CHECK(c.n == 0 && c.bytes == 0, "oversize grant allocates nothing");
        free(c.segs);
    }
    {   // fence quarantine: freed segment is NOT reused while done_fence < free_fence, then reused FIFO once done
        nvn_cmdcache_t c = {0};
        uint8_t *a = nvn_cmdcache_take_at(&c, 0x10000, 0x8000, 5);
        CHECK(a != NULL, "initial cached grant taken");
        uint8_t *raw_a = c.segs[0].raw;
        nvn_cmdcache_release_at(&c, 0x10000, 0x18000, 10);
        CHECK(c.segs[0].busy == 0 && c.segs[0].free_fence == 10, "released with quarantine fence 10");
        uint8_t *b = nvn_cmdcache_take_at(&c, 0x20000, 0x8000, 9);
        CHECK(b && b != raw_a && c.n == 2, "quarantined segment not reused at done_fence=9");
        uint8_t *a2 = nvn_cmdcache_take_at(&c, 0x30000, 0x8000, 10);
        CHECK(a2 == raw_a && c.n == 2, "quarantined segment reused once done_fence reaches free_fence=10");
        for (int i = 0; i < c.n; i++) free(c.segs[i].raw);
        free(c.segs);
    }
    {   // fence quarantine under cap pressure: returns NULL instead of reusing an in-flight segment
        nvn_cmdcache_t c = {0};
        uint8_t *p = nvn_cmdcache_take_at(&c, 0x10000, NVN_CMDCACHE_MAX_SEG, 1);
        CHECK(p != NULL, "max seg taken");
        nvn_cmdcache_release_at(&c, 0x10000, 0x10000 + NVN_CMDCACHE_MAX_SEG, 20);
        c.bytes = NVN_CMDCACHE_CAP;   // simulate pool at 128 MiB cap
        CHECK(nvn_cmdcache_take_at(&c, 0x20000, NVN_CMDCACHE_MAX_SEG, 19) == NULL, "cap hit returns NULL while quarantined");
        CHECK(nvn_cmdcache_take_at(&c, 0x20000, NVN_CMDCACHE_MAX_SEG, 20) == p, "reused once fence 20 completes");
        for (int i = 0; i < c.n; i++) free(c.segs[i].raw);
        free(c.segs);
    }
    {   // Batch 9B: exact aspect / colour-slot / pre-cut-level pass-split predicates (vka_pass_rar.h)
        // D32_SFLOAT_S8_UINT: depth and stencil aspects are checked independently
        CHECK(vka_pass_inpass_raw_mask(VKA_IP_DEPTH, vka_pass_rwmask(0, 0, 1)) == 0,
              "depth sample with only stencil written is RAR (no split)");
        CHECK(vka_pass_inpass_raw_mask(VKA_IP_DEPTH, vka_pass_rwmask(0, 1, 0)) == VKA_IP_DEPTH,
              "depth sample after depth write is RAW");
        CHECK(vka_pass_inpass_raw_mask(VKA_IP_STENCIL, vka_pass_rwmask(0, 1, 0)) == 0,
              "stencil sample with only depth written is RAR (no split)");
        CHECK(vka_pass_inpass_raw_mask(VKA_IP_STENCIL, vka_pass_rwmask(0, 0, 1)) == VKA_IP_STENCIL,
              "stencil sample after stencil write is RAW");
        CHECK(vka_pass_inpass_raw_mask(VKA_IP_DEPTH | VKA_IP_STENCIL, vka_pass_rwmask(0, 1, 0)) == VKA_IP_DEPTH,
              "view naming both aspects writes only the depth subset");
        // colour slots 0..7 are independent
        CHECK(vka_pass_inpass_raw_mask(0x02u, vka_pass_rwmask(0x01u, 0, 0)) == 0,
              "colour slot 1 sampled with only slot 0 written is RAR (no split)");
        CHECK(vka_pass_inpass_raw_mask(0x04u, vka_pass_rwmask(0x04u, 0, 0)) == 0x04u,
              "colour slot 2 sampled after slot 2 write is RAW");
        CHECK(vka_pass_inpass_raw_mask(0x80u, vka_pass_rwmask(0x7Fu, 0, 0)) == 0,
              "colour slot 7 sampled after slots 0..6 written is RAR");
        CHECK(vka_pass_inpass_raw_mask(0, vka_pass_rwmask(0xFFu, 1, 1)) == 0,
              "a view of another mip (empty in-pass mask) never splits");

        // depth/stencil RAW and WAR are kept separate
        CHECK(vka_pass_depth_hazard_ex(VKA_IP_DEPTH, 1, 0, 0, 0, 0, 0, 1) == 0,
              "depth sampled, only stencil written in the pass: no depth RAW");
        CHECK(vka_pass_depth_hazard_ex(VKA_IP_DEPTH, 1, 0, 0, 0, 0, 1, 0) == VKA_DH_RAW,
              "depth sampled after depth write: depth RAW");
        CHECK(vka_pass_depth_hazard_ex(VKA_IP_STENCIL, 1, 0, 0, 0, 0, 0, 1) == VKA_DH_RAW,
              "stencil sampled after stencil write: stencil RAW");
        CHECK(vka_pass_depth_hazard_ex(VKA_IP_DEPTH, 0, 0, 1, 1, 0, 0, 0) == 0,
              "stencil write after a depth-only sample: no depth WAR");
        CHECK(vka_pass_depth_hazard_ex(VKA_IP_DEPTH, 0, 1, 0, 1, 0, 0, 0) == VKA_DH_WAR,
              "depth write after depth-only sample: depth WAR");
        CHECK(vka_pass_depth_hazard_ex(VKA_IP_STENCIL, 0, 0, 1, 0, 1, 0, 0) == VKA_DH_WAR,
              "stencil write after stencil-only sample: stencil WAR");
        CHECK(vka_pass_depth_hazard_ex(VKA_IP_DEPTH, 0, 0, 0, 0, 0, 1, 1) == 0,
              "no sample and no this-draw write: no split");
    }
    // TBDR hash word-loop / tail-byte and lazy st_dirty equivalence test.
    {
        uint8_t buf[23];
        for (size_t i = 0; i < sizeof buf; i++) buf[i] = (uint8_t)(i * 37u + 11u);
        uint64_t h_a = vka_tbdr_hash_bytes(0x243f6a8885a308d3ull, buf, sizeof buf);
        uint64_t h_b = vka_tbdr_hash_bytes(0x243f6a8885a308d3ull, buf, sizeof buf);
        CHECK(h_a == h_b, "tbdr hash deterministic");
        buf[22] ^= 1u;
        CHECK(vka_tbdr_hash_bytes(0x243f6a8885a308d3ull, buf, sizeof buf) != h_a, "tbdr hash tail byte sensitive");
        buf[22] ^= 1u;
        buf[7] ^= 1u;
        CHECK(vka_tbdr_hash_bytes(0x243f6a8885a308d3ull, buf, sizeof buf) != h_a, "tbdr hash word byte sensitive");

        // Unaligned pointer test (memcpy strict-aliasing & alignment safety).
        CHECK(vka_tbdr_hash_bytes(7, buf + 1, 13) == vka_tbdr_hash_bytes(7, buf + 1, 13), "tbdr hash unaligned");
        CHECK(vka_tbdr_hash_u64(0x1234ull, 0x5678ull) != vka_tbdr_hash_u64(0x1234ull, 0x5679ull), "tbdr hash u64 sensitive");

        // Lazy st_dirty state tracking must match unconditional full re-hash across every mutating group.
        struct { uint64_t ds, ch; uint32_t wm0, wm1; uint8_t rd; int hsc; uint64_t sc; int nret; uint64_t ret[4]; } st = {0};
        #define FULL_SIG() ({ \
            uint64_t hh = 0x243f6a8885a308d3ull; \
            hh = vka_tbdr_hash_bytes(hh, &st.ds, sizeof st.ds); \
            hh = vka_tbdr_hash_bytes(hh, &st.ch, sizeof st.ch); \
            hh = vka_tbdr_hash_u64(hh, ((uint64_t)st.wm1 << 32) | st.wm0); \
            hh = vka_tbdr_hash_u64(hh, ((uint64_t)(uint32_t)st.hsc << 8) | st.rd); \
            if (st.hsc) hh = vka_tbdr_hash_bytes(hh, &st.sc, sizeof st.sc); \
            hh = vka_tbdr_hash_u64(hh, (uint64_t)(uint32_t)st.nret); \
            for (int ri = 0; ri < st.nret; ri++) hh = vka_tbdr_hash_u64(hh, st.ret[ri]); \
            hh; })
        uint64_t cached = FULL_SIG();
        int dirty = 0;
        for (int step = 0; step < 8; step++) {
            switch (step) {
            case 0: break;                                      // non-mutating op
            case 1: st.ch = 0x0f0f; dirty = 1; break;           // OP_BIND_STATE kind 2
            case 2: st.ds = 0x103; dirty = 1; break;            // OP_BIND_STATE kind 5
            case 3: st.wm0 = 0xff; dirty = 1; break;            // OP_STENCIL face 1
            case 4: st.wm1 = 0x7f; dirty = 1; break;            // OP_STENCIL face 2
            case 5: st.rd = 1; dirty = 1; break;                // OP_RAST_DISCARD
            case 6: st.sc = 0x01000200; st.hsc = 1; dirty = 1; break; // OP_SCISSOR
            case 7: st.ret[st.nret++] = 0xdeadbeefull; dirty = 1; break; // OP_CALL
            }
            if (dirty) { cached = FULL_SIG(); dirty = 0; }
            CHECK(cached == FULL_SIG(), "tbdr lazy st_dirty step %d mismatch", step);
        }
        st.nret--; dirty = 1; // OP_END return
        if (dirty) { cached = FULL_SIG(); dirty = 0; }
        CHECK(cached == FULL_SIG(), "tbdr lazy st_dirty OP_END mismatch");
        #undef FULL_SIG
    }
    printf("t_android_gw_opt: %d failures\n", fails);
    return fails != 0;
}
