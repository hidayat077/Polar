// Live one-frame graphics dump on Android (Milestone 1: passdump / texdump / framedump).
// Triggered through DM_CTL / android/tools/nxctl.sh:
//   "passdump [dir]"            metadata + NaN/Inf/non-zero stats for 1 frame (no PNGs)
//   "texdump [dir] [max_dim]"   PNG snapshots of written color/depth targets for 1 frame
//   "framedump [dir] [max_dim]" passdump + texdump + final.png + summary.md + anomalies.txt
//
// Memory & Adreno 650 hygiene:
//   - Zero allocation and a single relaxed atomic check when IDLE.
//   - One temporary <= 16 MiB host-visible staging buffer + <= 2 MiB reusable blit image + tiny stats buffer,
//     all destroyed as soon as the background writer finishes encoding PNGs.
//   - Reuses vka_nanscan.c's SPV_NANSCAN_COMP pipeline and vka_ctl.c's vka_png_rgb() PNG encoder.
#if defined(__ANDROID__)
#include "vka.h"
#include "vka_framedump.h"
#include <errno.h>
#include <sys/stat.h>
#include <unistd.h>

_Atomic int vka_fd_active = 0;

enum {
    FD_STAT_SLOTS = VKA_FD_MAX_EVENTS * 4, // 2048 * 48 bytes = 96 KiB
    FD_STAT_BYTES = FD_STAT_SLOTS * 48,
    FD_WATCH_SLOTS = 256,                  // 256 * 48 bytes = 12 KiB (all-submissions NaN/Inf watch)
    FD_WATCH_BYTES = FD_WATCH_SLOTS * 48,
    VKA_FD_WATCH_NAN = 4,
};

typedef struct {
    uint64_t serial;
    uint32_t w, h;
    uint32_t sub;
    uint8_t kind;     // 'P' pass, 'C' compute
    uint8_t slot;
    uint16_t pad;
} fd_watch_meta;

typedef struct {
    int valid;
    int ev_idx;
    int slot;         // 0..7 color, 8 depth
    int is_depth;
    uint32_t w, h;
    int32_t vk_fmt;
    VkDeviceSize off;
    size_t bytes;
    char filename[96];
} fd_snap;

typedef struct {
    int ev_idx;
    int slot;         // 0..7 color, 8 depth
    int stat_slot;
} fd_stat_ref;

static pthread_mutex_t g_mu = PTHREAD_MUTEX_INITIALIZER;
static int g_state = VKA_FD_IDLE;
static int g_mode = 0;
static uint64_t g_target_frame = 0;
static uint64_t g_last_fence = 0;
static uint32_t g_sub_idx = 0;
static int g_max_dim = VKA_FD_DEFAULT_MAX_DIM;
static int g_max_snaps = VKA_FD_DEFAULT_MAX_SNAPS;
static int g_snaps_capped = 0;
static char g_dir[1024];

// Per-dump arrays (allocated when entering RECORDING, freed by writer thread after flush)
static vka_fd_ev *g_evs = NULL;
static int g_nev = 0;
static int g_cur_ev = -1;
static vka_fd_dedup *g_dedup = NULL;
static uint32_t g_write_gen = 1;

static fd_snap *g_snaps = NULL;
static int g_nsnaps = 0;
static fd_stat_ref *g_srefs = NULL;
static int g_nsrefs = 0;

// Temporary Vulkan resources (owned by dump lifecycle; freed after fence + background encode)
static VkBuffer g_stg_buf = VK_NULL_HANDLE;
static VkDeviceMemory g_stg_mem = VK_NULL_HANDLE;
static uint8_t *g_stg_map = NULL;
static size_t g_stg_cap = 0;
static size_t g_stg_used = 0;

static VkBuffer g_stat_buf = VK_NULL_HANDLE;
static VkDeviceMemory g_stat_mem = VK_NULL_HANDLE;
static uint8_t *g_stat_map = NULL;
static int g_stat_used = 0;

// Reusable color blit scratch image (<= max_dim x max_dim RGBA8_UNORM, ~1 MiB)
static VkImage g_blit_img = VK_NULL_HANDLE;
static VkDeviceMemory g_blit_mem = VK_NULL_HANDLE;
static uint32_t g_blit_w = 0, g_blit_h = 0;
static int g_blit_inited = 0;

// Lightweight NaN/Inf watch trigger state (no 16 MiB staging allocated until triggered)
static VkBuffer g_watch_buf = VK_NULL_HANDLE;
static VkDeviceMemory g_watch_mem = VK_NULL_HANDLE;
static uint8_t *g_watch_map = NULL;
static fd_watch_meta *g_watch_meta = NULL;
static int g_watch_used = 0;
static int g_watch_sub_start = 0;
static int g_watch_inflight_subs = 0;
static int g_watch_recording = 0;
static uint32_t g_watch_sub_idx = 0;
static int g_watch_hit = 0;
static uint64_t g_watch_hit_frame = 0;
static uint32_t g_watch_hit_nan = 0, g_watch_hit_inf = 0;
static fd_watch_meta g_watch_hit_meta;
static uint64_t g_watch_frame = 0;
static char g_watch_dir[1024];
static int g_watch_dim = VKA_FD_DEFAULT_MAX_DIM;

// Snapshot payload passed to the background writer thread
typedef struct {
    uint64_t frame;
    int mode;
    int max_dim, max_snaps, snaps_capped;
    char dir[1024];
    vka_fd_ev *evs;
    int nev;
    fd_snap *snaps;
    int nsnaps;
    fd_stat_ref *srefs;
    int nsrefs;
    VkBuffer stg_buf;
    VkDeviceMemory stg_mem;
    uint8_t *stg_map;
    VkBuffer stat_buf;
    VkDeviceMemory stat_mem;
    uint8_t *stat_map;
    VkImage blit_img;
    VkDeviceMemory blit_mem;
} fd_job;

static void mkdir_p(const char *path) {
    char tmp[1024];
    snprintf(tmp, sizeof tmp, "%s", path);
    for (char *p = tmp + 1; *p; p++) {
        if (*p == '/') {
            *p = 0;
            mkdir(tmp, 0755);
            *p = '/';
        }
    }
    mkdir(tmp, 0755);
}

