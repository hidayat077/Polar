// Frame generation in the present (ZeroFG 1.3, dm/third_party/zerofg, Apache-2.0 OR GPL-2.0-or-later; pacer in vka_fg_pacer.c from Eden, GPL-3.0-or-later):
// the present thread hands each game frame here before it presents it (vka_fg_frame, one call in vka_present.c present_main). The frame's picture (the window texture's
// crop) is copied or blitted into a 2-image RGBA8 input ring in GENERAL layout, and the generated frames between the previous game frame and this one are written directly
// to images of their own (ZEROFG_DF_DIRECT_RGBA8=ON), which the present shows before the game frame, each held for an equal share of the game's measured frame interval
// (display timing). The work is one command buffer per game frame on the replay's queue: it waits for the frame's own timeline value as the present does, and the presents
// after it read the outputs in queue order behind a full barrier. Off by default; shaders are built in (no external DLL). Without NX_ZEROFG every call reports "not in this build".
// Settings: DM_FG=1, DM_FG_MULT=2..4, DM_FG_TARGET=0|fps, DM_FG_BACKEND=auto|compat, DM_FG_MIN_FPS=30, DM_FG_DUMP=<n>, changed while running by
// nxhost_framegen_set (the launcher's in-game settings) or DM_CTL.
#if defined(__ANDROID__)
#include "vka.h"
#include "vk_android.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <math.h>
#ifdef NX_ZEROFG
#include "vka_fg_pacer.h"
#include "vka_zerofg.h"
#endif

static _Atomic int g_on = -1, g_mult = 2, g_target, g_backend, g_state;   // g_backend: 0 auto (fallback compat), 1 compat; g_state: 0 off, 1 generating, 2 on and not generating, -1 unavailable
static char g_reason[256] = "off";
static pthread_mutex_t g_rmu = PTHREAD_MUTEX_INITIALIZER;
static void reason(const char *fmt, const char *a) { pthread_mutex_lock(&g_rmu); snprintf(g_reason, sizeof g_reason, fmt, a); pthread_mutex_unlock(&g_rmu); }

static int parse_backend(const char *s) { return s && (!strcmp(s, "compat") || !strcmp(s, "1")) ? 1 : 0; }

static void settings_init(void) {
    int exp = -1;
    if (atomic_load(&g_on) != -1) return;
    const char *e;
    if ((e = getenv("DM_FG_MULT"))) {
        int m = atoi(e);
        atomic_store(&g_mult, m < 2 ? 2 : m > 4 ? 4 : m);
    }
    if ((e = getenv("DM_FG_TARGET"))) {
        int t = atoi(e);
        atomic_store(&g_target, t < 0 ? 0 : t);
    }
    if ((e = getenv("DM_FG_BACKEND"))) atomic_store(&g_backend, parse_backend(e));
    e = getenv("DM_FG");
    atomic_compare_exchange_strong(&g_on, &exp, e && atoi(e) ? 1 : 0);
}

void vka_fg_get(int *on, int *mult, int *target, int *backend) {
    settings_init();
    if (on) *on = atomic_load(&g_on) > 0 ? 1 : 0;
    if (mult) *mult = atomic_load(&g_mult);
    if (target) *target = atomic_load(&g_target);
    if (backend) *backend = atomic_load(&g_backend) ? 1 : 0;
}

void nxhost_framegen_set(int on, int multiplier, int target_rate, int backend) {
    atomic_store(&g_mult, multiplier < 2 ? 2 : multiplier > 4 ? 4 : multiplier);
    atomic_store(&g_target, target_rate < 0 ? 0 : target_rate);
    atomic_store(&g_backend, backend ? 1 : 0);
    atomic_store(&g_on, on ? 1 : 0);
    VLOG("frame generation: %s, x%d, target %d fps, backend %s",
         on ? "on" : "off", atomic_load(&g_mult), atomic_load(&g_target),
         atomic_load(&g_backend) ? "compat" : "auto");
}

int nxhost_framegen_status(char *buf, int n) {
    settings_init();
    int st = atomic_load(&g_state);
    if (buf && n > 0) { pthread_mutex_lock(&g_rmu); snprintf(buf, (size_t)n, "%s", g_reason); pthread_mutex_unlock(&g_rmu); }
    return st;
}

#ifndef NX_ZEROFG
int vka_fg_frame(uint64_t serial, const int *crop, double period, uint64_t fence, int format, vka_img **gen, double *hold, double *out_period) {
    (void)serial; (void)crop; (void)period; (void)fence; (void)format; (void)gen;
    settings_init(); *hold = 0; *out_period = 0;
    if (atomic_load(&g_on) > 0) { atomic_store(&g_state, -1); reason("%s", "not in this build (built without NX_ZEROFG)"); vka_fps_fg(-1, 1); }
    return 0;
}
#else
// ZeroFG caps frame_context_count at 8; with NFG=2 and VKA_FG_MAX=3 at most 6 slots are live concurrently (ctx_idx = k * VKA_FG_MAX + g).
enum { NFG = 2, ZFG_CONTEXTS = 8 };
static const VkImageUsageFlags IN_USAGE = VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
static const VkImageUsageFlags OUT_USAGE = VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;

