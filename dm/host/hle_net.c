// Networking (out of scope: online play/friends/store/cloud saves): hooked up as "network unavailable", the game takes the offline branch.
// Cuts: nifm reports no network; socket only hooks up Initialize (returns success, creates no session), the rest of socket/ssl/friends are hooked up as failures when they come into use. In-process IPv4 UDP loopback and eventfds are served (below): they need no network.
#include "hle.h"
#include "hle_coop.h"
#include "hle_net.h"
#include "net_socket.h"
#include <stdatomic.h>
#include <errno.h>
#include <pthread.h>
#include <time.h>

HLE_FORCE("_ZN2nn6socket10InitializeERKNS0_6ConfigE", "connects to the bsd socket service; offline, creates no session (cut)", Result, h_socket_Initialize, const void *cfg) { (void)cfg; return RES_OK; }
// SDK 21 (Star Fox) inlines nn::socket::Initialize(const Config &) into the game, and the service connection is this call
HLE_FORCE("_ZN2nn6socket8internal10InitializeEi", "connects to the bsd socket service; offline, creates no session (cut)", Result, h_socket_InitializeInternal, int n) { (void)n; return RES_OK; }
HLE_FORCE("_ZN2nn4nifm10InitializeEv", "connects to the nifm network management service; offline (cut)", Result, h_nifm_Initialize, void) { return RES_OK; }
// The request is asynchronous on Horizon: SubmitNetworkRequest only hands it to the nifm service, and IsNetworkRequestOnHold stays true until the service has evaluated it, so a query
// right after the submission finds it on hold. Pikmin 4 (Unreal Engine 4.26, main+0x203f3b0) relies on that: it starts its BCAT thread, whose Run (main+0x203f510) sets its status
// to 2, submits, waits while on hold and sets 6 (done, offline), and only then stores status 1 itself; answered at once, a thread that ran first finished before that store, the 1 stayed,
// and the boot state machine (main+0x1f2f764, state 7) waited for the status forever at the black loading screen (about 1 boot in 6, 3 in 4 with four at once). Pikmin 4 sleeps 10 ms
// between its queries, so a request that is on hold at the first query is all it needs.
// Each query is an IPC to the nifm service on Horizon, which evaluates the request as it serves them (offline, a rejection), so the request is on hold for the first query after
// the submission and settled at the next. The hold used to be 50 ms of host time: Hades' NetworkPollThread (main+0x27aaa0) polls with SleepThread(0) and cancels after 2,000
// queries, 2,000 IPCs on the Switch but 0.1 ms here, so it cancelled and submitted again forever (1.17 billion queries a minute, a host core). Its stamp, now_ns() | 1, also read
// as settled at once whenever the next query came within the same 42 ns clock tick (30% of Hades' submissions)
static _Atomic int g_nifm_hold;   // queries the pending request still answers "on hold" (0 = none, or settled)
static _Atomic int g_nifm_submitted;   // a request is pending; in network mode it settles as accepted when the host has an interface
static _Atomic int g_nifm_local_mode;   // SetLocalNetworkMode(true): local wireless / LAN local mode active in network mode
HLE_FORCE("_ZN2nn4nifm20SubmitNetworkRequestEv", "the request is on hold for the first query, then settles: unavailable offline, the interface's state in network mode", void, h_nifm_Submit, void) {
    if (dm_net_enabled()) atomic_store(&g_nifm_submitted, 1);
    atomic_store(&g_nifm_hold, 1); NET_TRACE("nifm::SubmitNetworkRequest");
}
HLE_FORCE("_ZN2nn4nifm20CancelNetworkRequestEv", "drops the pending request", void, h_nifm_Cancel, void) {
    if (dm_net_enabled()) atomic_store(&g_nifm_submitted, 0);
    atomic_store(&g_nifm_hold, 0); NET_TRACE("nifm::CancelNetworkRequest");
}
HLE_FORCE("_ZN2nn4nifm22IsNetworkRequestOnHoldEv", "offline: on hold for the first query after the submission", int, h_nifm_OnHold, void) {
    int h = atomic_load(&g_nifm_hold);
    while (h > 0 && !atomic_compare_exchange_weak(&g_nifm_hold, &h, h - 1)) {}
    NET_TRACE("nifm::IsNetworkRequestOnHold -> %d", h > 0);
    return h > 0;
}
// DM_ONLINE=1 (hle.h dm_online): the network is available and has a private address; no socket works, so nothing leaves the host
void dm_nifm_set_local_mode(int on) {
    if (dm_net_enabled()) atomic_store(&g_nifm_local_mode, !!on);
}
// Network mode answers from the host interface once a submitted request has settled or local network mode is active, so the on-hold sequence above stays the same in both modes
static int nifm_ready(void) {
    return dm_net_enabled() && ((atomic_load(&g_nifm_submitted) && !atomic_load(&g_nifm_hold)) || atomic_load(&g_nifm_local_mode));
}
static int nifm_available(void) { return nifm_ready() && !dm_net_ipconfig(NULL, NULL); }
void dm_nifm_submit_wait(void) {
    if (!dm_net_enabled()) return;
    atomic_store(&g_nifm_submitted, 1);
    atomic_store(&g_nifm_hold, 0);   // SubmitNetworkRequestAndWait evaluates the request before returning
}
static void nifm_fake_ipconfig(uint32_t *ip, uint32_t *mask) {   // DM_ONLINE's private address, as the offline GetIp hook gave it
    static const uint8_t addr[4] = {192, 168, 1, 2}, msk[4] = {255, 255, 255, 0};
    if (ip) memcpy(ip, addr, 4);
    if (mask) memcpy(mask, msk, 4);
}
uint32_t dm_nifm_config(uint32_t *ip, uint32_t *mask, uint32_t *gateway, uint32_t *dns0, uint32_t *dns1) {
    uint32_t *p[5] = {ip, mask, gateway, dns0, dns1}; for (int i = 0; i < 5; i++) if (p[i]) *p[i] = 0;
    if (dm_net_enabled()) {
        uint32_t a = 0, m = 0;
        if (dm_net_ipconfig(&a, &m)) return RES_FAIL;
        if (ip) *ip = a;
        if (mask) *mask = m;
        return RES_OK;
    }
    if (!dm_online()) return RES_FAIL;
    nifm_fake_ipconfig(ip, mask);
    return RES_OK;
}
uint32_t dm_nifm_primary(uint32_t *ip) {
    if (ip) *ip = 0;
    if (dm_net_enabled()) {
        uint32_t a = 0;
        if (!ip || dm_net_ipconfig(&a, NULL)) return RES_FAIL;
        *ip = a; return RES_OK;
    }
    if (!dm_online()) return RES_FAIL;
    nifm_fake_ipconfig(ip, NULL);
    return RES_OK;
}
HLE_FORCE("_ZN2nn4nifm18IsNetworkAvailableEv", "offline: unavailable (DM_ONLINE=1 fakes it); network mode: the settled request and the host interface", int, h_nifm_Available, void) { int on = dm_net_enabled() ? nifm_available() : dm_online(); NET_TRACE("nifm::IsNetworkAvailable -> %d", on); return on; }
// Returns bool (`and w0, w0, #1`, Metroid Dread's sdk+0x336210): whether the system's network screen resolved the error
HLE_FORCE("_ZN2nn4nifm31HandleNetworkRequestErrorResultEv", "not resolved offline, shows no system network screen; network mode: resolved when available", unsigned, h_nifm_HandleErr, void) { return (unsigned)(dm_net_enabled() && nifm_available()); }
HLE_FORCE("_ZN2nn4nifm26GetCurrentPrimaryIpAddressEPNS_6socket6InAddrE", "offline: no IP (192.168.1.2 with DM_ONLINE=1); network mode: the host interface's IPv4 address", Result, h_nifm_GetIp, uint32_t *a) {
    Result r = dm_nifm_primary(a);
    NET_TRACE("nifm::GetCurrentPrimaryIpAddress -> %s", r == RES_OK ? "ip" : "fail");
    return r;
}
HLE_FORCE("_ZN2nn4nifm22GetCurrentProxySettingEPNS0_12ProxySettingE", "offline: fails (no proxy setting; DM_ONLINE=1: succeeds, proxy disabled)", Result, h_nifm_GetProxy, void *p) {
    // nn::nifm::ProxySetting (0xaa bytes): byte 0 = enabled. The game's HTTP layer (libcurl, main+0x1566948 / +0x1769210) reads a failure and a disabled proxy alike as no proxy; online, the call a console with a connection answers
    if (dm_online() && p) memset(p, 0, 0xaa);
    NET_TRACE("nifm::GetCurrentProxySetting -> %s", dm_online() ? "ok, disabled" : "fail");
    return dm_online() ? RES_OK : RES_FAIL;
}
// ---------- nsd server name resolution / pctl free communication: networking, out of scope ----------
// Offline, cut: fails. DM_ONLINE=1: succeeds with the name unchanged (nn::nsd::Fqdn: 256 bytes of text), as the service does for a name its setting file does not rename; the socket calls that follow still fail (hle_offline.c)
static Result nsd_resolve(const char *fn, void *out, const void *in) {
    NET_TRACE("nsd::%s \"%.80s\" -> %s", fn, in ? (const char *)in : "?", dm_online() ? "same name" : "fail");
    if (!dm_online() || !out || !in) return RES_FAIL;
    if (out != in) memcpy(out, in, 256);
    return RES_OK;
}
HLE_FORCE("_ZN2nn3nsd7ResolveEPNS0_4FqdnERKS1_", "server name resolution, networking out of scope; cut", Result, h_nsd_Resolve, void *out, const void *in) { return nsd_resolve("Resolve", out, in); }
HLE_FORCE("_ZN2nn3nsd9ResolveExEPNS0_4FqdnERKS1_", "server name resolution, networking out of scope; cut", Result, h_nsd_ResolveEx, void *out, const void *in) { return nsd_resolve("ResolveEx", out, in); }
HLE_FORCE("nnsslInitialize", "connects to the ssl service; the network library's global init needs it to succeed, offline creates no session (cut)", Result, h_ssl_Initialize, void) { return RES_OK; }
HLE_FORCE("nnsslFinalize", "pairs with nnsslInitialize (cut)", Result, h_ssl_Finalize, void) { return RES_OK; }