static int alloc_host_buf(VkDeviceSize sz, VkBufferUsageFlags usage, VkBuffer *out_b, VkDeviceMemory *out_m, uint8_t **out_p) {
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = sz, .usage = usage};
    if (vk.vkCreateBuffer(V.dev, &bi, NULL, out_b)) return 0;
    VkMemoryRequirements mr;
    vk.vkGetBufferMemoryRequirements(V.dev, *out_b, &mr);
    uint32_t ty = vka_mem_type(mr.memoryTypeBits,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, 0);
    if (ty == UINT32_MAX)
        ty = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0);
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = ty};
    void *mp = NULL;
    if (ty == UINT32_MAX || vk.vkAllocateMemory(V.dev, &ai, NULL, out_m) ||
        vk.vkBindBufferMemory(V.dev, *out_b, *out_m, 0) ||
        vk.vkMapMemory(V.dev, *out_m, 0, VK_WHOLE_SIZE, 0, &mp)) {
        if (*out_m) vk.vkFreeMemory(V.dev, *out_m, NULL);
        vk.vkDestroyBuffer(V.dev, *out_b, NULL);
        *out_b = VK_NULL_HANDLE; *out_m = VK_NULL_HANDLE; *out_p = NULL;
        return 0;
    }
    *out_p = (uint8_t *)mp;
    return 1;
}

static int ensure_blit_img(VkCommandBuffer cb, uint32_t w, uint32_t h) {
    if (g_blit_img && g_blit_w >= w && g_blit_h >= h) return 1;
    // Grow only if needed within max_dim cap.
    uint32_t nw = w > g_blit_w ? w : g_blit_w;
    uint32_t nh = h > g_blit_h ? h : g_blit_h;
    if (g_blit_img) {
        vk.vkDestroyImage(V.dev, g_blit_img, NULL);
        vk.vkFreeMemory(V.dev, g_blit_mem, NULL);
        g_blit_img = VK_NULL_HANDLE; g_blit_mem = VK_NULL_HANDLE; g_blit_inited = 0;
    }
    VkImageCreateInfo ii = {
        VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        .imageType = VK_IMAGE_TYPE_2D,
        .format = VK_FORMAT_R8G8B8A8_UNORM,
        .extent = {nw, nh, 1},
        .mipLevels = 1,
        .arrayLayers = 1,
        .samples = VK_SAMPLE_COUNT_1_BIT,
        .tiling = VK_IMAGE_TILING_OPTIMAL,
        .usage = VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
        .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED,
    };
    if (vk.vkCreateImage(V.dev, &ii, NULL, &g_blit_img)) return 0;
    VkMemoryRequirements mr;
    vk.vkGetImageMemoryRequirements(V.dev, g_blit_img, &mr);
    uint32_t ty = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0);
    if (ty == UINT32_MAX) ty = vka_mem_type(mr.memoryTypeBits, 0, 0);
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = ty};
    if (ty == UINT32_MAX || vk.vkAllocateMemory(V.dev, &ai, NULL, &g_blit_mem) ||
        vk.vkBindImageMemory(V.dev, g_blit_img, g_blit_mem, 0)) {
        if (g_blit_mem) vk.vkFreeMemory(V.dev, g_blit_mem, NULL);
        vk.vkDestroyImage(V.dev, g_blit_img, NULL);
        g_blit_img = VK_NULL_HANDLE; g_blit_mem = VK_NULL_HANDLE;
        return 0;
    }
    g_blit_w = nw; g_blit_h = nh;
    vka_img_barrier(cb, g_blit_img, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
    g_blit_inited = 1;
    return 1;
}

static int fmt_blit_src(VkFormat f) {
    VkFormatProperties fp;
    vk.vkGetPhysicalDeviceFormatProperties(V.pd, f, &fp);
    return (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_BLIT_SRC_BIT) != 0;
}

static void write_text_file(const char *path, const char *data, size_t len) {
    FILE *f = fopen(path, "wb");
    if (!f) { VRED("framedump: cannot write %s (%s)", path, strerror(errno)); return; }
    if (len) fwrite(data, 1, len, f);
    fclose(f);
    chmod(path, 0644);
}

static void write_detail_json(const char *path, const vka_fd_ev *evs, int nev) {
    FILE *f = fopen(path, "wb");
    if (!f) return;
    fputs("[\n", f);
    for (int i = 0; i < nev; i++) {
        const vka_fd_ev *ev = &evs[i];
        fprintf(f, "  {\"idx\":%u,\"kind\":\"%s\",\"sub\":%u,\"w\":%u,\"h\":%u,\"layers\":%u,\"classic\":%s,\"draws\":%u,\"skipped\":%u",
                ev->idx, ev->kind == 'R' ? "RP" : "CS", ev->sub, ev->w, ev->h, ev->layers,
                ev->classic ? "true" : "false", ev->draws, ev->skipped);
        if (ev->kind == 'C') {
            fprintf(f, ",\"cs\":\"%016llx\",\"groups\":[%u,%u,%u],\"indirect\":%s",
                    (unsigned long long)ev->cs_key, ev->gx, ev->gy, ev->gz, ev->indirect ? "true" : "false");
            if (ev->c_png[0][0]) fprintf(f, ",\"png\":\"%s\"", ev->c_png[0]);
        } else {
            fprintf(f, ",\"ind_draws\":%u,\"late_clears\":%u,\"color\":[", ev->ind_draws, ev->late_clears);
            int first = 1;
            for (uint32_t c = 0; c < ev->ncolor && c < 8; c++) {
                if (!ev->c_att[c].valid) continue;
                const vka_fd_att *a = &ev->c_att[c];
                const vka_fd_stat *s = &ev->c_stat[c];
                fprintf(f, "%s{\"slot\":%u,\"serial\":%llu,\"lv\":%u,\"l0\":%u,\"layers\":%u,\"fmt\":\"%s\",\"vk_fmt\":%d,\"load\":\"%s\",\"store\":\"%s\",\"wrote\":%s,\"png\":\"%s\"",
                        first ? "" : ",", c, (unsigned long long)a->serial, a->lv, a->l0, a->layers, vka_fd_vkfmt_name(a->vk_fmt),
                        a->vk_fmt, vka_fd_load_name(a->load_op), vka_fd_store_name(a->store_op),
                        a->wrote ? "true" : "false", ev->c_png[c]);
                if (s->valid) {
                    fprintf(f, ",\"nan\":%u,\"inf\":%u,\"max\":%.4g,\"nz_pct\":%.1f",
                            s->nan, s->inf, vka_fd_stat_max_val(s), vka_fd_stat_nz_pct(s, a->w, a->h));
                }
                fputc('}', f);
                first = 0;
            }
            fputs("]", f);
            if (ev->has_depth || ev->has_stencil) {
                const vka_fd_att *a = &ev->d_att;
                fprintf(f, ",\"depth\":{\"serial\":%llu,\"lv\":%u,\"l0\":%u,\"layers\":%u,\"fmt\":\"%s\",\"vk_fmt\":%d,\"load\":\"%s\",\"store\":\"%s\",\"wrote\":%s,\"png\":\"%s\"}",
                        (unsigned long long)a->serial, a->lv, a->l0, a->layers, vka_fd_vkfmt_name(a->vk_fmt), a->vk_fmt,
                        vka_fd_load_name(a->load_op), vka_fd_store_name(a->store_op),
                        a->wrote ? "true" : "false", ev->d_png);
            }
            fputs(",\"shaders\":[", f);
            for (uint32_t j = 0; j < ev->nsh; j++) {
                const vka_fd_shpair *p = &ev->sh[j];
                fprintf(f, "%s{\"vs\":\"%016llx\",\"fs\":\"%016llx\",\"gs\":\"%016llx\",\"ms\":\"%016llx\",\"draws\":%u,\"ind\":%u,\"dt\":%u,\"dw\":%u,\"dop\":%u,\"blend\":%u,\"wmask\":%u}",
                        j ? "," : "", (unsigned long long)p->vs, (unsigned long long)p->fs,
                        (unsigned long long)p->gs, (unsigned long long)p->ms,
                        p->draws, p->indirect, p->dt, p->dw, p->dop, p->blend_mask, p->write_mask);
            }
            fprintf(f, "]%s", ev->capped_sh ? ",\"shaders_capped\":true" : "");
        }
        fprintf(f, "}%s\n", i + 1 < nev ? "," : "");
    }
    fputs("]\n", f);
    fclose(f);
    chmod(path, 0644);
}

