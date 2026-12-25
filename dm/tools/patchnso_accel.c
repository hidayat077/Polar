/* Polar: libpatchnso, native C99 accelerator for pure-integer scan/filter phases in dm/tools/patch_nso.py.
 * Loaded optionally via ctypes (DM_PATCHNSO_LIB, or libpatchnso.so on Android where the APK bundles it).
 * Zero external dependencies; releases the GIL; falls back to Python cleanly if absent.
 *
 * Accelerates three read-only passes with 100% byte-identical semantics:
 *   1. pns_x18_filter(): raw 32-bit word pre-filter for x18/w18 register fields (18 in bits 4:0, 9:5, 14:10, 20:16).
 *   2. pns_scan_ranges(): single-pass scan over CODE_RANGES for spin_cand backward branches and special-instruction kinds.
 *   3. pns_spin_filter(): DATA_BLOCKS binary search, standalone exclusive-loop skips, and stack-only bitset spin_quick()
 *      + sound prefix live[T]&defs rejection, leaving full Capstone spin_region() only for surviving heads.
 */
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#if defined(_WIN32)
#define PNS_API __declspec(dllexport)
#else
#define PNS_API __attribute__((visibility("default")))
#endif

#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ != __ORDER_LITTLE_ENDIAN__
#error "libpatchnso reads ARM64 instruction words in host byte order: little-endian only"
#endif

static inline uint32_t rd32(const uint8_t *img, uint64_t off) {
    uint32_t w;
    memcpy(&w, img + off, 4);
    return w;
}

/* Kind IDs matching patch_nso.py's scan loop */
enum {
    PNS_KIND_SVC       = 1,
    PNS_KIND_TPIDR_R   = 2,
    PNS_KIND_TPIDR_W   = 3,
    PNS_KIND_TPIDRRO_R = 4,
    PNS_KIND_CNTPCT    = 5,
    PNS_KIND_CNTVCT    = 6,
    PNS_KIND_CTR       = 7,
    PNS_KIND_SP_ALIGN  = 8,
};

typedef struct {
    uint32_t off;
    uint32_t kind;
    uint32_t param;
} pns_kind_t;

typedef struct {
    uint32_t tgt;
    uint32_t src;
} pns_spin_edge_t;

/* 1. Filter offsets in [lo, hi) where any of the four 5-bit register fields equals 18 (x18/w18).
 *    If out_offs == NULL, only returns the count. Returns total matching count, or -1 if max_offs was too small. */
PNS_API int64_t pns_x18_filter(const uint8_t *img, uint64_t lo, uint64_t hi,
                               uint32_t *out_offs, size_t max_offs) {
    if (!img || hi < lo) return -1;
    int64_t cnt = 0;
    for (uint64_t o = lo; o + 4 <= hi; o += 4) {
        uint32_t w = rd32(img, o);
        if ((w & 0x1Fu) == 18u || ((w >> 5) & 0x1Fu) == 18u ||
            ((w >> 10) & 0x1Fu) == 18u || ((w >> 16) & 0x1Fu) == 18u) {
            if (out_offs) {
                if ((size_t)cnt >= max_offs) return -1;
                out_offs[cnt] = (uint32_t)o;
            }
            cnt++;
        }
    }
    return cnt;
}

static inline int is_spin_top(uint32_t t) {
    switch (t) {
        case 0x16: case 0x17:
        case 0x54:
        case 0x34: case 0x35: case 0xB4: case 0xB5:
        case 0x36: case 0x37: case 0xB6: case 0xB7:
            return 1;
        default:
            return 0;
    }
}

/* 2. Single-pass scan over CODE_RANGES for spin_cand backward branches and special instruction kinds.
 *    If out_kinds == NULL / out_spin == NULL, only writes exact counts to *out_n_kinds / *out_n_spin.
 *    Returns 0 on success, -1 if a buffer is too small or inputs are invalid. */
