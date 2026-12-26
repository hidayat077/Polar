// Direct ARM64 Vulkan imports for a build with a verified embedded shader bank.
// The Android loader owns dispatch; the VI surface is presented through the current game window.
#if defined(__ANDROID__)
#include "vka.h"
#include "vk_android.h"
#include "vka_guest_ext.h"
#include "vka_guest_crop.h"
#include "vka_spvpatch.h"
#include "game_profile.h"
#include <dlfcn.h>
#include <sys/stat.h>

static void *loader;
static PFN_vkGetInstanceProcAddr gipa;
static PFN_vkGetDeviceProcAddr real_gdpa;
static PFN_vkCreateInstance create_instance;
static PFN_vkEnumerateInstanceExtensionProperties enumerate_extensions;
static PFN_vkCreateGraphicsPipelines compile_pipelines __attribute__((used));  // read by the entry below
static int fix_strides_on = 1;
static int fix_matrix_mode = 1;
static int dual_src_on = 1;
static int split_inpass_on;
static int nonuniform_ubo_on;
static _Atomic int nonuniform_ubo_active;

// DM_GUEST_VK_DIAG=1: one-shot deduplicated render diagnostics; =2 also dumps the first 64 post-ArrayStride-fix SPIR-V modules.
static int diag_on;
static PFN_vkGetPhysicalDeviceFeatures diag_get_feats;
static PFN_vkGetPhysicalDeviceFeatures2 diag_get_feats2;
static PFN_vkEnumerateDeviceExtensionProperties guest_enum_dev_exts;
static uint32_t guest_api_version = VK_API_VERSION_1_0;
static PFN_vkGetPhysicalDeviceProperties diag_get_props;
static PFN_vkGetPhysicalDeviceFormatProperties diag_get_fmt_props;
static PFN_vkGetPhysicalDeviceMemoryProperties diag_get_mem_props;
static pthread_mutex_t diag_mu = PTHREAD_MUTEX_INITIALIZER;
static VkFormat seen_vfmt[128]; static unsigned seen_vfmt_n;
static uint64_t seen_int_vs[32]; static unsigned seen_int_vs_n;
typedef struct { VkPrimitiveTopology topo; VkBool32 restart; VkShaderStageFlags stages; } diag_ia_t;
static diag_ia_t seen_ia[64]; static unsigned seen_ia_n;
static struct { VkCommandBuffer cb; int in_rp; VkRenderPass rp; } diag_rp[64];
static uint64_t seen_spv[64]; static unsigned seen_spv_n;
static uint64_t seen_int_spv[16]; static unsigned seen_int_spv_n;
static uint32_t diag_max_vb_bindings, diag_max_vb_attrs, diag_max_vb_stride, diag_max_attr_offset;
static _Atomic unsigned in_rp_copies;
static _Atomic unsigned in_rp_barriers;
static _Atomic unsigned in_rp_buf_cmds;
static _Atomic unsigned split_cuts, split_resumes, split_skips;
static _Atomic unsigned diag_flushes;
static _Atomic uint32_t diag_seen_mem_types;
static _Atomic unsigned diag_bc_shim_events;
static _Atomic unsigned diag_bad_vi;
static _Atomic unsigned diag_src1_unwritten;
static _Atomic unsigned diag_copy_img_details;
static _Atomic unsigned diag_num_mismatch;
static VkPhysicalDevice last_physical; static VkDevice last_device;

static void split_cut(VkCommandBuffer cb, const char *why);
static void resume_if_cut(VkCommandBuffer cb);

static int diag_is_src1(VkBlendFactor f) { return f >= VK_BLEND_FACTOR_SRC1_COLOR && f <= VK_BLEND_FACTOR_ONE_MINUS_SRC1_ALPHA; }

static int blend_reads_src1(const VkPipelineColorBlendStateCreateInfo *cb) {
    if (!cb) return 0;
    for (uint32_t a = 0; a < cb->attachmentCount; a++) {
        const VkPipelineColorBlendAttachmentState *b = &cb->pAttachments[a];
        if (!b->blendEnable) continue;
        if (diag_is_src1(b->srcColorBlendFactor) || diag_is_src1(b->dstColorBlendFactor) ||
            diag_is_src1(b->srcAlphaBlendFactor) || diag_is_src1(b->dstAlphaBlendFactor)) return 1;
    }
    return 0;
}

static int diag_fmt_is_int(VkFormat f) {
    switch (f) {
    case VK_FORMAT_R8_UINT: case VK_FORMAT_R8_SINT:
    case VK_FORMAT_R8G8_UINT: case VK_FORMAT_R8G8_SINT:
    case VK_FORMAT_R8G8B8_UINT: case VK_FORMAT_R8G8B8_SINT:
    case VK_FORMAT_B8G8R8_UINT: case VK_FORMAT_B8G8R8_SINT:
    case VK_FORMAT_R8G8B8A8_UINT: case VK_FORMAT_R8G8B8A8_SINT:
    case VK_FORMAT_B8G8R8A8_UINT: case VK_FORMAT_B8G8R8A8_SINT:
    case VK_FORMAT_A8B8G8R8_UINT_PACK32: case VK_FORMAT_A8B8G8R8_SINT_PACK32:
    case VK_FORMAT_A2R10G10B10_UINT_PACK32: case VK_FORMAT_A2R10G10B10_SINT_PACK32:
    case VK_FORMAT_A2B10G10R10_UINT_PACK32: case VK_FORMAT_A2B10G10R10_SINT_PACK32:
    case VK_FORMAT_R16_UINT: case VK_FORMAT_R16_SINT:
    case VK_FORMAT_R16G16_UINT: case VK_FORMAT_R16G16_SINT:
    case VK_FORMAT_R16G16B16_UINT: case VK_FORMAT_R16G16B16_SINT:
    case VK_FORMAT_R16G16B16A16_UINT: case VK_FORMAT_R16G16B16A16_SINT:
    case VK_FORMAT_R32_UINT: case VK_FORMAT_R32_SINT:
    case VK_FORMAT_R32G32_UINT: case VK_FORMAT_R32G32_SINT:
    case VK_FORMAT_R32G32B32_UINT: case VK_FORMAT_R32G32B32_SINT:
    case VK_FORMAT_R32G32B32A32_UINT: case VK_FORMAT_R32G32B32A32_SINT:
    case VK_FORMAT_R64_UINT: case VK_FORMAT_R64_SINT:
    case VK_FORMAT_R64G64_UINT: case VK_FORMAT_R64G64_SINT:
    case VK_FORMAT_R64G64B64_UINT: case VK_FORMAT_R64G64B64_SINT:
    case VK_FORMAT_R64G64B64A64_UINT: case VK_FORMAT_R64G64B64A64_SINT:
        return 1;
    default:
        return 0;
    }
}
static const char *diag_vtype_name(uint8_t t) { return t == 1 ? "float" : t == 2 ? "sint" : t == 3 ? "uint" : "unk"; }

// Module table: shader module handle -> dual-source SPIR-V / fragment output metadata / vertex input numeric types.
typedef struct {
    uint64_t key;
    uint8_t state;                 // 0 empty, 1 live, 2 tombstone
    uint32_t *dual_words;
    size_t dual_nw;
    uint8_t exec_model, has_loc1, dual_ok, dual_reason;
    uint8_t vin_type[32];
} guest_mod_t;
static guest_mod_t *mod_tab;
static size_t mod_cap, mod_used, mod_tombs;
static pthread_mutex_t mod_mu = PTHREAD_MUTEX_INITIALIZER;

static size_t mod_slot(uint64_t key, size_t cap) {
    return (size_t)((key * 11400714819323198485ull) >> 32) & (cap - 1);
}
static int mod_rehash_locked(size_t ncap) {
    guest_mod_t *nt = calloc(ncap, sizeof *nt);
    if (!nt) return 0;
    for (size_t i = 0; i < mod_cap; i++) {
        if (mod_tab[i].state != 1) continue;
        size_t j = mod_slot(mod_tab[i].key, ncap);
        while (nt[j].state == 1) j = (j + 1) & (ncap - 1);
        nt[j] = mod_tab[i];
    }
    free(mod_tab);
    mod_tab = nt; mod_cap = ncap; mod_tombs = 0;
    return 1;
}
static int mod_ensure_locked(void) {
    if (!mod_tab) {
        mod_tab = calloc(512, sizeof *mod_tab);
        if (!mod_tab) return 0;
        mod_cap = 512; mod_used = 0; mod_tombs = 0;
    }
    if ((mod_used + mod_tombs) * 100 >= mod_cap * 65) {
        size_t ncap = mod_cap * 2;
        if (ncap < mod_cap || !mod_rehash_locked(ncap)) return 0;
    }
    return 1;
}
static guest_mod_t *mod_find_locked(uint64_t key) {
    if (!mod_tab || !mod_cap) return NULL;
    size_t mask = mod_cap - 1, i = mod_slot(key, mod_cap);
    for (size_t n = 0; n < mod_cap; n++, i = (i + 1) & mask) {
        if (mod_tab[i].state == 0) return NULL;
        if (mod_tab[i].state == 1 && mod_tab[i].key == key) return &mod_tab[i];
    }
    return NULL;
}
static int mod_insert(uint64_t key, uint8_t exec_model, uint8_t has_loc1, uint8_t dual_ok, uint8_t dual_reason,
                      const uint8_t vin_type[32], uint32_t *dual_words, size_t dual_nw) {
    // takes ownership of dual_words on success
    pthread_mutex_lock(&mod_mu);
    if (!mod_ensure_locked()) { pthread_mutex_unlock(&mod_mu); return 0; }
    size_t mask = mod_cap - 1, i = mod_slot(key, mod_cap), first_tomb = (size_t)-1;
    for (size_t n = 0; n < mod_cap; n++, i = (i + 1) & mask) {
        if (mod_tab[i].state == 0) {
            size_t dst = first_tomb != (size_t)-1 ? first_tomb : i;
            if (mod_tab[dst].state == 2) mod_tombs--;
            mod_tab[dst].key = key; mod_tab[dst].state = 1;
            mod_tab[dst].dual_words = dual_words; mod_tab[dst].dual_nw = dual_nw;
            mod_tab[dst].exec_model = exec_model; mod_tab[dst].has_loc1 = has_loc1;
            mod_tab[dst].dual_ok = dual_ok; mod_tab[dst].dual_reason = dual_reason;
            memcpy(mod_tab[dst].vin_type, vin_type, 32);
            mod_used++;
            pthread_mutex_unlock(&mod_mu);
            return 1;
        }
        if (mod_tab[i].state == 2) { if (first_tomb == (size_t)-1) first_tomb = i; continue; }
        if (mod_tab[i].key == key) {
            free(mod_tab[i].dual_words);
            mod_tab[i].dual_words = dual_words; mod_tab[i].dual_nw = dual_nw;
            mod_tab[i].exec_model = exec_model; mod_tab[i].has_loc1 = has_loc1;
            mod_tab[i].dual_ok = dual_ok; mod_tab[i].dual_reason = dual_reason;
            memcpy(mod_tab[i].vin_type, vin_type, 32);
            pthread_mutex_unlock(&mod_mu);
            return 1;
        }
    }
    pthread_mutex_unlock(&mod_mu);
    return 0;
}
static int mod_get_info(uint64_t key, uint8_t *exec_model, uint8_t *has_loc1, uint8_t *dual_ok, uint8_t *dual_reason, uint8_t vin[32]) {
    int found = 0;
    pthread_mutex_lock(&mod_mu);
    guest_mod_t *e = mod_find_locked(key);
    if (e) {
        if (exec_model) *exec_model = e->exec_model;
        if (has_loc1) *has_loc1 = e->has_loc1;
        if (dual_ok) *dual_ok = e->dual_ok;
        if (dual_reason) *dual_reason = e->dual_reason;
        if (vin) memcpy(vin, e->vin_type, 32);
        found = 1;
    }
    pthread_mutex_unlock(&mod_mu);
    return found;
}
static int mod_has_dual(uint64_t key) {
    int ok = 0;
    pthread_mutex_lock(&mod_mu);
    guest_mod_t *e = mod_find_locked(key);
    if (e && e->dual_ok && e->dual_words && e->dual_nw) ok = 1;
    pthread_mutex_unlock(&mod_mu);
    return ok;
}
static uint32_t *mod_copy_dual(uint64_t key, size_t *out_nw) {
    uint32_t *copy = NULL; size_t nw = 0;
    pthread_mutex_lock(&mod_mu);
    guest_mod_t *e = mod_find_locked(key);
    if (e && e->dual_ok && e->dual_words && e->dual_nw) {
        copy = malloc(e->dual_nw * sizeof *copy);
        if (copy) { memcpy(copy, e->dual_words, e->dual_nw * sizeof *copy); nw = e->dual_nw; }
    }
    pthread_mutex_unlock(&mod_mu);
    if (out_nw) *out_nw = nw;
    return copy;
}
static uint32_t *mod_remove(uint64_t key) {
    uint32_t *dw = NULL;
    pthread_mutex_lock(&mod_mu);
    guest_mod_t *e = mod_find_locked(key);
    if (e) {
        dw = e->dual_words;
        e->dual_words = NULL; e->dual_nw = 0;
        e->state = 2;
        if (mod_used) mod_used--;
        mod_tombs++;
    }
    pthread_mutex_unlock(&mod_mu);
    return dw;
}

static int spv_out_has_loc1(const uint32_t *w, size_t nw) {
    if (!w || nw < 5 || w[0] != 0x07230203u) return 0;
    for (size_t i = 5; i < nw;) {
        uint32_t inst = w[i], op = inst & 0xffffu, n = inst >> 16;
        if (n == 0 || (size_t)n > nw - i) return 0;
        if (op == 54) break;   // OpFunction
        if (op == 59 && n >= 4 && w[i + 3] == 3) {   // OpVariable Output
            uint32_t vid = w[i + 2];
            for (size_t j = 5; j < nw;) {
                uint32_t jinst = w[j], jop = jinst & 0xffffu, jn = jinst >> 16;
                if (jn == 0 || (size_t)jn > nw - j) break;
                if (jop == 54) break;
                if (jop == 71 && jn == 4 && w[j + 1] == vid && w[j + 2] == 30 && w[j + 3] == 1) return 1;
                j += jn;
            }
        }
        i += n;
    }
    return 0;
}

static void spv_vertex_input_types(const uint32_t *w, size_t nw, uint8_t out[32]) {
    memset(out, 0, 32);
    if (!w || nw < 5 || w[0] != 0x07230203u) return;
    uint32_t bound = w[3];
    if (!bound || bound > (1u << 20)) return;
    uint32_t *ptr = calloc(bound, sizeof *ptr);
    uint8_t *cls = calloc(bound, 1), *loc = calloc(bound, 1);
    if (!ptr || !cls || !loc) { free(ptr); free(cls); free(loc); return; }
    for (size_t i = 5; i < nw;) {
        uint32_t inst = w[i], op = inst & 0xffffu, n = inst >> 16;
        if (n == 0 || (size_t)n > nw - i) break;
        if (op == 54) break;   // OpFunction
        if (op == 71 && n >= 4 && w[i + 2] == 30 && w[i + 1] < bound) {   // OpDecorate Location
            uint32_t v = w[i + 3];
            loc[w[i + 1]] = v <= 31 ? (uint8_t)(v + 1) : 0xff;
        } else if (op == 22 && n >= 3 && w[i + 2] == 32 && w[i + 1] < bound) {   // OpTypeFloat 32
            cls[w[i + 1]] = 1;
        } else if (op == 21 && n >= 4 && w[i + 2] == 32 && w[i + 1] < bound) {   // OpTypeInt 32
            cls[w[i + 1]] = w[i + 3] ? 2 : 3;
        } else if (op == 23 && n >= 4 && w[i + 1] < bound && w[i + 2] < bound) {  // OpTypeVector
            cls[w[i + 1]] = cls[w[i + 2]];
        } else if (op == 32 && n >= 4 && w[i + 2] == 1 && w[i + 1] < bound) {    // OpTypePointer Input
            ptr[w[i + 1]] = w[i + 3];
        } else if (op == 59 && n >= 4 && w[i + 3] == 1 && w[i + 1] < bound && w[i + 2] < bound) {   // OpVariable Input
            uint32_t pointee = ptr[w[i + 1]], vid = w[i + 2];
            if (pointee < bound && loc[vid] >= 1 && loc[vid] <= 32) out[loc[vid] - 1] = cls[pointee];
        }
        i += n;
    }
    free(ptr); free(cls); free(loc);
}

typedef struct {
    VkRenderPass rp;
    uint32_t natt, subpassCount;
    struct { VkFormat fmt; VkSampleCountFlagBits samples; VkAttachmentLoadOp loadOp; VkAttachmentStoreOp storeOp; VkImageLayout initialLayout, finalLayout; } att[8];
} diag_rp_info_t;
static diag_rp_info_t diag_rp_info[64];
static unsigned diag_rp_info_n, diag_rp_logged;

static void diag_rp_record(VkRenderPass rp, const VkRenderPassCreateInfo *ci) {
    if (!diag_on || !rp || !ci) return;
    diag_rp_info_t rec;
    memset(&rec, 0, sizeof rec);
    rec.rp = rp;
    rec.natt = ci->attachmentCount > 8 ? 8 : ci->attachmentCount;
    rec.subpassCount = ci->subpassCount;
    for (uint32_t i = 0; i < rec.natt; i++) {
        const VkAttachmentDescription *a = &ci->pAttachments[i];
        rec.att[i].fmt = a->format; rec.att[i].samples = a->samples;
        rec.att[i].loadOp = a->loadOp; rec.att[i].storeOp = a->storeOp;
        rec.att[i].initialLayout = a->initialLayout; rec.att[i].finalLayout = a->finalLayout;
    }
    int log = 0;
    pthread_mutex_lock(&diag_mu);
    unsigned slot = 0; int found = 0;
    for (unsigned i = 0; i < diag_rp_info_n; i++) if (diag_rp_info[i].rp == rp) { slot = i; found = 1; break; }
    if (!found) { if (diag_rp_info_n < 64) slot = diag_rp_info_n++; else slot = 0; }
    diag_rp_info[slot] = rec;
    if (!found && diag_rp_logged < 16) { diag_rp_logged++; log = 1; }
    pthread_mutex_unlock(&diag_mu);
    if (log) {
        VLOG("guest diag: renderpass %p subpasses %u att %u", (void *)(uintptr_t)rp, rec.subpassCount, rec.natt);
        for (uint32_t i = 0; i < rec.natt; i++)
            VLOG("guest diag:   rp %p att[%u] fmt %d samples %d load %d store %d init %d final %d", (void *)(uintptr_t)rp, i,
                 (int)rec.att[i].fmt, (int)rec.att[i].samples, (int)rec.att[i].loadOp, (int)rec.att[i].storeOp,
                 (int)rec.att[i].initialLayout, (int)rec.att[i].finalLayout);
    }
}

typedef struct { uint64_t key; uint8_t state; VkFormat fmt; uint8_t tiling; uint32_t width, height, mipLevels, usage; } diag_img_t;
enum { DIAG_IMG_N = 4096 };
static diag_img_t diag_img[DIAG_IMG_N];
static unsigned diag_img_hash(uint64_t k) { return (unsigned)((k * 11400714819323198485ull) >> 52) & (DIAG_IMG_N - 1); }
static void diag_img_put_locked(VkImage img, const VkImageCreateInfo *ci) {
    uint64_t k = (uint64_t)(uintptr_t)img;
    if (!k || !ci) return;
    unsigned i = diag_img_hash(k), first_tomb = DIAG_IMG_N;
    for (unsigned n = 0; n < DIAG_IMG_N; n++, i = (i + 1) & (DIAG_IMG_N - 1)) {
        if (diag_img[i].state == 0 || (diag_img[i].state == 1 && diag_img[i].key == k)) {
            diag_img[i].key = k; diag_img[i].state = 1; diag_img[i].fmt = ci->format; diag_img[i].tiling = (uint8_t)ci->tiling;
            diag_img[i].width = ci->extent.width; diag_img[i].height = ci->extent.height;
            diag_img[i].mipLevels = ci->mipLevels; diag_img[i].usage = ci->usage;
            return;
        }
        if (diag_img[i].state == 2 && first_tomb == DIAG_IMG_N) first_tomb = i;
    }
    if (first_tomb != DIAG_IMG_N) {
        diag_img[first_tomb].key = k; diag_img[first_tomb].state = 1; diag_img[first_tomb].fmt = ci->format;
        diag_img[first_tomb].tiling = (uint8_t)ci->tiling; diag_img[first_tomb].width = ci->extent.width;
        diag_img[first_tomb].height = ci->extent.height; diag_img[first_tomb].mipLevels = ci->mipLevels;
        diag_img[first_tomb].usage = ci->usage;
    }
}
static int diag_img_get_locked(VkImage img, diag_img_t *out) {
    uint64_t k = (uint64_t)(uintptr_t)img;
    if (!k) return 0;
    unsigned i = diag_img_hash(k);
    for (unsigned n = 0; n < DIAG_IMG_N; n++, i = (i + 1) & (DIAG_IMG_N - 1)) {
        if (diag_img[i].state == 0) return 0;
        if (diag_img[i].state == 1 && diag_img[i].key == k) { if (out) *out = diag_img[i]; return 1; }
    }
    return 0;
}
static void diag_img_del_locked(VkImage img) {
    uint64_t k = (uint64_t)(uintptr_t)img;
    if (!k) return;
    unsigned i = diag_img_hash(k);
    for (unsigned n = 0; n < DIAG_IMG_N; n++, i = (i + 1) & (DIAG_IMG_N - 1)) {
        if (diag_img[i].state == 0) return;
        if (diag_img[i].state == 1 && diag_img[i].key == k) { diag_img[i].state = 2; return; }
    }
}

static void diag_rp_set(VkCommandBuffer cb, int in_rp, VkRenderPass rp) {
    if (!diag_on) return;
    pthread_mutex_lock(&diag_mu);
    for (unsigned i = 0; i < 64; i++) if (diag_rp[i].cb == cb) { diag_rp[i].in_rp = in_rp; diag_rp[i].rp = rp; pthread_mutex_unlock(&diag_mu); return; }
    for (unsigned i = 0; i < 64; i++) if (!diag_rp[i].cb) { diag_rp[i].cb = cb; diag_rp[i].in_rp = in_rp; diag_rp[i].rp = rp; pthread_mutex_unlock(&diag_mu); return; }
    diag_rp[0].cb = cb; diag_rp[0].in_rp = in_rp; diag_rp[0].rp = rp;
    pthread_mutex_unlock(&diag_mu);
}
static int diag_rp_get(VkCommandBuffer cb, VkRenderPass *rp_out) {
    int in_rp = 0;
    if (rp_out) *rp_out = VK_NULL_HANDLE;
    if (!diag_on) return 0;
    pthread_mutex_lock(&diag_mu);
    for (unsigned i = 0; i < 64; i++) if (diag_rp[i].cb == cb) { in_rp = diag_rp[i].in_rp; if (rp_out) *rp_out = diag_rp[i].rp; break; }
    pthread_mutex_unlock(&diag_mu);
    return in_rp;
}
static void diag_bad_vi_log(const char *what, uint32_t idx, uint32_t val, uint32_t limit) {
    unsigned k = atomic_fetch_add(&diag_bad_vi, 1) + 1;
    if (k <= 8) VRED("guest diag: bad vertex input %s[%u]=%u (limit %u)", what, idx, val, limit);
}
static void diag_dump_spv(const void *code, size_t bytes) {
    if (diag_on < 2 || !code || bytes < 20) return;
    const char *tmp = getenv("DM_TEMP");
    if (!tmp || !*tmp) {
        static _Atomic int told;
        if (atomic_exchange(&told, 1) == 0) VLOG("guest diag: DM_TEMP unset; SPIR-V dump skipped");
        return;
    }
    const uint8_t *p = code;
    uint64_t h = 14695981039346656037ull;
    for (size_t i = 0; i < bytes; i++) { h ^= p[i]; h *= 1099511628211ull; }
    int slot = -1, cap = 0;
    pthread_mutex_lock(&diag_mu);
    unsigned i = 0;
    while (i < seen_spv_n && seen_spv[i] != h) i++;
    if (i < seen_spv_n) slot = -2;
    else if (seen_spv_n < 64) { slot = (int)seen_spv_n; seen_spv[seen_spv_n++] = h; }
    else cap = 1;
    pthread_mutex_unlock(&diag_mu);
    if (slot == -2) return;
    if (cap) {
        static _Atomic int cap_told;
        if (atomic_exchange(&cap_told, 1) == 0) VLOG("guest diag: SPIR-V dump cap 64 reached");
        return;
    }
    char dir[512], path[640];
    snprintf(dir, sizeof dir, "%s/guest_spv", tmp);
    static _Atomic int mk_told;
    if (atomic_exchange(&mk_told, 1) == 0) {
        if (mkdir(dir, 0755) != 0 && errno != EEXIST) VLOG("guest diag: mkdir %s: %s", dir, strerror(errno));
    }
    snprintf(path, sizeof path, "%s/%016llx.spv", dir, (unsigned long long)h);
    FILE *f = fopen(path, "wb");
    if (!f) {
        static _Atomic int fail_told;
        if (atomic_exchange(&fail_told, 1) == 0) VLOG("guest diag: cannot write %s: %s", path, strerror(errno));
        return;
    }
    size_t wr = fwrite(code, 1, bytes, f);
    fclose(f);
    if (wr == bytes) {
        static _Atomic unsigned dumped;
        unsigned n = atomic_fetch_add(&dumped, 1) + 1;
        if (n <= 4 || n == 64) VLOG("guest diag: dumped SPIR-V %u/64 %s (%lu bytes)", n, path, (unsigned long)bytes);
    }
}
static void diag_dump_int_spv(const void *code, size_t bytes) {
    if (diag_on < 2 || !code || bytes < 20) return;
    const char *tmp = getenv("DM_TEMP");
    if (!tmp || !*tmp) return;
    const uint8_t *p = code;
    uint64_t h = 14695981039346656037ull;
    for (size_t i = 0; i < bytes; i++) { h ^= p[i]; h *= 1099511628211ull; }
    int slot = -1, cap = 0;
    pthread_mutex_lock(&diag_mu);
    unsigned i = 0;
    while (i < seen_int_spv_n && seen_int_spv[i] != h) i++;
    if (i < seen_int_spv_n) slot = -2;
    else if (seen_int_spv_n < 16) { slot = (int)seen_int_spv_n; seen_int_spv[seen_int_spv_n++] = h; }
    else cap = 1;
    pthread_mutex_unlock(&diag_mu);
    if (slot == -2) return;
    if (cap) {
        static _Atomic int cap_told;
        if (atomic_exchange(&cap_told, 1) == 0) VLOG("guest diag: integer SPIR-V dump cap 16 reached");
        return;
    }
    char dir[512], path[640];
    snprintf(dir, sizeof dir, "%s/guest_spv", tmp);
    static _Atomic int mk_told;
    if (atomic_exchange(&mk_told, 1) == 0) {
        if (mkdir(dir, 0755) != 0 && errno != EEXIST) VLOG("guest diag: mkdir %s: %s", dir, strerror(errno));
    }
    snprintf(path, sizeof path, "%s/int_%016llx.spv", dir, (unsigned long long)h);
    FILE *f = fopen(path, "wb");
    if (!f) {
        static _Atomic int fail_told;
        if (atomic_exchange(&fail_told, 1) == 0) VLOG("guest diag: cannot write %s: %s", path, strerror(errno));
        return;
    }
    size_t wr = fwrite(code, 1, bytes, f);
    fclose(f);
    if (wr == bytes) {
        static _Atomic unsigned dumped;
        unsigned n = atomic_fetch_add(&dumped, 1) + 1;
        if (n <= 4 || n == 16) VLOG("guest diag: dumped integer vertex SPIR-V %u/16 %s (%lu bytes)", n, path, (unsigned long)bytes);
    }
}
static void diag_pipeline(const VkGraphicsPipelineCreateInfo *ci) {
    if (!diag_on || !ci) return;
    const VkPipelineVertexInputStateCreateInfo *vi = ci->pVertexInputState;
    if (vi) {
        for (uint32_t i = 0; i < vi->vertexAttributeDescriptionCount; i++) {
            const VkVertexInputAttributeDescription *at = &vi->pVertexAttributeDescriptions[i];
            int newly = 0;
            pthread_mutex_lock(&diag_mu);
            unsigned j = 0;
            while (j < seen_vfmt_n && seen_vfmt[j] != at->format) j++;
            if (j == seen_vfmt_n && seen_vfmt_n < 128) { seen_vfmt[seen_vfmt_n++] = at->format; newly = 1; }
            pthread_mutex_unlock(&diag_mu);
            if (newly && last_physical && diag_get_fmt_props) {
                VkFormatProperties fp; memset(&fp, 0, sizeof fp);
                diag_get_fmt_props(last_physical, at->format, &fp);
                const VkVertexInputBindingDescription *bd = NULL;
                for (uint32_t b = 0; b < vi->vertexBindingDescriptionCount; b++)
                    if (vi->pVertexBindingDescriptions[b].binding == at->binding) { bd = &vi->pVertexBindingDescriptions[b]; break; }
                VLOG("guest diag: vfmt %d bufFeat 0x%x VB=%d (loc %u bind %u off %u stride %llu rate %u, attrs %u binds %u)",
                     (int)at->format, fp.bufferFeatures, (fp.bufferFeatures & VK_FORMAT_FEATURE_VERTEX_BUFFER_BIT) != 0,
                     at->location, at->binding, at->offset, (unsigned long long)(bd ? bd->stride : 0), bd ? (unsigned)bd->inputRate : 0u,
                     vi->vertexAttributeDescriptionCount, vi->vertexBindingDescriptionCount);
                if (!(fp.bufferFeatures & VK_FORMAT_FEATURE_VERTEX_BUFFER_BIT))
                    VRED("guest diag: UNSUPPORTED vertex format %d (bufFeat 0x%x)", (int)at->format, fp.bufferFeatures);
            }
        }
        for (uint32_t i = 0; i < vi->vertexBindingDescriptionCount; i++) {
            const VkVertexInputBindingDescription *b = &vi->pVertexBindingDescriptions[i];
            if (b->stride == 0 || (b->stride & 3u)) {
                unsigned k = atomic_fetch_add(&diag_bad_vi, 1) + 1;
                if (k <= 8) VRED("guest diag: bad vertex binding stride %llu at binding %u", (unsigned long long)b->stride, b->binding);
            }
            if (diag_max_vb_stride && b->stride > diag_max_vb_stride) diag_bad_vi_log("stride", b->binding, (uint32_t)b->stride, diag_max_vb_stride);
            if (diag_max_vb_bindings && b->binding >= diag_max_vb_bindings) diag_bad_vi_log("binding", b->binding, b->binding, diag_max_vb_bindings);
        }
        for (uint32_t i = 0; i < vi->vertexAttributeDescriptionCount; i++) {
            const VkVertexInputAttributeDescription *at = &vi->pVertexAttributeDescriptions[i];
            if (diag_max_vb_attrs && at->location >= diag_max_vb_attrs) diag_bad_vi_log("location", at->location, at->location, diag_max_vb_attrs);
            if (diag_max_attr_offset && at->offset > diag_max_attr_offset) diag_bad_vi_log("offset", at->location, at->offset, diag_max_attr_offset);
            if (diag_max_vb_bindings && at->binding >= diag_max_vb_bindings) diag_bad_vi_log("attr-binding", at->location, at->binding, diag_max_vb_bindings);
        }
        int has_int = 0;
        for (uint32_t i = 0; i < vi->vertexAttributeDescriptionCount; i++)
            if (diag_fmt_is_int(vi->pVertexAttributeDescriptions[i].format)) { has_int = 1; break; }
        VkShaderModule vs_mod = VK_NULL_HANDLE;
        uint8_t vtypes[32]; memset(vtypes, 0, sizeof vtypes); int have_vs = 0;
        for (uint32_t s = 0; s < ci->stageCount; s++) {
            if (!(ci->pStages[s].stage & VK_SHADER_STAGE_VERTEX_BIT)) continue;
            vs_mod = ci->pStages[s].module;
            have_vs = mod_get_info((uint64_t)(uintptr_t)vs_mod, NULL, NULL, NULL, NULL, vtypes);
            break;
        }
        int has_int_input = 0;
        for (unsigned i = 0; i < 32; i++) if (vtypes[i] == 2 || vtypes[i] == 3) { has_int_input = 1; break; }
        if (has_int || has_int_input) {
            int newly = 0, log_it = 0;
            pthread_mutex_lock(&diag_mu);
            uint64_t vkey = (uint64_t)(uintptr_t)vs_mod;
            unsigned j = 0;
            while (j < seen_int_vs_n && seen_int_vs[j] != vkey) j++;
            if (j == seen_int_vs_n && seen_int_vs_n < 32) { seen_int_vs[seen_int_vs_n++] = vkey; newly = 1; }
            log_it = newly && seen_int_vs_n <= 16;
            pthread_mutex_unlock(&diag_mu);
            if (log_it) {
                VLOG("guest diag: int vertex pipeline vertex_module %p (attrs %u binds %u vertex_meta=%d)",
                     (void *)(uintptr_t)vs_mod, vi->vertexAttributeDescriptionCount, vi->vertexBindingDescriptionCount, have_vs);
                for (uint32_t a = 0; a < vi->vertexAttributeDescriptionCount; a++) {
                    const VkVertexInputAttributeDescription *a2 = &vi->pVertexAttributeDescriptions[a];
                    int fmt_int = diag_fmt_is_int(a2->format);
                    uint8_t st = a2->location < 32 ? vtypes[a2->location] : 0;
                    VLOG("guest diag:   attr[%u] loc %u bind %u off %u fmt %d int=%d shader_in=%s", a, a2->location, a2->binding,
                         a2->offset, (int)a2->format, fmt_int, diag_vtype_name(st));
                    if ((fmt_int && st == 1) || (!fmt_int && (st == 2 || st == 3))) {
                        unsigned k = atomic_fetch_add(&diag_num_mismatch, 1) + 1;
                        if (k <= 8) VRED("guest diag: vertex numeric-type mismatch loc %u fmt %d shader_in %s",
                                          a2->location, (int)a2->format, diag_vtype_name(st));
                    }
                }
                for (uint32_t b = 0; b < vi->vertexBindingDescriptionCount; b++) {
                    const VkVertexInputBindingDescription *bd = &vi->pVertexBindingDescriptions[b];
                    VLOG("guest diag:   bind[%u] bind %u stride %llu rate %u", b, bd->binding,
                         (unsigned long long)bd->stride, (unsigned)bd->inputRate);
                }
            }
        }
    }
    VkPrimitiveTopology topo = ci->pInputAssemblyState ? ci->pInputAssemblyState->topology : VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST;
    VkBool32 restart = ci->pInputAssemblyState ? ci->pInputAssemblyState->primitiveRestartEnable : VK_FALSE;
    VkShaderStageFlags stages = 0;
    for (uint32_t s = 0; s < ci->stageCount; s++) stages |= ci->pStages[s].stage;
    int ia_new = 0;
    pthread_mutex_lock(&diag_mu);
    unsigned j = 0;
    while (j < seen_ia_n && !(seen_ia[j].topo == topo && seen_ia[j].restart == restart && seen_ia[j].stages == stages)) j++;
    if (j == seen_ia_n && seen_ia_n < 64) {
        seen_ia[seen_ia_n].topo = topo; seen_ia[seen_ia_n].restart = restart; seen_ia[seen_ia_n].stages = stages;
        seen_ia_n++; ia_new = 1;
    }
    pthread_mutex_unlock(&diag_mu);
    if (ia_new)
        VLOG("guest diag: ia topo %d restart %u stages 0x%x (geom=%d)", (int)topo, (unsigned)restart, (unsigned)stages, (stages & VK_SHADER_STAGE_GEOMETRY_BIT) != 0);
    if (stages & VK_SHADER_STAGE_GEOMETRY_BIT) {
        static _Atomic unsigned geom_pipes;
        unsigned g = atomic_fetch_add(&geom_pipes, 1) + 1;
        if (g == 1 || g % 64 == 0) VLOG("guest diag: geometry-stage pipelines %u", g);
    }
    const VkPipelineColorBlendStateCreateInfo *cb = ci->pColorBlendState;
    if (cb) {
        for (uint32_t a = 0; a < cb->attachmentCount; a++) {
            const VkPipelineColorBlendAttachmentState *b = &cb->pAttachments[a];
            if (!b->blendEnable) continue;
            if (diag_is_src1(b->srcColorBlendFactor) || diag_is_src1(b->dstColorBlendFactor) ||
                diag_is_src1(b->srcAlphaBlendFactor) || diag_is_src1(b->dstAlphaBlendFactor)) {
                static _Atomic unsigned diag_dual_pipes;
                unsigned d = atomic_fetch_add(&diag_dual_pipes, 1) + 1;
                uint8_t has_loc1 = 0, dual_ok = 0, dual_reason = 0;
                int have = 0;
                for (uint32_t s = 0; s < ci->stageCount; s++) {
                    if (!(ci->pStages[s].stage & VK_SHADER_STAGE_FRAGMENT_BIT)) continue;
                    have = mod_get_info((uint64_t)(uintptr_t)ci->pStages[s].module, NULL, &has_loc1, &dual_ok, &dual_reason, NULL);
                    break;
                }
                if (!have) { has_loc1 = 0; dual_ok = 0; dual_reason = 0; }
                if (!dual_ok) {
                    unsigned u = atomic_fetch_add(&diag_src1_unwritten, 1) + 1;
                    if (u <= 8) VLOG("guest diag: SRC1 pipeline #%u fragment has no dual-source output (has_loc1=%u reason=%u)",
                                     d, (unsigned)has_loc1, (unsigned)dual_reason);
                }
                if (d == 1 || d % 256 == 0)
                    VLOG("guest diag: dual-source blend pipelines %u (attachment %u: srcC %d dstC %d srcA %d dstA %d; unwritten %u)",
                         d, a, (int)b->srcColorBlendFactor, (int)b->dstColorBlendFactor, (int)b->srcAlphaBlendFactor,
                         (int)b->dstAlphaBlendFactor, atomic_load(&diag_src1_unwritten));
                break;
            }
        }
    }
}

