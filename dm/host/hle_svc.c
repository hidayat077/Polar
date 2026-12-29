// Horizon kernel system calls (triggered by the SDK runtime once the SDK is loaded). Only what the P1 boot chain needs is implemented: memory layout + heap + query + debug output + timing.
// Register convention: inputs w1.. / outputs w0=Result, x1=value (GetInfo / SetHeapSize), consistent with the public Horizon ABI.
#include "dm.h"
#include <sys/mman.h>
#include "plat/plat_guestmap.h"
#include <errno.h>
#include <unistd.h>
#include <unistd.h>
#include <sched.h>
#include <time.h>
#include <stdatomic.h>
#include <sys/uio.h>
#if defined(__APPLE__)
#include <mach/mach.h>
#endif

// Reserve one whole block of guest address space, partitioned the Horizon way (address values are the real addresses returned by the host's mmap).
// It only takes address space, not memory.
// Size 5 GB: the game needs the first 1 GB (alias region, stacks) + one whole heap block (application memory pool of 3285 MiB, see APP_POOL below),
// about 4.2 GB in total; on iOS without the "extended virtual addressing" entitlement a single reservation can be at most 6 GB
// (read on a real device: 6 GB succeeds, 7 GB fails), so it cannot be made any wider --
// with an 8 GB reservation, builds from developer accounts that cannot sign that entitlement (free accounts) would exit at this step.
#define RESERVE DM_GAME_MEM_RESERVE   // SMBW: the heap needs only 1.47 GB, so the block stays at 5 GB (the total proven on a real device; a single 6 GB block can be reserved, but Metal etc. still need address space)
static uint8_t *g_as;              // ASLR region base = the whole block
static size_t g_reserve;           // its size: RESERVE, or more with a DM_ALIAS_SIZE alias region (or the Android default floor / extra heap for an expanded pool, mem_init_once)
static uint8_t *g_heap; static _Atomic size_t g_heap_cur; static size_t g_heap_cap;
// The address range lies entirely within the currently opened (readable and writable) part of the guest heap: such reads need no kernel trap to check, memcpy directly (used where guest memory is read every tick, such as diag.c tk_rd)
int dm_guest_heap_readable(uint64_t a, size_t n) { uint64_t b = (uint64_t)(uintptr_t)g_heap; size_t cur = g_heap_cur; return g_heap && a >= b && n <= cur && a - b <= cur - n; }
// The opened heap span for callers that address guest memory by region (hle_cheats.c region 1, like dmnt's heap extents): the
// reservation's base (guest address) and the length the game has actually opened with SetHeapSize right now, which grows and
// shrinks with it; both 0 until the game's first SetHeapSize. There is no lock: the caller uses the pair only to bounds-check and
// restarts the check on each access, so a concurrent resize can at worst give it an answer about the span a moment ago
void dm_guest_heap_range(uint64_t *base, size_t *open_len) {
    if (base) *base = (uint64_t)(uintptr_t)g_heap;
    if (open_len) *open_len = g_heap ? atomic_load(&g_heap_cur) : 0;
}
static uint8_t *g_alias; static size_t g_alias_cap;
// The alias region as mem_init_once partitions it (guest addresses): base + cap; 0 / 0 before mem_init. No lock: set once in mem_init_once before any caller.
// Runtime replacement for reading the profile's DM_GAME_MEM_ALIAS: the region can be wider than the profile (DM_ALIAS_SIZE, the Android default floor, or auto-expansion when app_pool() exceeds DM_GAME_APP_POOL).
void dm_guest_alias_range(uint64_t *base, size_t *cap) {
    if (base) *base = (uint64_t)(uintptr_t)g_alias;
    if (cap) *cap = g_alias_cap;
}
static _Atomic uint64_t *g_alias_bits;   // alias region page bitmap (alias_pages)
static uint64_t *g_alias_exposed;   // one bit per host page ever opened; protected by g_map_lock
static uint8_t *g_stack; static size_t g_stack_cap;
// The address lies in the guest address block (every guest thread stack is here: the game's own heap or the stack region); the big-stack entry (hle_bigstack.c) uses it to decide whether to switch stacks
int dm_guest_as_contains(uintptr_t a) { uintptr_t b = (uintptr_t)g_as; return g_as && a >= b && a - b < g_reserve; }

// Guest RAM the graphics layer may back with GPU memory (dm/gfx/vk_android, placed Vulkan memory at the guest addresses): the regions whose pages are opened and given back here,
// each page range before it is opened, and the give-back (1 = done there). No-ops on the Apple builds
__attribute__((weak)) void dm_gfx_guest_region(void *base, size_t size, const char *name) { (void)base; (void)size; (void)name; }
__attribute__((weak)) void dm_gfx_guest_open(void *lo, size_t n) { (void)lo; (void)n; }
__attribute__((weak)) int dm_gfx_guest_release(uintptr_t lo, uintptr_t hi) { (void)lo; (void)hi; return 0; }
static void *alias_windows_thread(void *arg);
static void *regions_thread(void *arg);
uint64_t app_pool(void);   // defined below; called in mem_init_once before g_as (see there for init-order safety)
// Dynamic alias sizing (mem_init_once): when app_pool() exceeds the profile's static DM_GAME_APP_POOL, the alias region is grown so the extra
// pool does not starve address-region allocation, and the heap region is grown by the pool delta (mem_init_once) so a SetHeapSize of
// pool - used fits it. Only ever grows `alias`; never shrinks below DM_GAME_MEM_ALIAS.
#define ALIAS_EXPAND_MIN UINT64_C(0x200000000)   // 8 GiB: floor for an auto-expanded alias region
#define ALIAS_EXPAND_MAX UINT64_C(0x400000000)   // 16 GiB: safe upper bound
#define ALIAS_ALIGN UINT64_C(0x200000)           // 2 MiB: matches GUEST_ALIGN (plat_android.c); a multiple of 4 KiB and 16 KiB host pages
#define ANDROID_GUEST_VA_END (UINT64_C(1) << 39)    // plat_android.c GUEST_VA_END
#define ANDROID_GUEST_VA_MARGIN (UINT64_C(1) << 30) // keep the whole block comfortably below ANDROID_GUEST_VA_END
#define ALIAS_FLOOR_ANDROID UINT64_C(0x1000000000)  // 64 GiB: the Switch's alias region ("On hardware the alias region is 64 GB", docs/reference/memory.md), the Android default floor when DM_ALIAS_SIZE is not set
static size_t alias_auto_expand(uint64_t base_alias, uint64_t pool) {
    // pool > DM_GAME_APP_POOL (caller checked). delta extra pool -> 2x delta extra alias VA, on top of the profile's alias.
    uint64_t delta = pool - (uint64_t)DM_GAME_APP_POOL;
    uint64_t target;
    if (delta > (UINT64_MAX - base_alias) / 2) target = ALIAS_EXPAND_MAX;   // guard against overflow
    else target = base_alias + 2 * delta;
    if (target < ALIAS_EXPAND_MIN) target = ALIAS_EXPAND_MIN;               // clamp to at least 8 GiB
    if (target > ALIAS_EXPAND_MAX) target = ALIAS_EXPAND_MAX;               // saturate (also keeps align-up in range)
    target = (target + (ALIAS_ALIGN - 1)) & ~(ALIAS_ALIGN - 1);             // align up to 2 MiB
    if (target > ALIAS_EXPAND_MAX) target = ALIAS_EXPAND_MAX;               // cap at 16 GiB
    if (target <= base_alias) return (size_t)base_alias;                    // only increase; never shrink below DM_GAME_MEM_ALIAS
    LOG("[mem] alias region expanded %.2f GB -> %.2f GB (app pool %.2f GB)", base_alias / 1073741824.0, target / 1073741824.0, pool / 1073741824.0);
    return (size_t)target;
}
// The alias region Android reserves when DM_ALIAS_SIZE is not set: at least the profile's, raised to the Switch's 64 GiB where the 39-bit guard below leaves
// room for the whole block beside it (the rest of the profile's block: front pad, stacks, heap cap including any extra heap for an expanded pool). Clamped to that
// room and never below the profile's alias; the reserve itself may still fail on a narrow-VA kernel, and mem_init_once then falls back to the
// pre-floor alias. Only VA is reserved here (bitmap cost at 64 GiB: a few MiB, mem_init_once below); commits stay bounded by app_pool.
// Defined on every platform so the sizing is unit-tested (t_svc_memory.c alias probe); applied only under __ANDROID__ (an iPhone has no room for a
// 64 GiB block beside Metal, a Mac host keeps the profile's alias for its measuring runs).
static __attribute__((unused)) size_t alias_android_floor(size_t extra_heap) {   // unused off Android (the caller below is __ANDROID__-only; t_svc_memory.c's probe calls it there)
    uint64_t rest = (uint64_t)RESERVE, maxb = ANDROID_GUEST_VA_END - ANDROID_GUEST_VA_MARGIN - 1, want = ALIAS_FLOOR_ANDROID;   // one byte under the guard: mem_init_once dies at >= END - MARGIN, so rest + want must stay strictly below it (the align-down below only shrinks want)
    if (DM_GAME_MEM_ALIAS > RESERVE) return (size_t)DM_GAME_MEM_ALIAS;
    rest -= (uint64_t)DM_GAME_MEM_ALIAS;
    if ((uint64_t)extra_heap > UINT64_MAX - rest) rest = UINT64_MAX;   // the expanded heap is part of rest beside the alias; saturate instead of overflowing
    else rest += (uint64_t)extra_heap;
    if (rest >= maxb) return (size_t)DM_GAME_MEM_ALIAS;
    if (want > maxb - rest) want = maxb - rest;
    want &= ~(ALIAS_ALIGN - 1);
    return want > (uint64_t)DM_GAME_MEM_ALIAS ? (size_t)want : (size_t)DM_GAME_MEM_ALIAS;
}
static void map_add(uint64_t b, uint64_t n, uint64_t src, uint32_t st);
static void mem_init_once(void) {
    size_t pg = (size_t)getpagesize();
    if (g_is_arm32) {
        // The 32-bit guest address space is the fixed layout inside g_guest32_base (arm32.h): stack, alias and heap at their Horizon 32-bit offsets, no block reserve to size
        g_as = g_guest32_base;
        g_reserve = 0x100000000ULL;
        g_stack = g_as + ARM32_STACK_START; g_stack_cap = ARM32_STACK_SIZE;
        // Reserve the committed ARM32 main-thread stack in g_map (src = 0: not a borrowed MapMemory source) so QueryMemory reports it as Stack and MapMemory never overlaps it.
        map_add((uintptr_t)g_stack, ARM32_MAIN_STACK_SIZE, 0, 0x0B /*Stack*/);
        g_alias = g_as + ARM32_ALIAS_START; g_alias_cap = ARM32_ALIAS_SIZE;
        g_heap  = g_as + ARM32_HEAP_START;  g_heap_cap  = ARM32_HEAP_SIZE;
        if (!(g_alias_bits = calloc((g_alias_cap >> 18) + 1, sizeof *g_alias_bits))) die("alias region page bitmap calloc");
        if (!(g_alias_exposed = calloc(g_alias_cap / pg / 64 + 1, sizeof *g_alias_exposed))) die("alias exposure bitmap calloc");
        LOG("guest32 AS %p +4GiB  heap +%#x (+%#x) alias +%#x (+%#x) stack +%#x (+%#x)",
            g_as, ARM32_HEAP_START, ARM32_HEAP_SIZE, ARM32_ALIAS_START, ARM32_ALIAS_SIZE, ARM32_STACK_START, ARM32_STACK_SIZE);
        return;
    }
    if (RESERVE < 0x10000000 || DM_GAME_MEM_ALIAS > RESERVE - 0x10000000 ||
        DM_GAME_MEM_STACK > RESERVE - 0x10000000 - DM_GAME_MEM_ALIAS ||
        ((RESERVE | DM_GAME_MEM_ALIAS | DM_GAME_MEM_STACK) & (pg - 1)))
        die("guest address-space profile has invalid native boundaries");
    // Effective pool and the heap expansion it needs, computed before any alias choice so DM_ALIAS_SIZE and DM_APP_POOL_MB combine: a pool
    // above the profile's (Android host-RAM scaling or DM_APP_POOL_MB) grows the heap region by the pool delta rounded up to ALIAS_ALIGN,
    // and the guest block below grows with it; at or below the profile pool extra_heap stays 0 and the heap cap is the profile remainder.
    // A title that calls SetHeapSize(pool - used) then fits the heap region instead of failing 0xD001 against a frozen cap.
    // app_pool() is safe to call here, before g_as is reserved: it reads only the profile constant, the environment, and a cached atomic
    // host-RAM total; it does not touch g_as / g_alias / g_stack / g_heap, takes no lock, and does not call mem_init() (no recursion into
    // this pthread_once). Its result is cached, so SetHeapSize / MapPhysicalMemory / GetInfo later see the same pool this layout was sized from.
    uint64_t pool = app_pool();
    size_t base_heap = (size_t)(RESERVE - DM_GAME_MEM_ALIAS - DM_GAME_MEM_STACK - 0x10000000);
    size_t extra_heap = 0;
    if (pool > (uint64_t)DM_GAME_APP_POOL) {
        uint64_t delta = pool - (uint64_t)DM_GAME_APP_POOL;
        if (delta > UINT64_MAX - (ALIAS_ALIGN - 1)) die("app pool %#llx too large to expand the heap region", (unsigned long long)pool);
        uint64_t rounded = (delta + (ALIAS_ALIGN - 1)) & ~(ALIAS_ALIGN - 1);   // 2 MiB: a multiple of 4 KiB and 16 KiB host pages
        if (rounded > (uint64_t)SIZE_MAX - base_heap) die("app pool %#llx too large to expand the heap region", (unsigned long long)pool);
        extra_heap = (size_t)rounded;
        LOG("[mem] heap region expanded %.2f GB -> %.2f GB (app pool %.2f GB)", base_heap / 1073741824.0, (base_heap + extra_heap) / 1073741824.0, pool / 1073741824.0);
    }
    // DM_ALIAS_SIZE=<bytes>: an alias region of that size instead of the profile's, the stacks and (without a larger pool) the heap as they are; the block grows with it. A Switch-sized one (64 GB) holds what
    // a game reserves unchanged, for measuring its address regions on the Mac (the NSP script's heap check); an iPhone has no room for more than the profile's. On Android the
    // 64 GiB size is the default floor when the switch is not set (below), so the switch only overrides it there
    size_t alias = (size_t)DM_GAME_MEM_ALIAS; const char *as = getenv("DM_ALIAS_SIZE");
    size_t alias_fallback = alias;   // the alias without the Android floor below (the profile's, pool-expanded): what a failed floor reserve falls back to
    if (as && *as) {
        alias = (size_t)strtoull(as, NULL, 0); if (alias < 0x10000000 || (alias & (pg - 1))) die("DM_ALIAS_SIZE %s: at least 256 MB, in whole host pages", as);
        alias_fallback = alias;
    } else {
        // Dynamic app-pool scaling (app_pool above: Android host-RAM scaling / DM_APP_POOL_MB): a pool larger than the profile's static app_pool
        // needs proportionally more alias virtual-address space, or SDK address regions overflow it (StandardAllocator / Unreal region reservations fail, nninitStartup aborts).
        if (pool > (uint64_t)DM_GAME_APP_POOL) alias = alias_auto_expand((uint64_t)alias, pool);
        alias_fallback = alias;
#if defined(__ANDROID__)
        // Android default when DM_ALIAS_SIZE is not set: the Switch's 64 GiB alias region as a floor, so a title that reserves tens of GB of address space
        // unchanged through nn::os::AllocateAddressRegion (which the host does not shrink, its layout may be fixed) fits without the user setting the switch.
        // An explicit DM_ALIAS_SIZE wins over the floor in either direction (the branch above); commits stay bounded by app_pool, whichever alias is reserved.
        // extra_heap counts in the floor's rest, so the floor shrinks by it and the block stays under the 39-bit guard below.
        { size_t floor_alias = alias_android_floor(extra_heap);
          if (floor_alias > alias) { LOG("[mem] alias region expanded %.2f GB -> %.2f GB (Android default floor)", alias / 1073741824.0, floor_alias / 1073741824.0); alias = floor_alias; } }
#endif
    }
    // reserve grows by exactly the extra alias plus any extra heap, explicit overflow checks before adding
    size_t base_rest = (size_t)(RESERVE - DM_GAME_MEM_ALIAS);
    if (extra_heap > SIZE_MAX - base_rest) die("guest address-space block overflow (%#zx extra heap)", extra_heap);
    if (alias > SIZE_MAX - base_rest - extra_heap) die("guest address-space block overflow (%#zx alias)", alias);
    for (;;) {   // a floor block the kernel cannot reserve (a narrow-VA kernel, fragmented space) falls back to the pre-floor alias instead of dying (extra_heap stays: the heap expansion is the pool's, not the floor's)
        g_reserve = base_rest + extra_heap + alias;
#if defined(__ANDROID__)
        // Android reserves the block at a fixed address inside the 39-bit user space (plat_android.c GUEST_VA_END = 1 << 39, 256 GiB start);
        // keep the whole block comfortably below that so placed Vulkan memory and the guest heap still fit
        if (g_reserve >= ANDROID_GUEST_VA_END - ANDROID_GUEST_VA_MARGIN) die("guest address-space block %#zx too large (< %#llx on Android)", g_reserve, (unsigned long long)(ANDROID_GUEST_VA_END - ANDROID_GUEST_VA_MARGIN));
#endif
        // On Android at a fixed address on a 64 GiB boundary, at least 2 MiB-aligned, so the regions start where placed Vulkan memory can be mapped (plat_android.c, dm/gfx/vk_android)
        g_as = plat_mem_reserve(g_reserve);
        if (g_as) break;
        if (alias == alias_fallback) die("reserve guest AS (%#llx bytes, errno %d)", (unsigned long long)g_reserve, errno);
        LOG("[mem] alias region: the %#zx-byte guest block could not be reserved (errno %d): falling back to a %.2f GB alias region", g_reserve, errno, alias_fallback / 1073741824.0);
        alias = alias_fallback;
    }
    // Fixed partition (all inside the reserved block): alias 2.875 GB, stack 256 MB, heap the remaining 1.625 GB.
    // In newer SDKs the AddressRegionManager always takes 0x3fe00000 (~1 GB) at the start of the alias region as its node area (sdk 0x134728) before handing out regions; with a 512 MB alias region the very first AllocateAddressRegion fails (0x1803).
    // SMBW also defines a 1792000 KB (1.75 GB) VirtualAddressMemory in HeapDef (System/HeapSize): it is subtracted from the memory pool before the heap is opened (SetHeapSize asks for only 0x5be00000),
    //   and resource loading then MapPhysicalMemory's into the alias region after the node area on demand. With a 1.25 GB alias region only about 256 MB was left there, and 3 MB-class layout archives (WipeCourseIn / WipeWarp)
    //   got no address, were skipped, and crashed on a null pointer when used (main +0x373e04). So alias = node area + 1.75 GB + slack; the heap needs only 1.47 GB, and 2.625 GB is plenty.
    // The alias and stack sizes come from the game profile (mem_alias / mem_stack), the heap takes the rest; Mario: alias 0xB8000000, stack 0x10000000 → stack at +0xC8000000, heap at +0xD8000000
    g_alias = g_as + 0x10000000; g_alias_cap = alias;
    g_stack = g_alias + g_alias_cap; g_stack_cap = DM_GAME_MEM_STACK;
    g_heap  = g_stack + g_stack_cap;
    // g_heap_cap is base_heap + extra_heap: alias growth alone leaves it invariant (g_reserve grew by exactly `alias - DM_GAME_MEM_ALIAS`
    // and g_heap moved up the same), and extra_heap was added to g_reserve without moving g_heap, so it lands in the heap cap; verify no underflow
    if ((size_t)(g_heap - g_as) > g_reserve) die("guest heap partition underflow (%#zx > %#zx)", (size_t)(g_heap - g_as), g_reserve);
    g_heap_cap  = g_reserve - (size_t)(g_heap - g_as);
    if (!(g_alias_bits = calloc((g_alias_cap >> 18) + 1, sizeof *g_alias_bits))) die("alias region page bitmap calloc");
    if (!(g_alias_exposed = calloc(g_alias_cap / pg / 64 + 1, sizeof *g_alias_exposed))) die("alias exposure bitmap calloc");
    LOG("guest AS %p +%#llx  heap %p alias %p stack %p", g_as, (unsigned long long)g_reserve, g_heap, g_alias, g_stack);
    if (DM_GAME_MEM_39BIT && (uint64_t)(uintptr_t)(g_as + g_reserve) > (UINT64_C(1) << 39))
        LOG("[RED] [mem] mem_39bit: guest block %p+%#llx crosses 2^39; pointers tagged above bit 38 may be truncated", g_as, (unsigned long long)g_reserve);
    dm_gfx_guest_region(g_heap, g_heap_cap, "heap"); dm_gfx_guest_region(g_alias, g_alias_cap, "alias");
    const char *aw = getenv("DM_ALIAS_WINDOWS");
    if (aw && atoi(aw) > 0) { pthread_t th; if (!pthread_create(&th, NULL, alias_windows_thread, (void *)(uintptr_t)atoi(aw))) pthread_detach(th); }
    const char *rf = getenv("DM_REGIONS");
    if (rf && *rf) { pthread_t th; if (!pthread_create(&th, NULL, regions_thread, (void *)rf)) pthread_detach(th); }
}
static void mem_init(void) {
    static pthread_once_t once = PTHREAD_ONCE_INIT;
    pthread_once(&once, mem_init_once);
}

