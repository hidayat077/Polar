// Network-mode nn::socket transport (hle_net_backend.c): real Linux/Android IPv4 TCP/UDP sockets behind the guest's BSD ABI.
// Off by default. DM_NETWORK=lan turns on on-link LAN-isolated IPv4 sockets (+ optional LAN peer discovery/fanout); DM_NETWORK=online turns on unrestricted IPv4 sockets.
// With DM_NETWORK off/unset, hle_net.c's offline local UDP/EventFd service answers every call unchanged.
// Polar's descriptor ranges: co-op virtual sockets from 0x100, offline eventfds 512..575, UDP loopback 576..639; this transport takes 640..1023, so all fit one fd_set namespace.
// In network mode the event descriptors are this table's too (dm_net_eventfd), so one host poll waits on sockets and event descriptors together.
#pragma once
#include <stddef.h>
#include <stdint.h>

enum { DM_NET_FD_BASE = 640, DM_NET_FD_END = 1024, DM_NET_LAN_PEER_CAP = 16 };   // fd_set holds 1024 descriptors; 640 follows Polar's offline ranges (eventfd 512, loopback 576)
typedef enum { DM_NET_OFF = 0, DM_NET_LAN = 1, DM_NET_ONLINE = 2 } dm_net_mode_t;
#if defined(__linux__) || defined(__ANDROID__)
dm_net_mode_t dm_net_mode(void);            // DM_NETWORK: "lan", "online", else off (read once)
int dm_net_enabled(void);                   // dm_net_mode() != DM_NET_OFF (kept as a function so offline tests can stub it)
#else
static inline dm_net_mode_t dm_net_mode(void) { return DM_NET_OFF; }
static inline int dm_net_enabled(void) { return 0; }
#endif
static inline int dm_net_lan_isolated(void) { return dm_net_mode() == DM_NET_LAN; }
static inline int dm_net_online_enabled(void) { return dm_net_mode() == DM_NET_ONLINE; }
static inline int dm_net_owns(int fd) { return fd >= DM_NET_FD_BASE && fd < DM_NET_FD_END; }

// Optional LAN discovery hooks (a test fixture in Phase 1; Android broadcast discovery registers the same table in a later phase). Points to static/process-lifetime storage, or NULL to clear.
// With no hooks registered, hle_net_backend.c stays pure C, uses getifaddrs() for on-link checks and nifm, and reads manual peers from DM_LAN_PEERS itself.
typedef struct {
    void (*start)(void);
    unsigned (*peer_interface)(uint32_t network_order_addr);
    size_t (*peer_addresses)(uint32_t *out, size_t capacity);
    int (*wifi_ipconfig)(uint32_t *address, uint32_t *mask);
} dm_lan_hooks_t;
#if defined(__linux__) || defined(__ANDROID__)
void dm_net_set_lan_hooks(const dm_lan_hooks_t *hooks);
// Optional callback supplied by hle_ldn.c returning connected LDN room peer IPv4s (network byte order) for LAN broadcast fanout.
typedef size_t (*dm_ldn_peers_fn)(uint32_t *out, size_t capacity);
void dm_net_set_ldn_peers(dm_ldn_peers_fn fn);
// On-link peer admission and discovered/manual LAN peer roster (network byte order), shared with hle_ldn.c in DM_NETWORK=lan.
unsigned dm_net_lan_peer_interface(uint32_t network_order_addr);
size_t dm_net_lan_peer_addresses(uint32_t *out, size_t capacity);

