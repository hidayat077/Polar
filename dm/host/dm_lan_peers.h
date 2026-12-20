// LAN peer discovery for DM_NETWORK=lan (lan_discovery.c): automatic peer finding between Polar instances
// on the same Wi-Fi network, on top of the manual DM_LAN_PEERS roster the transport already reads.
//
// Protocol (v1, Android-to-Android): every running game process with LAN mode on broadcasts a small UDP
// beacon ("NXLAN1 ...", DM_LAN_BEACON_PORT) to each eligible interface's subnet broadcast address every
// 2 s, naming its instance id, title id, HTTP listener port and LocalCommunicationIds. A beacon is only
// believed after the sender's HTTP listener answers GET DM_LAN_HTTP_PATH with the same identity, and only
// a peer whose title matches ours or whose LocalCommunicationIds intersect ours is kept (so two different
// titles that can meet over nn::ldn find each other, as upstream does). Peers expire after 15 s without a
// beacon. The hooks below feed hle_net_backend.c (dm_net_set_lan_hooks): peer roster, peer interface and
// the Wi-Fi address nifm reports. Discovery starts from the transport when DM_NETWORK=lan is first read
// (net_read_mode's hook start), so there is no launcher switch beyond LAN play itself.
#pragma once
#include <stddef.h>
#include <stdint.h>
#include "net_socket.h"

#define DM_LAN_BEACON_PORT 47771
#define DM_LAN_PROTO "nxnative-lan"
#define DM_LAN_VERSION 1
#define DM_LAN_HTTP_PATH "/nxnative/lan"
#define DM_LAN_PEER_CAP DM_NET_LAN_PEER_CAP

#if defined(__linux__) || defined(__ANDROID__)
void dm_lan_discovery_start(void);   // idempotent: identity, HTTP listener, beacon sender/receiver threads
void dm_lan_discovery_stop(void);    // joins the threads and clears the roster (host tests)
unsigned dm_lan_peer_interface(uint32_t network_order_addr);   // 0 when not a discovered peer
size_t dm_lan_peer_addresses(uint32_t *out, size_t capacity);  // discovered peers only (the transport merges DM_LAN_PEERS)
int dm_lan_wifi_ipconfig(uint32_t *address, uint32_t *mask);   // preferred Wi-Fi/Ethernet interface, -1 when none
const dm_lan_hooks_t *dm_lan_hooks(void);
const char *dm_lan_local_title(void);                          // this game's title id (host tests craft beacons with it)
int dm_lan_local_lcid_csv(char *out, size_t capacity);         // our LocalCommunicationIds as comma-separated hex
#else
static inline void dm_lan_discovery_start(void) {}
static inline void dm_lan_discovery_stop(void) {}
static inline unsigned dm_lan_peer_interface(uint32_t addr) { (void)addr; return 0; }
static inline size_t dm_lan_peer_addresses(uint32_t *out, size_t capacity) { (void)out; (void)capacity; return 0; }
static inline int dm_lan_wifi_ipconfig(uint32_t *address, uint32_t *mask) { (void)address; (void)mask; return -1; }
static inline const dm_lan_hooks_t *dm_lan_hooks(void) { return NULL; }
static inline const char *dm_lan_local_title(void) { return ""; }
static inline int dm_lan_local_lcid_csv(char *out, size_t capacity) { if (out && capacity) out[0] = 0; return 0; }
#endif