// ---------- socket: offline, all calls that contact the service return -1 in BSD convention, error code ENETDOWN ----------
// (Except the in-process IPv4 UDP loopback and eventfds below, which contact nothing.)
// Not cut: Inet* / nnsocketInet* byte order and address text conversion (pure computation).
#define SK_ENETDOWN 50                  // Horizon sockets use FreeBSD error codes
static __thread int t_skerr = SK_ENETDOWN;
// The game's own errno, in network mode. On Horizon nn::socket's errno is the C library's: detail::SetLastErrno and GetLastErrno write and read *__errno_location(), and code
// such as gRPC's reads errno itself. Routing dm_sk_errno and dm_sk_set_errno through *__errno_location() keeps every socket hook in sync in network mode (the offline
// service keeps its separate BSD copy and libc errno, as efd_err below does). Never call while holding a host mutex.
static int *(*g_guest_errno)(void);
static _Atomic int g_guest_errno_ready;
static pthread_once_t g_guest_errno_once = PTHREAD_ONCE_INIT;
static void sk_find_guest_errno(void) {
    g_guest_errno = (int *(*)(void))guest_sym("__errno_location");
    atomic_store_explicit(&g_guest_errno_ready, 1, memory_order_release);
}
static int *sk_guest_errno(void) {
    if (!dm_net_enabled()) return NULL;
    if (!atomic_load_explicit(&g_guest_errno_ready, memory_order_acquire)) pthread_once(&g_guest_errno_once, sk_find_guest_errno);
    return g_guest_errno ? g_guest_errno() : NULL;
}
int dm_sk_errno(void) { int *e = sk_guest_errno(); return e ? *e : t_skerr; }
void dm_sk_set_errno(int error) { t_skerr = error; int *e = sk_guest_errno(); if (e) *e = error; }
void dm_sk_seterr(int e) { dm_sk_set_errno(e); }   // hle_coop.c: the co-op module's BSD errno (offline, where the sync above is inert)
int dm_sk_geterr(void) { return t_skerr; }
static int sk_net_down(void) { return dm_net_enabled() ? 100 : SK_ENETDOWN; }
static int sk_fail(void) { dm_sk_set_errno(sk_net_down()); return -1; }
#define SKF(m, cname, ...) HLE_FORCE(m, "bsd socket service (cut): returns -1/ENETDOWN", int, cname, __VA_ARGS__)
// Poll / Select with nothing to wait on: the host creates no socket, so a game's descriptors are all -1, or it passes none. POSIX and Horizon's bsd service ignore negative
// descriptors and wait out the timeout, returning 0. Failing at once made Dark Souls Remastered's network thread ("NexusRevolution Socket", main+0x92c7c4) spin a core at 100%
// on Poll(fds, 0, 33 ms), 11,000 calls a second. An endless wait on nothing never returns on hardware; here it returns 0 after 100 ms: a thread in a host hook pauses for a garbage
// collector (IL2CPP's, hle_thread.c) only once the hook returns, and the caller can still see a shutdown
void dm_guest_sleep_ns(int64_t ns);
static int sk_idle(int64_t ms) { dm_guest_sleep_ns((ms < 0 ? 100 : ms) * 1000000); return 0; }

// ---------- eventfd: a local counter, not networking, so it is served offline as well ----------
// nn::socket::EventFd is Linux's eventfd on the bsd service: a 64-bit counter that write adds to and read takes (all of it, or 1 with the semaphore flag), readable while
// it is not zero. On a console it works with no network. gRPC (in Nintendo's online library, NPLN) wakes its poller through one: The Legend of Zelda: Ocarina of Time
// (0400486024DEC000) starts that library at boot, its poll engine's initializer (main+0x21f1280) found no wakeup fd while every socket call failed, no engine started and
// gRPC aborted (main+0x21f0c7c). Descriptors 512..575: below select's 1024, and the host makes no other descriptor. Flags as Horizon numbers them (gRPC passes 6:
// nonblocking + close-on-exec); fcntl's O_NONBLOCK, F_GETFL and F_SETFL are FreeBSD's. A failed read or write also sets the C library's errno, which gRPC reads
// (Linux numbers: EAGAIN 11, EINTR 4), beside the socket error code
enum { EFD_BASE = 512, EFD_MAX = 64, EFD_SEMAPHORE = 1, EFD_NONBLOCK = 4, SK_O_NONBLOCK = 4, SK_F_GETFD = 1, SK_F_SETFD = 2, SK_F_GETFL = 3, SK_F_SETFL = 4 };
enum { SK_EBADF = 9, SK_EAGAIN = 35, SK_EINVAL = 22, LIBC_EBADF = 9, LIBC_EAGAIN = 11, LIBC_EINVAL = 22 };
enum { SK_POLLIN = 1, SK_POLLPRI = 2, SK_POLLOUT = 4, SK_POLLNVAL = 0x20, SK_POLLRDNORM = 0x40, SK_POLLWRNORM = 4 };
static struct { int used, nonblock, sem; uint64_t count; } g_efd[EFD_MAX];
static pthread_mutex_t g_efd_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_efd_cv = PTHREAD_COND_INITIALIZER;   // broadcast on every change of a counter
static int efd_slot(int fd) { int i = fd - EFD_BASE; return i >= 0 && i < EFD_MAX && g_efd[i].used ? i : -1; }   // caller holds g_efd_mu
static int efd_err(int sk, int libc) {   // -1 with the socket error code and the guest's errno
    static int *(*loc)(void); t_skerr = sk;
    if (!loc) loc = guest_sym("__errno_location");
    if (loc) *loc() = libc;
    return -1;
}
static int efd_wait(int64_t ms) {   // waits for a change of any counter, at most ms (< 0: 100 ms, as an endless wait, sk_idle); 0 when the time is up. Caller holds g_efd_mu
    struct timespec ts; clock_gettime(CLOCK_REALTIME, &ts);
    int64_t ns = ts.tv_nsec + (ms < 0 || ms > 100 ? 100 : ms) * 1000000;
    ts.tv_sec += ns / 1000000000; ts.tv_nsec = ns % 1000000000;
    return pthread_cond_timedwait(&g_efd_cv, &g_efd_mu, &ts) != ETIMEDOUT;
}
static int efd_close(int fd) {   // 1 when fd was an eventfd (now closed)
    pthread_mutex_lock(&g_efd_mu); int i = efd_slot(fd); if (i >= 0) g_efd[i].used = 0; pthread_mutex_unlock(&g_efd_mu);
    return i >= 0;
}
static int efd_fcntl(int fd, int cmd, long arg, int *out) {   // 1 when fd was an eventfd (*out: the result)
    pthread_mutex_lock(&g_efd_mu); int i = efd_slot(fd);
    if (i >= 0) {
        if (cmd == SK_F_GETFL) *out = g_efd[i].nonblock ? SK_O_NONBLOCK : 0;
        else if (cmd == SK_F_SETFL) { g_efd[i].nonblock = (arg & SK_O_NONBLOCK) != 0; *out = 0; }
        else if (cmd == SK_F_GETFD || cmd == SK_F_SETFD) *out = 0;   // close-on-exec: no exec here
        else *out = efd_err(SK_EINVAL, LIBC_EINVAL);
    }
    pthread_mutex_unlock(&g_efd_mu); return i >= 0;
}
HLE_FORCE("_ZN2nn6socket7EventFdEmNS0_12EventFdFlagsE", "eventfd: a local counter (no network needed); network mode: the transport's table", int, h_sk_EventFd, uint64_t v, int f) {
    if (dm_net_enabled()) return dm_net_eventfd(v, f);
    pthread_mutex_lock(&g_efd_mu); int i = 0;
    while (i < EFD_MAX && g_efd[i].used) i++;
    if (i < EFD_MAX) { g_efd[i].used = 1; g_efd[i].count = v; g_efd[i].nonblock = (f & EFD_NONBLOCK) != 0; g_efd[i].sem = (f & EFD_SEMAPHORE) != 0; }
    pthread_mutex_unlock(&g_efd_mu);
    if (i == EFD_MAX) { LOG("[RED] eventfd: more than %d open", EFD_MAX); return efd_err(24, 24); }   // EMFILE
    { static _Atomic int once; if (!atomic_exchange(&once, 1)) LOG("eventfd: served by the host (first: descriptor %d, flags %#x)", EFD_BASE + i, f); }
    return EFD_BASE + i;
}
HLE_FORCE("_ZN2nn6socket11EventFdReadEiPm", "eventfd: takes the counter (or 1 with the semaphore flag)", int, h_sk_EventFdRead, int fd, uint64_t *v) {
    if (dm_net_owns(fd)) return dm_net_eventfd_read(fd, v);
    pthread_mutex_lock(&g_efd_mu); int i;
    while ((i = efd_slot(fd)) >= 0 && !g_efd[i].count && !g_efd[i].nonblock) efd_wait(-1);
    int r = i < 0 ? -2 : !g_efd[i].count ? -1 : 0;
    if (!r) { uint64_t take = g_efd[i].sem ? 1 : g_efd[i].count; g_efd[i].count -= take; if (v) *v = take; pthread_cond_broadcast(&g_efd_cv); }
    pthread_mutex_unlock(&g_efd_mu);
    return r == -2 ? efd_err(SK_EBADF, LIBC_EBADF) : r ? efd_err(SK_EAGAIN, LIBC_EAGAIN) : 0;
}
HLE_FORCE("_ZN2nn6socket12EventFdWriteEim", "eventfd: adds to the counter", int, h_sk_EventFdWrite, int fd, uint64_t v) {
    if (dm_net_owns(fd)) return dm_net_eventfd_write(fd, v);
    pthread_mutex_lock(&g_efd_mu); int i;
    if (v == UINT64_MAX) { pthread_mutex_unlock(&g_efd_mu); return efd_err(SK_EINVAL, LIBC_EINVAL); }
    while ((i = efd_slot(fd)) >= 0 && g_efd[i].count > UINT64_MAX - 1 - v && !g_efd[i].nonblock) efd_wait(-1);
    int r = i < 0 ? -2 : g_efd[i].count > UINT64_MAX - 1 - v ? -1 : 0;
    if (!r) { g_efd[i].count += v; pthread_cond_broadcast(&g_efd_cv); }
    pthread_mutex_unlock(&g_efd_mu);
    return r == -2 ? efd_err(SK_EBADF, LIBC_EBADF) : r ? efd_err(SK_EAGAIN, LIBC_EAGAIN) : 0;
}