// Per-command-buffer state for the lazy in-pass render-pass split (DM_GUEST_VK_SPLIT_INPASS_RP).
enum { CB_TAB_N = 256 };
typedef struct {
    uint64_t cb;
    uint8_t state;                 // 0 empty, 1 live, 2 tombstone
    VkCommandPool pool;
    uint8_t active, cut, split_ok, subpass, subpassCount, query_depth;
    uint8_t sc[8];                 // VkSubpassContents per subpass
    VkRenderPass rp, begin_rp, resume_rp;
    VkFramebuffer fb;
    VkRect2D area;
} cb_rp_t;
static cb_rp_t cb_tab[CB_TAB_N];
static pthread_mutex_t cb_mu = PTHREAD_MUTEX_INITIALIZER;
static unsigned cb_slot(uint64_t k) { return (unsigned)((k * 11400714819323198485ull) >> 56) & (CB_TAB_N - 1); }
static cb_rp_t *cb_find_locked(uint64_t k) {
    if (!k) return NULL;
    unsigned i = cb_slot(k);
    for (unsigned n = 0; n < CB_TAB_N; n++, i = (i + 1) & (CB_TAB_N - 1)) {
        cb_rp_t *e = &cb_tab[i];
        if (e->state == 0) return NULL;
        if (e->state == 1 && e->cb == k) return e;
    }
    return NULL;
}
static cb_rp_t *cb_get_locked(uint64_t k) {
    if (!k) return NULL;
    unsigned i = cb_slot(k), first_tomb = CB_TAB_N;
    for (unsigned n = 0; n < CB_TAB_N; n++, i = (i + 1) & (CB_TAB_N - 1)) {
        cb_rp_t *e = &cb_tab[i];
        if (e->state == 0) {
            unsigned dst = first_tomb != CB_TAB_N ? first_tomb : i;
            cb_rp_t *ne = &cb_tab[dst];
            memset(ne, 0, sizeof *ne); ne->cb = k; ne->state = 1;
            return ne;
        }
        if (e->state == 2) { if (first_tomb == CB_TAB_N) first_tomb = i; continue; }
        if (e->cb == k) return e;
    }
    if (first_tomb != CB_TAB_N) {
        cb_rp_t *ne = &cb_tab[first_tomb];
        memset(ne, 0, sizeof *ne); ne->cb = k; ne->state = 1;
        return ne;
    }
    return NULL;
}
static void cb_remove_locked(uint64_t k) { cb_rp_t *e = cb_find_locked(k); if (e) e->state = 2; }
static void cb_clear_pass_locked(cb_rp_t *e) { if (!e) return; e->active = 0; e->cut = 0; e->query_depth = 0; }

