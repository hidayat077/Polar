// HLE common: register host implementations by Switch mangled name.
// Note the differences between Apple AAPCS64 and Switch: Apple requires the caller to extend <32-bit arguments (bool/char/short), Switch code does not extend ⇒
// such parameters are always declared as int/unsigned and truncated by ourselves. Variadic arguments go on the stack on Apple and in registers on Switch ⇒ variadic functions cannot use C's "..." directly.
#pragma once
#include "dm.h"
#include <stdatomic.h>
#include <fcntl.h>
#include <unistd.h>

// Read len bytes at off from the application's control.nacp (nn::ns::ApplicationControlProperty, 0x4000 bytes): DM_CONTROL_NACP, else control.nacp beside DM_ROMFS
// (the NSP script's extraction folder <version>/{RomFS,control.nacp}). Returns 0 on success, -1 if missing, -2 if too short. Used by nn::ldn's AutoLocalCommunicationId (hle_ldn.c).
static inline int dm_control_read(off_t off, void *out, size_t len, char *path_out, size_t path_cap) {
    char p[1100]; const char *e = getenv("DM_CONTROL_NACP");
    if (e && *e) snprintf(p, sizeof p, "%s", e);
    else {
        const char *rom = getenv("DM_ROMFS");
        if (rom) snprintf(p, sizeof p, "%s", rom);
        else snprintf(p, sizeof p, "%s%s/romfs", getenv("DM_ROOT") ?: (getenv("HOME") ?: ""), getenv("DM_ROOT") ? "" : "/dm-work");
        size_t k = strlen(p); while (k > 1 && p[k - 1] == '/') p[--k] = 0;
        char *sl = strrchr(p, '/'); if (sl) sl[1] = 0; else p[0] = 0;
        snprintf(p + strlen(p), sizeof p - strlen(p), "%s", "control.nacp");
    }
    if (path_out && path_cap) snprintf(path_out, path_cap, "%s", p);
    int fd = open(p, O_RDONLY); ssize_t r = fd < 0 ? -1 : pread(fd, out, len, off);
    if (fd >= 0) close(fd);
    return r == (ssize_t)len ? 0 : (fd < 0 ? -1 : -2);
}
typedef struct { const char *name; void *fn; } hle_ent;
#define HLE(mangled, ret, cname, ...)                                                             \
    static ret cname(__VA_ARGS__);                                                                \
    PLAT_TABLE(swhle) static const hle_ent hle_ent_##cname = {mangled, (void *)cname}; \
    static ret cname(__VA_ARGS__)

typedef uint32_t Result;   // nn::Result: w0, 0 = success
#define RES_OK 0u
#define RES_FAIL 0x2A2u      // Generic failure (cut features such as networking uniformly return this)

// Host service sessions (hle_sf.c): a request on a session the host serves, as its service sees it, and the answer it fills in. The input is the raw CMIF data after the "SFCI"
// header; the buffers are the client's A (send), B (receive) and X (pointer) descriptors, read and written in place (one address space; on a translated 32-bit guest through the
// guest32 window); the output is the raw data after "SFCO", zeroed beforehand. A service may copy one kernel handle to the client (an event's read end) and move one (a new session)
typedef struct { uint8_t *p; uint64_t size; } sf_buf;   // a descriptor's buffer, read and written in place
typedef struct {
    unsigned cmd, object;                              // CMIF command; domain object (0 outside a domain)
    const uint8_t *in; size_t in_len;                  // raw input data
    uint32_t copy[4], move[4]; unsigned ncopy, nmove;  // handles the client sent
    sf_buf a[4], b[4], x[4]; unsigned na, nb, nx;
    uint8_t out[0xc0]; size_t out_len;                 // raw output data (zeroed; out_len is how much of it the service wrote)
    uint32_t out_copy, out_move;                       // handles for the client (0: none)
    void *ctx;                                         // the session's own state (sf_session)
} sf_req;
typedef Result (*sf_answer_fn)(sf_req *r);
uint32_t sf_session(const char *name, sf_answer_fn answer, void *ctx, void (*close)(void *ctx));   // a new host session (its handle), for a service to move to its client
// A service the host serves in its own file: SF_SERVICE("name", answer) registers it (the swsf section), and connecting to that name gives a session answered by it
typedef struct { const char *name; sf_answer_fn answer; } sf_service_ent;
#define SF_SERVICE(svc, fn) PLAT_TABLE(swsf) static const sf_service_ent sf_service_##fn = {svc, fn}