static struct {
    int state;                                     // 0 not tried, 1 device checked, -1 unavailable
    vka_zfg *zfg; VkExtent2D ext; int backend;
    VkImage in[2]; VkDeviceMemory in_mem[2]; VkImageView in_view[2];
    uint64_t seq, prev_seq; uint32_t in_toggle; int have_prev;
    vka_img *out[VKA_FG_MAX]; VkImageView out_view[VKA_FG_MAX];
    VkCommandPool pool; struct { VkCommandBuffer cb; VkFence fence; vka_img *held; } fr[NFG]; unsigned fi;
    vka_fg_pacer pacer; uint64_t count; uint32_t warm_streak;
    double out_period, longer_since;               // the output period the window's frame rate is set for, and since when a longer one is wanted
} F;

static double mono_s(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static void unavailable(const char *why, const char *a) { F.state = -1; reason(why, a); atomic_store(&g_state, -1); VRED("frame generation unavailable: %s", g_reason); }

// Check ZeroFG 1.3's Vulkan 1.3 requirements against actual enabled device features (vka_dev.c) and optimal format support.
static int device_ok(void) {
    const char *miss = V.props.apiVersion < VK_API_VERSION_1_3 ? "Vulkan 1.3"
                     : !V.sync2 ? "synchronization2"
                     : !V.storage_ext_fmt ? "shaderStorageImageExtendedFormats"
                     : NULL;
    static const struct { VkFormat fmt; VkFormatFeatureFlags need; const char *name; } req[] = {
        {VK_FORMAT_R16_SFLOAT,           VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT | VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT, "R16F storage/sampled-linear"},
        {VK_FORMAT_R16G16B16A16_SFLOAT,  VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT | VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT, "RGBA16F storage/sampled-linear"},
        {VK_FORMAT_A2B10G10R10_UNORM_PACK32, VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT | VK_FORMAT_FEATURE_BLIT_SRC_BIT,                  "A2B10G10R10 storage/blit-src"},
        {VK_FORMAT_R8G8B8A8_UNORM,       VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT | VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT | VK_FORMAT_FEATURE_BLIT_DST_BIT, "RGBA8 storage/sampled-linear/blit-dst"},
    };
    for (size_t i = 0; i < sizeof req / sizeof *req && !miss; i++) {
        VkFormatProperties fp;
        vk.vkGetPhysicalDeviceFormatProperties(V.pd, req[i].fmt, &fp);
        if ((fp.optimalTilingFeatures & req[i].need) != req[i].need) miss = req[i].name;
    }
    if (miss) { unavailable("the GPU lacks %s", miss); return 0; }
    return 1;
}

static int load(void) {
    if (F.state) return F.state > 0;
    if (!device_ok()) return 0;
    F.state = 1;
    return 1;
}

static void teardown(void) {
    if (!F.zfg && !F.out[0] && !F.in[0]) return;
    vka_queue_idle();   // (a CPU wait: a gate holding the queue opens, vka_dev.c)
    for (int i = 0; i < NFG; i++) if (F.fr[i].held) { vka_tex_drop(F.fr[i].held); F.fr[i].held = NULL; }
    vka_zfg_destroy(F.zfg); F.zfg = NULL;
    for (int i = 0; i < 2; i++) {
        if (F.in_view[i]) { vk.vkDestroyImageView(V.dev, F.in_view[i], NULL); F.in_view[i] = VK_NULL_HANDLE; }
        if (F.in[i]) { vk.vkDestroyImage(V.dev, F.in[i], NULL); F.in[i] = VK_NULL_HANDLE; }
        if (F.in_mem[i]) { vk.vkFreeMemory(V.dev, F.in_mem[i], NULL); F.in_mem[i] = VK_NULL_HANDLE; }
    }
    for (int i = 0; i < VKA_FG_MAX; i++) {
        if (F.out_view[i]) vk.vkDestroyImageView(V.dev, F.out_view[i], NULL);
        F.out_view[i] = VK_NULL_HANDLE;
        if (F.out[i]) vka_tex_drop(F.out[i]);   // the last reference: destroyed by vka_tex.c (with the views the present made of it)
        F.out[i] = NULL;
    }
    vka_fg_pacer_reset(&F.pacer);
    F.count = 0; F.warm_streak = 0; F.seq = 1; F.prev_seq = 0; F.in_toggle = 0; F.have_prev = 0;
    F.out_period = 0; F.longer_since = 0;
}

static int in_new(VkExtent2D e, VkImage *img, VkDeviceMemory *mem, VkImageView *view) {
    VkImageCreateInfo ci = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D, .format = VK_FORMAT_R8G8B8A8_UNORM,
        .extent = {e.width, e.height, 1}, .mipLevels = 1, .arrayLayers = 1, .samples = VK_SAMPLE_COUNT_1_BIT,
        .tiling = VK_IMAGE_TILING_OPTIMAL, .usage = IN_USAGE};
    VkResult r = vk.vkCreateImage(V.dev, &ci, NULL, img);
    VkMemoryRequirements mr = {0};
    if (!r) vk.vkGetImageMemoryRequirements(V.dev, *img, &mr);
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size,
        .memoryTypeIndex = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0)};
    if (!r && ai.memoryTypeIndex == UINT32_MAX) r = VK_ERROR_OUT_OF_DEVICE_MEMORY;
    if (!r) r = vk.vkAllocateMemory(V.dev, &ai, NULL, mem);
    if (!r) r = vk.vkBindImageMemory(V.dev, *img, *mem, 0);
    VkImageViewCreateInfo vi = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = *img, .viewType = VK_IMAGE_VIEW_TYPE_2D,
        .format = VK_FORMAT_R8G8B8A8_UNORM, .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
    if (!r) r = vk.vkCreateImageView(V.dev, &vi, NULL, view);
    if (r) { VRED("frame generation: input image %ux%u: %d", e.width, e.height, r); return 0; }
    return 1;
}

