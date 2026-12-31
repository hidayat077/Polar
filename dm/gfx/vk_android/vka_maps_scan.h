// Streaming raw-fd /proc/self/maps scanner (vka_mem.c prot_runs_text and snap_read).
// Plain C, no Vulkan or pthread dependencies: unit-tested directly in dm/host/tests/t_android_place.c.
// Caller supplies the read buffer so vka_maps_scan stays tiny on small (16-64 KiB) guest thread stacks
// while still avoiding stdio FILE* allocation, locking, and 4 KiB fgets() syscall overhead.
#pragma once
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

enum { VKA_MAPS_BUF_SZ = 65536 };

typedef struct {
    uintptr_t lo, hi;
    int prot;   // PROT_READ/PROT_WRITE/PROT_EXEC bitmask, or -1 for unmapped gaps
} vka_maps_run;

typedef ssize_t (*vka_maps_read_fn)(void *ctx, void *dst, size_t cap);

typedef struct {
    int fd;
    int err;
    int eof;
    size_t pos;
    size_t len;
    size_t cap;
    char *buf;
    vka_maps_read_fn read_fn;
    void *ctx;
} vka_maps_scan;

static inline void vka_maps_init_cb(vka_maps_scan *s, char *buf, size_t cap,
                                    vka_maps_read_fn read_fn, void *ctx) {
    s->fd = -1;
    s->err = (!buf || !cap) ? 1 : 0;
    s->eof = 0;
    s->pos = 0;
    s->len = 0;
    s->cap = cap;
    s->buf = buf;
    s->read_fn = read_fn;
    s->ctx = ctx;
}

static inline int vka_maps_open(vka_maps_scan *s, const char *path, char *buf, size_t cap) {
    s->fd = -1;
    s->err = 0;
    s->eof = 0;
    s->pos = 0;
    s->len = 0;
    s->cap = cap;
    s->buf = buf;
    s->read_fn = NULL;
    s->ctx = NULL;
    if (!buf || !cap) { s->err = 1; return 0; }
    s->fd = open(path, O_RDONLY | O_CLOEXEC);
    return s->fd >= 0;
}

static inline void vka_maps_close(vka_maps_scan *s) {
    if (s->fd >= 0) {
        close(s->fd);
        s->fd = -1;
    }
}

static inline int vka_maps_refill(vka_maps_scan *s) {
    size_t rem = s->len - s->pos;
    if (rem && s->pos) memmove(s->buf, s->buf + s->pos, rem);
    s->pos = 0;
    s->len = rem;
    if (s->eof || s->err) return rem > 0;
    while (s->len < s->cap) {
        ssize_t r;
        if (s->read_fn) r = s->read_fn(s->ctx, s->buf + s->len, s->cap - s->len);
        else r = read(s->fd, s->buf + s->len, s->cap - s->len);
        if (r < 0) {
            if (errno == EINTR) continue;
            s->err = 1;
            return 0;
        }
        if (r == 0) {
            s->eof = 1;
            return s->len > 0;
        }
        s->len += (size_t)r;
        // Return once we have at least one newline so callers can stop early at `a >= hi`.
        if (memchr(s->buf, '\n', s->len)) return 1;
    }
    return 1;
}

// Parse one /proc/self/maps line [p, p + n) without assuming NUL termination.
static inline int vka_maps_parse_line(const char *p, size_t n, unsigned long *lo, unsigned long *hi, int *prot) {
    size_t i = 0;
    unsigned long a = 0, b = 0;
    int da = 0, db = 0;
    for (; i < n; i++) {
        unsigned char c = (unsigned char)p[i];
        unsigned d = (unsigned)(c - '0') < 10u ? (unsigned)(c - '0')
                   : (unsigned)((c | 32u) - 'a') < 6u ? (unsigned)((c | 32u) - 'a' + 10u) : 16u;
        if (d >= 16u) break;
        a = (a << 4) | d;
        da = 1;
    }
    if (!da || i >= n || p[i++] != '-') return 0;
    for (; i < n; i++) {
        unsigned char c = (unsigned char)p[i];
        unsigned d = (unsigned)(c - '0') < 10u ? (unsigned)(c - '0')
                   : (unsigned)((c | 32u) - 'a') < 6u ? (unsigned)((c | 32u) - 'a' + 10u) : 16u;
        if (d >= 16u) break;
        b = (b << 4) | d;
        db = 1;
    }
    if (!db || i >= n || (p[i] != ' ' && p[i] != '\t')) return 0;
    while (i < n && (p[i] == ' ' || p[i] == '\t')) i++;
    if (i >= n) return 0;
    int pr = 0;
    for (int k = 0; k < 4 && i < n && p[i] != ' ' && p[i] != '\t' && p[i] != '\n'; k++, i++) {
        if (p[i] == 'r') pr |= PROT_READ;
        else if (p[i] == 'w') pr |= PROT_WRITE;
        else if (p[i] == 'x') pr |= PROT_EXEC;
    }
    *lo = a;
    *hi = b;
    *prot = pr;
    return 1;
}

