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
#include <stdlib.h>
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
    /* CAS/CASP (ARMv8.1 LSE) and AdvSIMD st1..st4 structure stores always fail spin_kind(). */
    if ((w & 0x3FA07C00u) == 0x08A07C00u || (w & 0xBFA07C00u) == 0x08207C00u ||
        (w & 0xBF400000u) == 0x0C000000u || (w & 0xBF400000u) == 0x0D000000u)
        return 1;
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
    /* str / strb / strh (immediate, unscaled) of w or xzr may store the same value on every pass.
     * 64-bit str/stur of x0..x30 fails spin_store() and always stops the path. */
    if ((w & 0xBFC00000u) == 0xB9000000u || (w & 0xBFE00C00u) == 0xB8000000u) {
        if (!(w & 0x40000000u) || (w & 31u) == 31u) return 0;
    } else if ((w & 0xBFC00000u) == 0x39000000u || (w & 0xBFE00C00u) == 0x38000000u) {
        return 0;
    }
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

/* 3b. Sound full-CFG live[T] & defs rejection for heads with no stores, exclusives, locks, FP/SIMD, or touched sites in R.
 * Uses a 64-bit register mask (bits 0..30 = x0..x30/w0..w30, bit 31 = sp, bit 32 = nzcv) matching patch_nso.py's spin_rw().
 * Returns 1 iff spin_region() is GUARANTEED to return None; returns 0 conservatively on any unsupported instruction or edge case. */
#define SPIN_BIT_SP   (1ull << 31)
#define SPIN_BIT_NZCV (1ull << 32)
static inline uint64_t spin_bit_zr(uint32_t r) { return r < 31u ? (1ull << r) : 0ull; }
static inline uint64_t spin_bit_sp(uint32_t r) { return r < 31u ? (1ull << r) : SPIN_BIT_SP; }

static inline int spin_in_touched(uint32_t a, const uint32_t *touched, size_t ntouched) {
    size_t lo = 0, hi = ntouched;
    while (lo < hi) {
        size_t m = lo + (hi - lo) / 2;
        if (touched[m] < a) lo = m + 1;
        else if (touched[m] > a) hi = m;
        else return 1;
    }
    return 0;
}

