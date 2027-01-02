// Write-protect dirty-page tracking for guest memory: pool pages of packaged textures (CPU writes, GPU reads) are set read-only after upload, and as soon as the game writes it faults -> mark dirty, unprotect;
// before use, check the write generation of the covered pages and re-upload if newer than at upload time. NVN semantics: a texture descriptor points to pool memory, and the GPU reads the current content every time
// (measured: the game writes streamed assets into texture storage that is still being sampled, without re-registering).
// Signal handler constraint: the page-fault path uses only atomic operations and mprotect, no allocation, no locks.
#include "nvn_dirty.h"
#include "../../host/dm.h"
#include <stdatomic.h>
#include <errno.h>
#include <pthread.h>
#include <sys/mman.h>
#include <unistd.h>
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef __ANDROID__
#define DIRTY_BLOCK_KB 64
#else
#define DIRTY_BLOCK_KB 0
#endif

// Order of page state and mprotect: the side changing protection first sets the state to BUSY and sets the final state only after mprotect has landed; other threads wait when they see BUSY.
//   set read-only: NONE -> BUSY -> mprotect(read-only) -> PROT; unprotect: PROT -> BUSY -> mprotect(writable) -> NONE.
// Invariant: a page whose state is NONE is always writable, one whose state is PROT is always read-only. Setting read-only used to be "record PROT, then mprotect"; in between, another thread's unprotect-before-write
// (the movie decoder thread writing a frame into texture storage, a disk read into a guest buffer) could set the state back to NONE, then the mprotect landed => the page read-only with state NONE: a game thread writing it got only
// "re-execute" from the fault handler and spun forever; a host system call reading into it saw NONE in prep_write, skipped, and failed with EFAULT (reproduced by t_dirty_race).
// BUSY lasts at most one mprotect (plus a few atomic writes when setting read-only). The wait is capped at BUSY_WAIT_MS and reports red beyond it: in the fault handler it then returns "not our page" so the crash handler reports truthfully
enum { PG_NONE = 0, PG_PROT = 1, PG_BUSY = 2 };
enum { BUSY_WAIT_MS = 2000 };
// Tracked ranges = the memory pools (registered by MemoryPoolInitialize). After a pool is destroyed its live=0 slot is reused; the signal handler scans without locks.
// The table grows in blocks of 1,024 slots, up to 262,144; a block is never moved or freed, so the signal handler reads it without locks. A pool past the end goes untracked: its textures count
// as dirty and are re-uploaded at every use. The table was a fixed 256 slots (Zelda has about 300 pools at the title), then a fixed 4,096, and Breath of the Wild reaches 4,006 pools in its first
// shrine. The scans only cover slots in use, so the capacity itself costs nothing
enum { BLK_SHIFT = 10, BLK = 1 << BLK_SHIFT, NBLK = 256, MAX_RANGE = BLK * NBLK };
// Ranges are rounded to host pages (16 KB) but guest memory pools are only 4 KB aligned: adjacent pools share their first / last pages, so one address can fall in several registered ranges.
// So: "is this texture tracked" looks for a range that holds its whole span; a fault / host pre-write unprotects and stamps every range covering that page; pool destruction identifies its range by the pool's exact start mem.
// (Previously the first range containing the address was always taken: two SMBW ASTC 6x5 textures whose pool's first page is shared with a small preceding pool were judged untracked and re-uploaded on every use, about 6 MB per frame)
// born: the clock when the range was registered. A page's generation starts at 0 then, so a stamp taken before that (content checked in a pool this memory held before, or while
// it was in no pool) could not see a write made in between: the old pool's pages were made writable when it was destroyed, and the game wrote the next pool's data into them
// without a fault. A stamp older than born therefore counts as written (nvn_dirty_since_span, nvn_dirty_bounds_since). Atomic: a reader through a kept handle may read it while
// the slot is registered again; it then sees either value, and the next check, after the release store of live, sees the new one
typedef struct { uintptr_t base, end, mem; _Atomic uint8_t *state; _Atomic uint64_t *gen, *sgen; _Atomic uint8_t *ever; size_t cap; _Atomic int live, red, placed; int prot_inflight, shared_n; _Atomic uint64_t born, rgen; } range_t;   // red: a write protection in it failed (logged once); placed: refcount of overlapping placed KGSL mappings; prot_inflight: active nvn_dirty_protect() outside g_slot_mu (under g_slot_mu); shared_n: live ranges overlapping [base, end) (under g_slot_mu)
static _Atomic(range_t *) g_blk[NBLK];
static inline range_t *rg(int i) { return &atomic_load_explicit(&g_blk[i >> BLK_SHIFT], memory_order_acquire)[i & (BLK - 1)]; }
static _Atomic int g_nr;
static uintptr_t g_pg, g_shift;
// Protection changes in blocks of this many bytes, aligned to it, less one (DM_DIRTY_BLOCK_KB; 0 = by the page). Android's GPU memory is mapped by the kernel driver, and such maps never merge
// again once mprotect has split them: page-by-page tracking left a mapping per page ever protected, and Mario Kart World reached the system's limit of 65,530 mappings a process
// (39,726 of them single pages of /kgsl-3d0), after which any allocation in the process fails. In blocks, splits only land on block boundaries. The cost is on the safe side: a write
// stamps the whole block, so a texture beside the written one may upload again, so it starts only under pressure: when DM_DIRTY_BLOCK_AT separate regions have been protected for the first time. Regions, not pages:
// a large texture is many pages and one split, and Donkey Kong Bananza passes 16,384 pages at its title with 4,000 textures. Games that never get there stay page by page, with no extra uploads
static _Atomic uintptr_t g_bmask;
static uintptr_t g_bwant; static _Atomic uint64_t g_ever; static uint64_t g_block_at; static int g_bmask_pending;   // the block mask to use; regions first protected, and the count where blocks start; pending promoted when g_nhold == 0 && g_nprot == 0
static _Atomic uint64_t g_now = 1;
static _Atomic uint64_t g_prot_begun, g_prot_done;   // read-only protection operations begun and finished: on_fault / prep_write rescan if one ran while releasing a shared page
// Lock-free dirty-range summary ring (signal-handler safe: atomics only, no locks, no allocation).
// Coalesced fault/unprotect runs push one [lo, hi) entry. If the ring overflows, wraps, a pool is added/removed
// (g_dr_epoch moves), or any writer is mid-stamp (g_dr_enter != g_dr_exit), nvn_dirty_ranges_since() returns -1
// and callers fall back to a full scan over all live images so zero writes can ever be missed.
enum { DIRTY_RING_CAP = 512, DIRTY_RING_MASK = DIRTY_RING_CAP - 1 };
typedef struct { _Atomic uint64_t seq; _Atomic uintptr_t lo, hi; } dirty_ring_ent;
static dirty_ring_ent g_dr_ring[DIRTY_RING_CAP];
static _Atomic uint64_t g_dr_head, g_dr_enter, g_dr_exit;
static _Atomic uint64_t g_dr_epoch = 1;
static inline void dirty_ring_invalidate(void) {
    atomic_fetch_add_explicit(&g_dr_epoch, 1, memory_order_release);
}
static inline void dirty_ring_push(uintptr_t lo, uintptr_t hi) {
    if (hi <= lo) return;
    uint64_t idx = atomic_fetch_add_explicit(&g_dr_head, 1, memory_order_acq_rel);
    dirty_ring_ent *e = &g_dr_ring[idx & DIRTY_RING_MASK];
    uint64_t odd = idx * 2u + 1u, even = odd + 1u;
    uint64_t prev = atomic_load_explicit(&e->seq, memory_order_acquire);
    if ((prev & 1u) || prev > odd ||
        !atomic_compare_exchange_strong_explicit(&e->seq, &prev, odd, memory_order_acq_rel, memory_order_acquire)) {
        dirty_ring_invalidate();
        return;
    }
    atomic_store_explicit(&e->lo, lo, memory_order_relaxed);
    atomic_store_explicit(&e->hi, hi, memory_order_relaxed);
    atomic_store_explicit(&e->seq, even, memory_order_release);
}
static _Atomic uint64_t g_faults, g_preps;
static _Atomic uint64_t g_adds_total;
static _Atomic int g_live, g_live_peak;   // number of registered pools and peak (for the memory readout line)
void nvn_dirty_stat(int *live, int *peak, int *cap) { *live = atomic_load(&g_live); *peak = atomic_load(&g_live_peak); *cap = MAX_RANGE; }
static _Atomic int g_overflow_logged;
static pthread_mutex_t g_slot_mu = PTHREAD_MUTEX_INITIALIZER;   // Serializes descriptor table lifetime, g_holds[]/g_prots[] interval admission, and g_bmask transitions; mprotect() and busy_wait() run outside it
static pthread_cond_t g_slot_cv = PTHREAD_COND_INITIALIZER;
enum { DIRTY_HOLD_MAX = 32, DIRTY_PROT_MAX = 32 };
typedef struct { uintptr_t lo, hi; int active; } dirty_iv;
static dirty_iv g_holds[DIRTY_HOLD_MAX], g_prots[DIRTY_PROT_MAX];
static int g_nhold, g_nprot;
static _Thread_local uint64_t t_prot_mu_ns, t_prot_hold_ns, t_prot_busy_ns, t_prot_mp_ns;
static inline int dirty_ranges_overlap(uintptr_t a0, uintptr_t a1, uintptr_t b0, uintptr_t b1) { return a0 < b1 && b0 < a1; }
static int dirty_overlaps_table(const dirty_iv *tab, int cap, uintptr_t lo, uintptr_t hi) {
    for (int i = 0; i < cap; i++) if (tab[i].active && dirty_ranges_overlap(tab[i].lo, tab[i].hi, lo, hi)) return 1;
    return 0;
}
static int dirty_free_slot(const dirty_iv *tab, int cap) {
    for (int i = 0; i < cap; i++) if (!tab[i].active) return i;
    return -1;
}
static void dirty_align_range(uintptr_t a, size_t len, uintptr_t am, uintptr_t *lo_out, uintptr_t *hi_out) {
    uintptr_t lo = a & ~am;
    uintptr_t end = len > UINTPTR_MAX - a ? UINTPTR_MAX : a + len;
    uintptr_t hi = end > UINTPTR_MAX - am ? UINTPTR_MAX : ((end + am) & ~am);
    *lo_out = lo; *hi_out = hi;
}
static int dirty_maybe_promote_bmask_locked(void) {
    if (g_bmask_pending && g_nhold == 0 && g_nprot == 0 && g_bwant && atomic_load_explicit(&g_bmask, memory_order_relaxed) != g_bwant) {
        atomic_store_explicit(&g_bmask, g_bwant, memory_order_release);
        g_bmask_pending = 0;
        return 1;
    }
    return 0;
}
static _Atomic uint64_t g_mp_calls, g_mp_pages, g_mp_ticks;   // This module's mprotect: call count, pages covered, time spent (mach timebase, safe in the page-fault path too)
// Failed mprotect calls: counted, with the last one's errno, address, length and protection (nvn_dirty_mp_fail, nvn_dirty_debug). A page's state follows what mprotect did, not
// what was asked: a protection that failed leaves the page NONE (writable) and GEN_UNPROT, an unprotection that failed leaves it PROT. Until 2026-11-09 a failure was only counted
// and the pages were marked PROT anyway: a page left writable never faulted, every later CPU write into it was missed and its textures kept their first upload
// (docs/reference/memory.md "A failed write protection hid CPU writes")
static _Atomic uint64_t g_mp_fail; static _Atomic int g_mp_errno, g_mp_fail_prot; static _Atomic uintptr_t g_mp_fail_a; static _Atomic size_t g_mp_fail_n;
// 0 = done, else the errno. errno is put back as it was: this runs in the page-fault handler too, and the interrupted code may be reading it
static int mp(uintptr_t a, size_t len, int prot) {
    int saved = errno, err = 0;
    uint64_t t = plat_abs_time();
    if (mprotect((void *)a, len, prot)) {
        err = errno ? errno : -1;
        atomic_store(&g_mp_errno, err); atomic_store(&g_mp_fail_a, a); atomic_store(&g_mp_fail_n, len); atomic_store(&g_mp_fail_prot, prot); atomic_fetch_add(&g_mp_fail, 1);
    }
    atomic_fetch_add(&g_mp_ticks, plat_abs_time() - t); atomic_fetch_add(&g_mp_calls, 1); atomic_fetch_add(&g_mp_pages, len >> g_shift);
    errno = saved;
    return err;
}
// The generation of a page whose write protection failed: writable and never faulting, so no write to it can be seen. It is above every stamp, so each texture over it counts as
// written at every check (uploaded again, as an untracked texture is) until a later protection of the page succeeds and stamps it
#define GEN_UNPROT UINT64_MAX