PNS_API int pns_scan_ranges(const uint8_t *img, uint64_t img_len,
                            const uint64_t *starts, const uint64_t *ends, size_t nranges,
                            uint32_t spin_win,
                            pns_kind_t *out_kinds, size_t max_kinds,
                            pns_spin_edge_t *out_spin, size_t max_spin,
                            size_t *out_n_kinds, size_t *out_n_spin) {
    if (!img || !out_n_kinds || !out_n_spin || (nranges && (!starts || !ends))) return -1;
    size_t nk = 0, ns = 0;
    int64_t sw = (int64_t)spin_win;
    for (size_t ri = 0; ri < nranges; ri++) {
        uint64_t s = starts[ri], e = ends[ri];
        if (e > img_len) return -1;
        for (uint64_t o = s; o < e; o += 4) {
            if (o + 4 > img_len) return -1;
            uint32_t w = rd32(img, o);
            uint32_t t = w >> 24;
            if (is_spin_top(t)) {
                int64_t d;
                if (t == 0x16 || t == 0x17) {
                    d = ((int64_t)(w & 0x03FFFFFFu) - (1ll << 26)) * 4;
                } else if ((t & 0x7Eu) == 0x36u) {
                    d = (w & 0x00040000u) ? (((int64_t)((w >> 5) & 0x3FFFu) - (1ll << 14)) * 4) : 4;
                } else if (t == 0x54u) {
                    d = ((w & 0x00800000u) && !(w & 0x10u)) ? (((int64_t)((w >> 5) & 0x7FFFFu) - (1ll << 19)) * 4) : 4;
                } else {
                    d = (w & 0x00800000u) ? (((int64_t)((w >> 5) & 0x7FFFFu) - (1ll << 19)) * 4) : 4;
                }
                if (-sw <= d && d <= 0) {
                    if (out_spin) {
                        if (ns >= max_spin) return -1;
                        out_spin[ns].tgt = (uint32_t)((int64_t)o + d);
                        out_spin[ns].src = (uint32_t)o;
                    }
                    ns++;
                }
            }
            uint32_t kind = 0, param = 0;
            if ((w & 0xFFE0001Fu) == 0xD4000001u)      { kind = PNS_KIND_SVC;       param = (w >> 5) & 0xFFFFu; }
            else if ((w & 0xFFFFFFE0u) == 0xD53BD040u) { kind = PNS_KIND_TPIDR_R;   }
            else if ((w & 0xFFFFFFE0u) == 0xD51BD040u) { kind = PNS_KIND_TPIDR_W;   }
            else if ((w & 0xFFFFFFE0u) == 0xD53BD060u) { kind = PNS_KIND_TPIDRRO_R; }
            else if ((w & 0xFFFFFFE0u) == 0xD53BE020u) { kind = PNS_KIND_CNTPCT;    param = w & 31u; }
            else if ((w & 0xFFFFFFE0u) == 0xD53BE040u) { kind = PNS_KIND_CNTVCT;    param = w & 31u; }
            else if ((w & 0xFFFFFFE0u) == 0xD53B0020u) { kind = PNS_KIND_CTR;       param = w & 31u; }
            else if ((w & 0xFFE0FFFFu) == 0xCB2063FFu && ((w >> 16) & 31u) != 18u) {
                kind = PNS_KIND_SP_ALIGN; param = (w >> 16) & 31u;
            }
            if (kind) {
                if (out_kinds) {
                    if (nk >= max_kinds) return -1;
                    out_kinds[nk].off = (uint32_t)o;
                    out_kinds[nk].kind = kind;
                    out_kinds[nk].param = param;
                }
                nk++;
            }
        }
    }
    *out_n_kinds = nk;
    *out_n_spin = ns;
    return 0;
}

static inline int in_data_blocks(uint32_t T, uint32_t hi,
                                 const uint64_t *ds, const uint64_t *de, size_t nd) {
    if (!nd) return 0;
    size_t lo = 0, r = nd;
    while (lo < r) {
        size_t m = lo + (r - lo) / 2;
        if (de[m] <= T) lo = m + 1;
        else r = m;
    }
    return lo < nd && ds[lo] < (uint64_t)hi + 4u;
}

static inline int spin_is_stop(uint32_t w) {
    uint32_t is_stop =
        ((w & 0xFC000000u) == 0x94000000u) ||
        ((w & 0xFE000000u) == 0xD6000000u) ||
        ((w & 0xFF000000u) == 0xD4000000u) ||
        ((w & 0x3FC00000u) == 0x39000000u) ||
        ((w & 0x3FC00000u) == 0x3D000000u) ||
        ((w & 0x3FC00000u) == 0x3D800000u) ||
        ((w & 0x3FE00000u) == 0x38000000u) ||
        ((w & 0x3FE00000u) == 0x3C000000u) ||
        ((w & 0x3FE00000u) == 0x3C800000u) ||
        ((w & 0x3FE00C00u) == 0x38200800u) ||
        ((w & 0x3A400000u) == 0x28000000u) ||
        ((w & 0x3F200C00u) == 0x38200000u);
    if (!is_stop) return 0;
    /* str / strb / strh (immediate, unscaled) may store the same value on every pass. */
    uint32_t m1 = w & 0xBFC00000u;
    uint32_t m2 = w & 0xBFE00C00u;
    if (m1 == 0xB9000000u || m1 == 0x39000000u ||
        m2 == 0xB8000000u || m2 == 0x38000000u)
        return 0;
    return 1;
}