// Application memory pool = the 3285 MB the Switch (4 GB model) gives applications. At startup (main+0x1b66160) the game sets the whole total reported by QueryMemoryInfo as the heap, retrying with 2 MB less on failure,
// and hands the whole block to its own StandardAllocator (main+0x32137a0) -- so heap size = pool − image footprint, it has only as much as the host reports.
// Previously 3 GB was reported here and SetHeapSize never failed: the heap was about 150 MB smaller than on the real device, at the run entry peak the main heap had only about 18 MB left, and under high local load a timing shift made a 128 KB request return null,
// which the guest writes to without a null check (CRASH main+0x1b36138, re-verified after merge with inv_tap).
#define APP_POOL DM_GAME_APP_POOL   // game profile app_pool (Mario 0xCD500000); the base value of app_pool() below

// ---- effective application pool cap (app_pool) ----
// The cap on total guest memory charged against the pool -- SetHeapSize, MapPhysicalMemory (mem_map_limit) and the
// GetInfo totals all use it -- computed once. Base: the profile's app_pool (APP_POOL). On top of it:
//   * DM_APP_POOL_MB=<MiB>: explicit override of the cap, any platform, for A/B testing; wins over everything else. (MiB -> bytes, 2 MB-aligned.)
//   * Android host-RAM scaling (DM_APP_POOL_MB unset): a pool too small for an 8 GB device is raised, because the game's
//     Unity/SDK sizing reads this total and then writes to what it expects mapped; a SIGSEGV results when a map is refused
//     past a too-small cap. Raise the profile's pool toward a host-RAM share, never above a safe share of RAM so Android's
//     lmkd, the GPU driver, the host process and the system keep headroom, and never above the Switch 1 hardware pool
//     (APP_POOL_SCALE_MAX below) for the raised value. The cap is never lowered below the profile's value here (lowering
//     on low-RAM devices stays the separate reported-total `low_ram_app_pool_mb`, and mem_map_limit keeps physical use at
//     or under the cap regardless). Nothing changes on a non-Android host or when total RAM is unknown.
//   * Result is 2 MB-aligned (Horizon granularity), at least 2 MB. `mem_reserve` (address space) and `mem_map_limit` bound it further.
// Read once (the environment and /proc/meminfo do not change); cached.
#define APP_POOL_MIN UINT64_C(0x200000)   // 2 MB
#define APP_POOL_SCALE_MAX UINT64_C(0xCD400000)   // Switch 1's 0xCD500000 hardware pool aligned down to APP_POOL_MIN (3284 MiB): host-RAM scaling never raises a pool past Switch 1 hardware; a larger profile pool (Switch 2) or DM_APP_POOL_MB is untouched
// explicit cap override, in bytes; 0 = not set
static uint64_t env_app_pool_mb(void) { const char *e = getenv("DM_APP_POOL_MB"); long long mb = (e && *e) ? atoll(e) : 0; return mb > 0 ? (uint64_t)mb << 20 : 0; }

// Android host-RAM scaling of the pool (app_pool): raise a too-small profile pool toward a safe share of RAM --
// target = MemTotal*3/8, never above the ceiling MemTotal - max(MemTotal/4, 1 GiB) and never above
// APP_POOL_SCALE_MAX (the Switch 1 hardware pool: scaling was only to lift overly small provisional pools toward a
// Switch 1-sized pool, and on a 12-24 GB phone MemTotal*3/8 would otherwise inflate a standard Switch 1 profile to
// 4.5-9 GiB, past its heap region) -- but never lower the profile's pool: the reported total is the hardware's (a
// Switch 2 profile's 9 GB pool on a 7.3 GB phone still reports 9 GB, and nninitStartup sizes its heap from that
// total; lowering it here shrank Mewgenics' heap to the clamped pool minus used minus 2 GB and its allocator ran
// out). Lowering stays with DM_APP_POOL_MB and the separate reported-total low_ram_app_pool_mb. 0 total (unknown
// RAM) leaves eff as is.
static __attribute__((unused)) uint64_t app_pool_scaled(uint64_t eff, uint64_t total) {
    if (!total) return eff;
    uint64_t reserve = total / 4; if (reserve < (UINT64_C(1) << 30)) reserve = UINT64_C(1) << 30;
    uint64_t ceiling = total > reserve + APP_POOL_MIN ? total - reserve : 0;
    uint64_t target = total * 3 / 8;       // ~3 GB on an 8 GB device, leaving ~5 GB; scales with RAM
    target -= target % APP_POOL_MIN;
    uint64_t scaled = target < ceiling ? target : ceiling;   // the ceiling bounds only the raised value
    if (scaled > APP_POOL_SCALE_MAX) scaled = APP_POOL_SCALE_MAX;   // cap the raised value at Switch 1 hardware (eff above it stays: never lowered)
    return scaled > eff ? scaled : eff;
}

#if defined(__ANDROID__)
// Host total RAM in bytes, read once from /proc/meminfo MemTotal (sysconf fallback); 0 = not known
static uint64_t host_total_ram_bytes(void) {
    static _Atomic uint64_t cached;   // 0 = not read, 1 = read but unknown, else bytes
    uint64_t v = atomic_load(&cached); if (v) return v == 1 ? 0 : v;
    uint64_t total = 0;
    FILE *f = fopen("/proc/meminfo", "r");
    if (f) { char ln[256]; while (fgets(ln, sizeof ln, f)) if (!strncmp(ln, "MemTotal:", 9)) { total = strtoull(ln + 9, NULL, 10) << 10; break; } fclose(f); }
    if (!total) { long pg = sysconf(_SC_PAGESIZE), n = sysconf(_SC_PHYS_PAGES); if (pg > 0 && n > 0) total = (uint64_t)pg * (uint64_t)n; }
    atomic_compare_exchange_strong(&cached, &(uint64_t){0}, total ? total : 1);
    return total;
}
#endif

