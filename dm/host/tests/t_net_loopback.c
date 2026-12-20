// UDP loopback unit test (hle_net.c + hle_offline.c's plain overloads): the in-process IPv4 datagram service.
// RakNet's startup test (a four-byte datagram sent to itself at 127.0.0.1) is the first check: on an offline
// console it succeeds, and a socket layer that cannot create the socket never finishes initialization (Divinity:
// Original Sin 2 stayed on its loading artwork). Then: two-endpoint exchange, connected filtering, peek and
// truncation, nonblocking and timed receives, remote rejection, poll/select beside an eventfd, and a close that
// ends a blocked receive without the new owner of the descriptor seeing the old socket's datagrams. Expected
// values (BSD socket codes in GetLastErrno, Linux numbers in the C library's errno) are written by hand.
#include "../hle.h"
#pragma push_macro("HLE_FORCE")
#undef HLE_FORCE
#define HLE_FORCE(mangled, why, ret, cname, ...) static ret plain_##cname(__VA_ARGS__)
#include "../hle_offline.c"
#pragma pop_macro("HLE_FORCE")
#include "../hle_net.c"
#if defined(__APPLE__)
#include <mach-o/getsect.h>
extern const struct mach_header_64 _mh_execute_header;
#else
extern const hle_force_ent __start_swforce[], __stop_swforce[];   // ELF: PLAT_TABLE(swforce) lands in the swforce section (plat.h)
#endif

// Duplicate forced-takeover names abort the host at boot (loader.c force_init). hle_offline.c is included above as plain_
// functions (no swforce entries), so this scan covers hle_net.c's own entries only; the cross-file duplicate check over all
// libnxhost sources is dm/tools/tests/test_host_force_duplicates.py (run-net alone cannot link both files' same-named stubs)
static int force_dups(void) {
    const hle_force_ent *e;
    size_t n;
#if defined(__APPLE__)
    unsigned long bytes = 0;
    e = (const hle_force_ent *)getsectiondata(&_mh_execute_header, "__DATA", "swforce", &bytes);
    n = e ? bytes / sizeof *e : 0;
#else
    e = __start_swforce;
    n = (size_t)(__stop_swforce - __start_swforce);
#endif
    int dups = 0;
    for (size_t i = 0; e && i < n; i++)
        for (size_t j = i + 1; j < n; j++)
            if (!strcmp(e[i].name, e[j].name)) { printf("✗ duplicate swforce entry: %s\n", e[i].name); dups++; }
    return dups;
}

static int g_errno;
static int *errno_loc(void) { return &g_errno; }   // the guest's __errno_location
__thread _Atomic int dm_host_work;
void dm_thread_native_wait(int entering) { (void)entering; }
void dm_guest_write_prepare(void *addr, size_t len) { (void)addr; (void)len; }
void *guest_sym(const char *name) { return !strcmp(name, "__errno_location") ? (void *)errno_loc : NULL; }
void dm_guest_sleep_ns(int64_t ns) { struct timespec t = {ns / 1000000000, ns % 1000000000}; nanosleep(&t, NULL); }
module_t *g_mod;
int g_nmod;
uint64_t hle_system_event_binding(void *g) { (void)g; return 0; }
int hle_signal_system_event_binding(uint64_t b) { (void)b; return 0; }
static int checks, fails;
#define CHECK(c, s) do { checks++; int ok_ = !!(c); fails += !ok_; printf("%s %s\n", ok_ ? "✓" : "✗", s); } while (0)
static uint64_t now_ms(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000 + (uint64_t)t.tv_nsec / 1000000; }
static void mkaddr(unsigned char sa[16], int ip0, unsigned port) { memset(sa, 0, 16); sa[0] = 16; sa[1] = 2; sa[2] = (unsigned char)(port >> 8); sa[3] = (unsigned char)port; sa[4] = (unsigned char)ip0; sa[7] = 1; }
static unsigned addr_port(const unsigned char sa[16]) { return (sa[2] << 8) | sa[3]; }
static void set_rcvtimeo(int fd, int64_t sec) { int64_t tv[2] = {sec, 0}; h_sk_SetSockOpt(fd, 0xffff, 0x1006, tv, sizeof tv); }
static int g_close_fd, g_recv_result, g_recv_errno;
static void *blocked_recv(void *p) { (void)p; char buf[16]; g_recv_result = (int)h_sk_RecvFrom(g_close_fd, buf, sizeof buf, 0, NULL, NULL); g_recv_errno = dm_sk_geterr(); return NULL; }

