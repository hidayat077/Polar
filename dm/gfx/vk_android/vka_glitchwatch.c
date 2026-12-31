// Present-thread Temporal Glitch Watch ("A -> X -> A" detector, Milestone A).
// Piggybacks on vka_present.c's existing g_fr[k].fence — zero extra GPU waits,
// keeps vka_enc running so encoder-thread Heisenbugs remain observable, and uses
// < 2 MiB of temporary memory while active (0 bytes when idle).
#if defined(__ANDROID__)
#include "vka.h"
#include "vka_glitchwatch.h"
#include <errno.h>
#include <sys/stat.h>
#include <unistd.h>

_Atomic int vka_gw_active = 0;

enum {
    GW_RING_SLOTS = 4, // matches vka_present.c g_fr[4]
    GW_SLOT_RGBA_BYTES = VKA_GW_W * VKA_GW_H * 4,
    GW_BUF_BYTES = GW_RING_SLOTS * GW_SLOT_RGBA_BYTES, // ~921 KiB
};

static pthread_mutex_t g_gw_mu = PTHREAD_MUTEX_INITIALIZER;
static int g_gw_enabled = 0;
static int g_gw_sens = 1;
static int g_gw_max_events = VKA_GW_DEFAULT_MAX_EVENTS;
static int g_gw_events_fired = 0;
static int g_gw_cooldown = 0;
static int g_gw_mark_want = 0;
static char g_gw_mark_note[128];
static char g_gw_dir[1024];

// Vulkan resources (owned by present thread; freed lazily when disabled & idle)
static VkImage g_gw_blit_img = VK_NULL_HANDLE;
static VkDeviceMemory g_gw_blit_mem = VK_NULL_HANDLE;
static VkBuffer g_gw_buf = VK_NULL_HANDLE;
static VkDeviceMemory g_gw_buf_mem = VK_NULL_HANDLE;
static uint8_t *g_gw_map = NULL;
static int g_gw_slot_valid[GW_RING_SLOTS];
static uint64_t g_gw_slot_frame[GW_RING_SLOTS];
static int g_gw_slot_fmt[GW_RING_SLOTS];

// Rolling CPU RGB8 history (4 slots * ~172 KiB = ~691 KiB)
static uint8_t *g_gw_hist[GW_RING_SLOTS];
static uint64_t g_gw_hist_frame[GW_RING_SLOTS];
static uint64_t g_gw_hist_n = 0;

static void gw_mkdir_p(const char *path) {
    char tmp[1152];
    snprintf(tmp, sizeof tmp, "%s", path);
    for (char *p = tmp + 1; *p; p++) {
        if (*p == '/') { *p = 0; mkdir(tmp, 0755); *p = '/'; }
    }
    mkdir(tmp, 0755);
}

static void gw_free_vk_locked(void) {
    if (g_gw_buf) vk.vkDestroyBuffer(V.dev, g_gw_buf, NULL);
    if (g_gw_buf_mem) vk.vkFreeMemory(V.dev, g_gw_buf_mem, NULL);
    if (g_gw_blit_img) vk.vkDestroyImage(V.dev, g_gw_blit_img, NULL);
    if (g_gw_blit_mem) vk.vkFreeMemory(V.dev, g_gw_blit_mem, NULL);
    g_gw_buf = VK_NULL_HANDLE; g_gw_buf_mem = VK_NULL_HANDLE; g_gw_map = NULL;
    g_gw_blit_img = VK_NULL_HANDLE; g_gw_blit_mem = VK_NULL_HANDLE;
    memset(g_gw_slot_valid, 0, sizeof g_gw_slot_valid);
    for (int i = 0; i < GW_RING_SLOTS; i++) { free(g_gw_hist[i]); g_gw_hist[i] = NULL; }
    g_gw_hist_n = 0;
}

