// LAN peer discovery for DM_NETWORK=lan (dm_lan_peers.h): Polar-to-Polar peer finding on one Wi-Fi
// network by UDP broadcast beacons plus an HTTP identity check. Android/Linux only (the transport's
// other hosts keep the manual DM_LAN_PEERS roster alone, net_socket.h's stubs).
#include "hle.h"
#include "dm_lan_peers.h"
#include <arpa/inet.h>
#include <ctype.h>
#include <errno.h>
#include <fcntl.h>
#include <ifaddrs.h>
#include <net/if.h>
#include <netinet/in.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/random.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

#if defined(__linux__) || defined(__ANDROID__)
enum { LAN_BEACON_PERIOD_MS = 2000, LAN_PEER_TTL_MS = 15000, LAN_REGISTRY = 32, LAN_HTTP_PORTS_MAX = 8 };
typedef struct {
    int used;
    uint32_t ip;              // network order
    unsigned ifindex;         // arrival interface from IP_PKTINFO, 0 when unknown (the transport re-derives it)
    char id[17];              // instance id (16 hex)
    char title[17];           // peer title id (16 hex)
    uint64_t last_ms;         // last beacon from this instance
} lan_peer;
static lan_peer g_peers[LAN_REGISTRY];
static pthread_mutex_t g_lan_mu = PTHREAD_MUTEX_INITIALIZER;
static _Atomic int g_lan_stop;
static _Atomic int g_lan_started;
static pthread_t g_th_tx, g_th_rx, g_th_http;
static int g_beacon_sock = -1, g_http_sock = -1;
static char g_instance[17];
static uint16_t g_http_port;
static uint64_t g_lcids[16];
static int g_lcid_count;
static char g_lcid_csv[160];
static pthread_once_t g_identity_once = PTHREAD_ONCE_INIT;

static uint64_t lan_now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000 + (uint64_t)ts.tv_nsec / 1000000;
}
static void lan_random_bytes(uint8_t *out, size_t n) {
    size_t at = 0;
    while (at < n) {
        ssize_t got = getrandom(out + at, n - at, 0);
        if (got > 0) { at += (size_t)got; continue; }
        if (got == 0 || errno != EINTR) {
            uint64_t x = (uint64_t)time(NULL) * 1315423911u ^ ((uint64_t)getpid() << 32) ^ (uint64_t)at;
            for (size_t i = at; i < n; i++) { x ^= x << 13; x ^= x >> 7; x ^= x << 17; out[i] = (uint8_t)x; }
            return;
        }
    }
}
static void lan_add_lcid(uint64_t v) {
    if (!v || v == UINT64_MAX) return;
    for (int i = 0; i < g_lcid_count; i++) if (g_lcids[i] == v) return;
    if (g_lcid_count < 16) g_lcids[g_lcid_count++] = v;
}
static void lan_identity_init(void) {
    uint64_t raw[16] = {0};
    // LocalCommunicationId[0] at control.nacp +0x30B0 resolves AutoLocalCommunicationId on Horizon; a zero or
    // unreadable first entry stands for this program (the same fallback hle_ldn.c uses), later entries keep theirs.
    if (dm_control_read(0x30b0, raw, sizeof raw, NULL, 0) == 0) {
        lan_add_lcid(raw[0] ? raw[0] : (uint64_t)DM_GAME_PROGRAM_ID);
        for (int i = 1; i < 16; i++) lan_add_lcid(raw[i]);
    } else {
        lan_add_lcid((uint64_t)DM_GAME_PROGRAM_ID);
    }
    size_t at = 0;
    for (int i = 0; i < g_lcid_count; i++) {
        int w = snprintf(g_lcid_csv + at, sizeof g_lcid_csv - at, "%s%016llx", i ? "," : "", (unsigned long long)g_lcids[i]);
        if (w > 0) at += (size_t)w;
    }
    uint8_t rnd[8];
    lan_random_bytes(rnd, sizeof rnd);
    static const char hexd[] = "0123456789abcdef";
    for (int i = 0; i < 8; i++) { g_instance[i * 2] = hexd[rnd[i] >> 4]; g_instance[i * 2 + 1] = hexd[rnd[i] & 15]; }
    g_instance[16] = 0;
}
static void lan_ensure_identity(void) { pthread_once(&g_identity_once, lan_identity_init); }
const char *dm_lan_local_title(void) { return DM_GAME_ID; }
int dm_lan_local_lcid_csv(char *out, size_t capacity) {
    lan_ensure_identity();
    if (!out || !capacity) return -1;
    snprintf(out, capacity, "%s", g_lcid_csv);
    return 0;
}

