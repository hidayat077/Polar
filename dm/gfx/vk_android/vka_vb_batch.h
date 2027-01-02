// Pure vertex-buffer run-coalescing helper (vka_draw.c vb_set / vin_bind).
// When two changed vertex-buffer slots are separated by a small gap (<= VKA_VB_BRIDGE_MAX) of
// unchanged slots whose current command-buffer bindings are valid and non-null, bridging the gap
// merges two vkCmdBindVertexBuffers2 calls into one semantically identical call.
#pragma once
#include <stdint.h>

enum { VKA_VB_BRIDGE_MAX = 2 };

// Returns 1 if the gap [end_slot, slot) can be bridged using already-bound non-null command-buffer
// slots indicated by bound_mask (bit g set iff VB.b[g] != VK_NULL_HANDLE).
static inline int vka_vb_can_bridge(int vb_valid, uint32_t end_slot, uint32_t slot,
                                    uint32_t max_slots, uint64_t bound_mask) {
    if (!vb_valid || slot <= end_slot || slot >= max_slots || slot >= 64u) return 0;
    uint32_t gap = slot - end_slot;
    if (gap > VKA_VB_BRIDGE_MAX) return 0;
    uint64_t need = ((1ull << gap) - 1ull) << end_slot;
    return (bound_mask & need) == need;
}