static int spin_quick_c(const uint8_t *img, uint64_t text_end, uint32_t T, uint32_t hi) {
    /* For SPIN_WIN <= 512, (hi - T) / 4 <= 128 -> <= 129 nodes fit in a 192-bit stack bitset. */
    if (hi < T || hi - T > 512u || (uint64_t)hi + 4u > text_end) return 1;
    uint64_t vis[3] = {0, 0, 0};
    uint32_t stk[132];
    int sp = 0;
    stk[sp++] = T;
    while (sp > 0) {
        uint32_t a = stk[--sp];
        if (a < T || a > hi || ((a - T) & 3u)) continue;
        uint32_t idx = (a - T) >> 2;
        uint64_t bit = 1ull << (idx & 63u);
        if (vis[idx >> 6] & bit) continue;
        vis[idx >> 6] |= bit;

        uint32_t w = rd32(img, a);
        uint32_t t = w >> 24;
        int64_t s0, s1 = -1;
        if (t >= 0x14u && t <= 0x17u) {
            s0 = (int64_t)a + ((((int64_t)(w & 0x03FFFFFFu) ^ 0x02000000ll) - 0x02000000ll) * 4);
        } else if (t == 0x54u || (t & 0x7Eu) == 0x34u) {
            s0 = (int64_t)a + ((((int64_t)((w >> 5) & 0x7FFFFu) ^ 0x40000ll) - 0x40000ll) * 4);
            s1 = (int64_t)a + 4;
        } else if ((t & 0x7Eu) == 0x36u) {
            s0 = (int64_t)a + ((((int64_t)((w >> 5) & 0x3FFFu) ^ 0x2000ll) - 0x2000ll) * 4);
            s1 = (int64_t)a + 4;
        } else if (spin_is_stop(w)) {
            continue;
        } else {
            s0 = (int64_t)a + 4;
        }
        if (s0 == (int64_t)T || s1 == (int64_t)T) return 1;
        if (sp < 130 && s0 >= (int64_t)T && s0 <= (int64_t)hi) stk[sp++] = (uint32_t)s0;
        if (sp < 130 && s1 >= (int64_t)T && s1 <= (int64_t)hi) stk[sp++] = (uint32_t)s1;
    }
    return 0;
}

/* Sound raw-word rejection of straight-line prefix T..first_branch:
 * if a GPR (0..30) is read before written AND written on the straight-line prefix before any branch/call/exclusive/system
 * instruction, and spin_quick_c() already proved T can reach itself, then r is in live[T] & defs -> spin_region() returns None. */