static plat_timebase_t g_tb;   // obtained when the first pool is registered (the fault path only multiplies and divides)
static inline uint64_t dirty_ticks_to_ns(uint64_t ticks) { return g_tb.denom ? ticks * g_tb.numer / g_tb.denom : 0; }
static _Atomic int g_busy_red;
// Wait for this page to leave BUSY. Returns 1 = it has left; 0 = waited past the limit (reported red once). Usable in a signal handler: only atomic reads, mach_absolute_time and sched_yield
static int busy_wait_timed(range_t *r, uintptr_t p, int timed) {
    uint64_t t0 = 0, tw = timed ? plat_abs_time() : 0;
    for (unsigned n = 1; atomic_load(&r->state[p]) == PG_BUSY; n++) {
        if (n & 0x3ff) continue;
        uint64_t now = plat_abs_time(); if (!t0) t0 = now;
        if (dirty_ticks_to_ns(now - t0) > (uint64_t)BUSY_WAIT_MS * 1000000ull) {
            if (timed) t_prot_busy_ns += dirty_ticks_to_ns(now - tw);
            if (!atomic_exchange(&g_busy_red, 1)) LOG("[RED] dirty-page tracking: page %p stuck 'busy' for over %d ms (the thread changing its protection has not finished), no longer waiting", (void *)(r->base + (p << g_shift)), BUSY_WAIT_MS);
            return 0; }
        sched_yield();
    }
    if (timed) t_prot_busy_ns += dirty_ticks_to_ns(plat_abs_time() - tw);
    return 1;
}
static int busy_wait(range_t *r, uintptr_t p) { return busy_wait_timed(r, p, 0); }
static int live_at(int i) { return atomic_load_explicit(&rg(i)->live, memory_order_acquire); }
// The first registered range that holds all of [a, a+len) (used for a texture's tracking / protection / dirty check). The first, not any: host-page rounding can make
// several ranges hold one span, and only the one that was protected has its writes stamped. A scan of Mario Kart World's 5,000 pools per look is a large share of its
// submit thread's time, so each thread keeps its last SPAN_CACHE selections, each with the bounds that made every earlier live range fail that lookup: a hit must keep
// failing them too, so it is the scan's own answer. Registration and retirement bracket their changes with an odd epoch, which drops every thread's cached selections.
// Only descriptors are cached, never page generations or clean/dirty answers (nxnative a2c731e3)
static _Atomic uint64_t g_range_epoch;
typedef struct { range_t *r; uintptr_t base, end, start_ub, end_lb; uint64_t epoch; } span_cache_t;   // start_ub / end_lb: exclusive bounds from the earlier ranges
enum { SPAN_CACHE = 8, SPAN_CACHE_MASK = SPAN_CACHE - 1 };   // a power of two, so the insertion counter wraps
static range_t *find_span(uintptr_t a, size_t len) {
    static _Thread_local span_cache_t sc[SPAN_CACHE]; static _Thread_local unsigned next;
    uintptr_t e = a + len;
    uint64_t ep = atomic_load_explicit(&g_range_epoch, memory_order_acquire);
    if (!(ep & 1))
        for (unsigned k = 0; k < SPAN_CACHE; k++) {   // newest first: lookups come in runs over one pool
            const span_cache_t *c = &sc[(next - 1 - k) & SPAN_CACHE_MASK];
            if (!c->r || c->epoch != ep || a < c->base || e > c->end) continue;
            if (a >= c->start_ub || e <= c->end_lb) continue;   // an earlier range would hold this span
            if (atomic_load_explicit(&g_range_epoch, memory_order_acquire) == ep) return c->r;
        }
    uintptr_t start_ub = UINTPTR_MAX, end_lb = 0;
    int n = atomic_load(&g_nr);
    for (int i = 0; i < n; i++) {
        range_t *r = rg(i);
        if (!live_at(i)) continue;
        uintptr_t b = r->base, l = r->end;
        if (a < b) { if (b < start_ub) start_ub = b; continue; }   // later hits must keep starting before this range
        if (e > l) { if (l > end_lb) end_lb = l; continue; }       // and keep ending past this one
        if (!(ep & 1) && atomic_load_explicit(&g_range_epoch, memory_order_acquire) == ep)
            sc[next++ & SPAN_CACHE_MASK] = (span_cache_t){ r, b, l, start_ub, end_lb, ep };
        return r;
    }
    return NULL;
}
// Pages p..q widened to their blocks, within the range (using explicit mask bmask so callers stay consistent with admission)
static void block_bounds_mask(const range_t *r, uintptr_t bmask, uintptr_t *p, uintptr_t *q) {
    uintptr_t a = (r->base + (*p << g_shift)) & ~bmask, b = (r->base + (*q << g_shift)) | bmask;
    if (a < r->base) a = r->base;
    if (b >= r->end) b = r->end - 1;
    *p = (a - r->base) >> g_shift; *q = (b - r->base) >> g_shift;
}
static void block_bounds(const range_t *r, uintptr_t *p, uintptr_t *q) {
    block_bounds_mask(r, atomic_load_explicit(&g_bmask, memory_order_acquire), p, q);
}
// Monotonic 16-page (64 KiB) block max generation summary: raised via CAS before gen[p] is stored
// (memory_order_release on success; acquire fence if already >= v) so any reader observing gen[p] > stamp
// also observes sgen[p >> 4] > stamp.
static inline void sgen_raise(range_t *r, size_t page, uint64_t v) {
    // Raise the per-range max-generation summary first (O(1) early-out for nvn_dirty_since_span /
    // nvn_dirty_bounds_since): r->rgen is always raised before r->sgen[page >> 4] and r->gen[page],
    // so a reader observing r->rgen <= stamp can skip the per-page scan entirely.
    {
        uint64_t cur = atomic_load_explicit(&r->rgen, memory_order_relaxed);
        int raised = 0;
        while (cur < v) {
            if (atomic_compare_exchange_weak_explicit(&r->rgen, &cur, v, memory_order_release, memory_order_relaxed)) { raised = 1; break; }
        }
        if (!raised) atomic_thread_fence(memory_order_acquire);
    }
    _Atomic uint64_t *sg = r->sgen;
    if (!sg) return;
    _Atomic uint64_t *slot = &sg[page >> 4];
    uint64_t cur = atomic_load_explicit(slot, memory_order_relaxed);
    while (cur < v) {
        if (atomic_compare_exchange_weak_explicit(slot, &cur, v, memory_order_release, memory_order_relaxed)) return;
    }
    atomic_thread_fence(memory_order_acquire);
}
static void stamp_page_raw(range_t *r, uintptr_t p) {
    uint64_t v = atomic_fetch_add_explicit(&g_now, 1, memory_order_acq_rel) + 1;
    sgen_raise(r, p, v);
    atomic_store_explicit(&r->gen[p], v, memory_order_release);
    // Publish completion after the generation: a checker may have cached "clean" using the incremented clock before the generation store. Both fault and host-write paths
    // must invalidate that cached clock, as the page stays writable until the next upload protects it again.
    atomic_fetch_add_explicit(&g_now, 1, memory_order_release);
}
static void stamp_page(range_t *r, uintptr_t p) {
    atomic_fetch_add_explicit(&g_dr_enter, 1, memory_order_acq_rel);
    stamp_page_raw(r, p);
    uintptr_t lo = r->base + (p << g_shift);
    dirty_ring_push(lo, lo + g_pg);
    atomic_fetch_add_explicit(&g_dr_exit, 1, memory_order_release);
}
// The caller has already changed the state from PROT to BUSY. 0 = done; else the errno: the page is still read-only, so it stays PROT (NONE is always writable) and the caller
// reports it as not released (a fault on it then reaches the crash handler, which says what it is, instead of re-executing the write forever)
static int unprotect_page(range_t *r, uintptr_t p) {
    if (mp(r->base + (p << g_shift), g_pg, PROT_READ | PROT_WRITE)) { atomic_store(&r->state[p], PG_PROT); return 1; }
    stamp_page(r, p);
    atomic_store(&r->state[p], PG_NONE);
    return 0;
}
// Unprotect one page of a range: if protected, unprotect and stamp it; if another thread is changing its protection, wait for it to finish and look again -- if the other side was setting read-only, the page is PROT after the wait and still has to be unprotected
// (an unprotect-before-write never reaches the fault handler, so it must be done here). Returns 1 = this page is managed by this module; 0 = it is not, the wait on BUSY timed out, or it could not be made writable
static int release_page(range_t *r, uintptr_t p, _Atomic uint64_t *count) {
    for (;;) {
        uint8_t st = PG_PROT;
        if (atomic_compare_exchange_strong(&r->state[p], &st, PG_BUSY)) { if (unprotect_page(r, p)) return 0; if (count) atomic_fetch_add(count, 1); return 1; }
        if (st != PG_BUSY) return atomic_load(&r->gen[p]) != 0;   // already NONE: just unprotected by another thread (the fault happened before the unprotect) -> re-execute; pages never protected are not ours
        if (!busy_wait(r, p)) return 0;
    }
}
static int release_pages(range_t *r, uintptr_t p, uintptr_t q, _Atomic uint64_t *count);
// A write fault releases the run of protected pages around the faulting page (up to g_frun pages each way, DM_DIRTY_FAULT_RUN_KB, default 1024), in one mprotect, not
// the page alone. Placed GPU memory is mapped by the kernel driver (/dev/kgsl-3d0), and its maps never merge again once split: a page made writable in the middle of a
// read-only stretch left two more maps. Kirby and the Forgotten Land overwrites hundreds of MiB of protected texture storage when it loads an area (60,864 write faults
// in about 10 s, 2026-11-13); page by page that passed vm.max_map_count (65,530) between two looks of the maps budget (vka_mem.c maps_tick, every 5 s), and from then on
// every mmap, mprotect and thread creation in the process failed with ENOMEM: an unprotect failed and the write crashed the game, placed maps failed, MapMemory stopped
// the host, Java could not start a thread. A whole run is one protection call's stretch (one texture's pages, nvn_dirty_protect), so releasing it splits nothing; the
// cap bounds what a write next to many textures stamps. The textures over the run upload again at their next use, as the pages the game is overwriting would anyway
static uintptr_t g_frun = 256, g_frun_anon = 16;   // placed KGSL (1024 KiB) vs anonymous (64 KiB) radius in pages
static _Atomic int g_high_maps;
void nvn_dirty_mark_placed(uintptr_t lo, uintptr_t hi, int placed) {
    if (hi <= lo) return;
    int n = atomic_load(&g_nr);
    for (int i = 0; i < n; i++) {
        range_t *r = rg(i);
        if (!live_at(i) || hi <= r->base || lo >= r->end) continue;
        if (placed > 0) {
            atomic_fetch_add_explicit(&r->placed, 1, memory_order_relaxed);
        } else {
            int cur = atomic_load_explicit(&r->placed, memory_order_relaxed);
            while (cur > 0 && !atomic_compare_exchange_weak_explicit(&r->placed, &cur, cur - 1, memory_order_relaxed, memory_order_relaxed)) {}
        }
    }
}
void nvn_dirty_set_high_maps(int high) {
    atomic_store_explicit(&g_high_maps, high ? 1 : 0, memory_order_relaxed);
}
static void fault_run(range_t *r, uintptr_t *p, uintptr_t *q) {
    uintptr_t rad = nvn_dirty_fault_run_pages(atomic_load_explicit(&r->placed, memory_order_relaxed),
                                              atomic_load_explicit(&g_high_maps, memory_order_relaxed),
                                              g_frun, g_frun_anon);
    size_t np = (r->end - r->base) >> g_shift; uintptr_t s = *p, e = *q;
    while (s > 0 && *p - s < rad && atomic_load(&r->state[s - 1]) == PG_PROT) s--;
    while (e + 1 < np && e - *q < rad && atomic_load(&r->state[e + 1]) == PG_PROT) e++;
    *p = s; *q = e;
}
static int on_fault(void *addr, int is_write, void *uc) {
    (void)uc;
    if (!is_write) return 0;
    uintptr_t a = (uintptr_t)addr;
    int claimed = 0;
    for (int tries = 0; tries < 1000; tries++) {
        uint64_t pdone = atomic_load(&g_prot_done);
        int ours = 0, n = atomic_load(&g_nr);
        for (int i = 0; i < n; i++)   // Every range sharing the page must be released: releasing only one leaves the other range's state at "protected", and later writes no longer fault and are missed
            { range_t *r = rg(i); if (live_at(i) && a >= r->base && a < r->end) {
                uintptr_t f = (a - r->base) >> g_shift, p = f, q = f;
                if (atomic_load(&r->state[f]) == PG_PROT) {   // (a page this range never protected releases nothing around it)
                    if (g_bmask) block_bounds(r, &p, &q);
                    fault_run(r, &p, &q);
                    ours |= release_pages(r, p, q, &g_faults);   // (the faulting page among them, in one mprotect with its run)
                }
                ours |= release_page(r, f, &g_faults); } }   // its state now: NONE (released above or by another thread) claims it; still PROT tries the page alone
        if (ours) {
            claimed = 1;
            if (atomic_load(&g_prot_begun) == pdone) return 1;
            continue;   // a concurrent protect ran during the scan and may have marked an earlier overlapping range PROT before our mp(RW) landed
        }
        return claimed;
    }
    return claimed;
}
// Unprotect pages p..q of a range with one mprotect per run of protected pages (a host write over a whole texture, e.g. WriteTexels, used to make one system call per 16 KB page:
// Link's Awakening, about 275 a frame). Pages another thread is changing are handled one by one after the run so far is finished, so no BUSY page is held while waiting
static int release_pages(range_t *r, uintptr_t p, uintptr_t q, _Atomic uint64_t *count) {
    uintptr_t run = 0; int open = 0, any = 0;
    for (uintptr_t i = p; i <= q + 1; i++) {
        uint8_t st = PG_PROT; int took = i <= q && atomic_compare_exchange_strong(&r->state[i], &st, PG_BUSY);
        if (took) { if (!open) { run = i; open = 1; } continue; }
        if (open) {
            if (mp(r->base + (run << g_shift), (i - run) << g_shift, PROT_READ | PROT_WRITE)) {
                // Linux changes protection mapping by mapping, so part of the run may have become writable: page by page, each page's state as it ends up
                for (uintptr_t k = run; k < i; k++) {
                    if (mp(r->base + (k << g_shift), g_pg, PROT_READ | PROT_WRITE)) { atomic_store(&r->state[k], PG_PROT); continue; }   // still read-only: the write faults and is reported
                    stamp_page(r, k); atomic_store(&r->state[k], PG_NONE); any = 1; if (count) atomic_fetch_add(count, 1);
                }
            } else {
                atomic_fetch_add_explicit(&g_dr_enter, 1, memory_order_acq_rel);
                for (uintptr_t k = run; k < i; k++) { stamp_page_raw(r, k); atomic_store(&r->state[k], PG_NONE); }
                dirty_ring_push(r->base + (run << g_shift), r->base + (i << g_shift));
                atomic_fetch_add_explicit(&g_dr_exit, 1, memory_order_release);
                any = 1;
                if (count) atomic_fetch_add(count, i - run);
            }
            open = 0;
        }
        if (i <= q && st == PG_BUSY) any |= release_page(r, i, count);   // another thread is changing it: wait, then unprotect it if it ended up protected
    }
    return any;
}
static void prep_write(void *addr, size_t len) {
    uintptr_t a = (uintptr_t)addr, e = a + len;
    if (!len || e < a) return;
    for (int tries = 0; tries < 1000; tries++) {
        uint64_t pdone = atomic_load(&g_prot_done);
        int n = atomic_load(&g_nr), released = 0;
        for (int i = 0; i < n; i++) {
            range_t *r = rg(i);
            if (!live_at(i) || e <= r->base || a >= r->end) continue;
            uintptr_t lo = a > r->base ? a : r->base, hi = e < r->end ? e : r->end;
            uintptr_t p = (lo - r->base) >> g_shift, q = (hi - 1 - r->base) >> g_shift;
            if (g_bmask) block_bounds(r, &p, &q);
            released |= release_pages(r, p, q, &g_preps);
        }
        if (!released || atomic_load(&g_prot_begun) == pdone) break;
    }
}

