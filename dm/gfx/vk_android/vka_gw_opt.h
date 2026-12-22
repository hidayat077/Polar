// Pure helpers for the GPU-write re-upload scan in vka_tex_prepare (vka_tex.c): coalescing
// landed gw_t ranges before the image scan, and the unchanged-skip decision. No Vulkan:
// dm/host/tests/t_android_gw_opt.c checks both.
#pragma once
#include <stdint.h>
#include <stdlib.h>

typedef struct { uint64_t lo, hi, seq; } vka_gwo_range;

static inline int vka_gwo_cmp(const void *a, const void *b) {
    const vka_gwo_range *x = (const vka_gwo_range *)a, *y = (const vka_gwo_range *)b;
    if (x->lo != y->lo) return x->lo < y->lo ? -1 : 1;
    if (x->hi != y->hi) return x->hi < y->hi ? -1 : 1;
    return 0;
}

// Sorts by lo and merges overlapping or adjacent ranges, keeping hi = max end and seq = max seq
// (the merged range covers every write the originals did, so stamping an image with the merged
// seq is at least as new). Returns the merged count.
static inline int vka_gwo_coalesce(vka_gwo_range *r, int n) {
    if (n <= 0) return 0;
    qsort(r, (size_t)n, sizeof *r, vka_gwo_cmp);
    int out = 0;
    for (int i = 1; i < n; i++) {
        if (r[i].lo <= r[out].hi) {
            if (r[i].hi > r[out].hi) r[out].hi = r[i].hi;
            if (r[i].seq > r[out].seq) r[out].seq = r[i].seq;
        } else {
            r[++out] = r[i];
        }
    }
    return out + 1;
}

enum { VKA_GWO_UPLOAD = 0, VKA_GWO_SKIP_MEMCMP = 1, VKA_GWO_SKIP_HASH = 2 };

// Whether an overlapping pending GPU write blocks unchanged-skip and same-frame opaque deferral:
// known-byte pending writes (GW_COPY / GW_FILL / GW_UPDATE) always block so gw_content() can
// apply them immediately; opaque-only pending writes (GW_OPAQUE) only block when pending_opaque_skip
// is off (DM_VK_GW_PENDING_OPAQUE_SKIP=0). Pure (unit-tested in t_android_gw_opt.c).
static inline int vka_gwo_pending_blocks(int has_pending_known, int has_pending_any, int pending_opaque_skip) {
    if (has_pending_known) return 1;
    if (!pending_opaque_skip && has_pending_any) return 1;
    return 0;
}

// Whether a re-upload after a failed proof must discard any pre-upload Tier 2 reuse hash and clear
// gw_hash_ok / gw_match_fr after upload (ABA / torn-hash protection): whenever any GPU write is
// pending (even an opaque one that did not block the skip check), in-flight GPU writes can race
// with the CPU upload read without bumping g_gwseq.
static inline int vka_gwo_pending_taints_hash(int has_pending_any) {
    return has_pending_any != 0;
}

// Whether gw_hash_ok / gw_head_hash / gw_match_fr must be cleared after a pending upload.
// Returns 1 iff a GPU write was in flight (pend_any) AND the upload did NOT read from a single
// immutable snapshot buffer (snap_taken == 0). When snap_taken, both upload() and gw_hash_store()
// read the identical snapshot, so gw_hash_ok stays 1 even while GW_OPAQUE is in flight — ABA-safe
// without clearing the baseline.
static inline int vka_gwo_should_clear_hash_after_upload(int pend_any, int snap_taken) {
    return pend_any && !snap_taken;
}

// The gw scan's skip decision for one overlapping image: a blocking pending write over it always
// uploads (known bytes via gw_content(), or opaque when DM_VK_GW_PENDING_OPAQUE_SKIP=0). Otherwise
// exact bytes win first (Tier 1, last_mem retained), then the stored content hash (Tier 2, any size).
// memcmp_eq is only consulted when has_last_mem, hash_eq only when hash_ok (callers compute lazily).
static inline int vka_gwo_decide(int has_pending, int has_last_mem, int memcmp_eq, int hash_ok, int hash_eq) {
    if (has_pending) return VKA_GWO_UPLOAD;
    if (has_last_mem) return memcmp_eq ? VKA_GWO_SKIP_MEMCMP : VKA_GWO_UPLOAD;   // exact bytes proved different: never fall through to the hash tier
    if (hash_ok && hash_eq) return VKA_GWO_SKIP_HASH;
    return VKA_GWO_UPLOAD;
}