void dm_guest_alias_range(uint64_t *base, size_t *cap);   // hle_svc.c: the guest alias region's base and cap (guest addresses), 0 / 0 before mem_init; wider than the profile's DM_GAME_MEM_ALIAS with DM_ALIAS_SIZE or app_pool scaling; alongside dm_guest_heap_range / svc_guest_range
// Guest address → host object side table
void *objmap_get(const void *guest);
void objmap_put(const void *guest, void *host);
void *objmap_del(const void *guest);
uint64_t now_ns(void);
// A blocking native HLE wait releases the guest core. With the condition mutex
// held, enter with 1 before waiting and balance with 0 after reacquiring it.
void dm_thread_native_wait(int entering);
void dm_thread_service_connect(void);   // an HLE call that stands for connecting to a service on Horizon: threads started so far get to run (hle_thread.c)
void dm_thread_service_request(void);   // an HLE call that is a blocking service request on Horizon: the caller gives up its core (hle_thread.c)
uint64_t guest_ns(void);              // Guest clock (hle_os.c; does not advance while frozen, guest_clock_freeze)
int dm_detclock_enabled(void);
void dm_guest_clock_advanced(void);
uint64_t dm_guest_frame(void);        // Incremented each time the host presents a frame; unaffected by machine load
void guest_clock_freeze(int on);
void guest_clock_freeze_for(int reason, int on);   // Freeze by reason (1 background, 2 system keyboard); see hle_os.c
void guest_clock_read_wait(void);     // A guest read of the system counter: counts it in dm_clock_reads and waits while the app is in the background (hle_os.c)
extern __thread uint64_t dm_clock_reads;   // the calling thread's guest reads of the system counter (hle_os.c; thr_yield tells clock waits by them)
extern __thread uint64_t dm_clock_ticks[4];   // last four guest_ticks() values returned on this thread (hle_os.c; thr_yield masks live tick registers)

// Forced takeover: even if the SDK module has a definition, all references to that symbol at load time (JUMP_SLOT/GLOB_DAT/ABS64) are resolved to the host implementation.
// Used only for the service-layer nn:: (service clients of fs/oe/aoc/pctl...); the SDK's libc++ and nn::os internals do not go into this table.
// Every entry must state the reason for the takeover; an entry in the table that no module references makes loading report a failure and abort (a wrong list must fail loudly).
typedef struct { const char *name; void *fn; const char *why; } hle_force_ent;
#define HLE_FORCE(mangled, why, ret, cname, ...)                                                   \
    static ret cname(__VA_ARGS__);                                                                \
    PLAT_TABLE(swforce) static const hle_force_ent hle_force_##cname = {mangled, (void *)cname, why}; \
    static ret cname(__VA_ARGS__)