// An output as a vka_img, so the present shows it as it shows the window texture (blit or the rotated copy) and keeps it alive while it reads it
static vka_img *out_new(VkExtent2D e, int i, VkImageView *view) {
    vka_img *im = calloc(1, sizeof *im);
    if (!im) return NULL;
    im->serial = 0xF6000000ull + (uint64_t)i; im->refs = 1; im->inited = 1; im->gpu_owned = 1;
    im->f = (vka_fmt){VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_UNORM, 0, 0, 4, 1, 1};
    im->d.target = NVN_TEXTURE_TARGET_2D; im->d.width = e.width; im->d.height = e.height;
    im->usage = OUT_USAGE;
    im->aspect = VK_IMAGE_ASPECT_COLOR_BIT; im->w = e.width; im->h = e.height; im->depth = im->layers = im->levels = im->samples = 1;
    VkImageCreateInfo ci = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D, .format = im->f.vk, .extent = {e.width, e.height, 1}, .mipLevels = 1, .arrayLayers = 1,
        .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_OPTIMAL, .usage = im->usage};
    VkResult r = vk.vkCreateImage(V.dev, &ci, NULL, &im->img);
    VkMemoryRequirements mr = {0}; if (!r) vk.vkGetImageMemoryRequirements(V.dev, im->img, &mr);
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0)};
    if (!r && ai.memoryTypeIndex == UINT32_MAX) r = VK_ERROR_OUT_OF_DEVICE_MEMORY;
    if (!r) r = vk.vkAllocateMemory(V.dev, &ai, NULL, &im->m.dm);   // its own allocation (vka_imem with no block; size 0: not in the image memory stats)
    if (!r) r = vk.vkBindImageMemory(V.dev, im->img, im->m.dm, 0);
    VkImageViewCreateInfo vi = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = im->img, .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = im->f.vk, .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
    if (!r) r = vk.vkCreateImageView(V.dev, &vi, NULL, view);
    if (r) { VRED("frame generation: output image %ux%u: %d", e.width, e.height, r); vka_tex_drop(im); return NULL; }
    return im;
}

static int ensure_pool(void) {
    if (F.pool) return 1;
    VkCommandPoolCreateInfo pi = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = V.qf};
    VkResult r = vk.vkCreateCommandPool(V.dev, &pi, NULL, &F.pool);
    if (r) { VRED("frame generation: command pool: %d", r); return 0; }
    return 1;
}