static int gw_ensure_resources_locked(void) {
    if (g_gw_buf && g_gw_blit_img && g_gw_hist[0]) return 1;
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = GW_BUF_BYTES, .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT};
    if (vk.vkCreateBuffer(V.dev, &bi, NULL, &g_gw_buf)) { g_gw_buf = VK_NULL_HANDLE; return 0; }
    VkMemoryRequirements bmr;
    vk.vkGetBufferMemoryRequirements(V.dev, g_gw_buf, &bmr);
    uint32_t bt = vka_mem_type(bmr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, 0);
    if (bt == UINT32_MAX) bt = vka_mem_type(bmr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0);
    VkMemoryAllocateInfo bai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = bmr.size, .memoryTypeIndex = bt};
    if (bt == UINT32_MAX || vk.vkAllocateMemory(V.dev, &bai, NULL, &g_gw_buf_mem) ||
        vk.vkBindBufferMemory(V.dev, g_gw_buf, g_gw_buf_mem, 0) ||
        vk.vkMapMemory(V.dev, g_gw_buf_mem, 0, VK_WHOLE_SIZE, 0, (void **)&g_gw_map)) {
        gw_free_vk_locked();
        return 0;
    }

    VkImageCreateInfo ii = {
        VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        .imageType = VK_IMAGE_TYPE_2D,
        .format = VK_FORMAT_R8G8B8A8_UNORM,
        .extent = {VKA_GW_W, VKA_GW_H, 1},
        .mipLevels = 1, .arrayLayers = 1,
        .samples = VK_SAMPLE_COUNT_1_BIT,
        .tiling = VK_IMAGE_TILING_OPTIMAL,
        .usage = VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
        .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED,
    };
    if (vk.vkCreateImage(V.dev, &ii, NULL, &g_gw_blit_img)) { gw_free_vk_locked(); return 0; }
    VkMemoryRequirements imr;
    vk.vkGetImageMemoryRequirements(V.dev, g_gw_blit_img, &imr);
    uint32_t it = vka_mem_type(imr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0);
    if (it == UINT32_MAX) it = vka_mem_type(imr.memoryTypeBits, 0, 0);
    VkMemoryAllocateInfo iai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = imr.size, .memoryTypeIndex = it};
    if (it == UINT32_MAX || vk.vkAllocateMemory(V.dev, &iai, NULL, &g_gw_blit_mem) ||
        vk.vkBindImageMemory(V.dev, g_gw_blit_img, g_gw_blit_mem, 0)) {
        gw_free_vk_locked();
        return 0;
    }

    for (int i = 0; i < GW_RING_SLOTS; i++) {
        g_gw_hist[i] = (uint8_t *)malloc(VKA_GW_RGB_BYTES);
        if (!g_gw_hist[i]) { gw_free_vk_locked(); return 0; }
    }
    return 1;
}

typedef struct {
    int idx;
    uint64_t f_prev, f_cur, f_next;
    vka_gw_result res;
    char dir[1024];
    char note[128];
    char driver[256];
    char switches[512];
    char bb_report[2048];
    uint8_t *rgb_prev, *rgb_cur, *rgb_next;
} gw_job;

static void *gw_writer_main(void *arg) {
    gw_job *j = (gw_job *)arg;
    pthread_setname_np(pthread_self(), "vk-gwatch");
    char ed[1152], path[1280];
    snprintf(ed, sizeof ed, "%s/event-%02d-f%llu", j->dir, j->idx, (unsigned long long)j->f_cur);
    gw_mkdir_p(ed);

    snprintf(path, sizeof path, "%s/f%llu_prev.png", ed, (unsigned long long)j->f_prev);
    vka_png_rgb(path, j->rgb_prev, VKA_GW_W, VKA_GW_H);
    snprintf(path, sizeof path, "%s/f%llu_glitch.png", ed, (unsigned long long)j->f_cur);
    vka_png_rgb(path, j->rgb_cur, VKA_GW_W, VKA_GW_H);
    snprintf(path, sizeof path, "%s/f%llu_next.png", ed, (unsigned long long)j->f_next);
    vka_png_rgb(path, j->rgb_next, VKA_GW_W, VKA_GW_H);

    uint8_t *diff = (uint8_t *)malloc(VKA_GW_RGB_BYTES);
    if (diff) {
        vka_gw_make_diff_rgb(j->rgb_prev, j->rgb_cur, j->rgb_next, diff, VKA_GW_W, VKA_GW_H);
        snprintf(path, sizeof path, "%s/f%llu_diff.png", ed, (unsigned long long)j->f_cur);
        vka_png_rgb(path, diff, VKA_GW_W, VKA_GW_H);
        free(diff);
    }

    snprintf(path, sizeof path, "%s/report.txt", ed);
    FILE *fp = fopen(path, "w");
    if (fp) {
        fprintf(fp, "event: %d\nkind: %s\n", j->idx, vka_gw_kind_name(j->res.kind));
        if (j->note[0]) fprintf(fp, "note: %s\n", j->note);
        fprintf(fp, "frames: prev=%llu glitch=%llu next=%llu\n",
                (unsigned long long)j->f_prev, (unsigned long long)j->f_cur, (unsigned long long)j->f_next);
        fprintf(fp, "hot_tiles: %d/%d\n", j->res.hot_tiles, VKA_GW_NTILES);
        fprintf(fp, "d_prev=%.2f d_next=%.2f d_bridge=%.2f\n", j->res.d_prev, j->res.d_next, j->res.d_bridge);
        fprintf(fp, "bbox: (%d,%d)-(%d,%d)\n", j->res.x0, j->res.y0, j->res.x1, j->res.y1);
        fprintf(fp, "dom_rgb: (%u,%u,%u)\n", j->res.dom_r, j->res.dom_g, j->res.dom_b);
        fprintf(fp, "driver: %s\n", j->driver[0] ? j->driver : "unknown");
        fprintf(fp, "switches: %s\n\n", j->switches[0] ? j->switches : "none");
        fprintf(fp, "blackbox:\n%s", j->bb_report);
        fclose(fp);
        chmod(path, 0644);
    }
    VLOG("glitch_watch #%d saved → %s", j->idx, ed);
    free(j->rgb_prev); free(j->rgb_cur); free(j->rgb_next); free(j);
    return NULL;
}