// ---------- UDP loopback: IPv4 datagram endpoints inside the process ----------
// Some engines test a local UDP endpoint at startup by sending a datagram to themselves at 127.0.0.1 (RakNet's
// SocketLayer does; Larian's single-player client/server then wait on it inside New Game's loading screen, tips
// still rotating, progress bar empty). That works on an offline console, so the host serves it: IPv4 UDP sockets
// the game binds to loopback (or anywhere, which the host binds to loopback) exchange datagrams through bounded
// in-process queues, with ephemeral ports, connected filtering, MSG_PEEK/truncation, SO_RCVTIMEO and blocking
// waits a close can end. Nothing leaves the process: remote addresses, TCP and name resolution stay ENETDOWN, as
// every socket did before. Descriptors 576..639 sit beside the eventfd range, below select's 1024; a cooperative
// node (DM_COOP) keeps its own descriptors and is tried first at Socket (hle_coop.h).
enum { LB_BASE = 576, LB_MAX = 64, LB_QUEUE_MAX = 64, LB_BYTES_MAX = 1 << 20, LB_DGRAM_MAX = 65535 };
enum { SK_EACCES = 13, SK_EFAULT = 14, SK_EMFILE = 24, SK_EPIPE = 32, SK_EMSGSIZE = 40, SK_EADDRINUSE = 48, SK_EADDRNOTAVAIL = 49, SK_ENOBUFS = 55, SK_EISCONN = 56, SK_ENOTCONN = 57, SK_ECONNREFUSED = 61, SK_EAFNOSUPPORT = 47 };
enum { LIBC_EACCES = 13, LIBC_EFAULT = 14, LIBC_EMFILE = 24, LIBC_EPIPE = 32, LIBC_EMSGSIZE = 90, LIBC_EADDRINUSE = 98, LIBC_EADDRNOTAVAIL = 99, LIBC_ENOBUFS = 105, LIBC_EISCONN = 106, LIBC_ENOTCONN = 107, LIBC_ECONNREFUSED = 111, LIBC_EAFNOSUPPORT = 97 };
enum { LB_MSG_PEEK = 0x2, LB_MSG_TRUNC = 0x10, LB_MSG_DONTWAIT = 0x80 };   // FreeBSD MsgFlag values, as Horizon numbers them
static int lb_err(int bsd, int lin) { return efd_err(bsd, lin); }
typedef struct lb_dgram { uint8_t ip[4]; uint16_t port; uint32_t len; uint8_t *data; struct lb_dgram *next; } lb_dgram;
typedef struct {
    int used; unsigned gen;   // gen advances at close, so a wait that started on a descriptor sees its close (and reuse) instead of attaching to the new socket
    int nonblock, reuse, broadcast, shut_rd, shut_wr, pending_err;
    int bound; uint8_t bip[4]; uint16_t bport;          // bip as asked: 0.0.0.0 stays 0.0.0.0, delivery treats it as any local address
    int connected; uint8_t cip[4]; uint16_t cport;
    int64_t rcvtimeo_ms;                                // SO_RCVTIMEO; 0 = no timeout
    lb_dgram *head, *tail; int qcount; uint32_t qbytes;
} lb_slot;
static lb_slot g_lb[LB_MAX];
static pthread_mutex_t g_lb_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_lb_cv = PTHREAD_COND_INITIALIZER;
static uint16_t g_lb_eph = 49152;
static lb_slot *lb_slot_of(int fd) { int i = fd - LB_BASE; return i >= 0 && i < LB_MAX && g_lb[i].used ? &g_lb[i] : NULL; }   // caller holds g_lb_mu
int dm_lb_is(int fd) { int i = fd - LB_BASE; if (i < 0 || i >= LB_MAX) return 0; pthread_mutex_lock(&g_lb_mu); int u = g_lb[i].used; pthread_mutex_unlock(&g_lb_mu); return u; }
static int lb_ip_any(const uint8_t ip[4]) { return !ip[0] && !ip[1] && !ip[2] && !ip[3]; }
static int lb_ip_loop(const uint8_t ip[4]) { return ip[0] == 127; }
static int lb_ip_bcast(const uint8_t ip[4]) { return ip[0] == 255 && ip[1] == 255 && ip[2] == 255 && ip[3] == 255; }
static void lb_stamped(const uint8_t in[4], uint8_t out[4]) { memcpy(out, in, 4); if (lb_ip_any(out)) out[0] = 127; }   // the source a peer sees for an INADDR_ANY bind
// The guest's IPv4 sockaddr (nn::socket::SockAddr and plain sockaddr alike): length, family, port and address, network order
static int lb_parse(const void *a, unsigned n, uint8_t ip[4], uint16_t *port) {
    if (!a || n < 8) return lb_err(SK_EINVAL, LIBC_EINVAL);
    const uint8_t *s = a;
    if (s[1] != 2) return lb_err(SK_ENETDOWN, 100);   // not AF_INET: remote/other families stay unavailable
    memcpy(ip, s + 4, 4); *port = (uint16_t)(s[2] << 8 | s[3]);
    return 0;
}
static void lb_fill_addr(void *a, unsigned *al, const uint8_t ip[4], uint16_t port) {
    unsigned cap = al ? *al : 16; if (cap > 16) cap = 16;
    if (a && cap >= 8) { uint8_t *s = a; memset(s, 0, cap); s[0] = 16; s[1] = 2; s[2] = (uint8_t)(port >> 8); s[3] = (uint8_t)port; memcpy(s + 4, ip, 4); }
    if (al) *al = 16;
}
static uint16_t lb_free_port_locked(void) {
    for (int k = 0; k < 20000; k++) {
        uint16_t p = g_lb_eph; g_lb_eph = g_lb_eph >= 65535 ? 49152 : (uint16_t)(g_lb_eph + 1);
        int used = 0; for (int i = 0; i < LB_MAX; i++) if (g_lb[i].used && g_lb[i].bound && g_lb[i].bport == p) used = 1;
        if (!used) return p;
    }
    return 0;
}
static int lb_autobind_locked(lb_slot *s) {   // a first send/connect on an unbound socket takes an ephemeral loopback port, as BSD does
    if (s->bound) return 0;
    uint16_t p = lb_free_port_locked();
    if (!p) return lb_err(SK_EADDRNOTAVAIL, LIBC_EADDRNOTAVAIL);
    memset(s->bip, 0, 4); s->bip[0] = 127; s->bip[3] = 1; s->bport = p; s->bound = 1;
    return 0;
}
static void lb_clear_locked(lb_slot *s) { lb_dgram *d = s->head; while (d) { lb_dgram *nx = d->next; free(d->data); free(d); d = nx; } s->head = s->tail = NULL; s->qcount = 0; s->qbytes = 0; }
int dm_lb_socket(int family, int type, int proto) {
    int ty = type & ~(0x10000000 | 0x20000000 | 0x40000000);   // FreeBSD SOCK_CLOEXEC (0x10000000) / SOCK_NONBLOCK (0x20000000) / Linux-style bits ride along
    if (family != 2 || ty != 2 || (proto != 0 && proto != 17)) return lb_err(SK_ENETDOWN, 100);
    pthread_mutex_lock(&g_lb_mu);
    lb_slot *s = NULL; for (int i = 0; i < LB_MAX; i++) if (!g_lb[i].used) { s = &g_lb[i]; break; }
    if (!s) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EMFILE, LIBC_EMFILE); }
    unsigned gen = s->gen + 1; memset(s, 0, sizeof *s); s->gen = gen; s->used = 1; s->nonblock = !!(type & 0x20000000);
    int fd = LB_BASE + (int)(s - g_lb);
    pthread_mutex_unlock(&g_lb_mu);
    { static _Atomic int once; if (!atomic_exchange(&once, 1)) LOG("socket: IPv4 UDP loopback served in-process (first: descriptor %d)", fd); }
    NET_TRACE("socket::Socket(%d, %d, %d) -> loopback descriptor %d", family, type, proto, fd);
    return fd;
}
int dm_lb_bind(int fd, const void *a, unsigned n) {
    uint8_t ip[4]; uint16_t port;
    if (lb_parse(a, n, ip, &port) < 0) return -1;
    pthread_mutex_lock(&g_lb_mu);
    lb_slot *s = lb_slot_of(fd);
    if (!s) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EBADF, LIBC_EBADF); }
    int r = 0;
    if (s->bound) r = lb_err(SK_EINVAL, LIBC_EINVAL);
    else if (!lb_ip_any(ip) && !lb_ip_loop(ip)) r = lb_err(SK_EADDRNOTAVAIL, LIBC_EADDRNOTAVAIL);
    else {
        if (!port) { port = lb_free_port_locked(); if (!port) r = lb_err(SK_EADDRNOTAVAIL, LIBC_EADDRNOTAVAIL); }
        for (int i = 0; r == 0 && i < LB_MAX; i++) { lb_slot *o = &g_lb[i];   // one local endpoint per port, unless both asked for reuse
            if (o == s || !o->used || !o->bound || o->bport != port) continue;
            if (memcmp(o->bip, ip, 4) && !lb_ip_any(o->bip) && !lb_ip_any(ip)) continue;
            if (!(o->reuse && s->reuse)) r = lb_err(SK_EADDRINUSE, LIBC_EADDRINUSE);
        }
        if (r == 0) { memcpy(s->bip, ip, 4); s->bport = port; s->bound = 1; }
    }
    pthread_mutex_unlock(&g_lb_mu);
    if (r == 0) NET_TRACE("socket::Bind(fd %d, port %u) -> ok", fd, port);
    return r;
}
int dm_lb_connect(int fd, const void *a, unsigned n) {
    if (a && n >= 2 && ((const uint8_t *)a)[1] == 0) {   // AF_UNSPEC disconnects a connected UDP socket
        pthread_mutex_lock(&g_lb_mu); lb_slot *s = lb_slot_of(fd);
        if (!s) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EBADF, LIBC_EBADF); }
        s->connected = 0; pthread_mutex_unlock(&g_lb_mu); return 0;
    }
    uint8_t ip[4]; uint16_t port;
    if (lb_parse(a, n, ip, &port) < 0) return -1;
    if (!lb_ip_any(ip) && !lb_ip_loop(ip)) return lb_err(SK_ENETDOWN, 100);
    pthread_mutex_lock(&g_lb_mu);
    lb_slot *s = lb_slot_of(fd);
    if (!s) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EBADF, LIBC_EBADF); }
    int r = lb_autobind_locked(s);
    if (r == 0) { lb_stamped(ip, s->cip); s->cport = port; s->connected = 1; s->pending_err = 0; }
    pthread_mutex_unlock(&g_lb_mu);
    return r;
}
int dm_lb_sendto(int fd, const void *b, unsigned long n, int flags, const void *a, unsigned al) {
    (void)flags;
    uint8_t dip[4]; uint16_t dport = 0;
    pthread_mutex_lock(&g_lb_mu);
    lb_slot *s = lb_slot_of(fd);
    if (!s) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EBADF, LIBC_EBADF); }
    if (a) { if (lb_parse(a, al, dip, &dport) < 0) { pthread_mutex_unlock(&g_lb_mu); return -1; } }
    else if (s->connected) { memcpy(dip, s->cip, 4); dport = s->cport; }
    else { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EINVAL, LIBC_EINVAL); }
    if (s->shut_wr) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EPIPE, LIBC_EPIPE); }
    if (n > LB_DGRAM_MAX) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EMSGSIZE, LIBC_EMSGSIZE); }
    int bcast = lb_ip_bcast(dip);
    if (!bcast && !lb_ip_any(dip) && !lb_ip_loop(dip)) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_ENETDOWN, 100); }   // remote traffic stays unavailable
    lb_stamped(dip, dip);
    if (lb_autobind_locked(s) < 0) { pthread_mutex_unlock(&g_lb_mu); return -1; }
    uint8_t sip[4]; lb_stamped(s->bip, sip); uint16_t sport = s->bport;
    int dests[LB_MAX], nd = 0;
    for (int i = 0; i < LB_MAX; i++) { lb_slot *d = &g_lb[i];
        if (!d->used || !d->bound || d->bport != dport) continue;
        if (!bcast && memcmp(d->bip, dip, 4) && !lb_ip_any(d->bip)) continue;
        dests[nd++] = i;
    }
    if (!nd) {   // an unbound local port drops the datagram; a connected socket hears the refusal on its next read, as BSD delivers the ICMP error
        if (s->connected) s->pending_err = SK_ECONNREFUSED;
        pthread_mutex_unlock(&g_lb_mu);
        NET_TRACE("socket::SendTo(fd %d, %lu bytes) -> dropped (no local endpoint)", fd, n);
        return (int)n;
    }
    int enqueued = 0;
    for (int k = 0; k < nd; k++) { lb_slot *d = &g_lb[dests[k]];
        if (d->connected) { uint8_t cip[4]; lb_stamped(d->cip, cip); if (memcmp(cip, sip, 4) || d->cport != sport) continue; }   // a connected receiver ignores other senders
        if (d->qcount >= LB_QUEUE_MAX || d->qbytes + n > LB_BYTES_MAX) continue;
        lb_dgram *dg = malloc(sizeof *dg);
        if (!dg) continue;
        dg->data = malloc(n ? n : 1);
        if (!dg->data) { free(dg); continue; }
        memcpy(dg->data, b, n); memcpy(dg->ip, sip, 4); dg->port = sport; dg->len = (uint32_t)n; dg->next = NULL;
        if (d->tail) d->tail->next = dg; else d->head = dg;
        d->tail = dg; d->qcount++; d->qbytes += (uint32_t)n; enqueued = 1;
    }
    if (enqueued) pthread_cond_broadcast(&g_lb_cv);
    pthread_mutex_unlock(&g_lb_mu);
    NET_TRACE("socket::SendTo(fd %d, %lu bytes) -> %s", fd, n, enqueued ? "loopback" : "queue full");
    return enqueued ? (int)n : lb_err(SK_EAGAIN, LIBC_EAGAIN);
}
static uint64_t lb_now_ms(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000 + (uint64_t)t.tv_nsec / 1000000; }
int dm_lb_recvfrom(int fd, void *b, unsigned long n, int flags, void *a, unsigned *al) {
    pthread_mutex_lock(&g_lb_mu);
    lb_slot *s = lb_slot_of(fd);
    if (!s) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EBADF, LIBC_EBADF); }
    unsigned gen = s->gen;
    uint64_t deadline = s->rcvtimeo_ms > 0 ? lb_now_ms() + (uint64_t)s->rcvtimeo_ms : 0;
    for (;;) {
        if (!s->used || s->gen != gen) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EBADF, LIBC_EBADF); }   // closed under us (its slot may already be reused)
        if (s->shut_rd) { pthread_mutex_unlock(&g_lb_mu); return 0; }
        if (s->head) break;
        if (s->pending_err) { int e = s->pending_err; s->pending_err = 0; pthread_mutex_unlock(&g_lb_mu); return lb_err(e, e == SK_ECONNREFUSED ? LIBC_ECONNREFUSED : e); }
        if (s->nonblock || (flags & LB_MSG_DONTWAIT)) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EAGAIN, LIBC_EAGAIN); }
        struct timespec ts; clock_gettime(CLOCK_REALTIME, &ts);
        uint64_t now = lb_now_ms(), slice = 100;
        if (deadline) { if (now >= deadline) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EAGAIN, LIBC_EAGAIN); } if (deadline - now < slice) slice = deadline - now; }
        ts.tv_sec += (time_t)(slice / 1000); ts.tv_nsec += (long)(slice % 1000) * 1000000L;
        if (ts.tv_nsec >= 1000000000L) { ts.tv_sec++; ts.tv_nsec -= 1000000000L; }
        pthread_cond_timedwait(&g_lb_cv, &g_lb_mu, &ts);
    }
    lb_dgram *d = s->head;
    uint32_t copied = n < d->len ? (uint32_t)n : d->len;
    if (b && copied) memcpy(b, d->data, copied);
    uint32_t result = (flags & LB_MSG_TRUNC) ? d->len : copied;
    lb_fill_addr(a, al, d->ip, d->port);
    if (!(flags & LB_MSG_PEEK)) { s->head = d->next; if (!s->head) s->tail = NULL; s->qcount--; s->qbytes -= d->len; free(d->data); free(d); }
    pthread_mutex_unlock(&g_lb_mu);
    NET_TRACE("socket::RecvFrom(fd %d) -> %u bytes", fd, result);
    return (int)result;
}
int dm_lb_send(int fd, const void *b, unsigned long n, int flags) { return dm_lb_sendto(fd, b, n, flags, NULL, 0); }
int dm_lb_recv(int fd, void *b, unsigned long n, int flags) { return dm_lb_recvfrom(fd, b, n, flags, NULL, NULL); }
int dm_lb_close(int fd) {
    pthread_mutex_lock(&g_lb_mu);
    lb_slot *s = lb_slot_of(fd);
    if (!s) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EBADF, LIBC_EBADF); }
    lb_clear_locked(s);
    unsigned gen = s->gen + 1; memset(s, 0, sizeof *s); s->gen = gen;
    pthread_cond_broadcast(&g_lb_cv);   // a blocked reader (or poller that re-checks) sees the close by generation
    pthread_mutex_unlock(&g_lb_mu);
    return 0;
}
int dm_lb_fcntl(int fd, int cmd, long arg) {   // returns the guest value (F_GETFL flags), or -1 with the error set
    pthread_mutex_lock(&g_lb_mu);
    lb_slot *s = lb_slot_of(fd);
    if (!s) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EBADF, LIBC_EBADF); }
    int r;
    if (cmd == SK_F_GETFL) r = s->nonblock ? SK_O_NONBLOCK : 0;
    else if (cmd == SK_F_SETFL) { s->nonblock = !!(arg & SK_O_NONBLOCK); r = 0; }
    else if (cmd == SK_F_GETFD || cmd == SK_F_SETFD) r = 0;
    else { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EINVAL, LIBC_EINVAL); }
    pthread_mutex_unlock(&g_lb_mu);
    return r;
}
int dm_lb_getsockname(int fd, void *a, unsigned *al) {
    pthread_mutex_lock(&g_lb_mu);
    lb_slot *s = lb_slot_of(fd);
    if (!s) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EBADF, LIBC_EBADF); }
    if (s->bound) lb_fill_addr(a, al, s->bip, s->bport);
    else { uint8_t z[4] = {0, 0, 0, 0}; lb_fill_addr(a, al, z, 0); }
    pthread_mutex_unlock(&g_lb_mu);
    return 0;
}
int dm_lb_getpeername(int fd, void *a, unsigned *al) {
    pthread_mutex_lock(&g_lb_mu);
    lb_slot *s = lb_slot_of(fd);
    if (!s) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EBADF, LIBC_EBADF); }
    if (!s->connected) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_ENOTCONN, LIBC_ENOTCONN); }
    lb_fill_addr(a, al, s->cip, s->cport);
    pthread_mutex_unlock(&g_lb_mu);
    return 0;
}
// Option numbers are the guest's (FreeBSD): SOL_SOCKET is level 0xffff there (1 on the host), SO_RCVTIMEO 0x1006 and friends.
int dm_lb_setsockopt(int fd, int level, int opt, const void *val, unsigned len) {
    pthread_mutex_lock(&g_lb_mu);
    lb_slot *s = lb_slot_of(fd);
    if (!s) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EBADF, LIBC_EBADF); }
    if (level == 0xffff || level == 1) {
        if (opt == 0x1006 && val && len >= 16) { const int64_t *tv = val; int64_t ms = tv[0] * 1000 + tv[1] / 1000; s->rcvtimeo_ms = ms > 0 ? ms : 0; }
        else if (opt == 0x0002 && val && len >= (unsigned)sizeof(int)) s->reuse = !!*(const int *)val;
        else if (opt == 0x0020 && val && len >= (unsigned)sizeof(int)) s->broadcast = !!*(const int *)val;
        // SO_SNDTIMEO, the buffers and the rest a datagram queue does not need: accepted, as a console accepts them
    }
    pthread_mutex_unlock(&g_lb_mu);
    return 0;
}
int dm_lb_getsockopt(int fd, int level, int opt, void *val, unsigned *len) {
    pthread_mutex_lock(&g_lb_mu);
    lb_slot *s = lb_slot_of(fd);
    if (!s) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EBADF, LIBC_EBADF); }
    if (level == 0xffff || level == 1) {
        if (opt == 0x1006) { if (val && len && *len >= 16) { int64_t *tv = val; tv[0] = s->rcvtimeo_ms / 1000; tv[1] = (s->rcvtimeo_ms % 1000) * 1000; } if (len) *len = 16; pthread_mutex_unlock(&g_lb_mu); return 0; }
        if (opt == 0x1008) { if (val && len && *len >= (unsigned)sizeof(int)) *(int *)val = s->pending_err; s->pending_err = 0; if (len) *len = (unsigned)sizeof(int); pthread_mutex_unlock(&g_lb_mu); return 0; }
        int v = opt == 0x0002 ? s->reuse : opt == 0x0020 ? s->broadcast : opt == 0x1001 || opt == 0x1002 ? 65536 : 0;
        if (val && len && *len >= (unsigned)sizeof(int)) *(int *)val = v;
        if (len) *len = (unsigned)sizeof(int);
        pthread_mutex_unlock(&g_lb_mu);
        return 0;
    }
    if (len) *len = 0;
    pthread_mutex_unlock(&g_lb_mu);
    return 0;
}
int dm_lb_shutdown(int fd, int how) {   // ShutdownMethod: SHUT_RD 0, SHUT_WR 1, SHUT_RDWR 2, as BSD numbers them
    pthread_mutex_lock(&g_lb_mu);
    lb_slot *s = lb_slot_of(fd);
    if (!s) { pthread_mutex_unlock(&g_lb_mu); return lb_err(SK_EBADF, LIBC_EBADF); }
    if (how == 0 || how == 2) { s->shut_rd = 1; lb_clear_locked(s); }
    if (how == 1 || how == 2) s->shut_wr = 1;
    pthread_cond_broadcast(&g_lb_cv);
    pthread_mutex_unlock(&g_lb_mu);
    return 0;
}
static int lb_ready_locked(const lb_slot *s, int ev) {   // caller holds g_lb_mu
    int r = 0;
    if (s->shut_rd) r |= SK_POLLIN | 0x10;   // POLLIN|POLLHUP: end of input, reported whatever was asked
    else if (s->head && (ev & (SK_POLLIN | SK_POLLRDNORM))) r |= SK_POLLIN;
    if (s->pending_err) r |= 8;   // POLLERR
    if (!s->shut_wr && s->qcount < LB_QUEUE_MAX && (ev & SK_POLLOUT)) r |= SK_POLLOUT;
    return r;
}