// KH2 draws on a 72 KiB nn::os fiber. A cold Android pipeline compile may use
// more stack than the entire fiber. All six Vulkan arguments are in x0-x5;
// use the same guarded host stack as the Metal backend, without copying them.
// every entry the guest gets for a call that can reach the driver's compiler, device creation or WSI runs on the big
// host stack (dm_bigstack_enter carries x0-x7) with the host's FPCR (vka_fpenv.h, as vka_gl.c's HOOK): the driver's compiler and the threads it starts at
// device creation must not inherit the game's flush-to-zero FPCR. Hades creates ~1,900 pipelines a minute on game threads.
#define GUEST_BIGSTACK(fn) extern const char fn##_bs[];                                              \
    __asm__(".text\n.p2align 2\n.hidden " #fn "_bs\n" #fn "_bs:\n"                                  \
            "    adrp x16, " #fn "\n    add x16, x16, :lo12:" #fn "\n    b dm_bigstack_enter\n");
#define FP_IN uint64_t fp_ = vka_fp_enter(vka_fp_guest())
#define FP_OUT vka_fp_leave(fp_)
static PFN_vkCreateShaderModule fpreal_vkCreateShaderModule;
static PFN_vkDestroyShaderModule real_destroy_shader_module;
static int frag_stage_index(const VkGraphicsPipelineCreateInfo *p) {
    if (!p || !p->pStages) return -1;
    for (uint32_t s = 0; s < p->stageCount; s++)
        if (p->pStages[s].stage & VK_SHADER_STAGE_FRAGMENT_BIT) return (int)s;
    return -1;
}
static VkResult fp_vkCreateGraphicsPipelines(VkDevice d, VkPipelineCache c, uint32_t n, const VkGraphicsPipelineCreateInfo *ci, const VkAllocationCallbacks *a, VkPipeline *out) __attribute__((used));
static VkResult fp_vkCreateGraphicsPipelines(VkDevice d, VkPipelineCache c, uint32_t n, const VkGraphicsPipelineCreateInfo *ci, const VkAllocationCallbacks *a, VkPipeline *out) {
    FP_IN;
    if (diag_on > 0 && ci) for (uint32_t i = 0; i < n; i++) diag_pipeline(&ci[i]);
    VkResult r;
    if (!dual_src_on || !ci || n == 0) {
        r = compile_pipelines(d, c, n, ci, NULL, out);
    } else {
        int any = 0;
        for (uint32_t i = 0; i < n && !any; i++) {
            if (!blend_reads_src1(ci[i].pColorBlendState)) continue;
            int fi = frag_stage_index(&ci[i]);
            if (fi < 0) continue;
            if (mod_has_dual((uint64_t)(uintptr_t)ci[i].pStages[fi].module)) any = 1;
        }
        if (!any) {
            r = compile_pipelines(d, c, n, ci, NULL, out);
        } else {
            VkGraphicsPipelineCreateInfo *local_ci = calloc(n, sizeof *local_ci);
            VkPipelineShaderStageCreateInfo **local_stages = calloc(n, sizeof *local_stages);
            VkShaderModule *temp_mods = calloc(n, sizeof *temp_mods);
            if (!local_ci || !local_stages || !temp_mods) {
                free(local_ci); free(local_stages); free(temp_mods);
                r = compile_pipelines(d, c, n, ci, NULL, out);
            } else {
                for (uint32_t i = 0; i < n; i++) {
                    local_ci[i] = ci[i];
                    if (!blend_reads_src1(ci[i].pColorBlendState)) continue;
                    int fi = frag_stage_index(&ci[i]);
                    if (fi < 0) continue;
                    size_t words_nw = 0;
                    uint32_t *words = mod_copy_dual((uint64_t)(uintptr_t)ci[i].pStages[fi].module, &words_nw);
                    if (!words) continue;
                    VkShaderModuleCreateInfo mci = {.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
                        .codeSize = words_nw * sizeof(uint32_t), .pCode = words};
                    VkShaderModule tm = VK_NULL_HANDLE;
                    VkResult mr = fpreal_vkCreateShaderModule(d, &mci, NULL, &tm);
                    free(words);
                    if (mr != VK_SUCCESS || tm == VK_NULL_HANDLE) {
                        if (tm != VK_NULL_HANDLE && real_destroy_shader_module) real_destroy_shader_module(d, tm, NULL);
                        continue;
                    }
                    VkPipelineShaderStageCreateInfo *sc = malloc(ci[i].stageCount * sizeof *sc);
                    if (!sc) {
                        if (real_destroy_shader_module) real_destroy_shader_module(d, tm, NULL);
                        continue;
                    }
                    memcpy(sc, ci[i].pStages, ci[i].stageCount * sizeof *sc);
                    sc[fi].module = tm;
                    local_stages[i] = sc;
                    local_ci[i].pStages = sc;
                    temp_mods[i] = tm;
                    static _Atomic unsigned swapped;
                    unsigned k = atomic_fetch_add(&swapped, 1) + 1;
                    if (k == 1 || k % 256 == 0)
                        VLOG("guest vkCreateGraphicsPipelines: dual-source shader module swapped in %u pipeline(s) (module %p)",
                             k, (void *)(uintptr_t)ci[i].pStages[fi].module);
                }
                r = compile_pipelines(d, c, n, local_ci, NULL, out);
                for (uint32_t i = 0; i < n; i++)
                    if (temp_mods[i] != VK_NULL_HANDLE && real_destroy_shader_module)
                        real_destroy_shader_module(d, temp_mods[i], NULL);
                for (uint32_t i = 0; i < n; i++) free(local_stages[i]);
                free(local_stages); free(temp_mods); free(local_ci);
            }
        }
    }
    FP_OUT;
    if (r != VK_SUCCESS) { static int fails; if (fails++ < 16) VRED("guest vkCreateGraphicsPipelines: %d (%u pipelines)", (int)r, n); }
    return r;
}
GUEST_BIGSTACK(fp_vkCreateGraphicsPipelines)
// The other calls the host FPCR matters for: (name, return, params, args)
#define GUEST_FP(X) \
    X(vkCreateComputePipelines, VkResult, (VkDevice d, VkPipelineCache c, uint32_t n, const VkComputePipelineCreateInfo *ci, const VkAllocationCallbacks *a, VkPipeline *out), (d, c, n, ci, NULL, out)) \
    X(vkDeviceWaitIdle, VkResult, (VkDevice d), (d)) \
    X(vkWaitForFences, VkResult, (VkDevice d, uint32_t n, const VkFence *f, VkBool32 all, uint64_t t), (d, n, f, all, t)) \
    X(vkEnumeratePhysicalDevices, VkResult, (VkInstance i, uint32_t *n, VkPhysicalDevice *out), (i, n, out)) \
    X(vkCreatePipelineCache, VkResult, (VkDevice d, const VkPipelineCacheCreateInfo *ci, const VkAllocationCallbacks *a, VkPipelineCache *out), (d, ci, NULL, out))
#define UNPAREN(...) __VA_ARGS__
#define FP_WRAP(f, ret, params, args) static PFN_##f fpreal_##f;                                     \
    static ret fp_##f params __attribute__((used));                                                   \
    static ret fp_##f params { FP_IN; ret r = fpreal_##f args; FP_OUT; if (r != VK_SUCCESS) { static int fails; if (fails++ < 16) VRED("guest " #f ": %d", (int)r); } return r; } \
    GUEST_BIGSTACK(fp_##f)
GUEST_FP(FP_WRAP)
#undef FP_WRAP
// vkCreateShaderModule: normalize Hagi's ArrayStride/MatrixStride SPIR-V, prepare dual-source modules, and track module metadata.
static VkResult fp_vkCreateShaderModule(VkDevice d, const VkShaderModuleCreateInfo *ci, const VkAllocationCallbacks *a, VkShaderModule *out) __attribute__((used));
static VkResult fp_vkCreateShaderModule(VkDevice d, const VkShaderModuleCreateInfo *ci, const VkAllocationCallbacks *a, VkShaderModule *out) {
    (void)a; FP_IN;
    const VkShaderModuleCreateInfo *use = ci;
    VkShaderModuleCreateInfo copy;
    uint32_t *p_stride = NULL, *p_matrix = NULL, *p_nonuniform = NULL;
    int aligned = ci && ci->pCode && ci->codeSize >= 20 && (ci->codeSize & 3u) == 0 && (((uintptr_t)ci->pCode) & 3u) == 0;
    const uint32_t *code = aligned ? ci->pCode : NULL;
    size_t nw = aligned ? ci->codeSize / 4 : 0;
    if (aligned) {
        if (fix_strides_on) {
            size_t out_nw = 0;
            uint32_t moved = 0, stripped = 0;
            char err[160]; err[0] = 0;
            p_stride = vka_spv_fix_member_strides(code, nw, &out_nw, &moved, &stripped, err, sizeof err);
            if (p_stride) {
                code = p_stride; nw = out_nw;
                static _Atomic unsigned patched_mods, total_moved, total_stripped;
                unsigned n = atomic_fetch_add(&patched_mods, 1) + 1;
                atomic_fetch_add(&total_moved, moved);
                atomic_fetch_add(&total_stripped, stripped);
                if (n == 1 || n % 512 == 0)
                    VLOG("guest vkCreateShaderModule: ArrayStride fixed in %u module(s) (%u moved, %u stripped total; this module %u moved, %u stripped)", n,
                         atomic_load(&total_moved), atomic_load(&total_stripped), moved, stripped);
            } else if (err[0]) {
                static _Atomic unsigned refused;
                unsigned n = atomic_fetch_add(&refused, 1) + 1;
                if (n <= 8) VRED("guest vkCreateShaderModule: ArrayStride fix skipped: %s", err);
            }
        }
        if (fix_matrix_mode) {
            size_t out_nw = 0;
            uint32_t fixed = 0;
            char err[160]; err[0] = 0;
            p_matrix = vka_spv_fix_matrix_layout(code, nw, fix_matrix_mode == 2, &out_nw, &fixed, err, sizeof err);
            if (p_matrix) {
                code = p_matrix; nw = out_nw;
                static _Atomic unsigned fixed_mods, total_fixed;
                unsigned n = atomic_fetch_add(&fixed_mods, 1) + 1;
                atomic_fetch_add(&total_fixed, fixed);
                if (n == 1 || n % 512 == 0)
                    VLOG("guest vkCreateShaderModule: matrix layout fixed in %u module(s) (%u decorations total; this module %u)",
                         n, atomic_load(&total_fixed), fixed);
            } else if (err[0]) {
                static _Atomic unsigned refused;
                unsigned n = atomic_fetch_add(&refused, 1) + 1;
                if (n <= 8) VRED("guest vkCreateShaderModule: matrix layout fix skipped: %s", err);
            }
        }
        if (atomic_load(&nonuniform_ubo_active) && code) {
            size_t out_nw = 0;
            uint32_t marked = 0;
            char err[160]; err[0] = 0;
            p_nonuniform = vka_spv_nonuniform_ubo_arrays(code, nw, &out_nw, &marked, err, sizeof err);
            if (p_nonuniform) {
                code = p_nonuniform; nw = out_nw;
                static _Atomic unsigned nu_mods, nu_total;
                unsigned n = atomic_fetch_add(&nu_mods, 1) + 1;
                atomic_fetch_add(&nu_total, marked);
                if (n == 1 || n % 512 == 0)
                    VLOG("guest vkCreateShaderModule: NonUniform UBO descriptor arrays fixed in %u module(s) (%u decorations total; this module %u)",
                         n, atomic_load(&nu_total), marked);
            } else if (err[0]) {
                static _Atomic unsigned refused;
                unsigned n = atomic_fetch_add(&refused, 1) + 1;
                if (n <= 8) VRED("guest vkCreateShaderModule: NonUniform UBO fix skipped: %s", err);
            }
        }
        if (code != ci->pCode) {
            copy = *ci; copy.pCode = code; copy.codeSize = nw * 4; use = &copy;
        }
    }
    uint32_t *dual_words = NULL;
    size_t dual_nw = 0;
    uint8_t exec_model = 0xff, has_loc1 = 0, dual_ok = 0, dual_reason = 0;
    uint8_t vin_type[32]; memset(vin_type, 0, sizeof vin_type);
    int track_mod = (dual_src_on || diag_on > 0) && use && use->pCode && use->codeSize >= 20 &&
                    (use->codeSize & 3u) == 0 && (((uintptr_t)use->pCode) & 3u) == 0;
    if (track_mod) {
        const uint32_t *mw = use->pCode;
        size_t mnw = use->codeSize / 4;
        int model = vka_spv_entry_model(mw, mnw);
        if (model >= 0) exec_model = (uint8_t)model;
        if (exec_model == 4) {
            has_loc1 = (uint8_t)spv_out_has_loc1(mw, mnw);
            if (dual_src_on) {
                char err[160]; err[0] = 0;
                dual_words = vka_spv_dual_src(mw, mnw, &dual_nw, err, sizeof err);
                if (dual_words) { dual_ok = 1; dual_reason = 0; }
                else {
                    dual_reason = has_loc1 ? 2 : 1;
                    if (has_loc1 && err[0]) {
                        static _Atomic unsigned refused;
                        unsigned n = atomic_fetch_add(&refused, 1) + 1;
                        if (n <= 8) VRED("guest vkCreateShaderModule: dual-source fix skipped: %s", err);
                    }
                }
            }
        } else if (exec_model == 0 && diag_on > 0) {
            spv_vertex_input_types(mw, mnw, vin_type);
            int has_int_in = 0;
            for (unsigned i = 0; i < 32; i++) if (vin_type[i] == 2 || vin_type[i] == 3) { has_int_in = 1; break; }
            if (has_int_in) {
                static _Atomic unsigned logged_int_vs;
                unsigned k = atomic_fetch_add(&logged_int_vs, 1) + 1;
                if (k <= 16) {
                    char locs[384]; size_t off = 0; locs[0] = 0;
                    for (unsigned i = 0; i < 32; i++) {
                        if (vin_type[i] != 2 && vin_type[i] != 3) continue;
                        int w = snprintf(locs + off, sizeof locs - off, "%sloc%u=%s", off ? " " : "", i, diag_vtype_name(vin_type[i]));
                        if (w < 0 || (size_t)w >= sizeof locs - off) break;
                        off += (size_t)w;
                    }
                    VLOG("guest diag: integer-input vertex shader (%zu bytes): %s", (size_t)use->codeSize, locs);
                }
                if (diag_on >= 2) diag_dump_int_spv(use->pCode, use->codeSize);
            }
        }
    }
    if (diag_on >= 2 && use && use->pCode && use->codeSize >= 20) diag_dump_spv(use->pCode, use->codeSize);
    VkResult r = fpreal_vkCreateShaderModule(d, use, NULL, out);
    if (r == VK_SUCCESS && out && *out != VK_NULL_HANDLE && track_mod) {
        if (!mod_insert((uint64_t)(uintptr_t)*out, exec_model, has_loc1, dual_ok, dual_reason, vin_type, dual_words, dual_nw))
            free(dual_words);
    } else {
        free(dual_words);
    }
    free(p_stride); free(p_matrix); free(p_nonuniform); FP_OUT;
    if (r != VK_SUCCESS) { static _Atomic int fails; if (atomic_fetch_add(&fails, 1) < 16) VRED("guest vkCreateShaderModule: %d", (int)r); }
    return r;
}
GUEST_BIGSTACK(fp_vkCreateShaderModule)
static void guest_vkDestroyShaderModule(VkDevice d, VkShaderModule m, const VkAllocationCallbacks *a) __attribute__((used));
static void guest_vkDestroyShaderModule(VkDevice d, VkShaderModule m, const VkAllocationCallbacks *a) {
    (void)a;
    if (m != VK_NULL_HANDLE) {
        uint32_t *dw = mod_remove((uint64_t)(uintptr_t)m);
        free(dw);
    }
    if (real_destroy_shader_module) real_destroy_shader_module(d, m, NULL);
}
GUEST_BIGSTACK(guest_vkDestroyShaderModule)
// submissions and queue waits hold their queue's lock (queue_lock below): the host's present copy may go on another queue than the
// present's (Hades presents on Turnip's queue family 1, which runs no commands), one the game may be submitting to from another thread
static pthread_mutex_t *queue_lock(VkQueue q);
static void bc_retire_submit(VkQueue q, const VkSubmitInfo *subs, uint32_t nsubs);   // the BC-to-UNORM shim's staging fences (below, with the BC handling): retired after each guest submit
static PFN_vkQueueSubmit fpreal_vkQueueSubmit; static PFN_vkQueueWaitIdle fpreal_vkQueueWaitIdle;
static VkResult fp_vkQueueSubmit(VkQueue q, uint32_t n, const VkSubmitInfo *s, VkFence f) __attribute__((used));
static VkResult fp_vkQueueSubmit(VkQueue q, uint32_t n, const VkSubmitInfo *s, VkFence f) {
    pthread_mutex_t *m = queue_lock(q); pthread_mutex_lock(m);
    FP_IN; VkResult r = fpreal_vkQueueSubmit(q, n, s, f); FP_OUT;
    pthread_mutex_unlock(m); if (r == VK_SUCCESS) bc_retire_submit(q, s, n); return r;
}
GUEST_BIGSTACK(fp_vkQueueSubmit)
static VkResult fp_vkQueueWaitIdle(VkQueue q) __attribute__((used));
static VkResult fp_vkQueueWaitIdle(VkQueue q) {
    pthread_mutex_t *m = queue_lock(q); pthread_mutex_lock(m);
    FP_IN; VkResult r = fpreal_vkQueueWaitIdle(q); FP_OUT;
    pthread_mutex_unlock(m); return r;
}
GUEST_BIGSTACK(fp_vkQueueWaitIdle)
// vkCreateDevice also remembers the device's physical device: the swapchain wrapper checks the game's transform and alpha against the Android surface.
static PFN_vkCreateDevice fpreal_vkCreateDevice;
static VkResult fp_vkCreateDevice(VkPhysicalDevice p, const VkDeviceCreateInfo *ci, const VkAllocationCallbacks *a, VkDevice *out) __attribute__((used));
static VkResult fp_vkCreateDevice(VkPhysicalDevice p, const VkDeviceCreateInfo *ci, const VkAllocationCallbacks *a, VkDevice *out) {
    FP_IN;
    VkResult r;
    if (nonuniform_ubo_on && ci) {
        VkPhysicalDeviceDescriptorIndexingFeatures dif_sup;
        memset(&dif_sup, 0, sizeof dif_sup);
        dif_sup.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DESCRIPTOR_INDEXING_FEATURES;
        VkPhysicalDeviceFeatures2 f2;
        memset(&f2, 0, sizeof f2);
        f2.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2;
        f2.pNext = &dif_sup;
        int have_f2 = 0;
        if (diag_get_feats2) { diag_get_feats2(p, &f2); have_f2 = 1; }
        VkPhysicalDeviceProperties props;
        memset(&props, 0, sizeof props);
        uint32_t dev_api = 0;
        if (diag_get_props) { diag_get_props(p, &props); dev_api = props.apiVersion; }
        int ext_desc_avail = 0, ext_maint3_avail = 0, ext_desc_on = 0, ext_maint3_on = 0;
        for (uint32_t i = 0; i < ci->enabledExtensionCount && ci->ppEnabledExtensionNames; i++) {
            const char *nm = ci->ppEnabledExtensionNames[i];
            if (!nm) continue;
            if (!strcmp(nm, "VK_EXT_descriptor_indexing")) ext_desc_on = 1;
            else if (!strcmp(nm, "VK_KHR_maintenance3")) ext_maint3_on = 1;
        }
        if (guest_enum_dev_exts) {
            uint32_t ne = 0;
            if (guest_enum_dev_exts(p, NULL, &ne, NULL) == VK_SUCCESS && ne) {
                VkExtensionProperties *eps = malloc((size_t)ne * sizeof *eps);
                if (eps) {
                    uint32_t got = ne;
                    if (guest_enum_dev_exts(p, NULL, &got, eps) == VK_SUCCESS || got == ne) {
                        for (uint32_t i = 0; i < got && i < ne; i++) {
                            if (!strcmp(eps[i].extensionName, "VK_EXT_descriptor_indexing")) ext_desc_avail = 1;
                            else if (!strcmp(eps[i].extensionName, "VK_KHR_maintenance3")) ext_maint3_avail = 1;
                        }
                    }
                    free(eps);
                }
            }
        }
        int have_feat = have_f2 && dif_sup.shaderUniformBufferArrayNonUniformIndexing;
        int can_ext_desc = (dev_api >= VK_API_VERSION_1_2) || ext_desc_on || ext_desc_avail;
        int need_maint3 = (guest_api_version < VK_API_VERSION_1_1) && !ext_maint3_on;
        int can_maint3 = !need_maint3 || ext_maint3_avail;
        int has_dup = 0;
        if (ci->pNext) {
            const VkBaseInStructure *b = (const VkBaseInStructure *)ci->pNext;
            while (b) {
                if (b->sType == VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES ||
                    b->sType == VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DESCRIPTOR_INDEXING_FEATURES) { has_dup = 1; break; }
                b = b->pNext;
            }
        }
        if (!have_feat) {
            static _Atomic int told;
            if (atomic_exchange(&told, 1) == 0)
                VRED("guest vkCreateDevice: physical device lacks shaderUniformBufferArrayNonUniformIndexing; NonUniform UBO fix disabled");
            atomic_store(&nonuniform_ubo_active, 0);
            r = fpreal_vkCreateDevice(p, ci, NULL, out);
        } else if (!can_ext_desc || !can_maint3) {
            static _Atomic int told;
            if (atomic_exchange(&told, 1) == 0)
                VRED("guest vkCreateDevice: VK_EXT_descriptor_indexing unavailable; NonUniform UBO fix disabled");
            atomic_store(&nonuniform_ubo_active, 0);
            r = fpreal_vkCreateDevice(p, ci, NULL, out);
        } else if (has_dup) {
            static _Atomic int told;
            if (atomic_exchange(&told, 1) == 0)
                VRED("guest vkCreateDevice: pNext already has Vulkan12/DescriptorIndexing features; NonUniform UBO fix left off");
            atomic_store(&nonuniform_ubo_active, 0);
            r = fpreal_vkCreateDevice(p, ci, NULL, out);
        } else {
            const char *exts_local[16];
            const char **exts = exts_local;
            uint32_t nexts = 0;
            int added_ext = 0;
            int append_desc = ext_desc_avail && !ext_desc_on;
            int append_maint3 = need_maint3 && ext_maint3_avail;
            uint32_t total = ci->enabledExtensionCount + (uint32_t)(append_desc + append_maint3);
            if (total > sizeof exts_local / sizeof *exts_local) {
                exts = malloc((size_t)total * sizeof *exts);
                if (!exts) exts = NULL;
            }
            if (!exts) {
                atomic_store(&nonuniform_ubo_active, 0);
                r = fpreal_vkCreateDevice(p, ci, NULL, out);
            } else {
                for (uint32_t i = 0; i < ci->enabledExtensionCount && ci->ppEnabledExtensionNames; i++) exts[nexts++] = ci->ppEnabledExtensionNames[i];
                if (append_desc) { exts[nexts++] = "VK_EXT_descriptor_indexing"; added_ext = 1; }
                if (append_maint3) exts[nexts++] = "VK_KHR_maintenance3";
                VkPhysicalDeviceDescriptorIndexingFeatures dif_en;
                memset(&dif_en, 0, sizeof dif_en);
                dif_en.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DESCRIPTOR_INDEXING_FEATURES;
                dif_en.pNext = (void *)ci->pNext;
                dif_en.shaderUniformBufferArrayNonUniformIndexing = VK_TRUE;
                VkDeviceCreateInfo ci2 = *ci;
                ci2.pNext = &dif_en;
                ci2.ppEnabledExtensionNames = exts;
                ci2.enabledExtensionCount = nexts;
                r = fpreal_vkCreateDevice(p, &ci2, NULL, out);
                if (exts != exts_local) free(exts);
                if (r == VK_SUCCESS) {
                    atomic_store(&nonuniform_ubo_active, 1);
                    VLOG("guest vkCreateDevice: enabled shaderUniformBufferArrayNonUniformIndexing (ext=%d)", added_ext);
                } else if (r == VK_ERROR_EXTENSION_NOT_PRESENT || r == VK_ERROR_FEATURE_NOT_PRESENT) {
                    VRED("guest vkCreateDevice: NonUniform UBO enable failed (%d); retrying original createInfo", (int)r);
                    r = fpreal_vkCreateDevice(p, ci, NULL, out);
                    atomic_store(&nonuniform_ubo_active, 0);
                } else {
                    atomic_store(&nonuniform_ubo_active, 0);
                }
            }
        }
    } else {
        atomic_store(&nonuniform_ubo_active, 0);
        r = fpreal_vkCreateDevice(p, ci, NULL, out);
    }
    if (diag_on > 0 && ci) {
        static _Atomic int logged;
        if (atomic_exchange(&logged, 1) == 0) {
            char exts[512] = "";
            size_t off = 0;
            for (uint32_t i = 0; i < ci->enabledExtensionCount && i < 32 && ci->ppEnabledExtensionNames; i++) {
                const char *nm = ci->ppEnabledExtensionNames[i];
                if (!nm) continue;
                int w = snprintf(exts + off, sizeof exts - off, "%s%s", off ? " " : "", nm);
                if (w < 0 || (size_t)w >= sizeof exts - off) break;
                off += (size_t)w;
            }
            VLOG("guest diag: device extensions %u: %s", ci->enabledExtensionCount, exts);
            VkPhysicalDeviceFeatures req; memset(&req, 0, sizeof req);
            if (ci->pEnabledFeatures) req = *ci->pEnabledFeatures;
            else {
                const VkBaseInStructure *b = (const VkBaseInStructure *)ci->pNext;
                while (b) {
                    if (b->sType == VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2) {
                        req = ((const VkPhysicalDeviceFeatures2 *)b)->features;
                        break;
                    }
                    b = b->pNext;
                }
            }
            const VkPhysicalDeviceFeatures *rp = &req;
            VkPhysicalDeviceFeatures sup; memset(&sup, 0, sizeof sup);
            int have_sup = 0;
            if (diag_get_feats) { diag_get_feats(p, &sup); have_sup = 1; }
#define DF(f) (unsigned)(rp->f), (unsigned)(have_sup ? sup.f : 0)
            VLOG("guest diag: features req/sup geom %u/%u dualSrc %u/%u indep %u/%u fullDraw %u/%u depthClamp %u/%u depthBiasClamp %u/%u fillNonSolid %u/%u largePts %u/%u wideLines %u/%u multiVP %u/%u logicOp %u/%u clipDist %u/%u fragStores %u/%u vtxStores %u/%u dynUBO %u/%u dynSSBO %u/%u dynSamp %u/%u%s",
                 DF(geometryShader), DF(dualSrcBlend), DF(independentBlend), DF(fullDrawIndexUint32), DF(depthClamp), DF(depthBiasClamp),
                 DF(fillModeNonSolid), DF(largePoints), DF(wideLines), DF(multiViewport), DF(logicOp), DF(shaderClipDistance),
                 DF(fragmentStoresAndAtomics), DF(vertexPipelineStoresAndAtomics),
                 DF(shaderUniformBufferArrayDynamicIndexing), DF(shaderStorageBufferArrayDynamicIndexing),
                 DF(shaderSampledImageArrayDynamicIndexing), have_sup ? "" : " (supported query unavailable)");
#undef DF
            if (have_sup) {
                const VkBool32 *rq = (const VkBool32 *)&req, *sp = (const VkBool32 *)&sup;
                size_t nf = sizeof(VkPhysicalDeviceFeatures) / sizeof(VkBool32);
                for (size_t i = 0; i < nf; i++) if (rq[i] && !sp[i]) {
                    VRED("guest diag: requested device feature is unsupported by physical device");
                    break;
                }
            }
            VkPhysicalDeviceProperties props; memset(&props, 0, sizeof props);
            if (diag_get_props) {
                diag_get_props(p, &props);
                VLOG("guest diag: limits minUBOAlign %llu minSSBOAlign %llu maxVB %u maxVBind %u maxAttrOff %u maxVBStride %u maxPush %u maxColorAtt %u maxDualSrc %u maxStageUBO %u maxStageSamplers %u",
                     (unsigned long long)props.limits.minUniformBufferOffsetAlignment,
                     (unsigned long long)props.limits.minStorageBufferOffsetAlignment,
                     props.limits.maxVertexInputAttributes, props.limits.maxVertexInputBindings,
                     props.limits.maxVertexInputAttributeOffset, props.limits.maxVertexInputBindingStride,
                     props.limits.maxPushConstantsSize, props.limits.maxColorAttachments,
                     props.limits.maxFragmentDualSrcAttachments,
                     props.limits.maxPerStageDescriptorUniformBuffers,
                     props.limits.maxPerStageDescriptorSamplers);
                diag_max_vb_bindings = props.limits.maxVertexInputBindings;
                diag_max_vb_attrs = props.limits.maxVertexInputAttributes;
                diag_max_vb_stride = props.limits.maxVertexInputBindingStride;
                diag_max_attr_offset = props.limits.maxVertexInputAttributeOffset;
            }
        }
    }
    FP_OUT;
    VLOG("guest vkCreateDevice: %d (%u queue families, %u extensions)", r, ci ? ci->queueCreateInfoCount : 0, ci ? ci->enabledExtensionCount : 0);
    if (r == VK_SUCCESS) { last_physical = p; last_device = *out; }
    return r;
}
GUEST_BIGSTACK(fp_vkCreateDevice)
#define GUEST_WSI(X) X(vkQueuePresentKHR) X(vkCreateSwapchainKHR) X(vkDestroySwapchainKHR) X(vkDestroySurfaceKHR) X(vkAcquireNextImageKHR) \
    X(vkGetPhysicalDeviceSurfaceSupportKHR) X(vkGetPhysicalDeviceSurfaceCapabilitiesKHR) X(vkGetPhysicalDeviceSurfaceFormatsKHR) X(vkGetPhysicalDeviceSurfacePresentModesKHR) \
    X(vkGetSwapchainImagesKHR) X(vkGetDeviceQueue)
#define DECLARE(f) static PFN_##f real_##f;
GUEST_WSI(DECLARE)
#undef DECLARE
static pthread_once_t once = PTHREAD_ONCE_INIT;

static void load_noalloc(void);
static void load_proxy(void);
static int synth_khr_surface;   // the driver offers VK_KHR_android_surface but not VK_KHR_surface: present both guest names for it (see open_loader)
static void open_loader(void) {
    loader = vka_driver_open();
    if (!loader) loader = dlopen("libvulkan.so", RTLD_NOW | RTLD_LOCAL);
    if (!loader) die("[RED] guest Vulkan: cannot open Android's Vulkan loader: %s", dlerror());
    const char *fs_env = getenv("DM_GUEST_VK_FIX_STRIDES");
    fix_strides_on = (!fs_env || !*fs_env || atoi(fs_env) != 0);
    if (!fix_strides_on) VLOG("guest vkCreateShaderModule: DM_GUEST_VK_FIX_STRIDES=0 (disabled)");
    fix_matrix_mode = 1;
    const char *fm_env = getenv("DM_GUEST_VK_FIX_MATRIX");
    if (fm_env && *fm_env) {
        int v = atoi(fm_env);
        if (v == 0 || v == 1 || v == 2) fix_matrix_mode = v;
    }
    if (fix_matrix_mode == 0) VLOG("guest vkCreateShaderModule: DM_GUEST_VK_FIX_MATRIX=0 (disabled)");
    else if (fix_matrix_mode == 2) VLOG("guest vkCreateShaderModule: DM_GUEST_VK_FIX_MATRIX=2 (RowMajor)");
    const char *ds_env = getenv("DM_GUEST_VK_DUAL_SRC");
    dual_src_on = (!ds_env || !*ds_env || atoi(ds_env) != 0);
    if (!dual_src_on) VLOG("guest vkCreateShaderModule: DM_GUEST_VK_DUAL_SRC=0 (disabled)");
    // Hagi's Android guest-Vulkan workarounds default on for Super Mario Galaxy and Galaxy 2 (the same engine); each DM_GUEST_VK_* env overrides its own.
    split_inpass_on = (DM_GAME_PROGRAM_ID == 0x010099C022B96000ull || DM_GAME_PROGRAM_ID == 0x0100FD8022DAA000ull) ? 1 : 0;
    const char *sp_env = getenv("DM_GUEST_VK_SPLIT_INPASS_RP");
    if (sp_env && *sp_env) split_inpass_on = (atoi(sp_env) != 0);
    if (split_inpass_on || (sp_env && *sp_env))
        VLOG("guest vk: DM_GUEST_VK_SPLIT_INPASS_RP=%d (in-pass render pass split %s)", split_inpass_on, split_inpass_on ? "on" : "off");
    nonuniform_ubo_on = (DM_GAME_PROGRAM_ID == 0x010099C022B96000ull || DM_GAME_PROGRAM_ID == 0x0100FD8022DAA000ull) ? 1 : 0;
    const char *nu_env = getenv("DM_GUEST_VK_NONUNIFORM_UBO");
    if (nu_env && *nu_env) nonuniform_ubo_on = (atoi(nu_env) != 0);
    if (nonuniform_ubo_on || (nu_env && *nu_env))
        VLOG("guest vk: DM_GUEST_VK_NONUNIFORM_UBO=%d (NonUniform UBO descriptor array fix %s)", nonuniform_ubo_on, nonuniform_ubo_on ? "on" : "off");
    const char *diag_env = getenv("DM_GUEST_VK_DIAG");
    diag_on = diag_env ? atoi(diag_env) : 0;
    if (diag_on > 0) VLOG("guest vk diag: DM_GUEST_VK_DIAG=%d", diag_on);
    diag_get_feats = (PFN_vkGetPhysicalDeviceFeatures)dlsym(loader, "vkGetPhysicalDeviceFeatures");
    diag_get_feats2 = (PFN_vkGetPhysicalDeviceFeatures2)dlsym(loader, "vkGetPhysicalDeviceFeatures2");
    if (!diag_get_feats2) diag_get_feats2 = (PFN_vkGetPhysicalDeviceFeatures2)dlsym(loader, "vkGetPhysicalDeviceFeatures2KHR");
    guest_enum_dev_exts = (PFN_vkEnumerateDeviceExtensionProperties)dlsym(loader, "vkEnumerateDeviceExtensionProperties");
    diag_get_props = (PFN_vkGetPhysicalDeviceProperties)dlsym(loader, "vkGetPhysicalDeviceProperties");
    diag_get_fmt_props = (PFN_vkGetPhysicalDeviceFormatProperties)dlsym(loader, "vkGetPhysicalDeviceFormatProperties");
    diag_get_mem_props = (PFN_vkGetPhysicalDeviceMemoryProperties)dlsym(loader, "vkGetPhysicalDeviceMemoryProperties");
    gipa = (PFN_vkGetInstanceProcAddr)dlsym(loader, "vkGetInstanceProcAddr");
    create_instance = (PFN_vkCreateInstance)dlsym(loader, "vkCreateInstance");
    enumerate_extensions = (PFN_vkEnumerateInstanceExtensionProperties)dlsym(loader, "vkEnumerateInstanceExtensionProperties");
    compile_pipelines = (PFN_vkCreateGraphicsPipelines)dlsym(loader, "vkCreateGraphicsPipelines");
    if (!compile_pipelines) die("[RED] guest Vulkan: selected loader lacks vkCreateGraphicsPipelines");
    real_gdpa = (PFN_vkGetDeviceProcAddr)dlsym(loader, "vkGetDeviceProcAddr");
#define LOADFP(f, ret, params, args) fpreal_##f = (PFN_##f)dlsym(loader, #f); if (!fpreal_##f) die("[RED] guest Vulkan: selected loader lacks " #f);
    GUEST_FP(LOADFP)
    LOADFP(vkCreateShaderModule, , , )
    LOADFP(vkCreateDevice, , , )
    LOADFP(vkQueueSubmit, , , )
    LOADFP(vkQueueWaitIdle, , , )
#undef LOADFP
#define LOAD(f) real_##f = (PFN_##f)dlsym(loader, #f); if (!real_##f) die("[RED] guest Vulkan: selected loader lacks " #f);
    GUEST_WSI(LOAD)
#undef LOAD
    if (!gipa || !create_instance || !enumerate_extensions) die("[RED] guest Vulkan: selected loader lacks Vulkan instance dispatch");
    {   // SDL_GPU requires VK_KHR_surface beside VK_NN_vi_surface; Android drivers offer VK_KHR_android_surface under neither name.
        // Remember to present that one extension under both names (enumerate below), and to enable it once (create below).
        uint32_t n = 0;
        if (enumerate_extensions(NULL, &n, NULL) == VK_SUCCESS && n) {
            VkExtensionProperties *t = malloc((size_t)n * sizeof *t);
            uint32_t m = n;
            if (t && (enumerate_extensions(NULL, &m, t) == VK_SUCCESS || m == n)) {
                int has_android = 0, has_khr = 0;
                for (uint32_t i = 0; i < m; i++) {
                    if (!strcmp(t[i].extensionName, GUEST_ANDROID_SURFACE)) has_android = 1;
                    if (!strcmp(t[i].extensionName, "VK_KHR_surface")) has_khr = 1;
                }
                synth_khr_surface = has_android && !has_khr;
            }
            free(t);
        }
    }
    load_noalloc();
    load_proxy();
    VLOG("guest Vulkan: Android loader (%s), mapping VI surfaces to the game window", vka_driver_tag() ? vka_driver_tag() : "system");
}

static VkResult enumerate(const char *layer, uint32_t *count, VkExtensionProperties *props) {
    if (!synth_khr_surface) {
        VkResult r = enumerate_extensions(layer, count, props);
        if (props && (r == VK_SUCCESS || r == VK_INCOMPLETE)) guest_extension_names(props, *count);
        return r;
    }
    // One synthesized VK_KHR_surface entry beside the renamed VK_KHR_android_surface (see open_loader): the guest's
    // two-call enumeration must see the same total on the count query and on the fill.
    uint32_t n = 0;
    VkResult r = enumerate_extensions(layer, &n, NULL);
    if (r != VK_SUCCESS || !n) return r;
    VkExtensionProperties *tmp = malloc((size_t)n * sizeof *tmp);
    if (!tmp) return VK_ERROR_OUT_OF_HOST_MEMORY;
    uint32_t m = n;
    r = enumerate_extensions(layer, &m, tmp);
    if (r != VK_SUCCESS && r != VK_INCOMPLETE) { free(tmp); return r; }
    guest_extension_names(tmp, m);
    uint32_t total = m + 1, cap = props ? *count : 0;
    if (props) {
        uint32_t fill = cap < m ? cap : m;
        memcpy(props, tmp, (size_t)fill * sizeof *props);
        if (cap > m) { strcpy(props[m].extensionName, "VK_KHR_surface"); props[m].specVersion = 25; }
    }
    free(tmp);
    *count = total;
    return props && cap < total ? VK_INCOMPLETE : VK_SUCCESS;
}

static VkResult create(const VkInstanceCreateInfo *in, const VkAllocationCallbacks *alloc, VkInstance *instance) {
    guest_api_version = (in && in->pApplicationInfo) ? in->pApplicationInfo->apiVersion : VK_API_VERSION_1_0;
    if (diag_on > 0) {
        static _Atomic int logged_ver;
        if (atomic_exchange(&logged_ver, 1) == 0)
            VLOG("guest vkCreateInstance: apiVersion %u.%u", VK_API_VERSION_MAJOR(guest_api_version), VK_API_VERSION_MINOR(guest_api_version));
    }
    const char *local[8], **names = local;
    if (in->enabledExtensionCount > sizeof local / sizeof *local) {
        names = malloc((size_t)in->enabledExtensionCount * sizeof *names);
        if (!names) return VK_ERROR_OUT_OF_HOST_MEMORY;
    }
    uint32_t nnames = 0;
    for (uint32_t i = 0; i < in->enabledExtensionCount; ++i) {
        const char *name = in->ppEnabledExtensionNames[i];
        // Both guest names for the one Android extension (see open_loader) enable it once: keep the first, drop later ones.
        int android_surface = !strcmp(name, VK_NN_VI_SURFACE_EXTENSION_NAME) || (synth_khr_surface && !strcmp(name, "VK_KHR_surface"));
        names[nnames++] = android_surface ? GUEST_ANDROID_SURFACE : name;
    }
    if (synth_khr_surface) {   // both guest names enabled: the driver gets VK_KHR_android_surface once
        int seen = 0;
        for (uint32_t i = 0; i < nnames;) {
            if (!strcmp(names[i], GUEST_ANDROID_SURFACE)) {
                if (seen) { memmove(&names[i], &names[i + 1], (size_t)(nnames - i - 1) * sizeof *names); nnames--; continue; }
                seen = 1;
            }
            i++;
        }
    }
    VkInstanceCreateInfo ci = *in;
    ci.ppEnabledExtensionNames = names;
    ci.enabledExtensionCount = nnames;
    FP_IN; VkResult r = create_instance(&ci, NULL, instance); FP_OUT;
    if (names != local) free(names);
    VLOG("guest vkCreateInstance: %d", r);
    return r;
}

// the guest's swapchain outlives the Android window. On the Switch the VI layer never goes away, so a Switch game has no path for a lost
// surface: Hades given VK_ERROR_SURFACE_LOST_KHR after the Home button ... (see the game's README). The guest gets handles of the host's own:
//  - a surface (GSurf) whose Android surface is made again on the window Android gives back;
//  - a swapchain (GSwap) whose images are plain images of the host's (proxies). Each present copies the proxy into an image of the real Android
//    swapchain and presents that. The real swapchain is made again on a new window; while there is none, acquire and present wait (the game is
//    in the background, and the launcher has paused it) in 16 ms slices that never hold the window, so surfaceDestroyed is not held up.
// The real swapchain should have as many images as the guest asked for (Hades indexes its per-frame arrays with the image index), but Android's
// WSI may return more -- compositor buffers, and a spare for MAILBOX (Mewgenics: 5 real for 3 guest, unlowerable by minImageCount). So acquire
// records the real index each guest slot was handed (real_of) and present copies into that real image: never a blind guest==real index, which
// presented a never-acquired image every (n+1)-th frame and looped SURFACE_LOST on every recreation. After a window change a present may copy
// into another real image than its index (acquired by the host itself).
// Orientation: the guest sees Switch VI semantics (caps report IDENTITY at the VI layer's size, guest_vkGetPhysicalDeviceSurfaceCapabilitiesKHR),
// so its proxy frames are upright. The real swapchain is IDENTITY at the window size and each present aspect-fits the proxy (the VI crop
// rectangle as source) into it with black bars -- the compositor neither rotates nor stretches (Mewgenics on a 2400x1080 window: guest
// 1920x1080 at the panel's ROTATE_270 showed rotated and stretched to fill). The launcher locks sensor-landscape, so the window size is
// already in the orientation the picture is shown in.
enum { GMAX = 8 };
typedef struct GSurf { struct GSurf *next; VkInstance inst; VkSurfaceKHR real; uint64_t epoch; } GSurf;
typedef struct GSwap {
    struct GSwap *next; VkDevice dev; GSurf *surf; VkSwapchainCreateInfoKHR ci; uint32_t asked, want_min;
    VkPresentModeKHR mode;   // present mode of the real swapchain last made successfully: the guest's, or FIFO after the MAILBOX downgrade in swap_window
    VkSwapchainKHR real; uint64_t epoch; uint32_t nreal; VkImage img[GMAX]; VkSemaphore copied[GMAX], acq[GMAX]; uint32_t acq_at;
    uint32_t n; VkImage proxy[GMAX]; VkDeviceMemory mem[GMAX]; VkFence done[GMAX]; int busy[GMAX];
    uint32_t real_of[GMAX];   // the real image index the guest's slot i was acquired with; UINT32_MAX while the slot is not acquired (awaiting its present)
    VkExtent2D rext;   // extent of the real swapchain last made (the window size; the guest's extent is ci.imageExtent)
    int blit;   // 1 when the guest format can be blit-scaled linearly, -1 when it cannot (centre-crop copy then); 0 = not yet asked
    uint8_t cleared[GMAX]; uint32_t last_dx, last_dy, last_dw, last_dh;   // black bars cleared once per real image unless the dst rect changes
    uint32_t family; VkQueue cq; VkCommandPool pool; VkCommandBuffer cb[GMAX];
} GSwap;
static GSurf *surfaces; static GSwap *swaps;
static pthread_mutex_t present_mu = PTHREAD_MUTEX_INITIALIZER;   // the surface / swapchain lists and every real swapchain call but the acquire
static uint32_t geom_w, geom_h; static uint64_t geom_epoch;   // window buffer geometry last set, and on which generation
static struct { VkQueue q; uint32_t family; pthread_mutex_t mu; } queues[16] = {[0 ... 15] = {.mu = PTHREAD_MUTEX_INITIALIZER}}; static _Atomic unsigned nqueues;
static pthread_mutex_t other_queue_mu = PTHREAD_MUTEX_INITIALIZER;   // a queue not from vkGetDeviceQueue
static pthread_mutex_t *queue_lock(VkQueue q) {
    unsigned n = atomic_load(&nqueues);
    for (unsigned i = 0; i < n; i++) if (queues[i].q == q) return &queues[i].mu;
    return &other_queue_mu;
}
#define PROXY_FNS(X) X(vkCreateImage) X(vkDestroyImage) X(vkGetImageMemoryRequirements) X(vkAllocateMemory) X(vkFreeMemory) X(vkBindImageMemory) X(vkCreateBuffer) X(vkGetBufferMemoryRequirements) \
    X(vkCreateCommandPool) X(vkDestroyCommandPool) X(vkAllocateCommandBuffers) X(vkBeginCommandBuffer) X(vkEndCommandBuffer) X(vkResetCommandBuffer) \
    X(vkCmdPipelineBarrier) X(vkCmdCopyImage) X(vkCmdCopyBufferToImage) X(vkCmdBlitImage) X(vkCmdClearColorImage) X(vkCreateSemaphore) X(vkDestroySemaphore) X(vkCreateFence) X(vkDestroyFence) X(vkResetFences) X(vkGetFenceStatus) \
    X(vkGetPhysicalDeviceMemoryProperties) X(vkGetPhysicalDeviceFormatProperties) \
    X(vkGetPhysicalDeviceQueueFamilyProperties)
#define PX_DECL(f) static PFN_##f px_##f;
PROXY_FNS(PX_DECL)
#undef PX_DECL
static void load_proxy(void) {
#define PX_LOAD(f) px_##f = (PFN_##f)dlsym(loader, #f); if (!px_##f) die("[RED] guest Vulkan: selected loader lacks " #f);
    PROXY_FNS(PX_LOAD)
#undef PX_LOAD
}
static GSurf *surf_of(VkSurfaceKHR h) { for (GSurf *s = surfaces; s; s = s->next) if ((uint64_t)(uintptr_t)s == (uint64_t)h) return s; return NULL; }
static GSwap *swap_of(VkSwapchainKHR h) { for (GSwap *s = swaps; s; s = s->next) if ((uint64_t)(uintptr_t)s == (uint64_t)h) return s; return NULL; }
static uint64_t now_epoch(void) { uint64_t e; ANativeWindow *w = vka_guest_acquire_window(&e); if (!w) return 0; ANativeWindow_release(w); vka_guest_end_wsi(); return e; }

static VkResult surface(VkInstance instance, const VkViSurfaceCreateInfoNN *in, const VkAllocationCallbacks *alloc, VkSurfaceKHR *out) {
    if (!in || in->sType != VK_STRUCTURE_TYPE_VI_SURFACE_CREATE_INFO_NN || !in->window || in->flags || in->pNext) return VK_ERROR_INITIALIZATION_FAILED;
    // vi::GetNativeWindow returns the guest's VI token, not an ANativeWindow pointer: the Android surface is made on the game window (surf_window)
    GSurf *s = calloc(1, sizeof *s);
    if (!s) return VK_ERROR_OUT_OF_HOST_MEMORY;
    s->inst = instance;
    pthread_mutex_lock(&present_mu);
    s->next = surfaces; surfaces = s;
    pthread_mutex_unlock(&present_mu);
    *out = (VkSurfaceKHR)(uintptr_t)s;
    VLOG("guest vkCreateViSurfaceNN: %d", VK_SUCCESS);
    return VK_SUCCESS;
}

// The real swapchain's images, semaphores, the copies' command buffers; under present_mu
static void swap_drop_real(GSwap *s) {
    for (uint32_t i = 0; i < s->n; i++) if (s->busy[i]) { FP_IN; fpreal_vkWaitForFences(s->dev, 1, &s->done[i], VK_TRUE, UINT64_MAX); FP_OUT; s->busy[i] = 0; }
    for (uint32_t i = 0; i < GMAX; i++) { s->img[i] = VK_NULL_HANDLE; s->real_of[i] = UINT32_MAX; s->cleared[i] = 0; }   // the semaphores stay: a failed present still waits on its semaphore, and they serve the next swapchain
    if (s->real) real_vkDestroySwapchainKHR(s->dev, s->real, NULL);
    s->real = VK_NULL_HANDLE; s->nreal = 0; s->epoch = 0;
}
// The Android surface of the current window for s; under present_mu. 0: no window now
static int surf_window(GSurf *g) {
    uint64_t e; ANativeWindow *w = vka_guest_acquire_window(&e);
    if (!w) return 0;
    if (g->real && g->epoch == e) { ANativeWindow_release(w); vka_guest_end_wsi(); return 1; }
    for (GSwap *s = swaps; s; s = s->next) if (s->surf == g && s->real) swap_drop_real(s);   // made on the old window
    if (g->real) real_vkDestroySurfaceKHR(g->inst, g->real, NULL);
    g->real = VK_NULL_HANDLE;
    PFN_vkCreateAndroidSurfaceKHR fn = (PFN_vkCreateAndroidSurfaceKHR)gipa(g->inst, "vkCreateAndroidSurfaceKHR");
    VkAndroidSurfaceCreateInfoKHR ci = {.sType = VK_STRUCTURE_TYPE_ANDROID_SURFACE_CREATE_INFO_KHR, .window = w};
    FP_IN; VkResult r = fn ? fn(g->inst, &ci, NULL, &g->real) : VK_ERROR_EXTENSION_NOT_PRESENT; FP_OUT;
    ANativeWindow_release(w); vka_guest_end_wsi();
    if (r != VK_SUCCESS) { g->real = VK_NULL_HANDLE; VRED("guest Vulkan: the Android surface on window %p: %d", (void *)w, r); return 0; }
    static int n; if (n++ < 8) VLOG("guest surface: Android surface on window %p (window generation %llu)", (void *)w, (unsigned long long)e);
    g->epoch = e;
    return 1;
}
// One attempt at the real swapchain in ci (s->real out), lowering minImageCount until the count matches what the guest asked for
// (the Switch gives exactly that; Android's WSI adds the compositor's undequeued buffers: crash with a 4th image, 2026-11-30).
// *n_out receives the image count of the last creation. Under present_mu.
static VkResult swap_real_create(GSwap *s, VkSwapchainCreateInfoKHR *ci, uint32_t floor, uint32_t *n_out) {
    uint32_t target = s->asked > floor ? s->asked : floor;
    FP_IN; VkResult r = real_vkCreateSwapchainKHR(s->dev, ci, NULL, &s->real); FP_OUT;
    uint32_t n = 0;
    for (int tries = 0; r == VK_SUCCESS && tries < 4; tries++) {
        n = 0; real_vkGetSwapchainImagesKHR(s->dev, s->real, &n, NULL);
        VLOG("guest swapchain: %u images for minImageCount %u (game asked %u, floor %u)", n, ci->minImageCount, s->asked, floor);
        if (n <= target || ci->minImageCount <= floor) break;
        uint32_t diff = n - target;
        uint32_t want = ci->minImageCount > diff ? ci->minImageCount - diff : floor;
        if (want < floor) want = floor;
        if (want == ci->minImageCount) break;
        real_vkDestroySwapchainKHR(s->dev, s->real, NULL); s->real = VK_NULL_HANDLE;
        ci->minImageCount = want;
        FP_IN; r = real_vkCreateSwapchainKHR(s->dev, ci, NULL, &s->real); FP_OUT;
    }
    *n_out = n;
    return r;
}
// The real swapchain on the current window, as many images as the guest asked for; under present_mu. 0: no window now
static int swap_window(GSwap *s) {
    if (!surf_window(s->surf)) return 0;
    if (s->real && s->epoch == s->surf->epoch) return 1;
    if (s->real) swap_drop_real(s);
    uint64_t e = s->surf->epoch;
    ANativeWindow *win = vka_guest_begin_wsi(e);
    if (!win) return 0;
    VkSwapchainCreateInfoKHR ci = s->ci;
    // The real swapchain is window-sized with an IDENTITY preTransform (below): the guest proxy is drawn upright into it by the
    // copy/blit (aspect-fit), so SurfaceFlinger neither rotates nor scales it. The launcher's window is landscape (sensorLandscape),
    // so the window size is already in the orientation the picture is shown in -- ANativeWindow_getWidth/Height, not the panel-native
    // caps extent (1080x1920 ROTATE_270 on this phone). Size the window's buffers to that extent before the swapchain exists:
    // libvulkan sets them at creation, and the resize that follows made presents OUT_OF_DATE a few frames in (Mewgenics, 1920x1080
    // guest extent on a 2400x1080 window: 3 good presents, then OUT_OF_DATE on every recreation, caps reporting 0x0 between them).
    {
        int32_t ww = ANativeWindow_getWidth(win), wh = ANativeWindow_getHeight(win);
        if (ww > 0 && wh > 0) ci.imageExtent = (VkExtent2D){(uint32_t)ww, (uint32_t)wh};
        // Once per window generation (and size): getWidth reports the view size, not the buffers', so it cannot tell
        // whether the geometry is already set — and setting it on every recreation re-triggers the resize it precedes.
        uint32_t bw = ci.imageExtent.width, bh = ci.imageExtent.height;
        int32_t fmt = ANativeWindow_getFormat(win);
        if (fmt && bw && bh && (geom_epoch != e || geom_w != bw || geom_h != bh)) {
            int32_t err = ANativeWindow_setBuffersGeometry(win, (int32_t)bw, (int32_t)bh, fmt);
            static int told; if (told++ < 8) VLOG("guest swapchain: window buffers -> %ux%u (%d)", bw, bh, err);
            if (!err) { geom_w = bw; geom_h = bh; geom_epoch = e; }
        }
    }
    ci.surface = s->surf->real; ci.oldSwapchain = VK_NULL_HANDLE; ci.minImageCount = s->want_min; ci.presentMode = s->mode;
    ci.imageUsage |= VK_IMAGE_USAGE_TRANSFER_DST_BIT;
    uint32_t floor = 1;
    int have_caps = 0;
    VkSurfaceCapabilitiesKHR caps;
    memset(&caps, 0, sizeof caps);
    if (last_physical) {   // Android lists IDENTITY / rotations and OPAQUE / INHERIT; a Switch game may ask for a transform or alpha the Android surface lacks
        if (real_vkGetPhysicalDeviceSurfaceCapabilitiesKHR(last_physical, ci.surface, &caps) == VK_SUCCESS) {
            have_caps = 1;
            // IDENTITY for the real swapchain: the proxy content is upright (the guest is told IDENTITY too, below at caps), and the
            // copy/blit draws it upright into the window-sized image. Taking the guest's or the panel's quarter-turn instead made
            // SurfaceFlinger rotate the already-upright landscape frame (Mewgenics: 1920x1080 at ROTATE_270 shown rotated+stretched).
            if (caps.supportedTransforms & VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR) ci.preTransform = VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR;
            else if (!(caps.supportedTransforms & ci.preTransform)) ci.preTransform = caps.currentTransform;
            if (!(caps.supportedCompositeAlpha & ci.compositeAlpha))
                ci.compositeAlpha = caps.supportedCompositeAlpha & VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR ? VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR : VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR;
            if (!(caps.supportedUsageFlags & VK_IMAGE_USAGE_TRANSFER_DST_BIT)) VRED("guest swapchain: the Android surface lists no transfer destination use (0x%x)", caps.supportedUsageFlags);
            static int told; if (told++ < 4) VLOG("guest surface caps: current %ux%u transform 0x%x (supported 0x%x), alpha 0x%x, images %u..%u", caps.currentExtent.width, caps.currentExtent.height,
                 caps.currentTransform, caps.supportedTransforms, caps.supportedCompositeAlpha, caps.minImageCount, caps.maxImageCount);
        }
    }
    floor = (have_caps && caps.minImageCount) ? caps.minImageCount : 1;
    if (floor > GMAX) floor = GMAX;
    uint32_t target = s->asked > floor ? s->asked : floor;
    ci.minImageCount = s->want_min < floor ? floor : s->want_min;
    uint32_t n = 0;
    VkResult r = swap_real_create(s, &ci, floor, &n);
    if (r == VK_SUCCESS && n > target && ci.presentMode == VK_PRESENT_MODE_MAILBOX_KHR) {
        // MAILBOX comes with a spare image the count retry cannot lower away (Mewgenics on Turnip: 5 real images at minImageCount 1..3
        // for the guest's 3; its FIFO probe swapchain reached exactly 3). Downgrade only the real swapchain -- the guest keeps asking
        // for MAILBOX and never sees the difference -- and keep the mode for every recreation (s->mode below). real_of tracking in
        // acquire/present keeps any remaining count mismatch harmless if a driver adds buffers in FIFO too.
        VLOG("guest swapchain: %u Android images for the guest's %u in MAILBOX: the Android swapchain is FIFO", n, s->asked);
        real_vkDestroySwapchainKHR(s->dev, s->real, NULL); s->real = VK_NULL_HANDLE;
        ci.presentMode = VK_PRESENT_MODE_FIFO_KHR;
        ci.minImageCount = s->asked > floor ? s->asked : floor;
        r = swap_real_create(s, &ci, floor, &n);
    }
    if (r == VK_SUCCESS && (!n || n > GMAX)) { real_vkDestroySwapchainKHR(s->dev, s->real, NULL); r = VK_ERROR_INITIALIZATION_FAILED; }
    if (r == VK_SUCCESS) { s->nreal = n; real_vkGetSwapchainImagesKHR(s->dev, s->real, &s->nreal, s->img); }
    VkSemaphoreCreateInfo sci = {.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
    for (uint32_t i = 0; r == VK_SUCCESS && i < s->nreal; i++) {
        if (!s->copied[i]) r = px_vkCreateSemaphore(s->dev, &sci, NULL, &s->copied[i]);
        if (r == VK_SUCCESS && !s->acq[i]) r = px_vkCreateSemaphore(s->dev, &sci, NULL, &s->acq[i]);
    }
    VLOG("guest vkCreateSwapchainKHR: %d (%ux%u for guest %ux%u, format %d, %u images, transform 0x%x, present mode %d, window %dx%d fmt %d epoch %llu geom %ux%u@%llu; Android swapchain under the guest's)", r, ci.imageExtent.width, ci.imageExtent.height,
         s->ci.imageExtent.width, s->ci.imageExtent.height, ci.imageFormat, s->nreal, ci.preTransform, ci.presentMode,
         ANativeWindow_getWidth(win), ANativeWindow_getHeight(win), ANativeWindow_getFormat(win), (unsigned long long)e, geom_w, geom_h, (unsigned long long)geom_epoch);
    vka_guest_end_wsi();
    if (r != VK_SUCCESS) { if (s->real) swap_drop_real(s); s->real = VK_NULL_HANDLE; return 0; }
    s->want_min = ci.minImageCount < floor ? floor : ci.minImageCount;
    s->mode = ci.presentMode; s->epoch = e; s->rext = ci.imageExtent;
    if (s->nreal < s->n) VRED("guest swapchain: %u Android images for the guest's %u", s->nreal, s->n);
    else if (s->nreal > s->n) {
        static int told;
        if (told++ == 0) VLOG("guest swapchain: %u Android images for the guest's %u (surface floor %u)", s->nreal, s->n, floor);
    }
    return 1;
}

static void swap_free(GSwap *s) {   // under present_mu
    swap_drop_real(s);
    for (uint32_t i = 0; i < GMAX; i++) {
        if (s->copied[i]) px_vkDestroySemaphore(s->dev, s->copied[i], NULL);
        if (s->acq[i]) px_vkDestroySemaphore(s->dev, s->acq[i], NULL);
    }
    for (uint32_t i = 0; i < s->n; i++) {
        if (s->done[i]) px_vkDestroyFence(s->dev, s->done[i], NULL);
        if (s->proxy[i]) px_vkDestroyImage(s->dev, s->proxy[i], NULL);
        if (s->mem[i]) px_vkFreeMemory(s->dev, s->mem[i], NULL);
    }
    if (s->pool) px_vkDestroyCommandPool(s->dev, s->pool, NULL);
    free(s);
}

static void guest_vkDestroySurfaceKHR(VkInstance i, VkSurfaceKHR h, const VkAllocationCallbacks *a) {
    pthread_mutex_lock(&present_mu);
    for (GSurf **p = &surfaces; *p; p = &(*p)->next) if ((uint64_t)(uintptr_t)*p == (uint64_t)h) {
        GSurf *g = *p; *p = g->next;
        static int n; if (n++ < 8) VLOG("guest vkDestroySurfaceKHR %p", (void *)g);
        if (g->real) real_vkDestroySurfaceKHR(i, g->real, NULL);
        free(g); break;
    }
    pthread_mutex_unlock(&present_mu);
}

static VkResult guest_vkCreateSwapchainKHR(VkDevice d, const VkSwapchainCreateInfoKHR *ci, const VkAllocationCallbacks *a, VkSwapchainKHR *out) {
    { static int told; if (told++ < 4) VLOG("guest vkCreateSwapchainKHR entry: sType %u minImages %u format %u colorspace %u extent %ux%u layers %u usage 0x%x transform 0x%x alpha %u mode %u", ci->sType, ci->minImageCount, ci->imageFormat, ci->imageColorSpace, ci->imageExtent.width, ci->imageExtent.height, ci->imageArrayLayers, ci->imageUsage, ci->preTransform, ci->compositeAlpha, ci->presentMode); }
    pthread_mutex_lock(&present_mu);
    GSurf *g = surf_of(ci->surface);
    GSwap *s = g && ci->minImageCount && ci->minImageCount <= GMAX ? calloc(1, sizeof *s) : NULL;
    if (!s) { pthread_mutex_unlock(&present_mu); VRED("guest vkCreateSwapchainKHR: unknown surface or %u images", ci->minImageCount); return g ? VK_ERROR_OUT_OF_HOST_MEMORY : VK_ERROR_SURFACE_LOST_KHR; }
    s->dev = d; s->surf = g; s->ci = *ci; s->ci.pNext = NULL; s->ci.oldSwapchain = VK_NULL_HANDLE; s->ci.flags = 0;
    s->ci.imageSharingMode = VK_SHARING_MODE_EXCLUSIVE; s->ci.queueFamilyIndexCount = 0; s->ci.pQueueFamilyIndices = NULL;
    s->asked = s->want_min = s->n = ci->minImageCount;
    s->mode = ci->presentMode;
    for (uint32_t k = 0; k < GMAX; k++) s->real_of[k] = UINT32_MAX;
    GSwap *old = swap_of(ci->oldSwapchain);
    if (old) { swap_drop_real(old); s->want_min = old->want_min; s->mode = old->mode; }   // retired: its images stay the guest's until it destroys it
    // The guest's images: plain device-local images of the swapchain's format, size and use, which a copy reads at the present
    VkImageCreateInfo ii = {.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D, .format = ci->imageFormat,
        .extent = {ci->imageExtent.width, ci->imageExtent.height, 1}, .mipLevels = 1, .arrayLayers = ci->imageArrayLayers ? ci->imageArrayLayers : 1,
        .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_OPTIMAL, .usage = ci->imageUsage | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
        .sharingMode = VK_SHARING_MODE_EXCLUSIVE, .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED};
    VkPhysicalDeviceMemoryProperties mp = {0};
    if (last_physical) px_vkGetPhysicalDeviceMemoryProperties(last_physical, &mp);
    VkFenceCreateInfo fci = {.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    VkResult r = VK_SUCCESS;
    for (uint32_t i = 0; r == VK_SUCCESS && i < s->n; i++) {
        r = px_vkCreateImage(d, &ii, NULL, &s->proxy[i]);
        if (r != VK_SUCCESS) break;
        VkMemoryRequirements mr; px_vkGetImageMemoryRequirements(d, s->proxy[i], &mr);
        uint32_t type = UINT32_MAX;
        for (uint32_t t = 0; t < mp.memoryTypeCount && type == UINT32_MAX; t++)
            if ((mr.memoryTypeBits >> t & 1) && (mp.memoryTypes[t].propertyFlags & VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)) type = t;
        for (uint32_t t = 0; t < 32 && type == UINT32_MAX; t++) if (mr.memoryTypeBits >> t & 1) type = t;
        VkMemoryAllocateInfo ai = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = type};
        r = px_vkAllocateMemory(d, &ai, NULL, &s->mem[i]);
        if (r == VK_SUCCESS) r = px_vkBindImageMemory(d, s->proxy[i], s->mem[i], 0);
        if (r == VK_SUCCESS) r = px_vkCreateFence(d, &fci, NULL, &s->done[i]);
    }
    if (r != VK_SUCCESS) { VRED("guest swapchain: its images: %d", r); swap_free(s); pthread_mutex_unlock(&present_mu); return r; }
    s->next = swaps; swaps = s;
    if (!swap_window(s)) VLOG("guest vkCreateSwapchainKHR: no window now; the Android swapchain is made when one comes");
    pthread_mutex_unlock(&present_mu);
    *out = (VkSwapchainKHR)(uintptr_t)s;
    return VK_SUCCESS;
}

static void guest_vkDestroySwapchainKHR(VkDevice d, VkSwapchainKHR h, const VkAllocationCallbacks *a) {
    pthread_mutex_lock(&present_mu);
    for (GSwap **p = &swaps; *p; p = &(*p)->next) if ((uint64_t)(uintptr_t)*p == (uint64_t)h) { GSwap *s = *p; *p = s->next; swap_free(s); break; }
    static int n; if (n++ < 8) VLOG("guest vkDestroySwapchainKHR %p", (void *)(uintptr_t)h);
    pthread_mutex_unlock(&present_mu);
}

static VkResult guest_vkGetSwapchainImagesKHR(VkDevice d, VkSwapchainKHR h, uint32_t *n, VkImage *out) {
    pthread_mutex_lock(&present_mu);
    GSwap *s = swap_of(h);
    VkResult r = VK_ERROR_SURFACE_LOST_KHR;
    if (s) {
        if (!out) { *n = s->n; r = VK_SUCCESS; }
        else { uint32_t k = *n < s->n ? *n : s->n; memcpy(out, s->proxy, k * sizeof *out); *n = k; r = k < s->n ? VK_INCOMPLETE : VK_SUCCESS; }
    }
    pthread_mutex_unlock(&present_mu);
    static int told; if (told++ < 6) VLOG("guest vkGetSwapchainImagesKHR %p: %d (%u)", (void *)(uintptr_t)h, r, *n);
    return r;
}

static void guest_vkGetDeviceQueue(VkDevice d, uint32_t family, uint32_t index, VkQueue *q) {
    real_vkGetDeviceQueue(d, family, index, q);
    pthread_mutex_lock(&present_mu);
    unsigned n = atomic_load(&nqueues), i = 0;
    while (i < n && queues[i].q != *q) i++;
    if (i == n && n < sizeof queues / sizeof *queues) { queues[i].q = *q; queues[i].family = family; atomic_store(&nqueues, n + 1); VLOG("guest vkGetDeviceQueue: family %u queue %u", family, index); }
    pthread_mutex_unlock(&present_mu);
}

#define SURFACE_QUERY(name, params, args) static VkResult guest_##name params {                         \
    pthread_mutex_lock(&present_mu);                                                                       \
    GSurf *g = surf_of(s); VkResult r = VK_ERROR_SURFACE_LOST_KHR;                                         \
    if (g && surf_window(g) && vka_guest_begin_wsi(g->epoch)) { VkSurfaceKHR rs = g->real; r = real_##name args; vka_guest_end_wsi(); } \
    pthread_mutex_unlock(&present_mu); return r; }
SURFACE_QUERY(vkGetPhysicalDeviceSurfaceSupportKHR, (VkPhysicalDevice d, uint32_t queue, VkSurfaceKHR s, VkBool32 *out), (d, queue, rs, out))
void dm_vi_layer_size(int *w, int *h);   // hle_vi.c: the VI layer's size (what a Switch guest sizes its swapchain from)
// The Switch's VI surface is upright landscape: report IDENTITY and the VI layer's extent, not Android's panel caps
// (1080x1920 ROTATE_270 here). Forwarding the panel transform made SDL_GPU create a landscape swapchain with a
// quarter-turn preTransform -- an already-upright frame the compositor then rotated and stretched (Mewgenics).
// Only when the driver supports IDENTITY at all; the extent falls back to the window size, then to the real caps.
static VkResult guest_vkGetPhysicalDeviceSurfaceCapabilitiesKHR(VkPhysicalDevice d, VkSurfaceKHR s, VkSurfaceCapabilitiesKHR *out) {
    pthread_mutex_lock(&present_mu);
    GSurf *g = surf_of(s); VkResult r = VK_ERROR_SURFACE_LOST_KHR;
    if (g && surf_window(g)) {
        ANativeWindow *win = vka_guest_begin_wsi(g->epoch);
        if (win) {
            r = real_vkGetPhysicalDeviceSurfaceCapabilitiesKHR(d, g->real, out);
            uint32_t real_min_images = r == VK_SUCCESS && out ? out->minImageCount : 0, real_max_images = r == VK_SUCCESS && out ? out->maxImageCount : 0;
            uint32_t real_alpha = r == VK_SUCCESS && out ? out->supportedCompositeAlpha : 0;
            // Super Mario Galaxy and Galaxy 2 (Hagi) assert INHERIT is listed before creating their swapchain; the real swapchain stays IDENTITY (swap_window).
            int galaxy = r == VK_SUCCESS && out && (DM_GAME_PROGRAM_ID == 0x010099C022B96000ull || DM_GAME_PROGRAM_ID == 0x0100FD8022DAA000ull);
            if (r == VK_SUCCESS && out && ((out->supportedTransforms & VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR) || galaxy)) {
                int lw = 0, lh = 0; dm_vi_layer_size(&lw, &lh);
                if (lw > 0 && lh > 0) out->currentExtent = (VkExtent2D){(uint32_t)lw, (uint32_t)lh};
                else { int32_t ww = ANativeWindow_getWidth(win), wh = ANativeWindow_getHeight(win); if (ww > 0 && wh > 0) out->currentExtent = (VkExtent2D){(uint32_t)ww, (uint32_t)wh}; }
                out->supportedTransforms = VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR;
                out->currentTransform = VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR;
                if (galaxy) {
                    out->supportedTransforms |= VK_SURFACE_TRANSFORM_INHERIT_BIT_KHR;
                    // Hagi's swapchain chooser requires its wanted image count (2) and extent (1920x1080) inside the reported ranges, with no fallback for the count: Android surfaces commonly report a higher minImageCount and min=max=window extent (2400x1080 here), where the Mac caps report 2..4 and 1x1..1920x1080.
                    out->minImageCount = 2; out->maxImageCount = 4;
                    out->minImageExtent = (VkExtent2D){1, 1}; out->maxImageExtent = (VkExtent2D){1920, 1080};
                    // The chooser also bit-tests the wanted composite alpha (OPAQUE) against the reported set; the real swapchain creation below already coerces to a supported alpha.
                    out->supportedCompositeAlpha |= VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR | VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR;
                }
            }
            if (r == VK_SUCCESS && out) { static int told; if (told++ < 8) VLOG("guest surface caps: game %s supportedTransforms 0x%x currentTransform 0x%x extent %ux%u images %u..%u (real %u..%u) imageExtent %ux%u..%ux%u alpha 0x%x (real 0x%x) usage 0x%x", DM_GAME_ID, out->supportedTransforms, out->currentTransform, out->currentExtent.width, out->currentExtent.height, out->minImageCount, out->maxImageCount, real_min_images, real_max_images, out->minImageExtent.width, out->minImageExtent.height, out->maxImageExtent.width, out->maxImageExtent.height, out->supportedCompositeAlpha, real_alpha, out->supportedUsageFlags); }
            vka_guest_end_wsi();
        }
    }
    pthread_mutex_unlock(&present_mu); return r;
}
static VkResult guest_vkGetPhysicalDeviceSurfaceFormatsKHR(VkPhysicalDevice d, VkSurfaceKHR s, uint32_t *n, VkSurfaceFormatKHR *out) {
    pthread_mutex_lock(&present_mu);
    GSurf *g = surf_of(s); VkResult r = VK_ERROR_SURFACE_LOST_KHR;
    if (g && surf_window(g) && vka_guest_begin_wsi(g->epoch)) { VkSurfaceKHR rs = g->real; r = real_vkGetPhysicalDeviceSurfaceFormatsKHR(d, rs, n, out); vka_guest_end_wsi(); }
    pthread_mutex_unlock(&present_mu);
    if (n && *n) { static int told; if (told++ < 4) { VLOG("guest surface formats: %d (%u)", r, *n); if (out) for (uint32_t i = 0; i < *n && i < 8; i++) VLOG("  format %u colorspace %u", out[i].format, out[i].colorSpace); } }
    return r;
}
static VkResult guest_vkGetPhysicalDeviceSurfacePresentModesKHR(VkPhysicalDevice d, VkSurfaceKHR s, uint32_t *n, VkPresentModeKHR *out) {
    pthread_mutex_lock(&present_mu);
    GSurf *g = surf_of(s); VkResult r = VK_ERROR_SURFACE_LOST_KHR;
    if (g && surf_window(g) && vka_guest_begin_wsi(g->epoch)) { VkSurfaceKHR rs = g->real; r = real_vkGetPhysicalDeviceSurfacePresentModesKHR(d, rs, n, out); vka_guest_end_wsi(); }
    pthread_mutex_unlock(&present_mu);
    if (n && *n) { static int told; if (told++ < 4) { VLOG("guest surface present modes: %d (%u)", r, *n); if (out) for (uint32_t i = 0; i < *n && i < 8; i++) VLOG("  mode %u", out[i]); } }
    return r;
}
#undef SURFACE_QUERY

// A real image for s on the current window, made again if the window changed. idx: the real index. sem / fence: what the acquire signals.
// VK_NOT_READY: no window now (the caller waits). Called without present_mu, takes it to (re)make the swapchain
static VkResult real_acquire(GSwap *s, uint64_t timeout, VkSemaphore sem, VkFence f, uint32_t *idx) {
    pthread_mutex_lock(&present_mu);
    int ok = swap_window(s);
    VkSwapchainKHR real = s->real; uint64_t e = s->epoch;
    pthread_mutex_unlock(&present_mu);
    if (!ok) return VK_NOT_READY;
    if (!vka_guest_begin_wsi(e)) return VK_NOT_READY;
    FP_IN; VkResult r = real_vkAcquireNextImageKHR(s->dev, real, timeout, sem, f, idx); FP_OUT;
    vka_guest_end_wsi();
    if (r == VK_SUBOPTIMAL_KHR) r = VK_SUCCESS;   // as at present, the image is usable
    if (r == VK_ERROR_OUT_OF_DATE_KHR || r == VK_ERROR_SURFACE_LOST_KHR) {
        static int n; if (n++ < 8) VLOG("guest swapchain: the Android acquire gave %d: made again on the next window", r);
        pthread_mutex_lock(&present_mu); if (s->real == real) swap_drop_real(s); pthread_mutex_unlock(&present_mu);
        return VK_NOT_READY;
    }
    return r;
}
static void wait_window(void) { struct timespec t = {0, 16000000}; nanosleep(&t, NULL); }

static VkResult guest_vkAcquireNextImageKHR(VkDevice d, VkSwapchainKHR h, uint64_t timeout, VkSemaphore sem, VkFence f, uint32_t *image) {
    pthread_mutex_lock(&present_mu); GSwap *s = swap_of(h); pthread_mutex_unlock(&present_mu);
    if (!s) return VK_ERROR_SURFACE_LOST_KHR;
    const uint64_t slice = 16000000, start = now_ns();
    static int waiting;
    for (;;) {
        uint64_t spent = now_ns() - start, left = timeout == UINT64_MAX ? UINT64_MAX : timeout > spent ? timeout - spent : 0;
        uint32_t j = 0;
        // An infinite acquire on a disappearing window must not deadlock surfaceDestroyed: the driver is asked in slices
        VkResult r = real_acquire(s, left < slice ? left : slice, sem, f, &j);
        if (r == VK_SUCCESS) {
            // The guest gets a proxy slot for this real image. Prefer j % n; when the driver returned more real images than the guest
            // has slots (MAILBOX's spare: real 3 lands on guest 0), that slot may still hold its previous frame awaiting present --
            // hand out a free slot instead and remember the pairing in real_of, so present copies into the image just acquired.
            // Only when every slot is awaiting present does the pairing collide (the guest acquired past its own frames in flight);
            // then the newest pairing wins, as the old j % n mapping did.
            uint32_t i = j % s->n;
            pthread_mutex_lock(&present_mu);
            if (s->real_of[i] != UINT32_MAX) {
                for (uint32_t k = 0; k < s->n; k++) if (s->real_of[k] == UINT32_MAX) { i = k; break; }
            }
            if (s->busy[i]) { FP_IN; fpreal_vkWaitForFences(s->dev, 1, &s->done[i], VK_TRUE, UINT64_MAX); FP_OUT; }   // the last copy out of this image (a present after a window change)
            s->real_of[i] = j;
            pthread_mutex_unlock(&present_mu);
            if (waiting) { VLOG("guest vkAcquireNextImageKHR: a window again after %d waits", waiting); waiting = 0; }
            *image = i;
            return VK_SUCCESS;
        }
        if (r != VK_TIMEOUT && r != VK_NOT_READY) return r;
        if (timeout != UINT64_MAX && now_ns() - start >= timeout) return VK_TIMEOUT;
        if (r == VK_NOT_READY) { if (!waiting++) VLOG("guest vkAcquireNextImageKHR: no window: waiting for one"); wait_window(); }
    }
}

void dm_guest_frame_tick(void);
void dm_vi_layer_crop(int c[4]);
__attribute__((weak)) void peanuts_tick(void);
void dm_fps_lock_tick(void);
// frame times between the guest's presents, as the NVN path's summary: every 30 s one line with the window's p50 / p95 / max and the same
// over the whole run (0.25 ms bins up to 250 ms, longer frames in the last bin and in the max). Called under the present statistics lock
static int float_order(const void *a, const void *b) { float x = *(const float *)a, y = *(const float *)b; return (x > y) - (x < y); }
static void guest_frame_times(uint64_t t) {
    enum { WIN = 4096, BINS = 1000 };
    static uint64_t last, win_t0; static float win[WIN]; static unsigned nwin; static uint32_t hist[BINS + 1]; static uint64_t total; static float run_max;
    if (last && t > last) {
        float ms = (float)((t - last) / 1e6);
        if (nwin < WIN) win[nwin++] = ms;
        unsigned b = (unsigned)(ms * 4); hist[b < BINS ? b : BINS]++; total++; if (ms > run_max) run_max = ms;
    }
    last = t;
    if (!win_t0) win_t0 = t;
    if (t - win_t0 < 30000000000ull || !nwin) return;
    qsort(win, nwin, sizeof *win, float_order);
    uint64_t at50 = total / 2, at95 = total * 95 / 100, c = 0; float r50 = 0, r95 = 0; int got50 = 0;
    for (unsigned b = 0; b <= BINS; b++) { c += hist[b]; if (!got50 && c > at50) { r50 = (b + 0.5f) / 4; got50 = 1; } if (c > at95) { r95 = (b + 0.5f) / 4; break; } }
    VLOG("guest frame times: last %.0f s p50 %.2f / p95 %.2f / max %.2f ms (%u frames); run p50 %.2f / p95 %.2f / max %.2f ms (%llu frames)", (t - win_t0) / 1e9,
         win[nwin / 2], win[nwin * 95 / 100], win[nwin - 1], nwin, r50, r95, run_max, (unsigned long long)total);
    win_t0 = t; nwin = 0;
}

static void barrier(VkCommandBuffer cb, VkImage img, VkImageLayout from, VkImageLayout to, VkAccessFlags src, VkAccessFlags dst, VkPipelineStageFlags ss, VkPipelineStageFlags ds) {
    VkImageMemoryBarrier b = {.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .srcAccessMask = src, .dstAccessMask = dst, .oldLayout = from, .newLayout = to,
        .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .image = img,
        .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, VK_REMAINING_ARRAY_LAYERS}};
    px_vkCmdPipelineBarrier(cb, ss, ds, 0, 0, NULL, 0, NULL, 1, &b);
}
// Copy the guest's image i into real image j and submit it on q after the guest's waits (and the host's own acquire, own_acq); under present_mu.
// src_rect is the VI crop in guest pixels (empty = the whole guest image). The real image is window-sized IDENTITY, the proxy upright:
// the source rect is scaled to the guest swapchain's display aspect ratio and aspect-fit centred in it (black bars), instead of the
// compositor stretching a guest-sized buffer or fitting the cropped pixel ratio under anamorphic DRS.
static VkResult copy_submit(GSwap *s, VkQueue q, uint32_t i, uint32_t j, const VkPresentInfoKHR *info, VkSemaphore own_acq, const guest_crop_rect *src_rect) {
    if (!s->pool) {
        // The copy goes on a queue whose family runs transfer commands: the present's if it does, else one the game took of a graphics family
        VkQueueFamilyProperties fp[16]; uint32_t nf = 16;
        px_vkGetPhysicalDeviceQueueFamilyProperties(last_physical, &nf, fp);
        uint32_t fam = UINT32_MAX; VkQueue cq = VK_NULL_HANDLE; unsigned nq = atomic_load(&nqueues);
        const VkQueueFlags runs = VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT | VK_QUEUE_TRANSFER_BIT;
        for (unsigned k = 0; k < nq; k++) if (queues[k].q == q && queues[k].family < nf && (fp[queues[k].family].queueFlags & runs)) { cq = q; fam = queues[k].family; }
        for (unsigned k = 0; k < nq && !cq; k++) if (queues[k].family < nf && (fp[queues[k].family].queueFlags & VK_QUEUE_GRAPHICS_BIT)) { cq = queues[k].q; fam = queues[k].family; }
        if (!cq) { VRED("guest present: no queue of the game's runs transfer commands (present queue %p)", (void *)q); return VK_ERROR_INITIALIZATION_FAILED; }
        for (unsigned k = 0; k < nq; k++) if (queues[k].q == q) VLOG("guest present: on family %u (flags 0x%x); the copy on family %u (flags 0x%x)%s", queues[k].family,
            queues[k].family < nf ? fp[queues[k].family].queueFlags : 0, fam, fp[fam].queueFlags, cq == q ? "" : ", another queue");
        s->cq = cq;
        VkCommandPoolCreateInfo pci = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = fam};
        VkResult r = px_vkCreateCommandPool(s->dev, &pci, NULL, &s->pool);
        VkCommandBufferAllocateInfo ai = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = s->pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = s->n};
        if (r == VK_SUCCESS) r = px_vkAllocateCommandBuffers(s->dev, &ai, s->cb);
        if (r != VK_SUCCESS) { VRED("guest present: the copy's command buffers: %d", r); if (s->pool) px_vkDestroyCommandPool(s->dev, s->pool, NULL); s->pool = VK_NULL_HANDLE; return r; }
        s->family = fam;
        VkFormatProperties fmtp; px_vkGetPhysicalDeviceFormatProperties(last_physical, s->ci.imageFormat, &fmtp);
        s->blit = (fmtp.optimalTilingFeatures & (VK_FORMAT_FEATURE_BLIT_SRC_BIT | VK_FORMAT_FEATURE_BLIT_DST_BIT | VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT)) ==
                  (VK_FORMAT_FEATURE_BLIT_SRC_BIT | VK_FORMAT_FEATURE_BLIT_DST_BIT | VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT) ? 1 : -1;
    }
    if (s->busy[i]) { FP_IN; fpreal_vkWaitForFences(s->dev, 1, &s->done[i], VK_TRUE, UINT64_MAX); FP_OUT; s->busy[i] = 0; }
    px_vkResetFences(s->dev, 1, &s->done[i]);
    // CommandBuffers are dispatchable: the loader's trampolines need the device's dispatch in them (vkAllocateCommandBuffers did it)
    VkCommandBuffer cb = s->cb[i];
    px_vkResetCommandBuffer(cb, 0);
    VkCommandBufferBeginInfo bi = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    px_vkBeginCommandBuffer(cb, &bi);
    barrier(cb, s->proxy[i], VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, 0, VK_ACCESS_TRANSFER_READ_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT);
    {   // Fit the guest swapchain's display shape into the window-sized real image, centred; black outside it.
        // src_rect (VI SetLayerCrop) only selects the source sub-rectangle; on Horizon VI it is scaled to the layer's display aspect.
        uint32_t gw = s->ci.imageExtent.width, gh = s->ci.imageExtent.height;
        uint32_t sw = gw, sh = gh;
        int32_t sx = 0, sy = 0;
        if (src_rect && src_rect->right > src_rect->left && src_rect->bottom > src_rect->top) { sx = src_rect->left; sy = src_rect->top; sw = (uint32_t)(src_rect->right - sx); sh = (uint32_t)(src_rect->bottom - sy); }
        uint32_t aw = gw ? gw : sw, ah = gh ? gh : sh;
        uint32_t rw = s->rext.width ? s->rext.width : aw, rh = s->rext.height ? s->rext.height : ah;
        guest_fit_rect dst = guest_present_fit(aw, ah, rw, rh);
        uint32_t dx = dst.x, dy = dst.y, dw = dst.w, dh = dst.h;
        if (dx != s->last_dx || dy != s->last_dy || dw != s->last_dw || dh != s->last_dh) {
            memset(s->cleared, 0, sizeof s->cleared); s->last_dx = dx; s->last_dy = dy; s->last_dw = dw; s->last_dh = dh;
        }
        int has_bars = dx > 0 || dy > 0 || dw < rw || dh < rh;
        int need_clear = has_bars && !s->cleared[j];
        // Clear black bars once per swapchain image instead of rewriting the full 2400x1080 image every frame (~600 MB/s saved).
        // When keeping previous bars, transition from PRESENT_SRC_KHR so TBDR drivers preserve the bar pixels.
        barrier(cb, s->img[j], (has_bars && s->cleared[j]) ? VK_IMAGE_LAYOUT_PRESENT_SRC_KHR : VK_IMAGE_LAYOUT_UNDEFINED,
                VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 0, VK_ACCESS_TRANSFER_WRITE_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT);
        if (need_clear) {
            VkClearColorValue black = {0};
            VkImageSubresourceRange full = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
            px_vkCmdClearColorImage(cb, s->img[j], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, &black, 1, &full);
            s->cleared[j] = 1;
        }
        if (dw == sw && dh == sh) {
            VkImageCopy rg = {.srcSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, .srcOffset = {sx, sy, 0},
                              .dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, .dstOffset = {(int32_t)dx, (int32_t)dy, 0}, .extent = {sw, sh, 1}};
            px_vkCmdCopyImage(cb, s->proxy[i], VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, s->img[j], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &rg);
        } else if (s->blit > 0) {
            VkImageBlit bl = {.srcSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, .srcOffsets = {{sx, sy, 0}, {sx + (int32_t)sw, sy + (int32_t)sh, 1}},
                              .dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, .dstOffsets = {{(int32_t)dx, (int32_t)dy, 0}, {(int32_t)(dx + dw), (int32_t)(dy + dh), 1}}};
            px_vkCmdBlitImage(cb, s->proxy[i], VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, s->img[j], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &bl, VK_FILTER_LINEAR);
        } else {   // no linear blit for this format: centre-crop at 1:1 (aspect kept, edges cropped) instead of scaling wrong
            uint32_t cw = dw < sw ? dw : sw, ch = dh < sh ? dh : sh;
            VkImageCopy rg = {.srcSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, .srcOffset = {sx + (int32_t)(sw - cw) / 2, sy + (int32_t)(sh - ch) / 2, 0},
                              .dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, .dstOffset = {(int32_t)(dx + (dw - cw) / 2), (int32_t)(dy + (dh - ch) / 2), 0}, .extent = {cw, ch, 1}};
            px_vkCmdCopyImage(cb, s->proxy[i], VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, s->img[j], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &rg);
            static int told; if (!told++) VLOG("guest present: format %d has no linear blit: centre-crop copy instead of scaling", s->ci.imageFormat);
        }
    }
    barrier(cb, s->img[j], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_ACCESS_TRANSFER_WRITE_BIT, 0, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT);
    barrier(cb, s->proxy[i], VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, 0, 0, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT);
    px_vkEndCommandBuffer(cb);
    VkSemaphore waits[17]; VkPipelineStageFlags stages[17]; uint32_t nw = 0;
    for (uint32_t k = 0; k < info->waitSemaphoreCount && nw < 16; k++) { waits[nw] = info->pWaitSemaphores[k]; stages[nw++] = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT; }
    if (own_acq) { waits[nw] = own_acq; stages[nw++] = VK_PIPELINE_STAGE_TRANSFER_BIT; }
    VkSubmitInfo si = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .waitSemaphoreCount = nw, .pWaitSemaphores = waits, .pWaitDstStageMask = stages,
        .commandBufferCount = 1, .pCommandBuffers = &cb, .signalSemaphoreCount = 1, .pSignalSemaphores = &s->copied[j]};
    pthread_mutex_t *m = queue_lock(s->cq); pthread_mutex_lock(m);
    FP_IN; VkResult r = fpreal_vkQueueSubmit(s->cq, 1, &si, s->done[i]); FP_OUT;
    pthread_mutex_unlock(m);
    if (r == VK_SUCCESS) s->busy[i] = 1;
    return r;
}