static void job_free_vk(fd_job *j) {
    if (j->blit_img) vk.vkDestroyImage(V.dev, j->blit_img, NULL);
    if (j->blit_mem) vk.vkFreeMemory(V.dev, j->blit_mem, NULL);
    if (j->stg_buf) vk.vkDestroyBuffer(V.dev, j->stg_buf, NULL);
    if (j->stg_mem) vk.vkFreeMemory(V.dev, j->stg_mem, NULL);
    if (j->stat_buf) vk.vkDestroyBuffer(V.dev, j->stat_buf, NULL);
    if (j->stat_mem) vk.vkFreeMemory(V.dev, j->stat_mem, NULL);
}

static void *fd_writer_main(void *arg) {
    fd_job *j = (fd_job *)arg;
    pthread_setname_np(pthread_self(), "vk-fdump");

    // 1. Apply compute NaN/Inf/non-zero stats from stat_buf back onto events.
    if (j->stat_map && j->srefs) {
        for (int i = 0; i < j->nsrefs; i++) {
            const fd_stat_ref *sr = &j->srefs[i];
            if (sr->ev_idx < 0 || sr->ev_idx >= j->nev || sr->stat_slot < 0 || sr->stat_slot >= FD_STAT_SLOTS) continue;
            uint32_t raw[12];
            memcpy(raw, j->stat_map + (size_t)sr->stat_slot * 48u, sizeof raw);
            vka_fd_stat *dst = (sr->slot < 8) ? &j->evs[sr->ev_idx].c_stat[sr->slot] : &j->evs[sr->ev_idx].d_stat;
            dst->nan = raw[0]; dst->inf = raw[1]; dst->first = raw[2]; dst->pad = raw[3];
            memcpy(dst->nz, raw + 4, 16);
            memcpy(dst->mx, raw + 8, 16);
            dst->valid = 1;
        }
    }

    // 2. Create output directory & images/ subfolder.
    char img_dir[1152], path[1280];
    mkdir_p(j->dir);
    snprintf(img_dir, sizeof img_dir, "%s/images", j->dir);
    if (j->mode & VKA_FD_M_TEX) mkdir_p(img_dir);

    // 3. Encode captured PNG snapshots.
    int npng = 0;
    if ((j->mode & VKA_FD_M_TEX) && j->stg_map && j->snaps) {
        int flip = vka_origin_ll();
        for (int i = 0; i < j->nsnaps; i++) {
            const fd_snap *s = &j->snaps[i];
            if (!s->valid || !s->filename[0]) continue;
            uint32_t ow = s->w, oh = s->h;
            if (!s->is_depth) vka_fd_snap_dims(s->w, s->h, j->max_dim, &ow, &oh);
            else vka_fd_snap_dims(s->w, s->h, j->max_dim > 0 ? j->max_dim : 512, &ow, &oh);
            uint8_t *rgb = (uint8_t *)malloc((size_t)ow * oh * 3u);
            if (!rgb) continue;
            if (vka_fd_decode_to_rgb(j->stg_map + s->off, s->w, s->h, s->vk_fmt, flip, rgb, ow, oh)) {
                snprintf(path, sizeof path, "%s/%s", img_dir, s->filename);
                if (vka_png_rgb(path, rgb, (int)ow, (int)oh)) npng++;
            }
            free(rgb);
        }
    }

    // 4. Write anomalies.txt, passes.tsv, passes_detail.json, manifest.json, summary.md.
    int nanomalies = 0;
    if (j->mode & VKA_FD_M_PASS) {
        size_t ab_cap = 32768;
        char *ab = (char *)malloc(ab_cap);
        if (ab) {
            vka_fd_format_anomalies(j->evs, j->nev, ab, ab_cap, &nanomalies);
            snprintf(path, sizeof path, "%s/anomalies.txt", j->dir);
            write_text_file(path, ab, strlen(ab));
        }

        size_t tb_cap = 131072;
        char *tb = (char *)malloc(tb_cap);
        if (tb) {
            size_t tn = vka_fd_format_passes_tsv(j->evs, j->nev, tb, tb_cap);
            snprintf(path, sizeof path, "%s/passes.tsv", j->dir);
            write_text_file(path, tb, tn);
            free(tb);
        }

        snprintf(path, sizeof path, "%s/passes_detail.json", j->dir);
        write_detail_json(path, j->evs, j->nev);

        char mb[1024];
        size_t mn = vka_fd_format_manifest_json(j->frame, j->mode, j->nev, npng, nanomalies,
            V.props.deviceName, V.props.vendorID, V.props.deviceID,
            j->max_dim, j->max_snaps, j->snaps_capped, mb, sizeof mb);
        snprintf(path, sizeof path, "%s/manifest.json", j->dir);
        write_text_file(path, mb, mn);

        char sb[36864];
        int ndisp = 0, nrp = 0;
        for (int i = 0; i < j->nev; i++) { if (j->evs[i].kind == 'C') ndisp++; else nrp++; }
        int sw = snprintf(sb, sizeof sb,
            "# Framedump — frame %llu\n\n"
            "- Driver: `%s` (vendor `0x%x`, device `0x%x`)\n"
            "- Render passes: `%d`, Compute dispatches: `%d`\n"
            "- Images saved: `%d`%s\n"
            "- Anomalies flagged: `%d`\n\n"
            "## Files\n"
            "- `passes.tsv` — compact per-pass summary\n"
            "- `passes_detail.json` — full shaders, state, and attachments\n"
            "- `anomalies.txt` — flagged passes\n"
            "%s\n"
            "## Anomalies\n```\n%s```\n",
            (unsigned long long)j->frame, V.props.deviceName, V.props.vendorID, V.props.deviceID,
            nrp, ndisp, npng, j->snaps_capped ? " (staging budget capped)" : "", nanomalies,
            (j->mode & VKA_FD_M_TEX) ? "- `images/` — intermediate RT PNGs + `final.png`" : "",
            ab ? ab : "none\n");
        if (sw > 0) {
            snprintf(path, sizeof path, "%s/summary.md", j->dir);
            write_text_file(path, sb, (size_t)sw < sizeof sb ? (size_t)sw : sizeof sb - 1);
        }
        free(ab);
    }

    const char *label = (j->mode == VKA_FD_M_FRAME) ? "framedump" : (j->mode == VKA_FD_M_TEX) ? "texdump" : "passdump";
    int ndisp = 0, nrp = 0;
    for (int i = 0; i < j->nev; i++) { if (j->evs[i].kind == 'C') ndisp++; else nrp++; }
    VLOG("ctl: %s done → %s (%d passes, %d dispatches, %d images, %d anomalies%s)",
         label, j->dir, nrp, ndisp, npng, nanomalies, j->snaps_capped ? ", staging capped" : "");

    // Release temporary Vulkan and heap resources immediately.
    job_free_vk(j);
    free(j->evs);
    free(j->snaps);
    free(j->srefs);
    free(j);

    pthread_mutex_lock(&g_mu);
    if (g_state == VKA_FD_FLUSHING) g_state = VKA_FD_IDLE;
    pthread_mutex_unlock(&g_mu);
    return NULL;
}