// Newly created images start in UNDEFINED; transition F.in[0..1] and F.out[0..VKA_FG_MAX-1] to GENERAL once after rebuild().
static int init_layouts(void) {
    if (!ensure_pool()) return 0;
    static VkCommandBuffer icb;   // reused across rebuilds (the dispatch table has no vkFreeCommandBuffers)
    if (!icb) {
        VkCommandBufferAllocateInfo ca = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = F.pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
        VkResult r = vk.vkAllocateCommandBuffers(V.dev, &ca, &icb);
        if (r) { VRED("frame generation: init command buffer: %d", r); return 0; }
    }
    vk.vkResetCommandBuffer(icb, 0);
    VkFence fe = VK_NULL_HANDLE;
    VkFenceCreateInfo fi = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    VkResult r = vk.vkCreateFence(V.dev, &fi, NULL, &fe);
    if (!r) {
        VkCommandBufferBeginInfo cbi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
        vk.vkBeginCommandBuffer(icb, &cbi);
        VkImageMemoryBarrier bars[2 + VKA_FG_MAX];
        int nb = 0;
        for (int i = 0; i < 2; i++) {
            bars[nb++] = (VkImageMemoryBarrier){VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .srcAccessMask = 0,
                .dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT | VK_ACCESS_SHADER_READ_BIT,
                .oldLayout = VK_IMAGE_LAYOUT_UNDEFINED, .newLayout = VK_IMAGE_LAYOUT_GENERAL,
                .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
                .image = F.in[i], .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
        }
        for (int i = 0; i < VKA_FG_MAX; i++) {
            bars[nb++] = (VkImageMemoryBarrier){VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .srcAccessMask = 0,
                .dstAccessMask = VK_ACCESS_SHADER_WRITE_BIT | VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_TRANSFER_READ_BIT,
                .oldLayout = VK_IMAGE_LAYOUT_UNDEFINED, .newLayout = VK_IMAGE_LAYOUT_GENERAL,
                .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
                .image = F.out[i]->img, .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
        }
        vk.vkCmdPipelineBarrier(icb, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, NULL, 0, NULL, (uint32_t)nb, bars);
        vk.vkEndCommandBuffer(icb);
        VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &icb};
        pthread_mutex_lock(&V.qmu); r = vk.vkQueueSubmit(V.q, 1, &si, fe); pthread_mutex_unlock(&V.qmu);
        if (!r) r = vk.vkWaitForFences(V.dev, 1, &fe, VK_TRUE, 2000000000ull);
    }
    if (fe) vk.vkDestroyFence(V.dev, fe, NULL);
    if (r) { VRED("frame generation: initial layout transition failed: %d", r); return 0; }
    return 1;
}

static VkFormat raw_unorm_twin(VkFormat f) {   // as vka_present.c's
    switch (f) {
    case VK_FORMAT_R8G8B8A8_SRGB: return VK_FORMAT_R8G8B8A8_UNORM;
    case VK_FORMAT_B8G8R8A8_SRGB: return VK_FORMAT_B8G8R8A8_UNORM;
    case VK_FORMAT_A8B8G8R8_SRGB_PACK32: return VK_FORMAT_A8B8G8R8_UNORM_PACK32;
    default: return f;
    }
}
// The window texture's own format when it shares an image of another format (vka_tex.c same_shape; vka_present.c present_fmt presents it through a view in that format),
// else VK_FORMAT_UNDEFINED. Fire Emblem Fortune's Weave's RGBA8 window textures can lie over its A2B10G10R10 target's image when that image is still alive at their first
// use: a blit reads the image's format, the chain got the RGBA8 bits as 10:10:10:2, and every generated frame was blue/violet noise while the game's own frames were clean.
// DM_VK_FG_OWNFMT=0 (live) blits in the image's format as before (A/B)
static VkFormat own_fmt(const vka_img *im, int format) {
    VkFormat own = raw_unorm_twin(im->f.vk); vka_fmt wf;
    if (!format || !VKA_ENV("DM_VK_FG_OWNFMT", 1) || !vka_fmt_of(format, &wf)) return VK_FORMAT_UNDEFINED;
    VkFormat w = raw_unorm_twin(wf.vk);
    if (w == own || !(vkfl_has(&im->fl, im->f.vk, w) || vkfl_has(&im->fl, im->f.vk, wf.vk))) return VK_FORMAT_UNDEFINED;
    return w;
}

static int rebuild_now(VkExtent2D e, int backend);
// On the present thread, which the game's thread waits for: the gates' time stands still meanwhile (vka_gate_host_stall), or a GPU wait for the game's next signal
// ran out during pipeline creation and banned its event for the rest of the run
static int rebuild(VkExtent2D e, int backend) { vka_gate_host_stall(1); int ok = rebuild_now(e, backend); vka_gate_host_stall(0); return ok; }
static int rebuild_now(VkExtent2D e, int backend) {
    teardown();
    for (int i = 0; i < 2; i++) {
        if (!in_new(e, &F.in[i], &F.in_mem[i], &F.in_view[i])) { teardown(); return 0; }
    }
    for (int i = 0; i < VKA_FG_MAX; i++) {
        if (!(F.out[i] = out_new(e, i, &F.out_view[i]))) { teardown(); return 0; }
    }
    if (!init_layouts()) { teardown(); return 0; }

    uint64_t t0 = now_ns();
    uint32_t eff_api = V.props.apiVersion < VK_API_VERSION_1_3 ? V.props.apiVersion : VK_API_VERSION_1_3;
    vka_zfg_create_info ci = {
        .instance = V.inst,
        .physical_device = V.pd,
        .device = V.dev,
        .get_instance_proc_addr = vk.vkGetInstanceProcAddr,
        .effective_api_version = eff_api,
        .frame_context_count = ZFG_CONTEXTS,
        .backend = backend,
        .synchronization2 = V.sync2,
        .storage_image_extended_formats = V.storage_ext_fmt,
        .shader_float16 = V.float16,
        .subgroup_size = V.subgroup_size,
        .subgroup_min_size = V.subgroup_min,
        .subgroup_max_size = V.subgroup_max,
        .subgroup_supported_stages = V.subgroup_stages,
        .subgroup_supported_operations = V.subgroup_ops,
    };
    int used_compat = 0;
    char err[200] = "";
    F.zfg = vka_zfg_create(&ci, &used_compat, err, sizeof err);
    if (!F.zfg) {
        VRED("frame generation: ZeroFG create failed: %s", err[0] ? err : "unknown error");
        teardown();
        return 0;
    }
    int r = vka_zfg_resize(F.zfg, e.width, e.height, VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_UNORM);
    if (r != VKA_ZFG_OK) {
        VRED("frame generation: ZeroFG resize %ux%u failed: %s (%d)", e.width, e.height, vka_zfg_status_name(r), r);
        teardown();
        return 0;
    }
    F.ext = e; F.backend = backend; F.seq = 1; F.prev_seq = 0; F.in_toggle = 0; F.have_prev = 0;
    int actual_compat = used_compat || vka_zfg_is_compat(F.zfg);
    VLOG("frame generation: ZeroFG 1.3 for %ux%u made in %.1f ms (backend %s%s)",
         e.width, e.height, (now_ns() - t0) / 1e6,
         actual_compat ? "compat" : "auto/modern",
         (!backend && actual_compat) ? " [fallback]" : "");
    return 1;
}

// DM_FG_DUMP=<n> (live; set it again to another value to dump again): the next n game frames that generate write prev, cur, and gen0..gen<ng-1> as
// PNGs into the DM_CTL folder (fg-<count>-<name>.png), after the frame generation's submission is done; the present waits for it (a diagnostic: the frame hitches).
static void fg_dump(unsigned k, uint64_t count, uint32_t prev_idx, uint32_t cur_idx, size_t ng) {
    struct { VkImage img; const char *name; } im[2 + VKA_FG_MAX];
    int n = 0;
    im[n].img = F.in[prev_idx]; im[n].name = "prev"; n++;
    im[n].img = F.in[cur_idx];  im[n].name = "cur";  n++;
    static const char *const gn[VKA_FG_MAX] = {"gen0", "gen1", "gen2"};
    for (size_t g = 0; g < ng && g < VKA_FG_MAX; g++) { im[n].img = F.out[g]->img; im[n].name = gn[g]; n++; }

    VkDeviceSize off[2 + VKA_FG_MAX], tot = 0;
    VkDeviceSize row_sz = ((VkDeviceSize)F.ext.width * F.ext.height * 4 + 255) & ~(VkDeviceSize)255;
    for (int i = 0; i < n; i++) { off[i] = tot; tot += row_sz; }

    vk.vkWaitForFences(V.dev, 1, &F.fr[k].fence, VK_TRUE, 2000000000ull);
    VkBuffer buf = VK_NULL_HANDLE; VkDeviceMemory mem = VK_NULL_HANDLE; void *map = NULL; VkFence fe = VK_NULL_HANDLE;
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = tot, .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT};
    VkResult r = vk.vkCreateBuffer(V.dev, &bi, NULL, &buf);
    VkMemoryRequirements mr = {0}; if (!r) vk.vkGetBufferMemoryRequirements(V.dev, buf, &mr);
    uint32_t t = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0);
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = t};
    if (!r && t == UINT32_MAX) r = VK_ERROR_OUT_OF_DEVICE_MEMORY;
    if (!r) r = vk.vkAllocateMemory(V.dev, &ai, NULL, &mem);
    if (!r) r = vk.vkBindBufferMemory(V.dev, buf, mem, 0);
    if (!r) r = vk.vkMapMemory(V.dev, mem, 0, VK_WHOLE_SIZE, 0, &map);
    static VkCommandBuffer dcb;   // (one for every dump, from the frame generation's pool: the table has no vkFreeCommandBuffers)
    VkCommandBufferAllocateInfo ca = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = F.pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
    if (!r && !dcb) r = vk.vkAllocateCommandBuffers(V.dev, &ca, &dcb);
    VkCommandBuffer cb = dcb; if (!r) vk.vkResetCommandBuffer(cb, 0);
    VkFenceCreateInfo fi = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    if (!r) r = vk.vkCreateFence(V.dev, &fi, NULL, &fe);
    if (!r) {
        VkCommandBufferBeginInfo cbi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
        vk.vkBeginCommandBuffer(cb, &cbi); vka_barrier(cb);
        for (int i = 0; i < n; i++) {
            VkBufferImageCopy c = {off[i], 0, 0, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {0, 0, 0}, {F.ext.width, F.ext.height, 1}};
            vk.vkCmdCopyImageToBuffer(cb, im[i].img, VK_IMAGE_LAYOUT_GENERAL, buf, 1, &c);
        }
        VkMemoryBarrier mb = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT};
        vk.vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &mb, 0, NULL, 0, NULL);
        vk.vkEndCommandBuffer(cb);
        VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cb};
        pthread_mutex_lock(&V.qmu); r = vk.vkQueueSubmit(V.q, 1, &si, fe); pthread_mutex_unlock(&V.qmu);
        if (!r) r = vk.vkWaitForFences(V.dev, 1, &fe, VK_TRUE, 2000000000ull);
    }
    char line[600];
    int o = snprintf(line, sizeof line, "frame generation: dump of game frame %llu (%zu generated, %ux%u):", (unsigned long long)count, ng, F.ext.width, F.ext.height);
    for (int i = 0; !r && i < n; i++) {
        int w = (int)F.ext.width, h = (int)F.ext.height;
        uint8_t *rgb = malloc((size_t)w * h * 3);
        if (!rgb) break;
        const uint8_t *s = (const uint8_t *)map + off[i];
        for (size_t q = 0; q < (size_t)w * h; q++) {
            rgb[3 * q] = s[4 * q];
            rgb[3 * q + 1] = s[4 * q + 1];
            rgb[3 * q + 2] = s[4 * q + 2];
        }
        char path[1200];
        snprintf(path, sizeof path, "%s/fg-%llu-%s.png", vka_ctl_dir(), (unsigned long long)count, im[i].name);
        int ok = vka_png_rgb(path, rgb, w, h);
        free(rgb);
        if (o < (int)sizeof line) o += snprintf(line + o, sizeof line - (size_t)o, " %s %dx%d%s", im[i].name, w, h, ok ? "" : " (not written)");
    }
    if (r) VLOG("frame generation: dump of game frame %llu failed (%d)", (unsigned long long)count, r); else VLOG("%s", line);
    if (fe) vk.vkDestroyFence(V.dev, fe, NULL);
    if (buf) vk.vkDestroyBuffer(V.dev, buf, NULL);
    if (mem) vk.vkFreeMemory(V.dev, mem, NULL);
}