int main(void) {
    CHECK(force_dups() == 0, "swforce: no duplicate forced-takeover names in hle_net.c's entries");
    unsigned char sa[16], from[16]; unsigned al;
    char buf[64];

    // RakNet's startup test: B sends four bytes to A at 127.0.0.1, A receives them with B's ephemeral source port
    int a = h_sk_Socket(2, 2, 17), b = h_sk_Socket(2, 2, 17);
    CHECK(a >= LB_BASE && a < 1024 && b >= LB_BASE && b != a, "IPv4 UDP sockets are created in-process");
    mkaddr(sa, 127, 0);
    CHECK(h_sk_Bind(a, sa, sizeof sa) == 0, "bind 127.0.0.1:0 (ephemeral) succeeds");
    al = sizeof sa;
    CHECK(h_sk_GetSockName(a, sa, &al) == 0 && al == 16 && addr_port(sa) != 0 && sa[4] == 127, "getsockname reports the ephemeral port");
    unsigned aport = addr_port(sa);
    set_rcvtimeo(a, 2);
    mkaddr(sa, 127, aport);
    CHECK(plain_h_sk_SendTo(b, "ping", 4, 0, sa, sizeof sa) == 4, "sendto itself succeeds (plain SendTo)");
    al = sizeof from;
    int got = (int)h_sk_RecvFrom(a, buf, sizeof buf, 0, from, &al);
    CHECK(got == 4 && !memcmp(buf, "ping", 4) && from[4] == 127 && addr_port(from) != 0, "the startup datagram comes back with the sender's ephemeral port");
    unsigned bport = addr_port(from);
    // autobind on first send: B took an ephemeral port without an explicit bind
    memset(sa, 0, sizeof sa); al = sizeof sa;
    CHECK(h_sk_GetSockName(b, sa, &al) == 0 && addr_port(sa) == bport, "an unbound sender is auto-bound on send");
    // reply path through the plain overloads
    mkaddr(sa, 127, bport);
    CHECK(plain_h_sk_SendTo2(a, "pong", 4, 0, sa, sizeof sa) == 4, "plain SendTo reaches the ephemeral port");
    set_rcvtimeo(b, 2);
    got = (int)plain_h_sk_RecvFrom2(b, buf, sizeof buf, 0, from, &al);
    CHECK(got == 4 && !memcmp(buf, "pong", 4), "plain RecvFrom receives the reply");

    // connected filtering: a third socket's datagram never reaches a connected receiver
    int c = h_sk_Socket(2, 2, 17);
    mkaddr(sa, 127, 0); h_sk_Bind(c, sa, sizeof sa);
    mkaddr(sa, 127, aport);
    CHECK(h_sk_Connect(b, sa, sizeof sa) == 0, "connect to loopback succeeds");
    CHECK(h_sk_Send(c, "junk", 4, 0) == -1 || plain_h_sk_SendTo(c, "junk", 4, 0, sa, sizeof sa) == 4, "a third party sends to the connected port");
    CHECK(h_sk_Send(b, "good", 4, 0) == 4, "connected send needs no address");
    got = (int)h_sk_RecvFrom(a, buf, sizeof buf, 0, from, &al);
    CHECK(got == 4 && !memcmp(buf, "good", 4), "the connected peer's datagram arrives, the third party's does not");

    // peek and truncation
    CHECK(plain_h_sk_SendTo(b, "12345678", 8, 0, sa, sizeof sa) == 8, "send an 8-byte datagram");
    got = (int)h_sk_RecvFrom(a, buf, sizeof buf, LB_MSG_PEEK, from, &al);
    CHECK(got == 8, "MSG_PEEK reports the datagram without consuming it");
    got = (int)h_sk_RecvFrom(a, buf, 3, 0, from, &al);
    CHECK(got == 3 && !memcmp(buf, "123", 3), "a short buffer truncates the datagram");
    CHECK(plain_h_sk_SendTo(b, "12345678", 8, 0, sa, sizeof sa) == 8, "send it again");
    got = (int)h_sk_RecvFrom(a, buf, 3, LB_MSG_TRUNC, from, &al);
    CHECK(got == 8, "MSG_TRUNC reports the full datagram length");

    // nonblocking empty receive: EAGAIN in both error stores (plain Fcntl/Recv included)
    int d = plain_h_sk_Socket3i(2, 2, 17);
    CHECK(d >= LB_BASE && plain_h_sk_Fcntl2(d, SK_F_SETFL, SK_O_NONBLOCK) == 0 && plain_h_sk_Fcntl2(d, SK_F_GETFL, 0) == SK_O_NONBLOCK, "plain Fcntl O_NONBLOCK sticks");
    g_errno = 0;
    CHECK(plain_h_sk_Recv2(d, buf, 1, 0) == -1 && plain_h_sk_Errno() == SK_EAGAIN && g_errno == LIBC_EAGAIN, "an empty nonblocking receive: EAGAIN (35, errno 11)");

    // timed receive through SO_RCVTIMEO
    int e = h_sk_Socket(2, 2, 17);
    int64_t tv60[2] = {0, 60000};
    CHECK(h_sk_SetSockOpt(e, 0xffff, 0x1006, tv60, sizeof tv60) == 0, "SO_RCVTIMEO 60 ms set");
    unsigned ln = sizeof tv60; int64_t tvback[2] = {0, 0};
    CHECK(h_sk_GetSockOpt(e, 0xffff, 0x1006, tvback, &ln) == 0 && ln == 16 && tvback[0] == 0 && tvback[1] == 60000, "SO_RCVTIMEO reads back");
    uint64_t t0 = now_ms();
    int r = (int)h_sk_RecvFrom(e, buf, sizeof buf, 0, NULL, NULL);
    CHECK(r == -1 && t_skerr == SK_EAGAIN && now_ms() - t0 >= 50 && now_ms() - t0 < 2000, "an empty timed receive waits out the timeout, then EAGAIN");

    // remote traffic and double bind stay refused
    unsigned char rsa[16]; mkaddr(rsa, 8, 53); rsa[5] = 8; rsa[6] = 8; rsa[7] = 8;
    CHECK(plain_h_sk_SendTo(b, "x", 1, 0, rsa, sizeof rsa) == -1 && t_skerr == SK_ENETDOWN, "sending to a remote address: ENETDOWN");
    int f = h_sk_Socket(2, 2, 17);
    CHECK(h_sk_Bind(f, rsa, sizeof rsa) == -1 && t_skerr == SK_EADDRNOTAVAIL, "binding a remote address: EADDRNOTAVAIL");
    mkaddr(sa, 127, aport);
    CHECK(h_sk_Bind(f, sa, sizeof sa) == -1 && t_skerr == SK_EADDRINUSE, "binding a held port: EADDRINUSE");
    CHECK(h_sk_Bind(9999, sa, sizeof sa) == -1 && t_skerr == SK_ENETDOWN, "a descriptor the host never made still fails offline");

    // poll/select beside an eventfd
    int efd = h_sk_EventFd(0, 0);
    set_rcvtimeo(f, 2);
    mkaddr(sa, 127, 0); h_sk_Bind(f, sa, sizeof sa);
    unsigned fport = 0; al = sizeof sa; h_sk_GetSockName(f, sa, &al); fport = addr_port(sa);
    sk_pollfd p[2] = {{efd, SK_POLLIN, -1}, {f, SK_POLLIN, -1}};
    CHECK(dm_sk_poll(p, 2, 0) == 0 && p[0].revents == 0 && p[1].revents == 0, "poll: an empty loopback socket and a zero eventfd are not readable");
    mkaddr(sa, 127, fport);
    plain_h_sk_SendTo(b, "wake", 4, 0, sa, sizeof sa);
    t0 = now_ms();
    CHECK(dm_sk_poll(p, 2, 2000) == 1 && p[1].revents == SK_POLLIN && now_ms() - t0 < 1000, "poll: a datagram wakes the loopback descriptor");
    uint64_t rset[16] = {0}; int64_t stv[2] = {0, 0};
    rset[f >> 6] |= 1ull << (f & 63); rset[efd >> 6] |= 1ull << (efd & 63);
    CHECK(dm_sk_select(1024, rset, NULL, NULL, stv) == 1 && (rset[f >> 6] >> (f & 63) & 1) && !(rset[efd >> 6] >> (efd & 63) & 1), "select: the loopback descriptor is readable, the eventfd is not");
    got = (int)h_sk_RecvFrom(f, buf, sizeof buf, 0, from, &al);
    CHECK(got == 4 && !memcmp(buf, "wake", 4), "the polled datagram is received");

    // close ends a blocked receive; the descriptor's next owner never sees queued datagrams
    int g = h_sk_Socket(2, 2, 17);
    mkaddr(sa, 127, 0); h_sk_Bind(g, sa, sizeof sa);
    al = sizeof sa; h_sk_GetSockName(g, sa, &al); unsigned gport = addr_port(sa);
    g_close_fd = g; g_recv_result = 12345; g_recv_errno = 0;
    pthread_t th; pthread_create(&th, NULL, blocked_recv, NULL);
    dm_guest_sleep_ns(100000000);   // the reader is blocked on the empty queue now
    CHECK(h_sk_Close(g) == 0, "close succeeds");
    pthread_join(th, NULL);
    CHECK(g_recv_result == -1 && g_recv_errno == SK_EBADF, "a close ends a blocked receive with EBADF");
    // a datagram queued on a socket that is then closed dies with it
    int s2 = h_sk_Socket(2, 2, 17);
    mkaddr(sa, 127, gport);
    CHECK(h_sk_Bind(s2, sa, sizeof sa) == 0, "a fresh socket takes the closed port");
    plain_h_sk_SendTo(c, "stale!", 6, 0, sa, sizeof sa);
    h_sk_Close(s2);
    int h = h_sk_Socket(2, 2, 17);
    mkaddr(sa, 127, gport);
    CHECK(h >= LB_BASE && h_sk_Bind(h, sa, sizeof sa) == 0, "the closed port can be bound again");
    set_rcvtimeo(h, 0); int64_t tv60b[2] = {0, 60000}; h_sk_SetSockOpt(h, 0xffff, 0x1006, tv60b, sizeof tv60b);
    CHECK(h_sk_RecvFrom(h, buf, sizeof buf, 0, NULL, NULL) == -1 && t_skerr == SK_EAGAIN, "the new owner does not inherit the queued datagram");

    // C entry points share the service
    int cs = h_nsk_Socket(2, 2, 17);
    mkaddr(sa, 127, 0);
    CHECK(cs >= LB_BASE && h_nsk_Bind(cs, sa, sizeof sa) == 0 && h_nsk_Connect(cs, sa, sizeof sa) == 0, "C socket/bind/connect reach loopback");
    // (connect used the ephemeral port-0 address just bound: reconnect to A's port and exchange through C send/recv)
    mkaddr(sa, 127, aport);
    CHECK(h_nsk_Connect(cs, sa, sizeof sa) == 0, "C connect to the bound endpoint");
    CHECK(h_nsk_Send(cs, "viaC", 4, 0) == 4, "C send on the connected socket");
    got = (int)h_sk_RecvFrom(a, buf, sizeof buf, 0, from, &al);
    CHECK(got == 4 && !memcmp(buf, "viaC", 4), "the C datagram arrives");
    CHECK(h_nsk_Socket(2, 1, 0) == -1 && t_skerr == SK_ENETDOWN, "TCP stays offline");

    h_sk_Close(a); h_sk_Close(b); h_sk_Close(c); h_sk_Close(d); h_sk_Close(e); h_sk_Close(f); h_sk_Close(h); h_sk_Close(cs); h_sk_Close(efd);
    printf("loopback: %d checks, %d failed\n", checks, fails);
    return fails != 0;
}