static inline int spin_decode_rw(uint32_t w, uint64_t *out_u, uint64_t *out_d) {
    uint32_t t = w >> 24;
    uint32_t rd = w & 31u, rn = (w >> 5) & 31u, rm = (w >> 16) & 31u;
    if (w == 0xD503201Fu) { *out_u = 0; *out_d = 0; return 1; }                          /* nop */
    if (t >= 0x14u && t <= 0x17u) { *out_u = 0; *out_d = 0; return 1; }                  /* b */
    if (t == 0x54u && !(w & 0x10u)) { *out_u = SPIN_BIT_NZCV; *out_d = 0; return 1; }    /* b.cond */
    if ((t & 0x7Eu) == 0x34u || (t & 0x7Eu) == 0x36u) {                                  /* cbz/cbnz, tbz/tbnz */
        *out_u = spin_bit_zr(rd); *out_d = 0; return 1;
    }
    if ((w & 0x1F000000u) == 0x10000000u) {                                              /* adr, adrp */
        *out_u = 0; *out_d = spin_bit_zr(rd); return 1;
    }
    uint32_t g = w & 0x1F800000u;
    if (g == 0x11000000u) {                                                              /* add/sub/adds/subs imm */
        uint32_t S = (w >> 29) & 1u;
        *out_u = spin_bit_sp(rn);
        *out_d = S ? (spin_bit_zr(rd) | SPIN_BIT_NZCV) : spin_bit_sp(rd);
        return 1;
    }
    if (g == 0x12000000u) {                                                              /* logical imm (and/orr/eor/ands) */
        uint32_t opc = (w >> 29) & 3u;
        *out_u = spin_bit_zr(rn);
        *out_d = (opc == 3u) ? (spin_bit_zr(rd) | SPIN_BIT_NZCV) : spin_bit_sp(rd);
        return 1;
    }
    if ((w & 0x1F200000u) == 0x0B000000u && ((w >> 22) & 3u) != 3u) {                    /* add/sub/adds/subs shifted reg */
        uint32_t S = (w >> 29) & 1u;
        *out_u = spin_bit_zr(rn) | spin_bit_zr(rm);
        *out_d = spin_bit_zr(rd) | (S ? SPIN_BIT_NZCV : 0ull);
        return 1;
    }
    if ((w & 0x1F200000u) == 0x0B200000u && ((w >> 22) & 3u) != 3u) {                    /* add/sub/adds/subs extended reg */
        uint32_t S = (w >> 29) & 1u;
        *out_u = spin_bit_sp(rn) | spin_bit_zr(rm);
        *out_d = S ? (spin_bit_zr(rd) | SPIN_BIT_NZCV) : spin_bit_sp(rd);
        return 1;
    }
    if ((w & 0x1F000000u) == 0x0A000000u) {                                              /* logical shifted reg */
        uint32_t opc = (w >> 29) & 3u;
        *out_u = spin_bit_zr(rn) | spin_bit_zr(rm);
        *out_d = spin_bit_zr(rd) | ((opc == 3u) ? SPIN_BIT_NZCV : 0ull);
        return 1;
    }
    if (g == 0x12800000u) {                                                              /* movz/movn/movk */
        uint32_t opc = (w >> 29) & 3u;
        if (opc == 1u) return 0;
        *out_u = (opc == 3u) ? spin_bit_zr(rd) : 0ull;
        *out_d = spin_bit_zr(rd);
        return 1;
    }
    if (g == 0x13000000u) {                                                              /* sbfm/bfm/ubfm */
        uint32_t opc = (w >> 29) & 3u;
        if (opc == 3u) return 0;
        *out_u = spin_bit_zr(rn) | ((opc == 1u) ? spin_bit_zr(rd) : 0ull);
        *out_d = spin_bit_zr(rd);
        return 1;
    }
    if ((w & 0x7FE00000u) == 0x1B000000u) {                                              /* madd/msub (incl. mul) */
        uint32_t ra = (w >> 10) & 31u;
        *out_u = spin_bit_zr(rn) | spin_bit_zr(rm) | spin_bit_zr(ra);
        *out_d = spin_bit_zr(rd);
        return 1;
    }
    if ((w & 0xFF200000u) == 0x9B200000u && (((w >> 21) & 7u) == 1u || ((w >> 21) & 7u) == 5u)) {
        uint32_t ra = (w >> 10) & 31u;                                                   /* smaddl/smsubl/umaddl/umsubl */
        *out_u = spin_bit_zr(rn) | spin_bit_zr(rm) | spin_bit_zr(ra);
        *out_d = spin_bit_zr(rd);
        return 1;
    }
    if ((w & 0x7FE0FC00u) == 0x1AC00800u || (w & 0x7FE0FC00u) == 0x1AC00C00u ||
        (w & 0x7FE0FC00u) == 0x1AC02000u || (w & 0x7FE0FC00u) == 0x1AC02400u ||
        (w & 0x7FE0FC00u) == 0x1AC02800u || (w & 0x7FE0FC00u) == 0x1AC02C00u) {
        *out_u = spin_bit_zr(rn) | spin_bit_zr(rm);                                      /* udiv/sdiv/lslv/lsrv/asrv/rorv */
        *out_d = spin_bit_zr(rd);
        return 1;
    }
    if ((w & 0x7FE00800u) == 0x1A800000u && ((w >> 12) & 15u) < 14u) {                   /* csel/csinc/csinv/csneg */
        *out_u = spin_bit_zr(rn) | spin_bit_zr(rm) | SPIN_BIT_NZCV;
        *out_d = spin_bit_zr(rd);
        return 1;
    }
    if ((w & 0x1FE00410u) == 0x1A400000u && ((w >> 12) & 15u) < 14u) {                   /* ccmp/ccmn */
        *out_u = spin_bit_zr(rn) | ((w & 0x800u) ? 0ull : spin_bit_zr(rm)) | SPIN_BIT_NZCV;
        *out_d = SPIN_BIT_NZCV;
        return 1;
    }
    /* Non-SIMD integer loads (excluding prfm/prfum: size=11, opc=10) */
    if ((w & 0x3B000000u) == 0x39000000u && ((w >> 22) & 3u) != 0u && !(w & 0x04000000u) &&
        (w & 0xC0C00000u) != 0xC0800000u) {                                              /* ldr* unsigned imm */
        *out_u = spin_bit_sp(rn); *out_d = spin_bit_zr(rd); return 1;
    }
    if ((w & 0x3B200C00u) == 0x38200800u && ((w >> 22) & 3u) != 0u && !(w & 0x04000000u) &&
        (w & 0xC0C00000u) != 0xC0800000u) {                                              /* ldr* reg offset */
        *out_u = spin_bit_sp(rn) | spin_bit_zr(rm); *out_d = spin_bit_zr(rd); return 1;
    }
    if ((w & 0x3B200C00u) == 0x38000000u && ((w >> 22) & 3u) != 0u && !(w & 0x04000000u) &&
        (w & 0xC0C00000u) != 0xC0800000u) {                                              /* ldur* unscaled */
        *out_u = spin_bit_sp(rn); *out_d = spin_bit_zr(rd); return 1;
    }
    if ((w & 0x3B200400u) == 0x38000400u && ((w >> 22) & 3u) != 0u && !(w & 0x04000000u) &&
        (w & 0xC0C00000u) != 0xC0800000u) {                                              /* ldr* pre/post-index */
        *out_u = spin_bit_sp(rn); *out_d = spin_bit_zr(rd) | spin_bit_sp(rn); return 1;
    }
    if ((w & 0x3A400000u) == 0x28400000u && !(w & 0x04000000u)) {                        /* ldp/ldpsw (non-SIMD) */
        uint32_t am = (w >> 23) & 3u, rt2 = (w >> 10) & 31u;
        int wb = (am == 1u || am == 3u);
        *out_u = spin_bit_sp(rn);
        *out_d = spin_bit_zr(rd) | spin_bit_zr(rt2) | (wb ? spin_bit_sp(rn) : 0ull);
        return 1;
    }
    /* SIMD/FP loads: only GPR address regs/writeback affect GPR/sp/nzcv liveness. */
    if ((w & 0x3F400000u) == 0x3D400000u) {                                              /* ldr b/h/s/d/q unsigned imm */
        *out_u = spin_bit_sp(rn); *out_d = 0ull; return 1;
    }
    if ((w & 0x3F600C00u) == 0x3C600800u) {                                              /* ldr b/h/s/d/q reg offset */
        *out_u = spin_bit_sp(rn) | spin_bit_zr(rm); *out_d = 0ull; return 1;
    }
    if ((w & 0x3F600C00u) == 0x3C400000u) {                                              /* ldur b/h/s/d/q unscaled */
        *out_u = spin_bit_sp(rn); *out_d = 0ull; return 1;
    }
    if ((w & 0x3F600400u) == 0x3C400400u) {                                              /* ldr b/h/s/d/q pre/post-index */
        *out_u = spin_bit_sp(rn); *out_d = spin_bit_sp(rn); return 1;
    }
    if ((w & 0x3E400000u) == 0x2C400000u) {                                              /* ldp s/d/q */
        uint32_t am = (w >> 23) & 3u;
        int wb = (am == 1u || am == 3u);
        *out_u = spin_bit_sp(rn);
        *out_d = wb ? spin_bit_sp(rn) : 0ull;
        return 1;
    }
    /* Pure single-source integer data-processing (rbit/rev/clz/cls). */
    if ((w & 0x7FFFE000u) == 0x5AC00000u && ((w >> 10) & 31u) <= 5u) {
        *out_u = spin_bit_zr(rn); *out_d = spin_bit_zr(rd); return 1;
    }
    /* Pure AdvSIMD three-same vector arithmetic (0 GPR operands, verified). */
    if ((w & 0xBF200000u) == 0x0E200000u) {
        *out_u = 0ull; *out_d = 0ull; return 1;
    }
    return 0;
}