static VkResult guest_vkQueuePresentKHR(VkQueue q, const VkPresentInfoKHR *info) {
    // the host's frame limit (game.tsv fps_limit, DM_FPS_LIMIT, the in-game panel; hle_fpslock.c fps_limit_wait) waits here on the game's
    // thread before the present, as nvnQueuePresentTexture does, and before the window is held (a wait must not hold off surfaceDestroyed)
    dm_fps_lock_tick();
    pthread_mutex_lock(&present_mu);
    GSwap *s = info->swapchainCount == 1 ? swap_of(info->pSwapchains[0]) : NULL;
    if (!s || info->pImageIndices[0] >= s->n) {
        pthread_mutex_unlock(&present_mu);
        VRED("guest vkQueuePresentKHR: %u swapchains (one known one is supported)", info->swapchainCount);
        if (info->pResults) for (uint32_t i = 0; i < info->swapchainCount; ++i) info->pResults[i] = VK_ERROR_SURFACE_LOST_KHR;
        return VK_ERROR_SURFACE_LOST_KHR;
    }
    uint32_t i = info->pImageIndices[0], j = i;
    VkSemaphore own = VK_NULL_HANDLE;
    VkResult r = VK_SUCCESS;
    // The guest's image i goes to the real image its acquire took (real_of[i]; the counts need not match, so i itself is not that index).
    // With no such pairing -- after a window change the real swapchain was remade and the pairing dropped, or the guest presents an image
    // it did not acquire through us -- the host takes a real image itself (its own semaphore), waiting for a window as the acquire does
    int same = s->real && s->epoch == s->surf->epoch && s->epoch == now_epoch();
    if (same && s->real_of[i] != UINT32_MAX && s->real_of[i] < s->nreal) { j = s->real_of[i]; s->real_of[i] = UINT32_MAX; }
    else {
        s->real_of[i] = UINT32_MAX;
        static int waits;
        for (;;) {
            VkSemaphore sem = VK_NULL_HANDLE;
            if (swap_window(s)) { sem = s->acq[s->acq_at++ % s->nreal]; }
            pthread_mutex_unlock(&present_mu);
            r = sem ? real_acquire(s, 16000000, sem, VK_NULL_HANDLE, &j) : VK_NOT_READY;
            pthread_mutex_lock(&present_mu);
            if (r == VK_SUCCESS) { own = sem; break; }
            if (r != VK_TIMEOUT && r != VK_NOT_READY) break;
            if (s != swap_of(info->pSwapchains[0])) { r = VK_ERROR_SURFACE_LOST_KHR; s = NULL; break; }   // destroyed meanwhile
            if (!waits++) VLOG("guest vkQueuePresentKHR: no window: waiting for one");
            pthread_mutex_unlock(&present_mu); wait_window(); pthread_mutex_lock(&present_mu);
        }
        if (r == VK_SUCCESS && waits) { VLOG("guest vkQueuePresentKHR: a window again after %d waits (guest image %u into Android image %u)", waits, i, j); waits = 0; }
    }
    ANativeWindow *win = r == VK_SUCCESS ? vka_guest_begin_wsi(s->epoch) : NULL;
    if (r == VK_SUCCESS && !win) {   // the window went since: the host's own acquire semaphore stays signalled, so its slot gets a new one
        r = VK_ERROR_OUT_OF_DATE_KHR;
        if (own) for (uint32_t k = 0; k < GMAX; k++) if (s->acq[k] == own) {
            VkSemaphoreCreateInfo sci = {.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
            if (px_vkCreateSemaphore(s->dev, &sci, NULL, &s->acq[k]) != VK_SUCCESS) s->acq[k] = VK_NULL_HANDLE;
        }
        swap_drop_real(s); r = VK_SUCCESS; win = NULL;   // dropped frame; the next acquire waits for the window
        goto done;
    }
    if (r == VK_SUCCESS) {
        // The VI crop is the copy's source rectangle in guest pixels (empty = the whole guest image); copy_submit aspect-fits it
        // in the window. No ANativeWindow crop any more: SurfaceFlinger scaling the crop rectangle to the frame is what stretched
        // the aspect (and re-setting it re-triggered the resize behind the OUT_OF_DATE loop).
        int xywh[4]; dm_vi_layer_crop(xywh);
        guest_crop_rect rect = guest_buffer_crop(xywh, s->ci.imageExtent.width, s->ci.imageExtent.height);
        r = copy_submit(s, q, i, j, info, own, &rect);
        if (r == VK_SUCCESS) {
            VkPresentInfoKHR pi = {.sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR, .waitSemaphoreCount = 1, .pWaitSemaphores = &s->copied[j],
                                   .swapchainCount = 1, .pSwapchains = &s->real, .pImageIndices = &j};
            FP_IN; r = real_vkQueuePresentKHR(q, &pi); FP_OUT;
        }
        vka_guest_end_wsi();
        static int presents; if (presents < 3 || (r != VK_SUCCESS && r != VK_SUBOPTIMAL_KHR)) { if (presents < 50) VLOG("guest vkQueuePresentKHR #%d: %d (guest image %u, Android image %u, %u waits, swapchain %p)", presents, r, i, j, info->waitSemaphoreCount, (void *)s); } presents++;
        if (r == VK_ERROR_OUT_OF_DATE_KHR || r == VK_ERROR_SURFACE_LOST_KHR) {   // the window went: the next acquire waits for a new one
            static int n; if (n++ < 8) VLOG("guest swapchain: the Android present gave %d: made again on the next window", r);
            swap_drop_real(s);
        }
        // Android reports SUBOPTIMAL when the swapchain's transform or size differs from the window's; the VI layer has no such result and
        // Hades' renderer then tore its frame objects down (a dead command pool reset, SIGSEGV in Turnip). The image was presented
        if (r == VK_SUBOPTIMAL_KHR) { static int told; if (!told++) VLOG("guest vkQueuePresentKHR: SUBOPTIMAL reported to the game as SUCCESS (Android window transform/size differ)"); }
        if (r == VK_SUBOPTIMAL_KHR || r == VK_ERROR_OUT_OF_DATE_KHR || r == VK_ERROR_SURFACE_LOST_KHR) r = VK_SUCCESS;
    }
done:
    pthread_mutex_unlock(&present_mu);
    if (info->pResults) info->pResults[0] = r;
    if (r == VK_SUCCESS) {
        static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
        pthread_mutex_lock(&mu);  // vka_fps_note normally has one present thread; Vulkan permits several queues.
        vka_fps_note(1, 0);
        guest_frame_times(now_ns());
        pthread_mutex_unlock(&mu);
        dm_guest_frame_tick();
        if (peanuts_tick) peanuts_tick();
    }
    return r;
}

// the guest's VkAllocationCallbacks never reach the driver. Hades passes its own allocator; Turnip then placed a command
// buffer over a live command pool's memory (vkResetCommandPool read a COMMAND_BUFFER object, SIGSEGV in libvulkan_freedreno.so, 2026-11-30).
// Every driver object is allocated by the driver itself. Create-shaped: (dispatchable, info, allocator, out); destroy-shaped: (dispatchable, handle, allocator).
#define NA_CREATE(X) X(vkAllocateMemory) X(vkCreateBuffer) X(vkCreateBufferView) \
    X(vkCreateFence) X(vkCreateSemaphore) X(vkCreateEvent) X(vkCreateQueryPool) X(vkCreateRenderPass) X(vkCreateFramebuffer) \
    X(vkCreatePipelineLayout) X(vkCreateDescriptorSetLayout) X(vkCreateDescriptorPool) \
    X(vkCreateDescriptorUpdateTemplate) X(vkCreateSamplerYcbcrConversion) X(vkCreateRenderPass2)
#define NA_DESTROY(X) X(vkDestroyBufferView) X(vkDestroyImageView) X(vkDestroySampler) \
    X(vkDestroyFence) X(vkDestroySemaphore) X(vkDestroyEvent) X(vkDestroyQueryPool) X(vkDestroyRenderPass) X(vkDestroyFramebuffer) \
    X(vkDestroyPipelineLayout) X(vkDestroyDescriptorSetLayout) X(vkDestroyDescriptorPool) \
    X(vkDestroyDescriptorUpdateTemplate) X(vkDestroySamplerYcbcrConversion) X(vkDestroyPipeline) X(vkDestroyShaderModule) X(vkDestroyPipelineCache)
#define NA_DESTROY_SELF(X) X(vkDestroyDevice) X(vkDestroyInstance)
typedef VkResult (*na_create_fn)(void *, const void *, const void *, void *);
typedef void (*na_destroy_fn)(void *, uint64_t, const void *);
typedef void (*na_self_fn)(void *, const void *);
// DM_GUEST_VK_DUMP_IMAGES=1 logs the guest's image creations (and blits) -- the diagnostic for a guest-Vulkan picture that renders
// corrupted in its bitmap/postprocess layers while solid-colour draws are clean (Mewgenics' background): format, size, mips and
// layers of the atlas/framebuffer images say whether the corruption is in the driver's mip generation or sampling, not the data.
static int guest_dump_images(void) { static int v = -1; if (v < 0) { const char *e = getenv("DM_GUEST_VK_DUMP_IMAGES"); v = e && atoi(e) > 0; } return v; }
static na_create_fn na_real_vkCreateImage;
// BC1/2/3 images are made as UNORM replacements and decompressed at upload (below): on Turnip/Adreno 650 their BC3 atlas sampled
// as noise at every LOD (260 uploaded regions verified sane in staging: alpha endpoints 255, structured indices) while UNORM
// textures beside it sampled clean -- the driver's BC decode is the fault, so the guest never samples BC from it. The handle the
// guest receives IS the replacement, so requirements/bind/views/copies all work on it; only view creation (format remap) and
// buffer-to-image uploads (decompress) need interception. BC7 (complex modes) is left to the driver.
static pthread_mutex_t bc_mu = PTHREAD_MUTEX_INITIALIZER;
enum { BC_STATE_LAYERS = 8, BC_STATE_MIPS = 16 };
// state[layer][mip]: 0 = UNDEFINED, 1 = TRANSFER_DST_OPTIMAL (guest-managed for this upload), 2 = SHADER_READ_ONLY_OPTIMAL / other
typedef struct { uint64_t h; int fmt, unorm, mip; uint32_t w, h_px, layers, usage; uint8_t state[BC_STATE_LAYERS][BC_STATE_MIPS]; } bc_img_t;
typedef struct { uint64_t buf, mem, off; void *dev; } bc_buf_t;
typedef struct { uint64_t mem, off, size; void *ptr; } bc_map_t;
static bc_img_t *bc_imgs; static unsigned bc_nimg, bc_capimg; static _Atomic unsigned bc_img_count;
static bc_buf_t *bc_bufs; static unsigned bc_nbuf, bc_capbuf;
static bc_map_t *bc_maps; static unsigned bc_nmap, bc_capmap;   // the guest's own vkMapMemory mappings (read for BC staging; never map/unmap guest memory ourselves -- unmapping it under the guest crashed it at the next staging write)
static int bc_unorm_equiv(int fmt) {
    switch (fmt) {
    case VK_FORMAT_BC1_RGB_UNORM_BLOCK: case VK_FORMAT_BC1_RGBA_UNORM_BLOCK: case VK_FORMAT_BC2_UNORM_BLOCK: case VK_FORMAT_BC3_UNORM_BLOCK: return VK_FORMAT_R8G8B8A8_UNORM;
    case VK_FORMAT_BC1_RGB_SRGB_BLOCK: case VK_FORMAT_BC1_RGBA_SRGB_BLOCK: case VK_FORMAT_BC2_SRGB_BLOCK: case VK_FORMAT_BC3_SRGB_BLOCK: return VK_FORMAT_R8G8B8A8_SRGB;
    default: return 0;
    }
}
static int bc_img_format(VkImage img) { int fmt = 0; pthread_mutex_lock(&bc_mu); for (unsigned i = 0; i < bc_nimg; i++) if (bc_imgs[i].h == (uint64_t)(uintptr_t)img) { fmt = bc_imgs[i].fmt; break; } pthread_mutex_unlock(&bc_mu); return fmt; }
static int bc_img_unorm(VkImage img) { int fmt = 0; pthread_mutex_lock(&bc_mu); for (unsigned i = 0; i < bc_nimg; i++) if (bc_imgs[i].h == (uint64_t)(uintptr_t)img) { fmt = bc_imgs[i].unorm; break; } pthread_mutex_unlock(&bc_mu); return fmt; }
static const uint8_t *bc_guest_ptr(VkBuffer buf, uint64_t rel) {   // the guest-mapped pointer at buffer-relative byte rel, or NULL
    uint64_t mem = 0, boff = 0; unsigned i;
    pthread_mutex_lock(&bc_mu);
    for (i = 0; i < bc_nbuf; i++) if (bc_bufs[i].buf == (uint64_t)(uintptr_t)buf) { mem = bc_bufs[i].mem; boff = bc_bufs[i].off; break; }
    const uint8_t *p = NULL;
    if (mem) for (i = 0; i < bc_nmap; i++) if (bc_maps[i].mem == mem && boff + rel >= bc_maps[i].off && (bc_maps[i].size == UINT64_MAX || boff + rel - bc_maps[i].off < bc_maps[i].size)) { p = (const uint8_t *)bc_maps[i].ptr + (boff + rel - bc_maps[i].off); break; }
    pthread_mutex_unlock(&bc_mu);
    return p;
}
static VkResult na_vkCreateImage(void *d, const void *ci_, const void *a, void *o) {
    (void)a; const VkImageCreateInfo *ci = ci_;
    int unorm = bc_unorm_equiv((int)ci->format);
    if (diag_on > 0) {
        if (unorm) {
            static _Atomic unsigned nbc;
            unsigned k = atomic_fetch_add(&nbc, 1) + 1;
            if (k <= 16) VLOG("guest diag: BC image replaced #%u (fmt %d -> %d tiling %d %ux%u mips %u usage 0x%x)", k, (int)ci->format, unorm,
                              (int)ci->tiling, ci->extent.width, ci->extent.height, ci->mipLevels, ci->usage);
        }
        if (ci->mipLevels > 1 && (ci->usage & VK_IMAGE_USAGE_SAMPLED_BIT)) {
            static _Atomic unsigned nmip;
            unsigned k = atomic_fetch_add(&nmip, 1) + 1;
            if (k <= 16) VLOG("guest diag: tracked mipmapped sampled image #%u (fmt %d tiling %d %ux%u mips %u layers %u usage 0x%x)", k,
                              (int)ci->format, (int)ci->tiling, ci->extent.width, ci->extent.height, ci->mipLevels, ci->arrayLayers, ci->usage);
        }
    }
    VkImageCreateInfo ci2 = *ci; VkResult r;
    if (unorm) {
        ci2.format = (VkFormat)unorm; ci2.usage |= VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
        r = na_real_vkCreateImage(d, &ci2, NULL, o);
        if (r != VK_SUCCESS) r = na_real_vkCreateImage(d, ci, NULL, o), unorm = 0;   // the driver refused the replacement: keep the guest's image
    } else r = na_real_vkCreateImage(d, ci, NULL, o);
    if (r == VK_SUCCESS && (unorm || (ci->mipLevels > 1 && (ci->usage & VK_IMAGE_USAGE_SAMPLED_BIT)))) {
        uint64_t h = (uint64_t)(uintptr_t)*(VkImage *)o;
        pthread_mutex_lock(&bc_mu);
        unsigned i = 0; while (i < bc_nimg && bc_imgs[i].h != h) i++;
        if (i == bc_nimg) {
            if (bc_nimg == bc_capimg) {
                unsigned nc = bc_capimg ? bc_capimg * 2 : 64;
                bc_img_t *nb = realloc(bc_imgs, nc * sizeof *nb);
                if (nb) { bc_imgs = nb; bc_capimg = nc; }
            }
            if (bc_nimg < bc_capimg) { bc_nimg++; atomic_store_explicit(&bc_img_count, bc_nimg, memory_order_release); }
        }
        if (i < bc_capimg) {
            memset(&bc_imgs[i], 0, sizeof bc_imgs[i]);
            bc_imgs[i].h = h; bc_imgs[i].fmt = (int)ci->format; bc_imgs[i].unorm = unorm;
            bc_imgs[i].mip = (int)ci->mipLevels; bc_imgs[i].w = ci->extent.width; bc_imgs[i].h_px = ci->extent.height;
            bc_imgs[i].layers = ci->arrayLayers ? ci->arrayLayers : 1; bc_imgs[i].usage = ci->usage;
        }
        pthread_mutex_unlock(&bc_mu);
        if (unorm && guest_dump_images()) VLOG("guest image %p: BC format%d made as UNORM%d", (void *)(uintptr_t)h, (int)ci->format, unorm);
    }
    if (r == VK_SUCCESS && diag_on > 0 && o) {
        pthread_mutex_lock(&diag_mu);
        diag_img_put_locked(*(VkImage *)o, ci);
        pthread_mutex_unlock(&diag_mu);
    }
    if (guest_dump_images()) { static _Atomic unsigned n; if (atomic_fetch_add(&n, 1) < 160) VLOG("guest image %p: %ux%ux%u mip%u layers%u samples%d format%d tiling%d usage0x%x flags0x%x: %d", r == VK_SUCCESS ? (void *)*(VkImage *)o : NULL, ci->extent.width, ci->extent.height, ci->extent.depth, ci->mipLevels, ci->arrayLayers, (int)ci->samples, (int)ci->format, (int)ci->tiling, ci->usage, ci->flags, r); }
    return r;
}
static na_destroy_fn na_real_vkDestroyImage, na_real_vkDestroyBuffer, na_real_vkFreeMemory;
static void na_vkDestroyImage(void *d, uint64_t h, const void *a) {
    (void)a;
    if (diag_on > 0 && h) {
        pthread_mutex_lock(&diag_mu);
        diag_img_del_locked((VkImage)(uintptr_t)h);
        pthread_mutex_unlock(&diag_mu);
    }
    if (h && atomic_load_explicit(&bc_img_count, memory_order_acquire)) {
        pthread_mutex_lock(&bc_mu);
        for (unsigned i = 0; i < bc_nimg; i++) if (bc_imgs[i].h == h) { bc_imgs[i] = bc_imgs[--bc_nimg]; atomic_store_explicit(&bc_img_count, bc_nimg, memory_order_release); break; }
        pthread_mutex_unlock(&bc_mu);
    }
    na_real_vkDestroyImage(d, h, NULL);
}
static void na_vkDestroyBuffer(void *d, uint64_t h, const void *a) {
    (void)a;
    if (h) {
        pthread_mutex_lock(&bc_mu);
        for (unsigned i = 0; i < bc_nbuf; i++) if (bc_bufs[i].buf == h) { bc_bufs[i] = bc_bufs[--bc_nbuf]; break; }
        pthread_mutex_unlock(&bc_mu);
    }
    na_real_vkDestroyBuffer(d, h, NULL);
}
static void na_vkFreeMemory(void *d, uint64_t h, const void *a) {
    (void)a;
    if (h) {
        pthread_mutex_lock(&bc_mu);
        for (unsigned i = 0; i < bc_nmap; i++) if (bc_maps[i].mem == h) { bc_maps[i] = bc_maps[--bc_nmap]; i--; }
        pthread_mutex_unlock(&bc_mu);
    }
    na_real_vkFreeMemory(d, h, NULL);
}
static na_create_fn na_real_vkCreateImageView;
static VkResult na_vkCreateImageView(void *d, const void *ci_, const void *a, void *o) {
    (void)a; const VkImageViewCreateInfo *ci = ci_;
    int unorm = bc_img_unorm(ci->image);
    if (unorm) { VkImageViewCreateInfo ci2 = *ci; int vf = bc_unorm_equiv((int)ci->format); ci2.format = (VkFormat)(vf ? vf : unorm); return na_real_vkCreateImageView(d, &ci2, NULL, o); }
    return na_real_vkCreateImageView(d, ci, NULL, o);
}
static PFN_vkBindBufferMemory real_bind_buffer;
static VkResult guest_vkBindBufferMemory(VkDevice d, VkBuffer buf, VkDeviceMemory mem, VkDeviceSize off) __attribute__((used));   // named only from the big-stack entry below
static VkResult guest_vkBindBufferMemory(VkDevice d, VkBuffer buf, VkDeviceMemory mem, VkDeviceSize off) {
    VkResult r = real_bind_buffer(d, buf, mem, off);
    if (r == VK_SUCCESS) {
        pthread_mutex_lock(&bc_mu);
        unsigned i = 0; while (i < bc_nbuf && bc_bufs[i].buf != (uint64_t)(uintptr_t)buf) i++;
        if (i == bc_nbuf) {
            if (bc_nbuf == bc_capbuf) {
                unsigned nc = bc_capbuf ? bc_capbuf * 2 : 256;
                bc_buf_t *nb = realloc(bc_bufs, nc * sizeof *nb);
                if (nb) { bc_bufs = nb; bc_capbuf = nc; }
            }
            if (bc_nbuf < bc_capbuf) bc_nbuf++;
        }
        if (i < bc_capbuf) { bc_bufs[i].buf = (uint64_t)(uintptr_t)buf; bc_bufs[i].mem = (uint64_t)(uintptr_t)mem; bc_bufs[i].off = off; bc_bufs[i].dev = d; }
        pthread_mutex_unlock(&bc_mu);
    }
    return r;
}
GUEST_BIGSTACK(guest_vkBindBufferMemory)
static PFN_vkMapMemory real_map_memory; static PFN_vkUnmapMemory real_unmap_memory;
// The guest's own mappings, for reading its staging buffers (BC decompression and the dump): record them, never map guest memory
// ourselves -- our own vkMapMemory/vkUnmapMemory pair on its memory invalidated its mapping and the next staging write crashed it.
static VkResult guest_vkMapMemory(VkDevice d, VkDeviceMemory m, VkDeviceSize off, VkDeviceSize size, VkMemoryMapFlags flags, void **p) __attribute__((used));
static VkResult guest_vkMapMemory(VkDevice d, VkDeviceMemory m, VkDeviceSize off, VkDeviceSize size, VkMemoryMapFlags flags, void **p) {
    VkResult r = real_map_memory(d, m, off, size, flags, p);
    if (r == VK_SUCCESS && p && *p) {
        pthread_mutex_lock(&bc_mu);
        unsigned i = 0; while (i < bc_nmap && !(bc_maps[i].mem == (uint64_t)(uintptr_t)m && bc_maps[i].off == off)) i++;
        if (i == bc_nmap) {
            if (bc_nmap == bc_capmap) {
                unsigned nc = bc_capmap ? bc_capmap * 2 : 128;
                bc_map_t *nb = realloc(bc_maps, nc * sizeof *nb);
                if (nb) { bc_maps = nb; bc_capmap = nc; }
            }
            if (bc_nmap < bc_capmap) bc_nmap++;
        }
        if (i < bc_capmap) { bc_maps[i].mem = (uint64_t)(uintptr_t)m; bc_maps[i].off = off; bc_maps[i].size = size; bc_maps[i].ptr = *p; }
        pthread_mutex_unlock(&bc_mu);
    }
    return r;
}
GUEST_BIGSTACK(guest_vkMapMemory)
static void guest_vkUnmapMemory(VkDevice d, VkDeviceMemory m) __attribute__((used));
static void guest_vkUnmapMemory(VkDevice d, VkDeviceMemory m) {
    pthread_mutex_lock(&bc_mu);
    for (unsigned i = 0; i < bc_nmap; i++) if (bc_maps[i].mem == (uint64_t)(uintptr_t)m) { bc_maps[i] = bc_maps[--bc_nmap]; i--; }
    pthread_mutex_unlock(&bc_mu);
    real_unmap_memory(d, m);
}
GUEST_BIGSTACK(guest_vkUnmapMemory)
// DM_GUEST_VK_LOD0=1 clamps every guest sampler to LOD 0 (experiment for the corrupted bitmap-atlas sampling on Turnip: if the
// background goes clean but aliased, the fault is in mip-level sampling/generation of the BC3 atlas, not the uploaded data)
static int guest_lod0(void) { static int v = -1; if (v < 0) { const char *e = getenv("DM_GUEST_VK_LOD0"); v = e && atoi(e) > 0; } return v; }
static na_create_fn na_real_vkCreateSampler;
static VkResult na_vkCreateSampler(void *d, const void *ci_, const void *a, void *o) {
    (void)a;
    if (guest_lod0()) { VkSamplerCreateInfo ci = *(const VkSamplerCreateInfo *)ci_; ci.maxLod = 0; return na_real_vkCreateSampler(d, &ci, NULL, o); }
    return na_real_vkCreateSampler(d, ci_, NULL, o);
}
#define NA_C(f) static na_create_fn na_real_##f; static VkResult na_##f(void *d, const void *ci, const void *a, void *o) { (void)a; return na_real_##f(d, ci, NULL, o); }
#define NA_D(f) static na_destroy_fn na_real_##f; static void na_##f(void *d, uint64_t h, const void *a) { (void)a; na_real_##f(d, h, NULL); }
#define NA_S(f) static na_self_fn na_real_##f; static void na_##f(void *d, const void *a) { (void)a; na_real_##f(d, NULL); }
NA_CREATE(NA_C) NA_DESTROY(NA_D) NA_DESTROY_SELF(NA_S)
#undef NA_C
#undef NA_D
#undef NA_S
// Hades' renderer passes a VkCommandBuffer to vkResetCommandPool (after its first frames; NVIDIA's driver ignores it, Turnip
// dereferences it as a pool: SIGSEGV). Pools and command buffers are tracked; a command buffer given as a pool is reset on its own, an unknown handle is ignored.
typedef struct { uint64_t key; int kind; } track_slot;   // kind 1 = pool, 2 = command buffer
#define TRACK_N 65536
static track_slot track[TRACK_N];
static pthread_mutex_t track_mu = PTHREAD_MUTEX_INITIALIZER;
static unsigned track_at(uint64_t k) { return (unsigned)((k >> 4) * 0x9E3779B97F4A7C15ull >> 48) & (TRACK_N - 1); }
static void track_put(uint64_t k, int kind) {
    if (!k) return;
    pthread_mutex_lock(&track_mu);
    for (unsigned i = track_at(k), n = 0; n < TRACK_N; i = (i + 1) & (TRACK_N - 1), n++)
        if (track[i].key == k || track[i].key == 0 || track[i].kind == 0) { track[i].key = k; track[i].kind = kind; break; }
    pthread_mutex_unlock(&track_mu);
}
static int track_get(uint64_t k) {
    int kind = 0;
    pthread_mutex_lock(&track_mu);
    for (unsigned i = track_at(k), n = 0; n < TRACK_N && track[i].key; i = (i + 1) & (TRACK_N - 1), n++)
        if (track[i].key == k) { kind = track[i].kind; break; }
    pthread_mutex_unlock(&track_mu);
    return kind;
}
static void track_del(uint64_t k) {   // a tombstone (kind 0) keeps the probe chain
    pthread_mutex_lock(&track_mu);
    for (unsigned i = track_at(k), n = 0; n < TRACK_N && track[i].key; i = (i + 1) & (TRACK_N - 1), n++)
        if (track[i].key == k) { track[i].kind = 0; break; }
    pthread_mutex_unlock(&track_mu);
}
static PFN_vkCreateCommandPool tr_create_pool; static PFN_vkDestroyCommandPool tr_destroy_pool; static PFN_vkResetCommandPool tr_reset_pool;
static PFN_vkAllocateCommandBuffers tr_alloc_cbs; static PFN_vkFreeCommandBuffers tr_free_cbs; static PFN_vkResetCommandBuffer tr_reset_cb;
static VkResult tr_vkCreateCommandPool(VkDevice d, const VkCommandPoolCreateInfo *ci, const VkAllocationCallbacks *a, VkCommandPool *out) {
    (void)a; VkResult r = tr_create_pool(d, ci, NULL, out);
    if (r == VK_SUCCESS) track_put((uint64_t)*out, 1);
    return r;
}
static void tr_vkDestroyCommandPool(VkDevice d, VkCommandPool p, const VkAllocationCallbacks *a) {
    (void)a;
    if (p && split_inpass_on) {
        pthread_mutex_lock(&cb_mu);
        for (unsigned i = 0; i < CB_TAB_N; i++) if (cb_tab[i].state == 1 && cb_tab[i].pool == p) cb_tab[i].state = 2;
        pthread_mutex_unlock(&cb_mu);
    }
    if (p) track_del((uint64_t)p);
    tr_destroy_pool(d, p, NULL);   // (its command buffers stay in the table: a later lookup of a freed one is ignored by the driver's reuse only)
}
static VkResult tr_vkAllocateCommandBuffers(VkDevice d, const VkCommandBufferAllocateInfo *ai, VkCommandBuffer *out) {
    VkResult r = tr_alloc_cbs(d, ai, out);
    if (r == VK_SUCCESS) {
        for (uint32_t i = 0; i < ai->commandBufferCount; i++) track_put((uint64_t)(uintptr_t)out[i], 2);
        if (split_inpass_on) {
            pthread_mutex_lock(&cb_mu);
            for (uint32_t i = 0; i < ai->commandBufferCount; i++) {
                cb_rp_t *e = cb_get_locked((uint64_t)(uintptr_t)out[i]);
                if (e) { cb_clear_pass_locked(e); e->pool = ai->commandPool; }
            }
            pthread_mutex_unlock(&cb_mu);
        }
    }
    return r;
}
static void tr_vkFreeCommandBuffers(VkDevice d, VkCommandPool p, uint32_t n, const VkCommandBuffer *cbs) {
    for (uint32_t i = 0; i < n; i++) if (cbs[i]) track_del((uint64_t)(uintptr_t)cbs[i]);
    if (split_inpass_on) {
        pthread_mutex_lock(&cb_mu);
        for (uint32_t i = 0; i < n; i++) if (cbs[i]) cb_remove_locked((uint64_t)(uintptr_t)cbs[i]);
        pthread_mutex_unlock(&cb_mu);
    }
    tr_free_cbs(d, p, n, cbs);
}
static VkResult tr_vkResetCommandPool(VkDevice d, VkCommandPool p, VkCommandPoolResetFlags f) {
    int kind = track_get((uint64_t)p);
    if (split_inpass_on) {
        pthread_mutex_lock(&cb_mu);
        if (kind == 1) {
            for (unsigned i = 0; i < CB_TAB_N; i++) if (cb_tab[i].state == 1 && cb_tab[i].pool == p) cb_clear_pass_locked(&cb_tab[i]);
        } else if (kind == 2) {
            cb_clear_pass_locked(cb_find_locked((uint64_t)p));
        }
        pthread_mutex_unlock(&cb_mu);
    }
    if (kind == 1) return tr_reset_pool(d, p, f);
    static int told[3];
    if (kind == 2) {
        if (told[2]++ < 3) VLOG("guest vkResetCommandPool: handle 0x%llx is a command buffer: reset as one", (unsigned long long)p);
        return tr_reset_cb((VkCommandBuffer)(uintptr_t)p, 0);
    }
    if (told[0]++ < 3) VLOG("guest vkResetCommandPool: unknown handle 0x%llx ignored", (unsigned long long)p);
    return VK_SUCCESS;
}
// BC1/2/3 block decode for the UNORM replacements above (the guest's staging blocks, read through its own mapping)
static void bc_expand565(uint16_t c, uint8_t rgb[3]) { uint32_t r = (c >> 11) & 31, g = (c >> 5) & 63, b = c & 31; rgb[0] = (uint8_t)((r << 3) | (r >> 2)); rgb[1] = (uint8_t)((g << 2) | (g >> 4)); rgb[2] = (uint8_t)((b << 3) | (b >> 2)); }
static void bc_decode_block(const uint8_t *b, int fmt, uint8_t px[16][4]) {
    const uint8_t *cb = b + (fmt >= VK_FORMAT_BC2_UNORM_BLOCK ? 8 : 0);
    uint16_t c0 = (uint16_t)(cb[0] | cb[1] << 8), c1 = (uint16_t)(cb[2] | cb[3] << 8);
    uint32_t cidx = (uint32_t)cb[4] | (uint32_t)cb[5] << 8 | (uint32_t)cb[6] << 16 | (uint32_t)cb[7] << 24;
    uint8_t cols[4][3]; bc_expand565(c0, cols[0]); bc_expand565(c1, cols[1]);
    for (int ch = 0; ch < 3; ch++) {
        if (c0 > c1 || fmt >= VK_FORMAT_BC2_UNORM_BLOCK) { cols[2][ch] = (uint8_t)((2 * cols[0][ch] + cols[1][ch] + 1) / 3); cols[3][ch] = (uint8_t)((cols[0][ch] + 2 * cols[1][ch] + 1) / 3); }
        else { cols[2][ch] = (uint8_t)((cols[0][ch] + cols[1][ch] + 1) / 2); cols[3][ch] = 0; }
    }
    uint8_t al[16];
    if (fmt >= VK_FORMAT_BC3_UNORM_BLOCK && fmt <= VK_FORMAT_BC3_SRGB_BLOCK) {
        uint64_t v = 0; for (int i = 0; i < 6; i++) v |= (uint64_t)b[2 + i] << (8 * i);
        uint32_t a0 = b[0], a1 = b[1];
        for (int p = 0; p < 16; p++) { uint32_t idx = (uint32_t)(v >> (3 * p)) & 7; al[p] = (uint8_t)(idx == 0 ? a0 : idx == 1 ? a1 : a0 > a1 ? (uint8_t)(((8 - idx) * a0 + (idx - 1) * a1 + 3) / 7) : (uint8_t)(idx == 6 ? 0 : idx == 7 ? 255 : ((6 - idx) * a0 + (idx - 1) * a1 + 2) / 5)); }
    } else if (fmt >= VK_FORMAT_BC2_UNORM_BLOCK && fmt <= VK_FORMAT_BC2_SRGB_BLOCK) {
        for (int p = 0; p < 16; p++) al[p] = (uint8_t)(((b[p / 2] >> (4 * (p & 1))) & 15) * 17);
    } else for (int p = 0; p < 16; p++) al[p] = 255;   // BC1 alpha set per-pixel below
    for (int p = 0; p < 16; p++) {
        uint32_t ci = (cidx >> (2 * p)) & 3;
        if (fmt < VK_FORMAT_BC2_UNORM_BLOCK && c0 <= c1 && ci == 3) { px[p][0] = px[p][1] = px[p][2] = px[p][3] = 0; continue; }
        px[p][0] = cols[ci][0]; px[p][1] = cols[ci][1]; px[p][2] = cols[ci][2]; px[p][3] = al[p];
    }
}
typedef struct { VkDevice dev; VkFence fence; unsigned refs; int signaled; } bc_fence_t;
typedef struct { VkBuffer buf; VkDeviceMemory mem; VkDevice dev; VkCommandBuffer cb; bc_fence_t *fence; } bc_stage_t;   // cb: the guest command buffer the copy was recorded into; fence == NULL until that cb is submitted
static bc_stage_t *bc_stages; static unsigned bc_nstage, bc_capstage; static _Atomic unsigned bc_stage_count;
static int bc_memtype(void) {
    static int t = -1;
    if (t >= 0 || !last_physical) return t;
    VkPhysicalDeviceMemoryProperties mp; px_vkGetPhysicalDeviceMemoryProperties(last_physical, &mp);
    t = -2;
    for (uint32_t i = 0; i < mp.memoryTypeCount; i++)
        if ((mp.memoryTypes[i].propertyFlags & (VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)) == (VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)) { t = (int)i; break; }
    return t;
}
static void bc_fence_unref(bc_fence_t *bf) {
    if (!bf) return;
    int destroy = 0;
    pthread_mutex_lock(&bc_mu);
    if (bf->refs && --bf->refs == 0) destroy = 1;
    pthread_mutex_unlock(&bc_mu);
    if (destroy) { if (bf->fence) px_vkDestroyFence(bf->dev, bf->fence, NULL); free(bf); }
}
static void bc_stage_free(bc_stage_t *s) {
    na_real_vkDestroyBuffer(s->dev, (uint64_t)(uintptr_t)s->buf, NULL);
    px_vkFreeMemory(s->dev, s->mem, NULL);
    bc_fence_unref(s->fence);
}
static int bc_cb_in_subs(VkCommandBuffer cb, const VkSubmitInfo *subs, uint32_t nsubs) {
    for (uint32_t s = 0; s < nsubs; s++)
        for (uint32_t c = 0; c < subs[s].commandBufferCount; c++)
            if (subs[s].pCommandBuffers[c] == cb) return 1;
    return 0;
}
// Reap completed staging buffers without ever freeing an unsubmitted one (fence == NULL).
// When max_submitted > 0 and more than max_submitted entries remain in flight, wait on the oldest submitted fence to bound memory.
static void bc_reap(unsigned max_submitted) {
    // 1. Poll distinct unsignaled fences non-blockingly outside bc_mu.
    bc_fence_t *poll[32]; unsigned npoll = 0;
    pthread_mutex_lock(&bc_mu);
    for (unsigned i = 0; i < bc_nstage && npoll < 32; i++) {
        bc_fence_t *bf = bc_stages[i].fence;
        if (!bf || bf->signaled) continue;
        int seen = 0; for (unsigned j = 0; j < npoll; j++) if (poll[j] == bf) { seen = 1; break; }
        if (!seen) { bf->refs++; poll[npoll++] = bf; }
    }
    pthread_mutex_unlock(&bc_mu);
    for (unsigned i = 0; i < npoll; i++) {
        if (px_vkGetFenceStatus(poll[i]->dev, poll[i]->fence) == VK_SUCCESS) {
            pthread_mutex_lock(&bc_mu); poll[i]->signaled = 1; pthread_mutex_unlock(&bc_mu);
        }
        bc_fence_unref(poll[i]);
    }
    // 2. Pop and free all signaled entries; if submitted count still exceeds max_submitted, wait on the oldest submitted fence.
    for (;;) {
        bc_stage_t batch[64]; unsigned nbatch = 0, nsub = 0;
        bc_fence_t *wait_bf = NULL;
        pthread_mutex_lock(&bc_mu);
        for (unsigned i = 0; i < bc_nstage; ) {
            if (bc_stages[i].fence && bc_stages[i].fence->signaled) {
                if (nbatch < 64) { batch[nbatch++] = bc_stages[i]; memmove(&bc_stages[i], &bc_stages[i + 1], (--bc_nstage - i) * sizeof *bc_stages); continue; }
                break;
            }
            if (bc_stages[i].fence) { if (!wait_bf) wait_bf = bc_stages[i].fence; nsub++; }
            i++;
        }
        atomic_store_explicit(&bc_stage_count, bc_nstage, memory_order_release);
        if (!nbatch && max_submitted && nsub > max_submitted && wait_bf) wait_bf->refs++; else wait_bf = NULL;
        pthread_mutex_unlock(&bc_mu);
        for (unsigned i = 0; i < nbatch; i++) bc_stage_free(&batch[i]);
        if (nbatch == 64) continue;
        if (wait_bf) {
            FP_IN; fpreal_vkWaitForFences(wait_bf->dev, 1, &wait_bf->fence, VK_TRUE, UINT64_MAX); FP_OUT;
            pthread_mutex_lock(&bc_mu); wait_bf->signaled = 1; pthread_mutex_unlock(&bc_mu);
            bc_fence_unref(wait_bf);
            continue;
        }
        break;
    }
}
static void bc_retire_submit(VkQueue q, const VkSubmitInfo *subs, uint32_t nsubs) {
    if (!atomic_load_explicit(&bc_stage_count, memory_order_acquire)) return;
    // One shared fence per submit carrying any unsubmitted staging command buffers: an empty submit enqueued immediately after on
    // the same queue signals strictly after every buffer in subs completes. Never retire staging whose cb has not been submitted.
    VkDevice dev = NULL;
    pthread_mutex_lock(&bc_mu);
    for (unsigned i = 0; i < bc_nstage; i++)
        if (!bc_stages[i].fence && bc_cb_in_subs(bc_stages[i].cb, subs, nsubs)) { dev = bc_stages[i].dev; break; }
    pthread_mutex_unlock(&bc_mu);
    if (dev) {
        bc_fence_t *bf = calloc(1, sizeof *bf);
        VkFenceCreateInfo fi = {.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
        if (bf && px_vkCreateFence(dev, &fi, NULL, &bf->fence) == VK_SUCCESS) {
            bf->dev = dev; bf->refs = 1;
            VkSubmitInfo si = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO};
            pthread_mutex_t *m = queue_lock(q); pthread_mutex_lock(m);
            FP_IN; VkResult sr = fpreal_vkQueueSubmit(q, 0, &si, bf->fence); FP_OUT;
            pthread_mutex_unlock(m);
            if (sr == VK_SUCCESS) {
                pthread_mutex_lock(&bc_mu);
                for (unsigned i = 0; i < bc_nstage; i++)
                    if (!bc_stages[i].fence && bc_stages[i].dev == dev && bc_cb_in_subs(bc_stages[i].cb, subs, nsubs)) { bc_stages[i].fence = bf; bf->refs++; }
                pthread_mutex_unlock(&bc_mu);
            }
            bc_fence_unref(bf);
        } else { free(bf); }
    }
    bc_reap(64);
}
static void bc_stage_push(VkDevice dev, VkCommandBuffer cb, VkBuffer buf, VkDeviceMemory mem) {
    // Grow dynamically so a command buffer recording dozens or hundreds of uploads before submit (Mewgenics: 260+ atlas regions)
    // never frees an unsubmitted staging buffer out from under itself.
    pthread_mutex_lock(&bc_mu);
    if (bc_nstage == bc_capstage) {
        unsigned nc = bc_capstage ? bc_capstage * 2 : 64;
        bc_stage_t *nb = realloc(bc_stages, nc * sizeof *nb);
        if (nb) { bc_stages = nb; bc_capstage = nc; }
    }
    if (bc_nstage < bc_capstage) { bc_stages[bc_nstage++] = (bc_stage_t){buf, mem, dev, cb, NULL}; atomic_store_explicit(&bc_stage_count, bc_nstage, memory_order_release); }
    pthread_mutex_unlock(&bc_mu);
    bc_reap(0);
}
// Tracked layout transition helpers for shim-generated mip levels (both BC 4..max and UNORM 1..max).
// When the guest transitioned only the mip it uploaded (SDL_GPU: levelCount=1), generated mips start in UNDEFINED and would
// stay in TRANSFER_DST_OPTIMAL without a TRANSFER_WRITE -> SHADER_READ barrier; on Turnip/Adreno that leaves CCU writes unflushed.
// When the guest already transitioned all mips to TRANSFER_DST_OPTIMAL (state == 1), skip both barriers and let the guest finish.
static int bc_mip_pre_barrier(VkCommandBuffer cb, VkImage dst, VkImageLayout dl, uint32_t gl, uint32_t layer,
                              VkImageMemoryBarrier *post, unsigned *npost, unsigned cap_post) {
    for (unsigned k = 0; k < *npost; k++)
        if (post[k].subresourceRange.baseMipLevel == gl && post[k].subresourceRange.baseArrayLayer == layer) return 0;   // already transitioned in this copy call
    uint8_t st = 0;
    pthread_mutex_lock(&bc_mu);
    for (unsigned i = 0; i < bc_nimg; i++) if (bc_imgs[i].h == (uint64_t)(uintptr_t)dst) {
        if (layer < BC_STATE_LAYERS && gl < BC_STATE_MIPS) st = bc_imgs[i].state[layer][gl];
        break;
    }
    pthread_mutex_unlock(&bc_mu);
    if (st == 1) return 0;   // guest already put this subresource in TRANSFER_DST_OPTIMAL
    VkImageMemoryBarrier pre = {.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
        .srcAccessMask = st == 0 ? 0 : (VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_TRANSFER_WRITE_BIT),
        .dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
        .oldLayout = st == 0 ? VK_IMAGE_LAYOUT_UNDEFINED : VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
        .newLayout = dl,
        .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .image = dst,
        .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, gl, 1, layer, 1}};
    px_vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0, NULL, 1, &pre);
    if (*npost < cap_post) {
        post[(*npost)++] = (VkImageMemoryBarrier){.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
            .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_SHADER_READ_BIT,
            .oldLayout = dl, .newLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
            .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .image = dst,
            .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, gl, 1, layer, 1}};
    }
    return 1;
}
static void bc_mip_post_barriers(VkCommandBuffer cb, VkImage dst, const VkImageMemoryBarrier *post, unsigned npost) {
    if (!npost) return;
    px_vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT,
        VK_PIPELINE_STAGE_VERTEX_SHADER_BIT | VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        0, 0, NULL, 0, NULL, npost, post);
    pthread_mutex_lock(&bc_mu);
    for (unsigned i = 0; i < bc_nimg; i++) if (bc_imgs[i].h == (uint64_t)(uintptr_t)dst) {
        for (unsigned k = 0; k < npost; k++) {
            uint32_t gl = post[k].subresourceRange.baseMipLevel, layer = post[k].subresourceRange.baseArrayLayer;
            if (layer < BC_STATE_LAYERS && gl < BC_STATE_MIPS) bc_imgs[i].state[layer][gl] = 2;
        }
        break;
    }
    pthread_mutex_unlock(&bc_mu);
}
// Decompress one guest buffer-to-image upload into a fresh staging buffer and record the copy to the UNORM replacement; 1 = recorded
static int bc_stage_copy(VkCommandBuffer cb, VkBuffer src, VkImage dst, VkImageLayout dl, uint32_t n, const VkBufferImageCopy *regs, int fmt) {
    VkDevice dev = NULL;
    pthread_mutex_lock(&bc_mu);
    for (unsigned i = 0; i < bc_nbuf; i++) if (bc_bufs[i].buf == (uint64_t)(uintptr_t)src) { dev = bc_bufs[i].dev; break; }
    pthread_mutex_unlock(&bc_mu);
    int mt = bc_memtype(); if (!dev || mt < 0) return 0;
    int imgmip = 0; uint32_t imgw = 0, imgh = 0;
    pthread_mutex_lock(&bc_mu);
    for (unsigned i = 0; i < bc_nimg; i++) if (bc_imgs[i].h == (uint64_t)(uintptr_t)dst) { imgmip = bc_imgs[i].mip; imgw = bc_imgs[i].w; imgh = bc_imgs[i].h_px; break; }
    pthread_mutex_unlock(&bc_mu);
    uint32_t blk = fmt >= VK_FORMAT_BC2_UNORM_BLOCK ? 16 : 8, total = 0;
    for (uint32_t i = 0; i < n; i++) total += regs[i].imageSubresource.layerCount;
    uint64_t bytes = 256; for (uint32_t i = 0; i < n; i++) bytes += (((uint64_t)regs[i].imageExtent.width * regs[i].imageExtent.height * 4 + 255) & ~UINT64_C(255)) * regs[i].imageSubresource.layerCount;
    // Levels past the last uploaded one are never written by the guest (the atlas arrives as levels 0..3 of 8): generate the rest
    // from level 3 down by 2x2 box downsampling (below), so minified samples never read uninitialised texels.
    if (imgmip > 3) for (uint32_t i = 0; i < n; i++) if (regs[i].imageSubresource.mipLevel >= 3) {
        uint32_t gw = regs[i].imageExtent.width, gh = regs[i].imageExtent.height;
        for (uint32_t gl = regs[i].imageSubresource.mipLevel + 1; gl < (uint32_t)imgmip; gl++) {
            gw = gw > 1 ? gw / 2 : 1; gh = gh > 1 ? gh / 2 : 1;
            bytes += (((uint64_t)gw * gh * 4 + 255) & ~UINT64_C(255)) * regs[i].imageSubresource.layerCount;
            total += regs[i].imageSubresource.layerCount;
        }
    }
    VkBufferCreateInfo bi = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = bytes, .usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT};
    VkBuffer buf; if (px_vkCreateBuffer(dev, &bi, NULL, &buf) != VK_SUCCESS) return 0;
    VkMemoryRequirements mr; px_vkGetBufferMemoryRequirements(dev, buf, &mr);
    VkMemoryAllocateInfo ai = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = (uint32_t)mt};
    VkDeviceMemory mem; if (px_vkAllocateMemory(dev, &ai, NULL, &mem) != VK_SUCCESS) { na_real_vkDestroyBuffer(dev, (uint64_t)(uintptr_t)buf, NULL); return 0; }
    if (real_bind_buffer(dev, buf, mem, 0) != VK_SUCCESS) { na_real_vkDestroyBuffer(dev, (uint64_t)(uintptr_t)buf, NULL); px_vkFreeMemory(dev, mem, NULL); return 0; }
    void *mp = NULL; if (real_map_memory(dev, mem, 0, mr.size, 0, &mp) != VK_SUCCESS) { na_real_vkDestroyBuffer(dev, (uint64_t)(uintptr_t)buf, NULL); px_vkFreeMemory(dev, mem, NULL); return 0; }
    VkBufferImageCopy *out = malloc(total * sizeof *out);
    VkImageMemoryBarrier post[64]; unsigned npost = 0;
    uint64_t at = 0; uint32_t oi = 0; int ok = out != NULL;
    for (uint32_t i = 0; ok && i < n; i++) {
        const VkBufferImageCopy *rg = &regs[i];
        uint32_t w = rg->imageExtent.width, h = rg->imageExtent.height;
        uint32_t pitchb = rg->bufferRowLength ? (rg->bufferRowLength + 3) / 4 : (w + 3) / 4;
        uint32_t layerblocks = pitchb * (((rg->bufferImageHeight ? rg->bufferImageHeight : h) + 3) / 4);
        for (uint32_t l = 0; ok && l < rg->imageSubresource.layerCount; l++) {
            const uint8_t *srcb = bc_guest_ptr(src, rg->bufferOffset + (uint64_t)l * layerblocks * blk);
            if (!srcb || at + (uint64_t)w * h * 4 > bytes) { ok = 0; break; }
            uint8_t *slice = (uint8_t *)mp + at;
            for (uint32_t by = 0; by * 4 < h; by++) for (uint32_t bx = 0; bx * 4 < w; bx++) {
                uint8_t px[16][4]; bc_decode_block(srcb + ((uint64_t)by * pitchb + bx) * blk, fmt, px);
                for (uint32_t py = 0; py < 4 && by * 4 + py < h; py++) for (uint32_t pxx = 0; pxx < 4 && bx * 4 + pxx < w; pxx++)
                    memcpy(slice + ((by * 4 + py) * w + bx * 4 + pxx) * 4, px[py * 4 + pxx], 4);
            }
            out[oi++] = (VkBufferImageCopy){.bufferOffset = at, .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, rg->imageSubresource.mipLevel, rg->imageSubresource.baseArrayLayer + l, 1}, .imageOffset = rg->imageOffset, .imageExtent = rg->imageExtent};
            at += ((uint64_t)w * h * 4 + 255) & ~UINT64_C(255);
            if (imgmip > 3 && rg->imageSubresource.mipLevel >= 3 && rg->imageSubresource.mipLevel + 1 < (uint32_t)imgmip) {
                const uint8_t *prev = slice; uint32_t cw = w, ch = h;
                for (uint32_t gl = rg->imageSubresource.mipLevel + 1; gl < (uint32_t)imgmip; gl++) {
                    uint32_t gw = cw > 1 ? cw / 2 : 1, gh = ch > 1 ? ch / 2 : 1;
                    uint32_t layer = rg->imageSubresource.baseArrayLayer + l;
                    if (at + (uint64_t)gw * gh * 4 > bytes) { ok = 0; break; }
                    bc_mip_pre_barrier(cb, dst, dl, gl, layer, post, &npost, 64);
                    uint8_t *gslice = (uint8_t *)mp + at;
                    for (uint32_t y = 0; y < gh; y++) for (uint32_t x = 0; x < gw; x++) {
                        uint32_t sum[4] = {0, 0, 0, 0}, cnt = 0;
                        for (uint32_t dy = 0; dy < 2; dy++) for (uint32_t dx = 0; dx < 2; dx++) {
                            uint32_t px_ = x * 2 + dx < cw ? x * 2 + dx : cw - 1, py_ = y * 2 + dy < ch ? y * 2 + dy : ch - 1;
                            const uint8_t *q = prev + ((uint64_t)py_ * cw + px_) * 4;
                            for (int c = 0; c < 4; c++) sum[c] += q[c];
                            cnt++;
                        }
                        uint8_t *d = gslice + ((uint64_t)y * gw + x) * 4;
                        for (int c = 0; c < 4; c++) d[c] = (uint8_t)((sum[c] + cnt / 2) / cnt);
                    }
                    uint32_t shift = gl - rg->imageSubresource.mipLevel;
                    int32_t ox = rg->imageOffset.x >> shift, oy = rg->imageOffset.y >> shift;
                    uint32_t ew = gw, eh = gh;
                    if (imgw && imgh) {
                        uint32_t mw = imgw >> gl; if (!mw) mw = 1;
                        uint32_t mh = imgh >> gl; if (!mh) mh = 1;
                        if (ox < 0) ox = 0; if ((uint32_t)ox >= mw) ox = (int32_t)(mw - 1);
                        if (oy < 0) oy = 0; if ((uint32_t)oy >= mh) oy = (int32_t)(mh - 1);
                        if ((uint32_t)ox + ew > mw) ew = mw - (uint32_t)ox;
                        if ((uint32_t)oy + eh > mh) eh = mh - (uint32_t)oy;
                    }
                    out[oi++] = (VkBufferImageCopy){.bufferOffset = at, .bufferRowLength = ew != gw ? gw : 0,
                        .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, gl, layer, 1},
                        .imageOffset = {ox, oy, 0}, .imageExtent = {ew, eh, 1}};
                    at += ((uint64_t)gw * gh * 4 + 255) & ~UINT64_C(255);
                    prev = gslice; cw = gw; ch = gh;
                }
            }
        }
    }
    if (guest_dump_images()) { static _Atomic unsigned nst; if (atomic_fetch_add(&nst, 1) < 3) { const uint8_t *spx = mp; VLOG("guest bc decompressed: px0=%u,%u,%u,%u px1=%u,%u,%u,%u", spx[0], spx[1], spx[2], spx[3], spx[4], spx[5], spx[6], spx[7]); } }
    if (guest_dump_images() && n && ok) { static _Atomic unsigned nst2; if (atomic_fetch_add(&nst2, 1) < 64) {   // alpha/colour stats of the first region's slice (translucent bitmaps vs opaque)
        const uint8_t *spx = mp; uint32_t w = regs[0].imageExtent.width, h = regs[0].imageExtent.height, step = w * h / 512 + 1;
        unsigned amin = 255, amax = 0; uint64_t asum = 0, rsum = 0, gsum = 0, bsum = 0, cnt = 0;
        for (uint64_t p = 0; p < (uint64_t)w * h; p += step) { const uint8_t *q = spx + p * 4; if (q[3] < amin) amin = q[3]; if (q[3] > amax) amax = q[3]; asum += q[3]; rsum += q[0]; gsum += q[1]; bsum += q[2]; cnt++; }
        VLOG("guest bc stats: mip%u L%u %ux%u @%d,%d alpha %u..%u mean%u rgb %u,%u,%u", regs[0].imageSubresource.mipLevel, regs[0].imageSubresource.baseArrayLayer, w, h, regs[0].imageOffset.x, regs[0].imageOffset.y,
             amin, amax, cnt ? (unsigned)(asum / cnt) : 0, cnt ? (unsigned)(rsum / cnt) : 0, cnt ? (unsigned)(gsum / cnt) : 0, cnt ? (unsigned)(bsum / cnt) : 0);
    } }
    real_unmap_memory(dev, mem);
    if (!ok) { free(out); na_real_vkDestroyBuffer(dev, (uint64_t)(uintptr_t)buf, NULL); px_vkFreeMemory(dev, mem, NULL); return 0; }
    px_vkCmdCopyBufferToImage(cb, buf, dst, dl, oi, out);
    bc_mip_post_barriers(cb, dst, post, npost);
    free(out);
    bc_stage_push(dev, cb, buf, mem);
    return 1;
}
// The guest uploads only mip level 0 of its sampled UNORM textures (2048x2048, glyphs, RTs) and never generates the rest
// (its backend's blit generation does not appear in the dump), so minified samples read unwritten levels -- the same fault as
// the BC atlas's levels 4-7, through plain UNORM textures (title sky, save jars). After the guest's own level-0 copy has been
// recorded, generate levels 1..max from the staging bytes just uploaded (2x2 box downsample on the CPU, copies into the same
// command buffer with pre- and post-copy barriers when the guest did not transition those levels itself).
static void bc_unorm_mips(VkCommandBuffer cb, VkBuffer src, VkImage dst, VkImageLayout dl, uint32_t n, const VkBufferImageCopy *regs) {
    int imgmip = 0; uint32_t usage = 0, fmt = 0, imgw = 0, imgh = 0; int found = 0; VkDevice dev = NULL;
    pthread_mutex_lock(&bc_mu);
    for (unsigned i = 0; i < bc_nimg; i++) if (bc_imgs[i].h == (uint64_t)(uintptr_t)dst) { imgmip = bc_imgs[i].mip; usage = bc_imgs[i].usage; fmt = (uint32_t)bc_imgs[i].fmt; imgw = bc_imgs[i].w; imgh = bc_imgs[i].h_px; found = 1; break; }
    for (unsigned i = 0; i < bc_nbuf; i++) if (bc_bufs[i].buf == (uint64_t)(uintptr_t)src) { dev = bc_bufs[i].dev; break; }
    pthread_mutex_unlock(&bc_mu);
    if (!dev || imgmip <= 1 || !found || !(usage & VK_IMAGE_USAGE_SAMPLED_BIT)) return;
    if (fmt != VK_FORMAT_R8G8B8A8_UNORM && fmt != VK_FORMAT_R8G8B8A8_SRGB && fmt != VK_FORMAT_B8G8R8A8_UNORM && fmt != VK_FORMAT_B8G8R8A8_SRGB) return;
    int mt = bc_memtype(); if (mt < 0) return;
    uint64_t bytes = 256; uint32_t total = 0;
    for (uint32_t i = 0; i < n; i++) if (!regs[i].imageSubresource.mipLevel) {
        uint32_t gw = regs[i].imageExtent.width, gh = regs[i].imageExtent.height;
        bytes += (((uint64_t)gw * gh * 4 + 255) & ~UINT64_C(255)) * regs[i].imageSubresource.layerCount;   // the level-0 slice itself (the downsample source)
        for (int gl = 1; gl < imgmip; gl++) { gw = gw > 1 ? gw / 2 : 1; gh = gh > 1 ? gh / 2 : 1; bytes += (((uint64_t)gw * gh * 4 + 255) & ~UINT64_C(255)) * regs[i].imageSubresource.layerCount; total += regs[i].imageSubresource.layerCount; }
    }
    if (!total) return;
    if (diag_on > 0) {
        unsigned k = atomic_fetch_add(&diag_bc_shim_events, 1) + 1;
        if (k <= 8) VLOG("guest diag: bc_unorm_mips runs #%u (dst %p mips %d fmt %u)", k, (void *)(uintptr_t)dst, imgmip, (unsigned)fmt);
    }
    VkBufferCreateInfo bi = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = bytes, .usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT};
    VkBuffer buf; if (px_vkCreateBuffer(dev, &bi, NULL, &buf) != VK_SUCCESS) return;
    VkMemoryRequirements mr; px_vkGetBufferMemoryRequirements(dev, buf, &mr);
    VkMemoryAllocateInfo ai = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = (uint32_t)mt};
    VkDeviceMemory mem; if (px_vkAllocateMemory(dev, &ai, NULL, &mem) != VK_SUCCESS) { na_real_vkDestroyBuffer(dev, (uint64_t)(uintptr_t)buf, NULL); return; }
    if (real_bind_buffer(dev, buf, mem, 0) != VK_SUCCESS) { na_real_vkDestroyBuffer(dev, (uint64_t)(uintptr_t)buf, NULL); px_vkFreeMemory(dev, mem, NULL); return; }
    void *mp = NULL; if (real_map_memory(dev, mem, 0, mr.size, 0, &mp) != VK_SUCCESS) { na_real_vkDestroyBuffer(dev, (uint64_t)(uintptr_t)buf, NULL); px_vkFreeMemory(dev, mem, NULL); return; }
    VkBufferImageCopy *out = malloc(total * sizeof *out);
    VkImageMemoryBarrier post[64]; unsigned npost = 0;
    uint64_t at = 0; uint32_t oi = 0; int ok = out != NULL;
    for (uint32_t i = 0; ok && i < n; i++) {
        const VkBufferImageCopy *rg = &regs[i];
        if (rg->imageSubresource.mipLevel) continue;
        uint32_t w = rg->imageExtent.width, h = rg->imageExtent.height;
        uint32_t rowp = rg->bufferRowLength ? rg->bufferRowLength * 4 : w * 4;
        uint64_t layerbytes = (uint64_t)rowp * (rg->bufferImageHeight ? rg->bufferImageHeight : h);
        for (uint32_t l = 0; ok && l < rg->imageSubresource.layerCount; l++) {
            const uint8_t *srcb = bc_guest_ptr(src, rg->bufferOffset + (uint64_t)l * layerbytes);
            if (!srcb || at + (uint64_t)w * h * 4 > bytes) { ok = 0; break; }
            uint8_t *slice = (uint8_t *)mp + at;   // level 0 rows for the downsample source (tight copy of the guest's upload)
            for (uint32_t y = 0; y < h; y++) memcpy(slice + (uint64_t)y * w * 4, srcb + (uint64_t)y * rowp, (uint64_t)w * 4);
            at += ((uint64_t)w * h * 4 + 255) & ~UINT64_C(255);
            uint32_t cw = w, ch = h; const uint8_t *pprev = slice;
            for (int gl = 1; gl < imgmip; gl++) {
                uint32_t gw = cw > 1 ? cw / 2 : 1, gh = ch > 1 ? ch / 2 : 1, layer = rg->imageSubresource.baseArrayLayer + l;
                if (at + (uint64_t)gw * gh * 4 > bytes) { ok = 0; break; }   // accounting guard: never write past the staging allocation
                bc_mip_pre_barrier(cb, dst, dl, (uint32_t)gl, layer, post, &npost, 64);
                uint8_t *gslice = (uint8_t *)mp + at;
                for (uint32_t y = 0; y < gh; y++) for (uint32_t x = 0; x < gw; x++) {
                    uint32_t sum[4] = {0, 0, 0, 0}, cnt = 0;
                    for (uint32_t dy = 0; dy < 2; dy++) for (uint32_t dx = 0; dx < 2; dx++) {
                        uint32_t px_ = x * 2 + dx < cw ? x * 2 + dx : cw - 1, py_ = y * 2 + dy < ch ? y * 2 + dy : ch - 1;
                        const uint8_t *q = pprev + ((uint64_t)py_ * cw + px_) * 4;
                        for (int c = 0; c < 4; c++) sum[c] += q[c];
                        cnt++;
                    }
                    uint8_t *d = gslice + ((uint64_t)y * gw + x) * 4;
                    for (int c = 0; c < 4; c++) d[c] = (uint8_t)((sum[c] + cnt / 2) / cnt);
                }
                int32_t ox = rg->imageOffset.x >> gl, oy = rg->imageOffset.y >> gl;
                uint32_t ew = gw, eh = gh;
                if (imgw && imgh) {
                    uint32_t mw = imgw >> gl; if (!mw) mw = 1;
                    uint32_t mh = imgh >> gl; if (!mh) mh = 1;
                    if (ox < 0) ox = 0; if ((uint32_t)ox >= mw) ox = (int32_t)(mw - 1);
                    if (oy < 0) oy = 0; if ((uint32_t)oy >= mh) oy = (int32_t)(mh - 1);
                    if ((uint32_t)ox + ew > mw) ew = mw - (uint32_t)ox;
                    if ((uint32_t)oy + eh > mh) eh = mh - (uint32_t)oy;
                }
                out[oi++] = (VkBufferImageCopy){.bufferOffset = at, .bufferRowLength = ew != gw ? gw : 0,
                    .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, (uint32_t)gl, layer, 1},
                    .imageOffset = {ox, oy, 0}, .imageExtent = {ew, eh, 1}};
                at += ((uint64_t)gw * gh * 4 + 255) & ~UINT64_C(255);
                pprev = gslice; cw = gw; ch = gh;
            }
        }
    }
    real_unmap_memory(dev, mem);
    if (!ok) { free(out); na_real_vkDestroyBuffer(dev, (uint64_t)(uintptr_t)buf, NULL); px_vkFreeMemory(dev, mem, NULL); return; }
    px_vkCmdCopyBufferToImage(cb, buf, dst, dl, oi, out);
    bc_mip_post_barriers(cb, dst, post, npost);
    free(out);
    bc_stage_push(dev, cb, buf, mem);
}
static PFN_vkCmdPipelineBarrier real_pipeline_barrier;
static void guest_vkCmdPipelineBarrier(VkCommandBuffer cb, VkPipelineStageFlags srcStage, VkPipelineStageFlags dstStage, VkDependencyFlags flags,
                                       uint32_t nm, const VkMemoryBarrier *mb, uint32_t nb, const VkBufferMemoryBarrier *bb,
                                       uint32_t ni, const VkImageMemoryBarrier *ib) {
    if (diag_on > 0) {
        VkRenderPass active_rp = VK_NULL_HANDLE;
        if (diag_rp_get(cb, &active_rp)) {
            unsigned k = atomic_fetch_add(&in_rp_barriers, 1) + 1;
            if (k <= 8 || k % 1024 == 0) {
                int oldl = (ni && ib) ? (int)ib[0].oldLayout : -1;
                int newl = (ni && ib) ? (int)ib[0].newLayout : -1;
                VLOG("guest diag: vkCmdPipelineBarrier inside render pass #%u (cb %p nm %u nb %u ni %u src 0x%x dst 0x%x img %d->%d)",
                     k, (void *)cb, nm, nb, ni, (unsigned)srcStage, (unsigned)dstStage, oldl, newl);
            }
        }
    }
    if (split_inpass_on) {
        int bad = (nb > 0) ||
                  (((srcStage | dstStage) & (VK_PIPELINE_STAGE_TRANSFER_BIT | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT |
                                            VK_PIPELINE_STAGE_HOST_BIT | VK_PIPELINE_STAGE_ALL_COMMANDS_BIT)) != 0);
        if (!bad && ni && ib) {
            for (uint32_t k = 0; k < ni; k++) if (ib[k].oldLayout != ib[k].newLayout) { bad = 1; break; }
        }
        if (bad) split_cut(cb, "vkCmdPipelineBarrier");
    }
    if (ni && ib && atomic_load_explicit(&bc_img_count, memory_order_acquire)) {
        pthread_mutex_lock(&bc_mu);
        for (uint32_t k = 0; k < ni; k++) {
            uint64_t h = (uint64_t)(uintptr_t)ib[k].image;
            for (unsigned i = 0; i < bc_nimg; i++) if (bc_imgs[i].h == h) {
                uint8_t st = ib[k].newLayout == VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL ? 1 : ib[k].newLayout == VK_IMAGE_LAYOUT_UNDEFINED ? 0 : 2;
                uint32_t m0 = ib[k].subresourceRange.baseMipLevel;
                uint32_t mc = ib[k].subresourceRange.levelCount == VK_REMAINING_MIP_LEVELS ? (uint32_t)bc_imgs[i].mip - m0 : ib[k].subresourceRange.levelCount;
                uint32_t l0 = ib[k].subresourceRange.baseArrayLayer;
                uint32_t lc = ib[k].subresourceRange.layerCount == VK_REMAINING_ARRAY_LAYERS ? bc_imgs[i].layers - l0 : ib[k].subresourceRange.layerCount;
                for (uint32_t l = l0; l < l0 + lc && l < BC_STATE_LAYERS; l++)
                    for (uint32_t m = m0; m < m0 + mc && m < BC_STATE_MIPS; m++) bc_imgs[i].state[l][m] = st;
                break;
            }
        }
        pthread_mutex_unlock(&bc_mu);
    }
    real_pipeline_barrier(cb, srcStage, dstStage, flags, nm, mb, nb, bb, ni, ib);
}
static PFN_vkCmdBlitImage real_blit_image;
static void guest_vkCmdBlitImage(VkCommandBuffer cb, VkImage src, VkImageLayout sl, VkImage dst, VkImageLayout dl, uint32_t n, const VkImageBlit *regs, VkFilter f) __attribute__((used));   // named only from the big-stack entry below
static void guest_vkCmdBlitImage(VkCommandBuffer cb, VkImage src, VkImageLayout sl, VkImage dst, VkImageLayout dl, uint32_t n, const VkImageBlit *regs, VkFilter f) {
    if (guest_dump_images() && n) { static _Atomic unsigned nb; if (atomic_fetch_add(&nb, 1) < 48) VLOG("guest blit: %u regions filter%d src[%d,%d..%d,%d]mip%uL%u dst[%d,%d..%d,%d]mip%uL%u", n, (int)f,
        regs[0].srcOffsets[0].x, regs[0].srcOffsets[0].y, regs[0].srcOffsets[1].x, regs[0].srcOffsets[1].y, regs[0].srcSubresource.mipLevel, regs[0].srcSubresource.baseArrayLayer,
        regs[0].dstOffsets[0].x, regs[0].dstOffsets[0].y, regs[0].dstOffsets[1].x, regs[0].dstOffsets[1].y, regs[0].dstSubresource.mipLevel, regs[0].dstSubresource.baseArrayLayer); }
    if (split_inpass_on) split_cut(cb, "vkCmdBlitImage");
    real_blit_image(cb, src, sl, dst, dl, n, regs, f);
}
GUEST_BIGSTACK(guest_vkCmdBlitImage)
static PFN_vkCmdCopyBufferToImage real_copy_buffer_image;
static void guest_vkCmdCopyBufferToImage(VkCommandBuffer cb, VkBuffer buf, VkImage dst, VkImageLayout dl, uint32_t n, const VkBufferImageCopy *regs) __attribute__((used));   // named only from the big-stack entry below
static void guest_vkCmdCopyBufferToImage(VkCommandBuffer cb, VkBuffer buf, VkImage dst, VkImageLayout dl, uint32_t n, const VkBufferImageCopy *regs) {
    if (diag_on > 0) {
        VkRenderPass active_rp = VK_NULL_HANDLE;
        if (diag_rp_get(cb, &active_rp)) {
            unsigned k = atomic_fetch_add(&in_rp_copies, 1) + 1;
            if (k <= 8 || k % 1024 == 0)
                VLOG("guest diag: vkCmdCopyBufferToImage inside render pass #%u (cb %p regions %u)", k, (void *)cb, n);
        }
        if (bc_img_unorm(dst)) {
            unsigned k = atomic_fetch_add(&diag_bc_shim_events, 1) + 1;
            if (k <= 8) VLOG("guest diag: BC upload decompress path #%u (dst %p regions %u)", k, (void *)(uintptr_t)dst, n);
        }
    }
    if (split_inpass_on) split_cut(cb, "vkCmdCopyBufferToImage");
    if (guest_dump_images()) { static _Atomic unsigned nc; unsigned k = atomic_fetch_add(&nc, 1); if (k < 320) for (uint32_t i = 0; i < n; i++) VLOG("guest upload %p: mip%u L%u+%u %ux%ux%u @%d,%d off0x%llx row%u h%u", (void *)dst,
        regs[i].imageSubresource.mipLevel, regs[i].imageSubresource.baseArrayLayer, regs[i].imageSubresource.layerCount, regs[i].imageExtent.width, regs[i].imageExtent.height, regs[i].imageExtent.depth,
        regs[i].imageOffset.x, regs[i].imageOffset.y, (unsigned long long)regs[i].bufferOffset, regs[i].bufferRowLength, regs[i].bufferImageHeight); }
    if (guest_dump_images() && n) {   // BC3 staging sanity: sample blocks through the guest's own mapping (never map/unmap its memory ourselves: unmapping it crashed the guest at its next staging write)
        static _Atomic unsigned nbc;
        int fmt = bc_img_format(dst);
        if ((fmt == VK_FORMAT_BC3_UNORM_BLOCK || fmt == VK_FORMAT_BC3_SRGB_BLOCK) && atomic_fetch_add(&nbc, 1) < 3) {
            uint32_t blocks = ((regs[0].imageExtent.width + 3) / 4) * ((regs[0].imageExtent.height + 3) / 4);
            for (uint32_t s = 0; s < 8; s++) {
                const uint8_t *b = bc_guest_ptr(buf, regs[0].bufferOffset + (uint64_t)(blocks * s / 8) * 16);
                if (b) VLOG("guest bc3 block %u/%u: a0=%u a1=%u c0=%02x%02x c1=%02x%02x idx=%02x%02x%02x%02x", s, 8, b[0], b[1], b[8], b[9], b[10], b[11], b[2], b[3], b[12], b[13]);
            }
        }
    }
    if (bc_img_unorm(dst)) {   // BC image made as UNORM: decompress this upload into our staging and copy that (the staging blocks above are sane; Turnip's BC sampling is not)
        if (bc_stage_copy(cb, buf, dst, dl, n, regs, bc_img_format(dst))) return;
        static int told; if (!told++) VRED("guest BC upload: could not decompress (staging untracked?): the BC bytes go to the UNORM image as-is");
    }
    real_copy_buffer_image(cb, buf, dst, dl, n, regs);
    bc_unorm_mips(cb, buf, dst, dl, n, regs);   // levels past 0 of a sampled UNORM texture are never uploaded by this guest: generate them from the level just copied
}
GUEST_BIGSTACK(guest_vkCmdCopyBufferToImage)
static PFN_vkCmdBeginRenderPass real_cmd_begin_rp;
static PFN_vkCmdEndRenderPass real_cmd_end_rp;
static PFN_vkCmdNextSubpass real_cmd_next_subpass;
static PFN_vkCmdCopyImage real_cmd_copy_image;
static PFN_vkCmdCopyImageToBuffer real_cmd_copy_image_to_buffer;
static PFN_vkCreateRenderPass real_create_render_pass;
static PFN_vkDestroyRenderPass real_destroy_render_pass;
static PFN_vkCmdCopyBuffer real_cmd_copy_buffer;
static PFN_vkCmdUpdateBuffer real_cmd_update_buffer;
static PFN_vkCmdFillBuffer real_cmd_fill_buffer;
static PFN_vkCmdClearColorImage real_cmd_clear_color_image;
static PFN_vkCmdClearDepthStencilImage real_cmd_clear_depth_image;
static PFN_vkCmdResolveImage real_cmd_resolve_image;
static PFN_vkCmdResetQueryPool real_cmd_reset_query_pool;
static PFN_vkCmdCopyQueryPoolResults real_cmd_copy_query_pool_results;
static PFN_vkCmdSetEvent real_cmd_set_event;
static PFN_vkCmdResetEvent real_cmd_reset_event;
static PFN_vkCmdDispatch real_cmd_dispatch;
static PFN_vkCmdDispatchIndirect real_cmd_dispatch_indirect;
static PFN_vkCmdDispatchBase real_cmd_dispatch_base;
static PFN_vkCmdDraw real_cmd_draw;
static PFN_vkCmdDrawIndexed real_cmd_draw_indexed;
static PFN_vkCmdDrawIndirect real_cmd_draw_indirect;
static PFN_vkCmdDrawIndexedIndirect real_cmd_draw_indexed_indirect;
static PFN_vkCmdClearAttachments real_cmd_clear_attachments;
static PFN_vkCmdExecuteCommands real_cmd_execute_commands;
static PFN_vkCmdBeginQuery real_cmd_begin_query;
static PFN_vkCmdEndQuery real_cmd_end_query;
static PFN_vkBeginCommandBuffer real_begin_cb;
static PFN_vkEndCommandBuffer real_end_cb;
static PFN_vkAllocateMemory real_alloc_mem;
static PFN_vkFlushMappedMemoryRanges real_flush_mem;