static void fd_fence_done(void *arg) {
    fd_job *j = (fd_job *)arg;
    pthread_t th;
    if (pthread_create(&th, NULL, fd_writer_main, j)) {
        VRED("framedump: could not spawn writer thread");
        fd_writer_main(j);
        return;
    }
    pthread_detach(th);
}

static void fd_finish_locked(void) {
    if (g_state != VKA_FD_RECORDING) return;
    g_state = VKA_FD_FLUSHING;
    atomic_store_explicit(&vka_fd_active, 0, memory_order_release);

    fd_job *j = (fd_job *)calloc(1, sizeof *j);
    if (!j) {
        free(g_evs); g_evs = NULL; free(g_dedup); g_dedup = NULL;
        free(g_snaps); g_snaps = NULL; free(g_srefs); g_srefs = NULL;
        g_state = VKA_FD_IDLE;
        return;
    }
    j->frame = g_target_frame;
    j->mode = g_mode;
    j->max_dim = g_max_dim;
    j->max_snaps = g_max_snaps;
    j->snaps_capped = g_snaps_capped;
    snprintf(j->dir, sizeof j->dir, "%s", g_dir);
    j->evs = g_evs; g_evs = NULL;
    j->nev = g_nev; g_nev = 0; g_cur_ev = -1;
    j->snaps = g_snaps; g_snaps = NULL;
    j->nsnaps = g_nsnaps; g_nsnaps = 0;
    j->srefs = g_srefs; g_srefs = NULL;
    j->nsrefs = g_nsrefs; g_nsrefs = 0;
    j->stg_buf = g_stg_buf; g_stg_buf = VK_NULL_HANDLE;
    j->stg_mem = g_stg_mem; g_stg_mem = VK_NULL_HANDLE;
    j->stg_map = g_stg_map; g_stg_map = NULL;
    g_stg_cap = g_stg_used = 0;
    j->stat_buf = g_stat_buf; g_stat_buf = VK_NULL_HANDLE;
    j->stat_mem = g_stat_mem; g_stat_mem = VK_NULL_HANDLE;
    j->stat_map = g_stat_map; g_stat_map = NULL;
    g_stat_used = 0;
    j->blit_img = g_blit_img; g_blit_img = VK_NULL_HANDLE;
    j->blit_mem = g_blit_mem; g_blit_mem = VK_NULL_HANDLE;
    g_blit_w = g_blit_h = 0; g_blit_inited = 0;
    free(g_dedup); g_dedup = NULL;

    uint64_t fence = g_last_fence;
    g_last_fence = 0;
    if (fence && fence > vka_done()) vka_after(fence, fd_fence_done, j);
    else fd_fence_done(j);
}

// ---------- Public Control Entry ----------
static void watch_free_locked(void) {
    if (g_watch_buf) vk.vkDestroyBuffer(V.dev, g_watch_buf, NULL);
    if (g_watch_mem) vk.vkFreeMemory(V.dev, g_watch_mem, NULL);
    g_watch_buf = VK_NULL_HANDLE; g_watch_mem = VK_NULL_HANDLE; g_watch_map = NULL;
    free(g_watch_meta); g_watch_meta = NULL;
    g_watch_used = 0; g_watch_sub_start = 0; g_watch_inflight_subs = 0;
    g_watch_recording = 0; g_watch_sub_idx = 0; g_watch_hit = 0;
    g_watch_hit_frame = 0; g_watch_hit_nan = 0; g_watch_hit_inf = 0;
    memset(&g_watch_hit_meta, 0, sizeof g_watch_hit_meta);
}

typedef struct { uint64_t frame; int start; int count; } watch_check_arg;
static void watch_fence_done(void *arg) {
    watch_check_arg *wa = (watch_check_arg *)arg;
    pthread_mutex_lock(&g_mu);
    if (g_watch_inflight_subs > 0) g_watch_inflight_subs--;
    if (g_state == VKA_FD_WATCH_NAN && g_watch_map && !g_watch_hit) {
        int end = wa->start + wa->count;
        if (end > FD_WATCH_SLOTS) end = FD_WATCH_SLOTS;
        for (int i = wa->start; i < end; i++) {
            uint32_t raw[2];
            memcpy(raw, g_watch_map + (size_t)i * 48u, 8);
            if (raw[0] || raw[1]) {
                g_watch_hit = 1;
                g_watch_hit_frame = wa->frame;
                g_watch_hit_nan = raw[0];
                g_watch_hit_inf = raw[1];
                if (g_watch_meta) g_watch_hit_meta = g_watch_meta[i];
                else memset(&g_watch_hit_meta, 0, sizeof g_watch_hit_meta);
                g_watch_recording = 0;
                break;
            }
        }
    }
    if (g_watch_inflight_subs == 0) {
        if (g_state == VKA_FD_WATCH_NAN && g_watch_hit) {
            uint64_t hf = g_watch_hit_frame;
            uint32_t hnan = g_watch_hit_nan, hinf = g_watch_hit_inf;
            fd_watch_meta hm = g_watch_hit_meta;
            watch_free_locked();
            g_mode = VKA_FD_M_FRAME;
            g_max_dim = g_watch_dim;
            int ms = VKA_ENV("DM_VK_FD_MAX_SNAPS", VKA_FD_DEFAULT_MAX_SNAPS);
            g_max_snaps = ms < 0 ? 0 : (ms > VKA_FD_MAX_SNAPS_HARD ? VKA_FD_MAX_SNAPS_HARD : ms);
            g_snaps_capped = 0;
            snprintf(g_dir, sizeof g_dir, "%s", g_watch_dir);
            g_state = VKA_FD_ARMED;
            atomic_store_explicit(&vka_fd_active, 1, memory_order_release);
            VLOG("ctl: framedump_on_nan triggered at frame %llu sub=%u %c slot=%u tex#%llu (%ux%u, nan=%u inf=%u) → arming framedump",
                 (unsigned long long)hf, hm.sub, hm.kind ? (char)hm.kind : '?', (unsigned)hm.slot,
                 (unsigned long long)hm.serial, hm.w, hm.h, hnan, hinf);
        } else if (g_state != VKA_FD_WATCH_NAN) {
            watch_free_locked();
        } else if (!g_watch_recording) {
            g_watch_used = 0;
            g_watch_sub_start = 0;
        }
    }
    pthread_mutex_unlock(&g_mu);
    free(wa);
}

