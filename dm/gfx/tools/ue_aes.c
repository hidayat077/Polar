/* Polar: libueaes, native C99 AES-256 ECB decryption and Unreal pak key search for dm/gfx/tools/uepak.py.
 * Loaded optionally via ctypes (DM_UE_AES_LIB, or libueaes.so on Android where the APK bundles it).
 * Replaces the pure-Python aes_decrypt_py() loop on Linux/Android (which ran <1 MB/s during UE pak
 * key search and index decryption). Zero external dependencies; releases the GIL; falls back to Python
 * cleanly if absent.
 */
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#if defined(_WIN32)
#define UE_AES_API __declspec(dllexport)
#else
#define UE_AES_API __attribute__((visibility("default")))
#endif

static uint8_t  g_sbox[256];
static uint8_t  g_inv_sbox[256];
static uint32_t g_td0[256], g_td1[256], g_td2[256], g_td3[256];
static volatile int g_ready = 0;

static uint8_t gf_mul(uint8_t a, uint8_t b) {
    uint8_t r = 0;
    while (b) {
        if (b & 1) r ^= a;
        uint8_t hi = (uint8_t)(a & 0x80u);
        a = (uint8_t)(a << 1);
        if (hi) a ^= 0x1bu;
        b >>= 1;
    }
    return r;
}

static uint32_t rotr32(uint32_t v, unsigned n) {
    return (v >> n) | (v << (32u - n));
}

static uint32_t load_be32(const uint8_t *p) {
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}

static void store_be32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v >> 24);
    p[1] = (uint8_t)(v >> 16);
    p[2] = (uint8_t)(v >> 8);
    p[3] = (uint8_t)v;
}

static void init_tables(void) {
    if (__atomic_load_n(&g_ready, __ATOMIC_ACQUIRE)) return;
    uint8_t sbox[256], inv[256];
    for (int x = 0; x < 256; x++) {
        uint8_t y = 0;
        if (x) {
            for (int c = 1; c < 256; c++) {
                if (gf_mul((uint8_t)x, (uint8_t)c) == 1) { y = (uint8_t)c; break; }
            }
        }
        uint8_t s = y;
        for (int i = 1; i < 5; i++) s ^= (uint8_t)((y << i) | (y >> (8 - i)));
        sbox[x] = (uint8_t)(s ^ 0x63u);
        inv[sbox[x]] = (uint8_t)x;
    }
    memcpy(g_sbox, sbox, sizeof sbox);
    memcpy(g_inv_sbox, inv, sizeof inv);
    for (int x = 0; x < 256; x++) {
        uint8_t v = inv[x];
        uint32_t t0 = ((uint32_t)gf_mul(v, 14) << 24) |
                      ((uint32_t)gf_mul(v, 9)  << 16) |
                      ((uint32_t)gf_mul(v, 13) << 8)  |
                      ((uint32_t)gf_mul(v, 11));
        g_td0[x] = t0;
        g_td1[x] = rotr32(t0, 8);
        g_td2[x] = rotr32(t0, 16);
        g_td3[x] = rotr32(t0, 24);
    }
    __atomic_store_n(&g_ready, 1, __ATOMIC_RELEASE);
}

static uint32_t sub_word(uint32_t x) {
    return ((uint32_t)g_sbox[(x >> 24) & 0xffu] << 24) |
           ((uint32_t)g_sbox[(x >> 16) & 0xffu] << 16) |
           ((uint32_t)g_sbox[(x >> 8)  & 0xffu] << 8)  |
           ((uint32_t)g_sbox[x & 0xffu]);
}

/* Equivalent inverse cipher round key schedule for AES-256 (FIPS-197 section 5.3.5). */
static void expand_dec_key(const uint8_t key[32], uint32_t dk[60]) {
    uint32_t w[60];
    for (int i = 0; i < 8; i++) w[i] = load_be32(key + i * 4);
    uint8_t rcon = 1;
    for (int i = 8; i < 60; i++) {
        uint32_t t = w[i - 1];
        if ((i & 7) == 0) {
            t = sub_word((t << 8) | (t >> 24)) ^ ((uint32_t)rcon << 24);
            uint8_t hi = (uint8_t)(rcon & 0x80u);
            rcon = (uint8_t)((rcon << 1) ^ (hi ? 0x1bu : 0));
        } else if ((i & 7) == 4) {
            t = sub_word(t);
        }
        w[i] = w[i - 8] ^ t;
    }
    /* First and last round keys stay as-is; middle 13 rounds go through InvMixColumns via Td(Sbox()). */
    for (int i = 0; i < 4; i++) {
        dk[i] = w[56 + i];
        dk[56 + i] = w[i];
    }
    for (int r = 1; r < 14; r++) {
        int s = (14 - r) * 4;
        int d = r * 4;
        for (int j = 0; j < 4; j++) {
            uint32_t x = w[s + j];
            dk[d + j] = g_td0[g_sbox[(x >> 24) & 0xffu]] ^
                        g_td1[g_sbox[(x >> 16) & 0xffu]] ^
                        g_td2[g_sbox[(x >> 8)  & 0xffu]] ^
                        g_td3[g_sbox[x & 0xffu]];
        }
    }
}