// May a landed opaque (GW_OPAQUE) re-check of this image be deferred to the next frame (vka_tex.c: the
// caller records the range's seq in the image's gw_def_seq and queues it in g_gw_def, without advancing
// gw_seen, so the write is re-verified — never dropped — once the frame it matched in is over)? Only for
// opaque ranges: an explicit GW_COPY/GW_FILL/GW_UPDATE carries known bytes the caller would otherwise
// upload now, so it is never deferred. match_fr is the frame either tier last proved the image unchanged
// (Tier 2 hash match, or Tier 1 last_mem memcmp match; 0: never); cur_fr is this prepare's frame
// (vka_frame()+1). Batch 4: Tier 1 (has_last_mem) entries defer identically — the drain re-verifies them
// by exact memcmp against the then-current last_mem, so a stale match frame (last_mem since freed or
// replaced; gw_match_fr is cleared with last_mem) can never skip verification. has_last_mem kept in the
// signature for the caller's context. Pure (unit-tested).
static inline int vka_gwo_should_defer_opaque(int is_opaque, int gw_skip_on, int has_last_mem, uint64_t match_fr, uint64_t cur_fr) {
    (void)has_last_mem;
    return gw_skip_on && is_opaque && match_fr && match_fr == cur_fr;
}

// Adaptive Tier 2 hash backoff for large dynamic gw textures (vka_tex.c vka_tex_prepare, gated by
// DM_VK_GW_UNCHANGED_SKIP): a texture whose storage hash mismatches on VKA_GWO_DYN_STREAK_TRIG consecutive
// checks is no longer hashed in full every time a gw lands; it is re-uploaded unhashed (gw_hash_ok stays 0)
// until the cooldown runs out, then one probe re-upload stores a fresh baseline. Pure state machine,
// mirroring vktb_dyn_* in vka_tbuf_hash.h (unit-tested in t_android_gw_opt.c); the caller keeps the state
// (gw_dyn_streak/gw_dyn_cool/gw_dyn_fr on the vka_img, under g_tmu) and acts on the decision. fr is the
// caller's frame counter (vka_frame()+1 in vka_tex_prepare, never 0).
enum { VKA_GWO_DYN_MIN_BYTES = 65536 };   // textures <= 64 KiB never enter cooldown (their scan is cheap)
enum { VKA_GWO_DYN_STREAK_TRIG = 3 };     // consecutive mismatches that trigger a cooldown
enum { VKA_GWO_DYN_HASH = 0, VKA_GWO_DYN_SKIP_HASH = 1, VKA_GWO_DYN_PROBE_HASH = 2 };   // vka_gwo_dyn_decide outcomes
static inline int vka_gwo_dyn_eligible(uint64_t bytes, int adapt_on) {   // may this texture enter/serve cooldown?
    return adapt_on && bytes > (uint64_t)VKA_GWO_DYN_MIN_BYTES;
}
static inline uint8_t vka_gwo_dyn_cooldown(uint8_t streak) {   // bounded exponential schedule
    if (streak < VKA_GWO_DYN_STREAK_TRIG) return 0;
    if (streak == 3) return 4;
    if (streak == 4) return 8;
    if (streak == 5) return 16;
    return 32;
}
static inline uint8_t vka_gwo_dyn_streak_add(uint8_t streak) {   // saturating increment on a mismatched check
    return streak == 255u ? 255u : (uint8_t)(streak + 1u);
}
// One pending check's cooldown step: *cool/*last_fr are the caller's state (updated in place when the
// cooldown is decremented), fr the current frame. At most one decrement per frame (guarded by *last_fr),
// however often this is called within it. Returns VKA_GWO_DYN_HASH when hashing should run normally (no
// cooldown, ineligible texture, or adapt off), VKA_GWO_DYN_SKIP_HASH while cooling (the caller re-uploads
// without hashing or storing a hash), and VKA_GWO_DYN_PROBE_HASH on the frame the cooldown reaches 0 (the
// caller re-uploads and stores a fresh baseline there; repeated calls in that same frame stay PROBE). A
// later HASH check that matches resets streak and cooldown (the caller zeroes both).
static inline int vka_gwo_dyn_decide(uint64_t bytes, int adapt_on, uint8_t *cool, uint64_t *last_fr, uint64_t fr) {
    if (!vka_gwo_dyn_eligible(bytes, adapt_on)) return VKA_GWO_DYN_HASH;
    if (!*cool)   // never cooling hashes normally; cooling that expired this frame (*last_fr == fr, set by the
        return (*last_fr && *last_fr == fr) ? VKA_GWO_DYN_PROBE_HASH : VKA_GWO_DYN_HASH;   // decrement) probes again if asked twice in it
    if (*last_fr != fr) { *last_fr = fr; (*cool)--; }
    return *cool ? VKA_GWO_DYN_SKIP_HASH : VKA_GWO_DYN_PROBE_HASH;
}