void vka_fd_watch_nan(const char *dir, int max_dim) {
    pthread_mutex_lock(&g_mu);
    if (g_state != VKA_FD_IDLE) {
        VLOG("ctl: framedump_on_nan: busy (state %d)", g_state);
        pthread_mutex_unlock(&g_mu);
        return;
    }
    g_watch_dim = (max_dim >= 0) ? max_dim : VKA_ENV("DM_VK_FD_MAX_DIM", VKA_FD_DEFAULT_MAX_DIM);
    if (dir && *dir) snprintf(g_watch_dir, sizeof g_watch_dir, "%s", dir);
    else g_watch_dir[0] = 0;
    g_watch_used = 0; g_watch_sub_start = 0; g_watch_inflight_subs = 0;
    g_watch_recording = 0; g_watch_sub_idx = 0; g_watch_hit = 0; g_watch_frame = 0;
    g_state = VKA_FD_WATCH_NAN;
    atomic_store_explicit(&vka_fd_active, 1, memory_order_release);
    pthread_mutex_unlock(&g_mu);
    VLOG("ctl: framedump_on_nan armed (watching written float RTs & compute images across all submissions; max_dim=%d, slots=%d)",
         g_watch_dim, FD_WATCH_SLOTS);
}

void vka_fd_cancel(void) {
    pthread_mutex_lock(&g_mu);
    if (g_state == VKA_FD_WATCH_NAN || g_state == VKA_FD_ARMED) {
        g_watch_recording = 0;
        if (g_watch_inflight_subs == 0) watch_free_locked();
        g_state = VKA_FD_IDLE;
        atomic_store_explicit(&vka_fd_active, 0, memory_order_release);
        VLOG("ctl: framedump cancelled");
    }
    pthread_mutex_unlock(&g_mu);
}

void vka_fd_request(int mode, const char *dir, int max_dim) {
    const char *label = (mode == VKA_FD_M_FRAME) ? "framedump" : (mode == VKA_FD_M_TEX) ? "texdump" : "passdump";
    pthread_mutex_lock(&g_mu);
    if (g_state != VKA_FD_IDLE) {
        VLOG("ctl: %s: another dump is in progress (state %d)", label, g_state);
        pthread_mutex_unlock(&g_mu);
        return;
    }
    g_mode = mode;
    g_max_dim = (max_dim >= 0) ? max_dim : VKA_ENV("DM_VK_FD_MAX_DIM", VKA_FD_DEFAULT_MAX_DIM);
    int ms = VKA_ENV("DM_VK_FD_MAX_SNAPS", VKA_FD_DEFAULT_MAX_SNAPS);
    if (ms < 0) ms = 0;
    if (ms > VKA_FD_MAX_SNAPS_HARD) ms = VKA_FD_MAX_SNAPS_HARD;
    g_max_snaps = ms;
    g_snaps_capped = 0;
    if (dir && *dir) snprintf(g_dir, sizeof g_dir, "%s", dir);
    else g_dir[0] = 0;
    g_state = VKA_FD_ARMED;
    atomic_store_explicit(&vka_fd_active, 1, memory_order_release);
    pthread_mutex_unlock(&g_mu);
    VLOG("ctl: %s armed (max_dim=%d, max_snaps=%d)", label, g_max_dim, g_max_snaps);
}

static void fd_start_locked(uint64_t f) {
    g_evs = (vka_fd_ev *)calloc(VKA_FD_MAX_EVENTS, sizeof *g_evs);
    g_dedup = (vka_fd_dedup *)calloc(1, sizeof *g_dedup);
    g_snaps = (fd_snap *)calloc(VKA_FD_MAX_SNAPS_HARD, sizeof *g_snaps);
    g_srefs = (fd_stat_ref *)calloc(FD_STAT_SLOTS, sizeof *g_srefs);
    if (!g_evs || !g_dedup || !g_snaps || !g_srefs) {
        free(g_evs); g_evs = NULL; free(g_dedup); g_dedup = NULL;
        free(g_snaps); g_snaps = NULL; free(g_srefs); g_srefs = NULL;
        g_state = VKA_FD_IDLE;
        atomic_store_explicit(&vka_fd_active, 0, memory_order_release);
        VRED("framedump: out of memory");
        return;
    }
    g_nev = 0; g_cur_ev = -1; g_nsnaps = 0; g_nsrefs = 0;
    g_sub_idx = 0; g_last_fence = 0; g_target_frame = f;
    g_stg_used = 0; g_stat_used = 0; g_snaps_capped = 0; g_write_gen = 1;
    if (!g_dir[0]) snprintf(g_dir, sizeof g_dir, "%s/framedump-%llu", vka_ctl_dir(), (unsigned long long)f);

    if (g_mode & VKA_FD_M_PASS) {
        if (!alloc_host_buf(FD_STAT_BYTES, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, &g_stat_buf, &g_stat_mem, &g_stat_map))
            VRED("framedump: could not allocate stats buffer (stats skipped)");
    }
    if (g_mode & VKA_FD_M_TEX) {
        if (alloc_host_buf(VKA_FD_STAGING_BUDGET_BYTES, VK_BUFFER_USAGE_TRANSFER_DST_BIT, &g_stg_buf, &g_stg_mem, &g_stg_map))
            g_stg_cap = VKA_FD_STAGING_BUDGET_BYTES;
        else
            VRED("framedump: could not allocate 16 MiB staging buffer (PNGs skipped)");
        char fp[1152];
        snprintf(fp, sizeof fp, "%s/images", g_dir);
        mkdir_p(fp);
        snprintf(fp, sizeof fp, "%s/images/final.png", g_dir);
        dm_gfx_shot_at(1, fp);
    }
    g_state = VKA_FD_RECORDING;
    const char *label = (g_mode == VKA_FD_M_FRAME) ? "framedump" : (g_mode == VKA_FD_M_TEX) ? "texdump" : "passdump";
    VLOG("ctl: %s recording frame %llu → %s", label, (unsigned long long)f, g_dir);
}