static void gw_spawn_dump_locked(uint64_t f_prev, uint64_t f_cur, uint64_t f_next,
                                 const uint8_t *p_prev, const uint8_t *p_cur, const uint8_t *p_next,
                                 const vka_gw_result *res, const char *note) {
    gw_job *j = (gw_job *)calloc(1, sizeof *j);
    if (!j) return;
    j->rgb_prev = (uint8_t *)malloc(VKA_GW_RGB_BYTES);
    j->rgb_cur  = (uint8_t *)malloc(VKA_GW_RGB_BYTES);
    j->rgb_next = (uint8_t *)malloc(VKA_GW_RGB_BYTES);
    if (!j->rgb_prev || !j->rgb_cur || !j->rgb_next) {
        free(j->rgb_prev); free(j->rgb_cur); free(j->rgb_next); free(j);
        return;
    }
    memcpy(j->rgb_prev, p_prev, VKA_GW_RGB_BYTES);
    memcpy(j->rgb_cur,  p_cur,  VKA_GW_RGB_BYTES);
    memcpy(j->rgb_next, p_next, VKA_GW_RGB_BYTES);
    j->idx = ++g_gw_events_fired;
    j->f_prev = f_prev; j->f_cur = f_cur; j->f_next = f_next;
    j->res = *res;
    if (!g_gw_dir[0]) snprintf(g_gw_dir, sizeof g_gw_dir, "%s/glitchwatch-%llu", vka_ctl_dir(), (unsigned long long)f_cur);
    snprintf(j->dir, sizeof j->dir, "%s", g_gw_dir);
    if (note && note[0]) snprintf(j->note, sizeof j->note, "%s", note);
    snprintf(j->driver, sizeof j->driver, "%s", V.driver_desc[0] ? V.driver_desc : V.props.deviceName);
    vka_ctl_switches_str(j->switches, sizeof j->switches);
    vka_bb_snapshot_report(f_cur, j->bb_report, sizeof j->bb_report);

    VLOG("glitch_watch #%d: frame %llu [%s] hot_tiles=%d/%d d_prev=%.1f d_next=%.1f d_bridge=%.1f "
         "bbox=(%d,%d)-(%d,%d) dom_rgb=(%u,%u,%u)%s%s → %s/event-%02d-f%llu",
         j->idx, (unsigned long long)f_cur, vka_gw_kind_name(res->kind),
         res->hot_tiles, VKA_GW_NTILES, res->d_prev, res->d_next, res->d_bridge,
         res->x0, res->y0, res->x1, res->y1,
         res->dom_r, res->dom_g, res->dom_b,
         j->note[0] ? " note=" : "", j->note,
         j->dir, j->idx, (unsigned long long)f_cur);
    VLOG("glitch_watch #%d blackbox:\n%s", j->idx, j->bb_report);

    pthread_t th;
    if (!pthread_create(&th, NULL, gw_writer_main, j)) pthread_detach(th);
    else { free(j->rgb_prev); free(j->rgb_cur); free(j->rgb_next); free(j); }
}