// For the crash report (a write fault no hook claimed): every range, live or retired, that covers the address, with the page's state, generation and whether it was ever
// protected. A read-only page that no live range holds as PROT is a protection nobody owns (Kirby, 2026-11-13: writes into placed pool memory left r--s)
static void explain(void *addr) {
    uintptr_t a = (uintptr_t)addr; int n = atomic_load(&g_nr), k = 0;
    for (int i = 0; i < n; i++) {
        range_t *r = rg(i);
        if (a < r->base || a >= r->end) continue;
        uintptr_t p = (a - r->base) >> g_shift; uint64_t g = r->gen ? atomic_load(&r->gen[p]) : 0;
        fprintf(stderr, "[dm] fault dirty: range %d %s pool %#lx (%#lx-%#lx): page state %d (0 none, 1 protected, 2 busy), generation %llu (clock %llu), ever protected %d\n",
                i, live_at(i) ? "live" : "retired", (unsigned long)r->mem, (unsigned long)r->base, (unsigned long)r->end, r->state ? atomic_load(&r->state[p]) : -1,
                (unsigned long long)g, (unsigned long long)atomic_load(&g_now), r->ever ? (int)atomic_load_explicit(&r->ever[p], memory_order_relaxed) : -1);
        if (++k >= 8) break;
    }
    fprintf(stderr, "[dm] fault dirty: %d ranges cover it; blocks of %zu KiB; mprotect failures %llu, the last errno %d (%s) on %#lx+%#zx to prot %d\n", k, g_bmask ? (size_t)(g_bmask + 1) >> 10 : 0,
            (unsigned long long)atomic_load(&g_mp_fail), atomic_load(&g_mp_errno), strerror(atomic_load(&g_mp_errno) > 0 ? atomic_load(&g_mp_errno) : 0),
            (unsigned long)atomic_load(&g_mp_fail_a), atomic_load(&g_mp_fail_n), atomic_load(&g_mp_fail_prot));
}
// Page geometry, the timebase and the hooks (page fault, host pre-write, crash explanation) are set when the host loads, on one thread before main: every pool registration,
// fault and host pre-write sees them complete. They were set by the first nvn_dirty_add_range behind a plain flag, published before the geometry and the hooks and with no lock:
// a pool registered on another thread at that moment could get zero geometry or return before the hooks existed, and a host write into guest memory (hle_fs.c reading a file on a
// game thread) read crash.c's hook table while it grew (upstream PR #2225). With no pool registered the hooks scan an empty table, so a game that never makes one pays nothing for them
__attribute__((constructor)) static void dirty_init(void) {
    g_pg = (uintptr_t)getpagesize(); g_shift = __builtin_ctzl(g_pg); plat_timebase(&g_tb);
    dm_fault_explain_register(explain); dm_fault_hook_register(on_fault); dm_guest_write_prep_register(prep_write);
}
// The switches are read at the first registration, not at load: the launcher's settings may reach the environment after the host library is loaded
static void dirty_env(void) {
    const char *e = getenv("DM_DIRTY_BLOCK_KB"); size_t kb = e ? strtoul(e, NULL, 0) : DIRTY_BLOCK_KB; size_t b = kb << 10;   // a power of two of at least a page, else by the page
    g_bwant = b > g_pg && !(b & (b - 1)) ? b - 1 : 0;
    e = getenv("DM_DIRTY_BLOCK_AT"); g_block_at = e ? strtoull(e, NULL, 0) : 8192;
    if (!g_block_at) g_bmask = g_bwant;
    e = getenv("DM_DIRTY_FAULT_RUN_KB"); { size_t kb2 = e ? strtoul(e, NULL, 0) : 1024; g_frun = (kb2 << 10) >> g_shift; }
    e = getenv("DM_DIRTY_FAULT_RUN_ANON_KB"); { size_t kb3 = e ? strtoul(e, NULL, 0) : 64; g_frun_anon = (kb3 << 10) >> g_shift; }
}
void nvn_dirty_add_range(const void *mem, size_t size) {
    static pthread_once_t env_once = PTHREAD_ONCE_INIT;
    pthread_once(&env_once, dirty_env);   // before the range is published (the release store of live), so a fault in it sees the block settings
    atomic_fetch_add(&g_adds_total, 1);
    uint64_t t_start = plat_abs_time();
    pthread_mutex_lock(&g_slot_mu);
    uint64_t t_locked = plat_abs_time();
    int n = atomic_load(&g_nr);
    int slot = -1;
    for (int i = 0; i < n; i++) if (!live_at(i)) { slot = i; break; }
    if (slot < 0) {
        if (n >= MAX_RANGE) {
            int expected = 0;
            if (atomic_compare_exchange_strong(&g_overflow_logged, &expected, 1)) LOG("[RED] dirty-page tracking ranges are full (%d), pool %p not tracked", MAX_RANGE, mem);
            pthread_mutex_unlock(&g_slot_mu); return;
        }
        slot = n;
        if (!atomic_load_explicit(&g_blk[n >> BLK_SHIFT], memory_order_acquire)) {   // published before g_nr counts the slot (the scans read g_nr first)
            range_t *b = calloc(BLK, sizeof *b); if (!b) die("dirty-page tracking range table allocation failed (block %d)", n >> BLK_SHIFT);
            atomic_store_explicit(&g_blk[n >> BLK_SHIFT], b, memory_order_release);
        }
    }
    atomic_fetch_add(&g_range_epoch, 1);   // odd while the registry changes: find_span's cached selections are dropped
    { int lv = atomic_fetch_add(&g_live, 1) + 1, pk = atomic_load(&g_live_peak); while (lv > pk && !atomic_compare_exchange_weak(&g_live_peak, &pk, lv)) {} }
    range_t *r = rg(slot);
    uintptr_t base = (uintptr_t)mem & ~(g_pg - 1), end = ((uintptr_t)mem + size + g_pg - 1) & ~(g_pg - 1);
    size_t np = (end - base) >> g_shift;
    _Atomic uint8_t *state = r->state, *ever = r->ever;
    _Atomic uint64_t *gen = r->gen, *sgen = r->sgen;
    size_t nb = (np + 15) >> 4;
    if (r->cap < np) {
        state = calloc(np, 1); gen = calloc(np, sizeof *gen); ever = calloc(np, 1);
        sgen = nb ? calloc(nb, sizeof *sgen) : NULL;
        if (!state || !gen || !ever) die("dirty-page table allocation failed (%zu pages)", np);
        // The old array is not freed: the signal handler may still have a very brief stale reader; leak = 9 bytes per page.
        r->cap = np;
    } else {
        memset((void *)state, 0, np); memset((void *)gen, 0, np * sizeof *gen); memset((void *)ever, 0, np);
        if (sgen && nb) memset((void *)sgen, 0, nb * sizeof *sgen);
    }
    r->base = base; r->end = end; r->mem = (uintptr_t)mem; r->state = state; r->gen = gen; r->sgen = sgen; r->ever = ever; r->prot_inflight = 0; atomic_store(&r->red, 0); atomic_store_explicit(&r->placed, 0, memory_order_relaxed);
    int shared = 0;
    for (int i = 0; i < n; i++) {
        if (i == slot || !live_at(i)) continue;
        range_t *c = rg(i);
        if (c->base < end && c->end > base) { c->shared_n++; shared++; }
    }
    r->shared_n = shared;
    atomic_store_explicit(&r->born, atomic_fetch_add(&g_now, 1) + 1, memory_order_relaxed); atomic_store_explicit(&r->rgen, 0, memory_order_relaxed); atomic_fetch_add(&g_now, 1);   // published by the release store of live below; stamps taken from now on are past it
    dirty_ring_invalidate();
    if (slot == n) atomic_store(&g_nr, n + 1);
    atomic_store_explicit(&r->live, 1, memory_order_release);
    atomic_fetch_add(&g_range_epoch, 1);
    pthread_mutex_unlock(&g_slot_mu);
    uint64_t dt_ns = dirty_ticks_to_ns(plat_abs_time() - t_start);
    if (dt_ns >= 30000000ull) {
        uint64_t wait_ns = dirty_ticks_to_ns(t_locked - t_start);
        LOG("dirty-page tracking: slow add_range %p+%#zx: %.1f ms (lock wait %.1f ms)", mem, size, dt_ns / 1e6, wait_ns / 1e6);
    }
}
// Pool destruction: wait for any in-flight protect or overlapping range hold, restore still-protected pages to writable, then mark invalid
void nvn_dirty_remove_range(const void *mem) {
    uint64_t t_start = plat_abs_time();
    pthread_mutex_lock(&g_slot_mu);
    uint64_t t_locked = plat_abs_time();
    range_t *r = NULL;
    uint64_t wait_ns = dirty_ticks_to_ns(t_locked - t_start);
    uintptr_t rb = 0, re = 0;
    for (;;) {
        r = NULL;
        int n = atomic_load(&g_nr);
        for (int i = 0; i < n && !r; i++) if (live_at(i) && rg(i)->mem == (uintptr_t)mem) r = rg(i);   // Match by the pool's exact start: an adjacent pool sharing a page may have the same rounded base
        if (!r) break;
        if (r->prot_inflight == 0 && !dirty_overlaps_table(g_holds, DIRTY_HOLD_MAX, r->base, r->end)) {
            rb = r->base; re = r->end;
            atomic_fetch_add(&g_range_epoch, 1); prep_write((void *)r->base, r->end - r->base);
            if (r->shared_n) {
                for (int i = 0; i < n; i++) {
                    range_t *c = rg(i);
                    if (c == r || !live_at(i)) continue;
                    if (c->base < re && c->end > rb) c->shared_n--;
                }
                r->shared_n = 0;
            }
            atomic_store_explicit(&r->live, 0, memory_order_release); atomic_fetch_sub(&g_live, 1); dirty_ring_invalidate(); atomic_fetch_add(&g_range_epoch, 1);
            pthread_cond_broadcast(&g_slot_cv);
            break;
        }
        uint64_t tw0 = plat_abs_time();
        pthread_cond_wait(&g_slot_cv, &g_slot_mu);
        wait_ns += dirty_ticks_to_ns(plat_abs_time() - tw0);
    }
    pthread_mutex_unlock(&g_slot_mu);
    uint64_t dt_ns = dirty_ticks_to_ns(plat_abs_time() - t_start);
    if (dt_ns >= 30000000ull) {
        LOG("dirty-page tracking: slow remove_range %p (%#lx-%#lx): %.1f ms (wait %.1f ms)", mem, (unsigned long)rb, (unsigned long)re, dt_ns / 1e6, wait_ns / 1e6);
    }
}
int nvn_dirty_tracked(const void *addr, size_t len) {
    return find_span((uintptr_t)addr, len) != NULL;
}
// The tracked range holding [addr, addr+len), as a handle a caller keeps (packaged textures: the scan over every range ran twice per texture lookup). NULL = untracked
const void *nvn_dirty_span(const void *addr, size_t len) { return len ? find_span((uintptr_t)addr, len) : NULL; }
// Set read-only: admit [alo, ahi) against g_holds[] under g_slot_mu, pin r->prot_inflight and g_prots[], then run PG_NONE->PG_BUSY, mprotect(), and busy_wait() outside g_slot_mu.
void nvn_dirty_protect(const void *addr, size_t len) {
    if (!addr || !len) return;
    uint64_t t_mu0 = plat_abs_time();
    pthread_mutex_lock(&g_slot_mu);
    t_prot_mu_ns += dirty_ticks_to_ns(plat_abs_time() - t_mu0);
    uintptr_t a = (uintptr_t)addr, bmask = 0, alo = 0, ahi = 0;
    range_t *r = find_span(a, len);
    if (!r) { pthread_mutex_unlock(&g_slot_mu); return; }
    int pslot = -1;
    for (;;) {
        bmask = atomic_load_explicit(&g_bmask, memory_order_acquire);
        dirty_align_range(a, len, bmask | (g_pg - 1), &alo, &ahi);
        if (!dirty_overlaps_table(g_holds, DIRTY_HOLD_MAX, alo, ahi)) {
            pslot = dirty_free_slot(g_prots, DIRTY_PROT_MAX);
            if (pslot >= 0) break;
        }
        uint64_t tw0 = plat_abs_time();
        pthread_cond_wait(&g_slot_cv, &g_slot_mu);
        t_prot_hold_ns += dirty_ticks_to_ns(plat_abs_time() - tw0);
        r = find_span(a, len);
        if (!r) { pthread_mutex_unlock(&g_slot_mu); return; }
    }
    uintptr_t p = (a - r->base) >> g_shift, q = (a + len - 1 - r->base) >> g_shift;
    if (bmask) block_bounds_mask(r, bmask, &p, &q);
    g_prots[pslot] = (dirty_iv){ alo, ahi, 1 };
    g_nprot++;
    // When r overlaps sibling live ranges (shared_n > 0), pin every live range covering [alo, ahi) so sibling ranges' shared host pages are marked PG_PROT together.
    enum { OV_STACK = 16 };
    range_t *ov_s[OV_STACK]; range_t **ov = ov_s; int nov = 1; ov[0] = r;
    r->prot_inflight++;
    if (r->shared_n) {
        int nr = atomic_load(&g_nr), cap = OV_STACK;
        for (int i = 0; i < nr; i++) {
            range_t *c = rg(i);
            if (c == r || !live_at(i) || c->end <= alo || c->base >= ahi) continue;
            if (nov == cap) {
                int ncap = cap * 2;
                range_t **grown = ov == ov_s ? malloc((size_t)ncap * sizeof *grown) : realloc(ov, (size_t)ncap * sizeof *grown);
                if (!grown) break;
                if (ov == ov_s) memcpy(grown, ov_s, (size_t)nov * sizeof *grown);
                ov = grown; cap = ncap;
            }
            c->prot_inflight++;
            ov[nov++] = c;
        }
    }
    pthread_mutex_unlock(&g_slot_mu);
    atomic_fetch_add(&g_prot_begun, 1);
    // Consecutive pages are merged into one mprotect; pages already PROT/BUSY break the run.
    // A BUSY page is waited out (with none of ours BUSY) and re-checked so no writable page is skipped.
    // Failed runs are rolled back to writable (GEN_UNPROT) so textures upload again instead of staying stale.
    uintptr_t run = 0, fa = 0; size_t fn = 0; int open = 0, fresh = 0, nfail = 0, ferr = 0, nstuck = 0, need_bmask_promote = 0;
    for (int oi = 0; oi < nov; oi++) {
        range_t *cr = ov[oi];
        uintptr_t cp, cq;
        if (oi == 0) { cp = p; cq = q; }
        else {
            uintptr_t clo = alo > cr->base ? alo : cr->base;
            uintptr_t chi = ahi < cr->end ? ahi : cr->end;
            if (clo >= chi) continue;
            cp = (clo - cr->base) >> g_shift; cq = (chi - 1 - cr->base) >> g_shift;
        }
        run = 0; open = 0; fresh = 0;
        for (uintptr_t i = cp; i <= cq + 1; i++) {
            uint8_t st = PG_NONE;
            int took = i <= cq && atomic_compare_exchange_strong(&cr->state[i], &st, PG_BUSY);
            if (took && atomic_exchange_explicit(&cr->ever[i], 1, memory_order_relaxed) == 0) {
                if (!fresh) {
                    fresh = 1;
                    uint64_t ev = atomic_fetch_add_explicit(&g_ever, 1, memory_order_relaxed) + 1;
                    if (ev == g_block_at && g_bwant) need_bmask_promote = 1;
                }
            } else fresh = 0;
            if (took && !open) { run = i; open = 1; }
            if (!took && open) {
                uintptr_t ra = cr->base + (run << g_shift); size_t rn = (i - run) << g_shift;
                uint64_t tm0 = plat_abs_time();
                int err = mp(ra, rn, PROT_READ);
                t_prot_mp_ns += dirty_ticks_to_ns(plat_abs_time() - tm0);
                if (!err) { for (uintptr_t k = run; k < i; k++) { if (atomic_load(&cr->gen[k]) == GEN_UNPROT) stamp_page(cr, k); atomic_store(&cr->state[k], PG_PROT); } }
                else {
                    atomic_fetch_add_explicit(&g_dr_enter, 1, memory_order_acq_rel);
                    int rerr = mp(ra, rn, PROT_READ | PROT_WRITE);
                    for (uintptr_t k = run; k < i; k++) {
                        int w = !rerr || !mp(cr->base + (k << g_shift), g_pg, PROT_READ | PROT_WRITE);
                        sgen_raise(cr, k, GEN_UNPROT);
                        atomic_store_explicit(&cr->gen[k], GEN_UNPROT, memory_order_release);
                        atomic_store(&cr->state[k], w ? PG_NONE : PG_PROT); nstuck += !w;
                    }
                    dirty_ring_push(ra, ra + rn);
                    atomic_fetch_add_explicit(&g_now, 1, memory_order_release);
                    atomic_fetch_add_explicit(&g_dr_exit, 1, memory_order_release);
                    if (!nfail++) { fa = ra; fn = rn; ferr = err; }
                }
                open = 0;
            }
            if (!took && i <= cq && st == PG_BUSY && busy_wait_timed(cr, i, 1)) i--;   // this page again
        }
    }
    atomic_fetch_add(&g_prot_done, 1);
    int red = nfail && !atomic_exchange(&r->red, 1); uintptr_t rb = r->base, re = r->end, rm = r->mem;
    uint64_t t_mu1 = plat_abs_time();
    pthread_mutex_lock(&g_slot_mu);
    t_prot_mu_ns += dirty_ticks_to_ns(plat_abs_time() - t_mu1);
    if (need_bmask_promote && g_bwant && atomic_load_explicit(&g_bmask, memory_order_relaxed) != g_bwant) g_bmask_pending = 1;
    for (int oi = 0; oi < nov; oi++) ov[oi]->prot_inflight--;
    if (ov != ov_s) free(ov);
    g_prots[pslot].active = 0;
    g_nprot--;
    int did_promote = dirty_maybe_promote_bmask_locked();
    uint64_t ever_snap = atomic_load_explicit(&g_ever, memory_order_relaxed);
    size_t bwant_kb = (size_t)((g_bwant + 1) >> 10);
    pthread_cond_broadcast(&g_slot_cv);
    pthread_mutex_unlock(&g_slot_mu);
    if (did_promote) LOG("dirty-page tracking: %llu regions protected so far, from now on in blocks of %zu KiB", (unsigned long long)ever_snap, bwant_kb);
    if (red) {
        long maps = -1, maxc = -1;
#if defined(__linux__)
        {   // the process's mappings and their limit: each protection splits a mapping, and past vm.max_map_count mprotect answers ENOMEM
            FILE *f = fopen("/proc/self/maps", "re"); if (f) { int c; maps = 0; while ((c = getc(f)) != EOF) maps += c == '\n'; fclose(f); }
            f = fopen("/proc/sys/vm/max_map_count", "re"); if (f) { if (fscanf(f, "%ld", &maxc) != 1) maxc = -1; fclose(f); }
        }
#endif
        LOG("[RED] dirty-page tracking: mprotect(read-only) of %#lx+%#zx failed (errno %d: %s; %d runs in this call, %llu mprotect failures so far) in pool %#lx (range %#lx-%#lx); "
            "process mappings %ld, vm.max_map_count %ld: those pages stay writable and their textures upload again at every check%s",
            (unsigned long)fa, fn, ferr, strerror(ferr > 0 ? ferr : 0), nfail, (unsigned long long)atomic_load(&g_mp_fail), (unsigned long)rm, (unsigned long)rb, (unsigned long)re, maps, maxc,
            nstuck ? "; some could not be made writable again and stay protected (their first write faults and unprotects them)" : "");
    }
}
// A swap of guest pages under the tracker (the Vulkan replay placing a pool whose textures it already tracks, vka_mem.c place): the swap reads the range's protections,
// copies the pages and puts the protections back on the new ones, so a page this module protected or unprotected meanwhile would come out with the wrong protection for
// its state (read-only and NONE: a writer spins forever; writable and PROT: its writes are missed). So the swap holds the tracker: every protected page of the range is
// released first, as a host write would (stamped: its textures upload again), and g_slot_mu stays held, so nvn_dirty_protect waits until the swap ends. With no page of
// the range protected, the fault and pre-write paths change nothing there. The holder must not wait for anything that waits on nvn_dirty_protect's callers
// Coarser blocks from now on (the Vulkan replay's memory maps budget, vka_mem.c maps_tick): a power of two of at least a page; the block size only grows. Blocks start at
// once whatever DM_DIRTY_BLOCK_AT says. A boundary of the coarser block is also one of every finer block, so no split made before lies where the new blocks would not
// have made one: from here on new splits land only on the coarse boundaries. Pages already protected stay as they are; the next protection or release of a block takes
// the whole coarse block. Returns the block size in force (0 = by the page: the tracker has not started)
size_t nvn_dirty_block_at_least(size_t bytes) {
    pthread_mutex_lock(&g_slot_mu);
    size_t cur = g_bmask ? (size_t)g_bmask + 1 : 0;
    int grew = 0; uint64_t ever_snap = 0;
    if (g_pg && bytes > cur && bytes > g_pg && !(bytes & (bytes - 1))) {
        while (g_nhold > 0 || g_nprot > 0) pthread_cond_wait(&g_slot_cv, &g_slot_mu);
        cur = g_bmask ? (size_t)g_bmask + 1 : 0;
        if (bytes > cur) {
            g_bwant = bytes - 1;
            atomic_store_explicit(&g_bmask, (uintptr_t)(bytes - 1), memory_order_release);
            g_bmask_pending = 0;
            cur = bytes; grew = 1; ever_snap = atomic_load_explicit(&g_ever, memory_order_relaxed);
        }
    }
    pthread_mutex_unlock(&g_slot_mu);
    if (grew) LOG("dirty-page tracking: in blocks of %zu KiB from now on (%llu regions protected so far)", bytes >> 10, (unsigned long long)ever_snap);
    return cur;
}
size_t nvn_dirty_block_bytes(void) { uintptr_t m = atomic_load(&g_bmask); return m ? (size_t)m + 1 : 0; }
int nvn_dirty_hold(const void *addr, size_t len) {
    if (!g_pg || !addr || !len) return -1;
    uintptr_t a = (uintptr_t)addr, hlo = 0, hhi = 0;
    int slot = -1;
    pthread_mutex_lock(&g_slot_mu);
    for (;;) {
        uintptr_t bmask = atomic_load_explicit(&g_bmask, memory_order_acquire);
        dirty_align_range(a, len, bmask | (g_pg - 1), &hlo, &hhi);
        if (!dirty_overlaps_table(g_prots, DIRTY_PROT_MAX, hlo, hhi)) {
            slot = dirty_free_slot(g_holds, DIRTY_HOLD_MAX);
            if (slot >= 0) break;
        }
        pthread_cond_wait(&g_slot_cv, &g_slot_mu);
    }
    g_holds[slot] = (dirty_iv){ hlo, hhi, 1 };
    g_nhold++;
    pthread_mutex_unlock(&g_slot_mu);
    // Safe outside g_slot_mu: g_holds[slot] blocks overlapping nvn_dirty_protect() and nvn_dirty_remove_range(),
    // and keeps g_bmask constant while g_nhold > 0. No log line here (vka_mem.c:528).
    prep_write((void *)hlo, hhi - hlo);
    return slot;
}
void nvn_dirty_unhold(int token) {
    if (token < 0 || token >= DIRTY_HOLD_MAX) return;
    pthread_mutex_lock(&g_slot_mu);
    if (g_holds[token].active) {
        g_holds[token].active = 0;
        g_nhold--;
        dirty_maybe_promote_bmask_locked();
        pthread_cond_broadcast(&g_slot_cv);
    }
    pthread_mutex_unlock(&g_slot_mu);
}
void nvn_dirty_prot_tls_read(uint64_t *mu_wait_ns, uint64_t *hold_wait_ns, uint64_t *busy_wait_ns, uint64_t *mp_ns) {
    if (mu_wait_ns) *mu_wait_ns = t_prot_mu_ns;
    if (hold_wait_ns) *hold_wait_ns = t_prot_hold_ns;
    if (busy_wait_ns) *busy_wait_ns = t_prot_busy_ns;
    if (mp_ns) *mp_ns = t_prot_mp_ns;
}
void nvn_dirty_release_all(void) {
    pthread_mutex_lock(&g_slot_mu);
    while (g_nhold > 0 || g_nprot > 0) pthread_cond_wait(&g_slot_cv, &g_slot_mu);
    int n = atomic_load(&g_nr);
    for (int i = 0; i < n; i++) {
        if (!live_at(i)) continue;
        range_t *r = rg(i);
        size_t np = (r->end - r->base) >> g_shift;
        if (np > 0) release_pages(r, 0, np - 1, NULL);
    }
    pthread_mutex_unlock(&g_slot_mu);
}
uint64_t nvn_dirty_now(void) { return atomic_load(&g_now); }
void nvn_dirty_cursor_snap(nvn_dirty_cursor *c) {
    uint64_t ex1 = atomic_load_explicit(&g_dr_exit, memory_order_acquire);
    uint64_t en1 = atomic_load_explicit(&g_dr_enter, memory_order_acquire);
    uint64_t ep1 = atomic_load_explicit(&g_dr_epoch, memory_order_acquire);
    uint64_t head = atomic_load_explicit(&g_dr_head, memory_order_acquire);
    uint64_t now = atomic_load_explicit(&g_now, memory_order_acquire);
    uint64_t ep2 = atomic_load_explicit(&g_dr_epoch, memory_order_acquire);
    uint64_t en2 = atomic_load_explicit(&g_dr_enter, memory_order_acquire);
    c->now = now;
    c->head = head;
    c->epoch = ep1;
    c->valid = (en1 == ex1 && en2 == en1 && ep1 == ep2);
}
int nvn_dirty_ranges_since(const nvn_dirty_cursor *since, nvn_dirty_cursor *now_out, nvn_dirty_range *out, int cap) {
    nvn_dirty_cursor_snap(now_out);
    if (!since || !since->valid || !now_out->valid || since->epoch != now_out->epoch) return -1;
    if (since->now == now_out->now) return 0;
    if (now_out->head < since->head) return -1;
    uint64_t diff = now_out->head - since->head;
    if (!diff || diff > (uint64_t)DIRTY_RING_CAP || diff > (uint64_t)cap) return -1;
    int n = 0;
    for (uint64_t k = since->head; k < now_out->head; k++) {
        const dirty_ring_ent *e = &g_dr_ring[k & DIRTY_RING_MASK];
        uint64_t expect = k * 2u + 2u;
        uint64_t s1 = atomic_load_explicit(&e->seq, memory_order_acquire);
        if (s1 != expect) return -1;
        uintptr_t lo = atomic_load_explicit(&e->lo, memory_order_relaxed);
        uintptr_t hi = atomic_load_explicit(&e->hi, memory_order_relaxed);
        uint64_t s2 = atomic_load_explicit(&e->seq, memory_order_acquire);
        if (s2 != expect) return -1;
        out[n++] = (nvn_dirty_range){lo, hi};
    }
    if (atomic_load_explicit(&g_dr_epoch, memory_order_acquire) != now_out->epoch) return -1;
    return n;
}
int nvn_dirty_since_span(const void *span, const void *addr, size_t len, uint64_t stamp) {
    if (!len) return 0;
    range_t *r = (range_t *)span; uintptr_t a0 = (uintptr_t)addr;   // the kept handle still holds the span (a slot reused by another pool over the same memory holds it too, and a stamp older than that pool's registration then counts as written: born): no scan
    if (!r || !atomic_load_explicit(&r->live, memory_order_acquire) || a0 < r->base || a0 + len > r->end) r = find_span(a0, len);
    if (!r) return 1;   // When untracked, conservatively treat as dirty: better to upload more than to show stale content
    if (stamp < atomic_load_explicit(&r->born, memory_order_relaxed)) return 1;   // checked before this pool was registered over the memory: what was written there in between left no generation (born)
    if (atomic_load_explicit(&r->rgen, memory_order_acquire) <= stamp) return 0;   // no page in this range was stamped past stamp: the whole span is provably clean
    _Atomic uint64_t *gen = r->gen, *sgen = r->sgen;
    uintptr_t a = (uintptr_t)addr, p = (a - r->base) >> g_shift, q = (a + len - 1 - r->base) >> g_shift;
    for (uintptr_t i = p; i <= q; ) {
        uintptr_t bend = (((i >> 4) + 1) << 4) - 1;
        if (bend > q) bend = q;
        if (sgen && atomic_load_explicit(&sgen[i >> 4], memory_order_acquire) <= stamp) { i = bend + 1; continue; }
        for (; i <= bend; i++) if (atomic_load_explicit(&gen[i], memory_order_acquire) > stamp) return 1;   // The generation of the last write before upload is <= the stamp; any later write must be > the stamp
    }
    return 0;
}
// 1 only if every page of [addr, addr+len) is strictly PG_PROT through the kept handle (the gw unchanged-skip's
// stamp-protect-read fast path, vka_tex.c: the caller has just taken its stamp, so a CPU write from here on
// faults on the PROT pages and stamps past it; a page a write already released is PG_NONE and the caller
// re-protects in full). The handle is validated exactly as nvn_dirty_since_span validates it (live, bounds)
// but with NO find_span fallback: an invalid or missing handle is simply "not known protected" (0), and the
// caller's nvn_dirty_protect re-resolves and protects. Atomic acquire loads only: no mutex, no scan, no CAS.
// A slot being re-registered under the same memory reads either the old range (bounds/state consistent) or
// the new one (state zeroed at registration, so its pages read PG_NONE -> 0): the safe direction either way.
int nvn_dirty_span_all_protected(const void *span, const void *addr, size_t len) {
    if (!len) return 0;
    range_t *r = (range_t *)span; uintptr_t a0 = (uintptr_t)addr;
    if (!r || !atomic_load_explicit(&r->live, memory_order_acquire)) return 0;
    uintptr_t base = r->base, end = r->end;   // snapshotted once (after the live acquire): no torn re-reads of the bounds below
    if (a0 < base || a0 > end || len > end - a0) return 0;   // overflow-safe containment: a0+len is never formed
    _Atomic uint8_t *state = r->state;
    if (!state) return 0;
    uintptr_t p = (a0 - base) >> g_shift, q = (a0 + len - 1 - base) >> g_shift;
    for (uintptr_t i = p; i <= q; i++) if (atomic_load_explicit(&state[i], memory_order_acquire) != PG_PROT) return 0;
    return 1;
}
// The written part of [addr, addr+len) since stamp, by pages: [*lo, *hi) as offsets from addr (clipped to the span). 0 = nothing written; untracked = all of it
int nvn_dirty_bounds_since(const void *span, const void *addr, size_t len, uint64_t stamp, size_t *lo, size_t *hi) {
    *lo = 0; *hi = len;
    if (!len) return 0;
    range_t *r = (range_t *)span; uintptr_t a = (uintptr_t)addr;
    if (!r || !atomic_load_explicit(&r->live, memory_order_acquire) || a < r->base || a + len > r->end) r = find_span(a, len);
    if (!r) return 1;
    if (stamp < atomic_load_explicit(&r->born, memory_order_relaxed)) return 1;   // all of it: checked before this pool was registered over the memory (born)
    if (atomic_load_explicit(&r->rgen, memory_order_acquire) <= stamp) return 0;   // no page past stamp: nothing written
    _Atomic uint64_t *gen = r->gen, *sgen = r->sgen;
    uintptr_t p = (a - r->base) >> g_shift, q = (a + len - 1 - r->base) >> g_shift, f = UINTPTR_MAX, l = 0;
    for (uintptr_t i = p; i <= q; ) {
        uintptr_t bend = (((i >> 4) + 1) << 4) - 1;
        if (bend > q) bend = q;
        if (sgen && atomic_load_explicit(&sgen[i >> 4], memory_order_acquire) <= stamp) { i = bend + 1; continue; }
        for (; i <= bend; i++) if (atomic_load_explicit(&gen[i], memory_order_acquire) > stamp) { f = i; break; }
        if (f != UINTPTR_MAX) break;
    }
    if (f == UINTPTR_MAX) return 0;
    l = f;
    for (uintptr_t i = q; i >= f; ) {
        uintptr_t bstart = i & ~(uintptr_t)15;
        if (bstart < f) bstart = f;
        if (sgen && atomic_load_explicit(&sgen[i >> 4], memory_order_acquire) <= stamp) {
            if (bstart == f) break;
            i = bstart - 1;
            continue;
        }
        int hit = 0;
        for (uintptr_t k = i; ; k--) {
            if (atomic_load_explicit(&gen[k], memory_order_acquire) > stamp) { l = k; hit = 1; break; }
            if (k == bstart) break;
        }
        if (hit || bstart == f) break;
        i = bstart - 1;
    }
    uintptr_t b0 = r->base + (f << g_shift), b1 = r->base + ((l + 1) << g_shift);
    *lo = b0 > a ? b0 - a : 0; *hi = b1 - a < len ? b1 - a : len;
    return 1;
}
void nvn_dirty_debug(const void *span, const void *addr, size_t len, uint64_t stamp, char *out, size_t n) {   // diagnostics (DM_VK_NANSCAN): the kept range, the range now, page states and generations
    range_t *k = (range_t *)span, *r = find_span((uintptr_t)addr, len);
    int live = k && atomic_load(&k->live), np = 0, nn = 0, nb = 0, nl = 0; uint64_t mg = 0;
    if (r) { uintptr_t a = (uintptr_t)addr, p = (a - r->base) >> g_shift, q = (a + len - 1 - r->base) >> g_shift;
        for (uintptr_t i = p; i <= q; i++) { uint8_t st = atomic_load(&r->state[i]); np += st == PG_PROT; nn += st == PG_NONE; nb += st == PG_BUSY; uint64_t g = atomic_load(&r->gen[i]); if (g > mg) mg = g; nl++; } }
    int nu = 0; if (r) { uintptr_t a = (uintptr_t)addr, p = (a - r->base) >> g_shift, q = (a + len - 1 - r->base) >> g_shift; for (uintptr_t i = p; i <= q; i++) nu += atomic_load(&r->gen[i]) == GEN_UNPROT; }
    size_t o0 = (size_t)snprintf(out, n, "mprotect failures %llu (errno %d, last %#lx+%#zx prot %d); %d pages whose protection failed; ", (unsigned long long)atomic_load(&g_mp_fail), atomic_load(&g_mp_errno),
                                 (unsigned long)atomic_load(&g_mp_fail_a), (size_t)atomic_load(&g_mp_fail_n), atomic_load(&g_mp_fail_prot), nu);
    if (o0 >= n) return;
    out += o0; n -= o0;
    snprintf(out, n, "kept range %p (%s, %#lx-%#lx), range now %p (%#lx-%#lx, base mem %#lx); %d pages: %d protected, %d writable, %d busy; newest page generation %llu, stamp %llu, clock %llu",
             span, live ? "live" : "dead", k ? (unsigned long)k->base : 0ul, k ? (unsigned long)k->end : 0ul, (void *)r, r ? (unsigned long)r->base : 0ul, r ? (unsigned long)r->end : 0ul, r ? (unsigned long)r->mem : 0ul,
             nl, np, nn, nb, (unsigned long long)mg, (unsigned long long)stamp, (unsigned long long)atomic_load(&g_now));
}
int nvn_dirty_since(const void *addr, size_t len, uint64_t stamp) { return nvn_dirty_since_span(NULL, addr, len, stamp); }
void nvn_dirty_slot_stats(int *live, int *used_slots, uint64_t *adds_total) {
    int n = atomic_load(&g_nr), active = 0;
    for (int i = 0; i < n; i++) active += live_at(i) != 0;
    *live = active; *used_slots = n; *adds_total = atomic_load(&g_adds_total);
}
void nvn_dirty_stats(uint64_t *faults, uint64_t *preps) { *faults = atomic_load(&g_faults); *preps = atomic_load(&g_preps); }
void nvn_dirty_mp_fail(uint64_t *fails, int *err) { *fails = atomic_load(&g_mp_fail); *err = atomic_load(&g_mp_errno); }
void nvn_dirty_mp_stats(uint64_t *calls, uint64_t *pages, uint64_t *ns) {
    static plat_timebase_t tb; if (!tb.denom) plat_timebase(&tb);
    if (calls) *calls = atomic_load(&g_mp_calls);
    if (pages) *pages = atomic_load(&g_mp_pages);
    if (ns) *ns = atomic_load(&g_mp_ticks) * tb.numer / tb.denom;
}