// ---------- interface helpers (Android/Linux names; cellular, tunnel and VPN interfaces never carry discovery) ----------
static int lan_iface_name_ok(const char *name) {
    if (!name) return 0;
    if (!strcmp(name, "lo") || !strcmp(name, "lo0")) return 1;
    static const char *const bad[] = {"tun", "tap", "wg", "utun", "ipsec", "rmnet", "ccmni", "pdp", "dummy", "veth"};
    for (size_t i = 0; i < sizeof bad / sizeof *bad; i++) if (!strncmp(name, bad[i], strlen(bad[i]))) return 0;
    return 1;
}
static int lan_iface_ok(const struct ifaddrs *p) {
    unsigned need = IFF_UP | IFF_RUNNING | IFF_BROADCAST;
    return p->ifa_addr && p->ifa_addr->sa_family == AF_INET && (p->ifa_flags & need) == need &&
           !(p->ifa_flags & (IFF_LOOPBACK | IFF_POINTOPOINT)) && lan_iface_name_ok(p->ifa_name);
}
static int lan_is_local_ip(uint32_t ip_n) {
    struct ifaddrs *list = NULL;
    if (getifaddrs(&list)) return 0;
    int found = 0;
    for (const struct ifaddrs *p = list; p && !found; p = p->ifa_next)
        if (p->ifa_addr && p->ifa_addr->sa_family == AF_INET)
            found = ((const struct sockaddr_in *)p->ifa_addr)->sin_addr.s_addr == ip_n;
    freeifaddrs(list);
    return found;
}
static int lan_sleep_ms(int ms) {   // 0 while running, -1 when stopped
    for (int left = ms; left > 0 && !atomic_load(&g_lan_stop);) {
        int slice = left > 100 ? 100 : left;
        struct timespec ts = {.tv_sec = slice / 1000, .tv_nsec = (slice % 1000) * 1000000L};
        nanosleep(&ts, NULL);
        left -= slice;
    }
    return atomic_load(&g_lan_stop) ? -1 : 0;
}

// ---------- peer registry ----------
static void lan_prune_locked(uint64_t now) {
    for (int i = 0; i < LAN_REGISTRY; i++)
        if (g_peers[i].used && now - g_peers[i].last_ms >= LAN_PEER_TTL_MS) memset(&g_peers[i], 0, sizeof g_peers[i]);
}
static void lan_touch_peer(uint32_t ip_n, unsigned ifindex, const char *id, const char *title, uint64_t now) {
    pthread_mutex_lock(&g_lan_mu);
    lan_prune_locked(now);
    int slot = -1, oldest = 0;
    for (int i = 0; i < LAN_REGISTRY; i++) {
        if (!g_peers[i].used) { if (slot < 0) slot = i; continue; }
        if (g_peers[i].ip == ip_n && !strcmp(g_peers[i].id, id)) slot = i;
        if (g_peers[i].last_ms < g_peers[oldest].last_ms) oldest = i;
    }
    if (slot < 0) slot = oldest;   // registry full: the stalest entry goes
    lan_peer *peer = &g_peers[slot];
    peer->used = 1; peer->ip = ip_n; peer->ifindex = ifindex; peer->last_ms = now;
    snprintf(peer->id, sizeof peer->id, "%s", id);
    snprintf(peer->title, sizeof peer->title, "%s", title);
    pthread_mutex_unlock(&g_lan_mu);
}
static int lan_peer_fresh_is(uint32_t ip_n, const char *id, uint64_t now, uint64_t max_age_ms) {
    pthread_mutex_lock(&g_lan_mu);
    int fresh = 0;
    for (int i = 0; i < LAN_REGISTRY; i++)
        if (g_peers[i].used && g_peers[i].ip == ip_n && !strcmp(g_peers[i].id, id) && now - g_peers[i].last_ms < max_age_ms) fresh = 1;
    pthread_mutex_unlock(&g_lan_mu);
    return fresh;
}
unsigned dm_lan_peer_interface(uint32_t ip_n) {
    pthread_mutex_lock(&g_lan_mu);
    unsigned index = 0;
    for (int i = 0; i < LAN_REGISTRY; i++)
        if (g_peers[i].used && g_peers[i].ip == ip_n) index = g_peers[i].ifindex;
    pthread_mutex_unlock(&g_lan_mu);
    return index;
}
size_t dm_lan_peer_addresses(uint32_t *out, size_t capacity) {
    uint64_t now = lan_now_ms();
    pthread_mutex_lock(&g_lan_mu);
    lan_prune_locked(now);
    size_t n = 0;
    for (int i = 0; i < LAN_REGISTRY && n < capacity; i++)
        if (g_peers[i].used) {
            uint32_t ip = g_peers[i].ip;
            size_t k = 0;
            if (out) { while (k < n && out[k] != ip) k++; if (k < n) continue; out[n] = ip; }
            n++;
        }
    pthread_mutex_unlock(&g_lan_mu);
    return n;
}
int dm_lan_wifi_ipconfig(uint32_t *address, uint32_t *mask) {
    struct ifaddrs *list = NULL;
    if (getifaddrs(&list)) return -1;
    const struct ifaddrs *best = NULL;
    int best_rank = 100;
    for (const struct ifaddrs *p = list; p; p = p->ifa_next) {
        if (!lan_iface_ok(p)) continue;
        int rank = !strncmp(p->ifa_name, "wlan", 4) ? 0 : !strncmp(p->ifa_name, "eth", 3) || !strncmp(p->ifa_name, "ap", 2) ? 1 : 2;
        if (rank < best_rank) { best_rank = rank; best = p; }
    }
    int rc = -1;
    if (best) {
        if (address) *address = ((const struct sockaddr_in *)best->ifa_addr)->sin_addr.s_addr;
        if (mask) *mask = best->ifa_netmask && best->ifa_netmask->sa_family == AF_INET
                              ? ((const struct sockaddr_in *)best->ifa_netmask)->sin_addr.s_addr : 0;
        rc = 0;
    }
    freeifaddrs(list);
    return rc;
}