static inline int spin_is_stc(uint32_t w) {
    /* Exact match to spin_store(): str/strb/strh/stur/sturb/sturh of w or xzr, no writeback, no index. */
    if ((w & 0xBFC00000u) == 0xB9000000u || (w & 0xBFE00C00u) == 0xB8000000u)
        return !(w & 0x40000000u) || (w & 31u) == 31u;
    return (w & 0xBFC00000u) == 0x39000000u || (w & 0xBFE00C00u) == 0x38000000u;
}

static int spin_reaches_without(uint32_t n, const uint8_t *reach, const uint8_t *is_back,
                                const int16_t *s0, const int16_t *s1, const uint8_t *blocked) {
    uint8_t vis[130];
    memset(vis, 0, n);
    uint32_t stk[132];
    int sp = 0;
    if (!blocked[0]) stk[sp++] = 0;
    while (sp > 0) {
        uint32_t i = stk[--sp];
        if (!reach[i] || blocked[i] || vis[i]) continue;
        vis[i] = 1;
        if (is_back[i]) return 1;
        if (s0[i] >= 0 && !blocked[s0[i]] && !vis[s0[i]] && sp < 130) stk[sp++] = (uint32_t)s0[i];
        if (s1[i] >= 0 && !blocked[s1[i]] && !vis[s1[i]] && sp < 130) stk[sp++] = (uint32_t)s1[i];
    }
    return 0;
}