uint64_t app_pool(void) {
    static _Atomic uint64_t cached;   // 0 = not computed
    uint64_t v = atomic_load(&cached); if (v) return v;
    uint64_t eff = (uint64_t)APP_POOL;
    uint64_t ov = env_app_pool_mb();
    if (ov) eff = ov;   // explicit DM_APP_POOL_MB cap override: no host-RAM scaling on top
#if defined(__ANDROID__)
    else {
        uint64_t total = host_total_ram_bytes();
        if (total) eff = app_pool_scaled(eff, total);   // raise-only; the profile's pool is never lowered (above)
    }
#endif
    if (eff < APP_POOL_MIN) eff = APP_POOL_MIN;
    eff -= eff % APP_POOL_MIN;   // 2 MB alignment
    uint64_t exp = 0; atomic_compare_exchange_strong(&cached, &exp, eff);
    return atomic_load(&cached);
}

// The total GetInfo TotalMemorySize / TotalNonSystemMemorySize report: the pool (app_pool), or a smaller value where the profile's low_ram_app_pool_mb applies (Android, its low-RAM
// keys, vka_lowram.h). The SDK sizes its cache of freed pages from the total it reads at startup, so a smaller total keeps that cache small. Only the report changes: SetHeapSize and the
// map limit keep the pool, so no map is refused below it, and used memory is reported as is. (DM_APP_POOL_MB now sets the pool itself, app_pool().)
// A memory read whose used memory comes within 64 MiB of the reported total lifts it to the pool for the session (one line). hle_nvn.c's sparse-pool rule keeps app_pool
#if defined(__ANDROID__)   // the Vulkan replay's (vka_tex.c), when it is linked in
__attribute__((weak)) int vka_low_ram_app_pool_mb(void);
#define LOW_RAM_APP_POOL_MB() (&vka_low_ram_app_pool_mb ? vka_low_ram_app_pool_mb() : 0)
#else   // Mach-O has no undefined weak reference without -U at link time: the Mac host and the unit tests report the pool
#define LOW_RAM_APP_POOL_MB() 0
#endif
#ifndef DM_GAME_LOW_RAM_APP_POOL_MB   // a hand-written test profile
#define DM_GAME_LOW_RAM_APP_POOL_MB 0
#endif
#define REP_LIFT_MARGIN (UINT64_C(64) << 20)
static _Atomic uint64_t g_rep_total;   // 0 until the first read
static uint64_t reported_total(void) {
    uint64_t t = atomic_load(&g_rep_total);
    if (t) return t;
    uint64_t pool = app_pool();
    const char *e = getenv("DM_APP_POOL_MB"); int has_ov = e && *e && atoll(e) > 0;   // DM_APP_POOL_MB sets the pool itself; no separate total-lowering on top
    int lr = has_ov ? 0 : LOW_RAM_APP_POOL_MB();
    uint64_t low = (uint64_t)lr << 20, exp = 0;
    t = low && low < pool ? low : pool;
    if (atomic_compare_exchange_strong(&g_rep_total, &exp, t) && (has_ov || lr || DM_GAME_LOW_RAM_APP_POOL_MB))   // a profile without the key and no switch: no line
        LOG("[mem] reported total %.2f GB, application pool %.2f GB (%s)", t / 1073741824.0, pool / 1073741824.0,
            has_ov ? "DM_APP_POOL_MB" : lr > 0 ? "the profile's low_ram_app_pool_mb: the low-RAM keys apply" : "the low-RAM keys do not apply");
    return atomic_load(&g_rep_total);
}
static size_t image_bytes(void) { size_t n = 0; for (int i = 0; i < g_nmod; i++) if (!g_mod[i].nro) n += g_mod[i].size;   // an NRO lives in memory the game allocated (its image and bss buffers)
    return (n + 0x1fffff) & ~(size_t)0x1fffff; }
// Giant bss (modules with the patch area before the base, patch_nso.py FAR): the image bytes beyond the file part. Used memory was reported as "heap + 64 MB", where the 64 MB covers ordinary modules' code and data (Mario's two modules are about 74 MB together,
// and the heap it opens = pool − 64 MB − 1.75 GB virtual address memory − 1 MB = 0x5be00000, as on hardware); Metroid Dread's main has about 1.8 GB of bss, the engine's static heap, which the Switch counts as used;
// without it the game asks for pool − 64 MB = 3.15 GB of heap
// Like image_bytes, exclude NROs: their buffers already belong to the game's heap. Counting every offline-mapped NRO's bss made FFX/X-2's used memory exceed its pool before any LoadModule.
static size_t big_bss_bytes(void) { size_t n = 0; for (int i = 0; i < g_nmod; i++) if (!g_mod[i].nro && g_mod[i].patch_off < 0) n += g_mod[i].size - g_mod[i].back_len - g_mod[i].file_image_len; return n; }
// Non-heap, non-alias memory charged against the application pool and reported in UsedMemorySize:
// the actual mapped NSO footprint (image_bytes(), which already includes any front-patch bss)
// or the profile's mem_used floor + front-patch bss, whichever is larger.
static uint64_t base_used_bytes(void) {
    uint64_t image = image_bytes(), floor_used = (uint64_t)DM_GAME_MEM_USED + big_bss_bytes();
    return image > floor_used ? image : floor_used;
}

// For memory accounting (memstat.m): the range of the whole guest address space block (base = NULL when not initialized)
void svc_guest_range(uint8_t **base, size_t *size) { *base = g_as; *size = g_reserve; }

enum { I_CoreMask=0, I_PriorityMask=1, I_AliasAddr=2, I_AliasSize=3, I_HeapAddr=4, I_HeapSize=5,
       I_TotalMem=6, I_UsedMem=7, I_DebuggerAttached=8, I_ResourceLimit=9, I_IdleTick=10, I_RandomEntropy=11,
       I_AslrAddr=12, I_AslrSize=13, I_StackAddr=14, I_StackSize=15, I_SysResTotal=16, I_SysResUsed=17,
       I_ProgramId=18, I_InitProcIdRange=19, I_UserExcAddr=20, I_TotalNonSys=21, I_UsedNonSys=22, I_IsApplication=23, I_FreeThreadCount=24,
       I_ThreadTickCount=25, I_IsSvcPermitted=26, I_IoRegionHint=27, I_AliasExtraSize=28,
       I_RemoteAddr=29, I_RemoteSize=30, I_RemoteUsage0=31, I_RemoteUsage1=32, I_PageSize=33 };

static uint8_t g_seen[256];

// Stack destinations and their borrowed sources. Physical alias commits live in
// g_alias_bits. One lock covers memory validation, protections, copying, budgets
// and publication; QueryMemory and used-memory queries take the same snapshot.
// g_map_lock is held over a whole lookup + check + change (and over QueryMemory's reads): map_find's index is only valid under it, since map_del moves the last entry into the freed slot.
// The lock used to cover only the add and the delete, so two threads unmapping at once (stacks of exiting threads) could delete through a stale index and drop another live mapping
#define MAX_MAP 4096
static struct { uint64_t base, size, src; uint32_t state; } g_map[MAX_MAP];
static int g_nmap;
static pthread_mutex_t g_map_lock = PTHREAD_MUTEX_INITIALIZER;
// A hole-free read / write of guest heap bytes for the cheat VM (hle_cheats.c): under g_map_lock no concurrent SetHeapSize
// can mprotect the span away between the bounds check and the copy (both hold this same lock), so a live heap address cannot
// turn into a fault while the cheat VM touches it. Both return 0 when every byte was inside the currently opened (readable
// and writable) span, 1 otherwise. The address is the guest heap address the cheat VM computed (heap base + rel + offset register)
int dm_guest_heap_write(uint64_t addr, const void *src, size_t len) {
    pthread_mutex_lock(&g_map_lock);
    int out = !dm_guest_heap_readable(addr, len);
    if (!out) { dm_guest_write_prepare((void *)(uintptr_t)addr, len); memcpy((void *)(uintptr_t)addr, src, len); }
    pthread_mutex_unlock(&g_map_lock);
    return out;
}
int dm_guest_heap_read(uint64_t addr, void *out, size_t len) {
    pthread_mutex_lock(&g_map_lock);
    int bad = !dm_guest_heap_readable(addr, len);
    if (!bad) memcpy(out, (void *)(uintptr_t)addr, len);
    pthread_mutex_unlock(&g_map_lock);
    return bad;
}
static int map_find(uint64_t a, uint64_t n) {       // returns a 1-based index, 0 = no overlap; caller holds g_map_lock
    for (int i = 0; i < g_nmap; i++) if (a < g_map[i].base + g_map[i].size && g_map[i].base < a + n) return i + 1;
    return 0;
}
static void map_add(uint64_t b, uint64_t n, uint64_t src, uint32_t st) {   // caller holds g_map_lock
    if (g_nmap >= MAX_MAP) die("mapping table full");
    g_map[g_nmap++] = (typeof(g_map[0])){b, n, src, st};
}
static void map_del(int i) { g_map[i] = g_map[--g_nmap]; }   // caller holds g_map_lock

// One bit per 4 KB page of the alias region (mapped = 1): Map sets bits, Unmap clears them; returns the number of pages whose state really changed (signed: positive for Map, negative for Unmap)
static int64_t alias_pages(uint64_t off, uint64_t n, int map) {
    int64_t ch = 0;
    for (uint64_t p = off >> 12, e = (off + n + 0xFFF) >> 12; p < e; ) {
        uint64_t sh = p & 63, k = 64 - sh < e - p ? 64 - sh : e - p, m = (k == 64 ? ~0ull : (1ull << k) - 1) << sh;
        uint64_t old = map ? atomic_fetch_or(&g_alias_bits[p >> 6], m) : atomic_fetch_and(&g_alias_bits[p >> 6], ~m);
        ch += __builtin_popcountll((map ? ~old : old) & m);
        p += k;
    }
    return map ? ch : -ch;
}
// Pages of the range not mapped yet (the bitmap is left alone)
static int64_t alias_unmapped(uint64_t off, uint64_t n) {
    int64_t c = 0;
    for (uint64_t p = off >> 12, e = (off + n + 0xFFF) >> 12; p < e; ) {
        uint64_t sh = p & 63, k = 64 - sh < e - p ? 64 - sh : e - p, m = (k == 64 ? ~0ull : (1ull << k) - 1) << sh;
        c += __builtin_popcountll(~atomic_load(&g_alias_bits[p >> 6]) & m);
        p += k;
    }
    return c;
}
static _Atomic int64_t g_alias_mapped;   // bytes mapped in the alias region (page bitmap)
// Readers of guest memory on the host's behalf that the guest names by address (the Vulkan replay's texture uploads from pool storage): a page the guest has not mapped
// is inaccessible here (PROT_NONE), so it is read as zeros instead. No lock: UnmapPhysicalMemory holds g_map_lock while vka_mem_release waits for GPU fences the replay thread
// completes, so a reader taking it could deadlock. The bitmap is read atomically, Unmap clears a range's bits before it releases the pages, and the copy itself goes through
// guest_copy, which reports a page that became inaccessible after the check instead of faulting on it (Mario Kart World 1.8.0 docked: SEGV_ACCERR in this memcpy on vk-replay)
static int guest_page_mapped(uintptr_t p) {   // p: a guest address (page aligned)
    uintptr_t al = (uintptr_t)g_alias, hp = (uintptr_t)g_heap;
    if (g_alias && p >= al && p - al < g_alias_cap) { uint64_t i = (p - al) >> 12; return (int)(atomic_load(&g_alias_bits[i >> 6]) >> (i & 63) & 1); }
    if (g_heap && p >= hp && p - hp < g_heap_cap) return p - hp < atomic_load(&g_heap_cur);
    return 1;
}
uint64_t dm_guest_unmapped(uintptr_t a, size_t n) {
    uint64_t c = 0; if (!n) return 0;
    for (uintptr_t p = a & ~(uintptr_t)0xFFF; p < a + n; p += 0x1000) c += !guest_page_mapped(p);
    return c;
}
// Copy n bytes of our own memory that may become inaccessible meanwhile: the bytes copied before the first inaccessible one (a system call reads them, so an inaccessible page
// is an error, not a signal). If the system refuses the call itself (a seccomp filter: not seen on Android), a plain copy, with a red line once
static size_t guest_copy(void *d, const void *s, size_t n) {
#if defined(__APPLE__)
    vm_size_t got = 0;
    if (vm_read_overwrite(mach_task_self(), (vm_address_t)s, n, (vm_address_t)d, &got) == KERN_SUCCESS) return got;
    // whole-range call: on failure, page by page to keep the readable prefix
    size_t k = 0;
    for (uintptr_t p = (uintptr_t)s, e = p + n; p < e; ) {
        uintptr_t q = (p & ~(uintptr_t)0xFFF) + 0x1000; if (q > e) q = e; got = 0;
        if (vm_read_overwrite(mach_task_self(), (vm_address_t)p, q - p, (vm_address_t)((uint8_t *)d + (p - (uintptr_t)s)), &got) != KERN_SUCCESS || got != q - p) break;
        k += q - p; p = q;
    }
    return k;
#else
    struct iovec l = {d, n}, r = {(void *)s, n};
    ssize_t got = process_vm_readv(getpid(), &l, 1, &r, 1, 0);
    if (got >= 0) return (size_t)got;
    if (errno == EFAULT) return 0;
    static _Atomic int nred; if (!atomic_fetch_add(&nred, 1)) LOG("[RED] process_vm_readv refused (errno %d): guest pages are copied without fault protection", errno);
    memcpy(d, s, n); return n;
#endif
}
uint64_t dm_guest_read_mapped(void *dst, uintptr_t a, size_t n) {
    uint64_t c = 0; uint8_t *d = dst;
    for (uintptr_t p = a; p < a + n; ) {
        uintptr_t e = (p & ~(uintptr_t)0xFFF) + 0x1000; if (e > a + n) e = a + n;
        if (!guest_page_mapped(p & ~(uintptr_t)0xFFF)) { memset(d + (p - a), 0, e - p); c++; p = e; continue; }
        while (e < a + n && guest_page_mapped(e)) e = e + 0x1000 < a + n ? e + 0x1000 : a + n;   // a run of mapped pages: one copy
        size_t got = guest_copy(d + (p - a), (const void *)p, e - p);
        if (got == e - p) { p = e; continue; }
        // unmapped during the copy: the readable prefix stays, the page it stopped in reads as zeros, and the rest of the run is looked at again
        uintptr_t f = ((p + got) & ~(uintptr_t)0xFFF) + 0x1000; if (f > a + n) f = a + n;
        memset(d + (p + got - a), 0, f - (p + got)); c++; p = f;
    }
    return c;
}