// ---------- beacon wire format ----------
static int lan_parse_lcid_csv(const char *csv, uint64_t *out, int cap) {
    int n = 0;
    const char *p = csv;
    while (*p && n < cap) {
        char *end;
        unsigned long long v = strtoull(p, &end, 16);
        if (end == p || (end - p) > 16) return -1;
        if (*end && *end != ',') return -1;
        out[n++] = (uint64_t)v;
        p = *end == ',' ? end + 1 : end;
        if (*end == ',' && !*p) return -1;
    }
    return *p ? -1 : n;
}
static int lan_matches(const char *peer_title, const uint64_t *peer_lcids, int peer_n) {
    if (!strcmp(peer_title, DM_GAME_ID)) return 1;
    for (int i = 0; i < peer_n; i++)
        for (int k = 0; k < g_lcid_count; k++)
            if (peer_lcids[i] == g_lcids[k]) return 1;
    return 0;
}
static int lan_parse_beacon(const char *buf, ssize_t len, char *id, char *title, int *http_port, uint64_t *lcids, int *nlcids) {
    if (len <= 0 || len > 1024) return -1;
    char tmp[1025];
    memcpy(tmp, buf, (size_t)len);
    tmp[len] = 0;
    char magic[16], proto[32];
    int version, port;
    char lcid_csv[160];
    id[0] = title[0] = 0;
    if (sscanf(tmp, "%15s %31s %d %16s %16s %d %159s", magic, proto, &version, id, title, &port, lcid_csv) != 7) return -1;
    if (strcmp(magic, "NXLAN1") || strcmp(proto, DM_LAN_PROTO) || version != DM_LAN_VERSION) return -1;
    if (strlen(id) != 16 || strlen(title) != 16 || port <= 0 || port > 65535) return -1;
    for (int i = 0; i < 16; i++)
        if (!isxdigit((unsigned char)id[i]) || !isxdigit((unsigned char)title[i])) return -1;
    int n = lan_parse_lcid_csv(lcid_csv, lcids, 16);
    if (n <= 0) return -1;
    *http_port = port;
    *nlcids = n;
    return 0;
}

