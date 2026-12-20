// Shared socket-error accessors for the network transport (net_socket.h): hle_net_backend.c and
// hle_net_resolve.c report through the same per-thread value the offline hooks use, and in network mode
// it is kept in sync with the guest's own __errno_location (hle_net.c dm_sk_set_errno).
#pragma once
#include <stdint.h>
int dm_sk_errno(void);
void dm_sk_set_errno(int error);
// nifm (hle_net.c): network mode reads the host interface through these; offline they keep the cuts (and DM_ONLINE's fake address)
void dm_nifm_set_local_mode(int on);
void dm_nifm_submit_wait(void);
uint32_t dm_nifm_config(uint32_t *ip, uint32_t *mask, uint32_t *gateway, uint32_t *dns0, uint32_t *dns1);
uint32_t dm_nifm_primary(uint32_t *ip);