// Word-at-a-time boundaries of the bitmap run containing p (guest page index).
static uint64_t alias_mask(unsigned n) { return n == 64 ? UINT64_MAX : (UINT64_C(1) << n) - 1; }
static uint64_t alias_run_end(uint64_t p, uint64_t end, int mapped) {
    for (uint64_t first = p + 1; first < end;) {
        unsigned shift = first & 63, n = (unsigned)(end - first < 64 - shift ? end - first : 64 - shift);
        uint64_t bits = atomic_load(&g_alias_bits[first >> 6]);
        uint64_t different = (mapped ? ~bits : bits) & (alias_mask(n) << shift);
        if (different) return (first & ~UINT64_C(63)) + __builtin_ctzll(different);
        first += n;
    }
    return end;
}
static void alias_query(uint64_t addr, uint64_t *base, uint64_t *size, int *mapped) {
    uint64_t p = (addr - (uintptr_t)g_alias) >> 12, lo = p;
    *mapped = (atomic_load(&g_alias_bits[p >> 6]) >> (p & 63)) & 1;
    while (lo) {
        uint64_t first = (lo - 1) & ~UINT64_C(63);
        uint64_t bits = atomic_load(&g_alias_bits[first >> 6]);
        uint64_t different = (*mapped ? ~bits : bits) & alias_mask((unsigned)(lo - first));
        if (different) { lo = first + 64 - __builtin_clzll(different); break; }
        lo = first;
    }
    uint64_t hi = alias_run_end(p, g_alias_cap >> 12, *mapped);
    *base = (uintptr_t)g_alias + (lo << 12); *size = (hi - lo) << 12;
}
// Give guest memory back to the system: a fresh inaccessible mapping over [lo, hi), whole host pages. mprotect(PROT_NONE) alone keeps every page resident and dirty, only
// out of phys_footprint, and madvise(MADV_FREE) does nothing to pages that are not writable, though it returns 0 (1 GiB on the Mac: 1,024 MiB still resident and dirty; this: 0).
// A memory pool's no-copy buffer over the range keeps the old pages for the GPU work still using it until the buffer goes. Returns 1 when the range now holds zero pages;
// on failure the range is only inaccessible, with its old bytes
// A memory call on guest memory failed with ENOMEM: on Linux that is also the answer when the change would take the process past vm.max_map_count, so the count goes to
// the log before the caller stops (a diagnostic: docs/reference/memory.md, write tracking fills the process's memory maps)
static void maps_red(const char *what, uintptr_t a, size_t n, int err) {
    if (err != ENOMEM) return;
    int mx = 0, c = plat_maps_count(&mx);
    if (c >= 0) LOG("[RED] %s %#lx+%#zx: ENOMEM with %d memory maps in the process (vm.max_map_count %d)%s", what, (unsigned long)a, n, c, mx,
                    c >= mx - 64 ? ": at the limit, a change that splits a mapping fails" : "");
}
static int guest_release(uintptr_t lo, uintptr_t hi) {
    if (dm_gfx_guest_release(lo, hi)) return 1;
    // The block's flags and name (plat_guestmap.h): it merges with its neighbours again (without MAP_NORESERVE it stayed a mapping of its own for the process's life)
    if (mmap((void *)lo, hi - lo, PROT_NONE, PLAT_GUEST_MAP | MAP_FIXED, -1, 0) != MAP_FAILED) { plat_mem_name_guest((void *)lo, hi - lo); return 1; }
    int err = errno;
    static _Atomic int nred; if (atomic_fetch_add(&nred, 1) < 8) LOG("[RED] guest memory %#lx+%#lx not given back (errno %d): it stays resident", (unsigned long)lo, (unsigned long)(hi - lo), err);
    maps_red("guest_release mmap", lo, hi - lo, err);
    if (mprotect((void *)lo, hi - lo, PROT_NONE)) { err = errno; maps_red("guest_release mprotect", lo, hi - lo, err); die("guest_release mprotect %#lx+%#lx errno=%d", (unsigned long)lo, (unsigned long)(hi - lo), err); }
    return 0;
}
// UnmapMemory moves a MapMemory's contents back to the source and leaves the destination (a thread's stack in the stack region) mapped, readable and resident: a game that
// starts and ends threads kept every ended thread's stack in RAM (docs/reference/memory.md "Unmapped guest memory stays resident"). The whole host pages inside the range
// go back to the kernel and read zero (Horizon makes the range inaccessible and a later MapMemory copies the source over the whole of it). The pages at its edges are left:
// a host page may hold a neighbour's 4 KiB pages too, and the map table keeps ranges apart only to 4 KiB. Linux only: Apple's MADV_DONTNEED is a hint that keeps the
// contents. The range stays readable and writable, so nothing faults. Call with g_map_lock held, after the copy
static void guest_drop_pages(uint64_t base, uint64_t size) {
#ifdef __linux__
    uint64_t pg = (uint64_t)getpagesize(), lo = (base + pg - 1) & ~(pg - 1), hi = (base + size) & ~(pg - 1);
    if (hi > lo) (void)madvise((void *)lo, hi - lo, MADV_DONTNEED);
#else
    (void)base; (void)size;
#endif
}
// Initialize holes using the OLD commit bitmap. Fresh anonymous host pages stay
// lazy; after any exposure, even an untouched 4 KiB sibling may hold stale bytes.
static void alias_initialize(uint64_t off, size_t size) {
    size_t pg = (size_t)getpagesize(), ratio = pg >> 12;
    uint64_t end = (off + size) >> 12;
    for (uint64_t p = off >> 12; p < end;) {
        int mapped = (atomic_load(&g_alias_bits[p >> 6]) >> (p & 63)) & 1;
        uint64_t next = alias_run_end(p, end, mapped);
        if (!mapped) {
            uint64_t clear = p;
            for (uint64_t q = p; q < next;) {
                uint64_t host = q / ratio, stop = (host + 1) * ratio;
                if (stop > next) stop = next;
                if (!(g_alias_exposed[host >> 6] & (UINT64_C(1) << (host & 63)))) {
                    if (clear < q) memset(g_alias + (clear << 12), 0, (q - clear) << 12);
                    clear = stop;
                }
                q = stop;
            }
            if (clear < next) memset(g_alias + (clear << 12), 0, (next - clear) << 12);
        }
        p = next;
    }
    for (uint64_t h = off / pg, last = (off + size - 1) / pg; h <= last; ++h)
        g_alias_exposed[h >> 6] |= UINT64_C(1) << (h & 63);
}

static int memory_contains(uint64_t base, uint64_t capacity, uint64_t addr, uint64_t size) {
    return addr >= base && size <= capacity && addr - base <= capacity - size;
}
static uint32_t map_arguments(uint64_t dst, uint64_t src, uint64_t size) {
    if ((dst | src) & 0xfff) return 0xCC01;
    if (!size || (size & 0xfff)) return 0xCA01;
    if (size > UINT64_MAX - src || size > UINT64_MAX - dst) return 0xD401;
    return memory_contains((uintptr_t)g_stack, g_stack_cap, dst, size) ? 0 : 0xDC01;
}
static int map_source_busy(uint64_t addr, uint64_t size) { // g_map_lock held; nonwrapping ranges
    for (int i = 0; i < g_nmap; ++i)
        if (g_map[i].src && addr < g_map[i].src + g_map[i].size && g_map[i].src < addr + size) return 1;
    return 0;
}
// Diagnostic (hle_uemalloc.c, DM_UE_FREE_CHECK): [addr, addr+size) overlaps the source of a live MapMemory (a moved thread stack); its source's base and size in *s, *n
int dm_map_source_overlap(uint64_t addr, uint64_t size, uint64_t *s, uint64_t *n) {
    pthread_mutex_lock(&g_map_lock);
    int r = 0;
    for (int i = 0; i < g_nmap && !r; ++i)
        if (g_map[i].src && g_map[i].state == 0x0B && addr < g_map[i].src + g_map[i].size && g_map[i].src < addr + size) { *s = g_map[i].src; *n = g_map[i].size; r = 1; }
    pthread_mutex_unlock(&g_map_lock);
    return r;
}
// Loader text/patch seals use 16 KiB boundaries, independently of host page size.
static void module_readonly_run(uint64_t off, uint64_t start, uint64_t end,
                                uint64_t *lo, uint64_t *hi, uint64_t *perm) {
    if (start >= end) return;
    if (off < start) { if (start < *hi) *hi = start; }
    else if (off >= end) { if (end > *lo) *lo = end; }
    else { if (start > *lo) *lo = start; if (end < *hi) *hi = end; *perm &= ~UINT64_C(2); }
}
static void module_data_query(const module_t *m, uint64_t off, uint64_t *lo, uint64_t *hi, uint64_t *perm) {
    module_readonly_run(off, 0, (m->text_end + 0x3fff) & ~UINT64_C(0x3fff), lo, hi, perm);
    if (m->patch_off > 0) module_readonly_run(off, (uint64_t)m->patch_off & ~UINT64_C(0x3fff), m->size, lo, hi, perm);
    if (m->back_len) module_readonly_run(off, m->back_off, m->back_off + m->back_len, lo, hi, perm);
    module_readonly_run(off, m->key_page_off, m->key_page_off + m->key_page_size, lo, hi, perm);
}
static int map_source_backed(uint64_t src, uint64_t size) {
    if (memory_contains((uintptr_t)g_heap, g_heap_cur, src, size)) return 1;
    int dm_ue_heap_owns(uint64_t a, uint64_t n);   // Unreal's heap on a host malloc zone outside the guest block (hle_uemalloc.c): Unreal allocates its threads' stacks there
    if (dm_ue_heap_owns(src, size)) return 1;
    if (memory_contains((uintptr_t)g_alias, g_alias_cap, src, size))
        return !alias_unmapped(src - (uintptr_t)g_alias, size);
    module_t *m = module_of((void *)(uintptr_t)src);
    // Active NRO data is valid backing too (FFX/X-2's launcher allocates thread stacks from its bss). Deactivation below checks borrowers under this same lock before reload can restore it.
    if (!m || !m->loaded || !memory_contains((uintptr_t)m->base, m->size, src, size)) return 0;
    uint64_t lo = m->data_off ? m->data_off : (m->ro_off ? m->ro_off : m->text_end);
    uint64_t hi = m->patch_off > 0 ? (uint64_t)m->patch_off : m->back_len ? m->back_off : m->size;
    uint64_t off = src - (uintptr_t)m->base, perm = 3;
    module_data_query(m, off, &lo, &hi, &perm);
    return perm == 3 && hi >= lo && memory_contains(lo, hi - lo, off, size);
}
int svc_nro_deactivate(module_t *m) {
    pthread_mutex_lock(&g_map_lock);
    uint64_t base = (uintptr_t)m->base;
    for (int i = 0; i < g_nmap; i++)
        if (g_map[i].src && g_map[i].src < base + m->size && base < g_map[i].src + g_map[i].size) {
            pthread_mutex_unlock(&g_map_lock); return 0;
        }
    m->loaded = 0;
    pthread_mutex_unlock(&g_map_lock); return 1;
}
static void map_source_query(uint64_t addr, uint64_t *base, uint64_t *size, uint32_t *attr, uint64_t *perm) {
    uint64_t lo = *base, remaining = *size; // the final free page can end at 2^64
    for (int i = 0; i < g_nmap; ++i) {
        if (!g_map[i].src) continue;
        uint64_t src = g_map[i].src, end = src + g_map[i].size;
        uint64_t lower = lo, upper = remaining;
        if (addr >= src && addr < end) {
            if (src > lower) lower = src;
            if (end - lo < upper) upper = end - lo;
            *attr = 1; *perm = 0; // Locked / IsBorrowed, not PermissionLocked (bit 4)
        } else if (end <= addr && end > lower) lower = end;
        else if (src > addr && src - lo < upper) upper = src - lo;
        remaining = upper - (lower - lo); lo = lower;
    }
    *base = lo; *size = remaining;
}