// ---------- HTTP identity check ----------
static int lan_json_str(const char *body, const char *key, char *out, size_t cap) {
    char pat[40];
    snprintf(pat, sizeof pat, "\"%s\"", key);
    const char *p = strstr(body, pat);
    if (!p) return -1;
    p = strchr(p + strlen(pat), ':');
    if (!p) return -1;
    p++;
    while (*p == ' ' || *p == '\t') p++;
    if (*p != '"') return -1;
    p++;
    size_t n = 0;
    while (*p && *p != '"' && n + 1 < cap) out[n++] = *p++;
    if (*p != '"') return -1;
    out[n] = 0;
    return 0;
}
static int lan_http_validate(uint32_t ip_n, int port, const char *expect_id, const char *expect_title) {
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return -1;
    int flags = fcntl(fd, F_GETFL, 0);
    fcntl(fd, F_SETFL, flags | O_NONBLOCK);
    struct sockaddr_in to = {.sin_family = AF_INET, .sin_port = htons((uint16_t)port), .sin_addr.s_addr = ip_n};
    int rc = connect(fd, (struct sockaddr *)&to, sizeof to);
    if (rc < 0 && errno == EINPROGRESS) {
        struct pollfd pfd = {.fd = fd, .events = POLLOUT};
        rc = poll(&pfd, 1, 1500);
        int err = 0;
        socklen_t elen = sizeof err;
        if (rc > 0 && (!getsockopt(fd, SOL_SOCKET, SO_ERROR, &err, &elen) && !err)) rc = 0;
        else rc = -1;
    }
    char body[4096];
    size_t total = 0;
    if (!rc) {
        fcntl(fd, F_SETFL, flags);
        struct timeval tv = {.tv_sec = 2};
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
        char req[160];
        int reqlen = snprintf(req, sizeof req, "GET %s HTTP/1.1\r\nHost: polar-lan\r\nConnection: close\r\n\r\n", DM_LAN_HTTP_PATH);
        const char *at = req;
        while (reqlen > 0) {
            ssize_t w = send(fd, at, (size_t)reqlen, MSG_NOSIGNAL);
            if (w <= 0) { rc = -1; break; }
            at += w; reqlen -= (int)w;
        }
        while (!rc && total < sizeof body - 1) {
            ssize_t got = recv(fd, body + total, sizeof body - 1 - total, 0);
            if (got > 0) total += (size_t)got;
            else if (got == 0) break;
            else if (errno != EINTR) { rc = -1; break; }
        }
    }
    close(fd);
    if (rc || total < 16) return -1;
    body[total] = 0;
    if (strncmp(body, "HTTP/", 5) || !strstr(body, " 200 ")) return -1;
    char proto[32], id[17], title[17], ver[16];
    if (lan_json_str(body, "proto", proto, sizeof proto) || strcmp(proto, DM_LAN_PROTO)) return -1;
    if (lan_json_str(body, "version", ver, sizeof ver)) {
        const char *v = strstr(body, "\"version\"");
        if (!v || atoi(strchr(v, ':') + 1) != DM_LAN_VERSION) return -1;
    } else if (atoi(ver) != DM_LAN_VERSION) return -1;
    if (lan_json_str(body, "id", id, sizeof id) || strcmp(id, expect_id)) return -1;
    if (lan_json_str(body, "title", title, sizeof title) || strcmp(title, expect_title)) return -1;
    return 0;
}