static int spin_cfg_live_defs(const uint8_t *img, uint64_t text_end, uint32_t T, uint32_t hi,
                              const uint32_t *touched, size_t ntouched) {
    if (hi < T || hi - T > 512u || (uint64_t)hi + 4u > text_end) return 0;
    uint32_t n = ((hi - T) >> 2) + 1u;
    uint8_t reach[130], inR[130], is_back[130], is_stc[130];
    int16_t s0[130], s1[130];
    uint64_t uses[130], defs[130], live[130];
    memset(reach, 0, n);
    memset(inR, 0, n);
    memset(is_back, 0, n);
    memset(is_stc, 0, n);
    uint32_t stk[132];
    int sp = 0, nback = 0, saw_stc = 0;
    stk[sp++] = 0;
    while (sp > 0) {
        uint32_t i = stk[--sp];
        if (reach[i]) continue;
        reach[i] = 1;
        uint32_t a = T + (i << 2);
        if (ntouched && spin_in_touched(a, touched, ntouched)) return 0;
        uint32_t w = rd32(img, a);
        /* Bail out on exclusives/atomics (spin_rmw/spin_lock). */
        if ((w & 0x3F000000u) == 0x08000000u) return 0;
        if (spin_is_stop(w)) { s0[i] = s1[i] = -1; continue; }
        if (spin_is_stc(w)) {
            is_stc[i] = 1; saw_stc = 1;
            int16_t nx = (i + 1u < n) ? (int16_t)(i + 1u) : -1;
            s0[i] = nx; s1[i] = -1;
            if (nx >= 0 && !reach[nx] && sp < 130) stk[sp++] = (uint32_t)nx;
            continue;
        }
        /* Bail out if a non-head ldr/ldrb/ldrh starts a spin_lock('tst') sequence. */
        if (i > 0 && ((w & 0xBFC00000u) == 0xB9400000u || (w & 0xFFC00000u) == 0x39400000u || (w & 0xFFC00000u) == 0x79400000u) &&
            (uint64_t)a + 12u <= text_end) {
            uint32_t w1 = rd32(img, a + 4u), w2 = rd32(img, a + 8u);
            if ((w1 & 0xFF80001Fu) == 0x7100001Fu && (w2 & 0xFF00001Eu) == 0x54000000u &&
                ((int64_t)(a + 8u) + ((((int64_t)((w2 >> 5) & 0x7FFFFu) ^ 0x40000ll) - 0x40000ll) * 4)) == (int64_t)a)
                return 0;
        }
        uint32_t t = w >> 24;
        int64_t d0, d1 = -1;
        if (t >= 0x14u && t <= 0x17u) {
            d0 = (int64_t)a + ((((int64_t)(w & 0x03FFFFFFu) ^ 0x02000000ll) - 0x02000000ll) * 4);
        } else if (t == 0x54u || (t & 0x7Eu) == 0x34u) {
            d0 = (int64_t)a + ((((int64_t)((w >> 5) & 0x7FFFFu) ^ 0x40000ll) - 0x40000ll) * 4);
            d1 = (int64_t)a + 4;
        } else if ((t & 0x7Eu) == 0x36u) {
            d0 = (int64_t)a + ((((int64_t)((w >> 5) & 0x3FFFu) ^ 0x2000ll) - 0x2000ll) * 4);
            d1 = (int64_t)a + 4;
        } else {
            d0 = (int64_t)a + 4;
        }
        int16_t k0 = -1, k1 = -1;
        if (d0 == (int64_t)T || d1 == (int64_t)T) { is_back[i] = 1; nback++; }
        if (d0 >= (int64_t)T && d0 <= (int64_t)hi && !((d0 - (int64_t)T) & 3)) {
            k0 = (int16_t)((d0 - (int64_t)T) >> 2);
            if (!reach[k0] && sp < 130) stk[sp++] = (uint32_t)k0;
        }
        if (d1 >= (int64_t)T && d1 <= (int64_t)hi && !((d1 - (int64_t)T) & 3)) {
            k1 = (int16_t)((d1 - (int64_t)T) >> 2);
            if (!reach[k1] && sp < 130) stk[sp++] = (uint32_t)k1;
        }
        s0[i] = k0; s1[i] = k1;
    }
    if (!nback) return 0;
    /* Backward prune from is_back to compute exact R. */
    sp = 0;
    for (uint32_t i = 0; i < n; i++) {
        if (is_back[i]) { inR[i] = 1; stk[sp++] = i; }
    }
    while (sp > 0) {
        uint32_t cur = stk[--sp];
        for (uint32_t p = 0; p < n; p++) {
            if (reach[p] && !inR[p] && (s0[p] == (int16_t)cur || s1[p] == (int16_t)cur)) {
                inR[p] = 1;
                if (sp < 130) stk[sp++] = p;
            }
        }
    }
    if (!inR[0]) return 0;
    /* If any store node is in R, ensure stores=False cannot form a region on its own before relying on live[T]&defs. */
    if (saw_stc && spin_reaches_without(n, reach, is_back, s0, s1, is_stc)) return 0;
    uint64_t all_defs = 0;
    for (uint32_t i = 0; i < n; i++) {
        if (!inR[i]) continue;
        uint32_t w = rd32(img, T + (i << 2));
        if (is_stc[i]) {
            uses[i] = spin_bit_sp((w >> 5) & 31u) | spin_bit_zr(w & 31u);
            defs[i] = 0ull;
            live[i] = 0ull;
            continue;
        }
        if (!spin_decode_rw(w, &uses[i], &defs[i])) return 0;
        all_defs |= defs[i];
        live[i] = 0;
    }
    if (!all_defs) return 0;
    if (saw_stc) {
        /* If any store in R reads a reg written in R, Python bans those stores and retries.
         * Only reject when banning all varying stores leaves no path to any back-edge. */
        uint8_t vary[130];
        int nvary = 0;
        for (uint32_t i = 0; i < n; i++) {
            vary[i] = (inR[i] && is_stc[i] && (uses[i] & all_defs)) ? 1 : 0;
            nvary += vary[i];
        }
        if (nvary) return !spin_reaches_without(n, reach, is_back, s0, s1, vary);
    }
    int more = 1;
    while (more) {
        more = 0;
        for (int i = (int)n - 1; i >= 0; i--) {
            if (!inR[i]) continue;
            uint64_t out = 0;
            if (s0[i] >= 0 && inR[s0[i]]) out |= live[s0[i]];
            if (s1[i] >= 0 && inR[s1[i]]) out |= live[s1[i]];
            uint64_t nw = uses[i] | (out & ~defs[i]);
            if (nw != live[i]) { live[i] = nw; more = 1; }
        }
    }
    return (live[0] & all_defs) != 0;
}