void vka_gwatch_start(const char *dir, int max_events, int sens) {
    pthread_mutex_lock(&g_gw_mu);
    if (max_events <= 0) max_events = VKA_GW_DEFAULT_MAX_EVENTS;
    if (max_events > VKA_GW_MAX_EVENTS_HARD) max_events = VKA_GW_MAX_EVENTS_HARD;
    if (sens < 1 || sens > 3) sens = VKA_ENV("DM_VK_GWATCH_SENS", 1);
    if (sens < 1 || sens > 3) sens = 1;
    g_gw_max_events = max_events;
    g_gw_sens = sens;
    g_gw_events_fired = 0;
    g_gw_cooldown = 0;
    g_gw_mark_want = 0;
    g_gw_hist_n = 0;
    memset(g_gw_slot_valid, 0, sizeof g_gw_slot_valid);
    if (dir && *dir) snprintf(g_gw_dir, sizeof g_gw_dir, "%s", dir);
    else g_gw_dir[0] = 0;
    g_gw_enabled = 1;
    atomic_store_explicit(&vka_gw_active, 1, memory_order_release);
    pthread_mutex_unlock(&g_gw_mu);
    VLOG("ctl: glitch_watch armed (A->X->A 320x180, max_events=%d, sens=%d, dir=%s)",
         max_events, sens, (dir && *dir) ? dir : "<auto>");
}

void vka_gwatch_stop(void) {
    pthread_mutex_lock(&g_gw_mu);
    g_gw_enabled = 0;
    atomic_store_explicit(&vka_gw_active, 0, memory_order_release);
    pthread_mutex_unlock(&g_gw_mu);
    VLOG("ctl: glitch_watch stopped (events captured: %d)", g_gw_events_fired);
}

void vka_gwatch_mark(const char *note) {
    pthread_mutex_lock(&g_gw_mu);
    if (!g_gw_enabled) {
        VLOG("ctl: glitch_mark: glitch_watch is not active");
        pthread_mutex_unlock(&g_gw_mu);
        return;
    }
    g_gw_mark_want = 1;
    snprintf(g_gw_mark_note, sizeof g_gw_mark_note, "%s", (note && *note) ? note : "manual");
    pthread_mutex_unlock(&g_gw_mu);
    VLOG("ctl: glitch_mark queued (%s)", (note && *note) ? note : "manual");
}

void vka_gwatch_init(void) {
    if (VKA_ENV("DM_VK_GWATCH", 0) > 0) {
        vka_gwatch_start(NULL, VKA_GW_DEFAULT_MAX_EVENTS, VKA_ENV("DM_VK_GWATCH_SENS", 1));
    }
}

void vka_gwatch_consume(int k) {
    if (k < 0 || k >= GW_RING_SLOTS) return;
    pthread_mutex_lock(&g_gw_mu);
    if (!g_gw_enabled) {
        g_gw_slot_valid[k] = 0;
        int any_valid = 0;
        for (int i = 0; i < GW_RING_SLOTS; i++) if (g_gw_slot_valid[i]) { any_valid = 1; break; }
        if (!any_valid && (g_gw_buf || g_gw_blit_img)) gw_free_vk_locked();
        pthread_mutex_unlock(&g_gw_mu);
        return;
    }
    if (!g_gw_slot_valid[k] || !g_gw_map || !g_gw_hist[0]) {
        pthread_mutex_unlock(&g_gw_mu);
        return;
    }
    g_gw_slot_valid[k] = 0;
    int swap_rb = vka_swap_rb();
    const uint8_t *src = g_gw_map + (size_t)k * GW_SLOT_RGBA_BYTES;
    int hslot = (int)(g_gw_hist_n % GW_RING_SLOTS);
    uint8_t *dst = g_gw_hist[hslot];
    size_t npx = (size_t)VKA_GW_W * (size_t)VKA_GW_H;
    if (swap_rb) {
        for (size_t i = 0; i < npx; i++) {
            dst[i * 3]     = src[i * 4 + 2];
            dst[i * 3 + 1] = src[i * 4 + 1];
            dst[i * 3 + 2] = src[i * 4];
        }
    } else {
        for (size_t i = 0; i < npx; i++) {
            dst[i * 3]     = src[i * 4];
            dst[i * 3 + 1] = src[i * 4 + 1];
            dst[i * 3 + 2] = src[i * 4 + 2];
        }
    }
    g_gw_hist_frame[hslot] = g_gw_slot_frame[k];
    g_gw_hist_n++;

    if (g_gw_hist_n >= 3) {
        int i_prev = (int)((g_gw_hist_n - 3) % GW_RING_SLOTS);
        int i_cur  = (int)((g_gw_hist_n - 2) % GW_RING_SLOTS);
        int i_next = (int)((g_gw_hist_n - 1) % GW_RING_SLOTS);
        if (g_gw_mark_want) {
            g_gw_mark_want = 0;
            vka_gw_result mr;
            memset(&mr, 0, sizeof mr);
            mr.triggered = 1; mr.kind = VKA_GW_KIND_MANUAL;
            mr.x1 = VKA_GW_W; mr.y1 = VKA_GW_H;
            gw_spawn_dump_locked(g_gw_hist_frame[i_prev], g_gw_hist_frame[i_cur], g_gw_hist_frame[i_next],
                                 g_gw_hist[i_prev], g_gw_hist[i_cur], g_gw_hist[i_next], &mr, g_gw_mark_note);
        } else if (g_gw_cooldown > 0) {
            g_gw_cooldown--;
        } else if (g_gw_events_fired < g_gw_max_events) {
            int sens = VKA_ENV("DM_VK_GWATCH_SENS", g_gw_sens);
            vka_gw_result res = vka_gw_detect(g_gw_hist[i_prev], g_gw_hist[i_cur], g_gw_hist[i_next],
                                              VKA_GW_W, VKA_GW_H, sens);
            if (res.triggered) {
                gw_spawn_dump_locked(g_gw_hist_frame[i_prev], g_gw_hist_frame[i_cur], g_gw_hist_frame[i_next],
                                     g_gw_hist[i_prev], g_gw_hist[i_cur], g_gw_hist[i_next], &res, NULL);
                g_gw_cooldown = VKA_GW_COOLDOWN_FRAMES;
                if (g_gw_events_fired >= g_gw_max_events) {
                    VLOG("ctl: glitch_watch reached max_events=%d, auto-stopping", g_gw_max_events);
                    g_gw_enabled = 0;
                    atomic_store_explicit(&vka_gw_active, 0, memory_order_release);
                }
            }
        }
    }
    pthread_mutex_unlock(&g_gw_mu);
}