static void decrypt_block(const uint32_t dk[60], const uint8_t in[16], uint8_t out[16]) {
    uint32_t a0 = load_be32(in + 0)  ^ dk[0];
    uint32_t a1 = load_be32(in + 4)  ^ dk[1];
    uint32_t a2 = load_be32(in + 8)  ^ dk[2];
    uint32_t a3 = load_be32(in + 12) ^ dk[3];
    for (int r = 1; r < 14; r++) {
        const uint32_t *rk = dk + r * 4;
        uint32_t b0 = g_td0[a0 >> 24] ^ g_td1[(a3 >> 16) & 0xffu] ^ g_td2[(a2 >> 8) & 0xffu] ^ g_td3[a1 & 0xffu] ^ rk[0];
        uint32_t b1 = g_td0[a1 >> 24] ^ g_td1[(a0 >> 16) & 0xffu] ^ g_td2[(a3 >> 8) & 0xffu] ^ g_td3[a2 & 0xffu] ^ rk[1];
        uint32_t b2 = g_td0[a2 >> 24] ^ g_td1[(a1 >> 16) & 0xffu] ^ g_td2[(a0 >> 8) & 0xffu] ^ g_td3[a3 & 0xffu] ^ rk[2];
        uint32_t b3 = g_td0[a3 >> 24] ^ g_td1[(a2 >> 16) & 0xffu] ^ g_td2[(a1 >> 8) & 0xffu] ^ g_td3[a0 & 0xffu] ^ rk[3];
        a0 = b0; a1 = b1; a2 = b2; a3 = b3;
    }
    const uint32_t *rk = dk + 56;
    store_be32(out + 0,  (((uint32_t)g_inv_sbox[a0 >> 24] << 24) | ((uint32_t)g_inv_sbox[(a3 >> 16) & 0xffu] << 16) |
                          ((uint32_t)g_inv_sbox[(a2 >> 8) & 0xffu] << 8) | (uint32_t)g_inv_sbox[a1 & 0xffu]) ^ rk[0]);
    store_be32(out + 4,  (((uint32_t)g_inv_sbox[a1 >> 24] << 24) | ((uint32_t)g_inv_sbox[(a0 >> 16) & 0xffu] << 16) |
                          ((uint32_t)g_inv_sbox[(a3 >> 8) & 0xffu] << 8) | (uint32_t)g_inv_sbox[a2 & 0xffu]) ^ rk[1]);
    store_be32(out + 8,  (((uint32_t)g_inv_sbox[a2 >> 24] << 24) | ((uint32_t)g_inv_sbox[(a1 >> 16) & 0xffu] << 16) |
                          ((uint32_t)g_inv_sbox[(a0 >> 8) & 0xffu] << 8) | (uint32_t)g_inv_sbox[a3 & 0xffu]) ^ rk[2]);
    store_be32(out + 12, (((uint32_t)g_inv_sbox[a3 >> 24] << 24) | ((uint32_t)g_inv_sbox[(a2 >> 16) & 0xffu] << 16) |
                          ((uint32_t)g_inv_sbox[(a1 >> 8) & 0xffu] << 8) | (uint32_t)g_inv_sbox[a0 & 0xffu]) ^ rk[3]);
}

UE_AES_API int ue_aes256_ecb_decrypt(const uint8_t *key, const uint8_t *in, uint8_t *out, size_t nbytes) {
    if (!key || !in || !out || (nbytes & 15u) != 0) return -1;
    init_tables();
    uint32_t dk[60];
    expand_dec_key(key, dk);
    for (size_t off = 0; off < nbytes; off += 16)
        decrypt_block(dk, in + off, out + off);
    return 0;
}

static int mount_point_ok(const uint8_t d[16]) {
    int32_t n;
    memcpy(&n, d, 4);
    if (n <= 1 || n >= 512) return 0;
    if (d[4] != '.' && d[4] != '/') return 0;
    size_t end = (size_t)(4 + n);
    if (end > 16) end = 16;
    size_t check_end = (size_t)(4 + n - 1);
    if (check_end > 16) check_end = 16;
    for (size_t i = 4; i < check_end; i++) {
        if (d[i] < 0x20u || d[i] >= 0x7fu) return 0;
    }
    if (end - 4 == (size_t)n && d[end - 1] != 0) return 0;
    return 1;
}

/* Match uepak.find_key()'s loop: range(lo, hi - 32, 4), >= 20 distinct bytes, decrypts blk to a mount point FString.
 * Returns the matched byte offset into img, or -1 if none matched.
 */
UE_AES_API int64_t ue_find_key_in_span(const uint8_t *img, size_t lo, size_t hi, const uint8_t *blk, uint8_t *out_key) {
    if (!img || !blk || !out_key || hi <= lo + 32) return -1;
    init_tables();
    size_t limit = hi - 32;
    uint32_t dk[60];
    uint8_t dec[16];
    for (size_t a = lo; a < limit; a += 4) {
        const uint8_t *w = img + a;
        uint64_t bm[4] = {0, 0, 0, 0};
        for (int i = 0; i < 32; i++) {
            uint8_t c = w[i];
            bm[c >> 6] |= 1ull << (c & 63u);
        }
        int distinct = __builtin_popcountll(bm[0]) + __builtin_popcountll(bm[1]) +
                       __builtin_popcountll(bm[2]) + __builtin_popcountll(bm[3]);
        if (distinct < 20) continue;
        expand_dec_key(w, dk);
        decrypt_block(dk, blk, dec);
        if (mount_point_ok(dec)) {
            memcpy(out_key, w, 32);
            return (int64_t)a;
        }
    }
    return -1;
}