void vka_fd_frame_begin(uint64_t f) {
    if (!vka_fd_on()) return;
    pthread_mutex_lock(&g_mu);
    if (g_state == VKA_FD_RECORDING && f > g_target_frame) {
        fd_finish_locked();
    } else if (g_state == VKA_FD_ARMED) {
        fd_start_locked(f);
    } else if (g_state == VKA_FD_WATCH_NAN) {
        if (g_watch_recording) g_watch_recording = 0;
        if (g_watch_inflight_subs == 0 && !g_watch_hit) {
            if (!g_watch_buf || !g_watch_meta) {
                if (!g_watch_buf && !alloc_host_buf(FD_WATCH_BYTES, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, &g_watch_buf, &g_watch_mem, &g_watch_map)) {
                    VRED("framedump_on_nan: could not allocate 12 KiB watch buffer; cancelling");
                    watch_free_locked();
                    g_state = VKA_FD_IDLE;
                    atomic_store_explicit(&vka_fd_active, 0, memory_order_release);
                } else if (!g_watch_meta) {
                    g_watch_meta = (fd_watch_meta *)calloc(FD_WATCH_SLOTS, sizeof *g_watch_meta);
                    if (!g_watch_meta) {
                        VRED("framedump_on_nan: could not allocate watch metadata; cancelling");
                        watch_free_locked();
                        g_state = VKA_FD_IDLE;
                        atomic_store_explicit(&vka_fd_active, 0, memory_order_release);
                    }
                }
            }
            if (g_state == VKA_FD_WATCH_NAN) {
                g_watch_frame = f;
                g_watch_used = 0;
                g_watch_sub_start = 0;
                g_watch_sub_idx = 0;
                g_watch_recording = 1;
            }
        }
    }
    pthread_mutex_unlock(&g_mu);
}

void vka_fd_sub_begin(void) {
    if (!vka_fd_on()) return;
    pthread_mutex_lock(&g_mu);
    if (g_state == VKA_FD_RECORDING) g_sub_idx++;
    else if (g_state == VKA_FD_WATCH_NAN && g_watch_recording) {
        g_watch_sub_start = g_watch_used;
        g_watch_sub_idx++;
    }
    pthread_mutex_unlock(&g_mu);
}

void vka_fd_sub_commit(uint64_t fence) {
    if (!vka_fd_on()) return;
    pthread_mutex_lock(&g_mu);
    if (g_state == VKA_FD_RECORDING && fence) {
        g_last_fence = fence;
    } else if (g_state == VKA_FD_WATCH_NAN && g_watch_used > g_watch_sub_start && fence) {
        watch_check_arg *wa = (watch_check_arg *)calloc(1, sizeof *wa);
        if (wa) {
            wa->frame = g_watch_frame;
            wa->start = g_watch_sub_start;
            wa->count = g_watch_used - g_watch_sub_start;
            g_watch_sub_start = g_watch_used;
            g_watch_inflight_subs++;
            if (fence > vka_done()) vka_after(fence, watch_fence_done, wa);
            else { pthread_mutex_unlock(&g_mu); watch_fence_done(wa); return; }
        }
    }
    pthread_mutex_unlock(&g_mu);
}

// ---------- Internal Snapshot & Stats Recording ----------
static void record_stat(VkCommandBuffer cb, int ev_idx, int slot, vka_img *im, uint32_t lv, uint32_t l0) {
    if (!g_stat_buf || g_stat_used >= FD_STAT_SLOTS || !im || im->f.kind != 0 || im->samples != 1) return;
    if (im->d.target == NVN_TEXTURE_TARGET_3D) return;
    if (!vka_nan_scan_ensure_ready()) return;
    int ss = g_stat_used;
    VkDeviceSize off = (VkDeviceSize)ss * 48u;
    uint32_t zero[12] = {0, 0, 0xffffffffu, 0, 0, 0, 0, 0, 0, 0, 0, 0};
    memcpy(g_stat_map + off, zero, sizeof zero);
    if (vka_nan_scan_image(cb, im, lv, l0, g_stat_buf, off)) {
        g_srefs[g_nsrefs++] = (fd_stat_ref){ev_idx, slot, ss};
        g_stat_used++;
    }
}

static void record_snap(VkCommandBuffer cb, int ev_idx, int slot, vka_img *im, uint32_t lv, uint32_t l0, int is_depth, char out_name[96]) {
    out_name[0] = 0;
    if (!(g_mode & VKA_FD_M_TEX) || !g_stg_buf || !im || im->samples != 1) return;
    if (im->d.target == NVN_TEXTURE_TARGET_3D) return;
    if (g_nsnaps >= g_max_snaps) { g_snaps_capped = 1; return; }

    uint32_t lw = im->w >> lv ? im->w >> lv : 1;
    uint32_t lh = im->h >> lv ? im->h >> lv : 1;
    VkFormat fmt = im->f.vk;
    VkImageAspectFlags asp = is_depth ? VK_IMAGE_ASPECT_DEPTH_BIT : VK_IMAGE_ASPECT_COLOR_BIT;

    char cand[96];
    snprintf(cand, sizeof cand, "p%03u_%s%s_s%llu_%ux%u_%s.png",
             g_evs[ev_idx].idx,
             is_depth ? "ds" : "c",
             is_depth ? "" : (slot == 0 ? "0" : slot == 1 ? "1" : slot == 2 ? "2" : slot == 3 ? "3" : slot == 4 ? "4" : slot == 5 ? "5" : slot == 6 ? "6" : "7"),
             (unsigned long long)im->serial, lw, lh, vka_fd_vkfmt_name(fmt));

    const char *dup = vka_fd_dedup_lookup_or_add(g_dedup, im->serial, lv, l0, g_write_gen, cand);
    if (dup) { snprintf(out_name, 96, "%s", dup); return; }

    // Color targets that support BLIT_SRC get downsampled on-GPU into a tiny <= max_dim RGBA8 scratch image (<= 1 MiB).
    int do_blit = !is_depth && (im->usage & VK_IMAGE_USAGE_TRANSFER_SRC_BIT) && fmt_blit_src(fmt) &&
                  (g_max_dim > 0 && (lw > (uint32_t)g_max_dim || lh > (uint32_t)g_max_dim));
    uint32_t cw = lw, ch = lh;
    VkFormat cfmt = fmt;
    if (do_blit) {
        vka_fd_snap_dims(lw, lh, g_max_dim, &cw, &ch);
        if (!ensure_blit_img(cb, cw, ch)) do_blit = 0;
        else cfmt = VK_FORMAT_R8G8B8A8_UNORM;
    }
    int bpp = vka_fd_fmt_bpp(cfmt);
    if (!bpp || !(im->usage & VK_IMAGE_USAGE_TRANSFER_SRC_BIT)) return;

    size_t align_off = (g_stg_used + 15u) & ~(size_t)15u;
    size_t bytes = (size_t)cw * (size_t)ch * (size_t)bpp;
    if (!vka_fd_should_snap(g_nsnaps, g_max_snaps, align_off, bytes, g_stg_cap)) {
        g_snaps_capped = 1;
        return;
    }

    VkImage src_img = im->img;
    uint32_t src_lv = lv, src_l0 = l0;
    if (do_blit) {
        VkImageBlit bl = {
            .srcSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, lv, l0, 1},
            .srcOffsets = {{0, 0, 0}, {(int32_t)lw, (int32_t)lh, 1}},
            .dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
            .dstOffsets = {{0, 0, 0}, {(int32_t)cw, (int32_t)ch, 1}},
        };
        vk.vkCmdBlitImage(cb, im->img, VK_IMAGE_LAYOUT_GENERAL, g_blit_img, VK_IMAGE_LAYOUT_GENERAL, 1, &bl, VK_FILTER_LINEAR);
        vka_barrier(cb);
        src_img = g_blit_img; src_lv = 0; src_l0 = 0;
    }
    VkBufferImageCopy r = {
        .bufferOffset = (VkDeviceSize)align_off,
        .imageSubresource = {asp, src_lv, src_l0, 1},
        .imageOffset = {0, 0, 0},
        .imageExtent = {cw, ch, 1},
    };
    vk.vkCmdCopyImageToBuffer(cb, src_img, VK_IMAGE_LAYOUT_GENERAL, g_stg_buf, 1, &r);
    VkMemoryBarrier mb = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT};
    vk.vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &mb, 0, NULL, 0, NULL);

    fd_snap *s = &g_snaps[g_nsnaps++];
    s->valid = 1; s->ev_idx = ev_idx; s->slot = slot; s->is_depth = is_depth;
    s->w = cw; s->h = ch; s->vk_fmt = cfmt; s->off = (VkDeviceSize)align_off; s->bytes = bytes;
    snprintf(s->filename, sizeof s->filename, "%s", cand);
    snprintf(out_name, 96, "%s", cand);
    g_stg_used = align_off + bytes;
}