// Each call sets the guest's last socket error (Horizon's Linux errno numbers) through dm_sk_set_errno on failure.
int dm_net_socket(int family, int type, int protocol);
int dm_net_close(int fd);
int dm_net_bind(int fd, const void *addr, unsigned len);
int dm_net_connect(int fd, const void *addr, unsigned len);
int dm_net_listen(int fd, int backlog);
int dm_net_accept(int fd, void *addr, unsigned *len);
int dm_net_name(int fd, void *addr, unsigned *len, int peer);
int dm_net_shutdown(int fd, int how);
int dm_net_fcntl(int fd, int cmd, int value);
int dm_net_sockopt(int fd, int level, int option, void *value, unsigned *len, int set);
long dm_net_recv(int fd, void *buf, unsigned long len, int flags, void *addr, unsigned *addrlen);
long dm_net_send(int fd, const void *buf, unsigned long len, int flags, const void *addr, unsigned addrlen);
// Event descriptors in network mode: Horizon's EventFd flags (bit 0 semaphore, bits 1 and 2 never block); a socket call on one fails with ENOTSOCK 88
int dm_net_eventfd(uint64_t initial, int flags);
int dm_net_eventfd_read(int fd, uint64_t *value);
int dm_net_eventfd_write(int fd, uint64_t value);
int dm_net_is_event(int fd);   // sets no errno
// Readiness of network descriptors only: entries outside this transport's range are left untouched (revents 0)
int dm_net_poll(void *fds, uint64_t count, int timeout_ms);
int dm_net_dup_native(int fd, uint64_t *generation);
int dm_net_close_generation(int fd, uint64_t generation);
// nifm: the IPv4 address and mask of the default-route eligible interface (or first eligible if none matches). 0 on success; with DM_NETWORK off returns -1 without opening anything
int dm_net_ipconfig(uint32_t *address, uint32_t *mask);
// Name resolution in network mode (hle_net_resolve.c): DM_NETWORK=online enables IPv4 DNS via the host's getaddrinfo (cancellation is a later phase);
// DM_NETWORK=lan resolves numeric literals and null-host loopback/passive addresses without external DNS queries. Offline GetHostByName parses IPv4 literals locally, while GetAddrInfo returns EAI_FAIL.
enum { DM_NET_AI_MODERN = 0, DM_NET_AI_SDK4 = 1, DM_NET_AI_C = 2 };
int dm_net_getaddrinfo(const char *host, const char *service, const void *hints, void **result, int layout);
void dm_net_freeaddrinfo(void *result);
const char *dm_net_gai_strerror(int code);
void *dm_net_gethostbyname(const char *name, uint32_t cancel_id);
uint32_t dm_net_request_cancel_handle(void);
int dm_net_cancel(uint32_t id);
#else
// Non-Linux hosts (the Mac dmhost build, not a Polar target): network mode reads as off and every call fails like the offline service, so the shared glue links unchanged.
typedef size_t (*dm_ldn_peers_fn)(uint32_t *out, size_t capacity);
enum { DM_NET_AI_MODERN = 0, DM_NET_AI_SDK4 = 1, DM_NET_AI_C = 2 };
static inline void dm_net_set_lan_hooks(const dm_lan_hooks_t *hooks) { (void)hooks; }
static inline void dm_net_set_ldn_peers(dm_ldn_peers_fn fn) { (void)fn; }
static inline unsigned dm_net_lan_peer_interface(uint32_t addr) { (void)addr; return 0; }
static inline size_t dm_net_lan_peer_addresses(uint32_t *out, size_t capacity) { (void)out; (void)capacity; return 0; }
static inline int dm_net_socket(int family, int type, int protocol) { (void)family; (void)type; (void)protocol; return -1; }
static inline int dm_net_close(int fd) { (void)fd; return -1; }
static inline int dm_net_bind(int fd, const void *addr, unsigned len) { (void)fd; (void)addr; (void)len; return -1; }
static inline int dm_net_connect(int fd, const void *addr, unsigned len) { (void)fd; (void)addr; (void)len; return -1; }
static inline int dm_net_listen(int fd, int backlog) { (void)fd; (void)backlog; return -1; }
static inline int dm_net_accept(int fd, void *addr, unsigned *len) { (void)fd; (void)addr; (void)len; return -1; }
static inline int dm_net_name(int fd, void *addr, unsigned *len, int peer) { (void)fd; (void)addr; (void)len; (void)peer; return -1; }
static inline int dm_net_shutdown(int fd, int how) { (void)fd; (void)how; return -1; }
static inline int dm_net_fcntl(int fd, int cmd, int value) { (void)fd; (void)cmd; (void)value; return -1; }
static inline int dm_net_sockopt(int fd, int level, int option, void *value, unsigned *len, int set) { (void)fd; (void)level; (void)option; (void)value; (void)len; (void)set; return -1; }
static inline long dm_net_recv(int fd, void *buf, unsigned long len, int flags, void *addr, unsigned *addrlen) { (void)fd; (void)buf; (void)len; (void)flags; (void)addr; (void)addrlen; return -1; }
static inline long dm_net_send(int fd, const void *buf, unsigned long len, int flags, const void *addr, unsigned addrlen) { (void)fd; (void)buf; (void)len; (void)flags; (void)addr; (void)addrlen; return -1; }
static inline int dm_net_eventfd(uint64_t initial, int flags) { (void)initial; (void)flags; return -1; }
static inline int dm_net_eventfd_read(int fd, uint64_t *value) { (void)fd; (void)value; return -1; }
static inline int dm_net_eventfd_write(int fd, uint64_t value) { (void)fd; (void)value; return -1; }
static inline int dm_net_is_event(int fd) { (void)fd; return 0; }
static inline int dm_net_poll(void *fds, uint64_t count, int timeout_ms) { (void)fds; (void)count; (void)timeout_ms; return -1; }
static inline int dm_net_dup_native(int fd, uint64_t *generation) { (void)fd; (void)generation; return -1; }
static inline int dm_net_close_generation(int fd, uint64_t generation) { (void)fd; (void)generation; return -1; }
static inline int dm_net_ipconfig(uint32_t *address, uint32_t *mask) { if (address) *address = 0; if (mask) *mask = 0; return -1; }
static inline int dm_net_getaddrinfo(const char *host, const char *service, const void *hints, void **result, int layout) { (void)host; (void)service; (void)hints; (void)layout; if (result) *result = NULL; return 4; }
static inline void dm_net_freeaddrinfo(void *result) { (void)result; }
static inline const char *dm_net_gai_strerror(int code) { (void)code; return "Unknown error"; }
static inline void *dm_net_gethostbyname(const char *name, uint32_t cancel_id) { (void)name; (void)cancel_id; return NULL; }
static inline uint32_t dm_net_request_cancel_handle(void) { return 0; }
static inline int dm_net_cancel(uint32_t id) { (void)id; return -1; }
#endif