// Render-pass metadata for lazy resume twins (rp_mu is never held across a driver call).
enum { RP_TAB_N = 256, RP_MAX_ATT = 16, RP_MAX_SUB = 8, RP_MAX_REFS = 16, RP_MAX_PRES = 16 };
typedef struct {
    VkAttachmentDescription att[RP_MAX_ATT];
    VkSubpassDescription sub[RP_MAX_SUB];
    VkAttachmentReference in_ref[RP_MAX_SUB][RP_MAX_REFS];
    VkAttachmentReference col_ref[RP_MAX_SUB][RP_MAX_REFS];
    VkAttachmentReference res_ref[RP_MAX_SUB][RP_MAX_REFS];
    VkAttachmentReference depth_ref[RP_MAX_SUB];
    uint32_t pres[RP_MAX_SUB][RP_MAX_PRES];
    VkSubpassDependency *deps;
    uint32_t dep_count;
    VkRenderPassCreateInfo ci;
} rp_desc_copy_t;
typedef struct {
    uint64_t key;
    uint8_t state;                 // 0 empty, 1 live, 2 tombstone
    uint8_t split_ok, already_safe, needs_begin_twin;
    uint32_t subpassCount;
    VkDevice dev;
    VkRenderPass begin_twin, resume_twin;
    rp_desc_copy_t d;
} rp_meta_t;
static rp_meta_t rp_tab[RP_TAB_N];
static pthread_mutex_t rp_mu = PTHREAD_MUTEX_INITIALIZER;
static unsigned rp_slot(uint64_t k) { return (unsigned)((k * 11400714819323198485ull) >> 56) & (RP_TAB_N - 1); }
static rp_meta_t *rp_find_locked(uint64_t k) {
    if (!k) return NULL;
    unsigned i = rp_slot(k);
    for (unsigned n = 0; n < RP_TAB_N; n++, i = (i + 1) & (RP_TAB_N - 1)) {
        rp_meta_t *e = &rp_tab[i];
        if (e->state == 0) return NULL;
        if (e->state == 1 && e->key == k) return e;
    }
    return NULL;
}
static rp_meta_t *rp_get_locked(uint64_t k) {
    if (!k) return NULL;
    unsigned i = rp_slot(k), first_tomb = RP_TAB_N;
    for (unsigned n = 0; n < RP_TAB_N; n++, i = (i + 1) & (RP_TAB_N - 1)) {
        rp_meta_t *e = &rp_tab[i];
        if (e->state == 0) {
            unsigned dst = first_tomb != RP_TAB_N ? first_tomb : i;
            return &rp_tab[dst];
        }
        if (e->state == 2) { if (first_tomb == RP_TAB_N) first_tomb = i; continue; }
        if (e->key == k) return e;
    }
    return first_tomb != RP_TAB_N ? &rp_tab[first_tomb] : NULL;
}
static int rp_fmt_has_stencil(VkFormat f) {
    return f == VK_FORMAT_S8_UINT || f == VK_FORMAT_D16_UNORM_S8_UINT ||
           f == VK_FORMAT_D24_UNORM_S8_UINT || f == VK_FORMAT_D32_SFLOAT_S8_UINT;
}
static void rp_desc_set_ptrs(rp_desc_copy_t *d) {
    d->ci.sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO;
    d->ci.pNext = NULL;
    d->ci.pAttachments = d->att;
    d->ci.pSubpasses = d->sub;
    d->ci.pDependencies = d->deps;
    for (uint32_t i = 0; i < d->ci.subpassCount; i++) {
        VkSubpassDescription *s = &d->sub[i];
        int has_res = s->pResolveAttachments != NULL;
        int has_depth = s->pDepthStencilAttachment != NULL;
        s->pInputAttachments = s->inputAttachmentCount ? d->in_ref[i] : NULL;
        s->pColorAttachments = s->colorAttachmentCount ? d->col_ref[i] : NULL;
        s->pResolveAttachments = has_res ? d->res_ref[i] : NULL;
        s->pDepthStencilAttachment = has_depth ? &d->depth_ref[i] : NULL;
        s->pPreserveAttachments = s->preserveAttachmentCount ? d->pres[i] : NULL;
    }
}
static int rp_desc_copy_from_ci(rp_desc_copy_t *d, const VkRenderPassCreateInfo *ci) {
    memset(d, 0, sizeof *d);
    if (!ci || ci->attachmentCount > RP_MAX_ATT || ci->subpassCount > RP_MAX_SUB) return 0;
    d->ci = *ci;
    d->ci.pNext = NULL;
    for (uint32_t i = 0; i < ci->attachmentCount; i++) d->att[i] = ci->pAttachments[i];
    for (uint32_t i = 0; i < ci->subpassCount; i++) {
        const VkSubpassDescription *s = &ci->pSubpasses[i];
        if (s->inputAttachmentCount > RP_MAX_REFS || s->colorAttachmentCount > RP_MAX_REFS ||
            s->preserveAttachmentCount > RP_MAX_PRES) return 0;
        d->sub[i] = *s;
        if (s->inputAttachmentCount && s->pInputAttachments)
            memcpy(d->in_ref[i], s->pInputAttachments, s->inputAttachmentCount * sizeof(VkAttachmentReference));
        if (s->colorAttachmentCount && s->pColorAttachments)
            memcpy(d->col_ref[i], s->pColorAttachments, s->colorAttachmentCount * sizeof(VkAttachmentReference));
        if (s->pResolveAttachments && s->colorAttachmentCount)
            memcpy(d->res_ref[i], s->pResolveAttachments, s->colorAttachmentCount * sizeof(VkAttachmentReference));
        if (s->pDepthStencilAttachment) d->depth_ref[i] = *s->pDepthStencilAttachment;
        if (s->preserveAttachmentCount && s->pPreserveAttachments)
            memcpy(d->pres[i], s->pPreserveAttachments, s->preserveAttachmentCount * sizeof(uint32_t));
    }
    if (ci->dependencyCount) {
        d->deps = malloc(ci->dependencyCount * sizeof *d->deps);
        if (!d->deps) return 0;
        memcpy(d->deps, ci->pDependencies, ci->dependencyCount * sizeof *d->deps);
        d->dep_count = ci->dependencyCount;
    }
    rp_desc_set_ptrs(d);
    return 1;
}
static int rp_desc_snapshot(const rp_desc_copy_t *src, rp_desc_copy_t *dst) {
    *dst = *src;
    dst->deps = NULL;
    if (src->dep_count) {
        dst->deps = malloc(src->dep_count * sizeof *dst->deps);
        if (!dst->deps) return 0;
        memcpy(dst->deps, src->deps, src->dep_count * sizeof *dst->deps);
    }
    rp_desc_set_ptrs(dst);
    return 1;
}
static void rp_record(VkRenderPass rp, VkDevice dev, const VkRenderPassCreateInfo *ci) {
    if (!split_inpass_on || !rp || !ci) return;
    rp_desc_copy_t copy;
    int copied = rp_desc_copy_from_ci(&copy, ci);
    int split_ok = copied && ci->pNext == NULL && ci->subpassCount <= RP_MAX_SUB && ci->attachmentCount <= RP_MAX_ATT;
    int already_safe = split_ok, needs_begin = 0;
    if (split_ok) {
        for (uint32_t i = 0; i < ci->attachmentCount; i++) {
            const VkAttachmentDescription *a = &ci->pAttachments[i];
            if (a->finalLayout == VK_IMAGE_LAYOUT_UNDEFINED) split_ok = 0;
            if (a->loadOp != VK_ATTACHMENT_LOAD_OP_LOAD || a->storeOp != VK_ATTACHMENT_STORE_OP_STORE ||
                a->initialLayout != a->finalLayout) already_safe = 0;
            if (rp_fmt_has_stencil(a->format) &&
                (a->stencilLoadOp != VK_ATTACHMENT_LOAD_OP_LOAD || a->stencilStoreOp != VK_ATTACHMENT_STORE_OP_STORE))
                already_safe = 0;
            if (a->storeOp == VK_ATTACHMENT_STORE_OP_DONT_CARE || a->stencilStoreOp == VK_ATTACHMENT_STORE_OP_DONT_CARE)
                needs_begin = 1;
        }
    }
    if (!split_ok) { already_safe = 0; needs_begin = 0; }
    if (already_safe) needs_begin = 0;
    if (!split_ok && copied) { /* keep the copy for state, but no twins */ }
    VkDevice old_dev = dev; VkRenderPass old_b = VK_NULL_HANDLE, old_r = VK_NULL_HANDLE;
    VkSubpassDependency *old_deps = NULL;
    pthread_mutex_lock(&rp_mu);
    rp_meta_t *e = rp_get_locked((uint64_t)(uintptr_t)rp);
    if (!e) {
        pthread_mutex_unlock(&rp_mu);
        if (copied) free(copy.deps);
        return;
    }
    if (e->state == 1) {
        old_dev = e->dev; old_b = e->begin_twin; old_r = e->resume_twin; old_deps = e->d.deps;
    } else {
        memset(e, 0, sizeof *e);
    }
    e->key = (uint64_t)(uintptr_t)rp; e->state = 1; e->dev = dev;
    e->split_ok = (uint8_t)split_ok; e->already_safe = (uint8_t)already_safe; e->needs_begin_twin = (uint8_t)needs_begin;
    e->subpassCount = ci->subpassCount;
    e->begin_twin = needs_begin ? VK_NULL_HANDLE : rp;
    e->resume_twin = already_safe ? rp : VK_NULL_HANDLE;
    e->d = copy;
    pthread_mutex_unlock(&rp_mu);
    free(old_deps);
    if (real_destroy_render_pass) {
        if (old_b && old_b != rp) real_destroy_render_pass(old_dev, old_b, NULL);
        if (old_r && old_r != rp && old_r != old_b) real_destroy_render_pass(old_dev, old_r, NULL);
    }
}
static int rp_meta_flags(VkRenderPass rp, uint8_t *split_ok, uint8_t *already_safe, uint8_t *needs_begin, uint32_t *subpassCount) {
    int found = 0;
    if (split_ok) *split_ok = 0;
    if (already_safe) *already_safe = 0;
    if (needs_begin) *needs_begin = 0;
    if (subpassCount) *subpassCount = 0;
    if (!rp) return 0;
    pthread_mutex_lock(&rp_mu);
    rp_meta_t *e = rp_find_locked((uint64_t)(uintptr_t)rp);
    if (e && e->state == 1) {
        found = e->split_ok != 0;
        if (split_ok) *split_ok = e->split_ok;
        if (already_safe) *already_safe = e->already_safe;
        if (needs_begin) *needs_begin = e->needs_begin_twin;
        if (subpassCount) *subpassCount = e->subpassCount;
    }
    pthread_mutex_unlock(&rp_mu);
    return found;
}
static int rp_ensure_twins(VkRenderPass rp, int need_begin, int need_resume, VkRenderPass *out_begin, VkRenderPass *out_resume) {
    if (out_begin) *out_begin = VK_NULL_HANDLE;
    if (out_resume) *out_resume = VK_NULL_HANDLE;
    if (!rp || !real_create_render_pass) return 0;
    uint64_t key = (uint64_t)(uintptr_t)rp;
    VkDevice dev = VK_NULL_HANDLE;
    VkRenderPass have_b = VK_NULL_HANDLE, have_r = VK_NULL_HANDLE;
    int already_safe = 0, needs_begin = 0, split_ok = 0;
    rp_desc_copy_t snap; memset(&snap, 0, sizeof snap);
    pthread_mutex_lock(&rp_mu);
    rp_meta_t *e = rp_find_locked(key);
    if (!e || e->state != 1 || !e->split_ok) { pthread_mutex_unlock(&rp_mu); return 0; }
    dev = e->dev; split_ok = e->split_ok; already_safe = e->already_safe; needs_begin = e->needs_begin_twin;
    have_b = e->begin_twin; have_r = e->resume_twin;
    if (already_safe) {
        if (out_begin) *out_begin = rp;
        if (out_resume) *out_resume = rp;
        pthread_mutex_unlock(&rp_mu);
        return 1;
    }
    int need_b = need_begin && needs_begin;
    int need_r = need_resume;
    if ((!need_b || have_b) && (!need_r || have_r)) {
        if (out_begin) *out_begin = have_b ? have_b : rp;
        if (out_resume) *out_resume = have_r;
        pthread_mutex_unlock(&rp_mu);
        return 1;
    }
    if (!rp_desc_snapshot(&e->d, &snap)) { pthread_mutex_unlock(&rp_mu); return 0; }
    pthread_mutex_unlock(&rp_mu);

    VkRenderPass new_b = VK_NULL_HANDLE, new_r = VK_NULL_HANDLE;
    if (need_b && !have_b) {
        VkAttachmentDescription att[RP_MAX_ATT];
        for (uint32_t i = 0; i < snap.ci.attachmentCount; i++) {
            att[i] = snap.att[i];
            att[i].storeOp = VK_ATTACHMENT_STORE_OP_STORE;
            att[i].stencilStoreOp = VK_ATTACHMENT_STORE_OP_STORE;
        }
        VkRenderPassCreateInfo tci = snap.ci; tci.pAttachments = att;
        VkResult r = real_create_render_pass(dev, &tci, NULL, &new_b);
        if (r != VK_SUCCESS) new_b = VK_NULL_HANDLE;
    }
    if (need_r && !have_r) {
        VkAttachmentDescription att[RP_MAX_ATT];
        for (uint32_t i = 0; i < snap.ci.attachmentCount; i++) {
            att[i] = snap.att[i];
            att[i].loadOp = VK_ATTACHMENT_LOAD_OP_LOAD;
            att[i].stencilLoadOp = VK_ATTACHMENT_LOAD_OP_LOAD;
            att[i].storeOp = VK_ATTACHMENT_STORE_OP_STORE;
            att[i].stencilStoreOp = VK_ATTACHMENT_STORE_OP_STORE;
            att[i].initialLayout = snap.att[i].finalLayout;
            att[i].finalLayout = snap.att[i].finalLayout;
        }
        VkRenderPassCreateInfo tci = snap.ci; tci.pAttachments = att;
        VkResult r = real_create_render_pass(dev, &tci, NULL, &new_r);
        if (r != VK_SUCCESS) new_r = VK_NULL_HANDLE;
    }
    free(snap.deps);
    VkRenderPass dup_b = VK_NULL_HANDLE, dup_r = VK_NULL_HANDLE;
    pthread_mutex_lock(&rp_mu);
    e = rp_find_locked(key);
    if (e && e->state == 1) {
        if (new_b) {
            if (!e->begin_twin) { e->begin_twin = new_b; new_b = VK_NULL_HANDLE; }
            else dup_b = new_b;
        }
        if (new_r) {
            if (!e->resume_twin) { e->resume_twin = new_r; new_r = VK_NULL_HANDLE; }
            else dup_r = new_r;
        }
        if (out_begin) *out_begin = need_b ? e->begin_twin : (e->begin_twin ? e->begin_twin : rp);
        if (out_resume) *out_resume = e->resume_twin;
    } else {
        dup_b = new_b; dup_r = new_r;
    }
    pthread_mutex_unlock(&rp_mu);
    if (real_destroy_render_pass) {
        if (dup_b && dup_b != rp) real_destroy_render_pass(dev, dup_b, NULL);
        if (dup_r && dup_r != rp && dup_r != dup_b) real_destroy_render_pass(dev, dup_r, NULL);
    }
    int ok = split_ok;
    if (need_b && !(out_begin && *out_begin)) ok = 0;
    if (need_r && !(out_resume && *out_resume)) ok = 0;
    return ok;
}
static void call_end_rp(VkCommandBuffer cb) __attribute__((used));
static void call_end_rp(VkCommandBuffer cb) { if (real_cmd_end_rp) real_cmd_end_rp(cb); }
GUEST_BIGSTACK(call_end_rp)
static void split_cut(VkCommandBuffer cb, const char *why) {
    if (!split_inpass_on) return;
    uint8_t skip = 0, split_ok = 0, query_depth = 0, subpass = 0, subpass_count = 0;
    pthread_mutex_lock(&cb_mu);
    cb_rp_t *e = cb_find_locked((uint64_t)(uintptr_t)cb);
    if (!e || !e->active || e->cut) { pthread_mutex_unlock(&cb_mu); return; }
    split_ok = e->split_ok; query_depth = e->query_depth; subpass = e->subpass; subpass_count = e->subpassCount;
    if (!split_ok || query_depth > 0 || (subpass_count > 0 && subpass != (uint8_t)(subpass_count - 1))) skip = 1;
    else e->cut = 1;
    pthread_mutex_unlock(&cb_mu);
    if (skip) {
        unsigned k = atomic_fetch_add(&split_skips, 1) + 1;
        if (k <= 8) VRED("guest split: skipped before %s (cb %p split_ok %u query %u subpass %u/%u)", why, (void *)cb,
                         (unsigned)split_ok, (unsigned)query_depth, (unsigned)subpass, (unsigned)subpass_count);
        return;
    }
    ((void (*)(VkCommandBuffer))(uintptr_t)call_end_rp_bs)(cb);
    unsigned k = atomic_fetch_add(&split_cuts, 1) + 1;
    if (k <= 8 || k % 1024 == 0) VLOG("guest split: ended active render pass before %s (#%u cb %p)", why, k, (void *)cb);
}
static void resume_if_cut(VkCommandBuffer cb) {
    if (!split_inpass_on) return;
    VkRenderPass rp = VK_NULL_HANDLE, resume_rp = VK_NULL_HANDLE;
    VkFramebuffer fb = VK_NULL_HANDLE;
    VkRect2D area = {{0, 0}, {0, 0}};
    uint8_t subpass = 0, subpass_count = 0, sc[8];
    memset(sc, 0, sizeof sc);
    pthread_mutex_lock(&cb_mu);
    cb_rp_t *e = cb_find_locked((uint64_t)(uintptr_t)cb);
    if (!e || !e->active || !e->cut) { pthread_mutex_unlock(&cb_mu); return; }
    rp = e->rp; resume_rp = e->resume_rp; fb = e->fb; area = e->area;
    subpass = e->subpass; subpass_count = e->subpassCount;
    memcpy(sc, e->sc, sizeof sc);
    pthread_mutex_unlock(&cb_mu);
    if (resume_rp == VK_NULL_HANDLE) {
        VkRenderPass got = VK_NULL_HANDLE;
        if (!rp_ensure_twins(rp, 0, 1, NULL, &got) || !got) {
            unsigned k = atomic_fetch_add(&split_skips, 1) + 1;
            if (k <= 8) VRED("guest split: cannot build resume pass for cb %p rp %p", (void *)cb, (void *)(uintptr_t)rp);
            return;
        }
        resume_rp = got;
        pthread_mutex_lock(&cb_mu);
        cb_rp_t *e2 = cb_find_locked((uint64_t)(uintptr_t)cb);
        if (e2 && e2->active && e2->rp == rp) e2->resume_rp = got;
        pthread_mutex_unlock(&cb_mu);
    }
    VkRenderPassBeginInfo bi = {.sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO, .pNext = NULL,
        .renderPass = resume_rp, .framebuffer = fb, .renderArea = area, .clearValueCount = 0, .pClearValues = NULL};
    if (real_cmd_begin_rp) real_cmd_begin_rp(cb, &bi, (VkSubpassContents)sc[0]);
    if (real_cmd_next_subpass) for (uint8_t s = 1; s <= subpass && s < 8; s++) real_cmd_next_subpass(cb, (VkSubpassContents)sc[s]);
    pthread_mutex_lock(&cb_mu);
    cb_rp_t *e3 = cb_find_locked((uint64_t)(uintptr_t)cb);
    if (e3 && e3->active && e3->rp == rp) e3->cut = 0;
    pthread_mutex_unlock(&cb_mu);
    (void)subpass_count;
    unsigned k = atomic_fetch_add(&split_resumes, 1) + 1;
    if (k <= 4 || k % 1024 == 0) VLOG("guest split: resumed render pass (#%u cb %p rp %p)", k, (void *)cb, (void *)(uintptr_t)rp);
}
static VkResult guest_vkCreateRenderPass(VkDevice d, const VkRenderPassCreateInfo *ci, const VkAllocationCallbacks *a, VkRenderPass *out) __attribute__((used));
static VkResult guest_vkCreateRenderPass(VkDevice d, const VkRenderPassCreateInfo *ci, const VkAllocationCallbacks *a, VkRenderPass *out) {
    (void)a;
    VkResult r = real_create_render_pass(d, ci, NULL, out);
    if (r == VK_SUCCESS && out) {
        if (split_inpass_on) rp_record(*out, d, ci);
        if (diag_on > 0) diag_rp_record(*out, ci);
    }
    return r;
}
GUEST_BIGSTACK(guest_vkCreateRenderPass)
static void guest_vkDestroyRenderPass(VkDevice d, VkRenderPass rp, const VkAllocationCallbacks *a) __attribute__((used));
static void guest_vkDestroyRenderPass(VkDevice d, VkRenderPass rp, const VkAllocationCallbacks *a) {
    (void)a;
    if (rp && split_inpass_on) {
        VkDevice mdev = d; VkRenderPass bt = VK_NULL_HANDLE, rt = VK_NULL_HANDLE;
        VkSubpassDependency *deps = NULL;
        pthread_mutex_lock(&rp_mu);
        rp_meta_t *e = rp_find_locked((uint64_t)(uintptr_t)rp);
        if (e) {
            mdev = e->dev; bt = e->begin_twin; rt = e->resume_twin; deps = e->d.deps;
            e->begin_twin = e->resume_twin = VK_NULL_HANDLE;
            e->d.deps = NULL; e->d.dep_count = 0; e->state = 2;
        }
        pthread_mutex_unlock(&rp_mu);
        free(deps);
        if (real_destroy_render_pass) {
            if (bt && bt != rp) real_destroy_render_pass(mdev, bt, NULL);
            if (rt && rt != rp && rt != bt) real_destroy_render_pass(mdev, rt, NULL);
        }
    }
    if (real_destroy_render_pass) real_destroy_render_pass(d, rp, NULL);
}
GUEST_BIGSTACK(guest_vkDestroyRenderPass)
static void guest_vkCmdBeginRenderPass(VkCommandBuffer cb, const VkRenderPassBeginInfo *bi, VkSubpassContents sc) __attribute__((used));
static void guest_vkCmdBeginRenderPass(VkCommandBuffer cb, const VkRenderPassBeginInfo *bi, VkSubpassContents sc) {
    if (diag_on > 0) diag_rp_set(cb, 1, bi ? bi->renderPass : VK_NULL_HANDLE);
    if (split_inpass_on && bi) {
        uint8_t split_ok = 0, already_safe = 0, needs_begin = 0; uint32_t sub_count = 0;
        int have_meta = rp_meta_flags(bi->renderPass, &split_ok, &already_safe, &needs_begin, &sub_count);
        if (!have_meta || bi->pNext != NULL) split_ok = 0;
        VkRenderPass begin_rp = bi->renderPass, resume_rp = VK_NULL_HANDLE;
        if (split_ok) {
            if (already_safe) {
                begin_rp = bi->renderPass; resume_rp = bi->renderPass;
            } else if (needs_begin) {
                if (!rp_ensure_twins(bi->renderPass, 1, 0, &begin_rp, NULL) || !begin_rp) {
                    begin_rp = bi->renderPass; split_ok = 0;
                } else resume_rp = VK_NULL_HANDLE;
            } else begin_rp = bi->renderPass;
        }
        pthread_mutex_lock(&cb_mu);
        cb_rp_t *e = cb_get_locked((uint64_t)(uintptr_t)cb);
        if (e) {
            cb_clear_pass_locked(e);
            e->active = 1; e->cut = 0; e->split_ok = split_ok;
            e->subpass = 0; e->subpassCount = (uint8_t)(sub_count > 255 ? 255 : sub_count);
            e->sc[0] = (uint8_t)sc;
            e->rp = bi->renderPass; e->begin_rp = begin_rp; e->resume_rp = resume_rp;
            e->fb = bi->framebuffer; e->area = bi->renderArea;
        } else split_ok = 0;
        pthread_mutex_unlock(&cb_mu);
        if (split_ok && begin_rp && begin_rp != bi->renderPass) {
            VkRenderPassBeginInfo bi2 = *bi; bi2.renderPass = begin_rp;
            real_cmd_begin_rp(cb, &bi2, sc);
        } else real_cmd_begin_rp(cb, bi, sc);
        return;
    }
    real_cmd_begin_rp(cb, bi, sc);
}
GUEST_BIGSTACK(guest_vkCmdBeginRenderPass)
static void guest_vkCmdEndRenderPass(VkCommandBuffer cb) __attribute__((used));
static void guest_vkCmdEndRenderPass(VkCommandBuffer cb) {
    if (diag_on > 0) diag_rp_set(cb, 0, VK_NULL_HANDLE);
    if (split_inpass_on) {
        int was_cut = 0;
        pthread_mutex_lock(&cb_mu);
        cb_rp_t *e = cb_find_locked((uint64_t)(uintptr_t)cb);
        if (e) { was_cut = (e->active && e->cut); e->active = 0; e->cut = 0; e->query_depth = 0; }
        pthread_mutex_unlock(&cb_mu);
        if (was_cut) return;
    }
    real_cmd_end_rp(cb);
}
GUEST_BIGSTACK(guest_vkCmdEndRenderPass)
static void guest_vkCmdCopyImage(VkCommandBuffer cb, VkImage src, VkImageLayout sl, VkImage dst, VkImageLayout dl, uint32_t n, const VkImageCopy *regs) __attribute__((used));
static void guest_vkCmdCopyImage(VkCommandBuffer cb, VkImage src, VkImageLayout sl, VkImage dst, VkImageLayout dl, uint32_t n, const VkImageCopy *regs) {
    if (diag_on > 0) {
        VkRenderPass active_rp = VK_NULL_HANDLE;
        if (diag_rp_get(cb, &active_rp)) {
            unsigned k = atomic_fetch_add(&in_rp_copies, 1) + 1;
            if (k <= 8 || k % 1024 == 0)
                VLOG("guest diag: vkCmdCopyImage inside render pass #%u (cb %p regions %u)", k, (void *)cb, n);
            unsigned dk = atomic_fetch_add(&diag_copy_img_details, 1) + 1;
            if (dk <= 8) {
                diag_rp_info_t rpi; memset(&rpi, 0, sizeof rpi); int have_rp = 0;
                diag_img_t si, di; memset(&si, 0, sizeof si); memset(&di, 0, sizeof di); int have_s = 0, have_d = 0;
                pthread_mutex_lock(&diag_mu);
                if (active_rp) {
                    for (unsigned r = 0; r < diag_rp_info_n; r++)
                        if (diag_rp_info[r].rp == active_rp) { rpi = diag_rp_info[r]; have_rp = 1; break; }
                }
                have_s = diag_img_get_locked(src, &si);
                have_d = diag_img_get_locked(dst, &di);
                pthread_mutex_unlock(&diag_mu);
                VLOG("guest diag: in-pass copy #%u cb %p rp %p subpasses %u att %u src %p fmt %d tiling %d %ux%u mips %u usage 0x%x layout %d dst %p fmt %d tiling %d %ux%u mips %u usage 0x%x layout %d regions %u",
                     dk, (void *)cb, (void *)(uintptr_t)active_rp, have_rp ? rpi.subpassCount : 0u, have_rp ? rpi.natt : 0u,
                     (void *)(uintptr_t)src, have_s ? (int)si.fmt : -1, have_s ? (int)si.tiling : -1,
                     have_s ? si.width : 0u, have_s ? si.height : 0u, have_s ? si.mipLevels : 0u,
                     have_s ? si.usage : 0u, (int)sl,
                     (void *)(uintptr_t)dst, have_d ? (int)di.fmt : -1, have_d ? (int)di.tiling : -1,
                     have_d ? di.width : 0u, have_d ? di.height : 0u, have_d ? di.mipLevels : 0u,
                     have_d ? di.usage : 0u, (int)dl, n);
                if (have_rp) for (uint32_t a = 0; a < rpi.natt; a++)
                    VLOG("guest diag:   rp att[%u] fmt %d samples %d load %d store %d init %d final %d", a,
                         (int)rpi.att[a].fmt, (int)rpi.att[a].samples, (int)rpi.att[a].loadOp, (int)rpi.att[a].storeOp,
                         (int)rpi.att[a].initialLayout, (int)rpi.att[a].finalLayout);
            }
        }
    }
    if (split_inpass_on) split_cut(cb, "vkCmdCopyImage");
    int src_bc = bc_img_unorm(src), dst_bc = bc_img_unorm(dst);
    if (src_bc || dst_bc) {
        static _Atomic unsigned nbc;
        unsigned k = atomic_fetch_add(&nbc, 1) + 1;
        if (k <= 8) VRED("guest diag: vkCmdCopyImage touches BC-replaced image (src_bc=%d dst_bc=%d regions %u)", src_bc, dst_bc, n);
    }
    real_cmd_copy_image(cb, src, sl, dst, dl, n, regs);
}
GUEST_BIGSTACK(guest_vkCmdCopyImage)
static void guest_vkCmdCopyImageToBuffer(VkCommandBuffer cb, VkImage src, VkImageLayout lay, VkBuffer dst, uint32_t n, const VkBufferImageCopy *regs) __attribute__((used));
static void guest_vkCmdCopyImageToBuffer(VkCommandBuffer cb, VkImage src, VkImageLayout lay, VkBuffer dst, uint32_t n, const VkBufferImageCopy *regs) {
    if (diag_on > 0) {
        VkRenderPass active_rp = VK_NULL_HANDLE;
        if (diag_rp_get(cb, &active_rp)) {
            unsigned k = atomic_fetch_add(&in_rp_copies, 1) + 1;
            if (k <= 8 || k % 1024 == 0)
                VLOG("guest diag: vkCmdCopyImageToBuffer inside render pass #%u (cb %p regions %u)", k, (void *)cb, n);
        }
    }
    if (split_inpass_on) split_cut(cb, "vkCmdCopyImageToBuffer");
    real_cmd_copy_image_to_buffer(cb, src, lay, dst, n, regs);
}
GUEST_BIGSTACK(guest_vkCmdCopyImageToBuffer)
// Split/resume command wrappers. Every wrapper except guest_vkCmdPipelineBarrier has <= 8 integer arguments and runs on the big stack.
static void guest_vkCmdCopyBuffer(VkCommandBuffer cb, VkBuffer src, VkBuffer dst, uint32_t n, const VkBufferCopy *regs) __attribute__((used));
static void guest_vkCmdCopyBuffer(VkCommandBuffer cb, VkBuffer src, VkBuffer dst, uint32_t n, const VkBufferCopy *regs) {
    if (diag_on > 0 && diag_rp_get(cb, NULL)) {
        unsigned k = atomic_fetch_add(&in_rp_buf_cmds, 1) + 1;
        if (k <= 8 || k % 1024 == 0) VLOG("guest diag: vkCmdCopyBuffer inside render pass #%u (cb %p regions %u)", k, (void *)cb, n);
    }
    if (split_inpass_on) split_cut(cb, "vkCmdCopyBuffer");
    real_cmd_copy_buffer(cb, src, dst, n, regs);
}
GUEST_BIGSTACK(guest_vkCmdCopyBuffer)
static void guest_vkCmdUpdateBuffer(VkCommandBuffer cb, VkBuffer dst, VkDeviceSize off, VkDeviceSize size, const void *data) __attribute__((used));
static void guest_vkCmdUpdateBuffer(VkCommandBuffer cb, VkBuffer dst, VkDeviceSize off, VkDeviceSize size, const void *data) {
    if (diag_on > 0 && diag_rp_get(cb, NULL)) {
        unsigned k = atomic_fetch_add(&in_rp_buf_cmds, 1) + 1;
        if (k <= 8 || k % 1024 == 0)
            VLOG("guest diag: vkCmdUpdateBuffer inside render pass #%u (cb %p off %llu size %llu)", k, (void *)cb,
                 (unsigned long long)off, (unsigned long long)size);
    }
    if (split_inpass_on) split_cut(cb, "vkCmdUpdateBuffer");
    real_cmd_update_buffer(cb, dst, off, size, data);
}
GUEST_BIGSTACK(guest_vkCmdUpdateBuffer)
static void guest_vkCmdFillBuffer(VkCommandBuffer cb, VkBuffer dst, VkDeviceSize off, VkDeviceSize size, uint32_t value) __attribute__((used));
static void guest_vkCmdFillBuffer(VkCommandBuffer cb, VkBuffer dst, VkDeviceSize off, VkDeviceSize size, uint32_t value) {
    if (diag_on > 0 && diag_rp_get(cb, NULL)) {
        unsigned k = atomic_fetch_add(&in_rp_buf_cmds, 1) + 1;
        if (k <= 8 || k % 1024 == 0)
            VLOG("guest diag: vkCmdFillBuffer inside render pass #%u (cb %p off %llu size %llu)", k, (void *)cb,
                 (unsigned long long)off, (unsigned long long)size);
    }
    if (split_inpass_on) split_cut(cb, "vkCmdFillBuffer");
    real_cmd_fill_buffer(cb, dst, off, size, value);
}
GUEST_BIGSTACK(guest_vkCmdFillBuffer)
static void guest_vkCmdClearColorImage(VkCommandBuffer cb, VkImage img, VkImageLayout layout, const VkClearColorValue *color, uint32_t n, const VkImageSubresourceRange *ranges) __attribute__((used));
static void guest_vkCmdClearColorImage(VkCommandBuffer cb, VkImage img, VkImageLayout layout, const VkClearColorValue *color, uint32_t n, const VkImageSubresourceRange *ranges) {
    if (split_inpass_on) split_cut(cb, "vkCmdClearColorImage");
    real_cmd_clear_color_image(cb, img, layout, color, n, ranges);
}
GUEST_BIGSTACK(guest_vkCmdClearColorImage)
static void guest_vkCmdClearDepthStencilImage(VkCommandBuffer cb, VkImage img, VkImageLayout layout, const VkClearDepthStencilValue *val, uint32_t n, const VkImageSubresourceRange *ranges) __attribute__((used));
static void guest_vkCmdClearDepthStencilImage(VkCommandBuffer cb, VkImage img, VkImageLayout layout, const VkClearDepthStencilValue *val, uint32_t n, const VkImageSubresourceRange *ranges) {
    if (split_inpass_on) split_cut(cb, "vkCmdClearDepthStencilImage");
    real_cmd_clear_depth_image(cb, img, layout, val, n, ranges);
}
GUEST_BIGSTACK(guest_vkCmdClearDepthStencilImage)
static void guest_vkCmdResolveImage(VkCommandBuffer cb, VkImage src, VkImageLayout sl, VkImage dst, VkImageLayout dl, uint32_t n, const VkImageResolve *regs) __attribute__((used));
static void guest_vkCmdResolveImage(VkCommandBuffer cb, VkImage src, VkImageLayout sl, VkImage dst, VkImageLayout dl, uint32_t n, const VkImageResolve *regs) {
    if (split_inpass_on) split_cut(cb, "vkCmdResolveImage");
    real_cmd_resolve_image(cb, src, sl, dst, dl, n, regs);
}
GUEST_BIGSTACK(guest_vkCmdResolveImage)
static void guest_vkCmdResetQueryPool(VkCommandBuffer cb, VkQueryPool q, uint32_t first, uint32_t n) __attribute__((used));
static void guest_vkCmdResetQueryPool(VkCommandBuffer cb, VkQueryPool q, uint32_t first, uint32_t n) {
    if (split_inpass_on) split_cut(cb, "vkCmdResetQueryPool");
    real_cmd_reset_query_pool(cb, q, first, n);
}
GUEST_BIGSTACK(guest_vkCmdResetQueryPool)
static void guest_vkCmdCopyQueryPoolResults(VkCommandBuffer cb, VkQueryPool q, uint32_t first, uint32_t n, VkBuffer dst, VkDeviceSize off, VkDeviceSize stride, VkQueryResultFlags flags) __attribute__((used));
static void guest_vkCmdCopyQueryPoolResults(VkCommandBuffer cb, VkQueryPool q, uint32_t first, uint32_t n, VkBuffer dst, VkDeviceSize off, VkDeviceSize stride, VkQueryResultFlags flags) {
    if (split_inpass_on) split_cut(cb, "vkCmdCopyQueryPoolResults");
    real_cmd_copy_query_pool_results(cb, q, first, n, dst, off, stride, flags);
}
GUEST_BIGSTACK(guest_vkCmdCopyQueryPoolResults)
static void guest_vkCmdSetEvent(VkCommandBuffer cb, VkEvent ev, VkPipelineStageFlags stages) __attribute__((used));
static void guest_vkCmdSetEvent(VkCommandBuffer cb, VkEvent ev, VkPipelineStageFlags stages) {
    if (split_inpass_on) split_cut(cb, "vkCmdSetEvent");
    real_cmd_set_event(cb, ev, stages);
}
GUEST_BIGSTACK(guest_vkCmdSetEvent)
static void guest_vkCmdResetEvent(VkCommandBuffer cb, VkEvent ev, VkPipelineStageFlags stages) __attribute__((used));
static void guest_vkCmdResetEvent(VkCommandBuffer cb, VkEvent ev, VkPipelineStageFlags stages) {
    if (split_inpass_on) split_cut(cb, "vkCmdResetEvent");
    real_cmd_reset_event(cb, ev, stages);
}
GUEST_BIGSTACK(guest_vkCmdResetEvent)
static void guest_vkCmdDispatch(VkCommandBuffer cb, uint32_t x, uint32_t y, uint32_t z) __attribute__((used));
static void guest_vkCmdDispatch(VkCommandBuffer cb, uint32_t x, uint32_t y, uint32_t z) {
    if (split_inpass_on) split_cut(cb, "vkCmdDispatch");
    real_cmd_dispatch(cb, x, y, z);
}
GUEST_BIGSTACK(guest_vkCmdDispatch)
static void guest_vkCmdDispatchIndirect(VkCommandBuffer cb, VkBuffer buf, VkDeviceSize off) __attribute__((used));
static void guest_vkCmdDispatchIndirect(VkCommandBuffer cb, VkBuffer buf, VkDeviceSize off) {
    if (split_inpass_on) split_cut(cb, "vkCmdDispatchIndirect");
    real_cmd_dispatch_indirect(cb, buf, off);
}
GUEST_BIGSTACK(guest_vkCmdDispatchIndirect)
static void guest_vkCmdDispatchBase(VkCommandBuffer cb, uint32_t bx, uint32_t by, uint32_t bz, uint32_t gx, uint32_t gy, uint32_t gz) __attribute__((used));
static void guest_vkCmdDispatchBase(VkCommandBuffer cb, uint32_t bx, uint32_t by, uint32_t bz, uint32_t gx, uint32_t gy, uint32_t gz) {
    if (split_inpass_on) split_cut(cb, "vkCmdDispatchBase");
    real_cmd_dispatch_base(cb, bx, by, bz, gx, gy, gz);
}
GUEST_BIGSTACK(guest_vkCmdDispatchBase)
static void guest_vkCmdDraw(VkCommandBuffer cb, uint32_t count, uint32_t inst, uint32_t first, uint32_t first_inst) __attribute__((used));
static void guest_vkCmdDraw(VkCommandBuffer cb, uint32_t count, uint32_t inst, uint32_t first, uint32_t first_inst) {
    if (split_inpass_on) resume_if_cut(cb);
    real_cmd_draw(cb, count, inst, first, first_inst);
}
GUEST_BIGSTACK(guest_vkCmdDraw)
static void guest_vkCmdDrawIndexed(VkCommandBuffer cb, uint32_t count, uint32_t inst, uint32_t first, int32_t voff, uint32_t first_inst) __attribute__((used));
static void guest_vkCmdDrawIndexed(VkCommandBuffer cb, uint32_t count, uint32_t inst, uint32_t first, int32_t voff, uint32_t first_inst) {
    if (split_inpass_on) resume_if_cut(cb);
    real_cmd_draw_indexed(cb, count, inst, first, voff, first_inst);
}
GUEST_BIGSTACK(guest_vkCmdDrawIndexed)
static void guest_vkCmdDrawIndirect(VkCommandBuffer cb, VkBuffer buf, VkDeviceSize off, uint32_t count, uint32_t stride) __attribute__((used));
static void guest_vkCmdDrawIndirect(VkCommandBuffer cb, VkBuffer buf, VkDeviceSize off, uint32_t count, uint32_t stride) {
    if (split_inpass_on) resume_if_cut(cb);
    real_cmd_draw_indirect(cb, buf, off, count, stride);
}
GUEST_BIGSTACK(guest_vkCmdDrawIndirect)
static void guest_vkCmdDrawIndexedIndirect(VkCommandBuffer cb, VkBuffer buf, VkDeviceSize off, uint32_t count, uint32_t stride) __attribute__((used));
static void guest_vkCmdDrawIndexedIndirect(VkCommandBuffer cb, VkBuffer buf, VkDeviceSize off, uint32_t count, uint32_t stride) {
    if (split_inpass_on) resume_if_cut(cb);
    real_cmd_draw_indexed_indirect(cb, buf, off, count, stride);
}
GUEST_BIGSTACK(guest_vkCmdDrawIndexedIndirect)
static void guest_vkCmdClearAttachments(VkCommandBuffer cb, uint32_t n, const VkClearAttachment *atts, uint32_t nr, const VkClearRect *rects) __attribute__((used));
static void guest_vkCmdClearAttachments(VkCommandBuffer cb, uint32_t n, const VkClearAttachment *atts, uint32_t nr, const VkClearRect *rects) {
    if (split_inpass_on) resume_if_cut(cb);
    real_cmd_clear_attachments(cb, n, atts, nr, rects);
}
GUEST_BIGSTACK(guest_vkCmdClearAttachments)
static void guest_vkCmdExecuteCommands(VkCommandBuffer cb, uint32_t n, const VkCommandBuffer *cbs) __attribute__((used));
static void guest_vkCmdExecuteCommands(VkCommandBuffer cb, uint32_t n, const VkCommandBuffer *cbs) {
    if (split_inpass_on) resume_if_cut(cb);
    real_cmd_execute_commands(cb, n, cbs);
}
GUEST_BIGSTACK(guest_vkCmdExecuteCommands)
static void guest_vkCmdNextSubpass(VkCommandBuffer cb, VkSubpassContents contents) __attribute__((used));
static void guest_vkCmdNextSubpass(VkCommandBuffer cb, VkSubpassContents contents) {
    if (split_inpass_on) resume_if_cut(cb);
    if (real_cmd_next_subpass) real_cmd_next_subpass(cb, contents);
    if (split_inpass_on) {
        pthread_mutex_lock(&cb_mu);
        cb_rp_t *e = cb_find_locked((uint64_t)(uintptr_t)cb);
        if (e && e->active) {
            if (e->subpass + 1 < 8) e->sc[e->subpass + 1] = (uint8_t)contents;
            if (e->subpass < 255) e->subpass++;
        }
        pthread_mutex_unlock(&cb_mu);
    }
}
GUEST_BIGSTACK(guest_vkCmdNextSubpass)
static void guest_vkCmdBeginQuery(VkCommandBuffer cb, VkQueryPool q, uint32_t i, VkQueryControlFlags flags) __attribute__((used));
static void guest_vkCmdBeginQuery(VkCommandBuffer cb, VkQueryPool q, uint32_t i, VkQueryControlFlags flags) {
    if (split_inpass_on) resume_if_cut(cb);
    real_cmd_begin_query(cb, q, i, flags);
    if (split_inpass_on) {
        pthread_mutex_lock(&cb_mu);
        cb_rp_t *e = cb_find_locked((uint64_t)(uintptr_t)cb);
        if (e && e->active && e->query_depth < 255) e->query_depth++;
        pthread_mutex_unlock(&cb_mu);
    }
}
GUEST_BIGSTACK(guest_vkCmdBeginQuery)
static void guest_vkCmdEndQuery(VkCommandBuffer cb, VkQueryPool q, uint32_t i) __attribute__((used));
static void guest_vkCmdEndQuery(VkCommandBuffer cb, VkQueryPool q, uint32_t i) {
    if (split_inpass_on) resume_if_cut(cb);
    real_cmd_end_query(cb, q, i);
    if (split_inpass_on) {
        pthread_mutex_lock(&cb_mu);
        cb_rp_t *e = cb_find_locked((uint64_t)(uintptr_t)cb);
        if (e && e->query_depth > 0) e->query_depth--;
        pthread_mutex_unlock(&cb_mu);
    }
}
GUEST_BIGSTACK(guest_vkCmdEndQuery)
static VkResult guest_vkBeginCommandBuffer(VkCommandBuffer cb, const VkCommandBufferBeginInfo *bi) __attribute__((used));
static VkResult guest_vkBeginCommandBuffer(VkCommandBuffer cb, const VkCommandBufferBeginInfo *bi) {
    if (split_inpass_on) {
        pthread_mutex_lock(&cb_mu);
        cb_rp_t *e = cb_find_locked((uint64_t)(uintptr_t)cb);
        if (e) { cb_clear_pass_locked(e); e->subpass = 0; e->subpassCount = 0; }
        pthread_mutex_unlock(&cb_mu);
    }
    if (diag_on > 0) diag_rp_set(cb, 0, VK_NULL_HANDLE);
    return real_begin_cb ? real_begin_cb(cb, bi) : VK_ERROR_INITIALIZATION_FAILED;
}
GUEST_BIGSTACK(guest_vkBeginCommandBuffer)
static VkResult guest_vkEndCommandBuffer(VkCommandBuffer cb) __attribute__((used));
static VkResult guest_vkEndCommandBuffer(VkCommandBuffer cb) {
    if (split_inpass_on) {
        pthread_mutex_lock(&cb_mu);
        cb_rp_t *e = cb_find_locked((uint64_t)(uintptr_t)cb);
        if (e) { cb_clear_pass_locked(e); e->subpass = 0; e->subpassCount = 0; }
        pthread_mutex_unlock(&cb_mu);
    }
    if (diag_on > 0) diag_rp_set(cb, 0, VK_NULL_HANDLE);
    return real_end_cb ? real_end_cb(cb) : VK_ERROR_INITIALIZATION_FAILED;
}
GUEST_BIGSTACK(guest_vkEndCommandBuffer)
static VkResult guest_vkResetCommandBuffer(VkCommandBuffer cb, VkCommandBufferResetFlags flags) __attribute__((used));
static VkResult guest_vkResetCommandBuffer(VkCommandBuffer cb, VkCommandBufferResetFlags flags) {
    if (split_inpass_on) {
        pthread_mutex_lock(&cb_mu);
        cb_rp_t *e = cb_find_locked((uint64_t)(uintptr_t)cb);
        if (e) { cb_clear_pass_locked(e); e->subpass = 0; e->subpassCount = 0; }
        pthread_mutex_unlock(&cb_mu);
    }
    if (diag_on > 0) diag_rp_set(cb, 0, VK_NULL_HANDLE);
    return tr_reset_cb ? tr_reset_cb(cb, flags) : VK_ERROR_INITIALIZATION_FAILED;
}
GUEST_BIGSTACK(guest_vkResetCommandBuffer)
static VkResult guest_vkAllocateMemory(VkDevice d, const VkMemoryAllocateInfo *ai, const VkAllocationCallbacks *a, VkDeviceMemory *out) __attribute__((used));
static VkResult guest_vkAllocateMemory(VkDevice d, const VkMemoryAllocateInfo *ai, const VkAllocationCallbacks *a, VkDeviceMemory *out) {
    (void)a;
    VkResult r = real_alloc_mem(d, ai, NULL, out);
    if (r == VK_SUCCESS && diag_on > 0 && ai) {
        uint32_t idx = ai->memoryTypeIndex;
        int first = 0;
        if (idx < 32) {
            uint32_t mask = 1u << idx;
            first = (atomic_fetch_or(&diag_seen_mem_types, mask) & mask) == 0;
        }
        if (first) {
            VkPhysicalDeviceMemoryProperties mp; memset(&mp, 0, sizeof mp);
            if (diag_get_mem_props && last_physical) diag_get_mem_props(last_physical, &mp);
            VkMemoryPropertyFlags fl = idx < mp.memoryTypeCount ? mp.memoryTypes[idx].propertyFlags : 0;
            VLOG("guest diag: memoryType %u flags 0x%x HOST_VISIBLE=%d HOST_COHERENT=%d DEVICE_LOCAL=%d", idx, (unsigned)fl,
                 (fl & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT) != 0,
                 (fl & VK_MEMORY_PROPERTY_HOST_COHERENT_BIT) != 0,
                 (fl & VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT) != 0);
        }
    }
    return r;
}
GUEST_BIGSTACK(guest_vkAllocateMemory)
static VkResult guest_vkFlushMappedMemoryRanges(VkDevice d, uint32_t n, const VkMappedMemoryRange *ranges) __attribute__((used));
static VkResult guest_vkFlushMappedMemoryRanges(VkDevice d, uint32_t n, const VkMappedMemoryRange *ranges) {
    unsigned k = atomic_fetch_add(&diag_flushes, 1) + 1;
    if (k == 1 || k % 1024 == 0) VLOG("guest diag: vkFlushMappedMemoryRanges #%u (%u ranges)", k, n);
    return real_flush_mem ? real_flush_mem(d, n, ranges) : VK_SUCCESS;
}
GUEST_BIGSTACK(guest_vkFlushMappedMemoryRanges)
static void load_noalloc(void) {
    tr_create_pool = (PFN_vkCreateCommandPool)dlsym(loader, "vkCreateCommandPool"); tr_destroy_pool = (PFN_vkDestroyCommandPool)dlsym(loader, "vkDestroyCommandPool");
    tr_reset_pool = (PFN_vkResetCommandPool)dlsym(loader, "vkResetCommandPool"); tr_alloc_cbs = (PFN_vkAllocateCommandBuffers)dlsym(loader, "vkAllocateCommandBuffers");
    tr_free_cbs = (PFN_vkFreeCommandBuffers)dlsym(loader, "vkFreeCommandBuffers"); tr_reset_cb = (PFN_vkResetCommandBuffer)dlsym(loader, "vkResetCommandBuffer");
    na_real_vkCreateImage = (na_create_fn)dlsym(loader, "vkCreateImage");
    na_real_vkDestroyImage = (na_destroy_fn)dlsym(loader, "vkDestroyImage");
    na_real_vkDestroyBuffer = (na_destroy_fn)dlsym(loader, "vkDestroyBuffer");
    na_real_vkFreeMemory = (na_destroy_fn)dlsym(loader, "vkFreeMemory");
    na_real_vkCreateImageView = (na_create_fn)dlsym(loader, "vkCreateImageView");
    na_real_vkCreateSampler = (na_create_fn)dlsym(loader, "vkCreateSampler");
    real_pipeline_barrier = (PFN_vkCmdPipelineBarrier)dlsym(loader, "vkCmdPipelineBarrier");
    real_blit_image = (PFN_vkCmdBlitImage)dlsym(loader, "vkCmdBlitImage");
    real_copy_buffer_image = (PFN_vkCmdCopyBufferToImage)dlsym(loader, "vkCmdCopyBufferToImage");
    real_cmd_begin_rp = (PFN_vkCmdBeginRenderPass)dlsym(loader, "vkCmdBeginRenderPass");
    real_cmd_end_rp = (PFN_vkCmdEndRenderPass)dlsym(loader, "vkCmdEndRenderPass");
    real_cmd_copy_image = (PFN_vkCmdCopyImage)dlsym(loader, "vkCmdCopyImage");
    real_cmd_copy_image_to_buffer = (PFN_vkCmdCopyImageToBuffer)dlsym(loader, "vkCmdCopyImageToBuffer");
    real_destroy_shader_module = (PFN_vkDestroyShaderModule)dlsym(loader, "vkDestroyShaderModule");
    real_create_render_pass = (PFN_vkCreateRenderPass)dlsym(loader, "vkCreateRenderPass");
    real_destroy_render_pass = (PFN_vkDestroyRenderPass)dlsym(loader, "vkDestroyRenderPass");
    real_cmd_next_subpass = (PFN_vkCmdNextSubpass)dlsym(loader, "vkCmdNextSubpass");
    real_cmd_copy_buffer = (PFN_vkCmdCopyBuffer)dlsym(loader, "vkCmdCopyBuffer");
    real_cmd_update_buffer = (PFN_vkCmdUpdateBuffer)dlsym(loader, "vkCmdUpdateBuffer");
    real_cmd_fill_buffer = (PFN_vkCmdFillBuffer)dlsym(loader, "vkCmdFillBuffer");
    real_cmd_clear_color_image = (PFN_vkCmdClearColorImage)dlsym(loader, "vkCmdClearColorImage");
    real_cmd_clear_depth_image = (PFN_vkCmdClearDepthStencilImage)dlsym(loader, "vkCmdClearDepthStencilImage");
    real_cmd_resolve_image = (PFN_vkCmdResolveImage)dlsym(loader, "vkCmdResolveImage");
    real_cmd_reset_query_pool = (PFN_vkCmdResetQueryPool)dlsym(loader, "vkCmdResetQueryPool");
    real_cmd_copy_query_pool_results = (PFN_vkCmdCopyQueryPoolResults)dlsym(loader, "vkCmdCopyQueryPoolResults");
    real_cmd_set_event = (PFN_vkCmdSetEvent)dlsym(loader, "vkCmdSetEvent");
    real_cmd_reset_event = (PFN_vkCmdResetEvent)dlsym(loader, "vkCmdResetEvent");
    real_cmd_dispatch = (PFN_vkCmdDispatch)dlsym(loader, "vkCmdDispatch");
    real_cmd_dispatch_indirect = (PFN_vkCmdDispatchIndirect)dlsym(loader, "vkCmdDispatchIndirect");
    real_cmd_dispatch_base = (PFN_vkCmdDispatchBase)dlsym(loader, "vkCmdDispatchBase");
    real_cmd_draw = (PFN_vkCmdDraw)dlsym(loader, "vkCmdDraw");
    real_cmd_draw_indexed = (PFN_vkCmdDrawIndexed)dlsym(loader, "vkCmdDrawIndexed");
    real_cmd_draw_indirect = (PFN_vkCmdDrawIndirect)dlsym(loader, "vkCmdDrawIndirect");
    real_cmd_draw_indexed_indirect = (PFN_vkCmdDrawIndexedIndirect)dlsym(loader, "vkCmdDrawIndexedIndirect");
    real_cmd_clear_attachments = (PFN_vkCmdClearAttachments)dlsym(loader, "vkCmdClearAttachments");
    real_cmd_execute_commands = (PFN_vkCmdExecuteCommands)dlsym(loader, "vkCmdExecuteCommands");
    real_cmd_begin_query = (PFN_vkCmdBeginQuery)dlsym(loader, "vkCmdBeginQuery");
    real_cmd_end_query = (PFN_vkCmdEndQuery)dlsym(loader, "vkCmdEndQuery");
    real_begin_cb = (PFN_vkBeginCommandBuffer)dlsym(loader, "vkBeginCommandBuffer");
    real_end_cb = (PFN_vkEndCommandBuffer)dlsym(loader, "vkEndCommandBuffer");
    real_alloc_mem = (PFN_vkAllocateMemory)dlsym(loader, "vkAllocateMemory");
    real_flush_mem = (PFN_vkFlushMappedMemoryRanges)dlsym(loader, "vkFlushMappedMemoryRanges");
    real_bind_buffer = (PFN_vkBindBufferMemory)dlsym(loader, "vkBindBufferMemory");
    real_map_memory = (PFN_vkMapMemory)dlsym(loader, "vkMapMemory");
    real_unmap_memory = (PFN_vkUnmapMemory)dlsym(loader, "vkUnmapMemory");
    if (!tr_create_pool || !tr_destroy_pool || !tr_reset_pool || !tr_alloc_cbs || !tr_free_cbs || !tr_reset_cb) die("[RED] guest Vulkan: selected loader lacks the command pool functions");
    if (!na_real_vkCreateImage || !na_real_vkDestroyImage || !na_real_vkDestroyBuffer || !na_real_vkFreeMemory || !na_real_vkCreateImageView || !na_real_vkCreateSampler || !real_pipeline_barrier || !real_blit_image || !real_copy_buffer_image) die("[RED] guest Vulkan: selected loader lacks image/barrier/copy functions");
#define NA_L(f) na_real_##f = (__typeof__(na_real_##f))dlsym(loader, #f);
    NA_CREATE(NA_L) NA_DESTROY(NA_L) NA_DESTROY_SELF(NA_L)
#undef NA_L
}