static int spin_prefix_self_mod(const uint8_t *img, uint32_t T, uint32_t hi) {
    uint32_t defs = 0, uses_bd = 0;
    for (uint32_t a = T; a < hi; a += 4) {
        uint32_t w = rd32(img, a);
        uint32_t t = w >> 24;
        if ((t >= 0x14u && t <= 0x17u) || t == 0x54u || (t & 0x7Eu) == 0x34u || (t & 0x7Eu) == 0x36u ||
            (w & 0xFE000000u) == 0xD6000000u || (w & 0xFC000000u) == 0x94000000u ||
            (w & 0xFF000000u) == 0xD4000000u || (w & 0x3F000000u) == 0x08000000u) {
            return 0;
        }
        uint32_t g = w & 0x1F800000u;
        uint32_t rd = w & 31u, rn = (w >> 5) & 31u, rm = (w >> 16) & 31u;
        if (g == 0x11000000u || g == 0x12000000u) {
            /* add/sub/adds/subs imm; logical imm */
            if (rn < 31u) uses_bd |= (1u << rn) & ~defs;
            if (rd < 31u) defs |= 1u << rd;
        } else if ((w & 0x1F200000u) == 0x0B000000u || (w & 0x1F200000u) == 0x0B200000u ||
                   (w & 0x1F000000u) == 0x0A000000u) {
            /* add/sub shifted/extended reg; logical shifted reg (incl. mov reg) */
            if (rn < 31u) uses_bd |= (1u << rn) & ~defs;
            if (rm < 31u) uses_bd |= (1u << rm) & ~defs;
            if (rd < 31u) defs |= 1u << rd;
        } else if (g == 0x12800000u) {
            /* movz/movn/movk */
            if (((w >> 29) & 3u) == 3u && rd < 31u) uses_bd |= (1u << rd) & ~defs;
            if (rd < 31u) defs |= 1u << rd;
        } else if (g == 0x13000000u) {
            /* sbfm/bfm/ubfm */
            if (((w >> 29) & 3u) == 1u && rd < 31u) uses_bd |= (1u << rd) & ~defs;
            if (rn < 31u) uses_bd |= (1u << rn) & ~defs;
            if (rd < 31u) defs |= 1u << rd;
        } else if ((w & 0x1FE00410u) == 0x1A400000u) {
            /* ccmp/ccmn */
            if (rn < 31u) uses_bd |= (1u << rn) & ~defs;
            if (!(w & 0x800u) && rm < 31u) uses_bd |= (1u << rm) & ~defs;
        } else if ((w & 0x1FE00000u) == 0x1A800000u) {
            /* csel/csinc/csinv/csneg */
            if (rn < 31u) uses_bd |= (1u << rn) & ~defs;
            if (rm < 31u) uses_bd |= (1u << rm) & ~defs;
            if (rd < 31u) defs |= 1u << rd;
        } else if ((w & 0x3B000000u) == 0x39000000u && ((w >> 22) & 3u) != 0u && !(w & 0x04000000u)) {
            /* ldr* unsigned imm (skip rd def on prfm: size=11, opc=10) */
            if (rn < 31u) uses_bd |= (1u << rn) & ~defs;
            if (rd < 31u && (w & 0xC0C00000u) != 0xC0800000u) defs |= 1u << rd;
        } else if ((w & 0x3B200C00u) == 0x38200800u && ((w >> 22) & 3u) != 0u && !(w & 0x04000000u)) {
            /* ldr* reg offset */
            if (rn < 31u) uses_bd |= (1u << rn) & ~defs;
            if (rm < 31u) uses_bd |= (1u << rm) & ~defs;
            if (rd < 31u && (w & 0xC0C00000u) != 0xC0800000u) defs |= 1u << rd;
        } else if ((w & 0x3B200400u) == 0x38000400u && ((w >> 22) & 3u) != 0u && !(w & 0x04000000u)) {
            /* ldr* pre/post-index */
            if (rn < 31u) { uses_bd |= (1u << rn) & ~defs; defs |= 1u << rn; }
            if (rd < 31u && (w & 0xC0C00000u) != 0xC0800000u) defs |= 1u << rd;
        } else if ((w & 0x3B200C00u) == 0x38000000u && ((w >> 22) & 3u) != 0u && !(w & 0x04000000u)) {
            /* ldur* unscaled */
            if (rn < 31u) uses_bd |= (1u << rn) & ~defs;
            if (rd < 31u && (w & 0xC0C00000u) != 0xC0800000u) defs |= 1u << rd;
        } else if ((w & 0x3A400000u) == 0x28400000u && !(w & 0x04000000u)) {
            /* ldp (non-SIMD) */
            uint32_t rt2 = (w >> 10) & 31u;
            if (rn < 31u) {
                uses_bd |= (1u << rn) & ~defs;
                uint32_t am = (w >> 23) & 3u;
                if (am == 1u || am == 3u) defs |= 1u << rn;
            }
            if (rd < 31u) defs |= 1u << rd;
            if (rt2 < 31u) defs |= 1u << rt2;
        } else if ((w & 0xBFC00000u) == 0xB9000000u || (w & 0xBFC00000u) == 0x39000000u ||
                   (w & 0xBFE00C00u) == 0xB8000000u || (w & 0xBFE00C00u) == 0x38000000u) {
            /* str/strb/strh/stur/sturb/sturh: read-only check (no defs added). */
            if (rn < 31u) uses_bd |= (1u << rn) & ~defs;
            if (rd < 31u) uses_bd |= (1u << rd) & ~defs;
        } else {
            return 0;
        }
        if (uses_bd & defs) return 1;
    }
    return 0;
}

/* 3. Fast C filter for spin_cand heads. Sets out_keep[i] = 1 for heads that MUST go through full Python spin_region(),
 *    0 for heads proven to have no spin region. Returns number of kept heads, or -1 on bad input. */