// DM_VK_GW_LAZY_IDLE: may a landed GW_OPAQUE re-check of this idle image be deferred until it is next
// bound or read through the pool? Requires: lazy on, skip-on, opaque range, no pending block, not a vpool,
// not GPU-owned, not storage (binding-2 IMG_POOL slots must never serve stale data), PFB active (so a
// nulled binding-0 slot re-arms via pfb_hit -> PFB_WANT -> write_tex before a shader can read stale bytes),
// and idle (cur_frame > last_frame + 4). Pure (unit-tested in t_android_gw_opt.c).
static inline int vka_gwo_should_lazy_idle(int lazy_on, int gw_skip_on, int is_opaque, int pend_block, int is_vpool, int gpu_owned, int is_storage, int pfb_active, uint64_t last_frame, uint64_t cur_frame) {
    return lazy_on && gw_skip_on && is_opaque && !pend_block && !is_vpool && !gpu_owned && !is_storage && pfb_active && cur_frame > last_frame + 4;
}

// Batch 7: exact prefix maximum of image end addresses over the address-sorted list (vka_tex.c by_max_end[]).
// me' = max(me, start + size). Monotonic non-decreasing, so once walk_reaches() is false at index j no image at an index <= j ends past lo.
static inline uint64_t vka_gwo_max_end_step(uint64_t me, uint64_t start, uint64_t size) {
    uint64_t end = start + size;
    return end > me ? end : me;
}
// The backward walk over images below a write continues while some image at or below j can still overlap [lo, ...).
static inline int vka_gwo_walk_reaches(uint64_t max_end_j, uint64_t lo) { return max_end_j > lo; }
// Whether the per-image pending-GPU-write scan can be skipped: with opaque-skip on only known-byte (non-opaque) pending
// writes block, so when none exists anywhere the answer is 0 without scanning g_gw. Returns 1 when the scan must run.
static inline int vka_gwo_need_pend_scan(int pend_opq_skip, int any_pend_known) { return !(pend_opq_skip && !any_pend_known); }
// Batch 8A: lockless overlap test for rd_cb()'s O(1) pending-known fast-path. [known_lo, known_hi) is a superset of
// every pending known-byte GPU write (GW_COPY / GW_FILL / GW_UPDATE); known_n == 0 means none. Exclusive end,
// conservative on address+n overflow. Pure (unit-tested in t_android_gw_opt.c).
static inline int vka_gwo_known_range_overlaps(int known_n, uint64_t known_lo, uint64_t known_hi, uint64_t addr, uint64_t n) {
    if (known_n <= 0 || !n) return 0;
    uint64_t end = addr + n;
    if (end < addr) return 1;
    return end > known_lo && addr < known_hi;
}
// Batch 8B: tight known-pending test against up to cap individual [rlo[i], rhi[i]) ranges (published by seqlock in
// vka_tex.c). First rejects with the outer box; known_n > cap means the small table overflowed, so an outer-box hit is
// conservatively 1. Pure (unit-tested in t_android_gw_opt.c).
enum { VKA_GWO_KNOWN_MAX = 16 };
enum { VKA_GWO_ALL_MAX = 64 };
static inline int vka_gwo_known_any_overlap(int known_n, uint64_t blo, uint64_t bhi, const uint64_t *rlo, const uint64_t *rhi, int cap, uint64_t addr, uint64_t n) {
    if (!vka_gwo_known_range_overlaps(known_n, blo, bhi, addr, n)) return 0;
    if (known_n > cap) return 1;   // overflowed small table: conservative outer-box hit
    uint64_t end = addr + n;
    if (end < addr) return 1;
    for (int i = 0; i < known_n; i++) if (end > rlo[i] && addr < rhi[i]) return 1;
    return 0;
}
// Lockless pending-any overlap test for vka_tex_gw_pending() (same semantics as vka_gwo_known_any_overlap,
// sized for up to VKA_GWO_ALL_MAX distinct pending ranges across both known and GW_OPAQUE writes).
// Returns 0 iff [addr, addr+n) provably does not overlap any pending write; 1 means fall back to exact locked scan.
static inline int vka_gwo_all_may_overlap(int all_n, uint64_t blo, uint64_t bhi, const uint64_t *rlo, const uint64_t *rhi, int cap, uint64_t addr, uint64_t n) {
    return vka_gwo_known_any_overlap(all_n, blo, bhi, rlo, rhi, cap, addr, n);
}