// Diagnostic DM_ALIAS_WINDOWS=<window MB>: every 30 s, the mapped memory of each window of that size in the alias region (windows aligned to the size in absolute addresses, counted from the page
// bitmap; windows with nothing mapped are left out). For sizing an allocator that reserves fixed, aligned windows and commits pages from each window's start: Unreal's FMallocBinned3 takes
// 74 pools of 512 MB (Octopath Traveler 0, main+0x9f748)
static void *alias_windows_thread(void *arg) {
    uint64_t win = (uint64_t)(uintptr_t)arg << 20, a0 = (uint64_t)(uintptr_t)g_alias, a1 = a0 + g_alias_cap;
    for (;;) {
        sleep(30);
        char line[8192] = {0}; size_t o = 0; uint64_t tot = 0;
        pthread_mutex_lock(&g_map_lock);
        for (uint64_t w = a0 & ~(win - 1); w < a1 && o < sizeof line - 64; w += win) {
            uint64_t n = 0, p0 = (w > a0 ? w - a0 : 0) >> 12, p1 = ((w + win < a1 ? w + win : a1) - a0) >> 12;
            for (uint64_t p = p0; p < p1; p++) n += atomic_load(&g_alias_bits[p >> 6]) >> (p & 63) & 1;
            if (n) { o += snprintf(line + o, sizeof line - o, " +%#llx:%.1f", (unsigned long long)(w - (a0 & ~(win - 1))), n * 4096 / 1048576.0); tot += n; }
        }
        pthread_mutex_unlock(&g_map_lock);
        LOG("[mem] alias windows of %llu MB (window offset:MB mapped), %.1f MB in all:%s", (unsigned long long)(win >> 20), tot * 4096 / 1048576.0, line);
    }
    return NULL;
}

