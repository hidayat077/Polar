#pragma once
#include <stdint.h>

// TBDR decisions which affect a classic render-pass's attachments. Bits 0..7
// are colour slots, bit 8 depth and bit 9 stencil. These are deliberately not
// signature-less booleans: each attachment's choice is part of the RP key.
typedef struct {
    uint16_t load_dc, store_none, store_dc, _pad;
} vka_rpopt_mask;

enum { VKA_RPOPT_VARIANTS = 16 };
static inline int vka_rpopt_any(const vka_rpopt_mask *m) {
    return m->load_dc || m->store_none || m->store_dc;
}
static inline int vka_rpopt_same(const vka_rpopt_mask *a, const vka_rpopt_mask *b) {
    return a->load_dc == b->load_dc && a->store_none == b->store_none && a->store_dc == b->store_dc;
}
// The caller already checked whether the exact key is cached. An overflow
// never changes VUID requirements or memory lifetimes: use ordinary LOAD/STORE
// instead of admitting an unbounded stream of different optimization keys.
static inline int vka_rpopt_variant_ok(unsigned variants, const vka_rpopt_mask *m) {
    return !vka_rpopt_any(m) || variants < VKA_RPOPT_VARIANTS;
}
static inline unsigned vka_rpopt_popcount(uint16_t mask) {
    return (unsigned)__builtin_popcount((unsigned)mask);
}