void vka_gwatch_record(VkCommandBuffer cb, int k, vka_img *im, VkFormat fmt,
                       int cx, int cy, int cw, int ch, uint64_t frame) {
    if (!vka_gw_on() || k < 0 || k >= GW_RING_SLOTS || !im || !im->inited) return;
    if (im->aspect != VK_IMAGE_ASPECT_COLOR_BIT || im->f.kind != 0 || im->samples != 1) return;
    if (cx < 0 || cy < 0 || cw <= 0 || ch <= 0 || (uint32_t)(cx + cw) > im->w || (uint32_t)(cy + ch) > im->h) {
        cx = 0; cy = 0; cw = (int)im->w; ch = (int)im->h;
    }
    pthread_mutex_lock(&g_gw_mu);
    if (!g_gw_enabled || !gw_ensure_resources_locked()) {
        pthread_mutex_unlock(&g_gw_mu);
        return;
    }
    vka_barrier(cb);
    vka_img_barrier(cb, g_gw_blit_img, VK_IMAGE_ASPECT_COLOR_BIT,
                    VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
    int y0 = cy, y1 = cy + ch;
    if (vka_origin_ll()) { y0 = cy + ch; y1 = cy; }
    VkImageBlit bl = {
        {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {{cx, y0, 0}, {cx + cw, y1, 1}},
        {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {{0, 0, 0}, {VKA_GW_W, VKA_GW_H, 1}},
    };
    vk.vkCmdBlitImage(cb, im->img, VK_IMAGE_LAYOUT_GENERAL,
                      g_gw_blit_img, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                      1, &bl, VK_FILTER_LINEAR);
    vka_img_barrier(cb, g_gw_blit_img, VK_IMAGE_ASPECT_COLOR_BIT,
                    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
    VkBufferImageCopy cp = {
        .bufferOffset = (VkDeviceSize)k * GW_SLOT_RGBA_BYTES,
        .bufferRowLength = 0, .bufferImageHeight = 0,
        .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
        .imageOffset = {0, 0, 0},
        .imageExtent = {VKA_GW_W, VKA_GW_H, 1},
    };
    vk.vkCmdCopyImageToBuffer(cb, g_gw_blit_img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, g_gw_buf, 1, &cp);
    VkMemoryBarrier mb = {
        VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_HOST_READ_BIT,
    };
    vk.vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                            0, 1, &mb, 0, NULL, 0, NULL);
    g_gw_slot_valid[k] = 1;
    g_gw_slot_frame[k] = frame;
    g_gw_slot_fmt[k] = (int)fmt;
    pthread_mutex_unlock(&g_gw_mu);
}
#endif