// ---- Address regions ----
// The SDK's VammManager hands out the alias region as address regions. The rewriter's observation gates in the sdk (patch_nso.py "Address regions", placed by its symbols in any
// build) show each one: its size, where the request returns to in the game (the first return address outside the sdk on the frame chain: the function that asked, or its caller
// when it tail-called the SDK API, whose frame is gone by then), the SDK API it came through (such as StandardAllocator) and its address. With the page bitmaps that gives how much of each region a game uses, which decides how its reservations can fit an iPhone's alias region.
// A region of 256 MB or more is logged when made; DM_REGIONS=<file> writes the live table every 2 s (the NSP script's heap check reads it, with a Switch-sized DM_ALIAS_SIZE)
typedef struct { uint64_t off, size, via; char who[40]; } region_t;   // via: the outermost sdk return address on the way (the SDK API the request came through)
static region_t *g_rgn; static int g_nrgn, g_rgn_cap; static pthread_mutex_t g_rgn_lock = PTHREAD_MUTEX_INITIALIZER;   // grows as needed: Unity 6 takes all its memory as regions
static _Thread_local uint64_t t_rgn_size, t_rgn_via; static _Thread_local char t_rgn_who[40];
// Where a request at an sdk function's entry gate returns to in the game: buf gets "main+0x…", *via the outermost sdk return address on the way (0 = none)
static void guest_caller(const uint64_t *r, char *buf, size_t n, uint64_t *via) {
    // at the function's entry the return address is the x30 the gate block pushed (at the block's sp, regs[99]: x29, x30; entry.S), x30 itself holds the gate's own
    uint64_t lr = ((const uint64_t *)(uintptr_t)r[99])[1], fp = r[29]; module_t *m = module_of((void *)(uintptr_t)lr);
    *via = 0;
    for (int i = 0; i < 32 && m && !strcmp(m->name, "sdk"); i++) {
        *via = lr - (uint64_t)(uintptr_t)m->base;   // AArch64 frame records: [fp] = the caller's fp, [fp + 8] = its return address
        uint64_t rec[2];   // read safely: static constructors run on the host's main thread, whose stack is outside the guest block
        if (!fp || (fp & 15) || plat_mem_read(fp, rec, sizeof rec)) break;
        lr = rec[1]; fp = rec[0]; m = module_of((void *)(uintptr_t)lr);
    }
    if (m) snprintf(buf, n, "%s+%#llx", m->name, (unsigned long long)(lr - (uint64_t)(uintptr_t)m->base));
    else snprintf(buf, n, "%#llx", (unsigned long long)lr);
}
static void region_ask(uint64_t *r, int param) {
    (void)param;
    t_rgn_size = r[2]; guest_caller(r, t_rgn_who, sizeof t_rgn_who, &t_rgn_via);
    // host-side diagnostic: only a request that CANNOT fit in the alias region even with zero fragmentation is a provable failure; surface it.
    // This is NOT alias_room(): alias_room subtracts STDALLOC_LATER, rounds to 32 MiB and ignores freed VA holes below `reach`, and is only for upfront
    // stdalloc_init / ue_region sizing; comparing every AllocateAddressRegion against it would emit false [RED] lines for allocations that succeed.
    // Physical mapping is still independently bounded by app_pool (MapPhysicalMemory mem_map_limit); this does not request memory.
    mem_init();   // ensure g_alias_cap is initialized
    pthread_mutex_lock(&g_rgn_lock);
    int n = g_nrgn;
    uint64_t live = 0;   // total VA currently held by live regions; saturate on overflow
    for (int i = 0; i < n; i++) {
        uint64_t sz = g_rgn[i].size;
        if (live > UINT64_MAX - sz) live = UINT64_MAX; else live += sz;
    }
    pthread_mutex_unlock(&g_rgn_lock);
    uint64_t cap = g_alias_cap;
    if (cap && (live >= cap || t_rgn_size > cap - live))   // cap - live > 0 here (live < cap); no underflow
        LOG("[RED] address region request %.2f GB (%#llx) returning to %s cannot fit in the alias region: live %.2f GB, alias cap %.2f GB, %d regions",
            t_rgn_size / 1073741824.0, (unsigned long long)t_rgn_size, t_rgn_who, live / 1073741824.0, cap / 1073741824.0, n);
}
static void region_got(uint64_t *r, int param) {
    mem_init();
    uint64_t a = param >= 0 && param < 31 ? r[param] : 0, ab = (uint64_t)(uintptr_t)g_alias;
    if (a < ab || a - ab >= g_alias_cap) {   // a region returned outside the alias region: not tracked; surface it instead of silently dropping
        LOG("[RED] address region returned outside the alias region: at %#llx, alias %#llx+%#zx, requested %#llx, returning to %s",
            (unsigned long long)a, (unsigned long long)ab, g_alias_cap, (unsigned long long)t_rgn_size, t_rgn_who);
        return;
    }
    pthread_mutex_lock(&g_rgn_lock);
    if (g_nrgn == g_rgn_cap) {
        region_t *t = realloc(g_rgn, sizeof *t * (size_t)(g_rgn_cap ? 2 * g_rgn_cap : 256));
        if (t) { g_rgn = t; g_rgn_cap = g_rgn_cap ? 2 * g_rgn_cap : 256; }
    }
    int kept = g_nrgn < g_rgn_cap;
    if (kept) { g_rgn[g_nrgn].off = a - ab; g_rgn[g_nrgn].size = t_rgn_size; g_rgn[g_nrgn].via = t_rgn_via; memcpy(g_rgn[g_nrgn].who, t_rgn_who, sizeof t_rgn_who); g_nrgn++; }
    pthread_mutex_unlock(&g_rgn_lock);
    if (!kept) { static _Atomic int once; if (!atomic_fetch_add(&once, 1)) LOG("[RED] address region table: out of memory at %d regions, later ones are not in it", g_nrgn); }
    if (t_rgn_size >= 0x10000000) LOG("[mem] address region %.2f GB at alias +%.2f GB, returning to %s", t_rgn_size / 1073741824.0, (a - ab) / 1073741824.0, t_rgn_who);
}
static void region_free(uint64_t *r, int param) {
    (void)param;
    uint64_t off = r[1] - (uint64_t)(uintptr_t)g_alias;
    pthread_mutex_lock(&g_rgn_lock);
    for (int i = 0; i < g_nrgn; i++) if (g_rgn[i].off == off) { g_rgn[i] = g_rgn[--g_nrgn]; break; }
    pthread_mutex_unlock(&g_rgn_lock);
}
// ---- StandardAllocator's address space ----
// With virtual address memory, StandardAllocator::Initialize(nullptr, size) takes a region of size from the alias region and lays its heap out over all of it (CentralHeap), and
// games pass sizes made for the Switch's 64 GB alias region: Pokémon Legends: Z-A 12 GB, Pokémon Scarlet 12 GB, Paper Mario: The Thousand-Year Door 62 GB, Absolum 40 GB. Where the
// size is more than the alias region has room for, the request would fail (an nn::diag abort in nninitStartup), so the gate at the function's entry (patch_nso.py) gives it the room
// instead: the alias region less the regions already made (at least the SDK's 62 MB node area) and 256 MB for regions made later, in 32 MB steps; the profile key stdalloc_cap sets
// it instead (Absolum's .NET garbage collector takes 1.5 GB after it). The SDK lays the region out from that size, so it holds; the pool, not the region, bounds what the heap
// can map. A workaround for the iPhone's address space, not the game: with room for the request (a Switch-sized DM_ALIAS_SIZE) nothing changes. Found by symbol in every sdk
#define STDALLOC_LATER 0x10000000ull
// What the alias region has room for in one more region: past the end of the regions made so far, less STDALLOC_LATER for those made later, in 32 MB steps (0 = none)
static uint64_t alias_room(void) {
    mem_init();
    uint64_t reach = 0x3e00000;   // the node area with the SDK-wide cut (sdk_patches.py); a build without it keeps 1 GB, and a 12 GB request fails there as before
    pthread_mutex_lock(&g_rgn_lock);
    for (int i = 0; i < g_nrgn; i++) if (g_rgn[i].off + g_rgn[i].size > reach) reach = g_rgn[i].off + g_rgn[i].size;
    pthread_mutex_unlock(&g_rgn_lock);
    return g_alias_cap > reach + STDALLOC_LATER ? (g_alias_cap - reach - STDALLOC_LATER) & ~0x1ffffffull : 0;
}
static void stdalloc_init(uint64_t *r, int param) {
    (void)param;
    if (r[1]) return;   // a heap over memory the game passes in: no address region
    uint64_t cap = DM_GAME_STDALLOC_CAP ? DM_GAME_STDALLOC_CAP : alias_room();
    if (!cap) {   // no address space in the alias region (and no profile stdalloc_cap): can't shrink the request
        char who0[40]; uint64_t via0; guest_caller(r, who0, sizeof who0, &via0);
        LOG("[RED] StandardAllocator::Initialize(nullptr, %.2f GB) returning to %s: no alias address space (g_alias_cap %#zx), request left as-is",
            r[2] / 1073741824.0, who0, g_alias_cap);
        return;
    }
    if (r[2] <= cap) return;
    char who[40]; uint64_t via; guest_caller(r, who, sizeof who, &via);
    LOG("[mem] StandardAllocator::Initialize(nullptr, %.2f GB) returning to %s: %.2f GB of address space, %s", r[2] / 1073741824.0, who, cap / 1073741824.0,
        DM_GAME_STDALLOC_CAP ? "the profile's stdalloc_cap" : "what the alias region has room for (the profile key stdalloc_cap sets it)");
    r[2] = cap;
}
// ---- Unreal's engine region ----
// Unreal Engine 4 / 5's nninitStartup reserves one address region for the engine, which the engine hands out itself: 62 GB by default (16 GB in Unreal Engine 4.18), made for the
// Switch's 64 GB alias region. The rewriter's gate on the store of its size right before the reservation (dm/tools/ue_region.py, in any Unreal main) gives it what the alias region
// has room for, as StandardAllocator's gate above: the size variable (the register the gate number names) and the request (x1) both take it, so the engine lays the region out from
// the size it got. -SwitchVirtualAddressSpaceSize= gives a size too, but UE 4.26 then skips the reservation (Pikmin 4); a smaller size given that way stays. A workaround for the
// iPhone's address space, not the game: with room for the request (a Switch-sized DM_ALIAS_SIZE) nothing changes
static void ue_region(uint64_t *r, int param) {
    if (param < 1 || param > 28 || param == 18) return;
    uint64_t cap = alias_room();
    if (!cap) {   // no address space in the alias region: can't shrink the reservation
        LOG("[RED] Unreal's engine region: %.2f GB asked, no alias address space (g_alias_cap %#zx), request left as-is", r[param] / 1073741824.0, g_alias_cap);
        return;
    }
    if (r[param] <= cap) return;
    LOG("[mem] Unreal's engine region: %.2f GB asked, %.2f GB of address space, what the alias region has room for", r[param] / 1073741824.0, cap / 1073741824.0);
    r[param] = r[1] = cap;
}
// ---- Snowdrop's three-pool page allocator ----
#ifndef DM_GAME_SNOWDROP_LARGE
#define DM_GAME_SNOWDROP_LARGE (2048ull << 20)
#define DM_GAME_SNOWDROP_512K  (512ull << 20)
#define DM_GAME_SNOWDROP_64K   (1280ull << 20)
#endif
#define SNOWDROP_POOL_ORIG  UINT64_C(0x100000000)   // 4 GB per range
#define SNOWDROP_TOTAL_ORIG UINT64_C(0x300000000)   // 12 GB combined
static _Atomic uint64_t g_snowdrop_large_pages = SNOWDROP_POOL_ORIG >> 16;   // 65,536 pages (4 GB)
static void snowdrop_pools(uint64_t *r, int param) {
    unsigned xs = (unsigned)param & 31u, xb = ((unsigned)param >> 5) & 31u;
    size_t field = (size_t)((unsigned)param >> 10) << 3;
    if (xs < 19 || xs > 28 || xb < 19 || xb > 28) die("OBS_SNOWDROP_POOLS bad registers xs=%u xb=%u", xs, xb);
    const char *keep = getenv("DM_KEEP_ALIAS_CUTS");
    int force_compact = keep && *keep && strcmp(keep, "0") != 0;
    uint64_t room = alias_room();
    if (!force_compact && room >= SNOWDROP_TOTAL_ORIG) {
        r[0] = r[xb] = SNOWDROP_TOTAL_ORIG;
        atomic_store(&g_snowdrop_large_pages, SNOWDROP_POOL_ORIG >> 16);
        LOG("[mem] Snowdrop three-pool allocator: keeping native 12.00 GB (4 + 4 + 4 GB; %.2f GB alias room)", room / 1073741824.0);
        return;
    }
    uint64_t *sizes = (uint64_t *)(uintptr_t)(r[xs] + field);
    if (sizes[0] != SNOWDROP_POOL_ORIG || sizes[1] != SNOWDROP_POOL_ORIG || sizes[2] != SNOWDROP_POOL_ORIG) {
        LOG("[RED] [mem] Snowdrop three-pool allocator fields at +%#zx do not hold 4 GB (%#llx %#llx %#llx); keeping native 12.00 GB",
            field, (unsigned long long)sizes[0], (unsigned long long)sizes[1], (unsigned long long)sizes[2]);
        r[0] = r[xb] = SNOWDROP_TOTAL_ORIG;
        atomic_store(&g_snowdrop_large_pages, SNOWDROP_POOL_ORIG >> 16);
        return;
    }
    uint64_t large = DM_GAME_SNOWDROP_LARGE, p512 = DM_GAME_SNOWDROP_512K, p64 = DM_GAME_SNOWDROP_64K;
    uint64_t total = large + p512 + p64;
    sizes[0] = p64; sizes[1] = p512; sizes[2] = large;
    r[0] = r[xb] = total;
    atomic_store(&g_snowdrop_large_pages, large >> 16);
    LOG("[mem] Snowdrop three-pool allocator: %.2f GB (large %llu MB, 512 KB %llu MB, 64 KB %llu MB; %.2f GB alias room%s)",
        total / 1073741824.0, (unsigned long long)(large >> 20), (unsigned long long)(p512 >> 20), (unsigned long long)(p64 >> 20),
        room / 1073741824.0, force_compact ? ", DM_KEEP_ALIAS_CUTS" : "");
}
static void snowdrop_pages(uint64_t *r, int param) {
    (void)param;
    r[5] = atomic_load(&g_snowdrop_large_pages);
}
// ---- Monolith's 60 GB allocator ----
#define MONOLITH_REGION_ORIG UINT64_C(0xf00000000)   // 60 GB
#define MONOLITH_FIRST_ARENA UINT64_C(0x100020000)   // 4 GB + 128 KB
static _Atomic int g_monolith_calls;
static _Atomic uint64_t g_monolith_reserved;
static void monolith_region(uint64_t *r, int param) {
    int total = param > 0 ? param : 1;
    int idx = atomic_fetch_add(&g_monolith_calls, 1);
    int remaining = total > idx ? total - idx : 1;
    uint64_t room = alias_room();
    if (idx > 0) {
        pthread_mutex_lock(&g_rgn_lock);
        int nrgn = g_nrgn;
        pthread_mutex_unlock(&g_rgn_lock);
        if (nrgn == 0) {
            uint64_t prev = atomic_load(&g_monolith_reserved);
            room = room > prev ? (room - prev) & ~0x1ffffffull : 0;
        }
    }
    if (room >= MONOLITH_REGION_ORIG * (uint64_t)remaining) {
        r[0] = MONOLITH_REGION_ORIG;
        atomic_fetch_add(&g_monolith_reserved, MONOLITH_REGION_ORIG);
        LOG("[mem] Monolith allocator region: keeping native 60.00 GB (container %d/%d, %.2f GB alias room)",
            idx + 1, total, room / 1073741824.0);
        return;
    }
    uint64_t cap = (room / (uint64_t)remaining) & ~0x1ffffffull;
    if (cap > MONOLITH_REGION_ORIG) cap = MONOLITH_REGION_ORIG;
    if (cap <= MONOLITH_FIRST_ARENA + (256ULL << 20))
        LOG("[RED] [mem] Monolith allocator region: %.2f GB alias room (%d container%s -> %.2f GB each) leaves too little room beyond the 4.00 GB first arena (requires a larger DM_ALIAS_SIZE)",
            room / 1073741824.0, total, total == 1 ? "" : "s", cap / 1073741824.0);
    else if (DM_GAME_MEM_MAP_LIMIT && cap <= app_pool())
        LOG("[RED] [mem] Monolith allocator region: %.2f GB does not exceed the %.2f GB application pool (the startup physical-memory probe needs more alias room)",
            cap / 1073741824.0, app_pool() / 1073741824.0);
    if (!cap) {
        r[0] = MONOLITH_REGION_ORIG;
        return;
    }
    r[0] = cap;
    atomic_fetch_add(&g_monolith_reserved, cap);
    LOG("[mem] Monolith allocator region: 60.00 GB asked -> %.2f GB of address space (container %d/%d, %.2f GB alias room)",
        cap / 1073741824.0, idx + 1, total, room / 1073741824.0);
}
// ---- Switch 2 RE Engine virtual allocator (32 GB) and GPU pool budget cap (16 GB) ----
#define RE_ENGINE_VA_ORIG      UINT64_C(0x800000000)   // 32 GB
#define RE_ENGINE_GPU_ORIG     UINT64_C(0x400000000)   // 16 GB
#define RE_ENGINE_VA_COMPACT   UINT64_C(0x50000000)    // 1.25 GB
#define RE_ENGINE_GPU_COMPACT  UINT64_C(0xb0000000)    // 2.75 GB
#define RE_ENGINE_COMPACT_ROOM UINT64_C(0x108000000)   // 4.125 GB
static _Atomic uint64_t g_re_va_size;
static _Atomic uint64_t g_re_gpu_cap;
static void re_engine_region(uint64_t *r, int param) {
    unsigned reg = (unsigned)param & 31u;
    int is_gpu = ((unsigned)param >> 5) & 1;
    if (reg > 28 || reg == 18) die("OBS_RE_ENGINE_REGION bad register x%u", reg);
    uint64_t va = atomic_load_explicit(&g_re_va_size, memory_order_acquire);
    uint64_t gpu = atomic_load_explicit(&g_re_gpu_cap, memory_order_acquire);
    if (!va) {
        const char *keep = getenv("DM_KEEP_ALIAS_CUTS");
        int force_compact = keep && *keep && strcmp(keep, "0") != 0;
        uint64_t room = alias_room();
        uint64_t pool_bound = app_pool();
        if (!pool_bound || pool_bound > RE_ENGINE_GPU_ORIG) pool_bound = RE_ENGINE_GPU_ORIG;
        if (!force_compact && room >= RE_ENGINE_VA_ORIG + pool_bound) {
            va = RE_ENGINE_VA_ORIG;
            gpu = RE_ENGINE_GPU_ORIG;
        } else if (force_compact || room <= RE_ENGINE_COMPACT_ROOM) {
            va = RE_ENGINE_VA_COMPACT;
            gpu = RE_ENGINE_GPU_COMPACT;
        } else {
            uint64_t gpu_share = ((room * 7) / 15) & ~UINT64_C(0x3fffff);
            if (gpu_share < RE_ENGINE_GPU_COMPACT) gpu_share = RE_ENGINE_GPU_COMPACT;
            if (gpu_share >= pool_bound) {
                gpu = RE_ENGINE_GPU_ORIG;
                gpu_share = pool_bound;
            } else {
                gpu = gpu_share;
            }
            va = room > gpu_share ? ((room - gpu_share) & ~UINT64_C(0x1ffffff)) : RE_ENGINE_VA_COMPACT;
            if (va < RE_ENGINE_VA_COMPACT) va = RE_ENGINE_VA_COMPACT;
            if (va > RE_ENGINE_VA_ORIG) va = RE_ENGINE_VA_ORIG;
        }
        uint64_t expect = 0;
        pthread_mutex_lock(&g_rgn_lock);
        if (!atomic_load_explicit(&g_re_va_size, memory_order_relaxed)) {
            atomic_store_explicit(&g_re_gpu_cap, gpu, memory_order_relaxed);
            atomic_store_explicit(&g_re_va_size, va, memory_order_release);
            expect = 1;
        } else {
            va = atomic_load_explicit(&g_re_va_size, memory_order_acquire);
            gpu = atomic_load_explicit(&g_re_gpu_cap, memory_order_relaxed);
        }
        pthread_mutex_unlock(&g_rgn_lock);
        if (expect) {
            if (va == RE_ENGINE_VA_ORIG && gpu == RE_ENGINE_GPU_ORIG)
                LOG("[mem] RE Engine Switch 2 allocator: keeping native 32.00 GB VA and 16.00 GB GPU cap (%.2f GB alias room)",
                    room / 1073741824.0);
            else
                LOG("[mem] RE Engine Switch 2 allocator: %.2f GB VA and %.2f GB GPU cap (%.2f GB alias room%s)",
                    va / 1073741824.0, gpu / 1073741824.0, room / 1073741824.0,
                    force_compact ? ", DM_KEEP_ALIAS_CUTS" : "");
        }
    }
    r[reg] = is_gpu ? gpu : va;
}
__attribute__((constructor)) static void regions_attach(void) {
    gate_obs_set(OBS_REGION_ASK, region_ask); gate_obs_set(OBS_REGION_GOT, region_got); gate_obs_set(OBS_REGION_FREE, region_free);
    gate_obs_set(OBS_STDALLOC_INIT, stdalloc_init); gate_obs_set(OBS_UE_REGION, ue_region);
    gate_obs_set(OBS_SNOWDROP_POOLS, snowdrop_pools); gate_obs_set(OBS_SNOWDROP_PAGES, snowdrop_pages);
    gate_obs_set(OBS_MONOLITH_REGION, monolith_region);
    gate_obs_set(OBS_RE_ENGINE_REGION, re_engine_region);
}
// Pages set in a bitmap's bits [lo, hi), a word at a time: a 62 GB region is 16 million pages, counted under g_map_lock, which every MapPhysicalMemory takes
static uint64_t bits_set(_Atomic uint64_t *b, uint64_t lo, uint64_t hi) {
    uint64_t n = 0;
    for (; lo < hi && (lo & 63); lo++) n += atomic_load(&b[lo >> 6]) >> (lo & 63) & 1;
    for (; lo + 64 <= hi; lo += 64) n += (uint64_t)__builtin_popcountll(atomic_load(&b[lo >> 6]));
    for (; lo < hi; lo++) n += atomic_load(&b[lo >> 6]) >> (lo & 63) & 1;
    return n;
}
// The first and last bit set in [lo, hi) (-1 when none), skipping empty words
static void bits_span(const uint64_t *b, uint64_t lo, uint64_t hi, int64_t *first, int64_t *last) {
    *first = *last = -1;
    for (uint64_t i = lo; i < hi; ) {
        uint64_t w = b[i >> 6] >> (i & 63);
        if (!w) { i = (i | 63) + 1; continue; }
        i += (uint64_t)__builtin_ctzll(w);
        if (i >= hi) break;
        if (*first < 0) *first = (int64_t)i;
        *last = (int64_t)i; i++;
    }
}
// The table: alias offset, size, where the request returns to, bytes mapped now (4 KB pages), the part ever opened (host pages: from its first to its last, region-relative),
// the sdk offset it came through
static void *regions_thread(void *arg) {
    const char *path = arg; char tmp[1024]; snprintf(tmp, sizeof tmp, "%s.partial", path);
    uint64_t hpg = (uint64_t)getpagesize();
    for (;;) {
        FILE *f = fopen(tmp, "w");
        if (f) {
            fprintf(f, "# alias region %#llx; offset\tsize\treturns to\tmapped\tfirst opened\tend of the last opened (region-relative; - = none)\tvia (sdk offset)\n", (unsigned long long)g_alias_cap);
            pthread_mutex_lock(&g_rgn_lock); int n = g_nrgn; region_t *t = malloc(sizeof *t * (size_t)(n ? n : 1)); if (t && n) memcpy(t, g_rgn, sizeof *t * (size_t)n); pthread_mutex_unlock(&g_rgn_lock);
            pthread_mutex_lock(&g_map_lock);
            for (int i = 0; t && i < n; i++) {
                uint64_t lo = t[i].off, hi = t[i].off + t[i].size > g_alias_cap ? g_alias_cap : t[i].off + t[i].size, mapped = bits_set(g_alias_bits, lo >> 12, hi >> 12);
                int64_t first, last; bits_span(g_alias_exposed, lo / hpg, (hi + hpg - 1) / hpg, &first, &last);
                char fo[24] = "-", lo2[24] = "-";
                if (first >= 0) { snprintf(fo, sizeof fo, "%#llx", (unsigned long long)((uint64_t)first * hpg > lo ? (uint64_t)first * hpg - lo : 0));
                                  snprintf(lo2, sizeof lo2, "%#llx", (unsigned long long)((uint64_t)(last + 1) * hpg - lo)); }
                fprintf(f, "%#llx\t%#llx\t%s\t%#llx\t%s\t%s\t%#llx\n", (unsigned long long)t[i].off, (unsigned long long)t[i].size, t[i].who, (unsigned long long)mapped * 4096, fo, lo2,
                        (unsigned long long)t[i].via);
            }
            pthread_mutex_unlock(&g_map_lock); free(t);
            fclose(f); rename(tmp, path);
        }
        sleep(2);
    }
    return NULL;
}

int svc_thread(int num, uint64_t *regs);   // hle_thread.c: thread and synchronization kind