typedef struct { int32_t fd; int16_t events, revents; } sk_pollfd;
static int efd_ready(int i, int ev) {   // the poll events an eventfd has now. Caller holds g_efd_mu
    return (ev & (SK_POLLIN | SK_POLLRDNORM) & (g_efd[i].count ? ~0 : 0)) | (ev & (SK_POLLOUT | SK_POLLWRNORM) & (g_efd[i].count < UINT64_MAX - 1 ? ~0 : 0));
}
// Poll: eventfds are waited on (in slices of at most 100 ms, as an endless wait, sk_idle). A descriptor the host never made (it creates no socket) reports no event: Star Fox's HTTP
// thread polls two with a zero timeout, its wake-up eventfd that failed (-1) and a garbage one, and takes any failure but EINTR as fatal (main+0xbe2efc4). On a console a socket with
// nothing to say reports no event at the timeout, so that is the answer for every such descriptor: nothing ready, the timeout waited out, 0. Failing with ENETDOWN here made the loop abort
// DM_COOP: a poll that has one of the co-op module's virtual sockets in it (descriptors COOP_FD_BASE.. made by coop_vnet_socket) waits in short slices over both kinds: the module's queues for
// the virtual ones (coop_vnet_poll with no wait), the eventfd table for the others. A wait of -1 is the usual 100 ms idle, as sk_idle. The list is passed to the module 64 descriptors at
// a time, so one of any length gets every revents written
static int coop_mixed_poll(coop_node *cn, sk_pollfd *p, uint64_t n, int ms) {
    int64_t left = ms < 0 ? 100 : ms;
    for (;;) {
        int ready = 0;
        for (uint64_t base = 0; base < n;) {
            coop_pollfd v[64];
            uint64_t count = n - base < 64 ? n - base : 64;
            for (uint64_t i = 0; i < count; i++) {
                uint64_t at = base + i;
                int virt = p[at].fd >= COOP_FD_BASE && coop_vnet_is(cn, p[at].fd);
                v[i].fd = virt ? p[at].fd : -1;
                v[i].events = p[at].events;
                v[i].revents = 0;
            }
            int poll_result = coop_vnet_poll(cn, v, count, 0);
            if (poll_result < 0) return dm_coop_ret(poll_result);
            pthread_mutex_lock(&g_efd_mu);
            for (uint64_t i = 0; i < count; i++) {
                uint64_t at = base + i;
                if (v[i].fd >= 0) p[at].revents = v[i].revents;
                else {
                    int k = p[at].fd >= 0 ? efd_slot(p[at].fd) : -1;
                    p[at].revents = (int16_t)(k >= 0 ? efd_ready(k, p[at].events) : 0);
                }
                ready += p[at].revents != 0;
            }
            pthread_mutex_unlock(&g_efd_mu);
            base += count;
        }
        if (ready || left <= 0) return ready;
        dm_guest_sleep_ns(2000000);
        left -= 2;
    }
}
static int net_mixed_poll(sk_pollfd *p, uint64_t n, int ms, coop_node *cn) {
    // Network-mode descriptors mixed with offline ones (loopback/eventfd, and co-op virtual sockets should any exist):
    // each slice asks every transport with no wait (dm_net_poll leaves descriptors it does not own untouched), then sleeps 2 ms of guest time.
    unsigned *gens = NULL;
    if (n && n <= 4096) gens = malloc(n * sizeof *gens);
    if (gens) { pthread_mutex_lock(&g_lb_mu); for (uint64_t i = 0; i < n; i++) { lb_slot *sl = lb_slot_of(p[i].fd); gens[i] = sl ? sl->gen : ~0u; } pthread_mutex_unlock(&g_lb_mu); }
    int ready = 0;
    for (int64_t left = ms < 0 ? 100 : ms;;) {
        dm_net_poll(p, n, 0);
        if (cn) {
            for (uint64_t base = 0; base < n;) {
                coop_pollfd v[64];
                uint64_t count = n - base < 64 ? n - base : 64;
                for (uint64_t i = 0; i < count; i++) {
                    uint64_t at = base + i;
                    int virt = p[at].fd >= COOP_FD_BASE && coop_vnet_is(cn, p[at].fd);
                    v[i].fd = virt ? p[at].fd : -1;
                    v[i].events = p[at].events;
                    v[i].revents = 0;
                }
                int poll_result = coop_vnet_poll(cn, v, count, 0);
                if (poll_result < 0) { free(gens); return dm_coop_ret(poll_result); }
                for (uint64_t i = 0; i < count; i++) if (v[i].fd >= 0) p[base + i].revents = v[i].revents;
                base += count;
            }
        }
        pthread_mutex_lock(&g_efd_mu);
        for (uint64_t i = 0; i < n; i++) { int k = p[i].fd >= 0 ? efd_slot(p[i].fd) : -1; if (k >= 0) p[i].revents = (int16_t)efd_ready(k, p[i].events); }
        pthread_mutex_unlock(&g_efd_mu);
        pthread_mutex_lock(&g_lb_mu);
        for (uint64_t i = 0; i < n; i++) { int li = p[i].fd - LB_BASE; if (li < 0 || li >= LB_MAX) continue; lb_slot *sl = lb_slot_of(p[i].fd);
            p[i].revents = (int16_t)(!sl || (gens && sl->gen != gens[i]) ? SK_POLLNVAL : lb_ready_locked(sl, p[i].events)); }
        pthread_mutex_unlock(&g_lb_mu);
        ready = 0; for (uint64_t i = 0; i < n; i++) ready += p[i].revents != 0;
        if (ready || left <= 0) break;
        dm_guest_sleep_ns(2000000); left -= 2;
    }
    free(gens);
    return ready;
}
int dm_sk_poll(void *fds, uint64_t n, int ms) {   // also hle_offline.c's plain pollfd form
    sk_pollfd *p = fds; int any_lb = 0;
    if (dm_net_enabled() && n > DM_NET_FD_END) { dm_sk_set_errno(22); return -1; }   // EINVAL before scanning: the transport's fd_set holds 1024 (a count past it may not even have that many entries behind it)
    for (uint64_t i = 0; i < n; i++) if (dm_lb_is(p[i].fd)) { any_lb = 1; break; }
    if (dm_net_enabled()) {
        int any_net = 0, other = any_lb;
        coop_node *cn = NULL;
        for (uint64_t i = 0; i < n; i++) if (dm_net_owns(p[i].fd)) { any_net = 1; break; }
        if (any_net && !other) {
            pthread_mutex_lock(&g_efd_mu);
            for (uint64_t i = 0; i < n; i++) if (p[i].fd >= 0 && efd_slot(p[i].fd) >= 0) { other = 1; break; }
            pthread_mutex_unlock(&g_efd_mu);
        }
        if (any_net && !other) return dm_net_poll(fds, n, ms < 0 ? 100 : ms);   // the common network-mode list: one host poll over the transport's own descriptors; an endless wait returns every 100 ms, as the offline service's does
        if (any_net) return net_mixed_poll(p, n, ms, cn);
    }
    if (!any_lb) { coop_node *cn = dm_coop_node(); if (cn) { for (uint64_t i = 0; i < n; i++) if (p[i].fd >= COOP_FD_BASE && coop_vnet_is(cn, p[i].fd)) return coop_mixed_poll(cn, p, n, ms); } }
    int any = 0;
    pthread_mutex_lock(&g_efd_mu);
    for (uint64_t i = 0; i < n; i++) if (p[i].fd >= 0) {
        if (efd_slot(p[i].fd) >= 0 || dm_lb_is(p[i].fd)) { any = 1; continue; }
        static int once; if (!once++) LOG("socket: Poll of %llu descriptors with one the host never made (fd %d, events %#x; %d ms): nothing ready at the timeout", (unsigned long long)n, p[i].fd, p[i].events, ms);
    }
    if (!any) { pthread_mutex_unlock(&g_efd_mu); for (uint64_t i = 0; i < n; i++) p[i].revents = 0; return sk_idle(ms); }
    int ready;
    if (!any_lb) {
        for (int64_t left = ms;;) {
            ready = 0;
            for (uint64_t i = 0; i < n; i++) { int k = p[i].fd >= 0 ? efd_slot(p[i].fd) : -1; p[i].revents = (int16_t)(k >= 0 ? efd_ready(k, p[i].events) : 0); ready += p[i].revents != 0; }
            if (ready || !left || !efd_wait(left)) break;   // ready, a zero timeout, or a slice passed with no change
            if (left > 0) left = left > 100 ? left - 100 : 0;
        }
        pthread_mutex_unlock(&g_efd_mu);
        return ready;
    }
    pthread_mutex_unlock(&g_efd_mu);
    // A loopback descriptor is in the list: re-check both tables in short guest sleeps, as coop_mixed_poll does, so a
    // datagram arriving (or a close) is seen within the timeout. Generations are taken first: a descriptor closed
    // and reused while waiting reports POLLNVAL instead of the new socket's readiness.
    unsigned *gens = NULL;
    if (n && n <= 4096) gens = malloc(n * sizeof *gens);
    if (gens) { pthread_mutex_lock(&g_lb_mu); for (uint64_t i = 0; i < n; i++) { lb_slot *s = lb_slot_of(p[i].fd); gens[i] = s ? s->gen : ~0u; } pthread_mutex_unlock(&g_lb_mu); }
    for (int64_t left = ms < 0 ? 100 : ms;;) {
        for (uint64_t i = 0; i < n; i++) p[i].revents = 0;
        pthread_mutex_lock(&g_efd_mu);
        for (uint64_t i = 0; i < n; i++) { int k = p[i].fd >= 0 ? efd_slot(p[i].fd) : -1; if (k >= 0) p[i].revents = (int16_t)efd_ready(k, p[i].events); }
        pthread_mutex_unlock(&g_efd_mu);
        pthread_mutex_lock(&g_lb_mu);
        for (uint64_t i = 0; i < n; i++) { int li = p[i].fd - LB_BASE; if (li < 0 || li >= LB_MAX) continue; lb_slot *s = lb_slot_of(p[i].fd);
            p[i].revents = (int16_t)(!s || (gens && s->gen != gens[i]) ? SK_POLLNVAL : lb_ready_locked(s, p[i].events)); }
        pthread_mutex_unlock(&g_lb_mu);
        ready = 0; for (uint64_t i = 0; i < n; i++) ready += p[i].revents != 0;
        if (ready || left <= 0) break;
        dm_guest_sleep_ns(2000000); left -= 2;
    }
    free(gens);
    return ready;
}
int dm_sk_select(int nfds, const uint64_t *r, const uint64_t *w, const uint64_t *e, const int64_t *tv) {   // fd_set: 1024 bits; timeval: {i64 seconds, i64 microseconds}
    uint64_t *sets[3] = {(uint64_t *)r, (uint64_t *)w, (uint64_t *)e}, want[3][16] = {{0}}; int any = 0;
    if (nfds > 1024) nfds = 1024;
    coop_node *cn = dm_coop_node();   // made (once) before the eventfd lock is taken
    pthread_mutex_lock(&g_efd_mu);
    for (int k = 0; k < 3; k++) for (int fd = 0; sets[k] && fd < nfds; fd++) if (sets[k][fd >> 6] >> (fd & 63) & 1) {
        if (efd_slot(fd) < 0 && !dm_lb_is(fd) && !dm_net_owns(fd) && !(cn && fd >= COOP_FD_BASE && coop_vnet_is(cn, fd))) { pthread_mutex_unlock(&g_efd_mu); return sk_fail(); }
        want[k][fd >> 6] |= 1ull << (fd & 63); any = 1;
    }
    pthread_mutex_unlock(&g_efd_mu);
    int64_t ms = tv ? tv[0] * 1000 + tv[1] / 1000 : -1;
    if (!any) return sk_idle(ms);
    sk_pollfd p[(EFD_MAX + LB_MAX + DM_COOP_FD_MAX + (DM_NET_FD_END - DM_NET_FD_BASE)) * 3]; unsigned char from[sizeof p / sizeof *p];
    int np = 0, ev[3] = {SK_POLLIN, SK_POLLOUT, SK_POLLPRI};   // the exception set is urgent data (POLLPRI), which only a network-mode TCP socket can have
    for (int k = 0; k < 3; k++) for (int fd = 0; fd < nfds; fd++) if (want[k][fd >> 6] >> (fd & 63) & 1 && np < (int)(sizeof p / sizeof *p)) {
        from[np] = (unsigned char)k; p[np++] = (sk_pollfd){fd, (int16_t)ev[k], 0};
    }
    int got = dm_sk_poll(p, (uint64_t)np, (int)ms);
    if (got < 0) return got;
    // A virtual socket can close after validation. Select reports EBADF, not
    // Poll's POLLNVAL; leave all caller sets untouched on this error.
    for (int i = 0; i < np; i++) if (p[i].revents & SK_POLLNVAL) return efd_err(SK_EBADF, LIBC_EBADF);
    for (int k = 0; k < 3; k++) if (sets[k]) for (int fd = 0; fd < nfds; fd++) if (want[k][fd >> 6] >> (fd & 63) & 1) sets[k][fd >> 6] &= ~(1ull << (fd & 63));
    for (int i = 0; i < np; i++) if (p[i].revents) { int k = from[i]; sets[k][p[i].fd >> 6] |= 1ull << (p[i].fd & 63); }
    return got;
}
SKF("_ZN2nn6socket6SocketENS0_6FamilyENS0_4TypeENS0_8ProtocolE", h_sk_Socket, int a, int b, int c) { if (dm_net_enabled()) return dm_net_socket(a, b, c); coop_node *cn = dm_coop_node(); if (cn) { int r = dm_coop_ret(coop_vnet_socket(cn, a, b, c)); if (r >= 0) return r; int fd = dm_lb_socket(a, b, c); return fd >= 0 ? fd : r; } int fd = dm_lb_socket(a, b, c); return fd >= 0 ? fd : sk_fail(); }
SKF("_ZN2nn6socket4BindEiPKNS0_8SockAddrEj", h_sk_Bind, int s, const void *a, unsigned n) { if (dm_net_owns(s)) return dm_net_bind(s, a, n); if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_bind(dm_coop_node(), s, a, n)); if (dm_lb_is(s)) return dm_lb_bind(s, a, n); return sk_fail(); }
SKF("_ZN2nn6socket7ConnectEiPKNS0_8SockAddrEj", h_sk_Connect, int s, const void *a, unsigned n) { if (dm_net_owns(s)) return dm_net_connect(s, a, n); if (dm_lb_is(s)) return dm_lb_connect(s, a, n); return sk_fail(); }
SKF("_ZN2nn6socket6ListenEii", h_sk_Listen, int s, int n) { if (dm_net_owns(s)) return dm_net_listen(s, n); return sk_fail(); }
SKF("_ZN2nn6socket6AcceptEiPNS0_8SockAddrEPj", h_sk_Accept, int s, void *a, unsigned *n) { if (dm_net_owns(s)) return dm_net_accept(s, a, n); return sk_fail(); }
SKF("_ZN2nn6socket5CloseEi", h_sk_Close, int s) { if (dm_net_owns(s)) return dm_net_close(s); if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_close(dm_coop_node(), s)); if (dm_lb_is(s)) return dm_lb_close(s); return efd_close(s) ? 0 : sk_fail(); }
SKF("_ZN2nn6socket11GetPeerNameEiPNS0_8SockAddrEPj", h_sk_GetPeerName, int s, void *a, unsigned *n) { if (dm_net_owns(s)) return dm_net_name(s, a, n, 1); if (dm_lb_is(s)) return dm_lb_getpeername(s, a, n); return sk_fail(); }
SKF("_ZN2nn6socket11GetSockNameEiPNS0_8SockAddrEPj", h_sk_GetSockName, int s, void *a, unsigned *n) { if (dm_net_owns(s)) return dm_net_name(s, a, n, 0); if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_getsockname(dm_coop_node(), s, a, n)); if (dm_lb_is(s)) return dm_lb_getsockname(s, a, n); return sk_fail(); }
SKF("_ZN2nn6socket10GetSockOptEiNS0_5LevelENS0_6OptionEPvPj", h_sk_GetSockOpt, int s, int l, int o, void *v, unsigned *n) { if (dm_net_owns(s)) return dm_net_sockopt(s, l, o, v, n, 0); if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_getsockopt(dm_coop_node(), s, l, o, v, n)); if (dm_lb_is(s)) return dm_lb_getsockopt(s, l, o, v, n); return sk_fail(); }
SKF("_ZN2nn6socket10SetSockOptEiNS0_5LevelENS0_6OptionEPKvj", h_sk_SetSockOpt, int s, int l, int o, const void *v, unsigned n) { { unsigned nn = n; if (dm_net_owns(s)) return dm_net_sockopt(s, l, o, (void *)v, &nn, 1); } if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_setsockopt(dm_coop_node(), s, l, o, v, n)); if (dm_lb_is(s)) return dm_lb_setsockopt(s, l, o, v, n); return sk_fail(); }
SKF("_ZN2nn6socket5FcntlEiNS0_12FcntlCommandEz", h_sk_Fcntl, int s, int c, long a) { if (dm_net_owns(s)) return dm_net_fcntl(s, c, (int)a); if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_fcntl(dm_coop_node(), s, c, (int)a)); if (dm_lb_is(s)) return dm_lb_fcntl(s, c, a); int r; return efd_fcntl(s, c, a, &r) ? r : sk_fail(); }
// SDK 21 overloads Star Fox imports: plain sockaddr, the ShutdownMethod enum, Read / Write and a name lookup without options; SetAllocator keeps nothing, as no session is created
SKF("_ZN2nn6socket11GetPeerNameEiP8sockaddrPj", h_sk_GetPeerName21, int s, void *a, unsigned *n) { if (dm_net_owns(s)) return dm_net_name(s, a, n, 1); if (dm_lb_is(s)) return dm_lb_getpeername(s, a, n); return sk_fail(); }
SKF("_ZN2nn6socket8ShutdownEiNS0_14ShutdownMethodE", h_sk_Shutdown21, int s, int how) { if (dm_net_owns(s)) return dm_net_shutdown(s, how); if (dm_coop_vfd(s)) return 0; if (dm_lb_is(s)) return dm_lb_shutdown(s, how); return sk_fail(); }
// Read / Write on a network-mode event descriptor move its 8-byte counter (a socket call on one is ENOTSOCK, as dm_net_recv/send report)
static long sk_net_read(int fd, void *data, unsigned long size) {
    if (!dm_net_is_event(fd)) return dm_net_recv(fd, data, size, 0, NULL, NULL);
    if (!data || size < sizeof(uint64_t)) { dm_sk_set_errno(SK_EINVAL); return -1; }
    uint64_t v; if (dm_net_eventfd_read(fd, &v)) return -1;
    memcpy(data, &v, sizeof v); return sizeof v;
}
static long sk_net_write(int fd, const void *data, unsigned long size) {
    if (!dm_net_is_event(fd)) return dm_net_send(fd, data, size, 0, NULL, 0);
    if (!data || size < sizeof(uint64_t)) { dm_sk_set_errno(SK_EINVAL); return -1; }
    uint64_t v; memcpy(&v, data, sizeof v); return dm_net_eventfd_write(fd, v) ? -1 : (long)sizeof v;
}
HLE_FORCE("_ZN2nn6socket4ReadEiPvm", "bsd socket service (cut)", long, h_sk_Read, int s, void *b, unsigned long n) { if (dm_net_owns(s)) return sk_net_read(s, b, n); if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_recvfrom(dm_coop_node(), s, b, n, 0, NULL, NULL)); if (dm_lb_is(s)) return dm_lb_recv(s, b, n, 0); return sk_fail(); }
HLE_FORCE("_ZN2nn6socket5WriteEiPKvm", "bsd socket service (cut)", long, h_sk_Write, int s, const void *b, unsigned long n) { if (dm_net_owns(s)) return sk_net_write(s, b, n); if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_sendto(dm_coop_node(), s, b, n, 0, NULL, 0)); if (dm_lb_is(s)) return dm_lb_send(s, b, n, 0); return sk_fail(); }
HLE_FORCE("_ZN2nn6socket16GetHostEntByNameEPKc", "name resolution: IPv4 literals locally, DNS in online mode", void *, h_sk_GetHostEnt21, const char *n) { return dm_net_gethostbyname(n, 0); }
HLE_FORCE("_ZN2nn6socket12SetAllocatorEPNS_14MemoryResourceE", "socket library allocator; no session is created, ignored", void, h_sk_SetAlloc, void *r) { (void)r; }
SKF("_ZN2nn6socket4PollEPNS0_6PollFdEmi", h_sk_Poll, void *f, unsigned long n, int t) { return dm_sk_poll(f, n, t); }
// The C library's poll (SDK 21's nnmusl, Star Fox): it needs the socket state of the initialization cut above and fails with EFAULT without it, which the game's loop takes as fatal, so it goes
// to the host's Poll too
SKF("poll", h_libc_Poll, void *f, unsigned long n, int t) { return dm_sk_poll(f, n, t); }
// SDK nnmusl's multi-purpose POSIX descriptor operations (close, fcntl, read, write) consult nnmusl's internal fd table before forwarding to nn::socket.
// Because host sockets replace nn::socket::Socket without populating nnmusl's table, calling POSIX close/fcntl/read/write on a host socket (e.g. Unity 6 baselib_Socket)
// fails with EBADF in nnmusl. Route open host socket descriptors to host socket hooks and forward all other descriptors to SDK nnmusl via guest_sym.
static int sk_owns_open(int fd) {
    return (dm_net_owns(fd) && dm_net_enabled()) || dm_coop_vfd(fd) || dm_lb_is(fd);
}
static void *sk_orig_sym(_Atomic uintptr_t *slot, const char *name) {
    uintptr_t p = atomic_load_explicit(slot, memory_order_acquire);
    if (!p) {
        void *sym = guest_sym(name);
        p = sym ? (uintptr_t)sym : 1;
        atomic_store_explicit(slot, p, memory_order_release);
    }
    return p == 1 ? NULL : (void *)p;
}
HLE_FORCE("close", "host socket close when fd is a host socket, else SDK nnmusl close", int, h_libc_Close, int fd) {
    if (sk_owns_open(fd)) return h_sk_Close(fd);
    static _Atomic uintptr_t orig; int (*fn)(int) = sk_orig_sym(&orig, "close");
    return fn ? fn(fd) : (dm_sk_set_errno(SK_EBADF), -1);
}
HLE_FORCE("fcntl", "host socket fcntl when fd is a host socket, else SDK nnmusl fcntl", int, h_libc_Fcntl, int fd, int cmd, intptr_t arg) {
    if (sk_owns_open(fd)) return h_sk_Fcntl(fd, cmd, (long)arg);
    static _Atomic uintptr_t orig; int (*fn)(int, int, intptr_t) = sk_orig_sym(&orig, "fcntl");
    return fn ? fn(fd, cmd, arg) : (dm_sk_set_errno(SK_EBADF), -1);
}
HLE_FORCE("read", "host socket/EventFd read when fd is a host socket, else SDK nnmusl read", long, h_libc_Read, int fd, void *buf, unsigned long n) {
    if (sk_owns_open(fd)) return h_sk_Read(fd, buf, n);
    static _Atomic uintptr_t orig; long (*fn)(int, void *, unsigned long) = sk_orig_sym(&orig, "read");
    return fn ? fn(fd, buf, n) : (dm_sk_set_errno(SK_EBADF), -1);
}
HLE_FORCE("write", "host socket/EventFd write when fd is a host socket, else SDK nnmusl write", long, h_libc_Write, int fd, const void *buf, unsigned long n) {
    if (sk_owns_open(fd)) return h_sk_Write(fd, buf, n);
    static _Atomic uintptr_t orig; long (*fn)(int, const void *, unsigned long) = sk_orig_sym(&orig, "write");
    return fn ? fn(fd, buf, n) : (dm_sk_set_errno(SK_EBADF), -1);
}
SKF("_ZN2nn6socket6SelectEiPNS0_5FdSetES2_S2_PNS0_7TimeValE", h_sk_Select, int n, void *r, void *w, void *e, void *t) { return dm_sk_select(n, r, w, e, t); }
SKF("_ZN2nn6socket17ResolverGetOptionEPNS0_14ResolverOptionENS0_17ResolverOptionKeyE", h_sk_ResGet, void *o, int k) { (void)o; (void)k; return sk_fail(); }
SKF("_ZN2nn6socket17ResolverSetOptionERKNS0_14ResolverOptionE", h_sk_ResSet, const void *o) { (void)o; return sk_fail(); }
HLE_FORCE("_ZN2nn6socket4RecvEiPvmNS0_7MsgFlagE", "bsd socket service (cut)", long, h_sk_Recv, int s, void *b, unsigned long n, int f) { if (dm_net_owns(s)) return dm_net_recv(s, b, n, f, NULL, NULL); if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_recvfrom(dm_coop_node(), s, b, n, f, NULL, NULL)); if (dm_lb_is(s)) return dm_lb_recv(s, b, n, f); return sk_fail(); }
HLE_FORCE("_ZN2nn6socket8RecvFromEiPvmNS0_7MsgFlagEPNS0_8SockAddrEPj", "bsd socket service (cut)", long, h_sk_RecvFrom, int s, void *b, unsigned long n, int f, void *a, unsigned *al) { if (dm_net_owns(s)) return dm_net_recv(s, b, n, f, a, al); if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_recvfrom(dm_coop_node(), s, b, n, f, a, al)); if (dm_lb_is(s)) return dm_lb_recvfrom(s, b, n, f, a, al); return sk_fail(); }
HLE_FORCE("_ZN2nn6socket4SendEiPKvmNS0_7MsgFlagE", "bsd socket service (cut)", long, h_sk_Send, int s, const void *b, unsigned long n, int f) { if (dm_net_owns(s)) return dm_net_send(s, b, n, f, NULL, 0); if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_sendto(dm_coop_node(), s, b, n, f, NULL, 0)); if (dm_lb_is(s)) return dm_lb_send(s, b, n, f); return sk_fail(); }
HLE_FORCE("_ZN2nn6socket11GetAddrInfoEPKcS2_PKNS0_8AddrInfoEPPS3_", "name resolution: offline EAI_FAIL; network mode literals / DNS in online mode", int, h_sk_GetAddrInfo, const char *h, const char *s, const void *hint, void **res) {
    if (dm_net_enabled()) return dm_net_getaddrinfo(h, s, hint, res, DM_NET_AI_MODERN);
    (void)h; (void)s; (void)hint; if (res) *res = NULL; return 4;   // EAI_FAIL
}
HLE_FORCE("_ZN2nn6socket12FreeAddrInfoEPNS0_8AddrInfoE", "pairs with GetAddrInfo", void, h_sk_FreeAddrInfo, void *ai) { if (dm_net_enabled()) dm_net_freeaddrinfo(ai); }
HLE_FORCE("_ZN2nn6socket16GetHostEntByNameEPKcPKNS0_14ResolverOptionEm", "name resolution: IPv4 literals locally, DNS in online mode", void *, h_sk_GetHostEnt, const char *n, const void *o, unsigned long c) { (void)o; (void)c; return dm_net_gethostbyname(n, 0); }
HLE_FORCE("_ZN2nn6socket13GetHostByNameEPKc", "name resolution: IPv4 literals locally, DNS in online mode", void *, h_sk_GetHostByName, const char *n) { return dm_net_gethostbyname(n, 0); }
HLE_FORCE("_ZN2nn6socket13GetHostByNameEPKci", "cancellable name resolution: offline NULL; online system DNS", void *, h_sk_GetHostCancel, const char *n, uint32_t id) { return dm_net_online_enabled() ? dm_net_gethostbyname(n, id) : (dm_sk_set_errno(sk_net_down()), (void *)0); }
HLE_FORCE("_ZN2nn6socket19RequestCancelHandleEv", "offline/LAN: 0 with ENETDOWN; online: a nonzero resolver cancel ID", uint32_t, h_sk_RequestCancel, void) {
    if (!dm_net_online_enabled()) { dm_sk_set_errno(sk_net_down()); return 0; }
    return dm_net_request_cancel_handle();
}
HLE_FORCE("_ZN2nn6socket6CancelEi", "offline/LAN: -1 with ENETDOWN; online: cancels lookups using the ID", int, h_sk_Cancel, int id) {
    return dm_net_online_enabled() ? dm_net_cancel((uint32_t)id) : sk_fail();
}
HLE_FORCE("_ZN2nn6socket12GetLastErrorEv", "socket error code kept by the host; the game's errno in network mode", int, h_sk_GetLastError, void) { return dm_sk_errno(); }
// C interface
SKF("nnsocketSocket", h_nsk_Socket, int a, int b, int c) { return h_sk_Socket(a, b, c); }
SKF("nnsocketBind", h_nsk_Bind, int s, const void *a, unsigned n) { return h_sk_Bind(s, a, n); }
SKF("nnsocketConnect", h_nsk_Connect, int s, const void *a, unsigned n) { return h_sk_Connect(s, a, n); }
SKF("nnsocketClose", h_nsk_Close, int s) { return h_sk_Close(s); }
SKF("nnsocketGetPeerName", h_nsk_GetPeerName, int s, void *a, unsigned *n) { return h_sk_GetPeerName(s, a, n); }
SKF("nnsocketGetSockName", h_nsk_GetSockName, int s, void *a, unsigned *n) { return h_sk_GetSockName(s, a, n); }
SKF("nnsocketGetSockOpt", h_nsk_GetSockOpt, int s, int l, int o, void *v, unsigned *n) { return h_sk_GetSockOpt(s, l, o, v, n); }
SKF("nnsocketSetSockOpt", h_nsk_SetSockOpt, int s, int l, int o, const void *v, unsigned n) { return h_sk_SetSockOpt(s, l, o, v, n); }
SKF("nnsocketFcntl", h_nsk_Fcntl, int s, int c, long a) { return h_sk_Fcntl(s, c, a); }
SKF("nnsocketPoll", h_nsk_Poll, void *f, unsigned long n, int t) { return dm_sk_poll(f, n, t); }
SKF("nnsocketResolverGetOption", h_nsk_ResGet, void *o, int k) { (void)o; (void)k; return sk_fail(); }
SKF("nnsocketResolverSetOption", h_nsk_ResSet, const void *o) { (void)o; return sk_fail(); }
HLE_FORCE("nnsocketRecv", "bsd socket service (cut)", long, h_nsk_Recv, int s, void *b, unsigned long n, int f) { if (dm_net_owns(s)) return dm_net_recv(s, b, n, f, NULL, NULL); if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_recvfrom(dm_coop_node(), s, b, n, f, NULL, NULL)); if (dm_lb_is(s)) return dm_lb_recv(s, b, n, f); return sk_fail(); }
HLE_FORCE("nnsocketSend", "bsd socket service (cut)", long, h_nsk_Send, int s, const void *b, unsigned long n, int f) { if (dm_net_owns(s)) return dm_net_send(s, b, n, f, NULL, 0); if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_sendto(dm_coop_node(), s, b, n, f, NULL, 0)); if (dm_lb_is(s)) return dm_lb_send(s, b, n, f); return sk_fail(); }
HLE_FORCE("nnsocketGetHostByNameWithOptions", "name resolution: IPv4 literals locally, DNS in online mode", void *, h_nsk_GetHost, const char *n, const void *o, unsigned long c) { (void)o; (void)c; return dm_net_gethostbyname(n, 0); }
HLE_FORCE("nnsocketGetHostByNameCancel", "cancellable name resolution: offline NULL; online system DNS", void *, h_nsk_GetHostCancel, const char *n, uint32_t id) { return dm_net_online_enabled() ? dm_net_gethostbyname(n, id) : (dm_sk_set_errno(sk_net_down()), (void *)0); }
HLE_FORCE("nnsocketRequestCancelHandle", "offline/LAN: 0 with ENETDOWN; online: a nonzero resolver cancel ID", uint32_t, h_nsk_RequestCancel, void) {
    if (!dm_net_online_enabled()) { dm_sk_set_errno(sk_net_down()); return 0; }
    return dm_net_request_cancel_handle();
}
HLE_FORCE("nnsocketCancel", "offline/LAN: -1 with ENETDOWN; online: cancels lookups using the ID", int, h_nsk_Cancel, uint32_t id) {
    return dm_net_online_enabled() ? dm_net_cancel(id) : sk_fail();
}
HLE_FORCE("nnsocketRead", "local UDP/EventFd (offline BSD service)", long, h_nsk_Read, int s, void *b, unsigned long n) { return h_sk_Read(s, b, n); }
HLE_FORCE("nnsocketWrite", "local UDP/EventFd (offline BSD service)", long, h_nsk_Write, int s, const void *b, unsigned long n) { return h_sk_Write(s, b, n); }
HLE_FORCE("nnsocketRecvFrom", "local UDP (offline BSD service)", long, h_nsk_RecvFrom, int s, void *b, unsigned long n, int f, void *a, unsigned *al) { return h_sk_RecvFrom(s, b, n, f, a, al); }
HLE_FORCE("nnsocketSendTo", "local UDP (offline BSD service)", long, h_nsk_SendTo, int s, const void *b, unsigned long n, int f, const void *a, unsigned al) { return dm_net_owns(s) ? dm_net_send(s, b, n, f, a, al) : (dm_coop_vfd(s) ? dm_coop_ret(coop_vnet_sendto(dm_coop_node(), s, b, n, f, a, al)) : (dm_lb_is(s) ? dm_lb_sendto(s, b, n, f, a, al) : sk_fail())); }
// RecvMsg / SendMsg, network mode only (offline they stay cut). gRPC's TCP endpoint does all its reads and writes with them (nn::npln: Super Mario Bros. Wonder). Horizon's
// msghdr is FreeBSD's, 0x30 bytes: name +0x00, namelen +0x08, iov +0x10, iovlen (int) +0x18, control +0x20, controllen +0x28, flags +0x2c; SDK 16's detail::RecvMsg (Wonder 1.2.1
// sdk+0x14cf70) copies those 0x30 bytes into an mmsghdr and calls RecvMMsg with one message. The data goes through one host buffer, gathered before a send and scattered after a
// receive. No ancillary data is carried: a receive reports none (controllen 0), and a send that has some fails with EOPNOTSUPP rather than drop it. The buffer holds at most
// SK_MSG_MAX bytes: on a stream a longer message moves in part, as a real socket may move less than asked, and a datagram that long fails with EMSGSIZE. A datagram longer than
// the iovecs is cut to them and reported with MSG_TRUNC (FreeBSD's 0x10): the receive asks for one byte more to see it
typedef struct { void *base; uint64_t len; } sk_iovec;
typedef struct { void *name; uint32_t namelen, pad0; sk_iovec *iov; int32_t iovlen, pad1; void *control; uint32_t controllen; int32_t flags; } sk_msghdr;
_Static_assert(sizeof(sk_msghdr) == 0x30 && offsetof(sk_msghdr, iov) == 0x10 && offsetof(sk_msghdr, controllen) == 0x28 && offsetof(sk_msghdr, flags) == 0x2c, "Horizon msghdr");
enum { SK_MSG_IOV_MAX = 1024, SK_MSG_MAX = 16 << 20, SK_MSG_TRUNC = 0x10 };
static int sk_msg_error(int e) { dm_sk_set_errno(e); return -1; }
static int sk_datagram(int fd) {   // SO_TYPE: network sockets answer in guest type numbers (1 stream, 2 datagram); loopback endpoints are datagrams
    if (dm_net_owns(fd)) { int type = 0; unsigned n = sizeof type; return !dm_net_sockopt(fd, 0xffff, 0x1008, &type, &n, 0) && type == 2; }
    return dm_lb_is(fd);
}
static long sk_msg_size(const sk_msghdr *m, int datagram) {
    if (!m) return sk_msg_error(14);
    if (m->iovlen < 0 || m->iovlen > SK_MSG_IOV_MAX || (m->iovlen && !m->iov)) return sk_msg_error(SK_EINVAL);
    uint64_t total = 0;   // stops at SK_MSG_MAX + 1, whatever the lengths add up to
    for (int i = 0; i < m->iovlen; i++) {
        if (m->iov[i].len && !m->iov[i].base) return sk_msg_error(14);
        if (total <= SK_MSG_MAX) total = m->iov[i].len > SK_MSG_MAX - total ? SK_MSG_MAX + 1ull : total + m->iov[i].len;
    }
    if (total > SK_MSG_MAX) { if (datagram) return sk_msg_error(90); total = SK_MSG_MAX; }   // EMSGSIZE, Linux's number as network mode uses
    return (long)total;
}
static long sk_recvmsg(int s, sk_msghdr *m, int f) {
    int datagram = sk_datagram(s); long total = sk_msg_size(m, datagram); if (total < 0) return -1;
    uint8_t *buffer = malloc((size_t)total + 1); if (!buffer) return sk_msg_error(12);
    unsigned namelen = m->name ? m->namelen : 0;
    long got = h_sk_RecvFrom(s, buffer, (unsigned long)total + (unsigned long)datagram, f, m->name, m->name ? &namelen : NULL);
    if (got >= 0) {
        int cut = got > total; if (cut) got = total;
        long left = got;
        for (int i = 0; i < m->iovlen && left > 0; i++) {
            uint64_t n = m->iov[i].len < (uint64_t)left ? m->iov[i].len : (uint64_t)left;
            if (n) memcpy(m->iov[i].base, buffer + (got - left), n);
            left -= (long)n;
        }
        if (m->name) m->namelen = namelen;
        m->controllen = 0; m->flags = cut ? SK_MSG_TRUNC : 0;
    }
    free(buffer); return got;
}
static long sk_sendmsg(int s, const sk_msghdr *m, int f) {
    long total = sk_msg_size(m, sk_datagram(s)); if (total < 0) return -1;
    if (m->control && m->controllen) return sk_msg_error(95);   // EOPNOTSUPP
    uint8_t *buffer = malloc(total ? (size_t)total : 1); if (!buffer) return sk_msg_error(12);
    long at = 0;
    for (int i = 0; i < m->iovlen && at < total; i++) {
        long n = m->iov[i].len < (uint64_t)(total - at) ? (long)m->iov[i].len : total - at;
        if (n) memcpy(buffer + at, m->iov[i].base, (size_t)n);
        at += n;
    }
    long sent = dm_net_owns(s) ? dm_net_send(s, buffer, (unsigned long)total, f, m->name, m->name ? m->namelen : 0) : sk_fail();
    free(buffer); return sent;
}
HLE_FORCE("nnsocketRecvMsg", "network mode: scatter receive through one host buffer, no ancillary data; offline (cut)", long, h_nsk_RecvMsg, int s, sk_msghdr *m, int f) { return dm_net_enabled() ? sk_recvmsg(s, m, f) : -1; }
HLE_FORCE("nnsocketSendMsg", "network mode: gather send through one host buffer, ancillary data refused; offline (cut)", long, h_nsk_SendMsg, int s, const sk_msghdr *m, int f) { return dm_net_enabled() ? sk_sendmsg(s, m, f) : -1; }
HLE_FORCE("nnsocketGetLastErrno", "the game's errno in network mode, as GetLastErrno reads it; the host's copy offline", int, h_nsk_GetErrno, void) { return dm_sk_errno(); }
HLE_FORCE("nnsocketSetLastErrno", "the host's copy, and the game's errno in network mode", void, h_nsk_SetErrno, int e) { dm_sk_set_errno(e); }