static uint8_t map_load_op(VkAttachmentLoadOp op) {
    return op == VK_ATTACHMENT_LOAD_OP_CLEAR ? 1 : op == VK_ATTACHMENT_LOAD_OP_DONT_CARE ? 2 : 0;
}

static uint8_t map_store_op(VkAttachmentStoreOp op) {
    return op == VK_ATTACHMENT_STORE_OP_DONT_CARE ? 1 : (op == (VkAttachmentStoreOp)1000301000 ? 2 : 0);
}

// ---------- Replay Hooks ----------
void vka_fd_pass_begin(uint32_t w, uint32_t h, uint32_t layers, int classic, int area_cut,
                       uint32_t late_clears, uint32_t ncolor, const VkRenderingAttachmentInfo *ca,
                       const VkRenderingAttachmentInfo *da, const VkRenderingAttachmentInfo *sa,
                       vka_img *const *s_im, const uint32_t *s_lv, const uint32_t *s_l0,
                       const uint32_t *s_nl, const VkFormat *cf, const VkFormat df, const VkFormat sf) {
    if (!vka_fd_on()) return;
    pthread_mutex_lock(&g_mu);
    if (g_state != VKA_FD_RECORDING || !g_evs || g_nev >= VKA_FD_MAX_EVENTS) {
        g_cur_ev = -1;
        pthread_mutex_unlock(&g_mu);
        return;
    }
    int idx = g_nev++;
    vka_fd_ev *ev = &g_evs[idx];
    memset(ev, 0, sizeof *ev);
    ev->kind = 'R'; ev->idx = (uint32_t)idx; ev->sub = g_sub_idx;
    ev->w = w; ev->h = h; ev->layers = layers;
    ev->classic = (uint8_t)(classic != 0);
    ev->area_cut = (uint8_t)(area_cut != 0);
    ev->late_clears = late_clears;
    ev->ncolor = ncolor > 8 ? 8 : ncolor;
    for (uint32_t i = 0; i < ev->ncolor; i++) {
        if (!ca[i].imageView || !s_im[i]) continue;
        vka_fd_att *a = &ev->c_att[i];
        a->valid = 1;
        a->serial = s_im[i]->serial;
        a->nvn_fmt = (uint32_t)s_im[i]->d.format;
        a->vk_fmt = (int32_t)cf[i];
        a->lv = s_lv[i]; a->l0 = s_l0[i]; a->layers = s_nl[i];
        a->w = s_im[i]->w >> a->lv ? s_im[i]->w >> a->lv : 1;
        a->h = s_im[i]->h >> a->lv ? s_im[i]->h >> a->lv : 1;
        a->samples = s_im[i]->samples;
        a->load_op = map_load_op(ca[i].loadOp);
        a->store_op = map_store_op(ca[i].storeOp);
        memcpy(a->clear_f, ca[i].clearValue.color.float32, 16);
    }
    if ((da || sa) && s_im[8]) {
        vka_fd_att *a = &ev->d_att;
        a->valid = 1; a->is_depth = da != NULL; a->is_stencil = sa != NULL;
        a->serial = s_im[8]->serial;
        a->nvn_fmt = (uint32_t)s_im[8]->d.format;
        a->vk_fmt = (int32_t)(df ? df : sf);
        a->lv = s_lv[8]; a->l0 = s_l0[8]; a->layers = s_nl[8];
        a->w = s_im[8]->w >> a->lv ? s_im[8]->w >> a->lv : 1;
        a->h = s_im[8]->h >> a->lv ? s_im[8]->h >> a->lv : 1;
        a->samples = s_im[8]->samples;
        a->load_op = map_load_op((da ? da : sa)->loadOp);
        a->store_op = map_store_op((da ? da : sa)->storeOp);
        if (da) a->clear_d = da->clearValue.depthStencil.depth;
        if (sa) a->clear_s = sa->clearValue.depthStencil.stencil;
        ev->has_depth = da != NULL;
        ev->has_stencil = sa != NULL;
    }
    g_cur_ev = idx;
    pthread_mutex_unlock(&g_mu);
}

void vka_fd_draw(uint64_t vs, uint64_t fs, uint64_t gs, uint64_t tcs, uint64_t tes, uint64_t ms,
                 uint8_t topo, uint8_t cull, uint8_t dt, uint8_t dw, uint8_t dop,
                 uint8_t blend_mask, uint8_t write_mask, int indirect) {
    if (!vka_fd_on()) return;
    pthread_mutex_lock(&g_mu);
    if (g_state != VKA_FD_RECORDING || g_cur_ev < 0 || !g_evs) {
        pthread_mutex_unlock(&g_mu);
        return;
    }
    vka_fd_ev *ev = &g_evs[g_cur_ev];
    ev->draws++;
    if (indirect) ev->ind_draws++;
    vka_fd_shpair p = {vs, fs, gs, tcs, tes, ms, topo, cull, dt, dw, dop, blend_mask, write_mask, indirect ? 1 : 0, 1};
    vka_fd_ev_add_shader(ev, &p);
    pthread_mutex_unlock(&g_mu);
}