int vka_fg_frame(uint64_t serial, const int *crop, double period, uint64_t fence, int format, vka_img **gen, double *hold, double *out_period) {
    settings_init();
    *hold = 0; *out_period = 0;
    int on = atomic_load(&g_on) > 0, mult = atomic_load(&g_mult), target = atomic_load(&g_target), backend = atomic_load(&g_backend) ? 1 : 0;
    if (!on) {
        if (F.zfg) { teardown(); VLOG("frame generation off"); }
        if (F.state >= 0) { atomic_store(&g_state, 0); reason("%s", "off"); }
        vka_fps_fg(F.state < 0 ? -1 : 0, 1);
        return 0;
    }
    if (!load()) { vka_fps_fg(-1, 1); return 0; }
    // The game's frame period is never shorter than the host's frame limit allows (hle_fpslock.c): a game that asks for interval 1 (16.7 ms) but is held to 30 fps has two
    // refreshes of a 60 Hz panel a frame, room for one generated frame, and its output rate is 60, not 120. Donkey Kong Bananza's presents ride the host's tick
    // (DM_PRESENT_INTERVAL=display, 8.3 ms at 120 Hz) whatever its limit
    int nxhost_fps_limit_get(void) __attribute__((weak)), nxhost_fps_decoupled(void) __attribute__((weak));
    { int lim = &nxhost_fps_limit_get ? nxhost_fps_limit_get() : 0; if (lim > 0 && period < 1.0 / lim) period = 1.0 / lim; }
    // The window's frame rate: a shorter output period at once, a longer one only after it held for 2 s. DKB switches its own present interval between 1 and 2 (60 and
    // 30 fps) many times a minute, and each switch would change the panel's mode (120 <-> 60 Hz); the generated frames are paced by hold, not by the panel's rate
    double want = target > 0 ? 1.0 / target : period / (mult < 2 ? 2 : mult > 4 ? 4 : mult), tnow = mono_s();
    if (F.out_period <= 0 || want < F.out_period - 1e-4) { F.out_period = want; F.longer_since = 0; }
    else if (want > F.out_period + 1e-4) { if (!F.longer_since) F.longer_since = tnow; else if (tnow - F.longer_since >= 2.0) { F.out_period = want; F.longer_since = 0; } }
    else F.longer_since = 0;
    *out_period = F.out_period;
    vka_img *im = vka_tex_acquire(serial);
    if (!im) return 0;
    int cx = 0, cy = 0, cw = (int)im->w, ch = (int)im->h;
    if (crop && crop[2] > 0 && crop[3] > 0) { cx = crop[0]; cy = crop[1]; cw = crop[2]; ch = crop[3]; }
    VkFormatProperties fp = {0}; vk.vkGetPhysicalDeviceFormatProperties(V.pd, im->f.vk, &fp);
    if (!im->inited || im->aspect != VK_IMAGE_ASPECT_COLOR_BIT || im->f.kind || im->samples != 1 || !(fp.optimalTilingFeatures & VK_FORMAT_FEATURE_BLIT_SRC_BIT) || cw <= 0 || ch <= 0) {
        VRED_ONCE("frame generation: window texture serial %llu (format %#x) cannot be copied into the chain: not generating", (unsigned long long)im->serial, im->d.format);
        vka_tex_drop(im); F.warm_streak = 0; F.have_prev = 0; atomic_store(&g_state, 2); vka_fps_fg(2, 1); return 0;
    }
    // A window texture over an image of another format: copied bit for bit (both 32-bit formats, one sample) into the RGBA8 input, so ZeroFG reads it in its own format.
    // Any other format has no such copy into the input: no frame generated
    VkFormat wv = own_fmt(im, format);
    if (wv && (wv != VK_FORMAT_R8G8B8A8_UNORM || !(fp.optimalTilingFeatures & VK_FORMAT_FEATURE_TRANSFER_SRC_BIT) || !(im->usage & VK_IMAGE_USAGE_TRANSFER_SRC_BIT))) {
        VRED_ONCE("frame generation: window texture serial %llu (NVN format %#x, VkFormat %d) shares an image of VkFormat %d (owner serial %llu) and cannot be copied into the chain in its own format: not generating",
                  (unsigned long long)serial, format, wv, im->f.vk, (unsigned long long)im->serial);
        vka_tex_drop(im); F.warm_streak = 0; F.have_prev = 0; atomic_store(&g_state, 2); vka_fps_fg(2, 1); return 0;
    }
    if (wv) { static int told; if (!told++) VLOG("frame generation: window texture serial %llu (NVN format %#x, VkFormat %d) shares an image of VkFormat %d (owner serial %llu): copied in its own format",
                                                (unsigned long long)serial, format, wv, im->f.vk, (unsigned long long)im->serial); }
    VkExtent2D e = {(uint32_t)cw, (uint32_t)ch};
    if (!F.zfg || F.ext.width != e.width || F.ext.height != e.height || F.backend != backend) {
        if (!rebuild(e, backend)) { vka_tex_drop(im); unavailable("%s", "the frame generation engine could not be made (see the [RED] lines)"); vka_fps_fg(-1, 1); return 0; }
    }
    F.pacer.decoupled = &nxhost_fps_decoupled && nxhost_fps_decoupled();   // the game's speed follows its measured rate (hle_fpslock.c sead_rate), not only held by the limiter
    F.pacer.min_base = (float)VKA_ENV("DM_FG_MIN_FPS", 30);               // its floor (live)
    vka_fg_plan plan = vka_fg_pacer_plan(&F.pacer, VKA_FG_MAX, mult, target, mono_s());
    uint64_t count = F.count++;
    int warm = plan.warm && count + 1 >= 2;
    F.warm_streak = warm ? F.warm_streak + 1 : 0;
    size_t ng = warm && F.warm_streak >= 2 && F.have_prev ? plan.generations : 0;
    if (ng > VKA_FG_MAX) ng = VKA_FG_MAX;
    // The panel shows one image a refresh (FIFO): more images per game frame than refreshes in the game's period hold the present thread, and the game behind it, to a
    // fraction of its rate. Generated frames only as many as the refreshes in the game's own period leave room for (DM_VK_FG_REFRESH_CAP=0: no cap)
    uint64_t rns = VKA_ENV("DM_VK_FG_REFRESH_CAP", 1) ? vka_refresh_ns() : 0; int capped = 0;
    if (ng && rns && period > 0) {
        double gp = F.pacer.smoothed_interval > period ? F.pacer.smoothed_interval : period;
        double n = gp * 1e9 / (double)rns;   // refreshes in a game frame (60 fps on 120.46 Hz: 2.01; on 60.00 Hz: 1.00)
        size_t fit = n < 1.9 ? 0 : (size_t)(n + 0.1) - 1;
        if (ng > fit) { ng = fit; capped = 1; F.pacer.issued = ng; }   // the pacer counts what was generated (its unloaded rate is measured on frames without)
    }

    unsigned k = F.fi++ % NFG;
    if (!F.fr[k].cb) {
        if (!ensure_pool()) { vka_tex_drop(im); return 0; }
        VkCommandBufferAllocateInfo ai = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = F.pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
        VkFenceCreateInfo fi = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, .flags = VK_FENCE_CREATE_SIGNALED_BIT};
        vk.vkAllocateCommandBuffers(V.dev, &ai, &F.fr[k].cb); vk.vkCreateFence(V.dev, &fi, NULL, &F.fr[k].fence);
    }
    vk.vkWaitForFences(V.dev, 1, &F.fr[k].fence, VK_TRUE, UINT64_MAX);
    if (F.fr[k].held) { vka_tex_drop(F.fr[k].held); F.fr[k].held = NULL; }
    vk.vkResetFences(V.dev, 1, &F.fr[k].fence);

    // Always copy/blit into F.in[cur_idx] and advance F.seq / F.in_toggle every valid frame while FG is on (even when ng == 0) so prev never goes stale.
    uint32_t cur_idx = F.in_toggle;
    uint32_t prev_idx = cur_idx ^ 1u;
    uint64_t cur_seq = F.seq++;
    if (F.seq == 0) F.seq = 1;   // ZeroFG reserves sequence 0 for unknown
    F.in_toggle ^= 1u;

    VkCommandBuffer cb = F.fr[k].cb; vk.vkResetCommandBuffer(cb, 0);
    VkCommandBufferBeginInfo bi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    vk.vkBeginCommandBuffer(cb, &bi);
    vka_barrier(cb);   // the replay's writes to the window texture, and the presents still reading the outputs (earlier submissions)
    if (wv) {          // the same rectangle as the blit (1:1, no flip), without the read in the image's format
        VkImageCopy c = {{VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {cx, cy, 0}, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {0, 0, 0}, {(uint32_t)cw, (uint32_t)ch, 1}};
        vk.vkCmdCopyImage(cb, im->img, VK_IMAGE_LAYOUT_GENERAL, F.in[cur_idx], VK_IMAGE_LAYOUT_GENERAL, 1, &c);
    } else {
        VkImageBlit b = {{VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {{cx, cy, 0}, {cx + cw, cy + ch, 1}}, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {{0, 0, 0}, {cw, ch, 1}}};
        vk.vkCmdBlitImage(cb, im->img, VK_IMAGE_LAYOUT_GENERAL, F.in[cur_idx], VK_IMAGE_LAYOUT_GENERAL, 1, &b, VK_FILTER_NEAREST);
    }
    int interp_ok = 1;
    if (ng > 0 && F.have_prev) {
        vka_barrier(cb);   // transfer write to F.in[cur_idx] -> ZeroFG compute read
        vka_zfg_image zprev = {F.in[prev_idx], F.in_view[prev_idx], VK_IMAGE_LAYOUT_GENERAL, VK_FORMAT_R8G8B8A8_UNORM, F.ext.width, F.ext.height, IN_USAGE, F.prev_seq};
        vka_zfg_image zcur  = {F.in[cur_idx],  F.in_view[cur_idx],  VK_IMAGE_LAYOUT_GENERAL, VK_FORMAT_R8G8B8A8_UNORM, F.ext.width, F.ext.height, IN_USAGE, cur_seq};
        for (size_t g = 0; g < ng; g++) {
            float phase = (float)(g + 1) / (float)(ng + 1);
            vka_zfg_image zout = {F.out[g]->img, F.out_view[g], VK_IMAGE_LAYOUT_GENERAL, VK_FORMAT_R8G8B8A8_UNORM, F.ext.width, F.ext.height, OUT_USAGE, 0};
            uint32_t ctx_idx = k * VKA_FG_MAX + (uint32_t)g;
            int zrc = vka_zfg_interpolate(F.zfg, cb, ctx_idx, &zprev, &zcur, phase, &zout);
            if (zrc != VKA_ZFG_OK) {
                static _Atomic int zn;
                if (atomic_fetch_add(&zn, 1) < 8) VRED("frame generation interpolate failed: %s (%d)", vka_zfg_status_name(zrc), zrc);
                interp_ok = 0;
                ng = 0;
                break;
            }
        }
    }
    vka_barrier(cb);   // the outputs for the presents after this
    vk.vkEndCommandBuffer(cb);
    VkPipelineStageFlags st = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    VkTimelineSemaphoreSubmitInfo ti = {VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO, .waitSemaphoreValueCount = 1, .pWaitSemaphoreValues = &fence};
    VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .pNext = &ti, .waitSemaphoreCount = fence ? 1 : 0, .pWaitSemaphores = &V.tl, .pWaitDstStageMask = &st,
                       .commandBufferCount = 1, .pCommandBuffers = &cb};
    pthread_mutex_lock(&V.qmu); VkResult r = vk.vkQueueSubmit(V.q, 1, &si, F.fr[k].fence); pthread_mutex_unlock(&V.qmu);
    F.fr[k].held = im;   // the window texture stays alive until this submission is done
    if (r) { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) VRED("frame generation submission %d", r); ng = 0; interp_ok = 0; }
    if (interp_ok) { F.prev_seq = cur_seq; F.have_prev = 1; } else { F.have_prev = 0; }
    { static int last, left; int d = VKA_ENV("DM_FG_DUMP", 0);   // (see fg_dump)
      if (d != last) { last = d; left = d > 0 ? d : 0; }
      if (left > 0 && ng) { left--; fg_dump(k, count, prev_idx, cur_idx, ng); } }
    for (size_t g = 0; g < ng; g++) gen[g] = F.out[g];
    double interval = F.pacer.smoothed_interval > 0 ? F.pacer.smoothed_interval : period;
    if (interval < period) interval = period;
    if (ng) *hold = interval / (double)(ng + 1);
    // A hold within 0.15 refresh of a whole number of refreshes is that number: the measured interval runs a little long (34 ms at a 30 fps frame step), and a hold of 17 ms on a
    // 16.7 ms panel let each image's desired time (vka_present.c, the previous one's plus the hold) drift across a refresh every few dozen frames, two images in one refresh
    if (ng && rns) { double r = *hold * 1e9 / (double)rns, w = floor(r + 0.5); if (w >= 1 && fabs(r - w) <= 0.15) *hold = w * (double)rns / 1e9; }
    int st2 = ng ? 1 : 2;
    static int was_capped;
    if (atomic_exchange(&g_state, st2) != st2 || (st2 == 2 && capped != was_capped)) {
        char why[96]; snprintf(why, sizeof why, "on, the display runs at %.0f Hz: no refresh left for a generated frame", rns ? 1e9 / (double)rns : 0.0);
        reason("%s", st2 == 1 ? "generating" : capped ? why : "on, waiting for a steady frame rate");
        static int ncap; if (st2 == 2 && capped && ncap++ < 4) VLOG("frame generation: not generating, %s (game frame period %.1f ms, measured %.1f ms)", why + 4, period * 1e3, F.pacer.smoothed_interval * 1e3);
        static int logged; if (st2 == 1 && !logged) { logged = 1; VLOG("frame generation: first %zu generated frame(s), game frame interval %.1f ms", ng, interval * 1e3); }
    }
    was_capped = st2 == 2 && capped;
    vka_fps_fg(st2, (int)ng + 1);
    return (int)ng;
}
#endif
#endif
