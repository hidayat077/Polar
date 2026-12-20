// LAN discovery (lan_discovery.c) on loopback: a fake peer's UDP beacon is only believed after its HTTP
// identity answers, and only when its title matches ours or its LocalCommunicationIds intersect ours.
// Fake peers send from distinct loopback addresses (127.0.0.2+) so they are not mistaken for this process.
#include "../lan_discovery.c"
#include <arpa/inet.h>
#include <poll.h>
#include <string.h>
#include <unistd.h>

__thread _Atomic int dm_host_work;
static const dm_lan_hooks_t *g_hooks_seen;
void dm_net_set_lan_hooks(const dm_lan_hooks_t *hooks) { g_hooks_seen = hooks; }

static int checks, fails;
#define CHECK(c, what) do { checks++; if (!(c)) { fails++; fprintf(stderr, "FAIL %s:%d %s\n", __FILE__, __LINE__, what); } } while (0)

typedef struct {
    int udp_sock, http_sock;
    uint16_t http_port;
    pthread_t thread;
    _Atomic int stop;
    uint32_t ip_n;
    char id[17], title[17], lcid_csv[160];
    int http_ok;
} fake_peer;

static void *fake_http_thread(void *arg) {
    fake_peer *fp = arg;
    while (!atomic_load(&fp->stop)) {
        struct pollfd pfd = {.fd = fp->http_sock, .events = POLLIN};
        if (poll(&pfd, 1, 100) <= 0) continue;
        int cfd = accept(fp->http_sock, NULL, NULL);
        if (cfd < 0) continue;
        if (fp->http_ok) {
            char req[256], body[512], resp[1024];
            recv(cfd, req, sizeof req - 1, 0);
            int blen = snprintf(body, sizeof body, "{\"proto\":\"%s\",\"version\":%d,\"id\":\"%s\",\"title\":\"%s\",\"lcid\":\"%s\",\"path\":\"%s\"}",
                                DM_LAN_PROTO, DM_LAN_VERSION, fp->id, fp->title, fp->lcid_csv, DM_LAN_HTTP_PATH);
            int hlen = snprintf(resp, sizeof resp, "HTTP/1.1 200 OK\r\nContent-Length: %d\r\nConnection: close\r\n\r\n", blen);
            memcpy(resp + hlen, body, (size_t)blen);
            size_t at = 0, total = (size_t)(hlen + blen);
            while (at < total) {
                ssize_t w = send(cfd, resp + at, total - at, MSG_NOSIGNAL);
                if (w <= 0) break;
                at += (size_t)w;
            }
        }
        close(cfd);   // http_ok=0: accept and drop, validation must fail
    }
    return NULL;
}
static int fake_start(fake_peer *fp, int last_octet, const char *title, const char *lcid_csv, int http_ok) {
    memset(fp, 0, sizeof *fp);
    atomic_init(&fp->stop, 0);
    fp->http_ok = http_ok;
    fp->ip_n = htonl(0x7f000000u | (unsigned)last_octet);
    snprintf(fp->id, sizeof fp->id, "face%012x", (unsigned)last_octet);   // 16 hex digits, as the wire format requires
    snprintf(fp->title, sizeof fp->title, "%s", title);
    snprintf(fp->lcid_csv, sizeof fp->lcid_csv, "%s", lcid_csv);
    fp->udp_sock = socket(AF_INET, SOCK_DGRAM, 0);
    struct sockaddr_in src = {.sin_family = AF_INET, .sin_addr.s_addr = fp->ip_n};
    if (fp->udp_sock < 0 || bind(fp->udp_sock, (struct sockaddr *)&src, sizeof src) < 0) return -1;
    fp->http_sock = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in any = {.sin_family = AF_INET, .sin_port = 0, .sin_addr.s_addr = INADDR_ANY};
    if (fp->http_sock < 0 || bind(fp->http_sock, (struct sockaddr *)&any, sizeof any) < 0 || listen(fp->http_sock, 4) < 0) return -1;
    socklen_t n = sizeof any;
    if (getsockname(fp->http_sock, (struct sockaddr *)&any, &n)) return -1;
    fp->http_port = ntohs(any.sin_port);
    return pthread_create(&fp->thread, NULL, fake_http_thread, fp) ? -1 : 0;
}
static void fake_stop(fake_peer *fp) {
    atomic_store(&fp->stop, 1);
    pthread_join(fp->thread, NULL);
    close(fp->udp_sock);
    close(fp->http_sock);
}
static void fake_beacon(fake_peer *fp) {
    char buf[512];
    int len = snprintf(buf, sizeof buf, "NXLAN1 %s %d %s %s %u %s\n", DM_LAN_PROTO, DM_LAN_VERSION, fp->id, fp->title,
                       (unsigned)fp->http_port, fp->lcid_csv);
    struct sockaddr_in dest = {.sin_family = AF_INET, .sin_port = htons(DM_LAN_BEACON_PORT), .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    for (int i = 0; i < 3; i++) (void)sendto(fp->udp_sock, buf, (size_t)len, MSG_NOSIGNAL, (struct sockaddr *)&dest, sizeof dest);
}
static int peer_present(uint32_t ip_n) {
    uint32_t addrs[DM_LAN_PEER_CAP];
    size_t n = dm_lan_peer_addresses(addrs, DM_LAN_PEER_CAP);
    for (size_t i = 0; i < n; i++) if (addrs[i] == ip_n) return 1;
    return 0;
}
static int wait_peer(uint32_t ip_n, int present, int timeout_ms) {
    for (int waited = 0; waited < timeout_ms; waited += 50) {
        if (peer_present(ip_n) == present) return 1;
        usleep(50000);
    }
    return peer_present(ip_n) == present;
}
static void settle_ms(int ms) { usleep((useconds_t)ms * 1000); }

int main(void) {
    alarm(30);
    char my_lcids[160];
    dm_lan_local_lcid_csv(my_lcids, sizeof my_lcids);
    const char *my_title = dm_lan_local_title();
    CHECK(my_title[0], "local title identity exists");
    CHECK(my_lcids[0], "local LCID identity exists");

    dm_lan_discovery_start();
    CHECK(g_hooks_seen != NULL, "constructor registered the discovery hooks");
    uint32_t none[4];
    CHECK(dm_lan_peer_addresses(none, 4) == 0, "no peers before any beacon");

    // Same title, answering HTTP: discovered.
    fake_peer a;
    CHECK(!fake_start(&a, 2, my_title, my_lcids, 1), "fake peer A starts");
    fake_beacon(&a);
    CHECK(wait_peer(a.ip_n, 1, 5000), "same-title beacon with answering HTTP is discovered");
    CHECK(dm_lan_peer_interface(a.ip_n) != 0, "discovered peer has an arrival interface");

    // Different title and disjoint LCIDs: never admitted, whatever its HTTP says.
    fake_peer b;
    CHECK(!fake_start(&b, 3, "0200000000000000", "0000000000000001", 1), "fake peer B starts");
    fake_beacon(&b);
    settle_ms(1500);
    CHECK(!peer_present(b.ip_n), "foreign title with disjoint LCIDs is not discovered");

    // Same title but its HTTP identity does not answer: not believed yet.
    fake_peer c;
    CHECK(!fake_start(&c, 4, my_title, my_lcids, 0), "fake peer C starts");
    fake_beacon(&c);
    settle_ms(1500);
    CHECK(!peer_present(c.ip_n), "same-title beacon whose HTTP drops the check is not discovered");

    // Different title sharing our LCID (the cross-version case): discovered.
    fake_peer d;
    CHECK(!fake_start(&d, 5, "0200000000000000", my_lcids, 1), "fake peer D starts");
    fake_beacon(&d);
    CHECK(wait_peer(d.ip_n, 1, 5000), "shared LCID discovers across titles");

    CHECK(dm_lan_peer_interface(htonl(0x7f000063u)) == 0, "an unknown address has no discovery interface");

    fake_stop(&a);
    fake_stop(&b);
    fake_stop(&c);
    fake_stop(&d);
    dm_lan_discovery_stop();
    CHECK(dm_lan_peer_addresses(none, 4) == 0, "stop clears the roster");

    printf("lan discovery: %d checks, %d failed\n", checks, fails);
    return fails != 0;
}