static int watch_record_image_locked(VkCommandBuffer cb, vka_img *im, uint32_t lv, uint32_t l0, uint8_t kind, uint8_t slot) {
    if (g_watch_used >= FD_WATCH_SLOTS || !g_watch_buf || !g_watch_map || !im) return 0;
    if (im->f.kind != 0 || im->samples != 1 || im->d.target == NVN_TEXTURE_TARGET_3D) return 0;
    int ws = g_watch_used;
    VkDeviceSize off = (VkDeviceSize)ws * 48u;
    uint32_t zero[12] = {0, 0, 0xffffffffu, 0, 0, 0, 0, 0, 0, 0, 0, 0};
    memcpy(g_watch_map + off, zero, sizeof zero);
    if (!vka_nan_scan_image(cb, im, lv, l0, g_watch_buf, off)) return 0;
    if (g_watch_meta) {
        g_watch_meta[ws] = (fd_watch_meta){
            .serial = im->serial, .w = im->w, .h = im->h, .sub = g_watch_sub_idx,
            .kind = kind, .slot = slot, .pad = 0
        };
    }
    g_watch_used++;
    return 1;
}

void vka_fd_pass_end(VkCommandBuffer cb, vka_img *const *cim, const uint32_t *clv, const uint32_t *cl0,
                     const uint8_t *cslot, int nci, uint8_t cwrote_mask, vka_img *dim, uint32_t dlv, uint32_t dl0, int dwrote) {
    if (!vka_fd_on()) return;
    pthread_mutex_lock(&g_mu);
    if (g_state == VKA_FD_WATCH_NAN) {
        if (g_watch_recording && !g_watch_hit && g_watch_buf && vka_nan_scan_ensure_ready()) {
            int any = 0;
            for (int i = 0; i < nci && i < 8 && g_watch_used < FD_WATCH_SLOTS; i++) {
                int slot = cslot ? (int)cslot[i] : i;
                if (slot < 0 || slot >= 8 || !((cwrote_mask >> slot) & 1)) continue;
                any |= watch_record_image_locked(cb, cim[i], clv[i], cl0[i], 'P', (uint8_t)slot);
            }
            if (any) vka_barrier(cb);
        }
        pthread_mutex_unlock(&g_mu);
        return;
    }
    if (g_state != VKA_FD_RECORDING || g_cur_ev < 0 || !g_evs) {
        g_cur_ev = -1;
        pthread_mutex_unlock(&g_mu);
        return;
    }
    int idx = g_cur_ev;
    g_cur_ev = -1;
    vka_fd_ev *ev = &g_evs[idx];
    g_write_gen++;

    int any_stat = 0;
    for (int i = 0; i < nci && i < 8; i++) {
        vka_img *im = cim[i];
        int slot = cslot ? (int)cslot[i] : i;
        if (!im || slot < 0 || slot >= 8) continue;
        int wrote = (cwrote_mask >> slot) & 1;
        ev->c_att[slot].wrote = (uint8_t)wrote;
        if (g_mode & VKA_FD_M_PASS) {
            record_stat(cb, idx, slot, im, clv[i], cl0[i]);
            any_stat = 1;
        }
        if ((g_mode & VKA_FD_M_TEX) && (wrote || ev->draws > 0)) {
            record_snap(cb, idx, slot, im, clv[i], cl0[i], 0, ev->c_png[slot]);
        }
    }
    if (dim && ev->has_depth) {
        ev->d_att.wrote = (uint8_t)(dwrote != 0);
        if ((g_mode & VKA_FD_M_TEX) && (dwrote || ev->draws > 0)) {
            record_snap(cb, idx, 8, dim, dlv, dl0, 1, ev->d_png);
        }
    }
    if (any_stat) vka_barrier(cb);
    pthread_mutex_unlock(&g_mu);
}

void vka_fd_dispatch(VkCommandBuffer cb, uint64_t cs_key, uint32_t gx, uint32_t gy, uint32_t gz,
                     int indirect, int skipped, vka_img *const *ims, int nimg) {
    if (!vka_fd_on()) return;
    pthread_mutex_lock(&g_mu);
    if (g_state == VKA_FD_WATCH_NAN) {
        if (!skipped && g_watch_recording && !g_watch_hit && g_watch_buf && vka_nan_scan_ensure_ready()) {
            int any = 0;
            for (int i = 0; i < nimg && i < 8 && g_watch_used < FD_WATCH_SLOTS; i++) {
                any |= watch_record_image_locked(cb, ims[i], 0, 0, 'C', (uint8_t)i);
            }
            if (any) vka_barrier(cb);
        }
        pthread_mutex_unlock(&g_mu);
        return;
    }
    if (g_state != VKA_FD_RECORDING || !g_evs || g_nev >= VKA_FD_MAX_EVENTS) {
        pthread_mutex_unlock(&g_mu);
        return;
    }
    int idx = g_nev++;
    vka_fd_ev *ev = &g_evs[idx];
    memset(ev, 0, sizeof *ev);
    ev->kind = 'C'; ev->idx = (uint32_t)idx; ev->sub = g_sub_idx;
    ev->cs_key = cs_key; ev->gx = gx; ev->gy = gy; ev->gz = gz;
    ev->indirect = (uint8_t)(indirect != 0);
    ev->draws = skipped ? 0 : 1;
    ev->skipped = skipped ? 1 : 0;
    ev->ncolor = (uint32_t)(nimg > 8 ? 8 : nimg);
    g_write_gen++;

    int any_stat = 0;
    if (!skipped) {
        for (int i = 0; i < nimg && i < 8; i++) {
            vka_img *im = ims[i];
            if (!im) continue;
            ev->c_att[i].valid = 1; ev->c_att[i].wrote = 1;
            ev->c_att[i].serial = im->serial;
            ev->c_att[i].vk_fmt = (int32_t)im->f.vk;
            ev->c_att[i].w = im->w; ev->c_att[i].h = im->h;
            ev->c_att[i].samples = im->samples;
            if (g_mode & VKA_FD_M_PASS) {
                record_stat(cb, idx, i, im, 0, 0);
                any_stat = 1;
            }
            if (g_mode & VKA_FD_M_TEX) {
                record_snap(cb, idx, i, im, 0, 0, 0, ev->c_png[i]);
            }
        }
    }
    if (any_stat) vka_barrier(cb);
    pthread_mutex_unlock(&g_mu);
}
#endif
