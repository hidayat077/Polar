// Private colour-feedback snapshot images (DM_VK_FB_SNAP), kept outside every game texture/view cache.
#if defined(__ANDROID__)
#include "vka.h"
#include "vka_pass_rar.h"
#include <stdlib.h>
#include <string.h>
#include <stdatomic.h>

extern uint64_t vka_n_rp;
extern uint64_t vka_frame(void);

typedef struct fbs_view {
    struct fbs_view *next;
    VkFormat fmt;
    VkComponentMapping swz;
    VkImageView view;
} fbs_view;
typedef struct {
    VkImage image;
    vka_imem mem;
    fbs_view *views;
    uint64_t bytes;
    VkFormat alt_view_fmt;
    int layout_general;
} fbs_dev;
typedef struct fbs_retire {
    fbs_dev dev;
} fbs_retire;
typedef struct {
    vka_fbs_state st;
    int mode, planned, residual, substituted, rebind, preserve, pool_reads, saw_reuse, handled_any;
    uint8_t draw_wmask, draw_rmask, fresh_slots_mask;
    int draw_commit_pending;
    uint64_t fs_key;
    struct { int used, tid, kind; uint8_t dim; VkImageView view; } sub[32];
    int nsub;
    struct { int slot; vka_img *src; uint32_t level, layer, w, h; } copies[8];
    int ncopies;
    uint64_t snapshots, reused, war_splits, fallbacks;
} fbs_runtime;

static fbs_dev g_pool[VKA_FBSNAP_SLOTS];
static fbs_runtime g_fbs = {.st.bar_gen = 1, .st.sub_id = UINT64_MAX};
static _Atomic uint64_t g_fbs_live, g_fbs_retired, g_fbs_retire_done;