// ---------- threads ----------
static void *lan_sender(void *unused) {
    (void)unused;
    char beacon[512];
    int blen = snprintf(beacon, sizeof beacon, "NXLAN1 %s %d %s %s %u %s\n", DM_LAN_PROTO, DM_LAN_VERSION, g_instance, DM_GAME_ID,
                        (unsigned)g_http_port, g_lcid_csv);
    int fd = socket(AF_INET, SOCK_DGRAM, 0);
    if (fd < 0) return NULL;
    int one = 1;
    setsockopt(fd, SOL_SOCKET, SO_BROADCAST, &one, sizeof one);
    while (!atomic_load(&g_lan_stop)) {
        struct ifaddrs *list = NULL;
        if (!getifaddrs(&list)) {
            for (const struct ifaddrs *p = list; p; p = p->ifa_next) {
                if (!lan_iface_ok(p) || !p->ifa_netmask || p->ifa_netmask->sa_family != AF_INET) continue;
                uint32_t ip = ((const struct sockaddr_in *)p->ifa_addr)->sin_addr.s_addr;
                uint32_t mask = ((const struct sockaddr_in *)p->ifa_netmask)->sin_addr.s_addr;
                struct sockaddr_in dest = {.sin_family = AF_INET, .sin_port = htons(DM_LAN_BEACON_PORT), .sin_addr.s_addr = ip | ~mask};
                (void)sendto(fd, beacon, (size_t)blen, MSG_NOSIGNAL, (struct sockaddr *)&dest, sizeof dest);
            }
            freeifaddrs(list);
        }
        if (lan_sleep_ms(LAN_BEACON_PERIOD_MS)) break;
    }
    close(fd);
    return NULL;
}
typedef union { struct cmsghdr align; unsigned char bytes[CMSG_SPACE(sizeof(struct in_pktinfo))]; } lan_pktinfo;
static void *lan_receiver(void *unused) {
    (void)unused;
    int fd = socket(AF_INET, SOCK_DGRAM, 0);
    if (fd < 0) return NULL;
    int one = 1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
    setsockopt(fd, IPPROTO_IP, IP_PKTINFO, &one, sizeof one);
    struct sockaddr_in mine_any = {.sin_family = AF_INET, .sin_port = htons(DM_LAN_BEACON_PORT), .sin_addr.s_addr = INADDR_ANY};
    if (bind(fd, (struct sockaddr *)&mine_any, sizeof mine_any) < 0) { close(fd); return NULL; }
    g_beacon_sock = fd;
    while (!atomic_load(&g_lan_stop)) {
        struct pollfd pfd = {.fd = fd, .events = POLLIN};
        int ready = poll(&pfd, 1, 100);
        if (ready <= 0) {
            pthread_mutex_lock(&g_lan_mu);
            lan_prune_locked(lan_now_ms());
            pthread_mutex_unlock(&g_lan_mu);
            continue;
        }
        char buf[1024];
        struct sockaddr_in from = {0};
        struct iovec io = {buf, sizeof buf};
        lan_pktinfo control;
        struct msghdr msg = {.msg_name = &from, .msg_namelen = sizeof from, .msg_iov = &io, .msg_iovlen = 1,
                             .msg_control = control.bytes, .msg_controllen = sizeof control.bytes};
        ssize_t got = recvmsg(fd, &msg, 0);
        if (got <= 0) continue;
        unsigned ifindex = 0;
        for (struct cmsghdr *c = CMSG_FIRSTHDR(&msg); c; c = CMSG_NXTHDR(&msg, c))
            if (c->cmsg_level == IPPROTO_IP && c->cmsg_type == IP_PKTINFO && c->cmsg_len >= CMSG_LEN(sizeof(struct in_pktinfo))) {
                struct in_pktinfo info;
                memcpy(&info, CMSG_DATA(c), sizeof info);
                ifindex = (unsigned)info.ipi_ifindex;
            }
        uint32_t src = from.sin_addr.s_addr;
        if (from.sin_family != AF_INET || !src || src == INADDR_BROADCAST) continue;
        char id[17], title[17];
        int http_port, nlcid;
        uint64_t lcids[16];
        if (lan_parse_beacon(buf, got, id, title, &http_port, lcids, &nlcid)) continue;
        if (!strcmp(id, g_instance) || lan_is_local_ip(src)) continue;
        if (ifindex) {
            char ifname[IFNAMSIZ];
            if (if_indextoname(ifindex, ifname) && !lan_iface_name_ok(ifname)) continue;
        }
        uint64_t now = lan_now_ms();
        if (!lan_matches(title, lcids, nlcid)) continue;
        if (lan_peer_fresh_is(src, id, now, 10000)) { lan_touch_peer(src, ifindex, id, title, now); continue; }
        if (lan_http_validate(src, http_port, id, title)) continue;
        lan_touch_peer(src, ifindex, id, title, lan_now_ms());
        char ipb[INET_ADDRSTRLEN];
        LOG("lan: peer %s title=%s if=%u", inet_ntop(AF_INET, &src, ipb, sizeof ipb) ? ipb : "?", title, ifindex);
    }
    close(fd);
    g_beacon_sock = -1;
    return NULL;
}
static void *lan_http(void *unused) {
    (void)unused;
    while (!atomic_load(&g_lan_stop)) {
        struct pollfd pfd = {.fd = g_http_sock, .events = POLLIN};
        if (poll(&pfd, 1, 100) <= 0) continue;
        struct sockaddr_in peer;
        socklen_t plen = sizeof peer;
        int cfd = accept(g_http_sock, (struct sockaddr *)&peer, &plen);
        if (cfd < 0) continue;
        struct timeval tv = {.tv_sec = 2};
        setsockopt(cfd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
        setsockopt(cfd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
        char req[2048];
        size_t total = 0;
        while (total < sizeof req - 1) {
            ssize_t got = recv(cfd, req + total, sizeof req - 1 - total, 0);
            if (got <= 0) break;
            total += (size_t)got;
            req[total] = 0;
            if (strstr(req, "\r\n\r\n")) break;
        }
        char resp[1024];
        int rlen;
        if (total && !strncmp(req, "GET " DM_LAN_HTTP_PATH " ", strlen("GET " DM_LAN_HTTP_PATH " "))) {
            char body[512];
            int blen = snprintf(body, sizeof body,
                                "{\"proto\":\"%s\",\"version\":%d,\"id\":\"%s\",\"title\":\"%s\",\"lcid\":\"%s\",\"path\":\"%s\"}",
                                DM_LAN_PROTO, DM_LAN_VERSION, g_instance, DM_GAME_ID, g_lcid_csv, DM_LAN_HTTP_PATH);
            int hlen = snprintf(resp, sizeof resp, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %d\r\nConnection: close\r\n\r\n", blen);
            memcpy(resp + hlen, body, (size_t)blen);
            rlen = hlen + blen;
        } else {
            rlen = snprintf(resp, sizeof resp, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
        const char *at = resp;
        while (rlen > 0) {
            ssize_t w = send(cfd, at, (size_t)rlen, MSG_NOSIGNAL);
            if (w <= 0) break;
            at += w; rlen -= (int)w;
        }
        close(cfd);
    }
    return NULL;
}

void dm_lan_discovery_start(void);
static dm_lan_hooks_t g_hooks_mut = {
    .start = dm_lan_discovery_start,
    .peer_interface = dm_lan_peer_interface,
    .peer_addresses = dm_lan_peer_addresses,
    .wifi_ipconfig = dm_lan_wifi_ipconfig,
};
const dm_lan_hooks_t *dm_lan_hooks(void) { return &g_hooks_mut; }

void dm_lan_discovery_start(void) {
    if (atomic_exchange(&g_lan_started, 1)) return;
    signal(SIGPIPE, SIG_IGN);
    lan_ensure_identity();
    atomic_store(&g_lan_stop, 0);
    dm_net_set_lan_hooks(&g_hooks_mut);
    int s = socket(AF_INET, SOCK_STREAM, 0);
    if (s < 0) { LOG("[RED] lan: cannot open HTTP listener socket: %s", strerror(errno)); atomic_store(&g_lan_started, 0); return; }
    int one = 1;
    setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
    struct sockaddr_in any = {.sin_family = AF_INET, .sin_port = 0, .sin_addr.s_addr = INADDR_ANY};
    if (bind(s, (struct sockaddr *)&any, sizeof any) < 0 || listen(s, 8) < 0) {
        LOG("[RED] lan: cannot listen for peer validation: %s", strerror(errno));
        close(s);
        atomic_store(&g_lan_started, 0);
        return;
    }
    socklen_t n = sizeof any;
    if (getsockname(s, (struct sockaddr *)&any, &n) == 0) g_http_port = ntohs(any.sin_port);
    g_http_sock = s;
    if (pthread_create(&g_th_http, NULL, lan_http, NULL)) { close(s); g_http_sock = -1; atomic_store(&g_lan_started, 0); return; }
    if (pthread_create(&g_th_rx, NULL, lan_receiver, NULL)) { atomic_store(&g_lan_stop, 1); pthread_join(g_th_http, NULL); close(s); g_http_sock = -1; atomic_store(&g_lan_started, 0); return; }
    if (pthread_create(&g_th_tx, NULL, lan_sender, NULL)) { atomic_store(&g_lan_stop, 1); pthread_join(g_th_rx, NULL); pthread_join(g_th_http, NULL); close(s); g_http_sock = -1; atomic_store(&g_lan_started, 0); return; }
    char ipb[INET_ADDRSTRLEN] = {0};
    uint32_t ip = 0;
    dm_lan_wifi_ipconfig(&ip, NULL);
    LOG("lan: discovery http on port %u (title %s%s%s)", (unsigned)g_http_port, DM_GAME_ID,
        ip ? " ip " : "", ip ? (inet_ntop(AF_INET, &ip, ipb, sizeof ipb) ? ipb : "?") : "");
}
void dm_lan_discovery_stop(void) {
    if (!atomic_exchange(&g_lan_started, 0)) return;
    atomic_store(&g_lan_stop, 1);
    pthread_join(g_th_tx, NULL);
    pthread_join(g_th_rx, NULL);
    if (g_http_sock >= 0) shutdown(g_http_sock, SHUT_RDWR);
    pthread_join(g_th_http, NULL);
    if (g_http_sock >= 0) close(g_http_sock);
    g_http_sock = -1;
    pthread_mutex_lock(&g_lan_mu);
    memset(g_peers, 0, sizeof g_peers);
    pthread_mutex_unlock(&g_lan_mu);
}
__attribute__((constructor)) static void lan_register_hooks(void) { dm_net_set_lan_hooks(&g_hooks_mut); }
#endif