// the WSI entries, the instance and the VI surface run on the big host stack too (loader and driver code, deep on a fiber).
#define BS_WSI(f) GUEST_BIGSTACK(guest_##f)
GUEST_WSI(BS_WSI)
#undef BS_WSI
GUEST_BIGSTACK(create)
GUEST_BIGSTACK(surface)
// The entries above name these functions only from assembly: keep them (and their names) at -O2.
#define KEEP_WSI(f) (void *)guest_##f,
static void *const keep_bigstack_targets[] __attribute__((used)) = { GUEST_WSI(KEEP_WSI) (void *)create, (void *)surface };
#undef KEEP_WSI

// Only these direct, platform-independent loader exports are exposed. Never resolve arbitrary
// guest strings with dlsym: a handle also searches dependencies. Loader trampolines dispatch on
// VkInstance/VkDevice/VkQueue etc.; no process-global guest instance or device is assumed.
static const char *const direct[] = {
    "vkAllocateCommandBuffers", "vkAllocateDescriptorSets", "vkAllocateMemory", "vkBeginCommandBuffer",
    "vkBindBufferMemory", "vkBindImageMemory", "vkCmdBeginRenderPass", "vkCmdBindDescriptorSets", "vkCmdBindIndexBuffer",
    "vkCmdBindPipeline", "vkCmdBindVertexBuffers", "vkCmdClearAttachments", "vkCmdCopyBufferToImage", "vkCmdCopyImage",
    "vkCmdCopyImageToBuffer", "vkCmdDraw", "vkCmdDrawIndexed", "vkCmdEndRenderPass", "vkCmdPipelineBarrier", "vkCmdResetQueryPool",
    "vkCmdResolveImage", "vkCmdSetBlendConstants", "vkCmdSetScissor", "vkCmdSetStencilReference", "vkCmdSetViewport", "vkCmdWriteTimestamp",
    "vkCreateBuffer", "vkCreateCommandPool", "vkCreateDescriptorPool", "vkCreateDescriptorSetLayout", "vkCreateFence",
    "vkCreateFramebuffer", "vkCreateImage", "vkCreateImageView", "vkCreatePipelineLayout", "vkCreateQueryPool",
    "vkCreateRenderPass", "vkCreateSampler", "vkCreateSemaphore", "vkDestroyBuffer",
    "vkDestroyCommandPool", "vkDestroyDescriptorPool", "vkDestroyDescriptorSetLayout", "vkDestroyDevice", "vkDestroyFence", "vkDestroyFramebuffer",
    "vkDestroyImage", "vkDestroyImageView", "vkDestroyInstance", "vkDestroyPipeline", "vkDestroyPipelineLayout", "vkDestroyQueryPool",
    "vkDestroyRenderPass", "vkDestroySampler", "vkDestroySemaphore", "vkDestroyShaderModule",
    "vkEndCommandBuffer", "vkEnumerateDeviceExtensionProperties", "vkFlushMappedMemoryRanges",
    "vkFreeCommandBuffers", "vkFreeDescriptorSets", "vkFreeMemory", "vkGetBufferMemoryRequirements", "vkGetDeviceQueue", "vkGetImageMemoryRequirements",
    "vkGetPhysicalDeviceFeatures", "vkGetPhysicalDeviceMemoryProperties", "vkGetPhysicalDeviceProperties", "vkGetPhysicalDeviceQueueFamilyProperties",
    "vkGetQueryPoolResults", "vkGetSwapchainImagesKHR", "vkMapMemory",
    "vkResetFences", "vkUnmapMemory", "vkUpdateDescriptorSets",
    // the rest of the Vulkan 1.0 / 1.1 core the Android loader exports (Hades imports 100 vk* names, ~72 called in a minute).
    // vkQueueBindSparse and the sparse queries stay out: no Switch game is known to use them.
    "vkCreateBufferView", "vkDestroyBufferView", "vkEnumerateDeviceLayerProperties", "vkEnumerateInstanceLayerProperties", "vkEnumerateInstanceVersion",
    "vkGetFenceStatus", "vkResetCommandPool", "vkResetCommandBuffer", "vkResetDescriptorPool", "vkResetEvent", "vkSetEvent", "vkGetEventStatus",
    "vkCreateEvent", "vkDestroyEvent", "vkGetPhysicalDeviceFormatProperties", "vkGetPhysicalDeviceImageFormatProperties",
    "vkGetPhysicalDeviceFeatures2", "vkGetPhysicalDeviceProperties2", "vkGetPhysicalDeviceFormatProperties2", "vkGetPhysicalDeviceImageFormatProperties2",
    "vkGetPhysicalDeviceQueueFamilyProperties2", "vkGetPhysicalDeviceMemoryProperties2", "vkGetPhysicalDeviceExternalBufferProperties",
    "vkGetPhysicalDeviceExternalFenceProperties", "vkGetPhysicalDeviceExternalSemaphoreProperties", "vkEnumeratePhysicalDeviceGroups",
    "vkGetDeviceGroupPeerMemoryFeatures", "vkCmdSetDeviceMask", "vkCmdDispatchBase", "vkGetDeviceQueue2", "vkTrimCommandPool",
    "vkBindBufferMemory2", "vkBindImageMemory2", "vkGetBufferMemoryRequirements2", "vkGetImageMemoryRequirements2",
    "vkCreateDescriptorUpdateTemplate", "vkDestroyDescriptorUpdateTemplate", "vkUpdateDescriptorSetWithTemplate", "vkGetDescriptorSetLayoutSupport",
    "vkCreateSamplerYcbcrConversion", "vkDestroySamplerYcbcrConversion",
    "vkDestroyPipelineCache", "vkGetPipelineCacheData", "vkMergePipelineCaches", "vkInvalidateMappedMemoryRanges",
    "vkGetImageSubresourceLayout", "vkGetDeviceMemoryCommitment", "vkGetRenderAreaGranularity",
    "vkCmdBeginQuery", "vkCmdEndQuery", "vkCmdCopyQueryPoolResults", "vkCmdCopyBuffer", "vkCmdCopyBufferToImage", "vkCmdBlitImage",
    "vkCmdUpdateBuffer", "vkCmdFillBuffer", "vkCmdClearColorImage", "vkCmdClearDepthStencilImage", "vkCmdPushConstants",
    "vkCmdSetLineWidth", "vkCmdSetDepthBias", "vkCmdSetDepthBounds", "vkCmdSetStencilCompareMask", "vkCmdSetStencilWriteMask",
    "vkCmdDrawIndirect", "vkCmdDrawIndexedIndirect", "vkCmdDispatch", "vkCmdDispatchIndirect",
    "vkCmdSetEvent", "vkCmdResetEvent", "vkCmdWaitEvents", "vkCmdNextSubpass", "vkCmdExecuteCommands",
};

