// Write-protect dirty-page tracking for guest memory (nvn_dirty.c)
#pragma once
#include <stddef.h>
#include <stdint.h>

void nvn_dirty_add_range(const void *mem, size_t size);           // Register a memory pool as a tracked range (the page-fault hook and the host pre-write hook are registered when the host loads)
void nvn_dirty_stat(int *live, int *peak, int *cap);                // number of registered memory pools, peak, tracking table capacity (for the memory readout line)
void nvn_dirty_remove_range(const void *mem);                     // Pool destruction: restore protected pages to writable and mark invalid
int nvn_dirty_tracked(const void *addr, size_t len);
void nvn_dirty_protect(const void *addr, size_t len);              // Set the covered pages read-only
int nvn_dirty_hold(const void *addr, size_t len);                  // Unprotect (and stamp) every protected page of [addr, addr+len) and block overlapping protects until nvn_dirty_unhold(token) (-1 = no-op)
void nvn_dirty_unhold(int token);                                  // Release the range hold token returned by nvn_dirty_hold
void nvn_dirty_prot_tls_read(uint64_t *mu_wait_ns, uint64_t *hold_wait_ns, uint64_t *busy_wait_ns, uint64_t *mp_ns); // Per-thread cumulative nvn_dirty_protect() breakdown (ns)
void nvn_dirty_release_all(void);                                  // Unprotect all pages of all live ranges back to PROT_READ | PROT_WRITE (allows OS to merge split VMAs)
size_t nvn_dirty_block_at_least(size_t bytes);                     // Protection changes in blocks of at least bytes from now on (a power of two; only grows); the block size in force
size_t nvn_dirty_block_bytes(void);                                // The block size in force (0 = by the page)
uint64_t nvn_dirty_now(void);                                      // Current generation: take the content's stamp before nvn_dirty_protect and before reading it
// Lock-free dirty-range summary ring: collects byte ranges [lo, hi) dirtied between cursor snapshots so callers
// (vka_tex_prepare) can skip images that cannot overlap any dirty write. Returns range count (0..cap) on exact
// success, or -1 if the ring overflowed, a pool was added/removed, or a writer was in flight (caller must fall back to full scan).
typedef struct { uintptr_t lo, hi; } nvn_dirty_range;
typedef struct { uint64_t now, head, epoch; int valid; } nvn_dirty_cursor;
void nvn_dirty_cursor_snap(nvn_dirty_cursor *c);
int nvn_dirty_ranges_since(const nvn_dirty_cursor *since, nvn_dirty_cursor *now_out, nvn_dirty_range *out, int cap);
int nvn_dirty_since(const void *addr, size_t len, uint64_t stamp); // Covered pages were written after the stamp -> 1
const void *nvn_dirty_span(const void *addr, size_t len);          // The tracked range holding the span (a handle to keep; NULL = untracked)
int nvn_dirty_since_span(const void *span, const void *addr, size_t len, uint64_t stamp);   // nvn_dirty_since through a kept handle (rechecked, scanned again only if it no longer holds the span)
int nvn_dirty_span_all_protected(const void *span, const void *addr, size_t len);   // 1 only if every page of [addr, addr+len) is strictly PG_PROT through the kept handle (lockless: no mutex, no scan, no CAS; any invalid/missing handle or non-PROT page -> 0, caller falls back to nvn_dirty_protect)
int nvn_dirty_bounds_since(const void *span, const void *addr, size_t len, uint64_t stamp, size_t *lo, size_t *hi);   // the written byte range [lo, hi) since stamp, by pages; 0 = none
void nvn_dirty_stats(uint64_t *faults, uint64_t *preps);           // Cumulative: number of page faults triggered by game writes, number of pages unprotected before host writes
void nvn_dirty_mark_placed(uintptr_t lo, uintptr_t hi, int placed); // Track whether [lo, hi) overlaps placed KGSL memory (uses full DM_DIRTY_FAULT_RUN_KB radius)
void nvn_dirty_set_high_maps(int high);                             // Safety guard: force full DM_DIRTY_FAULT_RUN_KB radius when process maps approach vm.max_map_count
static inline uintptr_t nvn_dirty_fault_run_pages(int placed, int high_maps, uintptr_t frun_placed, uintptr_t frun_anon) {
    if (placed > 0 || high_maps || !frun_anon) return frun_placed;
    return frun_anon < frun_placed ? frun_anon : frun_placed;
}
void nvn_dirty_mp_stats(uint64_t *calls, uint64_t *pages, uint64_t *ns);   // Cumulative: this module's mprotect call count, pages covered, time spent
void nvn_dirty_mp_fail(uint64_t *fails, int *err);                 // Cumulative: failed mprotect calls of this module, and the last one's errno
void nvn_dirty_slot_stats(int *live, int *used_slots, uint64_t *adds_total); // Currently live slots, slot table high-water mark, total number of registrations
void nvn_dirty_debug(const void *span, const void *addr, size_t len, uint64_t stamp, char *out, size_t n);   // diagnostics: the range and page states behind a span