uint64_t svc_dispatch(int num, uint64_t *regs, uint64_t orig_addr) {
    { void hlecount_svc(int); hlecount_svc(num); }   // DM_HLECOUNT: svc counts by number
    mem_init();
    if (svc_thread(num, regs)) return regs[0];
    switch (num) {
    case 0x01: {  // SetHeapSize(out_addr*, size)  → x1 = heap base
        size_t size = regs[1];
        // Larger than the heap region: ResultOutOfMemory (0xD001), as Horizon's KPageTable::SetHeapSize returns. nn::os::SetMemoryHeapSize turns only that, 103 and LimitReached into
        // os::ResultOutOfMemory and aborts on anything else; Donkey Kong Country: Tropical Freeze finds its heap size by a binary search between 3 and 6 GB, which needs the error back
        if (size > g_heap_cap) { LOG("SetHeapSize OOM: req %#zx > cap %#zx", size, g_heap_cap); regs[0] = 0xD001; return 0; }
        pthread_mutex_lock(&g_map_lock);
        size_t previous = g_heap_cur;
        if (size < previous && map_source_busy((uintptr_t)g_heap + size, previous - size)) {
            pthread_mutex_unlock(&g_map_lock); regs[0] = 0xD401; return 0;
        }
        uint64_t bss = big_bss_bytes(), image = image_bytes(), base = base_used_bytes();
        uint64_t alias = DM_GAME_MEM_MAP_LIMIT ? (uint64_t)atomic_load(&g_alias_mapped) : 0;
        uint64_t charged = base + alias;
        uint64_t pool = app_pool();
        if (charged > pool || size > pool - charged) {   // ResultLimitReached; games retry in 2 MB decrements
            static int once; if (!once++) LOG("[mem] SetHeapSize %#zx + base %#llx (modules %#zx, mem_used %#llx, bss %#llx) + alias %#llx > app pool %#llx",
                                              size, (unsigned long long)base, (size_t)(image >= bss ? image - bss : 0),
                                              (unsigned long long)DM_GAME_MEM_USED, (unsigned long long)bss,
                                              (unsigned long long)alias, (unsigned long long)pool);
            pthread_mutex_unlock(&g_map_lock); regs[0] = 0x10801; return 0;
        }
        int rc = 0;
        if (size > g_heap_cur) { dm_gfx_guest_open(g_heap + g_heap_cur, size - g_heap_cur); rc = mprotect(g_heap + g_heap_cur, size - g_heap_cur, PROT_READ | PROT_WRITE); }
        else if (size < g_heap_cur) (void)guest_release((uintptr_t)g_heap + size, (uintptr_t)g_heap + g_heap_cur);
        if (rc) { int err = errno; maps_red("SetHeapSize mprotect", (uintptr_t)g_heap + g_heap_cur, size - g_heap_cur, err); die("SetHeapSize mprotect failed: req=%#zx errno=%d", size, err); }
        if (g_flag.svc) LOG("SetHeapSize %#zx -> base %p mprotect=%d errno=%d", size, g_heap, rc, errno);
        else if (size > g_heap_cur) LOG("[mem] heap %.2f GB (heap region %.2f GB)", size / 1073741824.0, g_heap_cap / 1073741824.0);
        g_heap_cur = size;
        pthread_mutex_unlock(&g_map_lock);
        regs[0] = 0; regs[1] = (uint64_t)g_heap; return 0;
    }
    case 0x02: case 0x03: { // Permission/attribute stubs must not modify a borrowed source.
        uint64_t addr = regs[0], size = regs[1];
        pthread_mutex_lock(&g_map_lock);
        int busy = size > UINT64_MAX - addr || (size && map_source_busy(addr, size));
        pthread_mutex_unlock(&g_map_lock);
        regs[0] = busy ? 0xD401 : 0; return 0;
    }
    case 0x04: {  // MapMemory(dst, src, size): when creating a thread the SDK moves the stack on the heap into the stack region
        uint64_t dst = regs[0], src = regs[1], size = regs[2];
        uint32_t result = map_arguments(dst, src, size);
        if (result) { regs[0] = result; return 0; }
        pthread_mutex_lock(&g_map_lock);
        char why[400] = "";
        if (map_find(dst, size)) { result = 0xD401; snprintf(why, sizeof why, "the destination is mapped already"); }
        else if (map_source_busy(src, size)) { result = 0xD401; snprintf(why, sizeof why, "the source is mapped elsewhere"); }
        else if (!map_source_backed(src, size)) {
            result = 0xD401; void dm_ue_heap_why(uint64_t a, uint64_t n, char *buf, size_t len);   // hle_uemalloc.c
            char h[160]; dm_ue_heap_why(src, size, h, sizeof h); snprintf(why, sizeof why, "the source is not backed memory: %s", h);
        }
        else if (g_nmap == MAX_MAP) { result = 0xCE01; snprintf(why, sizeof why, "%d mappings already", MAX_MAP); }
        if (result) { pthread_mutex_unlock(&g_map_lock); regs[0] = result; LOG("[RED] MapMemory refused (%#x): %#llx <- %#llx +%#llx: %s", result, (unsigned long long)dst, (unsigned long long)src, (unsigned long long)size, why); return 0; }
        // Apple pages are 16K, Horizon pages 4K: the accessible region is extended to a 16K boundary (the extra pages opened are unused pages of the same region, semantics unaffected)
        uint64_t mask = (size_t)getpagesize() - 1;
        uint64_t lo = dst & ~mask, hi = (dst + size + mask) & ~mask;
        if (mprotect((void *)lo, hi - lo, PROT_READ | PROT_WRITE)) die("MapMemory mprotect errno=%d", errno);
        dm_guest_write_prepare((void *)lo, hi - lo);
        memcpy((void *)dst, (void *)src, size);   // move semantics: the source region is not accessed while mapped (Horizon makes it inaccessible)
        map_add(dst, size, src, 0x0B /*MappedMemory*/);
        pthread_mutex_unlock(&g_map_lock);
        { static _Atomic int nl; if (g_flag.svc || atomic_fetch_add(&nl, 1) < 256) LOG("MapMemory %#llx <- %#llx +%#llx", dst, src, size); }
        regs[0] = 0; return 0;
    }
    case 0x05: {  // UnmapMemory(dst, src, size): contents are moved back to the source region; a 16K page may be shared with an adjacent mapping, permissions are not revoked
        uint64_t dst = regs[0], src = regs[1], size = regs[2];
        uint32_t result = map_arguments(dst, src, size);
        if (result) { regs[0] = result; return 0; }
        pthread_mutex_lock(&g_map_lock);
        int k = map_find(dst, size);
        if (!k || !src || g_map[k - 1].base != dst || g_map[k - 1].size != size || g_map[k - 1].src != src) {
            pthread_mutex_unlock(&g_map_lock); LOG("UnmapMemory does not match a mapping %#llx+%#llx", dst, size); regs[0] = 0xD401; return 0; }
        dm_guest_write_prepare((void *)src, size);
        memcpy((void *)src, (void *)dst, size);
        map_del(k - 1);
        guest_drop_pages(dst, size);
        pthread_mutex_unlock(&g_map_lock);
        { static _Atomic int nl; if (g_flag.svc || atomic_fetch_add(&nl, 1) < 256) LOG("UnmapMemory %#llx -> %#llx +%#llx (contents copied back)", dst, src, size); }
        regs[0] = 0; return 0;
    }
    case 0x06: {  // QueryMemory(MemoryInfo* out, PageInfo* pout, addr) → x1 = pageinfo
        uint64_t mi = regs[0], addr = regs[2];
        // MemoryInfo: base(0) size(8) state(0x10) attr(0x14) perm(0x18) ...
        uint8_t *a = (uint8_t *)addr;
        uint64_t base, size, state, perm;
        uint32_t attr = 0;
        int k;
        pthread_mutex_lock(&g_map_lock);   // the registry branches read g_map; the other branches are cheap, so the lock simply spans the whole chain
        uint64_t ab = (uintptr_t)g_alias, ae = ab + g_alias_cap, rb = 0, rn = 0;
        int mapped = 0, in_alias = addr >= ab && addr < ae;
        if (in_alias) alias_query(addr, &rb, &rn, &mapped);
        if (a >= g_heap && a < g_heap + g_heap_cur) { base=(uint64_t)g_heap; size=g_heap_cur; state=5/*Heap*/; perm=3; }
        else if ((k = map_find(addr, 1))) { base=g_map[k-1].base; size=g_map[k-1].size; state=g_map[k-1].state; perm=3; }
        else if (in_alias && mapped) { base=rb; size=rn; state=5; perm=3; }
        else if (a >= g_as && a < g_as + g_reserve) {   // free: up to the adjacent mapping/heap boundary
            uint64_t lo = (uint64_t)g_as, hi = (uint64_t)g_as + g_reserve;
            if (a >= g_heap) lo = (uint64_t)g_heap + g_heap_cur;
            else if (hi > (uint64_t)g_heap) hi = (uint64_t)g_heap;
            if (in_alias) {
                if (rb > ab && rb > lo) lo = rb;
                if (rb + rn < ae && rb + rn < hi) hi = rb + rn;
            } else if (g_alias_cap && addr < ab) {
                alias_query(ab, &rb, &rn, &mapped);
                uint64_t edge = mapped ? ab : rb + rn;
                if ((mapped || edge < ae) && edge < hi) hi = edge;
            } else if (g_alias_cap) {
                alias_query(ae - 1, &rb, &rn, &mapped);
                uint64_t edge = mapped ? ae : rb;
                if ((mapped || edge > ab) && edge > lo) lo = edge;
            }
            for (int i = 0; i < g_nmap; i++) {
                uint64_t e = g_map[i].base + g_map[i].size;
                if (e <= addr && e > lo) lo = e;
                if (g_map[i].base > addr && g_map[i].base < hi) hi = g_map[i].base;
            }
            base=lo; size=hi-lo; state=0; perm=0; }
        else if (module_of(a)) {
            // Loaded module: report the regions in Horizon's layout -- code [0, ro) Code+RX, read-only [ro, data) Code+R, data and bss [data, patch area) CodeData+RW.
            // The SDK's C++ exception unwinding (nn::ro::detail::GetExceptionInfo) walks back from the PC over "Code+RX" regions to find the module start, forward over Code then CodeData to find its end, then reads MOD0 at the module start for .eh_frame_hdr.
            // Previously "the 4 KiB page around it, Code+RX" was reported: the backward walk ran on into other memory, found no MOD0 and aborted (Engage's IL2CPP throws a C++ exception for every managed exception).
            // The rewriter's patch area is reported as CodeData+RX: modules sit back to back in the host, and an executable patch area reported as Code+RX would merge the previous module into the backward walk
            // Modules with the patch area before the base (patch_off < 0): the patch area is reported alone as CodeData+RX, and data and bss run to the end of the image, or to a back patch area
            // (patch_nso.py TWO), which is reported as CodeData+RX like a patch area after the image
            module_t *mm = module_of(a); uint64_t off = (uint64_t)(a - mm->base), mb = (uint64_t)mm->base;
            uint64_t ro = mm->ro_off ? mm->ro_off : mm->text_end, da = mm->data_off ? mm->data_off : ro, pa = mm->patch_off > 0 ? (uint64_t)mm->patch_off : mm->back_len ? mm->back_off : mm->size;
            if (a < mm->base)  { base = mb + mm->patch_off; size = mm->patch_len; state = 4/*CodeData*/; perm = 5; }
            else if (off < ro) { base = mb;      size = ro;            state = 3/*Code*/;     perm = 5; }
            else if (off < da) { base = mb + ro; size = da - ro;       state = 3/*Code*/;     perm = 1; }
            else if (off < pa) { base = mb + da; size = pa - da;       state = 4/*CodeData*/; perm = 3; }
            else               { base = mb + pa; size = mm->size - pa; state = 4/*CodeData*/; perm = 5; }
            if (state == 4 && perm == 3) {
                uint64_t lo = base - mb, hi = lo + size;
                module_data_query(mm, off, &lo, &hi, &perm);
                base = mb + lo; size = hi - lo;
            }
        }
        else {
            // The address lies in "the current host thread's stack": report the whole stack (state 0xB = stack). When the SDK initializes the main thread record it queries here with the sp at that moment and takes the reported range as the main thread stack;
            // later nn::os::GetCurrentStackInfo asserts that sp is still inside that range and aborts if not. Previously every address outside the guest address space was reported as "the 4 KiB page containing it",
            // so the main thread stack was recorded as one page. Whether the sp at init and a later sp share a page depends on the absolute position of the host stack top, which moves with the total length of environment variables / launch arguments (a different environment occasionally aborts at startup).
            uint64_t top, ssz; plat_thread_stack(&top, &ssz);
            if (addr < top && addr >= top - ssz) { base = top - ssz; size = ssz; state = 0xB/*Stack*/; perm = 3; }
            // Other host memory: report "free, no permissions" (the 4 KiB page around it) as Horizon does for unmapped addresses. It used to report Code+RX, and GetExceptionInfo walking back from main merged on through host memory down to 0
            else { base=addr & ~0xFFFull; size=0x1000; state=0/*Free*/; perm=0; } }
        map_source_query(addr, &base, &size, &attr, &perm);
        pthread_mutex_unlock(&g_map_lock);
        if (mi) {
            struct { uint64_t base, size; uint32_t state, attr, perm, ipc, device, reserved; }
                out = {base, size, (uint32_t)state, attr, (uint32_t)perm, 0, 0, 0};
            _Static_assert(sizeof out == 40, "MemoryInfo ABI size");
            memcpy((void *)(uintptr_t)mi, &out, sizeof out);
        }
        regs[0] = 0; regs[1] = 0; return 0;
    }
    case 0x2C: case 0x2D: {  // MapPhysicalMemory / UnmapPhysicalMemory(addr, size): only allowed inside the alias region (used by the SDK's VammManager)
        uintptr_t a = regs[0]; size_t size = regs[1];
        if (!size || ((a | size) & 0xfff) || !memory_contains((uintptr_t)g_alias, g_alias_cap, a, size)) {
            LOG("SVC %#x outside the alias region %p+%#zx", num, (void *)a, size); regs[0] = 0xD401; return 0;
        }
        pthread_mutex_lock(&g_map_lock);
        // The SDK extends committed windows across borrowed stack sources
        // (Raging Loop, StandardAllocator). Recommit preserves every live byte;
        // only decommit can invalidate backing required for eventual copyback.
        if (num == 0x2D && map_source_busy(a, size)) { pthread_mutex_unlock(&g_map_lock); regs[0] = 0xD401; return 0; }
        uint64_t off = a - (uintptr_t)g_alias;
        int64_t need = alias_unmapped(off, size) * 4096;
        // Profile mem_map_limit: a map that would take the process past the application pool fails with ResultLimitReached, as on Horizon (the pool less the used memory GetInfo reports).
        // Pokémon Legends: Z-A's nninitStartup allocates and frees everything allocatable (pool − 64 MB, mapped at the top of its StandardAllocator region: 12 GB, 4 GB after the cut in its patches.py); the SDK keeps the freed pages mapped
        // and maps new ones for later allocations, until a map fails: then it unmaps the cached block and retries (measured on the Mac: the refused 4 MB map at +0x43e2c000 was followed by
        // UnmapPhysicalMemory of the 3.15 GB block and the same map again). Without the limit the mapped total went past the pool in the first minute and the freed block stayed mapped.
        // On for every game (profile mem_map_limit off turns it off): Mario Kart World's heap sizes its free space by total − used and let no block go without it, so mapped memory grew race by race.
        // Ace Attorney Investigations Collection (Switch 1, not supported) maps a little more than the 1 GB pool its profile reports
        if (DM_GAME_MEM_MAP_LIMIT && num == 0x2C) {
            int64_t room = (int64_t)app_pool() - (int64_t)(g_heap_cur + base_used_bytes()) - atomic_load(&g_alias_mapped);
            if (need && need > room) {
                pthread_mutex_unlock(&g_map_lock);
                static _Atomic int nref; if (atomic_fetch_add(&nref, 1) < 8) LOG("[mem] MapPhysicalMemory +%#zx refused: %.2f GB mapped, the application pool is full (ResultLimitReached, the SDK frees cached pages and retries)",
                                                                       size, atomic_load(&g_alias_mapped) / 1073741824.0);
                regs[0] = 0x10801; return 0;
            }
        }
        // Host pages are 16 KB, Horizon pages 4 KB: a map is rounded out to host pages (the extra neighboring 4K pages are inside the alias region and merely become writable early, harmless);
        // An edge host page is reclaimed only when no live logical neighbor remains.
        uintptr_t pg = (uintptr_t)getpagesize(), lo = (uintptr_t)a, hi = (uintptr_t)a + size;
        uintptr_t mlo = lo & ~(pg - 1), mhi = (hi + pg - 1) & ~(pg - 1);
        int commit = num == 0x2C;
        int64_t changed = commit ? need : (int64_t)size - need;
        if (!commit) {
            if ((lo - mlo) / 4096 != (uint64_t)alias_unmapped(mlo - (uintptr_t)g_alias, lo - mlo)) mlo += pg;
            if ((mhi - hi) / 4096 != (uint64_t)alias_unmapped(hi - (uintptr_t)g_alias, mhi - hi)) mhi -= pg;
        }
        int64_t unmap_d = 0; int unmapped_bits = 0;   // Unmap: the bitmap change, made before the pages are released
        if (changed && mhi > mlo) {
            if (commit) {
                dm_gfx_guest_open((void *)mlo, mhi - mlo);
                if (mprotect((void *)mlo, mhi - mlo, PROT_READ | PROT_WRITE)) {
                    int err = errno; maps_red("MapPhysicalMemory mprotect", mlo, mhi - mlo, err);
                    die("SVC %#x mprotect %p+%#zx errno=%d", num, (void *)a, size, err);
                }
                dm_guest_write_prepare((void *)mlo, mhi - mlo);
            } else {
                // the bits go first: a host reader (dm_guest_read_mapped) that finds a page mapped must not find it inaccessible
                unmap_d = alias_pages(off, size, 0) * 4096; unmapped_bits = 1;
                if (guest_release(mlo, mhi)) {   // fresh zero pages: alias_initialize has nothing to clear when they are mapped again
                    for (uint64_t h = (mlo - (uintptr_t)g_alias) / pg, last = (mhi - 1 - (uintptr_t)g_alias) / pg; h <= last; ++h)
                        g_alias_exposed[h >> 6] &= ~(UINT64_C(1) << (h & 63));
                }
            }
        }
        if (commit && changed) alias_initialize(off, size);
        if (g_flag.svc) LOG("%sPhysicalMemory %p+%#zx", commit ? "Map" : "Unmap", (void *)a, size);
        // how deep the alias region is used (one line per 256 MB crossed): for sizing the reservation and alias region (iOS caps a single reservation at 6 GB)
        if (num == 0x2C) { static _Atomic uint64_t hw; uint64_t end = off + size, old = atomic_load(&hw);
            while (end > old && !atomic_compare_exchange_weak(&hw, &old, end)) {}
            if (end > old && end >> 28 != old >> 28) LOG("[mem] alias region mapped up to +%.2f GB (alias region %.2f GB)", end / 1073741824.0, g_alias_cap / 1073741824.0); }
        // Total actually mapped in the alias region (one line per 256 MB crossed, up or down): how much physical memory the game uses and whether it keeps growing. Counted with a page bitmap, only pages whose state really changed --
        // the SDK maps pages that are already mapped and unmaps ranges larger than what it mapped (Engage unmaps 0x1000000 and then 0x103f000 at the same address), so counting requested sizes went negative
        { int64_t d = unmapped_bits ? unmap_d : alias_pages(off, size, commit) * 4096, before = atomic_fetch_add(&g_alias_mapped, d), after = before + d;
          pthread_mutex_unlock(&g_map_lock);
          if (before >> 28 != after >> 28) { uint64_t rt = reported_total(); char t[48] = "";
              if (rt != app_pool()) snprintf(t, sizeof t, ", reported total %.2f GB", rt / 1073741824.0);
              LOG("[mem] alias region mapped %.2f GB (application pool %.2f GB%s)", after / 1073741824.0, app_pool() / 1073741824.0, t); } }
        regs[0] = 0; return 0;
    }
    case 0x07: {  // ExitProcess(): no arguments; the SDK's exit/_exit path ends with this call
        // Returning success let exit/_exit fall through into nn::diag::Abort and crash the host; a guest exit ends the process cleanly
        LOG("svcExitProcess: the guest ended the process");
        dm_host_shutdown("svcExitProcess");
        for (;;) pause();   // dm_host_shutdown does not return
    }
    case 0x26: {  // Break(reason, ptr, size): SDK fatal abort
        uint32_t res = (regs[1] && regs[2] >= 4) ? *(uint32_t *)regs[1] : 0;
        module_t *mm = module_of((void *)regs[30]);
        static int nb;
        LOG("Break#%d reason=%#llx Result=%#x svc at %s+%#llx", ++nb, regs[0], res, mm ? mm->name : "?", orig_addr);
        dm_backtrace(regs[29]);
        if (regs[0] & 0x80000000ull) return 0;   // notification only, can continue
        _exit(42);
    }
    case 0x1E: guest_clock_read_wait(); dm_clock_poll(orig_addr, regs); regs[0] = 0; regs[1] = guest_ticks(); return 0;   // GetSystemTick
    case 0x27: {  // OutputDebugString(str, len)
        if (g_flag.dbg) fprintf(stderr, "[guest] %.*s\n", (int)regs[1], (char *)regs[0]);
        regs[0] = 0; return 0;
    }
    case 0x29: {  // GetInfo(out*, id, handle, subid) → x1 = value
        uint64_t id = regs[1], v = 0;
        switch (id) {
        // The application has cores 0-5 on Switch 2 and 0-2 on Switch (the NPDM thread capabilities).
        case I_CoreMask: v = dm_sdk_ounce() ? 0x3f : 0x7; break;
        case I_PriorityMask: v = 0; break;
        case I_AliasAddr: v = (uint64_t)g_alias; break;   case I_AliasSize: v = g_alias_cap; break;
        case I_HeapAddr:  v = (uint64_t)g_heap;  break;   case I_HeapSize:  v = g_heap_cap;  break;
        case I_AslrAddr:  v = (uint64_t)g_as;    break;   case I_AslrSize:  v = g_reserve;   break;
        case I_StackAddr: v = (uint64_t)g_stack; break;   case I_StackSize: v = g_stack_cap; break;
        case I_TotalMem: case I_TotalNonSys: case I_UsedMem: case I_UsedNonSys: {
            pthread_mutex_lock(&g_map_lock);
            uint64_t used = g_heap_cur + base_used_bytes();   // max(image_bytes(), mem_used + big_bss_bytes())
            // with mem_map_limit, the pages mapped in the alias region count too, as on Horizon (the limit in MapPhysicalMemory is the pool less this)
            if (DM_GAME_MEM_MAP_LIMIT) used += (uint64_t)atomic_load(&g_alias_mapped);
            // a reported total below the pool (reported_total, above): used memory is the true value; within 64 MiB of that total, the total is lifted to the pool for the session
            uint64_t rt = reported_total();
            uint64_t pool = app_pool();
            if (rt < pool && used + REP_LIFT_MARGIN > rt) {
                atomic_store(&g_rep_total, pool);
                LOG("[mem] reported total lifted %.2f -> %.2f GB: Used %.2f GB; trigger GetInfo id %llu", rt / 1073741824.0, pool / 1073741824.0,
                    used / 1073741824.0, (unsigned long long)id);
            }
            v = id == I_TotalMem || id == I_TotalNonSys ? reported_total() : used;
            pthread_mutex_unlock(&g_map_lock); break;
        }
        // the system resource the NPDM declares (profile sys_resource; 32 MB without the key). The SDK's IsVirtualAddressMemoryEnabled is "total != 0": Big Brain Academy's nninitStartup
        // asks StandardAllocator for 60 GB of virtual address memory when it is, and sets a heap only when it is not (its NPDM declares none)
        case I_SysResTotal: v = DM_GAME_SYS_RESOURCE; break; case I_SysResUsed: v = DM_GAME_SYS_RESOURCE ? 0x400000 : 0; break;
        case I_DebuggerAttached: v = 0; break;
        case I_RandomEntropy: { uint64_t dm_entropy64(void); v = dm_entropy64(); break; }   // a deterministic stream when DM_DETCLOCK is on (hle_os.c)
        case I_ProgramId: { static uint64_t pid; if (!pid) { const char *e = getenv("DM_PROGRAM_ID"); pid = e ? strtoull(e, NULL, 16) : DM_GAME_PROGRAM_ID; } v = pid; break; }   // default from the game profile's program_id; DM_PROGRAM_ID=hex overrides
        case I_IsApplication: v = 1; break;
        // nn::os::GetFreeThreadCount (SDK 11+): the thread resource limit less the threads alive, as the kernel answers it (Atmosphère kern_svc_info.cpp). pm gives an application a limit of
        // 96 threads (pm_spec.cpp BaseApplicationThreads; a boost raises it to 256). Monster Train 2's Unity 2022.3 player creates a thread only when this is at least 1: the 0 it got here
        // left its main thread waiting at boot for a thread it never created (main+0x3e1ac4)
        case I_FreeThreadCount: { int thr_limit_used(void); int u = thr_limit_used(); v = u < 96 ? 96 - u : 0; break; }
        case I_UserExcAddr: {
            if (g_is_arm32) { static uint32_t exc32; if (!exc32) exc32 = arm32_alloc_aux(0x1000, 0x1000); v = (uint64_t)(uintptr_t)arm32_ptr(exc32); }
            else { static _Alignas(0x1000) uint8_t ctx[0x1000]; v = (uint64_t)ctx; }
            break;
        }   // user exception context area: newer SDKs' SetDyingMessageRegion writes to +0x1c0 (0 would write through a null pointer)
        // The kernel's page size (Switch 2 SDKs): nn::ro::ProtectRelro takes it as the alignment of the RELRO bounds (value − 1 as a mask, 0 aborts), the VammManager maps that much up front.
        // Horizon's pages are 4 KB, the alignment of every module's segments (Donkey Kong Bananza)
        case I_PageSize: v = 0x1000; break;
        // Horizon's other types (Atmosphère kern_svc_info.cpp), answered 0 as before they were named: no thread tick count, no SVC permission bits, no I/O region, and no extra alias
        // region size (SDK 18 and later ask for it; only a process created with the extra-size flag has one)
        case I_ThreadTickCount: case I_IsSvcPermitted: case I_IoRegionHint: case I_AliasExtraSize: v = 0; break;
        // The Switch 2's remote region: nnosInitialize builds nn::os::detail::RemoteRegionManager's address space allocator over [type 29, type 29 + type 30), and
        // nn::os::GetRemoteMemoryUsage returns types 31 and 32. The SDK's only user is the GPU driver's boot (nv::InitializeGraphics → nn::gs::sdk::BootGraphicsSystem →
        // BootWithRemoteMemory), which the host's own nv::InitializeGraphics replaces (dm/gfx/hle_nv.c), so the process has no remote region and no remote memory (Donkey Kong Bananza)
        case I_RemoteAddr: case I_RemoteSize: case I_RemoteUsage0: case I_RemoteUsage1: v = 0; break;
        default: { static uint8_t seen[64]; if (id < 64 && !seen[id]) { seen[id] = 1; LOG("[RED] svc GetInfo: unknown info type %llu (answered 0)", (unsigned long long)id); } v = 0; break; }
        }
        regs[0] = 0; regs[1] = v; return 0;
    }
    default:
        if (!g_seen[num & 0xff]) { g_seen[num & 0xff] = 1; LOG("SVC %#x x0=%#llx x1=%#llx x2=%#llx (placeholder returns success)", num, regs[0], regs[1], regs[2]); }
        regs[0] = 0; return 0;
    }
}