int vka_guest_enabled(void) {
    return guest_title_selected(getenv("DM_GUEST_VULKAN"), DM_GAME_ID);
}

// The host's own entry for a wrapped name (WSI, VI surface, instance, the FPCR / big-stack calls, the ProcAddr pair); NULL for a plain one
static void *guest_vkGetInstanceProcAddr(VkInstance instance, const char *name);
static void *guest_vkGetDeviceProcAddr(VkDevice device, const char *name);
static void *wrapped(const char *name) {
    if (!strcmp(name, "vkCreateInstance")) return (void *)create_bs;
    if (!strcmp(name, "vkEnumerateInstanceExtensionProperties")) return enumerate;
    if (!strcmp(name, "vkCreateViSurfaceNN")) return (void *)surface_bs;
    if (!strcmp(name, "vkCreateGraphicsPipelines")) return (void *)fp_vkCreateGraphicsPipelines_bs;
    if (!strcmp(name, "vkCreateShaderModule")) return (void *)fp_vkCreateShaderModule_bs;
    if (!strcmp(name, "vkGetInstanceProcAddr")) return guest_vkGetInstanceProcAddr;
    if (!strcmp(name, "vkGetDeviceProcAddr")) return guest_vkGetDeviceProcAddr;
#define TR_W(f) if (!strcmp(name, #f)) return (void *)tr_##f;
    TR_W(vkCreateCommandPool) TR_W(vkDestroyCommandPool) TR_W(vkResetCommandPool) TR_W(vkAllocateCommandBuffers) TR_W(vkFreeCommandBuffers)
#undef TR_W
    if (!strcmp(name, "vkCreateImage")) return na_real_vkCreateImage ? (void *)na_vkCreateImage : NULL;
    if (!strcmp(name, "vkDestroyImage")) return na_real_vkDestroyImage ? (void *)na_vkDestroyImage : NULL;
    if (!strcmp(name, "vkDestroyBuffer")) return na_real_vkDestroyBuffer ? (void *)na_vkDestroyBuffer : NULL;
    if (!strcmp(name, "vkFreeMemory")) return na_real_vkFreeMemory ? (void *)na_vkFreeMemory : NULL;
    if (!strcmp(name, "vkCreateImageView")) return na_real_vkCreateImageView ? (void *)na_vkCreateImageView : NULL;
    if (!strcmp(name, "vkCreateSampler")) return na_real_vkCreateSampler ? (void *)na_vkCreateSampler : NULL;
    if (!strcmp(name, "vkBindBufferMemory")) return real_bind_buffer ? (void *)guest_vkBindBufferMemory_bs : NULL;
    if (!strcmp(name, "vkMapMemory")) return real_map_memory ? (void *)guest_vkMapMemory_bs : NULL;
    if (!strcmp(name, "vkUnmapMemory")) return real_unmap_memory ? (void *)guest_vkUnmapMemory_bs : NULL;
    if (!strcmp(name, "vkCmdPipelineBarrier")) return real_pipeline_barrier ? (void *)guest_vkCmdPipelineBarrier : NULL;
    if (!strcmp(name, "vkCmdBlitImage")) return (void *)guest_vkCmdBlitImage_bs;
    if (!strcmp(name, "vkCmdCopyBufferToImage")) return (void *)guest_vkCmdCopyBufferToImage_bs;
    if ((diag_on > 0 || split_inpass_on) && real_cmd_begin_rp && !strcmp(name, "vkCmdBeginRenderPass")) return (void *)guest_vkCmdBeginRenderPass_bs;
    if ((diag_on > 0 || split_inpass_on) && real_cmd_end_rp && !strcmp(name, "vkCmdEndRenderPass")) return (void *)guest_vkCmdEndRenderPass_bs;
    if ((diag_on > 0 || split_inpass_on) && real_cmd_copy_image && !strcmp(name, "vkCmdCopyImage")) return (void *)guest_vkCmdCopyImage_bs;
    if ((diag_on > 0 || split_inpass_on) && real_cmd_copy_image_to_buffer && !strcmp(name, "vkCmdCopyImageToBuffer")) return (void *)guest_vkCmdCopyImageToBuffer_bs;
    if ((diag_on > 0 || split_inpass_on) && real_cmd_copy_buffer && !strcmp(name, "vkCmdCopyBuffer")) return (void *)guest_vkCmdCopyBuffer_bs;
    if ((diag_on > 0 || split_inpass_on) && real_cmd_update_buffer && !strcmp(name, "vkCmdUpdateBuffer")) return (void *)guest_vkCmdUpdateBuffer_bs;
    if ((diag_on > 0 || split_inpass_on) && real_cmd_fill_buffer && !strcmp(name, "vkCmdFillBuffer")) return (void *)guest_vkCmdFillBuffer_bs;
    if (real_destroy_shader_module && !strcmp(name, "vkDestroyShaderModule")) return (void *)guest_vkDestroyShaderModule_bs;
    if ((split_inpass_on || diag_on > 0) && real_create_render_pass && !strcmp(name, "vkCreateRenderPass")) return (void *)guest_vkCreateRenderPass_bs;
    if ((split_inpass_on || diag_on > 0) && real_destroy_render_pass && !strcmp(name, "vkDestroyRenderPass")) return (void *)guest_vkDestroyRenderPass_bs;
    if (split_inpass_on) {
        if (real_cmd_draw && !strcmp(name, "vkCmdDraw")) return (void *)guest_vkCmdDraw_bs;
        if (real_cmd_draw_indexed && !strcmp(name, "vkCmdDrawIndexed")) return (void *)guest_vkCmdDrawIndexed_bs;
        if (real_cmd_draw_indirect && !strcmp(name, "vkCmdDrawIndirect")) return (void *)guest_vkCmdDrawIndirect_bs;
        if (real_cmd_draw_indexed_indirect && !strcmp(name, "vkCmdDrawIndexedIndirect")) return (void *)guest_vkCmdDrawIndexedIndirect_bs;
        if (real_cmd_clear_attachments && !strcmp(name, "vkCmdClearAttachments")) return (void *)guest_vkCmdClearAttachments_bs;
        if (real_cmd_next_subpass && !strcmp(name, "vkCmdNextSubpass")) return (void *)guest_vkCmdNextSubpass_bs;
        if (real_cmd_execute_commands && !strcmp(name, "vkCmdExecuteCommands")) return (void *)guest_vkCmdExecuteCommands_bs;
        if (real_cmd_begin_query && !strcmp(name, "vkCmdBeginQuery")) return (void *)guest_vkCmdBeginQuery_bs;
        if (real_cmd_end_query && !strcmp(name, "vkCmdEndQuery")) return (void *)guest_vkCmdEndQuery_bs;
        if (real_cmd_reset_query_pool && !strcmp(name, "vkCmdResetQueryPool")) return (void *)guest_vkCmdResetQueryPool_bs;
        if (real_cmd_copy_query_pool_results && !strcmp(name, "vkCmdCopyQueryPoolResults")) return (void *)guest_vkCmdCopyQueryPoolResults_bs;
        if (real_cmd_set_event && !strcmp(name, "vkCmdSetEvent")) return (void *)guest_vkCmdSetEvent_bs;
        if (real_cmd_reset_event && !strcmp(name, "vkCmdResetEvent")) return (void *)guest_vkCmdResetEvent_bs;
        if (real_cmd_dispatch && !strcmp(name, "vkCmdDispatch")) return (void *)guest_vkCmdDispatch_bs;
        if (real_cmd_dispatch_indirect && !strcmp(name, "vkCmdDispatchIndirect")) return (void *)guest_vkCmdDispatchIndirect_bs;
        if (real_cmd_dispatch_base && !strcmp(name, "vkCmdDispatchBase")) return (void *)guest_vkCmdDispatchBase_bs;
        if (real_cmd_clear_color_image && !strcmp(name, "vkCmdClearColorImage")) return (void *)guest_vkCmdClearColorImage_bs;
        if (real_cmd_clear_depth_image && !strcmp(name, "vkCmdClearDepthStencilImage")) return (void *)guest_vkCmdClearDepthStencilImage_bs;
        if (real_cmd_resolve_image && !strcmp(name, "vkCmdResolveImage")) return (void *)guest_vkCmdResolveImage_bs;
        if (real_begin_cb && !strcmp(name, "vkBeginCommandBuffer")) return (void *)guest_vkBeginCommandBuffer_bs;
        if (real_end_cb && !strcmp(name, "vkEndCommandBuffer")) return (void *)guest_vkEndCommandBuffer_bs;
        if (tr_reset_cb && !strcmp(name, "vkResetCommandBuffer")) return (void *)guest_vkResetCommandBuffer_bs;
    }
    if (diag_on > 0 && real_alloc_mem && !strcmp(name, "vkAllocateMemory")) return (void *)guest_vkAllocateMemory_bs;
    if (diag_on > 0 && real_flush_mem && !strcmp(name, "vkFlushMappedMemoryRanges")) return (void *)guest_vkFlushMappedMemoryRanges_bs;
#define NA_W(f) if (!strcmp(name, #f)) return na_real_##f ? (void *)na_##f : NULL;
    NA_CREATE(NA_W) NA_DESTROY(NA_W) NA_DESTROY_SELF(NA_W)
#undef NA_W
#define WRAPPED(f) if (!strcmp(name, #f)) return (void *)guest_##f##_bs;
    GUEST_WSI(WRAPPED)
#undef WRAPPED
#define WRAPPED_FP(f, ret, params, args) if (!strcmp(name, #f)) return (void *)fp_##f##_bs;
    GUEST_FP(WRAPPED_FP)
    WRAPPED_FP(vkCreateDevice, , , )
    WRAPPED_FP(vkQueueSubmit, , , )
    WRAPPED_FP(vkQueueWaitIdle, , , )
#undef WRAPPED_FP
    return NULL;
}

