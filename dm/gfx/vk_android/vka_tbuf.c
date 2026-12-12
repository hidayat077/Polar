// Buffer textures (NVN_TEXTURE_TARGET_BUFFER) on the Vulkan replay. On NVN a buffer texture is a typed view of a pool's memory, read through a texture handle; the library's
// binding records say how a shader takes one:
//   - a texel buffer descriptor (UNIFORM_TEXEL_BUFFER, or STORAGE_TEXEL_BUFFER for an image slot): a VkBufferView over the placed guest memory, the segment's own buffer
//     (vka_mem.c), so it reads and writes the memory itself, in GPU order. Views are kept per (buffer, offset, range, format) and made again once a segment's buffer is
//     destroyed (vka_seg_gen); a view that goes is destroyed when the GPU is past the last fence reserved then (vka_after)
//   - a sampled image: the translator reads a 1D fetch it cannot tell from a buffer read as 2D at (x & 0x3FFF, x >> 14) (dm/third_party/ryujinx/README.md, the Mac host's
//     tbuf_as_2d), or as a 1D image. Vulkan cannot sample a buffer through an image descriptor, so the buffer is copied into an image of 16384-texel rows (or a 1D image) on
//     the GPU, from the same guest memory, outside the render pass and between full barriers: at its first use in a frame and again after a GPU write into its memory was
//     recorded since its last copy (vka_tbuf_wrote, from the texture code's write tracking, vka_tex.c gw_add), so it reads what the work before it wrote
// Unreal Engine 5 reads its per-object data in vertex shaders this way (Orbitals: the title screen's one plane read zeros and was never drawn, the background stayed black).
// Not done: a buffer texture bound as a storage image (its writes would have to go back to the memory); it reads and writes nothing (logged)
#include "vka.h"
#include "vka_tbuf_align.h"
#include "vka_tbuf_budget.h"
#include "../nvn/nvn_dirty.h"
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

uint64_t vka_frame(void);
void vka_mem_describe(uint64_t addr, char *out, size_t n);   // (vka_mem.c, diagnostics)
enum { ROW = 16384, NVIEW = 4096, NIMG = 4096, TBUF_HASH_MAX = 65536 };

static pthread_mutex_t g_mu = PTHREAD_MUTEX_INITIALIZER;
static _Atomic uint64_t g_twrote_gen;
static _Atomic uint32_t g_tv_retire_gen;
static _Atomic uint8_t g_fmt_ok[256];   // bit 0: cached, bit 1: uniform texel supported, bit 2: storage texel supported
enum { NTCOPY = 64 };
typedef struct { uint64_t addr, range, wgen; VkFormat fmt; VkBufferView cv; } tcopy_ent;
static tcopy_ent g_tcopy[NTCOPY];
static _Atomic int g_ntcopy;
static uint64_t g_tc_lo, g_tc_hi;
typedef struct { uint32_t id, ver, sgen, rgen; int mode; uint8_t cls; VkBufferView v; } tbm_ent;
static tbm_ent g_tbm[256];
typedef struct { int id, mode; uint8_t dim; uint32_t ver; uint64_t fr, wgen; } tpm_ent;
static tpm_ent g_tpm[256];
static int g_tbuf_mode = 1;

static VkFormat tbuf_view_fmt(VkFormat fmt, uint8_t dim) {
    if (dim & (DMSH_VK_DIM_UINT | DMSH_VK_DIM_SINT)) return fmt;
    switch (fmt) {
    case VK_FORMAT_R32_UINT: case VK_FORMAT_R32_SINT: return VK_FORMAT_R32_SFLOAT;
    case VK_FORMAT_R32G32_UINT: case VK_FORMAT_R32G32_SINT: return VK_FORMAT_R32G32_SFLOAT;
    case VK_FORMAT_R32G32B32A32_UINT: case VK_FORMAT_R32G32B32A32_SINT: return VK_FORMAT_R32G32B32A32_SFLOAT;
    default: return fmt;
    }
}
static inline uint8_t tbuf_dim_cls(uint8_t dim) { return (uint8_t)(dim & (DMSH_VK_DIM_UINT | DMSH_VK_DIM_SINT)); }

static void tbuf_sparse_diag_locked(void);
void vka_tbuf_sub_begin(void) {
    g_tbuf_mode = VKA_ENV("DM_VK_TBUF", 1);
    pthread_mutex_lock(&g_mu);
    atomic_store_explicit(&g_ntcopy, 0, memory_order_release);
    g_tc_lo = g_tc_hi = 0;
    tbuf_sparse_diag_locked();
    pthread_mutex_unlock(&g_mu);
}
uint64_t vka_tbuf_wrote_gen(void) {
    return atomic_load_explicit(&g_twrote_gen, memory_order_acquire);
}
static int tbuf_fmt_ok(VkFormat fmt, int writes) {
    if ((uint32_t)fmt < 256u) {
        uint8_t c = atomic_load_explicit(&g_fmt_ok[(uint32_t)fmt], memory_order_acquire);
        if (c & 1u) return writes ? (c & 4u) != 0 : (c & 2u) != 0;
        VkFormatProperties fp; vk.vkGetPhysicalDeviceFormatProperties(V.pd, fmt, &fp);
        uint8_t nv = 1u
            | ((fp.bufferFeatures & VK_FORMAT_FEATURE_UNIFORM_TEXEL_BUFFER_BIT) ? 2u : 0u)
            | ((fp.bufferFeatures & VK_FORMAT_FEATURE_STORAGE_TEXEL_BUFFER_BIT) ? 4u : 0u);
        atomic_store_explicit(&g_fmt_ok[(uint32_t)fmt], nv, memory_order_release);
        return writes ? (nv & 4u) != 0 : (nv & 2u) != 0;
    }
    VkFormatProperties fp; vk.vkGetPhysicalDeviceFormatProperties(V.pd, fmt, &fp);
    VkFormatFeatureFlags need = writes ? VK_FORMAT_FEATURE_STORAGE_TEXEL_BUFFER_BIT : VK_FORMAT_FEATURE_UNIFORM_TEXEL_BUFFER_BIT;
    return (fp.bufferFeatures & need) != 0;
}

typedef struct { int id, format; uint64_t addr, bytes; uint32_t elems; vka_fmt f; } tb_t;
static int tb_of(int id, tb_t *t) {
    if (!vka_tex_id_buffer(id, &t->addr, &t->elems, &t->format) || !t->elems) return 0;
    if (!vka_fmt_of(t->format, &t->f)) return 0;   // (logged by vka_fmt_of)
    if (t->f.bw != 1 || t->f.bh != 1 || t->f.kind >= 3 || !t->f.bpb) { VRED_ONCE("buffer texture of NVN format %#x: not a plain colour format, not bound", t->format); return 0; }
    t->id = id; t->bytes = (uint64_t)t->elems * t->f.bpb;
    return 1;
}
static int not_placed(const tb_t *t, const char *as) {
    static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) { char seg[400]; vka_mem_describe(t->addr, seg, sizeof seg);
        VRED("buffer texture ID %d (%u elements, format %#x) at %#llx: its %llu bytes are not in placed guest memory, it is not bound as a %s (%s)", t->id, t->elems, t->format,
             (unsigned long long)t->addr, (unsigned long long)t->bytes, as, seg); }
    return 0;
}