// Same as above, but the implementation runs on this thread's big host stack (hle_bigstack.c): what is registered is a stub generated at compile time (the implementation's address goes into x16, then a jump to dm_bigstack_enter).
// For take-overs with large stack use (the file system sizes its buffers by PATH_MAX): a game thread's stack can be as small as 8 KB. Only register arguments are carried over (<= 8 integer, <= 8 floating point); not for variadic functions
#define HLE_FORCE_BIG(mangled, why, ret, cname, ...)                                               \
    static ret cname(__VA_ARGS__) __attribute__((used));                                          \
    extern const char cname##_bs[];                                                               \
    __asm__(".text\n.p2align 2\n.globl " PLAT_ASM_SYM(cname##_bs) "\n" PLAT_ASM_HIDDEN " " PLAT_ASM_SYM(cname##_bs) "\n" PLAT_ASM_SYM(cname##_bs) ":\n" \
            "    adrp x16, " PLAT_ASM_PAGE(cname) "\n    add x16, x16, " PLAT_ASM_PAGEOFF(cname) "\n    b " PLAT_ASM_SYM(dm_bigstack_enter) "\n"); \
    PLAT_TABLE(swforce) static const hle_force_ent hle_force_##cname = {mangled, (void *)(uintptr_t)cname##_bs, why}; \
    static ret cname(__VA_ARGS__)
// The game's call site inside a HLE_FORCE_BIG implementation: pass __builtin_return_address(0), which after a stack switch is the entry's own (hle_bigstack.c)
void *dm_bigstack_caller(void *ra);

// Operation mode (0 handheld / 1 docked): owned by hle_oe.c, and the hid controller style follows it; the front end can switch it at runtime
int dm_opmode(void);
void dm_set_opmode(int m);          // On change, push notification 30 / 31 (and 300 when the graphics scale follows the mode) according to the switches the game has turned on
// Focus (1 foreground / 2 focus lost / 3 background): called by the front end on lifecycle changes; a change pushes notification 15
void dm_focus_set(int st);
// Library applet stand-ins (controller, keyboard, error, Mii, account, shop): on Horizon the applet takes the application's focus until it closes, and the Show call returns after
// that. DM_APPLET("name"); first in the stand-in's body holds the game out of focus until the body returns, notifying 15 on the way in and out (hle_oe.c). Not for stand-ins that
// report the applet could not start (RES_FAIL cuts): those never had an applet open
void dm_applet_enter(const char *name);
void dm_applet_leave(void);
void hle_game_env_init(void);                     // apply profile's game_env (game.tsv game_env / DM_GAME_ENV) to host env without overriding user env, before preload/boot precompile
const char *hle_game_env_get(const char *name);   // profile's game_env (game.tsv game_env / DM_GAME_ENV), for host code that can't use the hooked getenv
// DM_ONLINE=1: the network services report an internet connection (nifm: available, an address; the network clock task and the network clock: the user clock's time). Nothing reaches
// a network: every socket call still fails. A game that shows an event only when it believes it is online (Pokopia: Apples to Applin) then starts it. Read once per translation unit
static inline int dm_online(void) {
    static int v = -1;
    if (v < 0) { const char *e = getenv("DM_ONLINE"); v = e && *e && strcmp(e, "0") != 0; }
    return v;
}
// DM_NET_TRACE=1: logs each nifm / nsd / network clock / socket call the game makes with its result (first 400), to see what a game's online check asks. Read once per translation unit
static inline int dm_net_trace(void) {
    static int v = -1;
    if (v < 0) { const char *e = getenv("DM_NET_TRACE"); v = e && *e && strcmp(e, "0") != 0; }
    return v;
}
#define NET_TRACE(...) do { static _Atomic int n_; if (dm_net_trace() && atomic_fetch_add(&n_, 1) < 400) LOG("[net] " __VA_ARGS__); } while (0)
static inline void dm_applet_leave_(const char *const *name) { (void)name; dm_applet_leave(); }
#define DM_APPLET(name) const char *const dm_applet_ __attribute__((cleanup(dm_applet_leave_))) = (name); dm_applet_enter(dm_applet_)
// Audio pause / resume following the lifecycle (called by the front end on going to background / returning to foreground)
extern uint8_t *dm_fps_state;   // frame step state page (loader.c install_fps_state): +0 float target fps, +4 movie flag (dm_movie_playing, written by the host at each present: Tears of the Kingdom's step stub caps its first, undecided steps by it), +0x10 float render scale, +0x18 double game seconds stepped; NULL when the build has none
extern int dm_fps_step_max;   // loader.c: the largest step the frame step stubs give the game (patch_nso.py ctx.step_max; 0 = FSTEP_MAX)
int dm_movie_playing(void);   // hle_movie.c: a video decoder of the SDK's movie library handed out a picture in the last half second (the frame step then holds 30 fps)
void dm_audio_suspend(int on);
uint64_t dm_audio_render_calls(void);   // Cumulative sound card callback count (the silent sink is not counted)
void dm_audio_reset(void);   // iOS media services reset: recreate the AudioUnits (hle_audio.c)
// An nn::gs::NativeSyncHandle (16 bytes, magic first) the host made that never signals: GameChat's camera pictures, which never come (no camera; hle_misc.c). nn::gs::TryWaitNativeSync (hle_codec_video.c) reads it as not reached
#define DM_SYNC_NEVER 0x4e436d44u   // 'DmCN'
uint32_t dm_sf_host_session(const char *name);   // hle_sf.c: a session the host answers (success, zeroed output) for a service the game reaches without sm
uint32_t hle_new_event(uint32_t *write_end);   // hle_thread.c: a new kernel event's read end (a service's handle copied to its client); its write end in *write_end, none when NULL (never signaled)