static int is_direct(const char *name) {
    for (size_t i = 0; i < sizeof direct / sizeof *direct; ++i) if (!strcmp(name, direct[i])) return 1;
    return 0;
}

// the game looks functions up itself (26 vkGetInstanceProcAddr calls in Hades' first minute). Wrapped names get the host's
// entry; any other goes to the driver's own lookup, with a KHR name retried as its core 1.1 name. Each name is logged once per lookup kind.
static void *proc_lookup(const char *kind, const char *name, void *(*real)(const char *)) {
    if (!name) return NULL;
    void *fn = wrapped(name);
    const char *how = "wrapped";
    size_t n = strlen(name);
    if (!fn && n > 3 && n < 128 && !strcmp(name + n - 3, "KHR") && real(name)) {   // a promoted KHR alias of a wrapped core function: the wrapper
        char core[128]; memcpy(core, name, n - 3); core[n - 3] = 0;
        if ((fn = wrapped(core))) how = "wrapped core (alias)";
    }
    if (!fn) { fn = real(name); how = "driver"; }
    if (!fn && n > 3 && n < 128 && !strcmp(name + n - 3, "KHR")) {
        char core[128]; memcpy(core, name, n - 3); core[n - 3] = 0;
        fn = wrapped(core); how = "wrapped core";
        if (!fn) { fn = real(core); how = "driver core"; }
    }
    if (n < 160) VLOG("guest %s %s -> %s%s", kind, name, fn ? how : "NULL", fn ? "" : " (the game gets no function)");
    return fn;
}
static __thread VkInstance lookup_instance;
static __thread VkDevice lookup_device;
static void *real_instance_lookup(const char *name) { return (void *)gipa(lookup_instance, name); }
static void *real_device_lookup(const char *name) { return real_gdpa ? (void *)real_gdpa(lookup_device, name) : NULL; }
static void *guest_vkGetInstanceProcAddr(VkInstance instance, const char *name) {
    lookup_instance = instance;
    return proc_lookup("vkGetInstanceProcAddr", name, real_instance_lookup);
}
static void *guest_vkGetDeviceProcAddr(VkDevice device, const char *name) {
    lookup_device = device;
    return proc_lookup("vkGetDeviceProcAddr", name, real_device_lookup);
}

void *vka_guest_import(const char *name) {
    if (name[0] != 'v' || name[1] != 'k') return NULL;
    if (!vka_guest_enabled()) return NULL;
    pthread_once(&once, open_loader);
    void *fn = wrapped(name);
    if (fn) return fn;
    if (!is_direct(name)) { VLOG("guest Vulkan import %s: not on the list (named stub)", name); return NULL; }
    fn = dlsym(loader, name);
    if (!fn) VRED("guest Vulkan: the selected Android loader does not export %s (named stub)", name);
    return fn;
}
#endif