// ---------- Texel buffer views ----------
typedef struct { VkBuffer buf; VkDeviceSize off, range; VkFormat fmt; VkBufferView v; uint64_t last; } tview;
static tview g_v[NVIEW]; static int g_nv; static uint32_t g_vgen;
static int16_t g_vhead[NVIEW], g_vnext[NVIEW];   // 1-based slot indices (0 = empty)
static uint32_t view_h(VkBuffer buf, VkDeviceSize off, VkDeviceSize range, VkFormat fmt) {
    uint64_t h = (uint64_t)(uintptr_t)buf ^ (off * 0x9e3779b97f4a7c15ull) ^ (range << 16) ^ (uint64_t)(uint32_t)fmt;
    return (uint32_t)((h * 0x9e3779b97f4a7c15ull) >> 52) & (NVIEW - 1);
}
static void view_unlink(int slot) {
    uint32_t b = view_h(g_v[slot].buf, g_v[slot].off, g_v[slot].range, g_v[slot].fmt);
    for (int16_t *p = &g_vhead[b]; *p; p = &g_vnext[*p - 1]) if (*p == slot + 1) { *p = g_vnext[slot]; g_vnext[slot] = 0; return; }
}
static void view_link(int slot) {
    uint32_t b = view_h(g_v[slot].buf, g_v[slot].off, g_v[slot].range, g_v[slot].fmt);
    g_vnext[slot] = g_vhead[b]; g_vhead[b] = (int16_t)(slot + 1);
}
static void destroy_view(void *a) { vk.vkDestroyBufferView(V.dev, (VkBufferView)a, NULL); }
static void retire_view(VkBufferView v) { if (v) vka_after(vka_fence_last(), destroy_view, (void *)v); }
// DM_VK_TBUF (live; A/B): 1 (default) binds buffer textures as above, 2 leaves the storage texel buffers unbound (shaders read buffer textures but write none), 0 binds none (as before)
static int tbuf_mode(void) { return g_tbuf_mode; }
VkBufferView vka_tbuf_view(int id, int writes, uint8_t dim) {
    int mode = tbuf_mode(); if (!mode || (writes && mode == 2)) return VK_NULL_HANDLE;
    uint32_t ver = 0, sgen = 0, rgen = 0; uint8_t cls = tbuf_dim_cls(dim);
    tbm_ent *bm = NULL;
    if (!writes && mode == 1 && id > 0) {
        ver = vka_tex_id_ver(id);
        sgen = atomic_load_explicit(&vka_seg_gen, memory_order_acquire);
        rgen = atomic_load_explicit(&g_tv_retire_gen, memory_order_acquire);
        bm = &g_tbm[(uint32_t)id & 255u];
        if (bm->id == (uint32_t)id && bm->ver == ver && bm->sgen == sgen && bm->rgen == rgen && bm->mode == mode && bm->cls == cls && bm->v) {
            return bm->v;
        }
    }
    tb_t t; if (!tb_of(id, &t)) return VK_NULL_HANDLE;
    uint64_t max = V.props.limits.maxTexelBufferElements, n = t.elems < max ? t.elems : max;
    if (n < t.elems) { static _Atomic int k; if (atomic_fetch_add(&k, 1) < 4) VRED("buffer texture ID %d: %u elements, the device's texel buffers hold %llu: the rest reads as zero", id, t.elems, (unsigned long long)max); }
    VkDeviceSize range = (VkDeviceSize)n * t.f.bpb, off = 0; VkBuffer buf = VK_NULL_HANDLE;
    if (vka_addr_run(t.addr, range, &buf, &off) < range) { not_placed(&t, "texel buffer"); return VK_NULL_HANDLE; }
    VkFormat fmt = tbuf_view_fmt(t.f.vk, dim);   // (an sRGB format's raw twin: a texel buffer has no sRGB decode; integer buffers in float slots take their float twin)
    if (!tbuf_fmt_ok(fmt, writes)) {
        static _Atomic int k; if (atomic_fetch_add(&k, 1) < 8)
            VRED("buffer texture ID %d: VkFormat %d is not a %s texel buffer format on this device: not bound", id, fmt, writes ? "storage" : "uniform");
        return VK_NULL_HANDLE;
    }
    VkDeviceSize al = V.props.limits.minTexelBufferOffsetAlignment;
    if (al > 1 && off % al) {
        // A view must start at a multiple of the device's alignment, which NVN does not require of a buffer texture's pool offset. A read-only one small enough to
        // snapshot is copied into aligned scratch (host visible and coherent, so no copy is recorded and this works with a render pass open); its bytes are those the
        // CPU wrote before this draw, as with the Metal tbuf_shadow. A write through a copied view could not go back to guest memory, so it stays unbound.
        if (vka_tbuf_copy(writes, range, off, (uint32_t)al)) {
            uint64_t wgen = atomic_load_explicit(&g_twrote_gen, memory_order_acquire);
            int nt = atomic_load_explicit(&g_ntcopy, memory_order_acquire);
            for (int i = 0; i < nt; i++) {
                if (g_tcopy[i].range == range && g_tcopy[i].addr == t.addr && g_tcopy[i].fmt == fmt && g_tcopy[i].wgen == wgen && g_tcopy[i].cv) {
                    return g_tcopy[i].cv;
                }
            }
            vka_span sp;
            if (vka_scratch(range, al > 16 ? al : 16, &sp) &&
                (vka_tex_gw_read(t.addr, range, sp.ptr) || vka_cpu_read(t.addr, sp.ptr, (size_t)range))) {
                VkBufferViewCreateInfo si = {VK_STRUCTURE_TYPE_BUFFER_VIEW_CREATE_INFO, .buffer = sp.buf, .format = fmt, .offset = sp.off, .range = range};
                VkBufferView cv = VK_NULL_HANDLE;
                if (!vk.vkCreateBufferView(V.dev, &si, NULL, &cv)) {
                    vka_after(vka_fence_last() + 1, destroy_view, (void *)(uintptr_t)cv);
                    pthread_mutex_lock(&g_mu);
                    int ntc = atomic_load_explicit(&g_ntcopy, memory_order_relaxed);
                    static int rr;
                    int slot = ntc < NTCOPY ? ntc : (rr++ & (NTCOPY - 1));
                    g_tcopy[slot] = (tcopy_ent){t.addr, (uint64_t)range, atomic_load_explicit(&g_twrote_gen, memory_order_acquire), fmt, cv};
                    if (ntc < NTCOPY) atomic_store_explicit(&g_ntcopy, ntc + 1, memory_order_release);
                    uint64_t hi = t.addr + (uint64_t)range;
                    if (!g_tc_hi || t.addr < g_tc_lo) g_tc_lo = t.addr;
                    if (hi > g_tc_hi) g_tc_hi = hi;
                    pthread_mutex_unlock(&g_mu);
                    return cv;
                }
            }
        }
        static _Atomic int k; if (atomic_fetch_add(&k, 1) < 8)
            VRED("buffer texture ID %d at %#llx: offset %#llx in its segment is not a multiple of the device's texel buffer alignment %llu: not bound", id, (unsigned long long)t.addr, (unsigned long long)off, (unsigned long long)al);
        return VK_NULL_HANDLE;
    }
    if (writes) vka_tex_gw_opaque(t.addr, range);   // the shader may store into the memory: images over it are uploaded again (vka_tex.c)
    uint64_t now = vka_frame();
    pthread_mutex_lock(&g_mu);
    uint32_t gen = atomic_load(&vka_seg_gen);
    if (gen != g_vgen) {
        for (int i = 0; i < g_nv; i++) retire_view(g_v[i].v);
        g_nv = 0; memset(g_vhead, 0, sizeof g_vhead); g_vgen = gen;
        atomic_fetch_add_explicit(&g_tv_retire_gen, 1, memory_order_release);
    }
    for (int i = g_vhead[view_h(buf, off, range, fmt)]; i; i = g_vnext[i - 1]) {
        tview *tv = &g_v[i - 1];
        if (tv->buf == buf && tv->off == off && tv->range == range && tv->fmt == fmt) {
            tv->last = now; VkBufferView v = tv->v;
            uint32_t rg = atomic_load_explicit(&g_tv_retire_gen, memory_order_acquire);
            pthread_mutex_unlock(&g_mu);
            if (bm && v && gen == sgen) *bm = (tbm_ent){(uint32_t)id, ver, sgen, rg, mode, cls, v};
            return v;
        }
    }
    VkBufferViewCreateInfo ci = {VK_STRUCTURE_TYPE_BUFFER_VIEW_CREATE_INFO, .buffer = buf, .format = fmt, .offset = off, .range = range};
    VkBufferView v = VK_NULL_HANDLE; VkResult r = vk.vkCreateBufferView(V.dev, &ci, NULL, &v);
    if (r) { pthread_mutex_unlock(&g_mu); static _Atomic int k; if (atomic_fetch_add(&k, 1) < 8) VRED("buffer texture ID %d: vkCreateBufferView (VkFormat %d, %llu bytes) failed (%d): not bound", id, fmt, (unsigned long long)range, r); return VK_NULL_HANDLE; }
    int slot = g_nv < NVIEW ? g_nv++ : 0;
    if (slot == 0 && g_nv == NVIEW) {
        for (int i = 1; i < NVIEW; i++) if (g_v[i].last < g_v[slot].last) slot = i;
        view_unlink(slot); retire_view(g_v[slot].v);
        atomic_fetch_add_explicit(&g_tv_retire_gen, 1, memory_order_release);
    }
    g_v[slot] = (tview){buf, off, range, fmt, v, now};
    view_link(slot);
    static int noted; if (!noted++) VLOG("buffer textures: bound as texel buffers over guest memory (first: texture ID %d, %u elements, VkFormat %d)", id, t.elems, fmt);
    uint32_t rg = atomic_load_explicit(&g_tv_retire_gen, memory_order_acquire);
    pthread_mutex_unlock(&g_mu);
    if (bm && v && gen == sgen) *bm = (tbm_ent){(uint32_t)id, ver, sgen, rg, mode, cls, v};
    return v;
}