static int64_t spin_filter_impl(const uint8_t *img, uint64_t text_end,
                                const uint32_t *heads, const uint32_t *his, size_t nheads,
                                const uint64_t *data_starts, const uint64_t *data_ends, size_t ndata,
                                const uint32_t *touched, size_t ntouched, int use_cfg_live,
                                uint8_t *out_keep) {
    if (!img || !out_keep || (nheads && (!heads || !his)) || (ndata && (!data_starts || !data_ends)) || (ntouched && !touched)) return -1;
    int64_t kept = 0;
    for (size_t i = 0; i < nheads; i++) {
        uint32_t T = heads[i], hi = his[i];
        if (in_data_blocks(T, hi, data_starts, data_ends, ndata)) { out_keep[i] = 0; continue; }
        /* Standalone 3- or 4-instruction atomic exclusive retry loops exit past hi (back is always empty). */
        if (hi == T + 12u && (uint64_t)T + 16u <= text_end) {
            uint32_t w0 = rd32(img, T), w1 = rd32(img, T + 4u), w2 = rd32(img, T + 8u), w3 = rd32(img, T + 12u);
            if ((w0 & 0xBFFF7C00u) == 0x885F7C00u &&
                ((w1 & 0x1F800000u) == 0x11000000u || (w1 & 0x1F200000u) == 0x0B000000u) &&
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
        /* Sound CFG live[T] & defs rejection (when caller supplies sorted spin_touched) or prefix fallback. */
        if (use_cfg_live) {
            if (spin_cfg_live_defs(img, text_end, T, hi, touched, ntouched)) { out_keep[i] = 0; continue; }
        } else if (spin_prefix_self_mod(img, T, hi)) {
            out_keep[i] = 0; continue;
        }
        out_keep[i] = 1;
        kept++;
    }
    return kept;
}

/* 3. Fast C filter for spin_cand heads. Sets out_keep[i] = 1 for heads that MUST go through full Python spin_region(),
 *    0 for heads proven to have no spin region. Returns number of kept heads, or -1 on bad input. */
PNS_API int64_t pns_spin_filter(const uint8_t *img, uint64_t text_end,
                                const uint32_t *heads, const uint32_t *his, size_t nheads,
                                const uint64_t *data_starts, const uint64_t *data_ends, size_t ndata,
                                uint8_t *out_keep) {
    return spin_filter_impl(img, text_end, heads, his, nheads, data_starts, data_ends, ndata, NULL, 0, 0, out_keep);
}

PNS_API int64_t pns_spin_filter_ex(const uint8_t *img, uint64_t text_end,
                                   const uint32_t *heads, const uint32_t *his, size_t nheads,
                                   const uint64_t *data_starts, const uint64_t *data_ends, size_t ndata,
                                   const uint32_t *touched, size_t ntouched,
                                   uint8_t *out_keep) {
    return spin_filter_impl(img, text_end, heads, his, nheads, data_starts, data_ends, ndata, touched, ntouched, 1, out_keep);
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

/* 5. Native C implementation of patch_nso.py's pieces(fa, fb): computes safe cut offsets (in bytes from module base)
 *    and far b/bl edges [(site, target)] for huge text ranges lacking unwind entries.
 *    If out_cuts / out_far are NULL, writes only exact counts to *out_ncuts / *out_nfar. Returns 0 on success, -1 on error. */
typedef struct {
    uint64_t site;
    uint64_t target;
} pns_far_t;

PNS_API int pns_pieces(const uint8_t *img, uint64_t fa, uint64_t fb,
                       uint32_t piece_bytes, uint32_t piece_b_bytes,
                       uint64_t *out_cuts, size_t max_cuts,
                       pns_far_t *out_far, size_t max_far,
                       size_t *out_ncuts, size_t *out_nfar) {
    if (!img || fb < fa || !out_ncuts || !out_nfar || !piece_bytes) return -1;
    uint64_t n = (fb - fa) / 4u;
    if (n == 0) { *out_ncuts = 0; *out_nfar = 0; return 0; }
    int32_t *cross = (int32_t *)calloc((size_t)(n + 2u), sizeof(int32_t));
    if (!cross) return -1;
    size_t nfar = 0;
    int64_t pb = (int64_t)piece_b_bytes;
    for (uint64_t i = 0; i < n; i++) {
        uint32_t x = rd32(img, fa + i * 4u);
        uint32_t t = x >> 24;
        int64_t d;
        if ((t == 0x54u && !(x & 0x10u)) || (t & 0x7Eu) == 0x34u) {
            d = (int64_t)((x >> 5) & 0x7FFFFu);
            d -= (d & 0x40000ll) << 1;
        } else if ((t & 0x7Eu) == 0x36u) {
            d = (int64_t)((x >> 5) & 0x3FFFu);
            d -= (d & 0x2000ll) << 1;
        } else if ((t & 0x7Cu) == 0x14u) {
            d = (int64_t)(x & 0x3FFFFFFu);
            d -= (d & 0x2000000ll) << 1;
            int64_t ad = d < 0 ? -d : d;
            if ((t & 0x80u) || 4ll * ad > pb) {
                if (out_far) {
                    if (nfar >= max_far) { free(cross); return -1; }
                    out_far[nfar].site = fa + 4u * i;
                    out_far[nfar].target = (uint64_t)((int64_t)fa + 4ll * ((int64_t)i + d));
                }
                nfar++;
                continue;
            }
        } else {
            continue;
        }
        int64_t a = (int64_t)i, b = a + d;
        int64_t lo = a < b ? a : b;
        int64_t hi = a < b ? b : a;
        if (lo < -1) lo = -1;
        if (hi > (int64_t)n) hi = (int64_t)n;
        cross[(size_t)(lo + 1)]++;
        cross[(size_t)(hi + 1)]--;
    }
    size_t cand_cap = 4096, ncand = 0;
    uint64_t *cand = (uint64_t *)malloc(cand_cap * sizeof(uint64_t));
    if (!cand) { free(cross); return -1; }
    int64_t c = 0;
    uint32_t prev = 0;
    for (uint64_t k = 0; k < n; k++) {
        c += cross[k];
        if (k && c == 0 &&
            ((prev & 0xFFFFFC1Fu) == 0xD65F0000u ||
             (prev & 0xFFFFFC1Fu) == 0xD61F0000u ||
             (prev >> 26) == 0x05u)) {
            if (ncand == cand_cap) {
                size_t nc2 = cand_cap * 2u;
                uint64_t *tmp = (uint64_t *)realloc(cand, nc2 * sizeof(uint64_t));
                if (!tmp) { free(cand); free(cross); return -1; }
                cand = tmp;
                cand_cap = nc2;
            }
            cand[ncand++] = k;
        }
        prev = rd32(img, fa + k * 4u);
    }
    free(cross);
    uint64_t step = (uint64_t)(piece_bytes / 4u);
    size_t ncuts = 0;
    uint64_t s = 0;
    while (s + step < n) {
        uint64_t target = s + step;
        size_t lo = 0, hi = ncand;
        while (lo < hi) {
            size_t m = lo + (hi - lo) / 2;
            if (cand[m] <= target) lo = m + 1;
            else hi = m;
        }
        size_t j;
        if (lo > 0 && cand[lo - 1] > s) j = lo - 1;
        else j = lo;
        if (j >= ncand) break;
        s = cand[j];
        if (out_cuts) {
            if (ncuts >= max_cuts) { free(cand); return -1; }
            out_cuts[ncuts] = s;
        }
        ncuts++;
    }
    free(cand);
    *out_ncuts = ncuts;
    *out_nfar = nfar;
    return 0;
}