// ---------- ssl: offline, Initialize and a context's Create / Destroy succeed, everything else that contacts the service fails ----------
// A context is a session of the local ssl service, so on Horizon Create works with no network and only a connection needs one; DRAGON QUEST BUILDERS 2 ends its startup when Create fails (main+0x861260).
// Not cut: Context / Connection construction and destruction, Context::GetContextId (only read and write game objects).
#define SSF(m, cname, ...) HLE_FORCE(m, "ssl service (cut): fails", Result, cname, __VA_ARGS__)
HLE_FORCE("_ZN2nn3ssl10InitializeEv", "same as nnsslInitialize: succeeds, creates no session (cut)", Result, h_ssl_InitCpp, void) { return RES_OK; }
HLE_FORCE("_ZN2nn3ssl8FinalizeEv", "pairs with Initialize (cut)", Result, h_ssl_FinCpp, void) { return RES_OK; }
HLE_FORCE("_ZN2nn3ssl7Context6CreateENS1_10SslVersionE", "a session of the local ssl service: succeeds offline, connects to nothing (cut)", Result, h_ssl_CtxCreate, void *self, int v) { (void)self; (void)v; return RES_OK; }
HLE_FORCE("_ZN2nn3ssl7Context7DestroyEv", "pairs with Create (cut)", Result, h_ssl_CtxDestroy, void *self) { (void)self; return RES_OK; }
SSF("_ZN2nn3ssl7Context19RegisterInternalPkiEPmNS1_11InternalPkiE", h_ssl_CtxRegPki, void *self, uint64_t *id, int p) { (void)self; (void)id; (void)p; return RES_FAIL; }
SSF("_ZN2nn3ssl7Context9RemovePkiEm", h_ssl_CtxRemovePki, void *self, uint64_t id) { (void)self; (void)id; return RES_FAIL; }
SSF("_ZN2nn3ssl14BuiltInManager28GetBuiltInCertificateBufSizeEPjPNS0_15CaCertificateIdEj", h_ssl_BiBufSize, uint32_t *o, void *ids, unsigned n) { (void)ids; (void)n; if (o) *o = 0; return RES_FAIL; }
SSF("_ZN2nn3ssl14BuiltInManager22GetBuiltInCertificatesEPPNS1_22BuiltInCertificateInfoEPhjPNS0_15CaCertificateIdEj", h_ssl_BiCerts, void **o, uint8_t *b, unsigned bs, void *ids, unsigned n) { (void)o; (void)b; (void)bs; (void)ids; (void)n; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection6CreateEPNS0_7ContextE", h_ssl_CnCreate, void *self, void *ctx) { (void)self; (void)ctx; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection7DestroyEv", h_ssl_CnDestroy, void *self) { (void)self; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection11DoHandshakeEv", h_ssl_CnHandshake, void *self) { (void)self; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection11SetHostNameEPKcj", h_ssl_CnHost, void *self, const char *h, unsigned n) { (void)self; (void)h; (void)n; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection9SetIoModeENS1_6IoModeE", h_ssl_CnIoMode, void *self, int m) { (void)self; (void)m; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection19SetSessionCacheModeENS1_16SessionCacheModeE", h_ssl_CnCache, void *self, int m) { (void)self; (void)m; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection19SetSocketDescriptorEi", h_ssl_CnSock, void *self, int s) { (void)self; (void)s; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection12GetLastErrorEPNS_6ResultE", h_ssl_CnLastErr, void *self, uint32_t *r) { (void)self; if (r) *r = RES_FAIL; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection18GetVerifyCertErrorEPNS_6ResultE", h_ssl_CnVerifyErr, void *self, uint32_t *r) { (void)self; if (r) *r = RES_FAIL; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection4PeekEPcPij", h_ssl_CnPeek, void *self, char *b, int *o, unsigned n) { (void)self; (void)b; (void)n; if (o) *o = 0; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection4PollEPNS1_9PollEventES3_j", h_ssl_CnPoll, void *self, void *o, void *i, unsigned t) { (void)self; (void)o; (void)i; (void)t; return RES_FAIL; }
HLE_FORCE("_ZN2nn3ssl10Connection4ReadEPcj", "ssl service (cut): read returns -1", int, h_ssl_CnRead, void *self, char *b, unsigned n) { (void)self; (void)b; (void)n; return -1; }
HLE_FORCE("_ZN2nn3ssl10Connection5WriteEPKcj", "ssl service (cut): write returns -1", int, h_ssl_CnWrite, void *self, const char *b, unsigned n) { (void)self; (void)b; (void)n; return -1; }
// C interface: all return nnResult
#define SSC(m, cname) HLE_FORCE(m, "ssl service (cut): fails", Result, cname, void) { return RES_FAIL; }
SSC("nnsslConnectionCreate", h_nssl_Create) SSC("nnsslConnectionDestroy", h_nssl_Destroy)
SSC("nnsslConnectionDoHandshakeWithCertBuffer", h_nssl_Handshake) SSC("nnsslConnectionGetConnectionId", h_nssl_GetId)
SSC("nnsslConnectionGetNextAlpnProto", h_nssl_GetAlpn) SSC("nnsslConnectionGetVerifyCertError", h_nssl_VerifyErr)
SSC("nnsslConnectionPeek", h_nssl_Peek) SSC("nnsslConnectionPending", h_nssl_Pending) SSC("nnsslConnectionRead", h_nssl_Read)
SSC("nnsslConnectionSetHostName", h_nssl_SetHost) SSC("nnsslConnectionSetIoMode", h_nssl_SetIo)
SSC("nnsslConnectionSetNextAlpnProto", h_nssl_SetAlpn) SSC("nnsslConnectionSetOption", h_nssl_SetOpt)
SSC("nnsslConnectionSetSessionCacheMode", h_nssl_SetCache) SSC("nnsslConnectionSetSocketDescriptor", h_nssl_SetSock)
SSC("nnsslConnectionSetVerifyOption", h_nssl_SetVerify) SSC("nnsslConnectionWrite", h_nssl_Write)
SSC("nnsslContextDestroy", h_nssl_CtxDestroy) SSC("nnsslContextGetContextId", h_nssl_CtxGetId)