// Read the next line from the stream. Returns 1 if a line was consumed (*parsed = 1 on valid range/perms),
// or 0 on EOF or read error (check s->err). Handles lines longer than s->cap and mid-line chunk splits.
static inline int vka_maps_next(vka_maps_scan *s, unsigned long *lo, unsigned long *hi, int *prot, int *parsed) {
    *parsed = 0;
    for (;;) {
        size_t avail = s->len - s->pos;
        if (avail) {
            char *nl = (char *)memchr(s->buf + s->pos, '\n', avail);
            if (nl) {
                size_t llen = (size_t)(nl - (s->buf + s->pos));
                *parsed = vka_maps_parse_line(s->buf + s->pos, llen, lo, hi, prot);
                s->pos += llen + 1;
                return 1;
            }
        }
        if (!s->eof && !s->err) {
            if (s->pos > 0 || s->len < s->cap) {
                if (!vka_maps_refill(s)) return 0;
                continue;
            }
            // Single line exceeds s->cap: parse the leading bytes (addresses + perms) and discard the rest.
            *parsed = vka_maps_parse_line(s->buf, s->len, lo, hi, prot);
            s->pos = 0;
            s->len = 0;
            for (;;) {
                ssize_t r;
                if (s->read_fn) r = s->read_fn(s->ctx, s->buf, s->cap);
                else r = read(s->fd, s->buf, s->cap);
                if (r < 0) {
                    if (errno == EINTR) continue;
                    s->err = 1;
                    return 0;
                }
                if (r == 0) {
                    s->eof = 1;
                    return 1;
                }
                char *nl = (char *)memchr(s->buf, '\n', (size_t)r);
                if (nl) {
                    s->pos = (size_t)(nl - s->buf) + 1;
                    s->len = (size_t)r;
                    return 1;
                }
            }
        }
        if (s->err) return 0;
        if (s->pos < s->len) {
            *parsed = vka_maps_parse_line(s->buf + s->pos, s->len - s->pos, lo, hi, prot);
            s->pos = s->len;
            return 1;
        }
        return 0;
    }
}

// Collect merged protection runs covering [lo, hi) from an open vka_maps_scan (filling gaps with prot = -1).
// Returns the number of runs covering all of [lo, hi), or 0 on read error or overflow past max.
static inline int vka_maps_prot_runs_scan(vka_maps_scan *s, uintptr_t lo, uintptr_t hi,
                                          vka_maps_run *out, int max, uint64_t *lines_out) {
    int n = 0;
    uintptr_t at = lo;
    unsigned long a = 0, b = 0;
    int p = 0, parsed = 0;
    while (at < hi && vka_maps_next(s, &a, &b, &p, &parsed)) {
        if (lines_out) (*lines_out)++;
        if (!parsed || b <= at) continue;
        if (a >= hi) break;
        if (a > at) {
            if (n == max) break;
            out[n++] = (vka_maps_run){at, a, -1};
            at = a;
        }
        uintptr_t e = b < hi ? b : hi;
        if (n && out[n - 1].prot == p && out[n - 1].hi == at) out[n - 1].hi = e;
        else {
            if (n == max) break;
            out[n++] = (vka_maps_run){at, e, p};
        }
        at = e;
    }
    if (s->err) return 0;
    if (at < hi && n < max) { out[n++] = (vka_maps_run){at, hi, -1}; at = hi; }
    return at >= hi || (n && out[n - 1].hi == hi) ? n : 0;
}