// ---------- Images of buffer textures ----------
typedef struct { uint64_t addr, bytes, last, copied_frame, hash, last_copied, srefreshes, dirty_stamp; uint32_t elems, w, h, last_nruns; int id, format, is2d, laid, dirty, hash_ok, sparse, need_clear; VkFormat vfmt; VkImage img; VkDeviceMemory mem; VkImageView v; uint64_t serial, alloc_bytes; } timg;
static timg g_i[NIMG]; static _Atomic int g_ni, g_nsparse;
static _Atomic uint64_t g_timg_serial = 1;      // next timg serial (tagged with the top bit when made: never a vka_img serial in the bindless slot record)
static _Atomic uint64_t g_tbuf_cached_bytes;    // timg bytes live in g_i (drops at eviction enqueue, before the GPU fence: the budget loop must not over-evict)
static _Atomic uint64_t g_tbuf_live_bytes;      // timg bytes whose VkDeviceMemory is allocated (drops in destroy_img)
static _Atomic int g_tbuf_live_n;
uint64_t vka_tbuf_bytes(int *n) { if (n) *n = atomic_load_explicit(&g_tbuf_live_n, memory_order_relaxed); return atomic_load_explicit(&g_tbuf_live_bytes, memory_order_relaxed); }
static uint64_t g_tb_phys_alias, g_tb_last_fr;
static void tbuf_sparse_diag_locked(void) {
    static int on = -1; if (on < 0) on = VKA_ENV("DM_VK_VPOOL_DIAG", 0) != 0;
    if (!on || !atomic_load_explicit(&g_nsparse, memory_order_relaxed)) return;
    uint64_t fr = vka_frame();
    if (!g_tb_last_fr) { g_tb_last_fr = fr ? fr : 1; return; }
    if (fr < g_tb_last_fr + 300) return;
    g_tb_last_fr = fr;
    int ni = atomic_load_explicit(&g_ni, memory_order_relaxed);
    for (int i = 0; i < ni; i++) if (g_i[i].sparse)
        VLOG("tbuf sparse diag (f%llu): ID %d addr=%#llx refreshes=%llu last_runs=%u mapped=%.1f/%.1f MiB phys_alias_writes=%llu",
             (unsigned long long)fr, g_i[i].id, (unsigned long long)g_i[i].addr, (unsigned long long)g_i[i].srefreshes,
             g_i[i].last_nruns, g_i[i].last_copied / 1048576.0, g_i[i].bytes / 1048576.0, (unsigned long long)g_tb_phys_alias);
    g_tb_phys_alias = 0;
}
static int16_t g_ihead[NIMG], g_inext[NIMG];   // 1-based slot indices (0 = empty)
static uint64_t g_i_lo, g_i_hi;                // address span of cached images, for fast rejection in vka_tbuf_wrote
static uint32_t img_h(uint64_t addr, uint32_t elems, int format, int is2d, VkFormat vfmt) {
    uint64_t h = addr ^ ((uint64_t)elems << 32) ^ ((uint64_t)(uint32_t)format << 1) ^ (uint64_t)(is2d != 0) ^ ((uint64_t)(uint32_t)vfmt << 17);
    return (uint32_t)((h * 0x9e3779b97f4a7c15ull) >> 52) & (NIMG - 1);
}
static void img_unlink(int slot) {
    uint32_t b = img_h(g_i[slot].addr, g_i[slot].elems, g_i[slot].format, g_i[slot].is2d, g_i[slot].vfmt);
    for (int16_t *p = &g_ihead[b]; *p; p = &g_inext[*p - 1]) if (*p == slot + 1) { *p = g_inext[slot]; g_inext[slot] = 0; return; }
}
static void img_link(int slot) {
    uint32_t b = img_h(g_i[slot].addr, g_i[slot].elems, g_i[slot].format, g_i[slot].is2d, g_i[slot].vfmt);
    g_inext[slot] = g_ihead[b]; g_ihead[b] = (int16_t)(slot + 1);
    uint64_t lo = g_i[slot].addr, hi = lo + g_i[slot].bytes;
    if (!g_i_hi || lo < g_i_lo) g_i_lo = lo;
    if (hi > g_i_hi) g_i_hi = hi;
}
// Hash of guest bytes [addr, addr + bytes) as the GPU sees them (vka_tex_gw_read). Must be called WITHOUT g_mu held (vka_tex_gw_read locks g_tmu, and gw_add calls vka_tbuf_wrote under g_tmu).
static int tbuf_hash(uint64_t addr, uint64_t bytes, uint64_t *out) {
    if (!bytes || bytes > TBUF_HASH_MAX) return 0;
    static _Thread_local uint8_t tmp[TBUF_HASH_MAX];
    if (!vka_tex_gw_read(addr, bytes, tmp)) return 0;
    uint64_t h = 0x9e3779b97f4a7c15ull ^ bytes, w;
    size_t i = 0;
    for (; i + 8 <= bytes; i += 8) { memcpy(&w, tmp + i, 8); h ^= w * 0x87c37b91114253d5ull; h = ((h << 31) | (h >> 33)) * 0x4cf5ad432745937full; }
    if (i < bytes) { w = 0; memcpy(&w, tmp + i, (size_t)(bytes - i)); h ^= w * 0x87c37b91114253d5ull; h = ((h << 31) | (h >> 33)) * 0x4cf5ad432745937full; }
    *out = h;
    return 1;
}
void vka_tbuf_wrote(uint64_t addr, uint64_t n) {
    int ni = atomic_load_explicit(&g_ni, memory_order_relaxed);
    int ntc = atomic_load_explicit(&g_ntcopy, memory_order_relaxed);
    if (!ni && !ntc) return;
    pthread_mutex_lock(&g_mu);
    int hit = 0;
    if (g_i_hi && addr < g_i_hi && g_i_lo < addr + n) {
        ni = atomic_load_explicit(&g_ni, memory_order_relaxed);
        for (int i = 0; i < ni; i++) if (addr < g_i[i].addr + g_i[i].bytes && g_i[i].addr < addr + n) { g_i[i].dirty = 1; g_i[i].hash_ok = 0; hit = 1; }
    }
    if (atomic_load_explicit(&g_nsparse, memory_order_relaxed)) {
        ni = atomic_load_explicit(&g_ni, memory_order_relaxed);
        for (int i = 0; i < ni; i++) if (g_i[i].sparse && !(addr < g_i[i].addr + g_i[i].bytes && g_i[i].addr < addr + n)) {
            if (vka_vmap_overlaps_phys(addr, n, g_i[i].addr, g_i[i].addr + g_i[i].bytes)) {
                g_i[i].dirty = 1; g_i[i].hash_ok = 0; hit = 1; g_tb_phys_alias++;
            }
        }
    }
    if (g_tc_hi && addr < g_tc_hi && g_tc_lo < addr + n) {
        ntc = atomic_load_explicit(&g_ntcopy, memory_order_relaxed);
        for (int i = 0; i < ntc; i++) if (g_tcopy[i].range && addr < g_tcopy[i].addr + g_tcopy[i].range && g_tcopy[i].addr < addr + n) { g_tcopy[i].range = 0; hit = 1; }
    }
    if (hit) atomic_fetch_add_explicit(&g_twrote_gen, 1, memory_order_release);
    pthread_mutex_unlock(&g_mu);
}
void vka_tbuf_vmap(uint64_t addr, uint64_t n, int unmap) {
    if (!n) return;
    int ni = atomic_load_explicit(&g_ni, memory_order_relaxed);
    if (!ni) return;
    pthread_mutex_lock(&g_mu);
    int hit = 0;
    if (g_i_hi && addr < g_i_hi && g_i_lo < addr + n) {
        ni = atomic_load_explicit(&g_ni, memory_order_relaxed);
        for (int i = 0; i < ni; i++) if (addr < g_i[i].addr + g_i[i].bytes && g_i[i].addr < addr + n) {
            g_i[i].dirty = 1; g_i[i].hash_ok = 0;
            if (unmap) g_i[i].need_clear = 1;
            hit = 1;
        }
    }
    if (hit) atomic_fetch_add_explicit(&g_twrote_gen, 1, memory_order_release);
    pthread_mutex_unlock(&g_mu);
}
static void destroy_img(void *a) {
    timg *x = a;
    if (x->v) vk.vkDestroyImageView(V.dev, x->v, NULL);
    if (x->img) vk.vkDestroyImage(V.dev, x->img, NULL);
    if (x->mem) vk.vkFreeMemory(V.dev, x->mem, NULL);
    if (x->alloc_bytes) { atomic_fetch_sub_explicit(&g_tbuf_live_bytes, x->alloc_bytes, memory_order_relaxed); atomic_fetch_sub_explicit(&g_tbuf_live_n, 1, memory_order_relaxed); }   // (a make that failed keeps alloc_bytes 0: its counters were never added)
    free(x);
}
// Two-phase retirement (the bindless slots in vka_tex.c may still name an evicted timg's view, and only vka_tex.c may
// null them, under g_tmu, which is never held with g_mu): eviction unlinks the timg and queues a copy here; the next
// vka_tex_prepare takes the queue, nulls the slots, and only then finishes it (destroy after the next fence, +1).
static vka_tbuf_retire *g_retire; static int g_retire_n, g_retire_cap;   // (under g_mu; payload: a malloc'd timg copy)
static int tbuf_evict_locked(int slot) {   // (g_mu held): move g_i[slot] to the retire queue and clear the slot; 0 = could not (kept)
    if (g_retire_n == g_retire_cap) {
        int nc = g_retire_cap ? g_retire_cap * 2 : 16;
        vka_tbuf_retire *np = realloc(g_retire, (size_t)nc * sizeof *np);
        if (!np) return 0;   // (kept: destroying a view a bindless slot may name would be a use-after-free; leaking the slot is not an option either)
        g_retire = np; g_retire_cap = nc;
    }
    timg *c = malloc(sizeof *c); if (!c) return 0;
    *c = g_i[slot];
    img_unlink(slot);
    if (c->alloc_bytes) atomic_fetch_sub_explicit(&g_tbuf_cached_bytes, c->alloc_bytes, memory_order_relaxed);   // (the budget stops over-evicting before the fence)
    if (c->sparse) atomic_fetch_sub_explicit(&g_nsparse, 1, memory_order_relaxed);   // (vka_tbuf_wrote stops scanning for sparse physical aliases once none are left)
    g_retire[g_retire_n++] = (vka_tbuf_retire){c->v, c->serial, c};
    atomic_fetch_add_explicit(&g_twrote_gen, 1, memory_order_release);   // (both memos key on it — vka_tbuf_pending's g_tpm and stage_writes' write memo: neither may serve the retired view)
    memset(&g_i[slot], 0, sizeof g_i[slot]);
    return 1;
}
static void tbuf_span_locked(void) {   // (g_mu held): recompute g_i_lo/g_i_hi over the live entries (img_link only ever widens them)
    int ni = atomic_load_explicit(&g_ni, memory_order_relaxed);
    uint64_t lo = 0, hi = 0;
    for (int i = 0; i < ni; i++) {
        if (!g_i[i].img) continue;
        uint64_t a = g_i[i].addr, b = a + g_i[i].bytes;
        if (!hi || a < lo) lo = a;
        if (b > hi) hi = b;
    }
    g_i_lo = lo; g_i_hi = hi;
}
static uint64_t g_pick_last[NIMG], g_pick_bytes[NIMG];   // (under g_mu: scratch arrays for vktb_pick_victim)
static int tbuf_pick_locked(uint64_t cur_frame, int allow_ws) {   // (g_mu held)
    int ni = atomic_load_explicit(&g_ni, memory_order_relaxed);
    for (int i = 0; i < ni; i++) { g_pick_last[i] = g_i[i].last; g_pick_bytes[i] = g_i[i].alloc_bytes; }
    return vktb_pick_victim(g_pick_last, g_pick_bytes, ni, cur_frame, allow_ws);
}
static void tbuf_evict_until_locked(uint64_t cur_frame, int allow_ws, uint64_t target) {   // (g_mu held)
    int evicted = 0;
    while (atomic_load_explicit(&g_tbuf_cached_bytes, memory_order_relaxed) > target) {
        int s = tbuf_pick_locked(cur_frame, allow_ws);
        if (s < 0 || !tbuf_evict_locked(s)) break;
        evicted = 1;
    }
    if (evicted) tbuf_span_locked();
}
static uint64_t g_tbuf_mem_total; static int g_tbuf_mem_known;   // (under g_mu: MemTotal, read once)
static uint64_t tbuf_budget_locked(void) {   // (g_mu held)
    if (!g_tbuf_mem_known) {
        g_tbuf_mem_known = 1;
        FILE *f = fopen("/proc/meminfo", "r");
        if (f) { char line[128]; while (fgets(line, sizeof line, f)) if (!strncmp(line, "MemTotal:", 9)) { g_tbuf_mem_total = strtoull(line + 9, NULL, 10) << 10; break; } fclose(f); }
    }
    return vktb_budget_bytes(g_tbuf_mem_total);
}
void vka_tbuf_prune_idle(uint64_t cur_frame, int urgent) {
    pthread_mutex_lock(&g_mu);
    uint64_t budget = tbuf_budget_locked();
    tbuf_evict_until_locked(cur_frame, 0, urgent ? 0 : budget);   // (idle only: the working set stays, as the image cache's policy keeps it)
    pthread_mutex_unlock(&g_mu);
}
int vka_tbuf_take_retired(vka_tbuf_retire **out) {
    if (!out) return 0;
    pthread_mutex_lock(&g_mu);
    *out = g_retire; int n = g_retire_n;
    g_retire = NULL; g_retire_n = g_retire_cap = 0;
    pthread_mutex_unlock(&g_mu);
    return n;
}
void vka_tbuf_finish_retired(vka_tbuf_retire *list, int n) {
    if (!list) return;
    for (int i = 0; i < n; i++) if (list[i].payload) vka_after(vka_fence_last() + 1, destroy_img, list[i].payload);   // (+1: the submission being recorded at finish time may still name the view)
    free(list);
}
// The image shapes a buffer texture can be read as: 2D (rows of ROW texels) or 1D, no array, multisample or depth compare
static int shape(uint8_t dim, int *is2d) {
    if (dim & (DMSH_VK_DIM_ARRAY | DMSH_VK_DIM_MS | DMSH_VK_DIM_DEPTH)) return 0;
    int d = dim & DMSH_VK_DIM_MASK;
    if (d == 0 || d == 1) { *is2d = d == 1; return 1; }
    return 0;
}
static timg *img_find(const tb_t *t, int is2d, VkFormat vfmt) {   // (g_mu held)
    for (int i = g_ihead[img_h(t->addr, t->elems, t->format, is2d, vfmt)]; i; i = g_inext[i - 1]) {
        timg *x = &g_i[i - 1];
        if (x->addr == t->addr && x->elems == t->elems && x->format == t->format && x->is2d == is2d && x->vfmt == vfmt) return x;
    }
    return NULL;
}
static timg *img_make(const tb_t *t, int is2d, VkFormat vfmt) {   // (g_mu held)
    uint32_t w, h;
    if (is2d) {
        w = t->elems < ROW ? t->elems : ROW; h = (t->elems + ROW - 1) / ROW;
        if (w > V.props.limits.maxImageDimension2D || h > V.props.limits.maxImageDimension2D) { VRED_ONCE("buffer texture of %u elements read as 2D rows of %d: larger than the device's 2D images, not bound", t->elems, ROW); return NULL; }
    } else {
        w = t->elems; h = 1;
        if (w > V.props.limits.maxImageDimension1D) { w = V.props.limits.maxImageDimension1D; VRED_ONCE("buffer texture of %u elements read as a 1D image: only its first %u (the device's 1D images)", t->elems, w); }
    }
    // Evict idle copies before allocating when the new one would pass the byte budget, and pick the slot first
    // (an empty one, else the next fresh one, else — the cache full — a victim any age, retired before allocating).
    uint64_t cur = vka_frame() + 1, budget = tbuf_budget_locked(), est = (uint64_t)w * h * t->f.bpb;
    if (atomic_load_explicit(&g_tbuf_cached_bytes, memory_order_relaxed) + est > budget) tbuf_evict_until_locked(cur, 0, budget >= est ? budget - est : 0);
    int ni = atomic_load_explicit(&g_ni, memory_order_relaxed);
    int slot = -1, fresh = 0;
    for (int i = 0; i < ni; i++) if (!g_i[i].img && !g_i[i].alloc_bytes) { slot = i; break; }   // a slot an eviction emptied
    if (slot < 0 && ni < NIMG) { slot = ni; fresh = 1; }
    if (slot < 0) {
        int v = tbuf_pick_locked(cur, 1);
        if (v < 0 || !tbuf_evict_locked(v)) return NULL;   // (no slot to take: the caller leaves it unbound this submission)
        tbuf_span_locked();
        slot = v;
    }
    VkImageCreateInfo ci = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .flags = t->f.vk != vfmt ? VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT : 0, .imageType = is2d ? VK_IMAGE_TYPE_2D : VK_IMAGE_TYPE_1D,
                            .format = t->f.vk, .extent = {w, h, 1}, .mipLevels = 1, .arrayLayers = 1, .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_OPTIMAL,
                            .usage = VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT, .sharingMode = VK_SHARING_MODE_EXCLUSIVE, .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED};
    timg x = {t->addr, t->bytes, 0, 0, 0, 0, 0, 0, t->elems, w, h, 0, t->id, t->format, is2d, 0, 1, 0, 0, 0, vfmt, VK_NULL_HANDLE, VK_NULL_HANDLE, VK_NULL_HANDLE, 0, 0};
    uint64_t alloc_size = 0;
    VkResult r = vk.vkCreateImage(V.dev, &ci, NULL, &x.img);
    if (!r) {
        VkMemoryRequirements mr; vk.vkGetImageMemoryRequirements(V.dev, x.img, &mr); alloc_size = mr.size;
        uint32_t ty = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0); if (ty == UINT32_MAX) ty = vka_mem_type(mr.memoryTypeBits, 0, 0);
        VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = ty};
        r = ty == UINT32_MAX ? VK_ERROR_OUT_OF_DEVICE_MEMORY : vk.vkAllocateMemory(V.dev, &ai, NULL, &x.mem);
        if (!r) r = vk.vkBindImageMemory(V.dev, x.img, x.mem, 0);
    }
    if (!r) {
        VkImageViewCreateInfo vi = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = x.img, .viewType = is2d ? VK_IMAGE_VIEW_TYPE_2D : VK_IMAGE_VIEW_TYPE_1D, .format = vfmt,
                                    .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
        r = vk.vkCreateImageView(V.dev, &vi, NULL, &x.v);
    }
    if (r) {
        if (r == VK_ERROR_OUT_OF_DEVICE_MEMORY) { vka_tex_oom_need(alloc_size); tbuf_evict_until_locked(cur, 0, 0); }   // (vka_tex_oom_need is atomic only: no lock nested under g_mu; the idle copies go to the retire queue, their memory back after the slots are nulled and the fence passes)
        static _Atomic int k; if (atomic_fetch_add(&k, 1) < 8) VRED("buffer texture ID %d (%u elements, VkFormat %d): its %s image %ux%u could not be made (%d): not bound", t->id, t->elems, t->f.vk, is2d ? "2D" : "1D", w, h, r);
        if (x.v) vk.vkDestroyImageView(V.dev, x.v, NULL);   // (directly, no malloc'd copy: an OOM here must not leak the partial handles if malloc fails too; alloc_bytes is still 0, the live counters were never added)
        if (x.img) vk.vkDestroyImage(V.dev, x.img, NULL);
        if (x.mem) vk.vkFreeMemory(V.dev, x.mem, NULL);
        return NULL;
    }
    x.serial = (1ULL << 63) | atomic_fetch_add_explicit(&g_timg_serial, 1, memory_order_relaxed);
    x.alloc_bytes = alloc_size;
    if (fresh) atomic_store_explicit(&g_ni, ni + 1, memory_order_release);
    g_i[slot] = x;
    img_link(slot);
    atomic_fetch_add_explicit(&g_tbuf_cached_bytes, alloc_size, memory_order_relaxed);
    atomic_fetch_add_explicit(&g_tbuf_live_bytes, alloc_size, memory_order_relaxed);
    atomic_fetch_add_explicit(&g_tbuf_live_n, 1, memory_order_relaxed);
    vka_mem_grew(alloc_size);   // (its stats reads are the lock-free *_nolock atomics/plain reads and vka_tbuf_bytes: it takes neither g_mu nor g_tmu)
    return &g_i[slot];
}
int vka_tbuf_pending(int id, uint8_t dim) {
    if (!vka_tex_id_is_buffer(id)) return 0;
    int mode = tbuf_mode();
    if (!mode) return 0;
    uint32_t ver = vka_tex_id_ver(id);
    uint64_t fr = vka_frame() + 1, wgen = atomic_load_explicit(&g_twrote_gen, memory_order_acquire);   // (+1: never 0, so frame 0 copies are distinguished from uncopied)
    tpm_ent *pm = &g_tpm[((uint32_t)id * 7u + dim) & 255u];
    if (pm->id == id && pm->dim == dim && pm->mode == mode && pm->ver == ver && pm->fr == fr && pm->wgen == wgen) return 0;
    tb_t t; int is2d;
    if (!shape(dim, &is2d) || !tb_of(id, &t)) return 0;
    VkFormat vfmt = tbuf_view_fmt(t.f.view, dim);
    pthread_mutex_lock(&g_mu);
    timg *x = img_find(&t, is2d, vfmt);
    if (!x) { pthread_mutex_unlock(&g_mu); return 1; }
    if ((x->copied_frame == fr || (x->sparse && x->copied_frame)) && !x->dirty) {
        if (x->sparse && x->copied_frame != fr) {
            uint64_t dnow = nvn_dirty_now(), dstamp = x->dirty_stamp;
            if (dstamp && dnow != dstamp) {
                pthread_mutex_unlock(&g_mu);
                if (vka_vmap_any_dirty(t.addr, t.addr + t.bytes, dstamp)) return 1;
                pthread_mutex_lock(&g_mu);
                x = img_find(&t, is2d, vfmt);
                if (!x || x->dirty) { pthread_mutex_unlock(&g_mu); return 1; }
                if (x->dirty_stamp == dstamp) x->dirty_stamp = dnow;
            }
            x->copied_frame = fr;
        }
        x->last = fr;   // (a hit is a use: stage_writes may serve its write memo and skip vka_tbuf_image_view, which also stamps last — without this an active sparse copy looks idle to the prune)
        pthread_mutex_unlock(&g_mu);
        *pm = (tpm_ent){id, mode, dim, ver, fr, wgen};
        return 0;
    }
    int can_hash = !x->dirty && x->laid && x->hash_ok && t.bytes <= TBUF_HASH_MAX && VKA_ENV("DM_VK_TBUF_HASH", 1);
    uint64_t old_hash = x->hash;
    pthread_mutex_unlock(&g_mu);
    if (can_hash) {   // skip the per-frame GPU copy and render-pass break when neither CPU nor GPU changed the buffer's bytes
        uint64_t h = 0;
        if (tbuf_hash(t.addr, t.bytes, &h) && h == old_hash) {
            pthread_mutex_lock(&g_mu);
            x = img_find(&t, is2d, vfmt);
            if (x && !x->dirty && x->hash_ok && x->hash == old_hash) {
                x->copied_frame = fr; x->last = fr;
                pthread_mutex_unlock(&g_mu);
                *pm = (tpm_ent){id, mode, dim, ver, fr, wgen};
                return 0;
            }
            pthread_mutex_unlock(&g_mu);
        }
    }
    return 1;
}
void vka_tbuf_refresh(int id, uint8_t dim, VkCommandBuffer cb) {
    tb_t t; int is2d;
    if (!cb || !tb_of(id, &t)) return;
    if (!shape(dim, &is2d)) { VRED_ONCE("buffer texture ID %d read as an image of shape %#x (not 1D or 2D): not bound", id, dim); return; }
    VkFormat vfmt = tbuf_view_fmt(t.f.view, dim);
    uint64_t h = 0;
    int hok = t.bytes <= TBUF_HASH_MAX && VKA_ENV("DM_VK_TBUF_HASH", 1) && tbuf_hash(t.addr, t.bytes, &h);
    pthread_mutex_lock(&g_mu);
    timg *x = img_find(&t, is2d, vfmt); if (!x) x = img_make(&t, is2d, vfmt);
    uint64_t fr = vka_frame() + 1;   // (+1: never 0)
    if (!x || (x->copied_frame == fr && !x->dirty)) { pthread_mutex_unlock(&g_mu); return; }
    int cpu_inc = 0; uint64_t old_stamp = 0;
    if (x->sparse && x->copied_frame && !x->dirty) {
        uint64_t dnow = nvn_dirty_now();
        if (x->dirty_stamp && dnow == x->dirty_stamp) { x->copied_frame = fr; pthread_mutex_unlock(&g_mu); return; }
        cpu_inc = x->dirty_stamp != 0;
        old_stamp = x->dirty_stamp;
    }
    uint64_t n = is2d ? t.elems : x->w, bytes = n * t.f.bpb;
    VkBuffer buf = VK_NULL_HANDLE; VkDeviceSize off = 0;
    if (vka_addr_run(t.addr, bytes, &buf, &off) == bytes) {
        if (off % t.f.bpb) {
            pthread_mutex_unlock(&g_mu); static _Atomic int k; if (atomic_fetch_add(&k, 1) < 8)
                VRED("buffer texture ID %d at %#llx: offset %#llx in its segment is not a multiple of its texel size (%u): not copied into its image", id, (unsigned long long)t.addr, (unsigned long long)off, t.f.bpb);
            return;
        }
        vka_barrier(cb);   // the work recorded before (stores into the memory) before the copy reads it
        if (!x->laid) {
            VkImageMemoryBarrier b = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .srcAccessMask = 0, .dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .oldLayout = VK_IMAGE_LAYOUT_UNDEFINED,
                                      .newLayout = VK_IMAGE_LAYOUT_GENERAL, .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .image = x->img,
                                      .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
            vk.vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0, NULL, 1, &b);
            x->laid = 1;
        }
        VkBufferImageCopy rg[2]; uint32_t nr = 0;
        if (is2d) {
            uint32_t full = t.elems / ROW, rem = t.elems % ROW;
            if (full) rg[nr++] = (VkBufferImageCopy){off, ROW, full, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {0, 0, 0}, {ROW, full, 1}};
            if (rem) rg[nr++] = (VkBufferImageCopy){off + (VkDeviceSize)full * ROW * t.f.bpb, rem, 1, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {0, (int32_t)full, 0}, {rem, 1, 1}};
        } else rg[nr++] = (VkBufferImageCopy){off, 0, 0, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {0, 0, 0}, {x->w, 1, 1}};
        vk.vkCmdCopyBufferToImage(cb, buf, x->img, VK_IMAGE_LAYOUT_GENERAL, nr, rg);
        vka_barrier(cb);   // the copy before the reads
        x->copied_frame = fr; x->dirty = 0; x->need_clear = 0; x->last = fr; x->hash = h; x->hash_ok = hok;
        static int noted; if (!noted++) VLOG("buffer textures: read as %s images, copied from guest memory on the GPU at their first use in a frame and after GPU writes (first: texture ID %d, %u elements, VkFormat %d)",
                                             is2d ? "2D (16384-texel rows)" : "1D", id, t.elems, t.f.vk);
        pthread_mutex_unlock(&g_mu);
        return;
    }
    // Multi-run path for fragmented / sparse virtual-pool buffer textures: copy every mapped run in [t.addr, t.addr + bytes)
    // (or only CPU-dirty runs when refreshing an already-copied sparse timg after CPU streaming writes into already-mapped pages)
    uint64_t end = t.addr + bytes, rlo = 0, rlen = 0, paddr = 0;
    if (!vka_addr_next_phys(t.addr, end, &rlo, &rlen, &buf, &off, &paddr)) {
        pthread_mutex_unlock(&g_mu); not_placed(&t, "sampled image"); return;
    }
    if (!x->sparse) { x->sparse = 1; atomic_fetch_add_explicit(&g_nsparse, 1, memory_order_relaxed); }
    x->id = id;
    uint64_t new_stamp = nvn_dirty_now();
    int did_bar = 0;
    if (!x->laid) {
        vka_barrier(cb); did_bar = 1;
        VkImageMemoryBarrier b = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .srcAccessMask = 0, .dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .oldLayout = VK_IMAGE_LAYOUT_UNDEFINED,
                                  .newLayout = VK_IMAGE_LAYOUT_GENERAL, .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .image = x->img,
                                  .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
        vk.vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0, NULL, 1, &b);
        x->laid = 1;
        x->need_clear = 1;
        cpu_inc = 0;
    }
    if (x->need_clear) {
        if (!did_bar) { vka_barrier(cb); did_bar = 1; }
        VkClearColorValue zero = {{0}};
        VkImageSubresourceRange sr = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
        vk.vkCmdClearColorImage(cb, x->img, VK_IMAGE_LAYOUT_GENERAL, &zero, 1, &sr);
        VkImageMemoryBarrier cb2 = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
                                    .oldLayout = VK_IMAGE_LAYOUT_GENERAL, .newLayout = VK_IMAGE_LAYOUT_GENERAL, .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
                                    .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .image = x->img, .subresourceRange = sr};
        vk.vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0, NULL, 1, &cb2);
        x->need_clear = 0;
        cpu_inc = 0;
    }
    typedef struct { uint64_t addr, len; } pr_span;
    pr_span pr_stk[64]; pr_span *pr = pr_stk; uint32_t npr = 0, cpr = 64;
    uint32_t bpb = t.f.bpb, nruns = 0; uint64_t copied = 0;
    for (uint64_t cur = rlo; cur < end && vka_addr_next_phys(cur, end, &rlo, &rlen, &buf, &off, &paddr); ) {
        cur = rlo + rlen;
        if (cpu_inc && paddr && !nvn_dirty_since((const void *)(uintptr_t)paddr, (size_t)rlen, old_stamp)) continue;
        uint64_t pr_a = paddr, pr_n = rlen;
        uint64_t rel0 = rlo - t.addr;
        uint64_t adj = (bpb - (rel0 % bpb)) % bpb;
        if (adj >= rlen) continue;
        rel0 += adj; off += adj; rlen -= adj;
        rlen -= (rlen % bpb);
        if (!rlen || (off % bpb)) continue;
        if (!did_bar) { vka_barrier(cb); did_bar = 1; }
        uint32_t t0 = (uint32_t)(rel0 / bpb), cnt = (uint32_t)(rlen / bpb);
        VkBufferImageCopy rg[3]; uint32_t nr = 0;
        if (is2d) {
            uint32_t col0 = t0 % ROW;
            if (col0) {
                uint32_t row0 = t0 / ROW, take = ROW - col0;
                if (take > cnt) take = cnt;
                rg[nr++] = (VkBufferImageCopy){off, take, 1, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {(int32_t)col0, (int32_t)row0, 0}, {take, 1, 1}};
                off += (VkDeviceSize)take * bpb; t0 += take; cnt -= take;
            }
            if (cnt >= ROW) {
                uint32_t full = cnt / ROW, row = t0 / ROW;
                rg[nr++] = (VkBufferImageCopy){off, ROW, full, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {0, (int32_t)row, 0}, {ROW, full, 1}};
                off += (VkDeviceSize)full * ROW * bpb; t0 += full * ROW; cnt -= full * ROW;
            }
            if (cnt) {
                uint32_t row = t0 / ROW;
                rg[nr++] = (VkBufferImageCopy){off, cnt, 1, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {0, (int32_t)row, 0}, {cnt, 1, 1}};
            }
        } else {
            rg[nr++] = (VkBufferImageCopy){off, 0, 0, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {(int32_t)t0, 0, 0}, {cnt, 1, 1}};
        }
        if (nr) {
            vk.vkCmdCopyBufferToImage(cb, buf, x->img, VK_IMAGE_LAYOUT_GENERAL, nr, rg); nruns++; copied += rlen;
            if (pr_a && pr_n) {
                if (npr == cpr) {
                    uint32_t nc = cpr * 2;
                    pr_span *np = pr == pr_stk ? malloc(nc * sizeof *np) : realloc(pr, nc * sizeof *np);
                    if (np) { if (pr == pr_stk) memcpy(np, pr_stk, npr * sizeof *np); pr = np; cpr = nc; }
                }
                if (npr < cpr) pr[npr++] = (pr_span){pr_a, pr_n};
            }
        }
    }
    if (did_bar) vka_barrier(cb);   // all copies before shader reads
    x->copied_frame = fr; x->dirty = 0; x->last = fr; x->hash = 0; x->hash_ok = 0; x->dirty_stamp = new_stamp;
    if (nruns) { x->last_nruns = nruns; x->last_copied = copied; x->srefreshes++; }
    static int snoted; if (nruns && !snoted++) VLOG("buffer textures: sparse/fragmented virtual-pool copy (%s image; first: texture ID %d, %u runs, %.1f / %.1f MiB mapped)",
                                                    is2d ? "2D" : "1D", id, nruns, copied / 1048576.0, bytes / 1048576.0);
    pthread_mutex_unlock(&g_mu);
    // Write-protect the copied backing physical runs outside g_mu so future CPU streaming writes into already-mapped pages are caught via nvn_dirty_since
    for (uint32_t k = 0; k < npr; k++) nvn_dirty_protect((const void *)(uintptr_t)pr[k].addr, (size_t)pr[k].len);
    if (pr != pr_stk) free(pr);
}
VkImageView vka_tbuf_image_view_ex(int id, uint8_t dim, uint64_t *serial_out) {
    if (serial_out) *serial_out = 0;
    tb_t t; int is2d;
    if (!shape(dim, &is2d) || !tb_of(id, &t)) return VK_NULL_HANDLE;
    VkFormat vfmt = tbuf_view_fmt(t.f.view, dim);
    pthread_mutex_lock(&g_mu);
    timg *x = img_find(&t, is2d, vfmt); VkImageView v = VK_NULL_HANDLE;
    if (x && x->copied_frame) { x->last = vka_frame() + 1; v = x->v; if (serial_out) *serial_out = x->serial; }
    pthread_mutex_unlock(&g_mu);
    return v;
}
VkImageView vka_tbuf_image_view(int id, uint8_t dim) { return vka_tbuf_image_view_ex(id, dim, NULL); }
// DM_VK_TEX_PEEK (vka_draw.c): the cached sampled-image state of buffer texture id read as shape dim, so a peek line can say
// whether its image was ever refreshed, by which path (sparse marks the multi-run copy; the contiguous copy leaves
// last_nruns/last_copied at 0), and whether the whole range is one run in its segment now.
void vka_tbuf_peek_info(int id, uint8_t dim, char *buf, size_t n) {
    tb_t t; int is2d;
    if (!tb_of(id, &t)) { snprintf(buf, n, "timg: not a buffer texture"); return; }
    if (!shape(dim, &is2d)) { snprintf(buf, n, "timg: shape %#x is not 1D/2D", dim); return; }
    VkFormat vfmt = tbuf_view_fmt(t.f.view, dim);
    VkBuffer rb = VK_NULL_HANDLE; VkDeviceSize roff = 0;
    int run_eq = vka_addr_run(t.addr, t.bytes, &rb, &roff) == t.bytes;
    pthread_mutex_lock(&g_mu);
    timg *x = img_find(&t, is2d, vfmt);
    if (!x) snprintf(buf, n, "timg none (addr %#llx elems %u fmt %#x bytes %llu vfmt %d 2d %d run_eq_bytes %d)", (unsigned long long)t.addr, t.elems, t.format,
                      (unsigned long long)t.bytes, (int)vfmt, is2d, run_eq);
    else snprintf(buf, n, "timg sparse %d copied_frame %llu dirty %d laid %d hash_ok %d %ux%u vfmt %d last_nruns %u last_copied %llu/bytes %llu run_eq_bytes %d",
                  x->sparse, (unsigned long long)x->copied_frame, x->dirty, x->laid, x->hash_ok, x->w, x->h, (int)x->vfmt, x->last_nruns,
                  (unsigned long long)x->last_copied, (unsigned long long)t.bytes, run_eq);
    pthread_mutex_unlock(&g_mu);
}