static int swz_eq(VkComponentMapping a, VkComponentMapping b) {
    return a.r == b.r && a.g == b.g && a.b == b.b && a.a == b.a;
}
static void fbs_retire_sync(void) {
    if (!atomic_load_explicit(&g_fbs_retire_done, memory_order_relaxed)) return;
    uint64_t b = atomic_exchange_explicit(&g_fbs_retire_done, 0, memory_order_acq_rel);
    if (b) vka_fbs_retired(&g_fbs.st, b);
}
static void fbs_dev_destroy(fbs_dev *d) {
    fbs_view *v = d->views;
    while (v) { fbs_view *n = v->next; if (v->view) vk.vkDestroyImageView(V.dev, v->view, NULL); free(v); v = n; }
    if (d->image) vk.vkDestroyImage(V.dev, d->image, NULL);
    if (d->mem.dm || d->mem.blk) vka_imem_free(&d->mem);
    memset(d, 0, sizeof *d);
}
static void fbs_retire_cb(void *arg) {
    fbs_retire *r = arg;
    uint64_t bytes = r->dev.bytes;
    fbs_dev_destroy(&r->dev);
    atomic_fetch_sub_explicit(&g_fbs_retired, bytes, memory_order_acq_rel);
    atomic_fetch_add_explicit(&g_fbs_retire_done, bytes, memory_order_release);
    free(r);
}
static int fbs_schedule_retire(fbs_dev *old) {
    if (!old->image && !old->views) return 1;
    fbs_retire *r = malloc(sizeof *r);
    if (!r) {
        VRED_ONCE("feedback snapshot retirement record allocation failed; using residual feedback instead");
        g_fbs.fallbacks++;
        return 0;
    }
    r->dev = *old;
    atomic_fetch_sub_explicit(&g_fbs_live, old->bytes, memory_order_acq_rel);
    atomic_fetch_add_explicit(&g_fbs_retired, old->bytes, memory_order_acq_rel);
    memset(old, 0, sizeof *old);
    vka_after(vka_fence_last() + 1, fbs_retire_cb, r);
    return 1;
}
static VkImageView fbs_get_view(fbs_dev *d, const vka_tex_snap_desc *desc, int fresh_image) {
    for (fbs_view *v = d->views; v; v = v->next)
        if (v->fmt == desc->view_fmt && swz_eq(v->swz, desc->swz)) return v->view;
    fbs_view *v = calloc(1, sizeof *v);
    if (!v) return VK_NULL_HANDLE;
    VkImageViewCreateInfo ci = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = d->image, .viewType = VK_IMAGE_VIEW_TYPE_2D,
        .format = desc->view_fmt, .components = desc->swz,
        .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
    if (vk.vkCreateImageView(V.dev, &ci, NULL, &v->view)) { free(v); return VK_NULL_HANDLE; }
    v->fmt = desc->view_fmt; v->swz = desc->swz;
    v->next = d->views; d->views = v;
    (void)fresh_image;
    return v->view;
}
// Make a complete candidate and query its actual allocation requirement before touching the policy cache.
static int fbs_make_candidate(const vka_tex_snap_desc *desc, fbs_dev *out, VkImageView *view) {
    memset(out, 0, sizeof *out);
    VkFormat formats[2] = {desc->image_fmt, desc->view_fmt};
    VkImageFormatListCreateInfo fl = {VK_STRUCTURE_TYPE_IMAGE_FORMAT_LIST_CREATE_INFO, .viewFormatCount = 2, .pViewFormats = formats};
    VkImageCreateInfo ci = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D, .format = desc->image_fmt,
        .extent = {desc->w, desc->h, 1}, .mipLevels = 1, .arrayLayers = 1, .samples = VK_SAMPLE_COUNT_1_BIT,
        .tiling = VK_IMAGE_TILING_OPTIMAL, .usage = VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT,
        .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED};
    if (desc->view_fmt != desc->image_fmt) { ci.flags = VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT; ci.pNext = &fl; }
    if (vk.vkCreateImage(V.dev, &ci, NULL, &out->image)) return 0;
    VkMemoryRequirements mr;
    vk.vkGetImageMemoryRequirements(V.dev, out->image, &mr);
    uint32_t mt = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0);
    if (mt == UINT32_MAX) mt = vka_mem_type(mr.memoryTypeBits, 0, 0);
    out->bytes = mr.size;
    out->alt_view_fmt = desc->view_fmt == desc->image_fmt ? VK_FORMAT_UNDEFINED : desc->view_fmt;
    if (mt == UINT32_MAX || vka_imem_bind(out->image, mt, &mr, &out->mem)) { fbs_dev_destroy(out); return 0; }
    *view = fbs_get_view(out, desc, 1);
    if (!*view) { fbs_dev_destroy(out); return 0; }
    return 1;
}
static int fbs_sub_add(int tid, uint8_t dim, int kind, VkImageView view) {
    for (int i = 0; i < g_fbs.nsub; i++) if (g_fbs.sub[i].tid == tid && g_fbs.sub[i].dim == dim) {
        g_fbs.sub[i].kind = kind; g_fbs.sub[i].view = view; return 1;
    }
    if (g_fbs.nsub == (int)(sizeof g_fbs.sub / sizeof g_fbs.sub[0])) return 0;
    g_fbs.sub[g_fbs.nsub++] = (typeof(g_fbs.sub[0])){1, tid, kind, dim, view};
    return 1;
}
int vka_fbsnap_on(void) {
    static uint32_t seen_gen;
    uint32_t gen = atomic_load_explicit(&vka_env_gen, memory_order_relaxed);
    if (gen != seen_gen) {
        char e[24];
        g_fbs.mode = vka_env_str("DM_VK_FB_SNAP", e, sizeof e) ? vka_fbs_mode(e) : VKA_FBS_REUSE;
        seen_gen = gen;
    }
    return g_fbs.mode;
}
int vka_fbsnap_active(void) { return g_fbs.substituted || g_fbs.st.prev_substituted; }
int vka_fbsnap_rebind_pending(void) { return g_fbs.rebind; }
int vka_fbsnap_prev_substituted(void) { return g_fbs.st.prev_substituted; }
int vka_fbsnap_has_substitution(void) { return g_fbs.substituted; }
void vka_fbsnap_note_barrier(uint32_t bits) { vka_fbs_note_barrier(&g_fbs.st, bits); }
int vka_fbsnap_pass_needs_store(uint64_t pass_sig) { return vka_fbs_no_store_dc_has(&g_fbs.st, pass_sig); }
void vka_fbsnap_note_pass_needs_store(uint64_t pass_sig) { vka_fbs_no_store_dc_add(&g_fbs.st, pass_sig); }
void vka_fbsnap_sub_begin(uint64_t sub_id) {
    fbs_retire_sync();
    vka_fbs_submission(&g_fbs.st, sub_id);
    g_fbs.planned = g_fbs.substituted = g_fbs.rebind = g_fbs.handled_any = 0;
    g_fbs.nsub = g_fbs.ncopies = 0;
    g_fbs.fresh_slots_mask = 0;
}
void vka_fbsnap_pass_begin(void) { vka_fbs_pass_begin(&g_fbs.st); }
void vka_fbsnap_pass_end(void) { vka_fbs_pass_end(&g_fbs.st); }
void vka_fbsnap_note_clear(unsigned k) { if (k < 8) g_fbs.st.pass_wmask |= (uint8_t)(1u << k); }
void vka_fbsnap_pass_masks(uint8_t *w, uint8_t *r) { if (w) *w = g_fbs.st.pass_wmask; if (r) *r = g_fbs.st.pass_rmask; }
void vka_fbsnap_draw_begin(int pool_reads) {
    (void)vka_fbsnap_on();
    fbs_retire_sync();
    g_fbs.planned = g_fbs.substituted = g_fbs.rebind = g_fbs.preserve = g_fbs.handled_any = g_fbs.saw_reuse = 0;
    g_fbs.residual = pool_reads != 0; g_fbs.pool_reads = pool_reads;
    g_fbs.nsub = g_fbs.ncopies = 0;
    g_fbs.draw_wmask = g_fbs.draw_rmask = g_fbs.fresh_slots_mask = 0;
    g_fbs.draw_commit_pending = 0;
}
void vka_fbsnap_note_nonfb_draw(uint8_t draw_wmask) {
    vka_fbs_note_write(&g_fbs.st, draw_wmask);
    g_fbs.planned = g_fbs.substituted = g_fbs.handled_any = 0;
    g_fbs.draw_wmask = g_fbs.draw_rmask = 0;
    g_fbs.draw_commit_pending = 0;
}
void vka_fbsnap_cancel_to_fallback(uint8_t draw_wmask) {
    if (g_fbs.fresh_slots_mask) {
        for (int s = 0; s < VKA_FBSNAP_SLOTS; s++)
            if (g_fbs.fresh_slots_mask & (uint8_t)(1u << s))
                g_fbs.st.slot[s].bar_gen = 0; // copy cancelled; force refresh before reuse
        g_fbs.fresh_slots_mask = 0;
    }
    g_fbs.nsub = g_fbs.ncopies = 0;
    g_fbs.substituted = g_fbs.preserve = g_fbs.handled_any = g_fbs.saw_reuse = 0;
    g_fbs.draw_wmask = g_fbs.draw_rmask = 0;
    g_fbs.draw_commit_pending = 0;
    g_fbs.residual = 1;
    g_fbs.fallbacks++;
    vka_fbs_note_write(&g_fbs.st, draw_wmask);
}
void vka_fbsnap_bind_ack(void) {
    g_fbs.rebind = vka_fbs_rebind(&g_fbs.st, g_fbs.substituted);
}
void vka_fbsnap_commit_draw(void) {
    if (!g_fbs.draw_commit_pending) return;
    vka_fbs_draw_commit(&g_fbs.st, g_fbs.draw_wmask, g_fbs.draw_rmask);
    g_fbs.draw_commit_pending = 0;
}
static uint8_t fbs_write_mask(const vka_dstate *d, const vka_shader *fs, const vka_fbsnap_targets *t) {
    uint8_t wm = 0;
    for (unsigned k = 0; k < t->n && k < 8; k++)
        if (t->im[k] && !d->rast_discard && ((d->chmask.mask >> (4 * k)) & 0xFu) && fs && ((fs->e->fout_mask >> k) & 1) && fs->fcomp[k]) wm |= (uint8_t)(1u << k);
    return wm;
}
int vka_fbsnap_plan(const vka_dstate *d, const vka_shader *fs, const vka_res *r, int nr,
                    const vka_fbsnap_targets *t, int pass_open) {
    int mode = vka_fbsnap_on();
    if (!mode || g_fbs.planned) return 0;
    g_fbs.planned = 1; g_fbs.fs_key = fs ? fs->key : 0;
    int64_t mb = (int64_t)VKA_ENV("DM_VK_FB_SNAP_MB", 32);
    uint64_t cap = mb > 0 ? vka_fbs_cap_mib((uint64_t)mb) : 0;
    if (!fs || d->rast_discard) g_fbs.residual = 1;
    uint8_t wm = fs ? fbs_write_mask(d, fs, t) : 0;
    g_fbs.draw_wmask = wm;
    g_fbs.draw_commit_pending = 1;
    if (!fs || d->rast_discard) { g_fbs.residual = 1; (void)pass_open; return 0; }
    if (!t->n || !nr) { (void)pass_open; return 0; }
    int split = vka_fbs_war(&g_fbs.st, mode, wm);
    int war_split = split != 0;
    for (int i = 0; i < nr; i++) {
        if (r[i].desc != VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER && r[i].desc != VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE) continue;
        int tid = r[i].tid;
        if (!tid || (r[i].what != VKA_R_TEX && r[i].what != VKA_R_IMG)) continue;
        uint32_t ip = vka_tex_id_in_pass_rec(tid, r[i].dim);
        if (!(ip & VKA_IP_COLOR_MASK)) continue;
        vka_tex_snap_desc desc;
        if (!vka_tex_id_snap_desc(tid, r[i].dim, &desc)) {
            g_fbs.residual = 1;
            continue;
        }
        for (unsigned k = 0; k < t->n && k < 8; k++) {
            if (!t->im[k] || t->im[k] != desc.im) continue;
            if (t->layers[k] != 1 || desc.level != t->level[k] || desc.layer != t->layer[k]) { g_fbs.residual = 1; continue; }
            uint8_t bit = (uint8_t)(1u << k);
            if (mode == VKA_FBS_REUSE && !((wm | g_fbs.st.pass_wmask) & bit)) {
                g_fbs.draw_rmask |= bit;
                if (!fbs_sub_add(tid, r[i].dim, VKA_FBS_DIRECT, VK_NULL_HANDLE)) g_fbs.residual = 1;
                else g_fbs.handled_any = 1;
                continue;
            }
            vka_fbs_key key = {desc.src_serial, desc.src_image, desc.level, desc.layer, desc.w, desc.h, desc.image_fmt};
            int slot = -1;
            for (int j = 0; j < VKA_FBSNAP_SLOTS; j++) if (vka_fbs_key_identity(&key, &g_fbs.st.slot[j])) { slot = j; break; }
            if (slot >= 0 && vka_fbs_key_match(&key, &g_fbs.st.slot[slot]) && desc.view_fmt != desc.image_fmt && g_pool[slot].alt_view_fmt != desc.view_fmt) {
                g_fbs.residual = 1; g_fbs.fallbacks++;
                continue;
            }
            int in_place = slot >= 0 && vka_fbs_key_match(&key, &g_fbs.st.slot[slot]) &&
                           (desc.view_fmt == desc.image_fmt || g_pool[slot].alt_view_fmt == desc.view_fmt);
            fbs_dev candidate = {0};
            VkImageView view = VK_NULL_HANDLE;
            if (in_place) {
                view = fbs_get_view(&g_pool[slot], &desc, 0);
                if (!view) { g_fbs.residual = 1; g_fbs.fallbacks++; VRED_ONCE("feedback snapshot view creation failed; residual feedback continues through DM_VK_FB_LOOP"); continue; }
            } else if (!fbs_make_candidate(&desc, &candidate, &view)) {
                g_fbs.residual = 1; g_fbs.fallbacks++; VRED_ONCE("feedback snapshot allocation/view failed; residual feedback continues through DM_VK_FB_LOOP"); continue;
            }
            vka_fbs_state before = g_fbs.st;
            vka_fbs_plan p = vka_fbs_reserve(&g_fbs.st, mode, &key, g_fbs.st.sub_id, k, wm, in_place ? 0 : candidate.bytes, cap);
            if (p.kind == VKA_FBS_FALLBACK) {
                if (!in_place) fbs_dev_destroy(&candidate);
                g_fbs.residual = 1; g_fbs.fallbacks++; VRED_ONCE("feedback snapshot byte cap/OOM fallback; residual feedback continues through DM_VK_FB_LOOP"); continue;
            }
            split |= p.split;
            if (p.evicted >= 0 && !fbs_schedule_retire(&g_pool[p.slot])) {
                g_fbs.st = before;
                if (!in_place) fbs_dev_destroy(&candidate);
                g_fbs.residual = 1;
                continue;
            }
            if (!in_place) {
                g_pool[p.slot] = candidate;
                atomic_fetch_add_explicit(&g_fbs_live, candidate.bytes, memory_order_acq_rel);
                vka_mem_grew(candidate.bytes);
            }
            uint8_t slot_bit = (uint8_t)(1u << p.slot);
            if (p.kind == VKA_FBS_FRESH && !(g_fbs.fresh_slots_mask & slot_bit)) {
                g_fbs.fresh_slots_mask |= slot_bit;
                if (g_fbs.ncopies < 8) g_fbs.copies[g_fbs.ncopies++] = (typeof(g_fbs.copies[0])){p.slot, desc.im, desc.level, desc.layer, desc.w, desc.h};
            } else if (p.kind == VKA_FBS_REUSED && !(g_fbs.fresh_slots_mask & slot_bit)) { g_fbs.saw_reuse = 1; war_split |= p.split != 0; }
            if (!fbs_sub_add(tid, r[i].dim, p.kind, view)) g_fbs.residual = 1;
            else if (view) { g_fbs.substituted = 1; g_fbs.handled_any = 1; }
        }
    }
    g_fbs.preserve = split;
    if (g_fbs.saw_reuse) { g_fbs.reused++; g_fbs.saw_reuse = 0; }
    if (war_split) g_fbs.war_splits++;
    (void)pass_open;
    return (split ? 1 : 0) | (g_fbs.ncopies ? 2 : 0);
}
void vka_fbsnap_record(VkCommandBuffer cb) {
    if (!cb || !g_fbs.ncopies) return;
    int copies = g_fbs.ncopies;
    for (int i = 0; i < copies; i++) {
        typeof(g_fbs.copies[0]) *c = &g_fbs.copies[i];
        fbs_dev *d = &g_pool[c->slot];
        if (!d->layout_general) {
            vka_img_barrier(cb, d->image, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
            d->layout_general = 1;
        }
        VkImageSubresourceLayers src = {VK_IMAGE_ASPECT_COLOR_BIT, c->level, c->layer, 1};
        VkImageSubresourceLayers dst = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
        VkImageCopy region = {src, {0, 0, 0}, dst, {0, 0, 0}, {c->w, c->h, 1}};
        vk.vkCmdCopyImage(cb, c->src->img, VK_IMAGE_LAYOUT_GENERAL, d->image, VK_IMAGE_LAYOUT_GENERAL, 1, &region);
    }
    vka_barrier(cb);
    g_fbs.ncopies = 0;
    for (int i = 0; i < copies; i++) {
        uint64_t n = ++g_fbs.snapshots;
        if (n == 1 || n == 10 || n == 1000 || n == 100000) {
            typeof(g_fbs.copies[0]) *c = &g_fbs.copies[i];
            VLOG("feedback snapshot #%llu: pass %llu frame %llu fs %016llx slot %d serial %llu %ux%u format %d",
                 (unsigned long long)n, (unsigned long long)vka_n_rp, (unsigned long long)vka_frame(), (unsigned long long)g_fbs.fs_key,
                 c->slot, (unsigned long long)c->src->serial, c->w, c->h, c->src->f.vk);
        }
    }
}
VkImageView vka_fbsnap_view(int tid, uint8_t dim) {
    for (int i = 0; i < g_fbs.nsub; i++) if (g_fbs.sub[i].tid == tid && g_fbs.sub[i].dim == dim) return g_fbs.sub[i].view;
    return VK_NULL_HANDLE;
}
int vka_fbsnap_handled_color_all(void) { return g_fbs.planned && g_fbs.handled_any && !g_fbs.residual; }
int vka_fbsnap_reopen_preserve(void) { int p = g_fbs.preserve; g_fbs.preserve = 0; return p; }
uint64_t vka_fbsnap_bytes(void) {
    return atomic_load_explicit(&g_fbs_live, memory_order_acquire) + atomic_load_explicit(&g_fbs_retired, memory_order_acquire);
}
void vka_fbsnap_stats(char *b, size_t n) {
    if (!g_fbs.snapshots) { if (n) b[0] = 0; return; }
    snprintf(b, n, "feedback snapshots %llu, draws reused %llu, WAR splits %llu, fallbacks %llu, live %.1f MiB (retiring %.1f MiB)",
             (unsigned long long)g_fbs.snapshots, (unsigned long long)g_fbs.reused, (unsigned long long)g_fbs.war_splits,
             (unsigned long long)g_fbs.fallbacks, atomic_load(&g_fbs_live) / 1048576.0, atomic_load(&g_fbs_retired) / 1048576.0);
}
void vka_fbsnap_shutdown(void) {
    for (int i = 0; i < VKA_FBSNAP_SLOTS; i++) {
        fbs_dev old = g_pool[i]; memset(&g_pool[i], 0, sizeof g_pool[i]);
        if (old.image || old.views) {
            atomic_fetch_sub(&g_fbs_live, old.bytes);
            fbs_dev_destroy(&old);
        }
    }
    g_fbs.st.live_bytes = 0;
    for (int i = 0; i < VKA_FBSNAP_SLOTS; i++) { g_fbs.st.slot[i].valid = 0; g_fbs.st.slot[i].bytes = 0; }
    g_fbs.st.next_slot = 0; g_fbs.st.prev_substituted = 0;
    memset(g_fbs.st.no_store_dc, 0, sizeof g_fbs.st.no_store_dc);
    g_fbs.st.no_store_dc_n = g_fbs.st.no_store_dc_next = 0;
    g_fbs.planned = g_fbs.substituted = g_fbs.rebind = g_fbs.preserve = g_fbs.handled_any = g_fbs.saw_reuse = 0;
    g_fbs.nsub = g_fbs.ncopies = 0;
    g_fbs.fresh_slots_mask = 0;
    g_fbs.draw_commit_pending = 0;
}
#endif