PNS_API int64_t pns_spin_filter(const uint8_t *img, uint64_t text_end,
                                const uint32_t *heads, const uint32_t *his, size_t nheads,
                                const uint64_t *data_starts, const uint64_t *data_ends, size_t ndata,
                                uint8_t *out_keep) {
    if (!img || !out_keep || (nheads && (!heads || !his)) || (ndata && (!data_starts || !data_ends))) return -1;
    int64_t kept = 0;
    for (size_t i = 0; i < nheads; i++) {
        uint32_t T = heads[i], hi = his[i];
        if (in_data_blocks(T, hi, data_starts, data_ends, ndata)) { out_keep[i] = 0; continue; }
        /* Standalone 3- or 4-instruction atomic exclusive retry loops exit past hi (back is always empty). */
        if (hi == T + 12u && (uint64_t)T + 16u <= text_end) {
            uint32_t w0 = rd32(img, T), w1 = rd32(img, T + 4u), w2 = rd32(img, T + 8u), w3 = rd32(img, T + 12u);
            if ((w0 & 0xBFFF7C00u) == 0x885F7C00u &&
                ((w1 & 0x3FC00000u) == 0x11000000u || (w1 & 0x3F200000u) == 0x0B000000u) &&
                (w2 & 0xBFE07C00u) == 0x88007C00u &&
                (w3 & 0xFF00001Fu) == (0x35000000u | ((w2 >> 16) & 31u)) &&
                ((w3 >> 5) & 0x7FFFFu) == 0x7FFFDu) {
                out_keep[i] = 0; continue;
            }
        } else if (hi == T + 8u && (uint64_t)T + 12u <= text_end) {
            uint32_t w0 = rd32(img, T), w1 = rd32(img, T + 4u), w2 = rd32(img, T + 8u);
            if ((w0 & 0x7FFF7C00u) == 0x085F7C00u &&
                (w1 & 0x7FE07C00u) == 0x08007C00u &&
                (w2 & 0xFF00001Fu) == (0x35000000u | ((w1 >> 16) & 31u)) &&
                ((w2 >> 5) & 0x7FFFFu) == 0x7FFFEu) {
                out_keep[i] = 0; continue;
            }
        }
        if (!spin_quick_c(img, text_end, T, hi)) { out_keep[i] = 0; continue; }
        /* Sound prefix self-modification check (only runs after spin_quick_c proves T can reach itself). */
        if (spin_prefix_self_mod(img, T, hi)) { out_keep[i] = 0; continue; }
        out_keep[i] = 1;
        kept++;
    }
    return kept;
}

/* 4. Count words in [s, e) that are unconditionally valid AArch64 instructions (0 false positives verified against
 *    Capstone across 1,000,000 random 32-bit words; ~79.8% coverage on real ARM64 code).
 *    Returns the count, or early-returns target as soon as valid >= target (for nso_code._is_data_gap's 75% threshold). */
static inline int sure_valid_aarch64(uint32_t w) {
    if (w == 0xD503201Fu || w == 0xD65F03C0u) return 1;                                    /* nop, ret */
    uint32_t m_fc = w & 0xFC000000u;
    if (m_fc == 0x14000000u || m_fc == 0x94000000u) return 1;                              /* b, bl */
    if ((w & 0xFF000010u) == 0x54000000u && (w & 0xFu) < 14u) return 1;                    /* b.cond (0..13) */
    uint32_t m_7e = w & 0x7E000000u;
    if (m_7e == 0x34000000u || m_7e == 0x36000000u) return 1;                              /* cbz/cbnz, tbz/tbnz */
    if ((w & 0x1F000000u) == 0x10000000u) return 1;                                        /* adr, adrp */
    if ((w & 0x1F800000u) == 0x11000000u) return 1;                                        /* add/sub/adds/subs imm */
    if ((w & 0x1F200000u) == 0x0B000000u && ((w >> 22) & 3u) != 3u) {                      /* add/sub shifted reg */
        if (((w >> 31) & 1u) || !((w >> 15) & 1u)) return 1;
    }
    if ((w & 0x1F000000u) == 0x0A000000u) {                                                /* logical shifted reg */
        if (((w >> 31) & 1u) || !((w >> 15) & 1u)) return 1;
    }
    uint32_t m_ffc = w & 0xFFC00000u;
    switch (m_ffc) {                                                                       /* ldr/str unsigned imm */
        case 0xB9400000u: case 0xB9000000u: case 0xF9400000u: case 0xF9000000u:
        case 0x39400000u: case 0x39000000u: case 0x79400000u: case 0x79000000u:
        case 0xB9800000u: case 0x79800000u: case 0x79C00000u: case 0x39800000u: case 0x39C00000u:
        case 0xBD400000u: case 0xBD000000u: case 0xFD400000u: case 0xFD000000u:
        case 0x3DC00000u: case 0x3D800000u:
            return 1;
        default: break;
    }
    uint32_t m_7fec = w & 0x7FE00C00u;
    if ((m_7fec == 0x1A800000u || m_7fec == 0x1A800400u ||
         m_7fec == 0x5A800000u || m_7fec == 0x5A800400u) && ((w >> 12) & 0xFu) < 14u)
        return 1;                                                                          /* csel/csinc/csinv/csneg */
    uint32_t m_7f8 = w & 0x7F800000u;
    if (m_7f8 == 0x52800000u || m_7f8 == 0x72800000u || m_7f8 == 0x12800000u) {            /* movz/movk/movn */
        if (((w >> 31) & 1u) || !((w >> 22) & 1u)) return 1;
    }
    if ((w & 0x1F800000u) == 0x13000000u && ((w >> 29) & 3u) != 3u) {                      /* sbfm/bfm/ubfm */
        uint32_t sf = (w >> 31) & 1u;
        if (((w >> 22) & 1u) == sf && (sf || !((w >> 16) & 0x20u || (w >> 10) & 0x20u))) return 1;
    }
    uint32_t m_fe4 = w & 0xFE400000u;
    if (m_fe4 == 0xA9400000u || m_fe4 == 0xA9000000u || m_fe4 == 0x29400000u || m_fe4 == 0x29000000u) {
        uint32_t rt = w & 31u, rt2 = (w >> 10) & 31u;
        if (!((w >> 22) & 1u) || rt != rt2) return 1;                                      /* ldp/stp signed off */
    }
    if (m_fe4 == 0xA9C00000u || m_fe4 == 0xA9800000u || m_fe4 == 0x29C00000u || m_fe4 == 0x29800000u ||
        m_fe4 == 0xA8C00000u || m_fe4 == 0xA8800000u || m_fe4 == 0x28C00000u || m_fe4 == 0x28800000u) {
        uint32_t rt = w & 31u, rt2 = (w >> 10) & 31u, rn = (w >> 5) & 31u;
        if (rt != rn && rt2 != rn && (!((w >> 22) & 1u) || rt != rt2)) return 1;           /* ldp/stp pre/post */
    }
    uint32_t m_br = w & 0xFFFFFC1Fu;
    if (m_br == 0xD61F0000u || m_br == 0xD63F0000u) return 1;                              /* br, blr */
    uint32_t m_ffec = w & 0xFFE00C00u;
    switch (m_ffec) {                                                                      /* ldur/stur */
        case 0xB8400000u: case 0xB8000000u: case 0xF8400000u: case 0xF8000000u:
        case 0x38400000u: case 0x38000000u: case 0x78400000u: case 0x78000000u:
            return 1;
        case 0xB8400400u: case 0xB8000400u: case 0xF8400400u: case 0xF8000400u:
        case 0x38400400u: case 0x38000400u:
        case 0xB8400C00u: case 0xB8000C00u: case 0xF8400C00u: case 0xF8000C00u:
        case 0x38400C00u: case 0x38000C00u:
            return (w & 31u) != ((w >> 5) & 31u);                                          /* ldr/str pre/post */
        default: break;
    }
    uint32_t m_bfe = w & 0xBFE04C00u;
    if (m_bfe == 0xB8604800u || m_bfe == 0xF8604800u || m_bfe == 0x38604800u || m_bfe == 0x78604800u ||
        m_bfe == 0xB8204800u || m_bfe == 0xF8204800u || m_bfe == 0x38204800u || m_bfe == 0x78204800u)
        return 1;                                                                          /* ldr/str reg offset */
    return 0;
}

PNS_API uint64_t pns_count_sure_valid(const uint8_t *img, uint64_t s, uint64_t e, uint64_t target) {
    if (!img || e < s) return 0;
    uint64_t valid = 0;
    for (uint64_t o = s; o + 4 <= e; o += 4) {
        if (sure_valid_aarch64(rd32(img, o))) {
            valid++;
            if (target && valid >= target) return valid;
        }
    }
    return valid;
}
