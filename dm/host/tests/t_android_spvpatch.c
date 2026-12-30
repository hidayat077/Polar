// The Android replay's SPIR-V rewrite of vertex inputs fed integer formats (dm/gfx/vk_android/vka_spvpatch.c), on the Mac: the graphics selftest's vertex shader
// (a component read through an access chain at location 0, whole loads at location 1) retyped as uint / int, checked by structure and, when spirv-val is on the PATH,
// by validation. DM_VK_SPV_DIR=<folder of .spv vertex modules> also rewrites each of those (every vec4 input as uint) and validates it. DM_VK_GS_SPV=<a geometry module
// that writes memory> puts its writes under a per-primitive claim (vka_spv_gs_claim, after the one-invocation subgroup rewrite) and validates it. A small culling
// geometry shader gets a degenerate primitive where a run emits nothing (vka_spv_gs_fill)
#include "../../gfx/vk_android/vka_spvpatch.h"
#include "../../gfx/vk_android/vka_selftest_spv.h"
#include <dirent.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

// A triangle geometry shader that emits its triangle only when the first vertex's x is above 0, else nothing (assembled with spirv-as, valid for Vulkan 1.0),
// and the same with its emits on stream 0 (GeometryStreams), which vka_spv_gs_fill leaves alone
static const uint32_t GS_CULL[217] = {
    0x07230203, 0x00010000, 0x00070000, 0x00000026, 0x00000000, 0x00020011, 0x00000002, 0x0003000e, 0x00000000, 0x00000001, 0x0007000f, 0x00000003,
    0x00000001, 0x6e69616d, 0x00000000, 0x00000002, 0x00000003, 0x00030010, 0x00000001, 0x00000016, 0x00040010, 0x00000001, 0x00000000, 0x00000001,
    0x00030010, 0x00000001, 0x0000001d, 0x00040010, 0x00000001, 0x0000001a, 0x00000003, 0x00050048, 0x00000004, 0x00000000, 0x0000000b, 0x00000000,
    0x00030047, 0x00000004, 0x00000002, 0x00050048, 0x00000005, 0x00000000, 0x0000000b, 0x00000000, 0x00030047, 0x00000005, 0x00000002, 0x00020013,
    0x00000006, 0x00030021, 0x00000007, 0x00000006, 0x00030016, 0x00000008, 0x00000020, 0x00040017, 0x00000009, 0x00000008, 0x00000004, 0x00040015,
    0x0000000a, 0x00000020, 0x00000001, 0x00040015, 0x0000000b, 0x00000020, 0x00000000, 0x0003001e, 0x00000004, 0x00000009, 0x00040020, 0x0000000c,
    0x00000003, 0x00000004, 0x0004003b, 0x0000000c, 0x00000002, 0x00000003, 0x0003001e, 0x00000005, 0x00000009, 0x0004002b, 0x0000000b, 0x0000000d,
    0x00000003, 0x0004002b, 0x0000000b, 0x0000000e, 0x00000000, 0x0004001c, 0x0000000f, 0x00000005, 0x0000000d, 0x00040020, 0x00000010, 0x00000001,
    0x0000000f, 0x0004003b, 0x00000010, 0x00000003, 0x00000001, 0x0004002b, 0x0000000a, 0x00000011, 0x00000000, 0x0004002b, 0x0000000a, 0x00000012,
    0x00000001, 0x0004002b, 0x0000000a, 0x00000013, 0x00000002, 0x00040020, 0x00000014, 0x00000001, 0x00000009, 0x00040020, 0x00000015, 0x00000003,
    0x00000009, 0x00040020, 0x00000016, 0x00000001, 0x00000008, 0x0004002b, 0x00000008, 0x00000017, 0x00000000, 0x00020014, 0x00000018, 0x00050036,
    0x00000006, 0x00000001, 0x00000000, 0x00000007, 0x000200f8, 0x00000019, 0x00070041, 0x00000016, 0x0000001a, 0x00000003, 0x00000011, 0x00000011,
    0x0000000e, 0x0004003d, 0x00000008, 0x0000001b, 0x0000001a, 0x000500ba, 0x00000018, 0x0000001c, 0x0000001b, 0x00000017, 0x000300f7, 0x0000001d,
    0x00000000, 0x000400fa, 0x0000001c, 0x0000001e, 0x0000001d, 0x000200f8, 0x0000001e, 0x00060041, 0x00000014, 0x0000001f, 0x00000003, 0x00000011,
    0x00000011, 0x0004003d, 0x00000009, 0x00000020, 0x0000001f, 0x00050041, 0x00000015, 0x00000021, 0x00000002, 0x00000011, 0x0003003e, 0x00000021,
    0x00000020, 0x000100da, 0x00060041, 0x00000014, 0x00000022, 0x00000003, 0x00000012, 0x00000011, 0x0004003d, 0x00000009, 0x00000023, 0x00000022,
    0x0003003e, 0x00000021, 0x00000023, 0x000100da, 0x00060041, 0x00000014, 0x00000024, 0x00000003, 0x00000013, 0x00000011, 0x0004003d, 0x00000009,
    0x00000025, 0x00000024, 0x0003003e, 0x00000021, 0x00000025, 0x000100da, 0x000100db, 0x000200f9, 0x0000001d, 0x000200f8, 0x0000001d, 0x000100fd,
    0x00010038};
static const uint32_t GS_CULL_STREAM[223] = {
    0x07230203, 0x00010000, 0x00070000, 0x00000026, 0x00000000, 0x00020011, 0x00000002, 0x00020011, 0x00000036, 0x0003000e, 0x00000000, 0x00000001,
    0x0007000f, 0x00000003, 0x00000001, 0x6e69616d, 0x00000000, 0x00000002, 0x00000003, 0x00030010, 0x00000001, 0x00000016, 0x00040010, 0x00000001,
    0x00000000, 0x00000001, 0x00030010, 0x00000001, 0x0000001d, 0x00040010, 0x00000001, 0x0000001a, 0x00000003, 0x00050048, 0x00000004, 0x00000000,
    0x0000000b, 0x00000000, 0x00030047, 0x00000004, 0x00000002, 0x00050048, 0x00000005, 0x00000000, 0x0000000b, 0x00000000, 0x00030047, 0x00000005,
    0x00000002, 0x00020013, 0x00000006, 0x00030021, 0x00000007, 0x00000006, 0x00030016, 0x00000008, 0x00000020, 0x00040017, 0x00000009, 0x00000008,
    0x00000004, 0x00040015, 0x0000000a, 0x00000020, 0x00000001, 0x00040015, 0x0000000b, 0x00000020, 0x00000000, 0x0003001e, 0x00000004, 0x00000009,
    0x00040020, 0x0000000c, 0x00000003, 0x00000004, 0x0004003b, 0x0000000c, 0x00000002, 0x00000003, 0x0003001e, 0x00000005, 0x00000009, 0x0004002b,
    0x0000000b, 0x0000000d, 0x00000003, 0x0004002b, 0x0000000b, 0x0000000e, 0x00000000, 0x0004001c, 0x0000000f, 0x00000005, 0x0000000d, 0x00040020,
    0x00000010, 0x00000001, 0x0000000f, 0x0004003b, 0x00000010, 0x00000003, 0x00000001, 0x0004002b, 0x0000000a, 0x00000011, 0x00000000, 0x0004002b,
    0x0000000a, 0x00000012, 0x00000001, 0x0004002b, 0x0000000a, 0x00000013, 0x00000002, 0x00040020, 0x00000014, 0x00000001, 0x00000009, 0x00040020,
    0x00000015, 0x00000003, 0x00000009, 0x00040020, 0x00000016, 0x00000001, 0x00000008, 0x0004002b, 0x00000008, 0x00000017, 0x00000000, 0x00020014,
    0x00000018, 0x00050036, 0x00000006, 0x00000001, 0x00000000, 0x00000007, 0x000200f8, 0x00000019, 0x00070041, 0x00000016, 0x0000001a, 0x00000003,
    0x00000011, 0x00000011, 0x0000000e, 0x0004003d, 0x00000008, 0x0000001b, 0x0000001a, 0x000500ba, 0x00000018, 0x0000001c, 0x0000001b, 0x00000017,
    0x000300f7, 0x0000001d, 0x00000000, 0x000400fa, 0x0000001c, 0x0000001e, 0x0000001d, 0x000200f8, 0x0000001e, 0x00060041, 0x00000014, 0x0000001f,
    0x00000003, 0x00000011, 0x00000011, 0x0004003d, 0x00000009, 0x00000020, 0x0000001f, 0x00050041, 0x00000015, 0x00000021, 0x00000002, 0x00000011,
    0x0003003e, 0x00000021, 0x00000020, 0x000200dc, 0x0000000e, 0x00060041, 0x00000014, 0x00000022, 0x00000003, 0x00000012, 0x00000011, 0x0004003d,
    0x00000009, 0x00000023, 0x00000022, 0x0003003e, 0x00000021, 0x00000023, 0x000200dc, 0x0000000e, 0x00060041, 0x00000014, 0x00000024, 0x00000003,
    0x00000013, 0x00000011, 0x0004003d, 0x00000009, 0x00000025, 0x00000024, 0x0003003e, 0x00000021, 0x00000025, 0x000200dc, 0x0000000e, 0x000200dd,
    0x0000000e, 0x000200f9, 0x0000001d, 0x000200f8, 0x0000001d, 0x000100fd, 0x00010038};
static int g_fail;
#define CHECK(c, ...) do { if (!(c)) { g_fail++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
static int have_val(void) { return system("spirv-val --version >/dev/null 2>&1") == 0; }
static int validate(const uint32_t *w, size_t n, const char *tag) {
    char path[256]; snprintf(path, sizeof path, "/tmp/t_spvpatch_%d.spv", (int)getpid());
    FILE *f = fopen(path, "wb"); if (!f) return 0; fwrite(w, 4, n, f); fclose(f);
    char cmd[400]; snprintf(cmd, sizeof cmd, "spirv-val --target-env vulkan1.3 %s", path);
    int r = system(cmd); remove(path);
    if (r) printf("  spirv-val failed on %s\n", tag);
    return r == 0;
}
static int count_op(const uint32_t *w, size_t n, uint32_t op) { int k = 0; for (size_t i = 5; i < n; i += w[i] >> 16) { if (!(w[i] >> 16)) break; k += (w[i] & 0xffff) == op; } return k; }
static int has_deco(const uint32_t *w, size_t n, uint32_t id, uint32_t dec, uint32_t val) {
    for (size_t i = 5; i < n;) { uint32_t inst = w[i], op = inst & 0xffff, len = inst >> 16; if (!len || i + len > n) break;
        if (op == 71 && len == 4 && w[i + 1] == id && w[i + 2] == dec && w[i + 3] == val) return 1; i += len; }
    return 0;
}
static int has_member_deco(const uint32_t *w, size_t n, uint32_t dec) {
    for (size_t i = 5; i < n;) { uint32_t inst = w[i], op = inst & 0xffff, len = inst >> 16; if (!len || i + len > n) break;
        if (op == 72 && len >= 4 && w[i + 3] == dec) return 1; i += len; }
    return 0;
}
static int has_member_deco_at(const uint32_t *w, size_t n, uint32_t sid, uint32_t mid, uint32_t dec) {
    for (size_t i = 5; i < n;) { uint32_t inst = w[i], op = inst & 0xffff, len = inst >> 16; if (!len || i + len > n) break;
        if (op == 72 && len >= 4 && w[i + 1] == sid && w[i + 2] == mid && w[i + 3] == dec) return 1; i += len; }
    return 0;
}
static int validate11(const uint32_t *w, size_t n, const char *tag) {
    char path[256]; snprintf(path, sizeof path, "/tmp/t_spvpatch_%d_v11.spv", (int)getpid());
    FILE *f = fopen(path, "wb"); if (!f) return 0; fwrite(w, 4, n, f); fclose(f);
    char cmd[400]; snprintf(cmd, sizeof cmd, "spirv-val --target-env vulkan1.1 %s", path);
    int r = system(cmd); remove(path);
    if (r) printf("  spirv-val (vulkan1.1) failed on %s\n", tag);
    return r == 0;
}
static int validate12(const uint32_t *w, size_t n, const char *tag) {
    char path[256]; snprintf(path, sizeof path, "/tmp/t_spvpatch_%d_v12.spv", (int)getpid());
    FILE *f = fopen(path, "wb"); if (!f) return 0; fwrite(w, 4, n, f); fclose(f);
    char cmd[400]; snprintf(cmd, sizeof cmd, "spirv-val --target-env vulkan1.2 %s", path);
    int r = system(cmd); remove(path);
    if (r) printf("  spirv-val (vulkan1.2) failed on %s\n", tag);
    return r == 0;
}
static int count_deco3(const uint32_t *w, size_t n, uint32_t dec) {
    int k = 0;
    for (size_t i = 5; i < n;) { uint32_t inst = w[i], op = inst & 0xffff, len = inst >> 16; if (!len || i + len > n) break;
        if (op == 71 && len == 3 && w[i + 2] == dec) k++; i += len; }
    return k;
}
static int has_deco_nonuniform(const uint32_t *w, size_t n, uint32_t id) {
    for (size_t i = 5; i < n;) { uint32_t inst = w[i], op = inst & 0xffff, len = inst >> 16; if (!len || i + len > n) break;
        if (op == 71 && len == 3 && w[i + 1] == id && w[i + 2] == 5300) return 1; i += len; }
    return 0;
}
enum { MSM_VALID_NO_MEMBER, MSM_BASIC, MSM_RUNTIME, MSM_SHARED_SAME, MSM_SHARED_CONFLICT, MSM_EXISTING_SAME, MSM_EXISTING_DIFF, MSM_NON_ARRAY };
// Minimal valid Vulkan 1.1 compute shader with a Block struct whose member(s) are arrays; kinds add the invalid Hagi decoration.
static size_t build_stride_module(uint32_t *m, int kind) {
    size_t k = 0;
    m[k++] = 0x07230203; m[k++] = 0x00010300; m[k++] = 0; m[k++] = 12; m[k++] = 0;
    m[k++] = (2u << 16) | 17; m[k++] = 1;                                      // OpCapability Shader
    m[k++] = (3u << 16) | 14; m[k++] = 0; m[k++] = 1;                         // OpMemoryModel Logical GLSL450
    m[k++] = (5u << 16) | 15; m[k++] = 5; m[k++] = 1; m[k++] = 0x6e69616du; m[k++] = 0;   // OpEntryPoint GLCompute %1 "main"
    m[k++] = (6u << 16) | 16; m[k++] = 1; m[k++] = 17; m[k++] = 1; m[k++] = 1; m[k++] = 1; // LocalSize 1 1 1
    m[k++] = (3u << 16) | 71; m[k++] = 8; m[k++] = 2;                         // OpDecorate %Block Block
    m[k++] = (4u << 16) | 71; m[k++] = 10; m[k++] = 34; m[k++] = 0;           // DescriptorSet 0
    m[k++] = (4u << 16) | 71; m[k++] = 10; m[k++] = 33; m[k++] = 0;           // Binding 0
    if (kind == MSM_VALID_NO_MEMBER || kind == MSM_EXISTING_SAME) { m[k++] = (4u << 16) | 71; m[k++] = 7; m[k++] = 6; m[k++] = 16; }
    if (kind == MSM_EXISTING_DIFF) { m[k++] = (4u << 16) | 71; m[k++] = 7; m[k++] = 6; m[k++] = 32; }
    m[k++] = (5u << 16) | 72; m[k++] = 8; m[k++] = 0; m[k++] = 35; m[k++] = 0; // member 0 Offset 0
    if (kind == MSM_BASIC || kind == MSM_RUNTIME || kind == MSM_EXISTING_SAME || kind == MSM_EXISTING_DIFF || kind == MSM_NON_ARRAY) {
        m[k++] = (5u << 16) | 72; m[k++] = 8; m[k++] = 0; m[k++] = 6; m[k++] = 16;   // member 0 ArrayStride 16
    }
    if (kind == MSM_SHARED_SAME) {
        m[k++] = (5u << 16) | 72; m[k++] = 8; m[k++] = 0; m[k++] = 6; m[k++] = 16;
        m[k++] = (5u << 16) | 72; m[k++] = 8; m[k++] = 1; m[k++] = 6; m[k++] = 16;
    }
    if (kind == MSM_SHARED_CONFLICT) {
        m[k++] = (5u << 16) | 72; m[k++] = 8; m[k++] = 0; m[k++] = 6; m[k++] = 16;
        m[k++] = (5u << 16) | 72; m[k++] = 8; m[k++] = 1; m[k++] = 6; m[k++] = 32;
    }
    if (kind == MSM_VALID_NO_MEMBER || kind == MSM_BASIC || kind == MSM_EXISTING_SAME || kind == MSM_EXISTING_DIFF || kind == MSM_SHARED_SAME || kind == MSM_SHARED_CONFLICT) {
        m[k++] = (5u << 16) | 72; m[k++] = 8; m[k++] = 1; m[k++] = 35; m[k++] = 64;  // member 1 Offset 64
    }
    m[k++] = (2u << 16) | 19; m[k++] = 2;                                      // OpTypeVoid
    m[k++] = (3u << 16) | 33; m[k++] = 3; m[k++] = 2;                         // OpTypeFunction
    m[k++] = (3u << 16) | 22; m[k++] = 4; m[k++] = 32;                        // OpTypeFloat 32
    m[k++] = (4u << 16) | 21; m[k++] = 5; m[k++] = 32; m[k++] = 0;            // OpTypeInt 32 0
    m[k++] = (4u << 16) | 43; m[k++] = 5; m[k++] = 6; m[k++] = 4;             // OpConstant %uint 4
    if (kind == MSM_RUNTIME) { m[k++] = (3u << 16) | 29; m[k++] = 7; m[k++] = 4; }   // OpTypeRuntimeArray %float
    else { m[k++] = (4u << 16) | 28; m[k++] = 7; m[k++] = 4; m[k++] = 6; }          // OpTypeArray %float 4
    if (kind == MSM_NON_ARRAY) { m[k++] = (3u << 16) | 30; m[k++] = 8; m[k++] = 4; }
    else if (kind == MSM_RUNTIME) { m[k++] = (3u << 16) | 30; m[k++] = 8; m[k++] = 7; }
    else if (kind == MSM_SHARED_SAME || kind == MSM_SHARED_CONFLICT) { m[k++] = (4u << 16) | 30; m[k++] = 8; m[k++] = 7; m[k++] = 7; }
    else { m[k++] = (4u << 16) | 30; m[k++] = 8; m[k++] = 7; m[k++] = 4; }
    uint32_t sc = kind == MSM_RUNTIME ? 12 : 2;
    m[k++] = (4u << 16) | 32; m[k++] = 9; m[k++] = sc; m[k++] = 8;            // OpTypePointer Uniform/StorageBuffer %Block
    m[k++] = (4u << 16) | 59; m[k++] = 9; m[k++] = 10; m[k++] = sc;           // OpVariable %ptr %var storage class
    m[k++] = (5u << 16) | 54; m[k++] = 2; m[k++] = 1; m[k++] = 0; m[k++] = 3; // OpFunction
    m[k++] = (2u << 16) | 248; m[k++] = 11;                                   // OpLabel
    m[k++] = (1u << 16) | 253;                                                // OpReturn
    m[k++] = (1u << 16) | 56;                                                 // OpFunctionEnd
    return k;
}
enum { MXM_BASE, MXM_EXISTING_COL, MXM_EXISTING_ROW, MXM_BOTH, MXM_ARRAY, MXM_NON_MATRIX };
// Minimal compute module with a PushConstant Block { mat4 } (or array of mat4 / vec4 for variants) and MatrixStride 16, no major decoration.
static size_t build_matrix_module(uint32_t *m, int kind) {
    size_t k = 0;
    m[k++] = 0x07230203; m[k++] = 0x00010300; m[k++] = 0; m[k++] = 14; m[k++] = 0;
    m[k++] = (2u << 16) | 17; m[k++] = 1;                                      // OpCapability Shader
    m[k++] = (3u << 16) | 14; m[k++] = 0; m[k++] = 1;                         // OpMemoryModel Logical GLSL450
    m[k++] = (5u << 16) | 15; m[k++] = 5; m[k++] = 1; m[k++] = 0x6e69616du; m[k++] = 0;   // OpEntryPoint GLCompute %1 "main"
    m[k++] = (6u << 16) | 16; m[k++] = 1; m[k++] = 17; m[k++] = 1; m[k++] = 1; m[k++] = 1; // LocalSize 1 1 1
    m[k++] = (3u << 16) | 71; m[k++] = 8; m[k++] = 2;                         // OpDecorate %8 Block
    if (kind == MXM_ARRAY) { m[k++] = (4u << 16) | 71; m[k++] = 10; m[k++] = 6; m[k++] = 64; } // OpDecorate %10 ArrayStride 64
    m[k++] = (5u << 16) | 72; m[k++] = 8; m[k++] = 0; m[k++] = 35; m[k++] = 0; // member 0 Offset 0
    if (kind == MXM_EXISTING_COL) { m[k++] = (4u << 16) | 72; m[k++] = 8; m[k++] = 0; m[k++] = 5; }
    if (kind == MXM_EXISTING_ROW) { m[k++] = (4u << 16) | 72; m[k++] = 8; m[k++] = 0; m[k++] = 4; }
    if (kind == MXM_BOTH) {
        m[k++] = (4u << 16) | 72; m[k++] = 8; m[k++] = 0; m[k++] = 5;
        m[k++] = (4u << 16) | 72; m[k++] = 8; m[k++] = 0; m[k++] = 4;
    }
    m[k++] = (5u << 16) | 72; m[k++] = 8; m[k++] = 0; m[k++] = 7; m[k++] = 16; // member 0 MatrixStride 16
    m[k++] = (2u << 16) | 19; m[k++] = 2;                                      // OpTypeVoid
    m[k++] = (3u << 16) | 33; m[k++] = 3; m[k++] = 2;                         // OpTypeFunction
    m[k++] = (3u << 16) | 22; m[k++] = 4; m[k++] = 32;                        // OpTypeFloat 32
    m[k++] = (4u << 16) | 23; m[k++] = 5; m[k++] = 4; m[k++] = 4;             // OpTypeVector %float 4
    m[k++] = (4u << 16) | 24; m[k++] = 6; m[k++] = 5; m[k++] = 4;             // OpTypeMatrix %v4float 4
    uint32_t member_type = 6;
    if (kind == MXM_ARRAY) {
        m[k++] = (4u << 16) | 21; m[k++] = 7; m[k++] = 32; m[k++] = 0;        // OpTypeInt 32 0
        m[k++] = (4u << 16) | 43; m[k++] = 7; m[k++] = 9; m[k++] = 2;         // OpConstant %uint 2
        m[k++] = (4u << 16) | 28; m[k++] = 10; m[k++] = 6; m[k++] = 9;        // OpTypeArray %mat4 2
        member_type = 10;
    }
    if (kind == MXM_NON_MATRIX) member_type = 5;
    m[k++] = (3u << 16) | 30; m[k++] = 8; m[k++] = member_type;               // OpTypeStruct %member_type
    m[k++] = (4u << 16) | 32; m[k++] = 11; m[k++] = 9; m[k++] = 8;            // OpTypePointer PushConstant %8
    m[k++] = (4u << 16) | 59; m[k++] = 11; m[k++] = 12; m[k++] = 9;           // OpVariable %11 %12 PushConstant
    m[k++] = (5u << 16) | 54; m[k++] = 2; m[k++] = 1; m[k++] = 0; m[k++] = 3; // OpFunction
    m[k++] = (2u << 16) | 248; m[k++] = 13;                                   // OpLabel
    m[k++] = (1u << 16) | 253;                                                // OpReturn
    m[k++] = (1u << 16) | 56;                                                 // OpFunctionEnd
    return k;
}
enum { DSM_FRAG_BASIC, DSM_FRAG_DEPTH, DSM_VERTEX, DSM_FRAG_COMPONENT, DSM_FRAG_INDEX, DSM_FRAG_NO_LOC1 };
// Minimal shader with outputs at Location 0 and 1 (and variants for BuiltIn depth, Vertex, Component, Index, or no Location 1).
static size_t build_dual_module(uint32_t *m, int kind) {
    size_t k = 0;
    int frag = kind != DSM_VERTEX;
    int has_out1 = kind != DSM_FRAG_NO_LOC1;
    int depth = kind == DSM_FRAG_DEPTH;
    m[k++] = 0x07230203; m[k++] = 0x00010300; m[k++] = 0; m[k++] = 16; m[k++] = 0;
    m[k++] = (2u << 16) | 17; m[k++] = 1;                                      // OpCapability Shader
    m[k++] = (3u << 16) | 14; m[k++] = 0; m[k++] = 1;                         // OpMemoryModel Logical GLSL450
    if (frag) {
        uint32_t nintf = (has_out1 ? 2u : 1u) + (depth ? 1u : 0u);
        m[k++] = ((5u + nintf) << 16) | 15; m[k++] = 4; m[k++] = 1; m[k++] = 0x6e69616du; m[k++] = 0;
        m[k++] = 7; if (has_out1) m[k++] = 8; if (depth) m[k++] = 11;   // OpEntryPoint Fragment %1 "main" <outputs>
        m[k++] = (3u << 16) | 16; m[k++] = 1; m[k++] = 7;                     // OpExecutionMode OriginUpperLeft
    } else {
        m[k++] = (7u << 16) | 15; m[k++] = 0; m[k++] = 1; m[k++] = 0x6e69616du; m[k++] = 0; m[k++] = 7; m[k++] = 8;   // OpEntryPoint Vertex
    }
    m[k++] = (4u << 16) | 71; m[k++] = 7; m[k++] = 30; m[k++] = 0;            // out0 Location 0
    if (has_out1) m[k++] = (4u << 16) | 71; m[k++] = 8; m[k++] = 30; m[k++] = 1; // out1 Location 1
    if (kind == DSM_FRAG_COMPONENT) { m[k++] = (4u << 16) | 71; m[k++] = 8; m[k++] = 31; m[k++] = 0; } // Component 0
    if (kind == DSM_FRAG_INDEX) { m[k++] = (4u << 16) | 71; m[k++] = 8; m[k++] = 32; m[k++] = 1; }     // Index 1
    if (depth) { m[k++] = (4u << 16) | 71; m[k++] = 11; m[k++] = 11; m[k++] = 22; } // BuiltIn FragDepth
    m[k++] = (2u << 16) | 19; m[k++] = 2;                                      // OpTypeVoid
    m[k++] = (3u << 16) | 33; m[k++] = 3; m[k++] = 2;                         // OpTypeFunction
    m[k++] = (3u << 16) | 22; m[k++] = 4; m[k++] = 32;                        // OpTypeFloat 32
    m[k++] = (4u << 16) | 23; m[k++] = 5; m[k++] = 4; m[k++] = 4;             // OpTypeVector %float 4
    m[k++] = (4u << 16) | 32; m[k++] = 6; m[k++] = 3; m[k++] = 5;             // OpTypePointer Output %v4float
    if (depth) { m[k++] = (4u << 16) | 32; m[k++] = 10; m[k++] = 3; m[k++] = 4; } // OpTypePointer Output %float
    m[k++] = (4u << 16) | 59; m[k++] = 6; m[k++] = 7; m[k++] = 3;             // out0 Output
    if (has_out1) { m[k++] = (4u << 16) | 59; m[k++] = 6; m[k++] = 8; m[k++] = 3; } // out1 Output
    if (depth) { m[k++] = (4u << 16) | 59; m[k++] = 10; m[k++] = 11; m[k++] = 3; }  // gl_FragDepth Output
    m[k++] = (5u << 16) | 54; m[k++] = 2; m[k++] = 1; m[k++] = 0; m[k++] = 3; // OpFunction
    m[k++] = (2u << 16) | 248; m[k++] = 9;                                    // OpLabel
    m[k++] = (1u << 16) | 253;                                                // OpReturn
    m[k++] = (1u << 16) | 56;                                                 // OpFunctionEnd
    return k;
}
// minimal valid SPIR-V fragment shader: N-component float OpFDiv (num=1.., den=0..) stored to a Location-0 Output; N=1 scalar, N=2..4 vector
static size_t build_vec_div(int n, uint32_t *m) {
    size_t k = 0; int vec = n >= 2; uint32_t ft = vec ? 7 : 6;   // result/output element type: %7 vecN or %6 float
    m[k++] = 0x07230203; m[k++] = 0x00010000; m[k++] = 0x0008000b; m[k++] = 14; m[k++] = 0;
    m[k++] = 2u << 16 | 17; m[k++] = 1;                                  // OpCapability Shader
    m[k++] = 3u << 16 | 14; m[k++] = 0; m[k++] = 1;                     // OpMemoryModel Logical GLSL450
    m[k++] = 6u << 16 | 15; m[k++] = 4; m[k++] = 1; m[k++] = 0x6e69616du; m[k++] = 0; m[k++] = 4;   // OpEntryPoint Fragment %1 "main" %4
    m[k++] = 3u << 16 | 16; m[k++] = 1; m[k++] = 7;                     // OpExecutionMode %1 OriginUpperLeft
    m[k++] = 4u << 16 | 71; m[k++] = 4; m[k++] = 30; m[k++] = 0;        // OpDecorate %4 Location 0
    m[k++] = 2u << 16 | 19; m[k++] = 2;                                  // %2 = OpTypeVoid
    m[k++] = 3u << 16 | 33; m[k++] = 3; m[k++] = 2;                     // %3 = OpTypeFunction %2
    m[k++] = 3u << 16 | 22; m[k++] = 6; m[k++] = 32;                    // %6 = OpTypeFloat 32
    if (vec) { m[k++] = 4u << 16 | 23; m[k++] = 7; m[k++] = 6; m[k++] = (uint32_t)n; }   // %7 = OpTypeVector %6 n
    m[k++] = 4u << 16 | 32; m[k++] = 5; m[k++] = 3; m[k++] = ft;        // %5 = OpTypePointer Output %ft
    m[k++] = 4u << 16 | 59; m[k++] = 5; m[k++] = 4; m[k++] = 3;         // %4 = OpVariable %5 Output
    m[k++] = 4u << 16 | 43; m[k++] = 6; m[k++] = 8; m[k++] = 0x3f800000u;   // %8 = OpConstant 1.0
    m[k++] = 4u << 16 | 43; m[k++] = 6; m[k++] = 9; m[k++] = 0u;             // %9 = OpConstant 0.0
    m[k++] = 5u << 16 | 54; m[k++] = 2; m[k++] = 1; m[k++] = 0; m[k++] = 3;   // %1 = OpFunction %2 None %3
    m[k++] = 2u << 16 | 248; m[k++] = 13;                               // OpLabel %13
    uint32_t num = 8, den = 9;
    if (vec) {   // OpCompositeConstruct inside a block; scalar uses %8/%9 directly
        m[k++] = ((uint32_t)(3 + n) << 16) | 80u; m[k++] = 7; m[k++] = 10; for (int c = 0; c < n; c++) m[k++] = 8;   // %10 num
        m[k++] = ((uint32_t)(3 + n) << 16) | 80u; m[k++] = 7; m[k++] = 11; for (int c = 0; c < n; c++) m[k++] = 9;   // %11 den
        num = 10; den = 11;
    }
    m[k++] = 5u << 16 | 136; m[k++] = ft; m[k++] = 12; m[k++] = num; m[k++] = den;   // %12 = OpFDiv %ft num den
    m[k++] = 3u << 16 | 62; m[k++] = 4; m[k++] = 12;                    // OpStore %4 %12
    m[k++] = 1u << 16 | 253;                                            // OpReturn
    m[k++] = 1u << 16 | 56;                                             // OpFunctionEnd
    m[3] = 14;                                                          // bound
    return k;
}
// minimal valid SPIR-V fragment shader: N-component float GLSL.std.450 Sqrt(31)/Log2(30) of a composite, stored to Output
static size_t build_vec_op(int n, int glslop, uint32_t *m) {
    size_t k = 0;
    m[k++] = 0x07230203; m[k++] = 0x00010000; m[k++] = 0x0008000b; m[k++] = 15; m[k++] = 0;
    m[k++] = 2u << 16 | 17; m[k++] = 1;
    { static const uint32_t gl[] = {0x4c534c47, 0x6474732e, 0x3035342e, 0}; m[k++] = 6u << 16 | 11; m[k++] = 1; m[k++] = gl[0]; m[k++] = gl[1]; m[k++] = gl[2]; m[k++] = gl[3]; }   // OpExtInstImport %1 "GLSL.std.450" (before OpMemoryModel)
    m[k++] = 3u << 16 | 14; m[k++] = 0; m[k++] = 1;                     // OpMemoryModel Logical GLSL450
    m[k++] = 6u << 16 | 15; m[k++] = 4; m[k++] = 2; m[k++] = 0x6e69616du; m[k++] = 0; m[k++] = 5;   // OpEntryPoint Fragment %2 "main" %5
    m[k++] = 3u << 16 | 16; m[k++] = 2; m[k++] = 7;
    m[k++] = 4u << 16 | 71; m[k++] = 5; m[k++] = 30; m[k++] = 0;
    m[k++] = 2u << 16 | 19; m[k++] = 3;
    m[k++] = 3u << 16 | 33; m[k++] = 4; m[k++] = 3;
    m[k++] = 3u << 16 | 22; m[k++] = 6; m[k++] = 32;
    m[k++] = 4u << 16 | 23; m[k++] = 7; m[k++] = 6; m[k++] = (uint32_t)n;
    m[k++] = 4u << 16 | 32; m[k++] = 8; m[k++] = 3; m[k++] = 7;   // OpTypePointer Output %7
    m[k++] = 4u << 16 | 59; m[k++] = 8; m[k++] = 5; m[k++] = 3;   // %5 = OpVariable %8 Output
    m[k++] = 4u << 16 | 43; m[k++] = 6; m[k++] = 9; m[k++] = 0x3f800000u;
    m[k++] = 5u << 16 | 54; m[k++] = 3; m[k++] = 2; m[k++] = 0; m[k++] = 4;   // %2 = OpFunction %3 None %4
    m[k++] = 2u << 16 | 248; m[k++] = 11;                               // OpLabel %11
    m[k++] = ((uint32_t)(3 + n) << 16) | 80u; m[k++] = 7; m[k++] = 10; for (int c = 0; c < n; c++) m[k++] = 9;   // %10 arg composite (inside block)
    m[k++] = 6u << 16 | 12; m[k++] = 7; m[k++] = 12; m[k++] = 1; m[k++] = (uint32_t)glslop; m[k++] = 10;   // %12 = OpExtInst %7 %1 Sqrt/Log2 %10
    m[k++] = 3u << 16 | 62; m[k++] = 5; m[k++] = 12;
    m[k++] = 1u << 16 | 253;
    m[k++] = 1u << 16 | 56;
    m[3] = 15;
    return k;
}

enum { NUA_BASE, NUA_CONST_IDX_DYN_MEMBER, NUA_SINGLE_BLOCK, NUA_ALREADY, NUA_PARTIAL };
// Minimal valid SPIR-V 1.0 vertex shader with a Uniform array[4] of Block structs (Block { vec4[4] }), accessed:
//   NUA_BASE: dynamic descriptor index, constant member/inner index;
//   NUA_CONST_IDX_DYN_MEMBER: constant descriptor index, dynamic inner array index (must not be flagged);
//   NUA_SINGLE_BLOCK: a single Block UBO (not a descriptor array), dynamic inner index (must not be flagged);
//   NUA_ALREADY: NUA_BASE with the two capabilities, extension and NonUniform on both ids already present;
//   NUA_PARTIAL: NUA_BASE with caps/extension and NonUniform on the access-chain result only (the index is added, no duplicates).
static size_t build_nonuniform_module(uint32_t *m, int kind) {
    enum { MAIN = 1, VOID = 2, FNTY = 3, UINT = 4, FLOAT = 5, VEC4 = 6, C4 = 7, C0 = 8, BLOCK = 9, INNER = 10, DESC = 11,
           PTR_U_V4 = 12, PTR_U_BLOCK = 13, PTR_U_DESC = 14, PTR_IN_U = 15, PTR_OUT_V4 = 16,
           V_IN = 17, V_OUT = 18, V_UBO = 19, LABEL = 20, IDX = 21, AC = 22, VEC = 23 };
    size_t k = 0;
    int already_caps = (kind == NUA_ALREADY || kind == NUA_PARTIAL);
    m[k++] = 0x07230203; m[k++] = 0x00010000; m[k++] = 0x0008000b; m[k++] = 24; m[k++] = 0;
    m[k++] = (2u << 16) | 17; m[k++] = 1;                                      // OpCapability Shader
    if (already_caps) {
        m[k++] = (2u << 16) | 17; m[k++] = 5301;                               // ShaderNonUniform
        m[k++] = (2u << 16) | 17; m[k++] = 5306;                               // UniformBufferArrayNonUniformIndexing
        { uint32_t x[8] = {(8u << 16) | 10u}; memcpy(x + 1, "SPV_EXT_descriptor_indexing", 28);
          for (int j = 0; j < 8; j++) m[k++] = x[j]; }
    }
    m[k++] = (3u << 16) | 14; m[k++] = 0; m[k++] = 1;                          // OpMemoryModel Logical GLSL450
    m[k++] = (7u << 16) | 15; m[k++] = 0; m[k++] = MAIN; m[k++] = 0x6e69616du; m[k++] = 0; m[k++] = V_IN; m[k++] = V_OUT;   // OpEntryPoint Vertex
    m[k++] = (4u << 16) | 71; m[k++] = V_IN; m[k++] = 30; m[k++] = 0;          // Location 0
    m[k++] = (4u << 16) | 71; m[k++] = V_OUT; m[k++] = 11; m[k++] = 0;         // BuiltIn Position
    m[k++] = (3u << 16) | 71; m[k++] = BLOCK; m[k++] = 2;                      // Block
    m[k++] = (5u << 16) | 72; m[k++] = BLOCK; m[k++] = 0; m[k++] = 35; m[k++] = 0;   // member 0 Offset 0
    m[k++] = (4u << 16) | 71; m[k++] = INNER; m[k++] = 6; m[k++] = 16;         // inner array ArrayStride 16
    m[k++] = (4u << 16) | 71; m[k++] = V_UBO; m[k++] = 34; m[k++] = 0;         // DescriptorSet 0
    m[k++] = (4u << 16) | 71; m[k++] = V_UBO; m[k++] = 33; m[k++] = 0;         // Binding 0
    if (kind == NUA_ALREADY) {
        m[k++] = (3u << 16) | 71; m[k++] = IDX; m[k++] = 5300;
        m[k++] = (3u << 16) | 71; m[k++] = AC; m[k++] = 5300;
    } else if (kind == NUA_PARTIAL) {
        m[k++] = (3u << 16) | 71; m[k++] = AC; m[k++] = 5300;
    }
    m[k++] = (2u << 16) | 19; m[k++] = VOID;
    m[k++] = (3u << 16) | 33; m[k++] = FNTY; m[k++] = VOID;
    m[k++] = (3u << 16) | 22; m[k++] = FLOAT; m[k++] = 32;
    m[k++] = (4u << 16) | 21; m[k++] = UINT; m[k++] = 32; m[k++] = 0;
    m[k++] = (4u << 16) | 23; m[k++] = VEC4; m[k++] = FLOAT; m[k++] = 4;
    m[k++] = (4u << 16) | 43; m[k++] = UINT; m[k++] = C4; m[k++] = 4;
    m[k++] = (4u << 16) | 43; m[k++] = UINT; m[k++] = C0; m[k++] = 0;
    m[k++] = (4u << 16) | 28; m[k++] = INNER; m[k++] = VEC4; m[k++] = C4;
    m[k++] = (3u << 16) | 30; m[k++] = BLOCK; m[k++] = INNER;
    m[k++] = (4u << 16) | 28; m[k++] = DESC; m[k++] = BLOCK; m[k++] = C4;
    m[k++] = (4u << 16) | 32; m[k++] = PTR_U_V4; m[k++] = 2; m[k++] = VEC4;
    m[k++] = (4u << 16) | 32; m[k++] = PTR_U_BLOCK; m[k++] = 2; m[k++] = BLOCK;
    m[k++] = (4u << 16) | 32; m[k++] = PTR_U_DESC; m[k++] = 2; m[k++] = DESC;
    m[k++] = (4u << 16) | 32; m[k++] = PTR_IN_U; m[k++] = 1; m[k++] = UINT;
    m[k++] = (4u << 16) | 32; m[k++] = PTR_OUT_V4; m[k++] = 3; m[k++] = VEC4;
    m[k++] = (4u << 16) | 59; m[k++] = PTR_IN_U; m[k++] = V_IN; m[k++] = 1;
    m[k++] = (4u << 16) | 59; m[k++] = PTR_OUT_V4; m[k++] = V_OUT; m[k++] = 3;
    m[k++] = (4u << 16) | 59; m[k++] = kind == NUA_SINGLE_BLOCK ? PTR_U_BLOCK : PTR_U_DESC; m[k++] = V_UBO; m[k++] = 2;
    m[k++] = (5u << 16) | 54; m[k++] = VOID; m[k++] = MAIN; m[k++] = 0; m[k++] = FNTY;
    m[k++] = (2u << 16) | 248; m[k++] = LABEL;
    m[k++] = (4u << 16) | 61; m[k++] = UINT; m[k++] = IDX; m[k++] = V_IN;
    if (kind == NUA_SINGLE_BLOCK) {
        m[k++] = (6u << 16) | 65; m[k++] = PTR_U_V4; m[k++] = AC; m[k++] = V_UBO; m[k++] = C0; m[k++] = IDX;
    } else if (kind == NUA_CONST_IDX_DYN_MEMBER) {
        m[k++] = (7u << 16) | 65; m[k++] = PTR_U_V4; m[k++] = AC; m[k++] = V_UBO; m[k++] = C0; m[k++] = C0; m[k++] = IDX;
    } else {
        m[k++] = (7u << 16) | 65; m[k++] = PTR_U_V4; m[k++] = AC; m[k++] = V_UBO; m[k++] = IDX; m[k++] = C0; m[k++] = C0;
    }
    m[k++] = (4u << 16) | 61; m[k++] = VEC4; m[k++] = VEC; m[k++] = AC;
    m[k++] = (3u << 16) | 62; m[k++] = V_OUT; m[k++] = VEC;
    m[k++] = (1u << 16) | 253;
    m[k++] = (1u << 16) | 56;
    return k;
}
// Minimal valid SPIR-V fragment shader for vka_spv_snap_clamp (the translator's shape, which glslangValidator folds away):
// OpImageQuerySizeLod of a sampled image at int(-1.0), int(2.0) and int(uv.x) — each through its own OpConvertFToS —
// the three sizes' x components converted back to float into a location-0 vec4 output. IDs are fixed (see the test).
static size_t build_snap_query(uint32_t *m) {
    enum { VOID = 1, FNTY = 2, FLOAT = 3, INT = 4, V2F = 5, V2I = 6, V4F = 7, PTR_IN = 8, PTR_OUT = 9, IMG = 10, SAMPIMG = 11, PTR_UC = 12,
           TEX = 13, UV = 14, OUT = 15, F_N1 = 16, F_P2 = 17, F_1 = 18, I_0 = 19, MAIN = 20, LABEL = 21, NEG = 22, POS = 23, UVV = 24, UX = 25,
           DYN = 26, SZ1 = 27, SZ2 = 28, SZ3 = 29, X1 = 30, X2 = 31, X3 = 32, FX1 = 33, FX2 = 34, FX3 = 35, VEC = 36, IMGLOAD = 37 };
    size_t k = 0;
    m[k++] = 0x07230203; m[k++] = 0x00010000; m[k++] = 0x0008000b; m[k++] = 38; m[k++] = 0;
    m[k++] = 2u << 16 | 17; m[k++] = 1;                                                     // OpCapability Shader
    m[k++] = 2u << 16 | 17; m[k++] = 50;                                                    // OpCapability ImageQuery
    m[k++] = 3u << 16 | 14; m[k++] = 0; m[k++] = 1;                                         // OpMemoryModel Logical GLSL450
    m[k++] = 7u << 16 | 15; m[k++] = 4; m[k++] = MAIN; m[k++] = 0x6e69616du; m[k++] = 0; m[k++] = UV; m[k++] = OUT;   // OpEntryPoint Fragment %MAIN "main" %UV %OUT
    m[k++] = 3u << 16 | 16; m[k++] = MAIN; m[k++] = 7;                                      // OpExecutionMode %MAIN OriginUpperLeft
    m[k++] = 4u << 16 | 71; m[k++] = TEX; m[k++] = 33; m[k++] = 0;                          // OpDecorate %TEX DescriptorSet 0
    m[k++] = 4u << 16 | 71; m[k++] = TEX; m[k++] = 34; m[k++] = 0;                          // OpDecorate %TEX Binding 0
    m[k++] = 4u << 16 | 71; m[k++] = UV; m[k++] = 30; m[k++] = 0;                           // OpDecorate %UV Location 0
    m[k++] = 4u << 16 | 71; m[k++] = OUT; m[k++] = 30; m[k++] = 0;                          // OpDecorate %OUT Location 0
    m[k++] = 2u << 16 | 19; m[k++] = VOID;                                                  // OpTypeVoid
    m[k++] = 3u << 16 | 33; m[k++] = FNTY; m[k++] = VOID;                                   // OpTypeFunction %FNTY %VOID
    m[k++] = 3u << 16 | 22; m[k++] = FLOAT; m[k++] = 32;                                    // OpTypeFloat 32
    m[k++] = 4u << 16 | 21; m[k++] = INT; m[k++] = 32; m[k++] = 1;                          // OpTypeInt 32 signed
    m[k++] = 4u << 16 | 23; m[k++] = V2F; m[k++] = FLOAT; m[k++] = 2;                       // OpTypeVector float 2
    m[k++] = 4u << 16 | 23; m[k++] = V2I; m[k++] = INT; m[k++] = 2;                         // OpTypeVector int 2
    m[k++] = 4u << 16 | 23; m[k++] = V4F; m[k++] = FLOAT; m[k++] = 4;                       // OpTypeVector float 4
    m[k++] = 9u << 16 | 25; m[k++] = IMG; m[k++] = FLOAT; m[k++] = 1; m[k++] = 0; m[k++] = 0; m[k++] = 0; m[k++] = 1; m[k++] = 0;   // OpTypeImage float 2D 0 0 0 1 Unknown
    m[k++] = 3u << 16 | 27; m[k++] = SAMPIMG; m[k++] = IMG;                                 // OpTypeSampledImage
    m[k++] = 4u << 16 | 32; m[k++] = PTR_UC; m[k++] = 0; m[k++] = IMG;                      // OpTypePointer UniformConstant %IMG (a plain image: OpImageQuerySizeLod's operand)
    m[k++] = 4u << 16 | 32; m[k++] = PTR_IN; m[k++] = 1; m[k++] = V2F;                      // OpTypePointer Input %V2F
    m[k++] = 4u << 16 | 32; m[k++] = PTR_OUT; m[k++] = 3; m[k++] = V4F;                     // OpTypePointer Output %V4F
    m[k++] = 4u << 16 | 43; m[k++] = FLOAT; m[k++] = F_N1; m[k++] = 0xbf800000u;            // OpConstant -1.0
    m[k++] = 4u << 16 | 43; m[k++] = FLOAT; m[k++] = F_P2; m[k++] = 0x40000000u;            // OpConstant 2.0
    m[k++] = 4u << 16 | 43; m[k++] = FLOAT; m[k++] = F_1; m[k++] = 0x3f800000u;             // OpConstant 1.0
    m[k++] = 4u << 16 | 43; m[k++] = INT; m[k++] = I_0; m[k++] = 0;                         // OpConstant int 0
    m[k++] = 4u << 16 | 59; m[k++] = PTR_UC; m[k++] = TEX; m[k++] = 0;                      // OpVariable %TEX
    m[k++] = 4u << 16 | 59; m[k++] = PTR_IN; m[k++] = UV; m[k++] = 1;                       // OpVariable %UV Input
    m[k++] = 4u << 16 | 59; m[k++] = PTR_OUT; m[k++] = OUT; m[k++] = 3;                     // OpVariable %OUT Output
    m[k++] = 5u << 16 | 54; m[k++] = VOID; m[k++] = MAIN; m[k++] = 0; m[k++] = FNTY;         // OpFunction
    m[k++] = 2u << 16 | 248; m[k++] = LABEL;                                                // OpLabel
    m[k++] = 4u << 16 | 110; m[k++] = INT; m[k++] = NEG; m[k++] = F_N1;                     // %NEG = OpConvertFToS %INT %F_N1
    m[k++] = 4u << 16 | 110; m[k++] = INT; m[k++] = POS; m[k++] = F_P2;                     // %POS = OpConvertFToS %INT %F_P2
    m[k++] = 4u << 16 | 61; m[k++] = V2F; m[k++] = UVV; m[k++] = UV;                         // %UVV = OpLoad %UV
    m[k++] = 5u << 16 | 81; m[k++] = FLOAT; m[k++] = UX; m[k++] = UVV; m[k++] = 0;           // %UX = OpCompositeExtract %UVV 0
    m[k++] = 4u << 16 | 110; m[k++] = INT; m[k++] = DYN; m[k++] = UX;                        // %DYN = OpConvertFToS %INT %UX
    m[k++] = 4u << 16 | 61; m[k++] = IMG; m[k++] = IMGLOAD; m[k++] = TEX;                   // %IMGLOAD = OpLoad %TEX
    m[k++] = 5u << 16 | 103; m[k++] = V2I; m[k++] = SZ1; m[k++] = IMGLOAD; m[k++] = NEG;     // %SZ1 = OpImageQuerySizeLod %IMGLOAD %NEG
    m[k++] = 5u << 16 | 103; m[k++] = V2I; m[k++] = SZ2; m[k++] = IMGLOAD; m[k++] = POS;     // %SZ2 = OpImageQuerySizeLod %IMGLOAD %POS
    m[k++] = 5u << 16 | 103; m[k++] = V2I; m[k++] = SZ3; m[k++] = IMGLOAD; m[k++] = DYN;     // %SZ3 = OpImageQuerySizeLod %IMGLOAD %DYN
    m[k++] = 5u << 16 | 81; m[k++] = INT; m[k++] = X1; m[k++] = SZ1; m[k++] = 0;             // %X1 = OpCompositeExtract %SZ1 0
    m[k++] = 5u << 16 | 81; m[k++] = INT; m[k++] = X2; m[k++] = SZ2; m[k++] = 0;
    m[k++] = 5u << 16 | 81; m[k++] = INT; m[k++] = X3; m[k++] = SZ3; m[k++] = 0;
    m[k++] = 4u << 16 | 111; m[k++] = FLOAT; m[k++] = FX1; m[k++] = X1;                      // OpConvertSToF
    m[k++] = 4u << 16 | 111; m[k++] = FLOAT; m[k++] = FX2; m[k++] = X2;
    m[k++] = 4u << 16 | 111; m[k++] = FLOAT; m[k++] = FX3; m[k++] = X3;
    m[k++] = 7u << 16 | 80; m[k++] = V4F; m[k++] = VEC; m[k++] = FX1; m[k++] = FX2; m[k++] = FX3; m[k++] = F_1;   // OpCompositeConstruct
    m[k++] = 3u << 16 | 62; m[k++] = OUT; m[k++] = VEC;                                     // OpStore %OUT %VEC
    m[k++] = 1u << 16 | 253;                                                                // OpReturn
    m[k++] = 1u << 16 | 56;                                                                 // OpFunctionEnd
    return k;
}

// Texture pool reads (vka_spv_pool_fb), glslangValidator -V --target-env vulkan1.1 of two pixel shaders that read the pool (set 1 binding 0) at an index from a storage buffer:
// SPV_PFB_FRAG  int t = int(rec.h[idx] & 0xFFFFFu); a = texture(sampler2D(pool[nonuniformEXT(t)], samp[0]), ...); a += the same ID with samp[1];
//               for (i < idx) a += texture(sampler2D(pool[nonuniformEXT(t + i)], samp[0]), ...); c = idx > 3u ? a : a * 2.0   (3 reads)
// SPV_PFB_DISCARD  one read of pool[t], then if (a.w < 0.5) discard   (a discard of its own: no early depth tests)
static const uint32_t SPV_PFB_FRAG[] = {
    0x07230203, 0x00010300, 0x0008000b, 0x0000006b, 0x00000000, 0x00020011, 0x00000001, 0x00020011, 0x000014b5, 0x00020011, 0x000014bb, 0x0008000a,
    0x5f565053, 0x5f545845, 0x63736564, 0x74706972, 0x695f726f, 0x7865646e, 0x00676e69, 0x0006000b, 0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e,
    0x00000000, 0x0003000e, 0x00000000, 0x00000001, 0x0007000f, 0x00000004, 0x00000004, 0x6e69616d, 0x00000000, 0x00000010, 0x0000005e, 0x00030010,
    0x00000004, 0x00000007, 0x00030003, 0x00000002, 0x000001c2, 0x00080004, 0x455f4c47, 0x6e5f5458, 0x6e756e6f, 0x726f6669, 0x75715f6d, 0x66696c61,
    0x00726569, 0x00040005, 0x00000004, 0x6e69616d, 0x00000000, 0x00030005, 0x00000008, 0x00006468, 0x00030005, 0x0000000a, 0x00000052, 0x00040006,
    0x0000000a, 0x00000000, 0x00000068, 0x00030005, 0x0000000c, 0x00636572, 0x00030005, 0x00000010, 0x00786469, 0x00030005, 0x00000016, 0x00000074,
    0x00030005, 0x0000001e, 0x00000061, 0x00040005, 0x00000023, 0x6c6f6f70, 0x00000000, 0x00040005, 0x0000002d, 0x706d6173, 0x00000000, 0x00030005,
    0x00000044, 0x00000069, 0x00030005, 0x0000005e, 0x00000063, 0x00040047, 0x00000009, 0x00000006, 0x00000004, 0x00030047, 0x0000000a, 0x00000002,
    0x00040048, 0x0000000a, 0x00000000, 0x00000018, 0x00050048, 0x0000000a, 0x00000000, 0x00000023, 0x00000000, 0x00030047, 0x0000000c, 0x00000018,
    0x00040047, 0x0000000c, 0x00000021, 0x00000000, 0x00040047, 0x0000000c, 0x00000022, 0x00000000, 0x00030047, 0x00000010, 0x0000000e, 0x00040047,
    0x00000010, 0x0000001e, 0x00000000, 0x00040047, 0x00000023, 0x00000021, 0x00000000, 0x00040047, 0x00000023, 0x00000022, 0x00000001, 0x00030047,
    0x00000025, 0x000014b4, 0x00030047, 0x00000027, 0x000014b4, 0x00030047, 0x00000028, 0x000014b4, 0x00040047, 0x0000002d, 0x00000021, 0x00000001,
    0x00040047, 0x0000002d, 0x00000022, 0x00000001, 0x00030047, 0x00000038, 0x000014b4, 0x00030047, 0x00000039, 0x000014b4, 0x00030047, 0x0000003a,
    0x000014b4, 0x00030047, 0x00000052, 0x000014b4, 0x00030047, 0x00000053, 0x000014b4, 0x00030047, 0x00000054, 0x000014b4, 0x00040047, 0x0000005e,
    0x0000001e, 0x00000000, 0x00020013, 0x00000002, 0x00030021, 0x00000003, 0x00000002, 0x00040015, 0x00000006, 0x00000020, 0x00000000, 0x00040020,
    0x00000007, 0x00000007, 0x00000006, 0x0003001d, 0x00000009, 0x00000006, 0x0003001e, 0x0000000a, 0x00000009, 0x00040020, 0x0000000b, 0x0000000c,
    0x0000000a, 0x0004003b, 0x0000000b, 0x0000000c, 0x0000000c, 0x00040015, 0x0000000d, 0x00000020, 0x00000001, 0x0004002b, 0x0000000d, 0x0000000e,
    0x00000000, 0x00040020, 0x0000000f, 0x00000001, 0x00000006, 0x0004003b, 0x0000000f, 0x00000010, 0x00000001, 0x00040020, 0x00000012, 0x0000000c,
    0x00000006, 0x00040020, 0x00000015, 0x00000007, 0x0000000d, 0x0004002b, 0x00000006, 0x00000018, 0x000fffff, 0x00030016, 0x0000001b, 0x00000020,
    0x00040017, 0x0000001c, 0x0000001b, 0x00000004, 0x00040020, 0x0000001d, 0x00000007, 0x0000001c, 0x00090019, 0x0000001f, 0x0000001b, 0x00000001,
    0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x00000000, 0x0004002b, 0x00000006, 0x00000020, 0x00100000, 0x0004001c, 0x00000021, 0x0000001f,
    0x00000020, 0x00040020, 0x00000022, 0x00000000, 0x00000021, 0x0004003b, 0x00000022, 0x00000023, 0x00000000, 0x00040020, 0x00000026, 0x00000000,
    0x0000001f, 0x0002001a, 0x00000029, 0x0004002b, 0x00000006, 0x0000002a, 0x00001000, 0x0004001c, 0x0000002b, 0x00000029, 0x0000002a, 0x00040020,
    0x0000002c, 0x00000000, 0x0000002b, 0x0004003b, 0x0000002c, 0x0000002d, 0x00000000, 0x00040020, 0x0000002e, 0x00000000, 0x00000029, 0x0003001b,
    0x00000031, 0x0000001f, 0x00040017, 0x00000033, 0x0000001b, 0x00000002, 0x0004002b, 0x0000001b, 0x00000034, 0x3f000000, 0x0005002c, 0x00000033,
    0x00000035, 0x00000034, 0x00000034, 0x0004002b, 0x0000000d, 0x0000003b, 0x00000001, 0x0004002b, 0x0000001b, 0x0000003f, 0x3e800000, 0x0005002c,
    0x00000033, 0x00000040, 0x0000003f, 0x0000003f, 0x00020014, 0x0000004d, 0x00040020, 0x0000005d, 0x00000003, 0x0000001c, 0x0004003b, 0x0000005d,
    0x0000005e, 0x00000003, 0x0004002b, 0x00000006, 0x00000060, 0x00000003, 0x0004002b, 0x0000001b, 0x00000068, 0x40000000, 0x00050036, 0x00000002,
    0x00000004, 0x00000000, 0x00000003, 0x000200f8, 0x00000005, 0x0004003b, 0x00000007, 0x00000008, 0x00000007, 0x0004003b, 0x00000015, 0x00000016,
    0x00000007, 0x0004003b, 0x0000001d, 0x0000001e, 0x00000007, 0x0004003b, 0x00000015, 0x00000044, 0x00000007, 0x0004003b, 0x0000001d, 0x00000062,
    0x00000007, 0x0004003d, 0x00000006, 0x00000011, 0x00000010, 0x00060041, 0x00000012, 0x00000013, 0x0000000c, 0x0000000e, 0x00000011, 0x0004003d,
    0x00000006, 0x00000014, 0x00000013, 0x0003003e, 0x00000008, 0x00000014, 0x0004003d, 0x00000006, 0x00000017, 0x00000008, 0x000500c7, 0x00000006,
    0x00000019, 0x00000017, 0x00000018, 0x0004007c, 0x0000000d, 0x0000001a, 0x00000019, 0x0003003e, 0x00000016, 0x0000001a, 0x0004003d, 0x0000000d,
    0x00000024, 0x00000016, 0x00040053, 0x0000000d, 0x00000025, 0x00000024, 0x00050041, 0x00000026, 0x00000027, 0x00000023, 0x00000025, 0x0004003d,
    0x0000001f, 0x00000028, 0x00000027, 0x00050041, 0x0000002e, 0x0000002f, 0x0000002d, 0x0000000e, 0x0004003d, 0x00000029, 0x00000030, 0x0000002f,
    0x00050056, 0x00000031, 0x00000032, 0x00000028, 0x00000030, 0x00050057, 0x0000001c, 0x00000036, 0x00000032, 0x00000035, 0x0003003e, 0x0000001e,
    0x00000036, 0x0004003d, 0x0000000d, 0x00000037, 0x00000016, 0x00040053, 0x0000000d, 0x00000038, 0x00000037, 0x00050041, 0x00000026, 0x00000039,
    0x00000023, 0x00000038, 0x0004003d, 0x0000001f, 0x0000003a, 0x00000039, 0x00050041, 0x0000002e, 0x0000003c, 0x0000002d, 0x0000003b, 0x0004003d,
    0x00000029, 0x0000003d, 0x0000003c, 0x00050056, 0x00000031, 0x0000003e, 0x0000003a, 0x0000003d, 0x00050057, 0x0000001c, 0x00000041, 0x0000003e,
    0x00000040, 0x0004003d, 0x0000001c, 0x00000042, 0x0000001e, 0x00050081, 0x0000001c, 0x00000043, 0x00000042, 0x00000041, 0x0003003e, 0x0000001e,
    0x00000043, 0x0003003e, 0x00000044, 0x0000000e, 0x000200f9, 0x00000045, 0x000200f8, 0x00000045, 0x000400f6, 0x00000047, 0x00000048, 0x00000000,
    0x000200f9, 0x00000049, 0x000200f8, 0x00000049, 0x0004003d, 0x0000000d, 0x0000004a, 0x00000044, 0x0004003d, 0x00000006, 0x0000004b, 0x00000010,
    0x0004007c, 0x0000000d, 0x0000004c, 0x0000004b, 0x000500b1, 0x0000004d, 0x0000004e, 0x0000004a, 0x0000004c, 0x000400fa, 0x0000004e, 0x00000046,
    0x00000047, 0x000200f8, 0x00000046, 0x0004003d, 0x0000000d, 0x0000004f, 0x00000016, 0x0004003d, 0x0000000d, 0x00000050, 0x00000044, 0x00050080,
    0x0000000d, 0x00000051, 0x0000004f, 0x00000050, 0x00040053, 0x0000000d, 0x00000052, 0x00000051, 0x00050041, 0x00000026, 0x00000053, 0x00000023,
    0x00000052, 0x0004003d, 0x0000001f, 0x00000054, 0x00000053, 0x00050041, 0x0000002e, 0x00000055, 0x0000002d, 0x0000000e, 0x0004003d, 0x00000029,
    0x00000056, 0x00000055, 0x00050056, 0x00000031, 0x00000057, 0x00000054, 0x00000056, 0x00050057, 0x0000001c, 0x00000058, 0x00000057, 0x00000035,
    0x0004003d, 0x0000001c, 0x00000059, 0x0000001e, 0x00050081, 0x0000001c, 0x0000005a, 0x00000059, 0x00000058, 0x0003003e, 0x0000001e, 0x0000005a,
    0x000200f9, 0x00000048, 0x000200f8, 0x00000048, 0x0004003d, 0x0000000d, 0x0000005b, 0x00000044, 0x00050080, 0x0000000d, 0x0000005c, 0x0000005b,
    0x0000003b, 0x0003003e, 0x00000044, 0x0000005c, 0x000200f9, 0x00000045, 0x000200f8, 0x00000047, 0x0004003d, 0x00000006, 0x0000005f, 0x00000010,
    0x000500ac, 0x0000004d, 0x00000061, 0x0000005f, 0x00000060, 0x000300f7, 0x00000064, 0x00000000, 0x000400fa, 0x00000061, 0x00000063, 0x00000066,
    0x000200f8, 0x00000063, 0x0004003d, 0x0000001c, 0x00000065, 0x0000001e, 0x0003003e, 0x00000062, 0x00000065, 0x000200f9, 0x00000064, 0x000200f8,
    0x00000066, 0x0004003d, 0x0000001c, 0x00000067, 0x0000001e, 0x0005008e, 0x0000001c, 0x00000069, 0x00000067, 0x00000068, 0x0003003e, 0x00000062,
    0x00000069, 0x000200f9, 0x00000064, 0x000200f8, 0x00000064, 0x0004003d, 0x0000001c, 0x0000006a, 0x00000062, 0x0003003e, 0x0000005e, 0x0000006a,
    0x000100fd, 0x00010038};
static const uint32_t SPV_PFB_DISCARD[] = {
    0x07230203, 0x00010300, 0x0008000b, 0x00000040, 0x00000000, 0x00020011, 0x00000001, 0x00020011, 0x000014b5, 0x00020011, 0x000014bb, 0x0008000a,
    0x5f565053, 0x5f545845, 0x63736564, 0x74706972, 0x695f726f, 0x7865646e, 0x00676e69, 0x0006000b, 0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e,
    0x00000000, 0x0003000e, 0x00000000, 0x00000001, 0x0007000f, 0x00000004, 0x00000004, 0x6e69616d, 0x00000000, 0x00000010, 0x0000003e, 0x00030010,
    0x00000004, 0x00000007, 0x00030003, 0x00000002, 0x000001c2, 0x00080004, 0x455f4c47, 0x6e5f5458, 0x6e756e6f, 0x726f6669, 0x75715f6d, 0x66696c61,
    0x00726569, 0x00040005, 0x00000004, 0x6e69616d, 0x00000000, 0x00030005, 0x00000008, 0x00000074, 0x00030005, 0x0000000b, 0x00000052, 0x00040006,
    0x0000000b, 0x00000000, 0x00000068, 0x00030005, 0x0000000d, 0x00636572, 0x00030005, 0x00000010, 0x00786469, 0x00030005, 0x0000001b, 0x00000061,
    0x00040005, 0x00000020, 0x6c6f6f70, 0x00000000, 0x00040005, 0x0000002a, 0x706d6173, 0x00000000, 0x00030005, 0x0000003e, 0x00000063, 0x00040047,
    0x0000000a, 0x00000006, 0x00000004, 0x00030047, 0x0000000b, 0x00000002, 0x00040048, 0x0000000b, 0x00000000, 0x00000018, 0x00050048, 0x0000000b,
    0x00000000, 0x00000023, 0x00000000, 0x00030047, 0x0000000d, 0x00000018, 0x00040047, 0x0000000d, 0x00000021, 0x00000000, 0x00040047, 0x0000000d,
    0x00000022, 0x00000000, 0x00030047, 0x00000010, 0x0000000e, 0x00040047, 0x00000010, 0x0000001e, 0x00000000, 0x00040047, 0x00000020, 0x00000021,
    0x00000000, 0x00040047, 0x00000020, 0x00000022, 0x00000001, 0x00030047, 0x00000022, 0x000014b4, 0x00030047, 0x00000024, 0x000014b4, 0x00030047,
    0x00000025, 0x000014b4, 0x00040047, 0x0000002a, 0x00000021, 0x00000001, 0x00040047, 0x0000002a, 0x00000022, 0x00000001, 0x00040047, 0x0000003e,
    0x0000001e, 0x00000000, 0x00020013, 0x00000002, 0x00030021, 0x00000003, 0x00000002, 0x00040015, 0x00000006, 0x00000020, 0x00000001, 0x00040020,
    0x00000007, 0x00000007, 0x00000006, 0x00040015, 0x00000009, 0x00000020, 0x00000000, 0x0003001d, 0x0000000a, 0x00000009, 0x0003001e, 0x0000000b,
    0x0000000a, 0x00040020, 0x0000000c, 0x0000000c, 0x0000000b, 0x0004003b, 0x0000000c, 0x0000000d, 0x0000000c, 0x0004002b, 0x00000006, 0x0000000e,
    0x00000000, 0x00040020, 0x0000000f, 0x00000001, 0x00000009, 0x0004003b, 0x0000000f, 0x00000010, 0x00000001, 0x00040020, 0x00000012, 0x0000000c,
    0x00000009, 0x0004002b, 0x00000009, 0x00000015, 0x000fffff, 0x00030016, 0x00000018, 0x00000020, 0x00040017, 0x00000019, 0x00000018, 0x00000004,
    0x00040020, 0x0000001a, 0x00000007, 0x00000019, 0x00090019, 0x0000001c, 0x00000018, 0x00000001, 0x00000000, 0x00000000, 0x00000000, 0x00000001,
    0x00000000, 0x0004002b, 0x00000009, 0x0000001d, 0x00100000, 0x0004001c, 0x0000001e, 0x0000001c, 0x0000001d, 0x00040020, 0x0000001f, 0x00000000,
    0x0000001e, 0x0004003b, 0x0000001f, 0x00000020, 0x00000000, 0x00040020, 0x00000023, 0x00000000, 0x0000001c, 0x0002001a, 0x00000026, 0x0004002b,
    0x00000009, 0x00000027, 0x00001000, 0x0004001c, 0x00000028, 0x00000026, 0x00000027, 0x00040020, 0x00000029, 0x00000000, 0x00000028, 0x0004003b,
    0x00000029, 0x0000002a, 0x00000000, 0x00040020, 0x0000002b, 0x00000000, 0x00000026, 0x0003001b, 0x0000002e, 0x0000001c, 0x00040017, 0x00000030,
    0x00000018, 0x00000002, 0x0004002b, 0x00000018, 0x00000031, 0x3f000000, 0x0005002c, 0x00000030, 0x00000032, 0x00000031, 0x00000031, 0x0004002b,
    0x00000009, 0x00000034, 0x00000003, 0x00040020, 0x00000035, 0x00000007, 0x00000018, 0x00020014, 0x00000038, 0x00040020, 0x0000003d, 0x00000003,
    0x00000019, 0x0004003b, 0x0000003d, 0x0000003e, 0x00000003, 0x00050036, 0x00000002, 0x00000004, 0x00000000, 0x00000003, 0x000200f8, 0x00000005,
    0x0004003b, 0x00000007, 0x00000008, 0x00000007, 0x0004003b, 0x0000001a, 0x0000001b, 0x00000007, 0x0004003d, 0x00000009, 0x00000011, 0x00000010,
    0x00060041, 0x00000012, 0x00000013, 0x0000000d, 0x0000000e, 0x00000011, 0x0004003d, 0x00000009, 0x00000014, 0x00000013, 0x000500c7, 0x00000009,
    0x00000016, 0x00000014, 0x00000015, 0x0004007c, 0x00000006, 0x00000017, 0x00000016, 0x0003003e, 0x00000008, 0x00000017, 0x0004003d, 0x00000006,
    0x00000021, 0x00000008, 0x00040053, 0x00000006, 0x00000022, 0x00000021, 0x00050041, 0x00000023, 0x00000024, 0x00000020, 0x00000022, 0x0004003d,
    0x0000001c, 0x00000025, 0x00000024, 0x00050041, 0x0000002b, 0x0000002c, 0x0000002a, 0x0000000e, 0x0004003d, 0x00000026, 0x0000002d, 0x0000002c,
    0x00050056, 0x0000002e, 0x0000002f, 0x00000025, 0x0000002d, 0x00050057, 0x00000019, 0x00000033, 0x0000002f, 0x00000032, 0x0003003e, 0x0000001b,
    0x00000033, 0x00050041, 0x00000035, 0x00000036, 0x0000001b, 0x00000034, 0x0004003d, 0x00000018, 0x00000037, 0x00000036, 0x000500b8, 0x00000038,
    0x00000039, 0x00000037, 0x00000031, 0x000300f7, 0x0000003b, 0x00000000, 0x000400fa, 0x00000039, 0x0000003a, 0x0000003b, 0x000200f8, 0x0000003a,
    0x000100fc, 0x000200f8, 0x0000003b, 0x0004003d, 0x00000019, 0x0000003f, 0x0000001b, 0x0003003e, 0x0000003e, 0x0000003f, 0x000100fd, 0x00010038};
// A pixel shader's inputs for another earlier stage (vka_spv_input_remap), glslangValidator -V --target-env vulkan1.1 of:
//   layout(location = 5) in vec4 uv; layout(location = 0) noperspective in vec4 fade; layout(location = 6) in vec4 tint; layout(location = 0) out vec4 o;
//   if (uv.x + fade.x < 0.5) discard; o = tint * uv.y;
static const uint32_t SPV_REMAP_FRAG[] = {
    0x07230203, 0x00010300, 0x0008000b, 0x00000021, 0x00000000, 0x00020011, 0x00000001, 0x0006000b, 0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e,
    0x00000000, 0x0003000e, 0x00000000, 0x00000001, 0x0009000f, 0x00000004, 0x00000004, 0x6e69616d, 0x00000000, 0x00000009, 0x0000000f, 0x0000001a,
    0x0000001b, 0x00030010, 0x00000004, 0x00000007, 0x00030003, 0x00000002, 0x000001c2, 0x00040005, 0x00000004, 0x6e69616d, 0x00000000, 0x00030005,
    0x00000009, 0x00007675, 0x00040005, 0x0000000f, 0x65646166, 0x00000000, 0x00030005, 0x0000001a, 0x0000006f, 0x00040005, 0x0000001b, 0x746e6974,
    0x00000000, 0x00040047, 0x00000009, 0x0000001e, 0x00000005, 0x00030047, 0x0000000f, 0x0000000d, 0x00040047, 0x0000000f, 0x0000001e, 0x00000000,
    0x00040047, 0x0000001a, 0x0000001e, 0x00000000, 0x00040047, 0x0000001b, 0x0000001e, 0x00000006, 0x00020013, 0x00000002, 0x00030021, 0x00000003,
    0x00000002, 0x00030016, 0x00000006, 0x00000020, 0x00040017, 0x00000007, 0x00000006, 0x00000004, 0x00040020, 0x00000008, 0x00000001, 0x00000007,
    0x0004003b, 0x00000008, 0x00000009, 0x00000001, 0x00040015, 0x0000000a, 0x00000020, 0x00000000, 0x0004002b, 0x0000000a, 0x0000000b, 0x00000000,
    0x00040020, 0x0000000c, 0x00000001, 0x00000006, 0x0004003b, 0x00000008, 0x0000000f, 0x00000001, 0x0004002b, 0x00000006, 0x00000013, 0x3f000000,
    0x00020014, 0x00000014, 0x00040020, 0x00000019, 0x00000003, 0x00000007, 0x0004003b, 0x00000019, 0x0000001a, 0x00000003, 0x0004003b, 0x00000008,
    0x0000001b, 0x00000001, 0x0004002b, 0x0000000a, 0x0000001d, 0x00000001, 0x00050036, 0x00000002, 0x00000004, 0x00000000, 0x00000003, 0x000200f8,
    0x00000005, 0x00050041, 0x0000000c, 0x0000000d, 0x00000009, 0x0000000b, 0x0004003d, 0x00000006, 0x0000000e, 0x0000000d, 0x00050041, 0x0000000c,
    0x00000010, 0x0000000f, 0x0000000b, 0x0004003d, 0x00000006, 0x00000011, 0x00000010, 0x00050081, 0x00000006, 0x00000012, 0x0000000e, 0x00000011,
    0x000500b8, 0x00000014, 0x00000015, 0x00000012, 0x00000013, 0x000300f7, 0x00000017, 0x00000000, 0x000400fa, 0x00000015, 0x00000016, 0x00000017,
    0x000200f8, 0x00000016, 0x000100fc, 0x000200f8, 0x00000017, 0x0004003d, 0x00000007, 0x0000001c, 0x0000001b, 0x00050041, 0x0000000c, 0x0000001e,
    0x00000009, 0x0000001d, 0x0004003d, 0x00000006, 0x0000001f, 0x0000001e, 0x0005008e, 0x00000007, 0x00000020, 0x0000001c, 0x0000001f, 0x0003003e,
    0x0000001a, 0x00000020, 0x000100fd, 0x00010038};
// vka_spv_table_pool: glslangValidator -V --target-env vulkan1.1 of a pixel shader that picks a cube map from a 32-element array over a table of handles
// in a uniform buffer, with the translator's clamp of the index:
//   layout(set = 0, binding = 1, std140) uniform U { vec4 m[4096]; } u;  layout(set = 0, binding = 2) uniform samplerCube t[32];
//   layout(location = 0) in vec3 d;  layout(location = 1) flat in uint k;  layout(location = 0) out vec4 o;
//   void main() { o = textureLod(t[int(min(k, 31u))], d, 0.0) + textureLod(t[int(min(k + 1u, 31u))], d, 0.0).xxxx; }
static const uint32_t tab_frag[] = {   // glslang 16.6.0, vulkan1.1, of the GLSL in the comment above
    0x07230203, 0x00010300, 0x0008000b, 0x00000031, 0x00000000, 0x00020011, 0x00000001, 0x0006000b, 0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e,
    0x00000000, 0x0003000e, 0x00000000, 0x00000001, 0x0008000f, 0x00000004, 0x00000004, 0x6e69616d, 0x00000000, 0x00000009, 0x00000012, 0x0000001d,
    0x00030010, 0x00000004, 0x00000007, 0x00030003, 0x00000002, 0x000001c2, 0x00040005, 0x00000004, 0x6e69616d, 0x00000000, 0x00030005, 0x00000009,
    0x0000006f, 0x00030005, 0x00000010, 0x00000074, 0x00030005, 0x00000012, 0x0000006b, 0x00030005, 0x0000001d, 0x00000064, 0x00030005, 0x0000002e,
    0x00000055, 0x00040006, 0x0000002e, 0x00000000, 0x0000006d, 0x00030005, 0x00000030, 0x00000075, 0x00040047, 0x00000009, 0x0000001e, 0x00000000,
    0x00040047, 0x00000010, 0x00000021, 0x00000002, 0x00040047, 0x00000010, 0x00000022, 0x00000000, 0x00030047, 0x00000012, 0x0000000e, 0x00040047,
    0x00000012, 0x0000001e, 0x00000001, 0x00040047, 0x0000001d, 0x0000001e, 0x00000000, 0x00040047, 0x0000002d, 0x00000006, 0x00000010, 0x00030047,
    0x0000002e, 0x00000002, 0x00050048, 0x0000002e, 0x00000000, 0x00000023, 0x00000000, 0x00040047, 0x00000030, 0x00000021, 0x00000001, 0x00040047,
    0x00000030, 0x00000022, 0x00000000, 0x00020013, 0x00000002, 0x00030021, 0x00000003, 0x00000002, 0x00030016, 0x00000006, 0x00000020, 0x00040017,
    0x00000007, 0x00000006, 0x00000004, 0x00040020, 0x00000008, 0x00000003, 0x00000007, 0x0004003b, 0x00000008, 0x00000009, 0x00000003, 0x00090019,
    0x0000000a, 0x00000006, 0x00000003, 0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x00000000, 0x0003001b, 0x0000000b, 0x0000000a, 0x00040015,
    0x0000000c, 0x00000020, 0x00000000, 0x0004002b, 0x0000000c, 0x0000000d, 0x00000020, 0x0004001c, 0x0000000e, 0x0000000b, 0x0000000d, 0x00040020,
    0x0000000f, 0x00000000, 0x0000000e, 0x0004003b, 0x0000000f, 0x00000010, 0x00000000, 0x00040020, 0x00000011, 0x00000001, 0x0000000c, 0x0004003b,
    0x00000011, 0x00000012, 0x00000001, 0x0004002b, 0x0000000c, 0x00000014, 0x0000001f, 0x00040015, 0x00000016, 0x00000020, 0x00000001, 0x00040020,
    0x00000018, 0x00000000, 0x0000000b, 0x00040017, 0x0000001b, 0x00000006, 0x00000003, 0x00040020, 0x0000001c, 0x00000001, 0x0000001b, 0x0004003b,
    0x0000001c, 0x0000001d, 0x00000001, 0x0004002b, 0x00000006, 0x0000001f, 0x00000000, 0x0004002b, 0x0000000c, 0x00000022, 0x00000001, 0x0004002b,
    0x0000000c, 0x0000002c, 0x00001000, 0x0004001c, 0x0000002d, 0x00000007, 0x0000002c, 0x0003001e, 0x0000002e, 0x0000002d, 0x00040020, 0x0000002f,
    0x00000002, 0x0000002e, 0x0004003b, 0x0000002f, 0x00000030, 0x00000002, 0x00050036, 0x00000002, 0x00000004, 0x00000000, 0x00000003, 0x000200f8,
    0x00000005, 0x0004003d, 0x0000000c, 0x00000013, 0x00000012, 0x0007000c, 0x0000000c, 0x00000015, 0x00000001, 0x00000026, 0x00000013, 0x00000014,
    0x0004007c, 0x00000016, 0x00000017, 0x00000015, 0x00050041, 0x00000018, 0x00000019, 0x00000010, 0x00000017, 0x0004003d, 0x0000000b, 0x0000001a,
    0x00000019, 0x0004003d, 0x0000001b, 0x0000001e, 0x0000001d, 0x00070058, 0x00000007, 0x00000020, 0x0000001a, 0x0000001e, 0x00000002, 0x0000001f,
    0x0004003d, 0x0000000c, 0x00000021, 0x00000012, 0x00050080, 0x0000000c, 0x00000023, 0x00000021, 0x00000022, 0x0007000c, 0x0000000c, 0x00000024,
    0x00000001, 0x00000026, 0x00000023, 0x00000014, 0x0004007c, 0x00000016, 0x00000025, 0x00000024, 0x00050041, 0x00000018, 0x00000026, 0x00000010,
    0x00000025, 0x0004003d, 0x0000000b, 0x00000027, 0x00000026, 0x0004003d, 0x0000001b, 0x00000028, 0x0000001d, 0x00070058, 0x00000007, 0x00000029,
    0x00000027, 0x00000028, 0x00000002, 0x0000001f, 0x0009004f, 0x00000007, 0x0000002a, 0x00000029, 0x00000029, 0x00000000, 0x00000000, 0x00000000,
    0x00000000, 0x00050081, 0x00000007, 0x0000002b, 0x00000020, 0x0000002a, 0x0003003e, 0x00000009, 0x0000002b, 0x000100fd, 0x00010038};

// Whether a variable is decorated Location loc (*var: the first one), and a global variable's storage class (-1: none)
static int loc_of(const uint32_t *w, size_t n, uint32_t loc, uint32_t *var) {
    for (size_t i = 5; i < n && (w[i] >> 16); i += w[i] >> 16) if ((w[i] & 0xffff) == 71 && (w[i] >> 16) >= 4 && w[i + 2] == 30 && w[i + 3] == loc) { if (var) *var = w[i + 1]; return 1; }
    return 0;
}
static int storage_of(const uint32_t *w, size_t n, uint32_t var) {
    for (size_t i = 5; i < n && (w[i] >> 16); i += w[i] >> 16) if ((w[i] & 0xffff) == 59 && w[i + 2] == var) return (int)w[i + 3];
    return -1;
}
int main(void) {
    int val = have_val();
    size_t n = sizeof SPV_TRI_VERT / 4, on = 0; char err[200] = "";
    uint32_t *o = vka_spv_vin_retype(SPV_TRI_VERT, n, 1, 2, &on, err, sizeof err);
    CHECK(o, "selftest vertex shader not rewritten: %s", err);
    if (o) {
        CHECK(o[3] > SPV_TRI_VERT[3], "bound grows (%u → %u)", SPV_TRI_VERT[3], o[3]);
        CHECK(count_op(o, on, 124) >= count_op(SPV_TRI_VERT, n, 124) + 2, "a bitcast after each load of the two inputs");
        CHECK(count_op(o, on, 21) >= 2, "an int type of each signedness");
        if (val) CHECK(validate(o, on, "selftest vertex"), "valid SPIR-V");
        free(o);
    }
    CHECK(!vka_spv_vin_retype(SPV_TRI_VERT, n, 4, 0, &on, err, sizeof err), "a location the module does not read is refused");
    CHECK(!vka_spv_vin_retype(SPV_TRI_VERT, n, 1, 1, &on, err, sizeof err), "a location both uint and int is refused");
    {   // vka_spv_subgroup_rows: a module decorating BuiltIn SubgroupId (40) or NumSubgroups (38) addresses whole subgroups; SubgroupLocalInvocationId (41) alone does not
        uint32_t m[] = {0x07230203, 0x00010300, 0, 8, 0, 2u << 16 | 17, 1, 4u << 16 | 71, 5, 11, 41, 4u << 16 | 71, 6, 11, 40};   // OpCapability Shader; OpDecorate %5/%6 BuiltIn
        CHECK(vka_spv_subgroup_rows(m, sizeof m / 4), "SubgroupId found");
        m[14] = 38; CHECK(vka_spv_subgroup_rows(m, sizeof m / 4), "NumSubgroups found");
        m[14] = 36; CHECK(!vka_spv_subgroup_rows(m, sizeof m / 4), "SubgroupSize and SubgroupLocalInvocationId only: not found");
        CHECK(!vka_spv_subgroup_rows(SPV_TRI_VERT, n), "the selftest vertex shader: not found");
        m[14] = 40; m[11] = 0; CHECK(!vka_spv_subgroup_rows(m, sizeof m / 4), "a zero-length instruction before the decoration: not found");
    }
    {   // A float colour output into an integer target (vka_spv_fout_retype): the selftest's fragment shader, its vec4 output at location 0 as uvec4 / ivec4
        size_t fn = sizeof SPV_TRI_FRAG / 4;
        for (int c = 0; c < 2; c++) {
            uint32_t *f = vka_spv_fout_retype(SPV_TRI_FRAG, fn, c ? 0 : 1, c ? 1 : 0, &on, err, sizeof err);
            CHECK(f, "selftest fragment shader output not retyped (%s): %s", c ? "int" : "uint", err);
            if (!f) continue;
            CHECK(count_op(f, on, 124) >= count_op(SPV_TRI_FRAG, fn, 124) + 1, "a bitcast before each store of the output");
            CHECK(count_op(f, on, 21) >= 1, "an integer type");
            if (val) CHECK(validate(f, on, c ? "selftest fragment (int)" : "selftest fragment (uint)"), "valid SPIR-V");
            free(f);
        }
        CHECK(!vka_spv_fout_retype(SPV_TRI_FRAG, fn, 2, 0, &on, err, sizeof err), "a location the module does not write is refused");
        CHECK(!vka_spv_fout_retype(SPV_TRI_FRAG, fn, 1, 1, &on, err, sizeof err), "a location both uint and int is refused");
    }
    {   // The components a pixel shader's colour outputs write (vka_spv_fout_comps): the selftest's whole vec4 store, and a module that stores only z and w of location 0
        uint8_t m[8]; size_t fn = sizeof SPV_TRI_FRAG / 4;
        CHECK(!vka_spv_fout_comps(SPV_TRI_FRAG, fn, m) && m[0] == 0xf && !m[1], "selftest fragment: location 0 all four components (%x %x)", m[0], m[1]);
        // ids: 1 float, 2 vec4, 3 ptr Output vec4, 4 ptr Output float, 5 int, 6 const 2, 7 const 3, 8 the output, 9 / 10 chains, 11 const 1.0, 12 void, 13 fn type, 14 fn, 15 label
        static const uint32_t zw[] = {0x07230203, 0x00010000, 0, 16, 0,
            4u << 16 | 71, 8, 30, 0,                    // OpDecorate %8 Location 0
            3u << 16 | 22, 1, 32,                       // OpTypeFloat
            4u << 16 | 23, 2, 1, 4,                     // OpTypeVector %2 %1 4
            4u << 16 | 32, 3, 3, 2, 4u << 16 | 32, 4, 3, 1,
            4u << 16 | 21, 5, 32, 1,
            4u << 16 | 43, 5, 6, 2, 4u << 16 | 43, 5, 7, 3, 4u << 16 | 43, 1, 11, 0x3f800000,
            4u << 16 | 59, 3, 8, 3,                     // OpVariable %3 %8 Output
            2u << 16 | 19, 12, 3u << 16 | 33, 13, 12,
            5u << 16 | 54, 12, 14, 0, 13, 2u << 16 | 248, 15,
            5u << 16 | 65, 4, 9, 8, 6, 3u << 16 | 62, 9, 11,    // z
            5u << 16 | 65, 4, 10, 8, 7, 3u << 16 | 62, 10, 11,  // w
            1u << 16 | 253, 1u << 16 | 56};
        CHECK(!vka_spv_fout_comps(zw, sizeof zw / 4, m) && m[0] == 0xc, "stores into z and w only: mask %x", m[0]);
    }
    {   // vka_spv_precise_depth: depth = fma(product, k, product) + k, with a precise product and a separate colour add
        static const uint32_t shader[] = {
            0x07230203, 0x00010000, 0x00070000, 0x00000010, 0x00000000, 0x00020011, 0x00000001, 0x0006000b,
            0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e, 0x00000000, 0x0003000e, 0x00000000, 0x00000001,
            0x0007000f, 0x00000004, 0x00000002, 0x6e69616d, 0x00000000, 0x00000003, 0x00000004, 0x00030010,
            0x00000002, 0x00000007, 0x00030010, 0x00000002, 0x0000000c, 0x00040047, 0x00000003, 0x0000000b,
            0x00000016, 0x00040047, 0x00000004, 0x0000001e, 0x00000000, 0x00030047, 0x0000000c, 0x0000002a,
            0x00020013, 0x00000005, 0x00030021, 0x00000006, 0x00000005, 0x00030016, 0x00000007, 0x00000020,
            0x00040020, 0x00000008, 0x00000003, 0x00000007, 0x0004003b, 0x00000008, 0x00000003, 0x00000003,
            0x0004003b, 0x00000008, 0x00000004, 0x00000003, 0x0004002b, 0x00000007, 0x00000009, 0x3f000000,
            0x0004002b, 0x00000007, 0x0000000a, 0x3dfbe76d, 0x00050036, 0x00000005, 0x00000002, 0x00000000,
            0x00000006, 0x000200f8, 0x0000000b, 0x00050085, 0x00000007, 0x0000000c, 0x00000009, 0x0000000a,
            0x0008000c, 0x00000007, 0x0000000d, 0x00000001, 0x00000032, 0x0000000c, 0x00000009, 0x0000000c,
            0x00050081, 0x00000007, 0x0000000e, 0x0000000d, 0x00000009, 0x00050081, 0x00000007, 0x0000000f,
            0x0000000a, 0x0000000a, 0x0003003e, 0x00000003, 0x0000000e, 0x0003003e, 0x00000004, 0x0000000f,
            0x000100fd, 0x00010038};
        size_t words = sizeof shader / sizeof *shader, patched_words = 0;
        uint32_t *patched = vka_spv_precise_depth(shader, words, &patched_words);
        CHECK(patched && patched_words == words + 6, "two new depth precision decorations");
        if (patched) {
            unsigned count[16] = {0};
            for (size_t i = 5; i < patched_words; i += patched[i] >> 16)
                if (patched[i] == ((3u << 16) | 71u) && patched[i + 2] == 42 && patched[i + 1] < 16) count[patched[i + 1]]++;
            CHECK(count[12] == 1 && count[13] == 1 && count[14] == 1 && !count[15], "only the depth expression is precise");
            CHECK(!vka_spv_precise_depth(patched, patched_words, &words), "depth precision is idempotent");
            if (val) CHECK(validate(patched, patched_words, "precise depth"), "valid precise depth SPIR-V");
            free(patched);
        }
    }
    {   // vka_spv_quad_shfl: pixel shader with BFLY 1, BFLY 2 and IDX 0 under mask 0x1c03 (inside a quad) and BFLY 4 under 0x1f (across quads)
        static const uint32_t QSHFL_FRAG[] = {
            0x07230203, 0x00010600, 0x00070000, 0x00000064, 0x00000000, 0x00020011, 0x00000001, 0x00020011, 0x00000041, 0x0003000e, 0x00000000, 0x00000001,
            0x0008000f, 0x00000004, 0x00000001, 0x6e69616d, 0x00000000, 0x00000002, 0x00000003, 0x00000004, 0x00030010, 0x00000001, 0x00000007, 0x00040047,
            0x00000002, 0x0000000b, 0x00000029, 0x00030047, 0x00000002, 0x0000000e, 0x00040047, 0x00000003, 0x0000000b, 0x0000000f, 0x00040047, 0x00000004,
            0x0000001e, 0x00000000, 0x00020013, 0x00000005, 0x00030021, 0x00000006, 0x00000005, 0x00040015, 0x00000007, 0x00000020, 0x00000001, 0x00040015,
            0x00000008, 0x00000020, 0x00000000, 0x00030016, 0x00000009, 0x00000020, 0x00020014, 0x0000000a, 0x00040017, 0x0000000b, 0x00000009, 0x00000004,
            0x00040020, 0x0000000c, 0x00000007, 0x00000007, 0x00040020, 0x0000000d, 0x00000001, 0x00000008, 0x00040020, 0x0000000e, 0x00000001, 0x0000000b,
            0x00040020, 0x0000000f, 0x00000001, 0x00000009, 0x00040020, 0x00000010, 0x00000003, 0x0000000b, 0x00070021, 0x00000011, 0x00000007, 0x00000007,
            0x00000007, 0x00000007, 0x0000000c, 0x0004003b, 0x0000000d, 0x00000002, 0x00000001, 0x0004003b, 0x0000000e, 0x00000003, 0x00000001, 0x0004003b,
            0x00000010, 0x00000004, 0x00000003, 0x0004002b, 0x00000007, 0x00000012, 0x00000000, 0x0004002b, 0x00000007, 0x00000013, 0x00000001, 0x0004002b,
            0x00000007, 0x00000014, 0x00000002, 0x0004002b, 0x00000007, 0x00000015, 0x00000004, 0x0004002b, 0x00000007, 0x00000016, 0x00000008, 0x0004002b,
            0x00000007, 0x00000017, 0x0000001f, 0x0004002b, 0x00000007, 0x00000018, 0x00000060, 0x0004002b, 0x00000007, 0x00000019, 0xffffffff, 0x0004002b,
            0x00000007, 0x0000001a, 0x00001c03, 0x0004002b, 0x00000007, 0x0000001b, 0x0000001f, 0x0004002b, 0x00000008, 0x0000001c, 0x00000003, 0x00050036,
            0x00000005, 0x00000001, 0x00000000, 0x00000006, 0x000200f8, 0x0000001d, 0x0004003b, 0x0000000c, 0x0000001e, 0x00000007, 0x00050041, 0x0000000f,
            0x0000001f, 0x00000003, 0x00000012, 0x0004003d, 0x00000009, 0x00000020, 0x0000001f, 0x0004007c, 0x00000007, 0x00000021, 0x00000020, 0x00080039,
            0x00000007, 0x00000022, 0x00000023, 0x00000021, 0x00000013, 0x0000001a, 0x0000001e, 0x00080039, 0x00000007, 0x00000024, 0x00000023, 0x00000021,
            0x00000014, 0x0000001a, 0x0000001e, 0x00080039, 0x00000007, 0x00000025, 0x00000026, 0x00000021, 0x00000012, 0x0000001a, 0x0000001e, 0x00080039,
            0x00000007, 0x00000027, 0x00000023, 0x00000021, 0x00000015, 0x0000001b, 0x0000001e, 0x0004007c, 0x00000009, 0x00000028, 0x00000022, 0x0004007c,
            0x00000009, 0x00000029, 0x00000024, 0x0004007c, 0x00000009, 0x0000002a, 0x00000025, 0x0004007c, 0x00000009, 0x0000002b, 0x00000027, 0x00070050,
            0x0000000b, 0x0000002c, 0x00000028, 0x00000029, 0x0000002a, 0x0000002b, 0x0003003e, 0x00000004, 0x0000002c, 0x000100fd, 0x00010038, 0x00050036,
            0x00000007, 0x00000023, 0x00000000, 0x00000011, 0x00030037, 0x00000007, 0x0000002d, 0x00030037, 0x00000007, 0x0000002e, 0x00030037, 0x00000007,
            0x0000002f, 0x00030037, 0x0000000c, 0x00000030, 0x000200f8, 0x00000031, 0x000500c7, 0x00000007, 0x00000032, 0x0000002f, 0x00000017, 0x000500c2,
            0x00000007, 0x00000033, 0x0000002f, 0x00000016, 0x000500c7, 0x00000007, 0x00000034, 0x00000033, 0x00000017, 0x0004003d, 0x00000008, 0x00000035,
            0x00000002, 0x0004007c, 0x00000007, 0x00000036, 0x00000035, 0x000500c7, 0x00000007, 0x00000037, 0x00000036, 0x00000017, 0x000500c7, 0x00000007,
            0x00000038, 0x00000037, 0x00000034, 0x000400c8, 0x00000007, 0x00000039, 0x00000034, 0x000500c7, 0x00000007, 0x0000003a, 0x00000032, 0x00000039,
            0x000500c5, 0x00000007, 0x0000003b, 0x0000003a, 0x00000038, 0x000500c6, 0x00000007, 0x0000003c, 0x00000037, 0x0000002e, 0x0004007c, 0x00000008,
            0x0000003d, 0x0000003c, 0x0004007c, 0x00000008, 0x0000003e, 0x0000003b, 0x000500b2, 0x0000000a, 0x0000003f, 0x0000003d, 0x0000003e, 0x000600a9,
            0x00000007, 0x00000040, 0x0000003f, 0x00000019, 0x00000012, 0x0003003e, 0x00000030, 0x00000040, 0x000500c7, 0x00000007, 0x00000041, 0x00000036,
            0x00000018, 0x000500c5, 0x00000007, 0x00000042, 0x00000041, 0x0000003c, 0x0004007c, 0x00000009, 0x00000043, 0x0000002d, 0x0004007c, 0x00000008,
            0x00000044, 0x00000042, 0x00060159, 0x00000009, 0x00000045, 0x0000001c, 0x00000043, 0x00000044, 0x0004007c, 0x00000007, 0x00000046, 0x00000045,
            0x000600a9, 0x00000007, 0x00000047, 0x0000003f, 0x00000046, 0x0000002d, 0x000200fe, 0x00000047, 0x00010038, 0x00050036, 0x00000007, 0x00000026,
            0x00000000, 0x00000011, 0x00030037, 0x00000007, 0x00000048, 0x00030037, 0x00000007, 0x00000049, 0x00030037, 0x00000007, 0x0000004a, 0x00030037,
            0x0000000c, 0x0000004b, 0x000200f8, 0x0000004c, 0x000500c7, 0x00000007, 0x0000004d, 0x0000004a, 0x00000017, 0x000500c2, 0x00000007, 0x0000004e,
            0x0000004a, 0x00000016, 0x000500c7, 0x00000007, 0x0000004f, 0x0000004e, 0x00000017, 0x0004003d, 0x00000008, 0x00000050, 0x00000002, 0x0004007c,
            0x00000007, 0x00000051, 0x00000050, 0x000500c7, 0x00000007, 0x00000052, 0x00000051, 0x00000017, 0x000500c7, 0x00000007, 0x00000053, 0x00000052,
            0x0000004f, 0x000400c8, 0x00000007, 0x00000054, 0x0000004f, 0x000500c7, 0x00000007, 0x00000055, 0x0000004d, 0x00000054, 0x000500c5, 0x00000007,
            0x00000056, 0x00000055, 0x00000053, 0x000500c7, 0x00000007, 0x00000057, 0x00000049, 0x00000054, 0x000500c5, 0x00000007, 0x00000058, 0x00000057,
            0x00000053, 0x0004007c, 0x00000008, 0x00000059, 0x00000058, 0x0004007c, 0x00000008, 0x0000005a, 0x00000056, 0x000500b2, 0x0000000a, 0x0000005b,
            0x00000059, 0x0000005a, 0x000600a9, 0x00000007, 0x0000005c, 0x0000005b, 0x00000019, 0x00000012, 0x0003003e, 0x0000004b, 0x0000005c, 0x000500c7,
            0x00000007, 0x0000005d, 0x00000051, 0x00000018, 0x000500c5, 0x00000007, 0x0000005e, 0x0000005d, 0x00000058, 0x0004007c, 0x00000009, 0x0000005f,
            0x00000048, 0x0004007c, 0x00000008, 0x00000060, 0x0000005e, 0x00060159, 0x00000009, 0x00000061, 0x0000001c, 0x0000005f, 0x00000060, 0x0004007c,
            0x00000007, 0x00000062, 0x00000061, 0x000600a9, 0x00000007, 0x00000063, 0x0000005b, 0x00000062, 0x00000048, 0x000200fe, 0x00000063, 0x00010038};
        size_t qn = sizeof QSHFL_FRAG / 4, qo = 0; int sites = 0; err[0] = 0;
        uint32_t *x = vka_spv_quad_shfl(QSHFL_FRAG, qn, 0, &qo, &sites, err, sizeof err);
        CHECK(x && sites == 3, "quad shuffles: %d calls made quad operations (%s)", sites, err);
        if (x) {
            CHECK(count_op(x, qo, 366) == 2 && count_op(x, qo, 365) == 1, "two OpGroupNonUniformQuadSwap and one OpGroupNonUniformQuadBroadcast");
            CHECK(count_op(x, qo, 57) == 1, "the BFLY 4 call is left as it is");
            uint32_t dirs[2] = {9, 9}; int nd = 0;
            for (size_t i = 5; i < qo && (x[i] >> 16); i += x[i] >> 16)
                if ((x[i] & 0xffff) == 366 && nd < 2) for (size_t j = 5; j < qo && (x[j] >> 16); j += x[j] >> 16) if ((x[j] & 0xffff) == 43 && x[j + 2] == x[i + 5]) dirs[nd++] = x[j + 3];
            CHECK(nd == 2 && dirs[0] == 0 && dirs[1] == 1, "BFLY 1 is the horizontal swap, BFLY 2 the vertical (%u %u)", dirs[0], dirs[1]);
            if (val) CHECK(validate(x, qo, "quad shuffles"), "valid SPIR-V");
            free(x);
        }
        x = vka_spv_quad_shfl(QSHFL_FRAG, qn, 1, &qo, &sites, err, sizeof err);
        CHECK(x && sites == 3, "quad shuffles (deriv): %d calls made fine derivatives (%s)", sites, err);
        if (x) {
            CHECK(count_op(x, qo, 209) >= 2 && count_op(x, qo, 210) >= 2, "at least two OpDPdxFine and two OpDPdyFine (%d %d)", count_op(x, qo, 209), count_op(x, qo, 210));
            CHECK(count_op(x, qo, 366) == 0 && count_op(x, qo, 365) == 0, "no quad subgroup ops emitted");
            CHECK(count_op(x, qo, 110) == 0 && count_op(x, qo, 111) == 0 && count_op(x, qo, 112) == 0, "no int<->float conversions emitted");
            CHECK(count_op(x, qo, 124) == count_op(QSHFL_FRAG, qn, 124) + 6, "two OpBitcast per rewritten site");
            CHECK(count_op(x, qo, 57) == 1, "the BFLY 4 call is left as it is (deriv)");
            if (val) CHECK(validate(x, qo, "quad shuffles deriv"), "valid SPIR-V (deriv)");
            size_t sn = 0; int sch = 0;
            uint32_t *sx = vka_spv_subgroup_single(x, qo, &sn, &sch, err, sizeof err);
            CHECK(sx && sch, "quad shuffles (deriv) + single lane (%s)", err);
            if (sx) {
                if (val) CHECK(validate(sx, sn, "quad shuffles deriv + single lane"), "valid SPIR-V (deriv + single lane)");
                free(sx);
            }
            free(x);
        }
        {   // float bits across Function-scope OpVariable (OpStore/OpLoad) + non-float integer shuffle skipped under use_deriv
            static const uint32_t QSHFL_FNVAR[258] = {
                0x07230203, 0x00010600, 0x00070000, 0x00000032, 0x00000000, 0x00020011, 0x00000001, 0x00020011, 0x00000041, 0x0003000e, 0x00000000, 0x00000001,
                0x0008000f, 0x00000004, 0x00000001, 0x6e69616d, 0x00000000, 0x00000002, 0x00000003, 0x00000004, 0x00030010, 0x00000001, 0x00000007, 0x00040047,
                0x00000002, 0x0000000b, 0x0000000f, 0x00030047, 0x00000003, 0x0000000e, 0x00040047, 0x00000003, 0x0000001e, 0x00000000, 0x00040047, 0x00000004,
                0x0000001e, 0x00000000, 0x00020013, 0x00000005, 0x00030021, 0x00000006, 0x00000005, 0x00040015, 0x00000007, 0x00000020, 0x00000001, 0x00040015,
                0x00000008, 0x00000020, 0x00000000, 0x00030016, 0x00000009, 0x00000020, 0x00020014, 0x0000000a, 0x00040017, 0x0000000b, 0x00000009, 0x00000004,
                0x00040020, 0x0000000c, 0x00000007, 0x00000007, 0x00040020, 0x0000000d, 0x00000001, 0x00000008, 0x00040020, 0x0000000e, 0x00000001, 0x0000000b,
                0x00040020, 0x0000000f, 0x00000001, 0x00000009, 0x00040020, 0x00000010, 0x00000003, 0x0000000b, 0x00070021, 0x00000011, 0x00000007, 0x00000007,
                0x00000007, 0x00000007, 0x0000000c, 0x0004003b, 0x0000000e, 0x00000002, 0x00000001, 0x0004003b, 0x0000000d, 0x00000003, 0x00000001, 0x0004003b,
                0x00000010, 0x00000004, 0x00000003, 0x0004002b, 0x00000007, 0x00000012, 0x00000000, 0x0004002b, 0x00000007, 0x00000013, 0x00000001, 0x0004002b,
                0x00000007, 0x00000014, 0x00001c03, 0x0004002b, 0x00000008, 0x00000015, 0x00000000, 0x0004002b, 0x00000008, 0x00000016, 0x00000003, 0x00050036,
                0x00000007, 0x00000017, 0x00000000, 0x00000011, 0x00030037, 0x00000007, 0x00000018, 0x00030037, 0x00000007, 0x00000019, 0x00030037, 0x00000007,
                0x0000001a, 0x00030037, 0x0000000c, 0x0000001b, 0x000200f8, 0x0000001c, 0x0004007c, 0x00000007, 0x0000001d, 0x00000015, 0x000500c6, 0x00000007,
                0x0000001e, 0x0000001d, 0x00000019, 0x000500ab, 0x0000000a, 0x0000001f, 0x0000001e, 0x0000001a, 0x0003003e, 0x0000001b, 0x0000001e, 0x00060159,
                0x00000007, 0x00000020, 0x00000016, 0x00000018, 0x00000015, 0x000200fe, 0x00000020, 0x00010038, 0x00050036, 0x00000005, 0x00000001, 0x00000000,
                0x00000006, 0x000200f8, 0x00000021, 0x0004003b, 0x0000000c, 0x00000022, 0x00000007, 0x0004003b, 0x0000000c, 0x00000023, 0x00000007, 0x0004003b,
                0x0000000c, 0x00000024, 0x00000007, 0x00050041, 0x0000000f, 0x00000025, 0x00000002, 0x00000012, 0x0004003d, 0x00000009, 0x00000026, 0x00000025,
                0x0004007c, 0x00000007, 0x00000027, 0x00000026, 0x0003003e, 0x00000022, 0x00000027, 0x0004003d, 0x00000007, 0x00000028, 0x00000022, 0x00080039,
                0x00000007, 0x00000029, 0x00000017, 0x00000028, 0x00000013, 0x00000014, 0x00000024, 0x0003003e, 0x00000023, 0x00000029, 0x0004003d, 0x00000007,
                0x0000002a, 0x00000023, 0x0004007c, 0x00000009, 0x0000002b, 0x0000002a, 0x0004003d, 0x00000008, 0x0000002c, 0x00000003, 0x0004007c, 0x00000007,
                0x0000002d, 0x0000002c, 0x00080039, 0x00000007, 0x0000002e, 0x00000017, 0x0000002d, 0x00000013, 0x00000014, 0x00000024, 0x0004006f, 0x00000009,
                0x0000002f, 0x0000002e, 0x0004007c, 0x00000009, 0x00000030, 0x00000012, 0x00070050, 0x0000000b, 0x00000031, 0x0000002b, 0x0000002f, 0x00000030,
                0x00000030, 0x0003003e, 0x00000004, 0x00000031, 0x000100fd, 0x00010038};
            size_t fn = sizeof QSHFL_FNVAR / 4, fo = 0; int fsites = 0; err[0] = 0;
            uint32_t *y = vka_spv_quad_shfl(QSHFL_FNVAR, fn, 1, &fo, &fsites, err, sizeof err);
            CHECK(y && fsites == 1, "quad shuffles (fn-var deriv): 1 float site rewritten (%d, %s)", fsites, err);
            if (y) {
                CHECK(count_op(y, fo, 209) == 1 && count_op(y, fo, 57) == 1, "float fn-var site became OpDPdxFine, non-float call stayed");
                CHECK(count_op(y, fo, 110) == 0 && count_op(y, fo, 111) == 1 && count_op(y, fo, 112) == 0, "no extra int<->float conversions added");
                if (val) CHECK(validate(y, fo, "quad shuffles fn-var deriv"), "valid SPIR-V (fn-var deriv)");
                free(y);
            }
        }
        CHECK(!vka_spv_quad_shfl(tab_frag, sizeof tab_frag / 4, 0, &qo, &sites, err, sizeof err) && !err[0] && !sites, "a module without shuffles is left alone, with no error");
    }
    {   // A geometry shader writing only gl_Position between the selftest's vertex and pixel shaders (vka_spv_gs_link): the pixel input at location 0 added, copied
        size_t gn = sizeof SPV_PASS_GEOM / 4, vn = sizeof SPV_TRI_VERT / 4, fn = sizeof SPV_TRI_FRAG / 4; uint32_t cp = 0, nl = 0;
        uint32_t *g = vka_spv_gs_link(SPV_PASS_GEOM, gn, SPV_TRI_VERT, vn, SPV_TRI_FRAG, fn, &cp, &nl, &on, err, sizeof err);
        CHECK(g && cp == 1 && nl == 0, "geometry shader linked: location 0 copied (copied %#x, null %#x: %s)", cp, nl, err);
        if (g) {
            CHECK(count_op(g, on, 218) == count_op(SPV_PASS_GEOM, gn, 218), "emits as before");
            CHECK(count_op(g, on, 62) == count_op(SPV_PASS_GEOM, gn, 62) + count_op(g, on, 218), "a store of the added output before each emit");
            if (val) CHECK(validate(g, on, "gs link"), "linked geometry module valid");
            free(g);
        }
        g = vka_spv_gs_link(SPV_PASS_GEOM, gn, SPV_FILL_COMP, sizeof SPV_FILL_COMP / 4, SPV_TRI_FRAG, fn, &cp, &nl, &on, err, sizeof err);   // no vertex output there: null
        CHECK(g && cp == 0 && nl == 1, "an input no earlier stage writes is written null (copied %#x, null %#x: %s)", cp, nl, err);
        if (g && val) CHECK(validate(g, on, "gs link null"), "linked geometry module (null) valid");
        free(g);
        g = vka_spv_gs_link(SPV_PASS_GEOM, gn, SPV_TRI_VERT, vn, SPV_FILL_COMP, sizeof SPV_FILL_COMP / 4, &cp, &nl, &on, err, sizeof err);   // a next stage with no inputs
        CHECK(!g && !err[0], "nothing to add: no module, no error (%s)", err);
    }
    const char *dir = getenv("DM_VK_SPV_DIR");
    if (dir) {
        DIR *d = opendir(dir); struct dirent *e; int done = 0, refused = 0;
        while (d && (e = readdir(d))) {
            size_t l = strlen(e->d_name); if (l < 4 || strcmp(e->d_name + l - 4, ".spv")) continue;
            char p[1024]; snprintf(p, sizeof p, "%s/%s", dir, e->d_name);
            FILE *f = fopen(p, "rb"); if (!f) continue; fseek(f, 0, SEEK_END); long sz = ftell(f); rewind(f);
            uint32_t *w = malloc((size_t)sz); if (fread(w, 1, (size_t)sz, f) != (size_t)sz) { fclose(f); free(w); continue; } fclose(f);
            // every Location-decorated input: find them by a first rewrite of all 32 locations, narrowing on refusal
            uint32_t mask = 0;
            for (size_t i = 5; i < (size_t)sz / 4; i += w[i] >> 16) { if (!(w[i] >> 16)) break; if ((w[i] & 0xffff) == 71 && (w[i] >> 16) >= 4 && w[i + 2] == 30 && w[i + 3] < 32) {
                uint32_t id = w[i + 1]; for (size_t j = 5; j < (size_t)sz / 4; j += w[j] >> 16) { if (!(w[j] >> 16)) break; if ((w[j] & 0xffff) == 59 && w[j + 2] == id && w[j + 3] == 1) mask |= 1u << w[i + 3]; } } }
            uint32_t *x = mask ? vka_spv_vin_retype(w, (size_t)sz / 4, mask, 0, &on, err, sizeof err) : NULL;
            if (!x) { refused++; if (refused <= 4) printf("  %s: %s\n", e->d_name, mask ? err : "no input"); }
            else { done++; if (val) CHECK(validate(x, on, e->d_name), "%s valid", e->d_name); free(x); }
            free(w);
        }
        if (d) closedir(d);
        printf("t_android_spvpatch: %d modules rewritten, %d refused in %s\n", done, refused, dir);
    }
    const char *gs = getenv("DM_VK_GS_SPV");
    if (gs) {
        FILE *f = fopen(gs, "rb"); CHECK(f, "%s not readable", gs);
        if (f) { fseek(f, 0, SEEK_END); long sz = ftell(f); rewind(f); uint32_t *w = malloc((size_t)sz); size_t nw = fread(w, 1, (size_t)sz, f) / 4; fclose(f);
            int ch = 0; size_t sn = 0; uint32_t *sg = vka_spv_subgroup_single(w, nw, &sn, &ch, err, sizeof err); if (sg) { free(w); w = sg; nw = sn; }
            int found = vka_spv_gs_claim(w, nw, 255, NULL, NULL, err, sizeof err);
            CHECK(found >= 0, "%s: memory writes counted (%s)", gs, err);
            uint32_t *x = NULL; size_t xn = 0; int r = found > 0 ? vka_spv_gs_claim(w, nw, 255, &x, &xn, err, sizeof err) : -1;
            if (found > 0) CHECK(r == found && x, "claim module made (%s)", err);
            if (x) {
                CHECK(count_op(x, xn, 218) == count_op(w, nw, 218), "emits as before");
                CHECK(count_op(x, xn, 247) == count_op(w, nw, 247) + found, "a selection around each write");
                CHECK(count_op(x, xn, 229) == count_op(w, nw, 229) + 1, "one exchange for the claim");
                if (val) CHECK(validate(x, xn, "gs claim"), "claim module valid");
                free(x);
            }
            printf("t_android_spvpatch: %s: %d memory writes claimed\n", gs, found);
            free(w); }
    }
    // DM_VK_IMG_SPV=<module>:<binding>[,<module>:<binding>…]: the float storage image at that set 0 binding retyped as uint and as int (vka_spv_img_retype), validated; every
    // read and write of it gains a bit-cast. A binding with no such image (the stage's last) and an empty mask are refused
    const char *is = getenv("DM_VK_IMG_SPV");
    for (const char *p = is; p && *p;) {
        char path[1024]; const char *c = strchr(p, ':'); if (!c || (size_t)(c - p) >= sizeof path) break;
        memcpy(path, p, (size_t)(c - p)); path[c - p] = 0; char *e; unsigned b = (unsigned)strtoul(c + 1, &e, 10); p = *e == ',' ? e + 1 : e;
        FILE *f = fopen(path, "rb"); CHECK(f, "%s not readable", path); if (!f) continue;
        fseek(f, 0, SEEK_END); long sz = ftell(f); rewind(f); uint32_t *w = malloc((size_t)sz); size_t nw = fread(w, 1, (size_t)sz, f) / 4; fclose(f);
        int reads = count_op(w, nw, 98), writes = count_op(w, nw, 99);
        for (int k = 0; k < 2; k++) {
            vka_bmask um = k ? vka_bmask_zero() : vka_bmask_bit(b & 127), sm = k ? vka_bmask_bit(b & 127) : vka_bmask_zero();
            uint32_t *x = vka_spv_img_retype(w, nw, b & ~127u, um, sm, &on, err, sizeof err);
            CHECK(x, "%s binding %u not retyped (%s): %s", path, b, k ? "int" : "uint", err);
            if (!x) continue;
            int bc = count_op(x, on, 124) - count_op(w, nw, 124);   // (the module's other images keep theirs as they are)
            CHECK(bc > 0 && bc <= reads + writes, "%s: a bit-cast at each read and write of the image (%d of %d + %d)", path, bc, reads, writes);
            CHECK(count_op(x, on, 25) == count_op(w, nw, 25) + 1, "%s: one integer image type", path);
            if (val) CHECK(validate(x, on, path), "%s retyped valid", path);
            free(x);
        }
        CHECK((b & 127) == 127 || !vka_spv_img_retype(w, nw, b & ~127u, vka_bmask_bit(127), vka_bmask_zero(), &on, err, sizeof err), "%s: binding %u (no storage image) refused", path, (b | 127));
        CHECK(!vka_spv_img_retype(w, nw, 0, vka_bmask_zero(), vka_bmask_zero(), &on, err, sizeof err), "an empty mask refused");
        printf("t_android_spvpatch: %s binding %u retyped (%d reads, %d writes)\n", path, b, reads, writes);
        free(w);
    }
    // DM_VK_TEX_SPV=<module>:<binding>[,…]: the float texture (combined image and sampler, or sampled image) at that set 0 binding retyped as uint and as int (vka_spv_img_retype),
    // validated; each sample, fetch and gather of it gains a bit-cast back to the float vector
    const char *ts = getenv("DM_VK_TEX_SPV");
    for (const char *p = ts; p && *p;) {
        char path[1024]; const char *c = strchr(p, ':'); if (!c || (size_t)(c - p) >= sizeof path) break;
        memcpy(path, p, (size_t)(c - p)); path[c - p] = 0; char *e; unsigned b = (unsigned)strtoul(c + 1, &e, 10); p = *e == ',' ? e + 1 : e;
        FILE *f = fopen(path, "rb"); CHECK(f, "%s not readable", path); if (!f) continue;
        fseek(f, 0, SEEK_END); long sz = ftell(f); rewind(f); uint32_t *w = malloc((size_t)sz); size_t nw = fread(w, 1, (size_t)sz, f) / 4; fclose(f);
        int reads = 0; for (int op = 87; op <= 96; op++) if (op != 89 && op != 90 && op != 93 && op != 94) reads += count_op(w, nw, op);
        for (int k = 0; k < 2; k++) {
            vka_bmask um = k ? vka_bmask_zero() : vka_bmask_bit(b & 127), sm = k ? vka_bmask_bit(b & 127) : vka_bmask_zero();
            uint32_t *x = vka_spv_img_retype(w, nw, b & ~127u, um, sm, &on, err, sizeof err);
            CHECK(x, "%s texture binding %u not retyped (%s): %s", path, b, k ? "int" : "uint", err);
            if (!x) continue;
            int bc = count_op(x, on, 124) - count_op(w, nw, 124);
            CHECK(bc > 0 && bc <= reads, "%s: a bit-cast at each read of the texture (%d of %d)", path, bc, reads);
            if (val) CHECK(validate(x, on, path), "%s texture retyped valid", path);
            free(x);
        }
        printf("t_android_spvpatch: %s texture binding %u retyped (%d texture reads in the module)\n", path, b, reads);
        free(w);
    }
    {   // A geometry shader that may end a run without emitting (vka_spv_gs_fill): a run that emits nothing emits one degenerate triangle instead; one with streams is left alone
        size_t gn = sizeof GS_CULL / 4;
        uint32_t *g = vka_spv_gs_fill(GS_CULL, gn, &on, err, sizeof err);
        CHECK(g, "culling geometry shader not filled: %s", err);
        if (g) {
            CHECK(count_op(g, on, 218) == count_op(GS_CULL, gn, 218) + 3, "three more OpEmitVertex: the degenerate triangle (%d)", count_op(g, on, 218));
            CHECK(count_op(g, on, 219) == count_op(GS_CULL, gn, 219) + 1, "one more OpEndPrimitive");
            CHECK(count_op(g, on, 59) == count_op(GS_CULL, gn, 59) + 1, "one more variable: the emitted flag");
            CHECK(count_op(g, on, 247) == count_op(GS_CULL, gn, 247) + 1, "the filler under its own selection");
            if (val) CHECK(validate(g, on, "culling geometry shader filled"), "valid SPIR-V");
            free(g);
        }
        err[0] = 1;
        CHECK(!vka_spv_gs_fill(GS_CULL_STREAM, sizeof GS_CULL_STREAM / 4, &on, err, sizeof err) && !err[0], "a geometry shader that emits to a stream is left alone: %s", err);
    }
    {   // Texture pool reads (vka_spv_pool_fb): a bit set before each read of the pool, early depth tests where they give the same result
        size_t pn = sizeof SPV_PFB_FRAG / 4; int sites = 0, early = 0;
        uint32_t *x = vka_spv_pool_fb(SPV_PFB_FRAG, pn, 1, 0, 2, 0, VKA_PFB_EARLY, 1, &on, &sites, &early, err, sizeof err);
        CHECK(x, "pool reads: not rewritten: %s", err);
        if (x) {
            CHECK(sites == 3, "pool reads: three reads (glslang loads t again for each, so the same-index test in a block does not apply): %d", sites);
            CHECK(early == 1, "pool reads: early depth tests (no discard, export or store): %d", early);
            CHECK(count_op(x, on, 241) == 3 && count_op(x, on, 247) == count_op(SPV_PFB_FRAG, pn, 247) + 3, "pool reads: an atomic OR under a selection per site (%d)", count_op(x, on, 241));
            CHECK(count_op(x, on, 16) == count_op(SPV_PFB_FRAG, pn, 16) + 1, "pool reads: EarlyFragmentTests added");
            {   // the bitmap in a set of its own (set 2 binding 0 here): in the pool's set Qualcomm's driver never wrote it
                int set2 = 0;
                for (size_t i = 5; i < on && (x[i] >> 16); i += x[i] >> 16)
                    if ((x[i] & 0xffff) == 71 && (x[i] >> 16) == 4 && x[i + 2] == 34 && x[i + 3] == 2) set2++;   // OpDecorate <id> DescriptorSet 2
                CHECK(set2 == 1, "pool reads: the bitmap decorated DescriptorSet 2 (%d)", set2);
            }
            if (val) CHECK(validate(x, on, "pool reads"), "pool reads valid");
            free(x);
        }
        x = vka_spv_pool_fb(SPV_PFB_FRAG, pn, 1, 0, 2, 0, 0, 1, &on, &sites, &early, err, sizeof err);
        CHECK(x && early == 0 && count_op(x, on, 16) == count_op(SPV_PFB_FRAG, pn, 16), "pool reads: without VKA_PFB_EARLY no mode added");
        if (x && val) CHECK(validate(x, on, "pool reads, late"), "pool reads (late) valid");
        free(x);
        size_t dn = sizeof SPV_PFB_DISCARD / 4;
        x = vka_spv_pool_fb(SPV_PFB_DISCARD, dn, 1, 0, 2, 0, VKA_PFB_EARLY, 1, &on, &sites, &early, err, sizeof err);
        CHECK(x && sites == 1 && early == 0, "pool reads: a discard of its own keeps late tests (sites %d, early %d)", sites, early);
        if (x && val) CHECK(validate(x, on, "pool reads, discard"), "pool reads (discard) valid");
        free(x);
        x = vka_spv_pool_fb(SPV_TRI_FRAG, sizeof SPV_TRI_FRAG / 4, 1, 0, 2, 0, VKA_PFB_EARLY, 1, &on, &sites, &early, err, sizeof err);
        CHECK(!x && !err[0], "pool reads: a module that reads no pool is left alone (%s)", err);
    }
    {   // vka_spv_input_remap: uv 5 -> 7, tint 6 -> 8, fade (location 0, read through an access chain) a constant (0, 0, 0, 1)
        size_t rn = sizeof SPV_REMAP_FRAG / 4, ron = 0; uint32_t mv = 0, cs = 0, v_uv = 0, v_fade = 0, v_tint = 0;
        loc_of(SPV_REMAP_FRAG, rn, 5, &v_uv); loc_of(SPV_REMAP_FRAG, rn, 6, &v_tint);
        for (size_t i = 5; i < rn; i += SPV_REMAP_FRAG[i] >> 16)
            if ((SPV_REMAP_FRAG[i] & 0xffff) == 71 && SPV_REMAP_FRAG[i + 2] == 30 && SPV_REMAP_FRAG[i + 3] == 0 && storage_of(SPV_REMAP_FRAG, rn, SPV_REMAP_FRAG[i + 1]) == 1) v_fade = SPV_REMAP_FRAG[i + 1];
        CHECK(v_uv && v_tint && v_fade, "test module's inputs found");
        uint64_t map = (~0ull & ~(0xfull << 20) & ~(0xfull << 24)) | 7ull << 20 | 8ull << 24;
        uint32_t *r = vka_spv_input_remap(SPV_REMAP_FRAG, rn, map, &ron, &mv, &cs, err, sizeof err);
        CHECK(r, "input remap refused: %s", err);
        if (r) {
            uint32_t a = 0, b = 0;
            CHECK(loc_of(r, ron, 7, &a) && a == v_uv, "uv at location 7");
            CHECK(loc_of(r, ron, 8, &b) && b == v_tint, "tint at location 8");
            CHECK(!loc_of(r, ron, 5, NULL) && !loc_of(r, ron, 6, NULL), "nothing left at 5 or 6");
            CHECK(storage_of(r, ron, v_fade) == 6, "fade a Private variable (storage class %d)", storage_of(r, ron, v_fade));
            CHECK(mv == (1u << 5 | 1u << 6) && cs == 1u, "moved %#x, constant %#x", mv, cs);
            if (val) CHECK(validate(r, ron, "input remap"), "input remap valid");
            free(r);
        }
        r = vka_spv_input_remap(SPV_REMAP_FRAG, rn, 0x6543210ull | ~0ull << 28, &ron, &mv, &cs, err, sizeof err);
        CHECK(!r && !err[0], "an identity map changes nothing (%s)", err);
        free(r);
        map = (~0ull & ~(0xfull << 20) & ~(0xfull << 24)) | 7ull << 20 | 7ull << 24;
        r = vka_spv_input_remap(SPV_REMAP_FRAG, rn, map, &ron, &mv, &cs, err, sizeof err);
        CHECK(!r && err[0], "two inputs at one location refused");
        free(r);
        // DM_VK_REMAP_SPV=<pixel module>:<map in hex>: that module rewritten and validated (the profile's mesh_prepass_cut maps on a game's prepass pixel shaders)
        const char *rs = getenv("DM_VK_REMAP_SPV");
        if (rs) {
            char path[1024]; snprintf(path, sizeof path, "%s", rs); char *c = strrchr(path, ':'); uint64_t m2 = c ? strtoull(c + 1, NULL, 16) : ~0ull; if (c) *c = 0;
            FILE *f = fopen(path, "rb"); long sz = f && !fseek(f, 0, SEEK_END) ? ftell(f) : -1;
            uint32_t *x = sz > 20 && !fseek(f, 0, SEEK_SET) ? malloc((size_t)sz) : NULL; size_t xn = x ? fread(x, 1, (size_t)sz, f) / 4 : 0; if (f) fclose(f);
            r = x ? vka_spv_input_remap(x, xn, m2, &ron, &mv, &cs, err, sizeof err) : NULL;
            CHECK(r, "%s: input remap refused: %s", path, err);
            if (r && val) CHECK(validate(r, ron, path), "%s remapped valid", path);
            printf("t_android_spvpatch: %s remapped: moved %#x, constant %#x\n", path, mv, cs);
            free(r); free(x);
        }
    }
    {   // vka_spv_table_pool: the array at binding 2 over the table at byte 16 of the block at binding 1 becomes a sampler, its two reads go through the pool
        const vka_tabpool t = {2, 1, 16}; size_t tn = sizeof tab_frag / 4, tout = 0; int sites = 0;
        uint32_t *x = vka_spv_table_pool(tab_frag, tn, &t, 1, 1, 0, 0xfffff, &tout, &sites, err, sizeof err);
        CHECK(x && sites == 2, "table array read through the pool: %d reads rewritten (%s)", sites, err);
        if (x) {
            uint32_t tv = 0, pool = 0, tvt = 0, samp = 0, rta = 0;
            for (size_t i = 5; i < tout && (x[i] >> 16); i += x[i] >> 16) {
                uint32_t op = x[i] & 0xffff;
                if (op == 71 && x[i + 2] == 33 && x[i + 3] == 2 && !tv) tv = x[i + 1];                    // OpDecorate Binding 2: the array's variable
                if (op == 71 && x[i + 2] == 34 && x[i + 3] == 1) pool = x[i + 1];                          // OpDecorate DescriptorSet 1: the pool's array
                if (op == 26) samp = x[i + 1];                                                             // OpTypeSampler
                if (op == 29) rta = x[i + 1];                                                              // OpTypeRuntimeArray
                if (op == 59 && x[i + 2] == tv) tvt = x[i + 1];                                            // its OpVariable's pointer type
            }
            uint32_t pointee = 0; for (size_t i = 5; i < tout && (x[i] >> 16); i += x[i] >> 16) if ((x[i] & 0xffff) == 32 && x[i + 1] == tvt) pointee = x[i + 3];
            CHECK(tv && samp && pointee == samp, "the array's variable is one sampler");
            CHECK(pool && rta, "a runtime array of the pool's images at set 1");
            CHECK(count_op(x, tout, 86) == 2, "an OpSampledImage per read");
            {   // NonUniform on the pool element's pointer, the loaded image and the sampled image (VUID-RuntimeSpirv-NonUniform-06274), each once
                int need = 0, have = 0, twice = 0;
                for (size_t i = 5; i < tout && (x[i] >> 16); i += x[i] >> 16) {
                    uint32_t op = x[i] & 0xffff, id = 0;
                    if (op == 86) id = x[i + 2];                                                           // OpSampledImage
                    else if (op == 65 && x[i + 3] == pool) id = x[i + 2];                                  // OpAccessChain into the pool's array
                    else if (op == 61) for (size_t k = 5; k < tout && (x[k] >> 16); k += x[k] >> 16) if ((x[k] & 0xffff) == 86 && x[k + 3] == x[i + 2]) id = x[i + 2];   // OpLoad of an image a read samples
                    if (!id) continue;
                    need++; int n = 0;
                    for (size_t k = 5; k < tout && (x[k] >> 16); k += x[k] >> 16) n += (x[k] & 0xffff) == 71 && (x[k] >> 16) == 3 && x[k + 1] == id && x[k + 2] == 5300;
                    have += n >= 1; twice += n > 1;
                }
                CHECK(need == 6 && have == need && !twice, "NonUniform on every pool pointer, image and sampled image: %d of %d (%d twice)", have, need, twice);
            }
            int fs = 0, fe = 0; size_t fn = 0; uint32_t *y = vka_spv_pool_fb(x, tout, 1, 0, 2, 0, VKA_PFB_EARLY, 1, &fn, &fs, &fe, err, sizeof err);
            CHECK(y && fs == 2, "the pool reads take the feedback code: %d (%s)", fs, err);
            if (val) CHECK(validate(x, tout, "table through the pool"), "valid SPIR-V");
            if (val && y) CHECK(validate(y, fn, "table through the pool, with feedback"), "valid SPIR-V with the feedback code");
            free(y); free(x);
        }
        const vka_tabpool none = {7, 1, 0}; err[0] = 0;
        CHECK(!vka_spv_table_pool(tab_frag, tn, &none, 1, 1, 0, 0xfffff, &tout, &sites, err, sizeof err) && !err[0], "a module without the array is left alone, with no error");
        const vka_tabpool past = {2, 1, 65536};
        CHECK(!vka_spv_table_pool(tab_frag, tn, &past, 1, 1, 0, 0xfffff, &tout, &sites, err, sizeof err) && err[0], "a table past the end of its block is refused");
    }   
    // DM_VK_PFB_SPV_DIR=<folder of .spv modules>: each one that reads the pool rewritten (vertex-pipeline stores allowed, early tests asked for) and validated
    const char *pd = getenv("DM_VK_PFB_SPV_DIR");
    if (pd) {
        DIR *dir = opendir(pd); int nmod = 0, nrw = 0;
        struct dirent *de;
        while (dir && (de = readdir(dir))) {
            size_t l = strlen(de->d_name); if (l < 5 || strcmp(de->d_name + l - 4, ".spv")) continue;
            char path[1024]; snprintf(path, sizeof path, "%s/%s", pd, de->d_name);
            FILE *f = fopen(path, "rb"); if (!f) continue;
            long sz = fseek(f, 0, SEEK_END) ? -1 : ftell(f);
            if (sz < 20 || fseek(f, 0, SEEK_SET)) { fclose(f); continue; }
            uint32_t *w = malloc((size_t)sz); size_t nw = w ? fread(w, 1, (size_t)sz, f) / 4 : 0; fclose(f);
            if (!w) continue;
            int sites = 0, early = 0; nmod++;
            uint32_t *x = vka_spv_pool_fb(w, nw, 1, 0, 2, 0, VKA_PFB_VTX_STORES | VKA_PFB_EARLY, 1, &on, &sites, &early, err, sizeof err);
            CHECK(x || !err[0], "%s: pool reads refused: %s", path, err);
            if (x) { nrw++; if (val) CHECK(validate(x, on, path), "%s pool reads valid", path); free(x); }
            free(w);
        }
        if (dir) closedir(dir);
        printf("t_android_spvpatch: %d of %d modules in %s read the pool and were rewritten\n", nrw, nmod, pd);
    }
    {   // InverseSqrt of a scalar is preceded by NMax with the smallest normal float (vka_spv_safe_rsqrt). Inject one into the triangle's vertex shader
        const uint32_t *src = SPV_TRI_VERT; size_t sn = sizeof SPV_TRI_VERT / 4;
        uint32_t *m = malloc(sn * 4 + 6 * 4); size_t mn = sn;
        memcpy(m, src, sn * 4);
        size_t at = 0; uint32_t bound = m[3];
        for (size_t i = 5; i < sn;) { uint32_t len = m[i] >> 16; if (!len) break; if ((m[i] & 0xffff) == 62) { at = i; break; } i += len; }
        CHECK(at != 0, "test module has a store to inject before");
        if (at) {
            memmove(m + at + 6, m + at, (sn - at) * 4);
            uint32_t inv[] = {6u << 16 | 12, 6, bound, 1, 32, 0x39};   // float InverseSqrt of a scalar constant, GLSL.std.450 set 1
            memcpy(m + at, inv, sizeof inv); m[3] = bound + 1; mn = sn + 6;
            size_t cn = 0; int ch = 0; uint32_t *r = vka_spv_safe_rsqrt(m, mn, &cn, &ch, err, sizeof err);
            CHECK(r && ch && !err[0], "scalar InverseSqrt clamped: %s", err);
            if (r) {
                int tiny = 0, nmax = 0, safe = 0;
                for (size_t i = 5; i < cn;) { uint32_t op = r[i] & 0xffff, len = r[i] >> 16; if (!len) break;
                    if (op == 43 && r[i + 3] == 0x00800000) tiny = 1;
                    if (op == 12 && len == 7 && r[i + 4] == 80 && r[i + 6] == bound + 1) nmax = 1;
                    if (op == 12 && len == 6 && r[i + 4] == 32 && r[i + 5] == bound + 2) safe = 1;
                    i += len; }
                CHECK(tiny && nmax && safe, "tiny constant, NMax and InverseSqrt of its result present");
                CHECK(r[3] == bound + 3, "bound grew by the constant and one result id");
                if (val) CHECK(validate(r, cn, "safe rsqrt"), "safe rsqrt module valid");
                free(r);
            }
            uint32_t *same = vka_spv_safe_rsqrt(src, sn, &cn, &ch, err, sizeof err);
            CHECK(!same && ch == 0 && !err[0], "a module without InverseSqrt is left alone: %s", err);
        }
        free(m);
    }
    {   // A scalar float divide by zero is Inf, and the next 0*Inf is NaN; the divisor is clamped (vka_spv_safe_fdiv)
        const uint32_t *src = SPV_TRI_VERT; size_t sn = sizeof SPV_TRI_VERT / 4;
        uint32_t *m = malloc(sn * 4 + 5 * 4); size_t mn = sn;
        memcpy(m, src, sn * 4);
        size_t at = 0; uint32_t bound = m[3];
        for (size_t i = 5; i < sn;) { uint32_t len = m[i] >> 16; if (!len) break; if ((m[i] & 0xffff) == 62) { at = i; break; } i += len; }
        CHECK(at != 0, "test module has a store to inject the divide before");
        if (at) {
            memmove(m + at + 5, m + at, (sn - at) * 4);
            uint32_t div[] = {5u << 16 | 136, 6, bound, 0x3a, 0x39};   // float 1.0 / 0.5
            memcpy(m + at, div, sizeof div); m[3] = bound + 1; mn = sn + 5;
            size_t cn = 0; int ch = 0; uint32_t *r = vka_spv_safe_fdiv(m, mn, &cn, &ch, err, sizeof err);
            CHECK(r && ch && !err[0], "scalar divide clamped: %s", err);
            if (r) {
                CHECK(count_op(r, cn, 136) == 1, "one divide remains");
                CHECK(count_op(r, cn, 184) == 2, "two less-than comparisons added");
                CHECK(count_op(r, cn, 169) == 3, "three selects added");
                CHECK(count_op(r, cn, 127) == 2, "two negates added");
                CHECK(r[3] == bound + 10, "bound grew by two constants and seven result ids");
                if (val) CHECK(validate(r, cn, "safe fdiv"), "safe fdiv module valid");
                free(r);
            }
            uint32_t *same = vka_spv_safe_fdiv(src, sn, &cn, &ch, err, sizeof err);
            CHECK(!same && ch == 0 && !err[0], "a module without a scalar divide is left alone: %s", err);
        }
        free(m);
    }
    {   // DescriptorSet remapping for 4-set independent-sets GPL layouts (vka_spv_remap_sets)
        size_t sn = sizeof SPV_PFB_FRAG / 4, pfn = 0; int sites = 0, early = 0, ch = 0;
        static const uint32_t map_fs[4] = {1, 2, 3, 3};
        uint32_t *rm = vka_spv_remap_sets(SPV_PFB_FRAG, sn, map_fs, &ch);
        CHECK(rm && ch, "vka_spv_remap_sets remapped SPV_PFB_FRAG");
        if (rm) {
            int has_s1 = 0, has_s2 = 0, has_s0 = 0;
            for (size_t i = 5; i < sn;) { uint32_t op = rm[i] & 0xffff, len = rm[i] >> 16; if (!len) break;
                if (op == 71 && len >= 4 && rm[i + 2] == 34) { if (rm[i + 3] == 0) has_s0 = 1; if (rm[i + 3] == 1) has_s1 = 1; if (rm[i + 3] == 2) has_s2 = 1; }
                i += len; }
            CHECK(!has_s0 && has_s1 && has_s2, "DescriptorSet 0->1 and 1->2 remapped");
            if (val) CHECK(validate(rm, sn, "remap_sets base"), "remap_sets base valid");
            free(rm);
        }
        uint32_t *pf = vka_spv_pool_fb(SPV_PFB_FRAG, sn, 1, 0, 2, 0, VKA_PFB_EARLY, 1, &pfn, &sites, &early, err, sizeof err);
        CHECK(pf && sites == 3, "pool_fb on SPV_PFB_FRAG (%s)", err);
        if (pf) {
            uint32_t *rm2 = vka_spv_remap_sets(pf, pfn, map_fs, &ch);
            CHECK(rm2 && ch, "vka_spv_remap_sets remapped pool_fb output");
            if (rm2) {
                int has_s3 = 0;
                for (size_t i = 5; i < pfn;) { uint32_t op = rm2[i] & 0xffff, len = rm2[i] >> 16; if (!len) break;
                    if (op == 71 && len >= 4 && rm2[i + 2] == 34 && rm2[i + 3] == 3) has_s3 = 1;
                    i += len; }
                CHECK(has_s3, "pool_fb DescriptorSet 2->3 remapped");
                if (val) CHECK(validate(rm2, pfn, "remap_sets pool_fb"), "remap_sets pool_fb valid");
                free(rm2);
            }
            free(pf);
        }
    }
    {   // Virtual-pool SSBO software page table (vka_spv_vpool_ssbo): RO OpLoad, RW OpStore, and OpAtomicIAdd
        static const uint32_t SPV_VP_SSBO[] = {
            0x07230203, 0x00010300, 0, 26, 0,
            2u << 16 | 17, 1,                                 // OpCapability Shader
            3u << 16 | 14, 0, 1,                              // OpMemoryModel Logical GLSL450
            5u << 16 | 15, 5, 4, 0x6e69616du, 0,              // OpEntryPoint GLCompute %4 "main"
            6u << 16 | 16, 4, 17, 1, 1, 1,                    // OpExecutionMode %4 LocalSize 1 1 1
            4u << 16 | 71, 6, 6, 4,                           // OpDecorate %6 ArrayStride 4
            5u << 16 | 72, 7, 0, 35, 0,                       // OpMemberDecorate %7 0 Offset 0
            3u << 16 | 71, 7, 3,                              // OpDecorate %7 BufferBlock
            4u << 16 | 71, 9, 34, 0,                          // OpDecorate %9 DescriptorSet 0
            4u << 16 | 71, 9, 33, 2,                          // OpDecorate %9 Binding 2
            2u << 16 | 19, 2,                                 // %2 = OpTypeVoid
            3u << 16 | 33, 3, 2,                              // %3 = OpTypeFunction %2
            4u << 16 | 21, 5, 32, 0,                          // %5 = OpTypeInt 32 0 (uint)
            3u << 16 | 29, 6, 5,                              // %6 = OpTypeRuntimeArray %5
            3u << 16 | 30, 7, 6,                              // %7 = OpTypeStruct %6
            4u << 16 | 32, 8, 2, 7,                           // %8 = OpTypePointer Uniform %7
            4u << 16 | 59, 8, 9, 2,                           // %9 = OpVariable %8 Uniform
            4u << 16 | 32, 10, 2, 5,                          // %10 = OpTypePointer Uniform %5
            4u << 16 | 43, 5, 11, 0,                          // %11 = OpConstant %5 0
            4u << 16 | 43, 5, 12, 1,                          // %12 = OpConstant %5 1
            4u << 16 | 43, 5, 13, 2,                          // %13 = OpConstant %5 2
            4u << 16 | 43, 5, 14, 0x12345u,                   // %14 = OpConstant %5 0x12345
            5u << 16 | 54, 2, 4, 0, 3,                        // %4 = OpFunction %2 None %3
            2u << 16 | 248, 15,                               // %15 = OpLabel
            6u << 16 | 65, 10, 16, 9, 11, 14,                 // %16 = OpAccessChain %10 %9 %11 %14 (RO load)
            4u << 16 | 61, 5, 17, 16,                         // %17 = OpLoad %5 %16
            6u << 16 | 65, 10, 18, 9, 11, 13,                 // %18 = OpAccessChain %10 %9 %11 %13 (RW store)
            3u << 16 | 62, 18, 17,                            // OpStore %18 %17
            6u << 16 | 65, 10, 19, 9, 11, 12,                 // %19 = OpAccessChain %10 %9 %11 %12 (Atomic)
            7u << 16 | 234, 5, 20, 19, 12, 11, 12,            // %20 = OpAtomicIAdd %5 %19 %12 %11 %12
            1u << 16 | 253,                                   // OpReturn
            1u << 16 | 56,                                    // OpFunctionEnd
        };
        size_t sn = sizeof SPV_VP_SSBO / 4, on = 0;
        uint32_t *vp = vka_spv_vpool_ssbo(SPV_VP_SSBO, sn, 0, vka_bmask_bit(2), &on, err, sizeof err);
        CHECK(vp != NULL, "vka_spv_vpool_ssbo rewrote RO+RW+Atomic shader (%s)", err);
        if (vp) {
            CHECK(count_op(vp, on, 120) == 3, "three OpConvertUToPtr (RO, RW, Atomic)");
            CHECK(count_op(vp, on, 68) == 3, "three OpArrayLength bounds clamps");
            if (val) CHECK(validate(vp, on, "vpool_ssbo"), "vpool_ssbo module valid under spirv-val");
            free(vp);
        }
        uint32_t *miss = vka_spv_vpool_ssbo(SPV_VP_SSBO, sn, 0, vka_bmask_bit(5), &on, err, sizeof err);
        CHECK(!miss, "vka_spv_vpool_ssbo rejects unmatched binding mask");
    }

    // ---- Issue B additions: scalar + vec2/vec3/vec4 vka_spv_safe_fdiv (OpConstantComposite=44, never 52); vector vka_spv_safe_fminmax; vka_spv_sanitize_outputs inf_zero/max_val ----
    {   // scalar + vec2/vec3/vec4 OpFDiv -> guarded; OpConstantComposite=44 emitted, never 52
        for (int n = 1; n <= 4; n++) {
            uint32_t m[128]; size_t mn = build_vec_div(n, m);
            size_t cn = 0; int ch = 0; uint32_t *r = vka_spv_safe_fdiv(m, mn, &cn, &ch, err, sizeof err);
            CHECK(r && ch && !err[0], "safe_fdiv N=%d clamped: %s", n, err);
            if (r) {
                CHECK(count_op(r, cn, 52) == 0, "safe_fdiv N=%d never emits opcode 52", n);   // scalar emits no OpConstantComposite; vector must use 44 not 52
                if (n >= 2) CHECK(count_op(r, cn, 44) > 0, "safe_fdiv N=%d emits OpConstantComposite(44)", n);
                CHECK(count_op(r, cn, 136) >= 1, "safe_fdiv N=%d a divide remains", n);
                if (val) CHECK(validate(r, cn, "safe_fdiv vec"), "safe_fdiv N=%d module valid", n);
                free(r);
            }
        }
    }
    {   // vector GLSL.std.450 Sqrt / Log2 guarded for vec2/vec3/vec4 (vka_spv_safe_fminmax), OpConstantComposite=44
        for (int n = 2; n <= 4; n++) for (int op = 0; op < 2; op++) {
            uint32_t m[160]; size_t mn = build_vec_op(n, op == 0 ? 31 : 30, m);
            size_t cn = 0; int ch = 0; uint32_t *r = vka_spv_safe_fminmax(m, mn, &cn, &ch, err, sizeof err);
            CHECK(r && ch && !err[0], "safe_fminmax N=%d op=%d guarded: %s", n, op, err);
            if (r) {
                CHECK(count_op(r, cn, 44) > 0, "safe_fminmax N=%d emits OpConstantComposite(44)", n);
                CHECK(count_op(r, cn, 52) == 0, "safe_fminmax N=%d never emits opcode 52", n);
                if (val) CHECK(validate(r, cn, "safe_fminmax vec"), "safe_fminmax N=%d module valid", n);
                free(r);
            }
        }
    }
    {   // vka_spv_sanitize_outputs: inf_zero=0 clamp vs inf_zero=1 zero; custom max_val; scalar + vecN
        for (int n = 1; n <= 4; n++) {
            uint32_t m[128]; size_t mn = build_vec_div(n, m);
            size_t cn = 0; int ch = 0; uint32_t *r0 = vka_spv_sanitize_outputs(m, mn, &cn, &ch, err, sizeof err, 0, 64512.0f);
            CHECK(r0 && ch, "sanitize inf_zero=0 N=%d: %s", n, err);
            int clamp = count_op(r0, cn, 186) > 0 && count_op(r0, cn, 184) > 0;   // OpFOrdGreaterThan + OpFOrdLessThan clamp
            CHECK(clamp, "sanitize inf_zero=0 N=%d keeps clamp path", n);
            if (val && r0) CHECK(validate(r0, cn, "sanitize inf_zero=0"), "sanitize inf_zero=0 N=%d valid", n);
            size_t cn1 = 0; int ch1 = 0; uint32_t *r1 = vka_spv_sanitize_outputs(m, mn, &cn1, &ch1, err, sizeof err, 1, 4.0f);
            CHECK(r1 && ch1, "sanitize inf_zero=1 N=%d: %s", n, err);
            int inrange = count_op(r1, cn1, 190) > 0 && count_op(r1, cn1, 188) > 0 && count_op(r1, cn1, 167) > 0;   // OpFOrdGreaterThanEqual+OpFOrdLessThanEqual+OpLogicalAnd
            CHECK(inrange, "sanitize inf_zero=1 N=%d uses GE+LE+OpLogicalAnd", n);
            if (val && r1) CHECK(validate(r1, cn1, "sanitize inf_zero=1"), "sanitize inf_zero=1 N=%d valid", n);
            int has4 = 0; for (size_t k = 5; k < cn1 && (r1[k] >> 16); k += r1[k] >> 16) if ((r1[k] & 0xffff) == 43 && r1[k + 3] == 0x40800000u) has4 = 1;
            CHECK(has4, "sanitize custom max_val=4.0 N=%d emits 4.0 constant", n);
            free(r0); free(r1);
        }
        // invalid max_val (<=0 / NaN) falls back to 64512.0; scalar
        uint32_t m[128]; size_t mn = build_vec_div(1, m); size_t cn = 0; int ch = 0;
        uint32_t *r = vka_spv_sanitize_outputs(m, mn, &cn, &ch, err, sizeof err, 1, -3.0f);
        CHECK(r, "sanitize invalid max_val still rewrites: %s", err);
        int hasmax = 0; for (size_t k = 5; k < cn && (r[k] >> 16); k += r[k] >> 16) if ((r[k] & 0xffff) == 43 && r[k + 3] == 0x477c0000u) hasmax = 1;
        CHECK(hasmax, "sanitize invalid max_val falls back to 64512.0 (0x477c0000)");
        if (val && r) CHECK(validate(r, cn, "sanitize invalid max"), "sanitize invalid max valid");
        free(r);
    }

    {   // vka_spv_snap_clamp: no OpImageQuerySizeLod (and no clampable site) returns NULL with nothing changed and no copy made;
        // a constant negative float lod converted for OpImageQuerySizeLod becomes the int constant 0, positive and
        // non-constant lods are untouched, and the rest of the module is byte-identical
        size_t on2 = 0; int ch = -1;
        CHECK(!vka_spv_snap_clamp(SPV_TRI_VERT, sizeof SPV_TRI_VERT / 4, &on2, &ch) && !ch, "snap clamp: a module without OpImageQuerySizeLod is left alone (%d)", ch);
        uint32_t m[256]; size_t mn = build_snap_query(m);
        if (val) CHECK(validate(m, mn, "snap query module"), "snap query module valid before clamping");
        uint32_t *r = vka_spv_snap_clamp(m, mn, &on2, &ch);
        CHECK(r && ch == 1 && on2 == mn, "snap clamp: one negative constant lod clamped (%d, %zu of %zu words)", ch, on2, mn);
        if (r) {
            uint32_t lods[3] = {0, 0, 0}; int nl = 0;   // the queries' lod operands (%NEG=22, %POS=23, %DYN=26) and the int 0 (%I_0=19)
            for (size_t i = 5; i < on2 && (r[i] >> 16); i += r[i] >> 16) if ((r[i] & 0xffff) == 103 && nl < 3) lods[nl++] = r[i + 4];
            CHECK(nl == 3 && lods[0] == 19 && lods[1] == 23 && lods[2] == 26, "snap clamp: negative lod -> int 0, positive and dynamic lods untouched (%u %u %u)", lods[0], lods[1], lods[2]);
            int ndiff = 0, only_lod = 1;   // every changed word is the lod operand (fourth operand word) of a query
            for (size_t i = 0; i < mn; i++) if (r[i] != m[i]) { ndiff++; if (i < 4 || (m[i - 4] & 0xffff) != 103) only_lod = 0; }
            CHECK(only_lod && ndiff == 1, "snap clamp: only the clamped lod word differs (%d words)", ndiff);
            if (val) CHECK(validate(r, on2, "snap clamped"), "valid SPIR-V after snap clamp");
            ch = -1;
            CHECK(!vka_spv_snap_clamp(r, on2, &on2, &ch) && !ch, "snap clamp: already clamped (the lod operand is now the int constant, no conversion result)");
            free(r);
        }
        uint32_t mp[256]; memcpy(mp, m, mn * 4);   // the same module with the -1.0 constant made +1.0: a conversion and queries exist, but no negative site
        for (size_t i = 0; i < mn; i++) if (mp[i] == 0xbf800000u) mp[i] = 0x3f800000u;
        ch = -1;
        CHECK(!vka_spv_snap_clamp(mp, mn, &on2, &ch) && !ch, "snap clamp: no negative constant lod: no copy allocated (%d)", ch);
    }

// Set 1 binding 3 pool texel arrays (spirv-as --target-env spv1.3 of hand-written compute modules): a float
// OpImageRead/OpImageWrite (+ QuerySize, CopyObject, NonUniform) pool array, its sint twin, a paired float+uint-atomic
// module, a uint-only module, a set 0 float storage texel module, and a float module with a texel-pointer atomic store
static const uint32_t SPV_POOL_FLOAT[200] = {
    0x07230203u, 0x00010300u, 0x00070000u, 0x00000020u, 0x00000000u, 0x00020011u, 0x00000001u, 0x00020011u,
    0x0000002eu, 0x00020011u, 0x00000032u, 0x00020011u, 0x0000002fu, 0x00020011u, 0x00000038u, 0x00020011u,
    0x00000037u, 0x00020011u, 0x000014b5u, 0x00020011u, 0x000014bdu, 0x0008000au, 0x5f565053u, 0x5f545845u,
    0x63736564u, 0x74706972u, 0x695f726fu, 0x7865646eu, 0x00676e69u, 0x0006000bu, 0x00000001u, 0x4c534c47u,
    0x6474732eu, 0x3035342eu, 0x00000000u, 0x0003000eu, 0x00000000u, 0x00000001u, 0x0006000fu, 0x00000005u,
    0x00000002u, 0x6e69616du, 0x00000000u, 0x00000003u, 0x00060010u, 0x00000002u, 0x00000011u, 0x00000040u,
    0x00000001u, 0x00000001u, 0x00040047u, 0x00000004u, 0x00000022u, 0x00000001u, 0x00040047u, 0x00000004u,
    0x00000021u, 0x00000003u, 0x00030047u, 0x00000005u, 0x000014b4u, 0x00030047u, 0x00000006u, 0x000014b4u,
    0x00020013u, 0x00000007u, 0x00030021u, 0x00000008u, 0x00000007u, 0x00040015u, 0x00000009u, 0x00000020u,
    0x00000000u, 0x00040017u, 0x0000000au, 0x00000009u, 0x00000003u, 0x00040020u, 0x0000000bu, 0x00000001u,
    0x0000000au, 0x00040020u, 0x0000000cu, 0x00000001u, 0x00000009u, 0x0004003bu, 0x0000000bu, 0x00000003u,
    0x00000001u, 0x0004002bu, 0x00000009u, 0x0000000du, 0x00000000u, 0x0004002bu, 0x00000009u, 0x0000000eu,
    0x00000001u, 0x00030016u, 0x0000000fu, 0x00000020u, 0x00040017u, 0x00000010u, 0x0000000fu, 0x00000004u,
    0x00090019u, 0x00000011u, 0x0000000fu, 0x00000005u, 0x00000000u, 0x00000000u, 0x00000000u, 0x00000002u,
    0x00000000u, 0x0004002bu, 0x00000009u, 0x00000012u, 0x00000400u, 0x0004001cu, 0x00000013u, 0x00000011u,
    0x00000012u, 0x00040020u, 0x00000014u, 0x00000000u, 0x00000013u, 0x0004003bu, 0x00000014u, 0x00000004u,
    0x00000000u, 0x00040020u, 0x00000015u, 0x00000000u, 0x00000011u, 0x0004002bu, 0x0000000fu, 0x00000016u,
    0x00000000u, 0x00050036u, 0x00000007u, 0x00000002u, 0x00000000u, 0x00000008u, 0x000200f8u, 0x00000017u,
    0x00050041u, 0x0000000cu, 0x00000018u, 0x00000003u, 0x0000000du, 0x0004003du, 0x00000009u, 0x00000019u,
    0x00000018u, 0x00050041u, 0x00000015u, 0x00000005u, 0x00000004u, 0x00000019u, 0x0004003du, 0x00000011u,
    0x00000006u, 0x00000005u, 0x00040053u, 0x00000011u, 0x0000001au, 0x00000006u, 0x00040068u, 0x00000009u,
    0x0000001bu, 0x0000001au, 0x00060062u, 0x00000010u, 0x0000001cu, 0x0000001au, 0x00000019u, 0x00000000u,
    0x00050051u, 0x0000000fu, 0x0000001du, 0x0000001cu, 0x00000000u, 0x00070050u, 0x00000010u, 0x0000001eu,
    0x0000001du, 0x00000016u, 0x00000016u, 0x00000016u, 0x00050080u, 0x00000009u, 0x0000001fu, 0x00000019u,
    0x0000000eu, 0x00050063u, 0x0000001au, 0x0000001fu, 0x0000001eu, 0x00000000u, 0x000100fdu, 0x00010038u,
};
static const uint32_t SPV_POOL_SINT[201] = {
    0x07230203u, 0x00010300u, 0x00070000u, 0x00000020u, 0x00000000u, 0x00020011u, 0x00000001u, 0x00020011u,
    0x0000002eu, 0x00020011u, 0x00000032u, 0x00020011u, 0x0000002fu, 0x00020011u, 0x00000038u, 0x00020011u,
    0x00000037u, 0x00020011u, 0x000014b5u, 0x00020011u, 0x000014bdu, 0x0008000au, 0x5f565053u, 0x5f545845u,
    0x63736564u, 0x74706972u, 0x695f726fu, 0x7865646eu, 0x00676e69u, 0x0006000bu, 0x00000001u, 0x4c534c47u,
    0x6474732eu, 0x3035342eu, 0x00000000u, 0x0003000eu, 0x00000000u, 0x00000001u, 0x0006000fu, 0x00000005u,
    0x00000002u, 0x6e69616du, 0x00000000u, 0x00000003u, 0x00060010u, 0x00000002u, 0x00000011u, 0x00000040u,
    0x00000001u, 0x00000001u, 0x00040047u, 0x00000004u, 0x00000022u, 0x00000001u, 0x00040047u, 0x00000004u,
    0x00000021u, 0x00000003u, 0x00030047u, 0x00000005u, 0x000014b4u, 0x00030047u, 0x00000006u, 0x000014b4u,
    0x00020013u, 0x00000007u, 0x00030021u, 0x00000008u, 0x00000007u, 0x00040015u, 0x00000009u, 0x00000020u,
    0x00000000u, 0x00040017u, 0x0000000au, 0x00000009u, 0x00000003u, 0x00040020u, 0x0000000bu, 0x00000001u,
    0x0000000au, 0x00040020u, 0x0000000cu, 0x00000001u, 0x00000009u, 0x0004003bu, 0x0000000bu, 0x00000003u,
    0x00000001u, 0x0004002bu, 0x00000009u, 0x0000000du, 0x00000000u, 0x0004002bu, 0x00000009u, 0x0000000eu,
    0x00000001u, 0x00040015u, 0x0000000fu, 0x00000020u, 0x00000001u, 0x00040017u, 0x00000010u, 0x0000000fu,
    0x00000004u, 0x00090019u, 0x00000011u, 0x0000000fu, 0x00000005u, 0x00000000u, 0x00000000u, 0x00000000u,
    0x00000002u, 0x00000000u, 0x0004002bu, 0x00000009u, 0x00000012u, 0x00000400u, 0x0004001cu, 0x00000013u,
    0x00000011u, 0x00000012u, 0x00040020u, 0x00000014u, 0x00000000u, 0x00000013u, 0x0004003bu, 0x00000014u,
    0x00000004u, 0x00000000u, 0x00040020u, 0x00000015u, 0x00000000u, 0x00000011u, 0x0004002bu, 0x0000000fu,
    0x00000016u, 0x00000000u, 0x00050036u, 0x00000007u, 0x00000002u, 0x00000000u, 0x00000008u, 0x000200f8u,
    0x00000017u, 0x00050041u, 0x0000000cu, 0x00000018u, 0x00000003u, 0x0000000du, 0x0004003du, 0x00000009u,
    0x00000019u, 0x00000018u, 0x00050041u, 0x00000015u, 0x00000005u, 0x00000004u, 0x00000019u, 0x0004003du,
    0x00000011u, 0x00000006u, 0x00000005u, 0x00040053u, 0x00000011u, 0x0000001au, 0x00000006u, 0x00040068u,
    0x00000009u, 0x0000001bu, 0x0000001au, 0x00060062u, 0x00000010u, 0x0000001cu, 0x0000001au, 0x00000019u,
    0x00000000u, 0x00050051u, 0x0000000fu, 0x0000001du, 0x0000001cu, 0x00000000u, 0x00070050u, 0x00000010u,
    0x0000001eu, 0x0000001du, 0x00000016u, 0x00000016u, 0x00000016u, 0x00050080u, 0x00000009u, 0x0000001fu,
    0x00000019u, 0x0000000eu, 0x00050063u, 0x0000001au, 0x0000001fu, 0x0000001eu, 0x00000000u, 0x000100fdu,
    0x00010038u,
};
static const uint32_t SPV_POOL_PAIRED[269] = {
    0x07230203u, 0x00010300u, 0x00070000u, 0x0000002bu, 0x00000000u, 0x00020011u, 0x00000001u, 0x00020011u,
    0x0000002eu, 0x00020011u, 0x00000032u, 0x00020011u, 0x0000002fu, 0x00020011u, 0x00000038u, 0x00020011u,
    0x00000037u, 0x00020011u, 0x000014b5u, 0x00020011u, 0x000014bdu, 0x0008000au, 0x5f565053u, 0x5f545845u,
    0x63736564u, 0x74706972u, 0x695f726fu, 0x7865646eu, 0x00676e69u, 0x0006000bu, 0x00000001u, 0x4c534c47u,
    0x6474732eu, 0x3035342eu, 0x00000000u, 0x0003000eu, 0x00000000u, 0x00000001u, 0x0006000fu, 0x00000005u,
    0x00000002u, 0x6e69616du, 0x00000000u, 0x00000003u, 0x00060010u, 0x00000002u, 0x00000011u, 0x00000040u,
    0x00000001u, 0x00000001u, 0x00040047u, 0x00000004u, 0x00000022u, 0x00000001u, 0x00040047u, 0x00000004u,
    0x00000021u, 0x00000003u, 0x00030047u, 0x00000005u, 0x000014b4u, 0x00030047u, 0x00000006u, 0x000014b4u,
    0x00040047u, 0x00000007u, 0x00000022u, 0x00000001u, 0x00040047u, 0x00000007u, 0x00000021u, 0x00000003u,
    0x00030047u, 0x00000008u, 0x000014b4u, 0x00030047u, 0x00000009u, 0x000014b4u, 0x00020013u, 0x0000000au,
    0x00030021u, 0x0000000bu, 0x0000000au, 0x00040015u, 0x0000000cu, 0x00000020u, 0x00000000u, 0x00040017u,
    0x0000000du, 0x0000000cu, 0x00000003u, 0x00040020u, 0x0000000eu, 0x00000001u, 0x0000000du, 0x00040020u,
    0x0000000fu, 0x00000001u, 0x0000000cu, 0x0004003bu, 0x0000000eu, 0x00000003u, 0x00000001u, 0x0004002bu,
    0x0000000cu, 0x00000010u, 0x00000000u, 0x0004002bu, 0x0000000cu, 0x00000011u, 0x00000001u, 0x00030016u,
    0x00000012u, 0x00000020u, 0x00040017u, 0x00000013u, 0x00000012u, 0x00000004u, 0x00090019u, 0x00000014u,
    0x00000012u, 0x00000005u, 0x00000000u, 0x00000000u, 0x00000000u, 0x00000002u, 0x00000000u, 0x0004002bu,
    0x0000000cu, 0x00000015u, 0x00000400u, 0x0004001cu, 0x00000016u, 0x00000014u, 0x00000015u, 0x00040020u,
    0x00000017u, 0x00000000u, 0x00000016u, 0x0004003bu, 0x00000017u, 0x00000004u, 0x00000000u, 0x00040020u,
    0x00000018u, 0x00000000u, 0x00000014u, 0x0004002bu, 0x00000012u, 0x00000019u, 0x00000000u, 0x00090019u,
    0x0000001au, 0x0000000cu, 0x00000005u, 0x00000000u, 0x00000000u, 0x00000000u, 0x00000002u, 0x00000021u,
    0x0004002bu, 0x0000000cu, 0x0000001bu, 0x00000400u, 0x0004001cu, 0x0000001cu, 0x0000001au, 0x0000001bu,
    0x00040020u, 0x0000001du, 0x00000000u, 0x0000001cu, 0x0004003bu, 0x0000001du, 0x00000007u, 0x00000000u,
    0x00040020u, 0x0000001eu, 0x00000000u, 0x0000001au, 0x00040020u, 0x0000001fu, 0x0000000bu, 0x0000000cu,
    0x00050036u, 0x0000000au, 0x00000002u, 0x00000000u, 0x0000000bu, 0x000200f8u, 0x00000020u, 0x00050041u,
    0x0000000fu, 0x00000021u, 0x00000003u, 0x00000010u, 0x0004003du, 0x0000000cu, 0x00000022u, 0x00000021u,
    0x00050041u, 0x00000018u, 0x00000005u, 0x00000004u, 0x00000022u, 0x0004003du, 0x00000014u, 0x00000006u,
    0x00000005u, 0x00040053u, 0x00000014u, 0x00000023u, 0x00000006u, 0x00040068u, 0x0000000cu, 0x00000024u,
    0x00000023u, 0x00060062u, 0x00000013u, 0x00000025u, 0x00000023u, 0x00000022u, 0x00000000u, 0x00050051u,
    0x00000012u, 0x00000026u, 0x00000025u, 0x00000000u, 0x00070050u, 0x00000013u, 0x00000027u, 0x00000026u,
    0x00000019u, 0x00000019u, 0x00000019u, 0x00050080u, 0x0000000cu, 0x00000028u, 0x00000022u, 0x00000011u,
    0x00050063u, 0x00000023u, 0x00000028u, 0x00000027u, 0x00000000u, 0x00050041u, 0x0000001eu, 0x00000008u,
    0x00000007u, 0x00000022u, 0x0004003du, 0x0000001au, 0x00000009u, 0x00000008u, 0x0006003cu, 0x0000001fu,
    0x00000029u, 0x00000008u, 0x00000022u, 0x00000010u, 0x000700eau, 0x0000000cu, 0x0000002au, 0x00000029u,
    0x00000011u, 0x00000010u, 0x00000011u, 0x000100fdu, 0x00010038u,
};
static const uint32_t SPV_POOL_UINTONLY[170] = {
    0x07230203u, 0x00010300u, 0x00070000u, 0x0000001au, 0x00000000u, 0x00020011u, 0x00000001u, 0x00020011u,
    0x0000002eu, 0x00020011u, 0x00000032u, 0x00020011u, 0x0000002fu, 0x00020011u, 0x00000038u, 0x00020011u,
    0x00000037u, 0x00020011u, 0x000014b5u, 0x00020011u, 0x000014bdu, 0x0008000au, 0x5f565053u, 0x5f545845u,
    0x63736564u, 0x74706972u, 0x695f726fu, 0x7865646eu, 0x00676e69u, 0x0006000bu, 0x00000001u, 0x4c534c47u,
    0x6474732eu, 0x3035342eu, 0x00000000u, 0x0003000eu, 0x00000000u, 0x00000001u, 0x0006000fu, 0x00000005u,
    0x00000002u, 0x6e69616du, 0x00000000u, 0x00000003u, 0x00060010u, 0x00000002u, 0x00000011u, 0x00000040u,
    0x00000001u, 0x00000001u, 0x00040047u, 0x00000004u, 0x00000022u, 0x00000001u, 0x00040047u, 0x00000004u,
    0x00000021u, 0x00000003u, 0x00030047u, 0x00000005u, 0x000014b4u, 0x00030047u, 0x00000006u, 0x000014b4u,
    0x00020013u, 0x00000007u, 0x00030021u, 0x00000008u, 0x00000007u, 0x00040015u, 0x00000009u, 0x00000020u,
    0x00000000u, 0x00040017u, 0x0000000au, 0x00000009u, 0x00000003u, 0x00040020u, 0x0000000bu, 0x00000001u,
    0x0000000au, 0x00040020u, 0x0000000cu, 0x00000001u, 0x00000009u, 0x0004003bu, 0x0000000bu, 0x00000003u,
    0x00000001u, 0x0004002bu, 0x00000009u, 0x0000000du, 0x00000000u, 0x0004002bu, 0x00000009u, 0x0000000eu,
    0x00000001u, 0x00090019u, 0x0000000fu, 0x00000009u, 0x00000005u, 0x00000000u, 0x00000000u, 0x00000000u,
    0x00000002u, 0x00000021u, 0x0004002bu, 0x00000009u, 0x00000010u, 0x00000400u, 0x0004001cu, 0x00000011u,
    0x0000000fu, 0x00000010u, 0x00040020u, 0x00000012u, 0x00000000u, 0x00000011u, 0x0004003bu, 0x00000012u,
    0x00000004u, 0x00000000u, 0x00040020u, 0x00000013u, 0x00000000u, 0x0000000fu, 0x00040020u, 0x00000014u,
    0x0000000bu, 0x00000009u, 0x00050036u, 0x00000007u, 0x00000002u, 0x00000000u, 0x00000008u, 0x000200f8u,
    0x00000015u, 0x00050041u, 0x0000000cu, 0x00000016u, 0x00000003u, 0x0000000du, 0x0004003du, 0x00000009u,
    0x00000017u, 0x00000016u, 0x00050041u, 0x00000013u, 0x00000005u, 0x00000004u, 0x00000017u, 0x0004003du,
    0x0000000fu, 0x00000006u, 0x00000005u, 0x0006003cu, 0x00000014u, 0x00000018u, 0x00000005u, 0x00000017u,
    0x0000000du, 0x000700eau, 0x00000009u, 0x00000019u, 0x00000018u, 0x0000000eu, 0x0000000du, 0x0000000eu,
    0x000100fdu, 0x00010038u,
};
static const uint32_t SPV_POOL_SET0[184] = {
    0x07230203u, 0x00010300u, 0x00070000u, 0x0000001du, 0x00000000u, 0x00020011u, 0x00000001u, 0x00020011u,
    0x0000002eu, 0x00020011u, 0x00000032u, 0x00020011u, 0x0000002fu, 0x00020011u, 0x00000038u, 0x00020011u,
    0x00000037u, 0x00020011u, 0x000014b5u, 0x00020011u, 0x000014bdu, 0x0008000au, 0x5f565053u, 0x5f545845u,
    0x63736564u, 0x74706972u, 0x695f726fu, 0x7865646eu, 0x00676e69u, 0x0006000bu, 0x00000001u, 0x4c534c47u,
    0x6474732eu, 0x3035342eu, 0x00000000u, 0x0003000eu, 0x00000000u, 0x00000001u, 0x0006000fu, 0x00000005u,
    0x00000002u, 0x6e69616du, 0x00000000u, 0x00000003u, 0x00060010u, 0x00000002u, 0x00000011u, 0x00000040u,
    0x00000001u, 0x00000001u, 0x00040047u, 0x00000004u, 0x00000022u, 0x00000000u, 0x00040047u, 0x00000004u,
    0x00000021u, 0x00000005u, 0x00030047u, 0x00000005u, 0x000014b4u, 0x00020013u, 0x00000006u, 0x00030021u,
    0x00000007u, 0x00000006u, 0x00040015u, 0x00000008u, 0x00000020u, 0x00000000u, 0x00040017u, 0x00000009u,
    0x00000008u, 0x00000003u, 0x00040020u, 0x0000000au, 0x00000001u, 0x00000009u, 0x00040020u, 0x0000000bu,
    0x00000001u, 0x00000008u, 0x0004003bu, 0x0000000au, 0x00000003u, 0x00000001u, 0x0004002bu, 0x00000008u,
    0x0000000cu, 0x00000000u, 0x0004002bu, 0x00000008u, 0x0000000du, 0x00000001u, 0x00030016u, 0x0000000eu,
    0x00000020u, 0x00040017u, 0x0000000fu, 0x0000000eu, 0x00000004u, 0x00090019u, 0x00000010u, 0x0000000eu,
    0x00000005u, 0x00000000u, 0x00000000u, 0x00000000u, 0x00000002u, 0x00000000u, 0x00040020u, 0x00000011u,
    0x00000000u, 0x00000010u, 0x0004003bu, 0x00000011u, 0x00000004u, 0x00000000u, 0x0004002bu, 0x0000000eu,
    0x00000012u, 0x00000000u, 0x00050036u, 0x00000006u, 0x00000002u, 0x00000000u, 0x00000007u, 0x000200f8u,
    0x00000013u, 0x00050041u, 0x0000000bu, 0x00000014u, 0x00000003u, 0x0000000cu, 0x0004003du, 0x00000008u,
    0x00000015u, 0x00000014u, 0x00040053u, 0x00000011u, 0x00000016u, 0x00000004u, 0x0004003du, 0x00000010u,
    0x00000005u, 0x00000016u, 0x00040053u, 0x00000010u, 0x00000017u, 0x00000005u, 0x00040068u, 0x00000008u,
    0x00000018u, 0x00000017u, 0x00060062u, 0x0000000fu, 0x00000019u, 0x00000017u, 0x00000015u, 0x00000000u,
    0x00050051u, 0x0000000eu, 0x0000001au, 0x00000019u, 0x00000000u, 0x00070050u, 0x0000000fu, 0x0000001bu,
    0x0000001au, 0x00000012u, 0x00000012u, 0x00000012u, 0x00050080u, 0x00000008u, 0x0000001cu, 0x00000015u,
    0x0000000du, 0x00050063u, 0x00000017u, 0x0000001cu, 0x0000001bu, 0x00000000u, 0x000100fdu, 0x00010038u,
};
static const uint32_t SPV_POOL_REFUSAL[215] = {
    0x07230203u, 0x00010300u, 0x00070000u, 0x00000022u, 0x00000000u, 0x00020011u, 0x00000001u, 0x00020011u,
    0x0000002eu, 0x00020011u, 0x00000032u, 0x00020011u, 0x0000002fu, 0x00020011u, 0x00000038u, 0x00020011u,
    0x00000037u, 0x00020011u, 0x000014b5u, 0x00020011u, 0x000014bdu, 0x0008000au, 0x5f565053u, 0x5f545845u,
    0x63736564u, 0x74706972u, 0x695f726fu, 0x7865646eu, 0x00676e69u, 0x0006000bu, 0x00000001u, 0x4c534c47u,
    0x6474732eu, 0x3035342eu, 0x00000000u, 0x0003000eu, 0x00000000u, 0x00000001u, 0x0006000fu, 0x00000005u,
    0x00000002u, 0x6e69616du, 0x00000000u, 0x00000003u, 0x00060010u, 0x00000002u, 0x00000011u, 0x00000040u,
    0x00000001u, 0x00000001u, 0x00040047u, 0x00000004u, 0x00000022u, 0x00000001u, 0x00040047u, 0x00000004u,
    0x00000021u, 0x00000003u, 0x00030047u, 0x00000005u, 0x000014b4u, 0x00030047u, 0x00000006u, 0x000014b4u,
    0x00020013u, 0x00000007u, 0x00030021u, 0x00000008u, 0x00000007u, 0x00040015u, 0x00000009u, 0x00000020u,
    0x00000000u, 0x00040017u, 0x0000000au, 0x00000009u, 0x00000003u, 0x00040020u, 0x0000000bu, 0x00000001u,
    0x0000000au, 0x00040020u, 0x0000000cu, 0x00000001u, 0x00000009u, 0x0004003bu, 0x0000000bu, 0x00000003u,
    0x00000001u, 0x0004002bu, 0x00000009u, 0x0000000du, 0x00000000u, 0x0004002bu, 0x00000009u, 0x0000000eu,
    0x00000001u, 0x00030016u, 0x0000000fu, 0x00000020u, 0x00040017u, 0x00000010u, 0x0000000fu, 0x00000004u,
    0x00090019u, 0x00000011u, 0x0000000fu, 0x00000005u, 0x00000000u, 0x00000000u, 0x00000000u, 0x00000002u,
    0x00000003u, 0x0004002bu, 0x00000009u, 0x00000012u, 0x00000400u, 0x0004001cu, 0x00000013u, 0x00000011u,
    0x00000012u, 0x00040020u, 0x00000014u, 0x00000000u, 0x00000013u, 0x0004003bu, 0x00000014u, 0x00000004u,
    0x00000000u, 0x00040020u, 0x00000015u, 0x00000000u, 0x00000011u, 0x0004002bu, 0x0000000fu, 0x00000016u,
    0x00000000u, 0x00040020u, 0x00000017u, 0x0000000bu, 0x0000000fu, 0x00050036u, 0x00000007u, 0x00000002u,
    0x00000000u, 0x00000008u, 0x000200f8u, 0x00000018u, 0x00050041u, 0x0000000cu, 0x00000019u, 0x00000003u,
    0x0000000du, 0x0004003du, 0x00000009u, 0x0000001au, 0x00000019u, 0x00050041u, 0x00000015u, 0x00000005u,
    0x00000004u, 0x0000001au, 0x0004003du, 0x00000011u, 0x00000006u, 0x00000005u, 0x00040053u, 0x00000011u,
    0x0000001bu, 0x00000006u, 0x00040068u, 0x00000009u, 0x0000001cu, 0x0000001bu, 0x00060062u, 0x00000010u,
    0x0000001du, 0x0000001bu, 0x0000001au, 0x00000000u, 0x00050051u, 0x0000000fu, 0x0000001eu, 0x0000001du,
    0x00000000u, 0x00070050u, 0x00000010u, 0x0000001fu, 0x0000001eu, 0x00000016u, 0x00000016u, 0x00000016u,
    0x00050080u, 0x00000009u, 0x00000020u, 0x0000001au, 0x0000000eu, 0x0006003cu, 0x00000017u, 0x00000021u,
    0x00000005u, 0x0000001au, 0x0000000du, 0x000500e4u, 0x00000021u, 0x0000000eu, 0x0000000du, 0x00000016u,
    0x00050063u, 0x0000001bu, 0x00000020u, 0x0000001fu, 0x00000000u, 0x000100fdu, 0x00010038u,
};
    {   // vka_spv_pool_texel_uint: float/sint Set 1 binding 3 pool texel arrays retyped to uint, bit-cast at each read and
        // write; a uint atomic variable at the same binding is left untouched; set 0 and uint-only modules are no-ops (NULL,
        // err empty); a texel pointer on the float variable refuses the module (NULL, err set)
        struct { const uint32_t *m; size_t n; const char *tag; int patched; } pc[] = {
            {SPV_POOL_FLOAT, sizeof SPV_POOL_FLOAT / 4, "pool float", 1},
            {SPV_POOL_SINT, sizeof SPV_POOL_SINT / 4, "pool sint", 1},
            {SPV_POOL_PAIRED, sizeof SPV_POOL_PAIRED / 4, "pool paired", 1},
            {SPV_POOL_UINTONLY, sizeof SPV_POOL_UINTONLY / 4, "pool uint-only", 0},
            {SPV_POOL_SET0, sizeof SPV_POOL_SET0 / 4, "pool set0", 0},
        };
        for (size_t t = 0; t < sizeof pc / sizeof pc[0]; t++) {
            err[0] = 0;
            uint32_t *x = vka_spv_pool_texel_uint(pc[t].m, pc[t].n, &on, err, sizeof err);
            if (!pc[t].patched) {
                CHECK(!x && !err[0], "%s: left alone (got %p, err '%s')", pc[t].tag, (void*)x, err);
                free(x);
                continue;
            }
            CHECK(x, "%s: not retyped: %s", pc[t].tag, err);
            if (!x) continue;
            int bc = count_op(x, on, 124) - count_op(pc[t].m, pc[t].n, 124);
            CHECK(bc == 2, "%s: a bit-cast at the read and the write (%d)", pc[t].tag, bc);
            CHECK(count_op(x, on, 25) == count_op(pc[t].m, pc[t].n, 25) + 1, "%s: one uint twin image type", pc[t].tag);
            CHECK(count_op(x, on, 98) == count_op(pc[t].m, pc[t].n, 98) && count_op(x, on, 99) == count_op(pc[t].m, pc[t].n, 99), "%s: reads and writes kept", pc[t].tag);
            if (val) CHECK(validate(x, on, pc[t].tag), "%s retyped valid", pc[t].tag);
            free(x);
        }
        {   // the paired module's atomic on the uint variable is untouched: same texel-pointer and atomic counts
            err[0] = 0;
            uint32_t *x = vka_spv_pool_texel_uint(SPV_POOL_PAIRED, sizeof SPV_POOL_PAIRED / 4, &on, err, sizeof err);
            CHECK(x, "pool paired atomic: not retyped: %s", err);
            if (x) {
                CHECK(count_op(x, on, 60) == count_op(SPV_POOL_PAIRED, sizeof SPV_POOL_PAIRED / 4, 60), "pool paired: texel pointer kept (%d)", count_op(x, on, 60));
                free(x);
            }
        }
        err[0] = 0;
        uint32_t *r = vka_spv_pool_texel_uint(SPV_POOL_REFUSAL, sizeof SPV_POOL_REFUSAL / 4, &on, err, sizeof err);
        CHECK(!r && err[0], "pool texel pointer on the float variable refused (%s)", err);
        free(r);
    }
    {   // vka_spv_fix_member_strides: move OpMemberDecorate ArrayStride onto the array type and strip the invalid member decoration
        uint32_t m[256], tmp[256];
        size_t mn, out_nw = 99;
        uint32_t moved = 7, stripped = 9, *p;
        // 1) valid module without OpMemberDecorate ArrayStride: no copy, err empty
        mn = build_stride_module(m, MSM_VALID_NO_MEMBER);
        err[0] = 'x';
        p = vka_spv_fix_member_strides(m, mn, &out_nw, &moved, &stripped, err, sizeof err);
        CHECK(!p && err[0] == '\0' && out_nw == 0 && moved == 0 && stripped == 0, "fix_strides: valid module left alone (err '%s', %zu %u %u)", err, out_nw, moved, stripped);
        free(p);
        if (val) CHECK(validate11(m, mn, "stride baseline"), "baseline stride module valid under vulkan1.1");
        // 2) basic array member decoration
        mn = build_stride_module(m, MSM_BASIC);
        err[0] = 0;
        p = vka_spv_fix_member_strides(m, mn, &out_nw, &moved, &stripped, err, sizeof err);
        CHECK(p && moved == 1 && stripped == 1 && out_nw == mn - 1, "fix_strides basic: patched %p moved %u stripped %u words %zu of %zu (%s)", (void*)p, moved, stripped, out_nw, mn, err);
        if (p) {
            CHECK(has_deco(p, out_nw, 7, 6, 16), "fix_strides basic: OpDecorate ArrayStride 16 added");
            CHECK(!has_member_deco(p, out_nw, 6), "fix_strides basic: member ArrayStride stripped");
            if (val) CHECK(validate11(p, out_nw, "fix_strides basic"), "basic fixed module valid under vulkan1.1");
            free(p);
        }
        // 3) runtime array member decoration
        mn = build_stride_module(m, MSM_RUNTIME);
        err[0] = 0;
        p = vka_spv_fix_member_strides(m, mn, &out_nw, &moved, &stripped, err, sizeof err);
        CHECK(p && moved == 1 && stripped == 1, "fix_strides runtime: patched %p moved %u stripped %u (%s)", (void*)p, moved, stripped, err);
        if (p) {
            CHECK(has_deco(p, out_nw, 7, 6, 16) && !has_member_deco(p, out_nw, 6), "fix_strides runtime: decoration moved and member stripped");
            if (val) CHECK(validate11(p, out_nw, "fix_strides runtime"), "runtime fixed module valid under vulkan1.1");
            free(p);
        }
        // 4) two members sharing one array type with the same stride: one OpDecorate, both member decorations stripped
        mn = build_stride_module(m, MSM_SHARED_SAME);
        err[0] = 0;
        p = vka_spv_fix_member_strides(m, mn, &out_nw, &moved, &stripped, err, sizeof err);
        CHECK(p && moved == 1 && stripped == 2 && out_nw == mn - 6, "fix_strides shared same: patched %p moved %u stripped %u words %zu of %zu (%s)", (void*)p, moved, stripped, out_nw, mn, err);
        if (p) {
            CHECK(has_deco(p, out_nw, 7, 6, 16) && !has_member_deco(p, out_nw, 6), "fix_strides shared same: one decoration, no member decoration");
            CHECK(count_op(p, out_nw, 71) == count_op(m, mn, 71) + 1, "fix_strides shared same: exactly one OpDecorate added");
            if (val) CHECK(validate11(p, out_nw, "fix_strides shared same"), "shared same fixed module valid under vulkan1.1");
            free(p);
        }
        // 5) two members sharing one array type with conflicting strides: refused
        mn = build_stride_module(m, MSM_SHARED_CONFLICT);
        err[0] = 0; out_nw = 99; moved = 7; stripped = 9;
        p = vka_spv_fix_member_strides(m, mn, &out_nw, &moved, &stripped, err, sizeof err);
        CHECK(!p && err[0] && out_nw == 0 && moved == 0 && stripped == 0, "fix_strides shared conflict refused (%s)", err);
        free(p);
        // 6) existing type ArrayStride: same -> strip member only; different -> refused
        mn = build_stride_module(m, MSM_EXISTING_SAME);
        err[0] = 0;
        p = vka_spv_fix_member_strides(m, mn, &out_nw, &moved, &stripped, err, sizeof err);
        CHECK(p && moved == 0 && stripped == 1 && out_nw == mn - 5, "fix_strides existing same: patched %p moved %u stripped %u (%s)", (void*)p, moved, stripped, err);
        if (p) {
            CHECK(has_deco(p, out_nw, 7, 6, 16) && !has_member_deco(p, out_nw, 6), "fix_strides existing same: no duplicate, member stripped");
            CHECK(count_op(p, out_nw, 71) == count_op(m, mn, 71), "fix_strides existing same: no new OpDecorate");
            if (val) CHECK(validate11(p, out_nw, "fix_strides existing same"), "existing same fixed module valid under vulkan1.1");
            free(p);
        }
        mn = build_stride_module(m, MSM_EXISTING_DIFF);
        err[0] = 0;
        p = vka_spv_fix_member_strides(m, mn, &out_nw, &moved, &stripped, err, sizeof err);
        CHECK(!p && err[0], "fix_strides existing conflict refused (%s)", err);
        free(p);
        // 7) ArrayStride member decoration on a non-array member: refused
        mn = build_stride_module(m, MSM_NON_ARRAY);
        err[0] = 0;
        p = vka_spv_fix_member_strides(m, mn, &out_nw, &moved, &stripped, err, sizeof err);
        CHECK(!p && err[0], "fix_strides non-array member refused (%s)", err);
        free(p);
        // 8) malformed inputs: short header, bad magic, wordCount 0, out-of-bounds wordCount, null arguments
        mn = build_stride_module(m, MSM_BASIC);
        err[0] = 0;
        p = vka_spv_fix_member_strides(m, 4, &out_nw, &moved, &stripped, err, sizeof err);
        CHECK(!p && err[0] && out_nw == 0 && moved == 0 && stripped == 0, "fix_strides short header refused (%s)", err);
        err[0] = 0;
        p = vka_spv_fix_member_strides(m, mn, NULL, &moved, &stripped, err, sizeof err);
        CHECK(!p && err[0], "fix_strides null out_nw refused (%s)", err);
        memcpy(tmp, m, mn * sizeof *m); tmp[0] = 0;
        err[0] = 0;
        p = vka_spv_fix_member_strides(tmp, mn, &out_nw, &moved, &stripped, err, sizeof err);
        CHECK(!p && err[0], "fix_strides bad magic refused (%s)", err);
        memcpy(tmp, m, mn * sizeof *m); tmp[5] = 0;
        err[0] = 0;
        p = vka_spv_fix_member_strides(tmp, mn, &out_nw, &moved, &stripped, err, sizeof err);
        CHECK(!p && err[0], "fix_strides zero wordCount refused (%s)", err);
        memcpy(tmp, m, mn * sizeof *m); tmp[5] = (0xffffu << 16) | (tmp[5] & 0xffffu);
        err[0] = 0;
        p = vka_spv_fix_member_strides(tmp, mn, &out_nw, &moved, &stripped, err, sizeof err);
        CHECK(!p && err[0], "fix_strides out-of-bounds wordCount refused (%s)", err);
        err[0] = 0;
        p = vka_spv_fix_member_strides(NULL, mn, &out_nw, &moved, &stripped, err, sizeof err);
        CHECK(!p && err[0], "fix_strides null module refused (%s)", err);
    }
    {   // vka_spv_entry_model
        uint32_t m[256];
        size_t mn;
        CHECK(vka_spv_entry_model(SPV_TRI_VERT, sizeof SPV_TRI_VERT / 4) == 0, "entry_model vertex = 0");
        CHECK(vka_spv_entry_model(SPV_TRI_FRAG, sizeof SPV_TRI_FRAG / 4) == 4, "entry_model fragment = 4");
        mn = build_stride_module(m, MSM_VALID_NO_MEMBER);
        CHECK(vka_spv_entry_model(m, mn) == 5, "entry_model GLCompute = 5");
        mn = build_matrix_module(m, MXM_BASE);
        CHECK(vka_spv_entry_model(m, mn) == 5, "entry_model matrix module GLCompute = 5");
        CHECK(vka_spv_entry_model(NULL, mn) == -1, "entry_model NULL = -1");
        CHECK(vka_spv_entry_model(m, 4) == -1, "entry_model short = -1");
        m[0] = 0;
        CHECK(vka_spv_entry_model(m, mn) == -1, "entry_model bad magic = -1");
        m[0] = 0x07230203;
        m[5] = 0;
        CHECK(vka_spv_entry_model(m, mn) == -1, "entry_model zero wordCount = -1");
        m[5] = (0xffffu << 16) | (m[5] & 0xffffu);
        CHECK(vka_spv_entry_model(m, mn) == -1, "entry_model out-of-bounds wordCount = -1");
    }
    {   // vka_spv_fix_matrix_layout
        uint32_t m[256], tmp[256];
        size_t mn, out_nw = 99;
        uint32_t fixed = 7, *p;
        char err[200];
        // no MatrixStride: allocation-free fast path, NULL with empty err
        mn = build_stride_module(m, MSM_VALID_NO_MEMBER);
        err[0] = 'x'; out_nw = 99; fixed = 7;
        p = vka_spv_fix_matrix_layout(m, mn, 0, &out_nw, &fixed, err, sizeof err);
        CHECK(!p && err[0] == '\0' && out_nw == 0 && fixed == 0, "matrix no-op: NULL empty err (%s, %zu, %u)", err, out_nw, fixed);
        free(p);
        // ColMajor insert
        mn = build_matrix_module(m, MXM_BASE);
        err[0] = 0; out_nw = 99; fixed = 7;
        p = vka_spv_fix_matrix_layout(m, mn, 0, &out_nw, &fixed, err, sizeof err);
        CHECK(p && fixed == 1 && out_nw == mn + 4, "matrix ColMajor patched %p fixed %u words %zu of %zu (%s)", (void *)p, fixed, out_nw, mn, err);
        if (p) {
            CHECK(has_member_deco_at(p, out_nw, 8, 0, 5), "matrix ColMajor member decoration added");
            CHECK(!has_member_deco_at(p, out_nw, 8, 0, 4), "matrix ColMajor: no RowMajor added");
            if (val) CHECK(validate11(p, out_nw, "matrix ColMajor"), "matrix ColMajor module valid under vulkan1.1");
            free(p);
        }
        // RowMajor insert
        mn = build_matrix_module(m, MXM_BASE);
        err[0] = 0; out_nw = 99; fixed = 7;
        p = vka_spv_fix_matrix_layout(m, mn, 1, &out_nw, &fixed, err, sizeof err);
        CHECK(p && fixed == 1 && out_nw == mn + 4, "matrix RowMajor patched %p fixed %u words %zu of %zu (%s)", (void *)p, fixed, out_nw, mn, err);
        if (p) {
            CHECK(has_member_deco_at(p, out_nw, 8, 0, 4), "matrix RowMajor member decoration added");
            CHECK(!has_member_deco_at(p, out_nw, 8, 0, 5), "matrix RowMajor: no ColMajor added");
            if (val) CHECK(validate11(p, out_nw, "matrix RowMajor"), "matrix RowMajor module valid under vulkan1.1");
            free(p);
        }
        // already decorated ColMajor / RowMajor: no copy, empty err
        for (int kind = MXM_EXISTING_COL; kind <= MXM_EXISTING_ROW; kind++) {
            mn = build_matrix_module(m, kind);
            err[0] = 'x'; out_nw = 99; fixed = 7;
            p = vka_spv_fix_matrix_layout(m, mn, 0, &out_nw, &fixed, err, sizeof err);
            CHECK(!p && err[0] == '\0' && out_nw == 0 && fixed == 0, "matrix existing major (%d): NULL empty err (%s, %zu, %u)", kind, err, out_nw, fixed);
            free(p);
            if (val) CHECK(validate11(m, mn, "matrix existing major baseline"), "matrix existing major baseline valid under vulkan1.1");
        }
        // array of matrices
        mn = build_matrix_module(m, MXM_ARRAY);
        err[0] = 0; out_nw = 99; fixed = 7;
        p = vka_spv_fix_matrix_layout(m, mn, 0, &out_nw, &fixed, err, sizeof err);
        CHECK(p && fixed == 1 && out_nw == mn + 4, "matrix array patched %p fixed %u words %zu of %zu (%s)", (void *)p, fixed, out_nw, mn, err);
        if (p) {
            CHECK(has_member_deco_at(p, out_nw, 8, 0, 5), "matrix array ColMajor added");
            if (val) CHECK(validate11(p, out_nw, "matrix array"), "matrix array module valid under vulkan1.1");
            free(p);
        }
        // non-matrix member refused
        mn = build_matrix_module(m, MXM_NON_MATRIX);
        err[0] = 0;
        p = vka_spv_fix_matrix_layout(m, mn, 0, &out_nw, &fixed, err, sizeof err);
        CHECK(!p && err[0], "matrix non-matrix member refused (%s)", err);
        free(p);
        // both ColMajor and RowMajor refused
        mn = build_matrix_module(m, MXM_BOTH);
        err[0] = 0;
        p = vka_spv_fix_matrix_layout(m, mn, 0, &out_nw, &fixed, err, sizeof err);
        CHECK(!p && err[0], "matrix both major decorations refused (%s)", err);
        free(p);
        // malformed inputs
        mn = build_matrix_module(m, MXM_BASE);
        err[0] = 0; out_nw = 99; fixed = 7;
        p = vka_spv_fix_matrix_layout(m, 4, 0, &out_nw, &fixed, err, sizeof err);
        CHECK(!p && err[0] && out_nw == 0 && fixed == 0, "matrix short header refused (%s)", err);
        err[0] = 0;
        p = vka_spv_fix_matrix_layout(m, mn, 0, NULL, &fixed, err, sizeof err);
        CHECK(!p && err[0], "matrix null out_nw refused (%s)", err);
        memcpy(tmp, m, mn * sizeof *m); tmp[0] = 0;
        err[0] = 0;
        p = vka_spv_fix_matrix_layout(tmp, mn, 0, &out_nw, &fixed, err, sizeof err);
        CHECK(!p && err[0], "matrix bad magic refused (%s)", err);
        memcpy(tmp, m, mn * sizeof *m); tmp[5] = 0;
        err[0] = 0;
        p = vka_spv_fix_matrix_layout(tmp, mn, 0, &out_nw, &fixed, err, sizeof err);
        CHECK(!p && err[0], "matrix zero wordCount refused (%s)", err);
        memcpy(tmp, m, mn * sizeof *m); tmp[5] = (0xffffu << 16) | (tmp[5] & 0xffffu);
        err[0] = 0;
        p = vka_spv_fix_matrix_layout(tmp, mn, 0, &out_nw, &fixed, err, sizeof err);
        CHECK(!p && err[0], "matrix out-of-bounds wordCount refused (%s)", err);
        err[0] = 0;
        p = vka_spv_fix_matrix_layout(NULL, mn, 0, &out_nw, &fixed, err, sizeof err);
        CHECK(!p && err[0], "matrix null module refused (%s)", err);
        uint32_t bad[16];
        size_t bk = 0;
        bad[bk++] = 0x07230203; bad[bk++] = 0x00010300; bad[bk++] = 0; bad[bk++] = 14; bad[bk++] = 0;
        bad[bk++] = (4u << 16) | 72; bad[bk++] = 8; bad[bk++] = 0; bad[bk++] = 7;   // MatrixStride with wrong length (no value)
        err[0] = 0;
        p = vka_spv_fix_matrix_layout(bad, bk, 0, &out_nw, &fixed, err, sizeof err);
        CHECK(!p && err[0], "matrix MatrixStride wrong length refused (%s)", err);
    }
    {   // vka_spv_dual_src
        uint32_t m[256], tmp[256];
        size_t mn, out_nw = 0;
        uint32_t *p;
        char err[200];
        // Fragment Loc 0 + Loc 1 -> Loc 0 + Index 1
        mn = build_dual_module(m, DSM_FRAG_BASIC);
        err[0] = 0; out_nw = 0;
        p = vka_spv_dual_src(m, mn, &out_nw, err, sizeof err);
        CHECK(p && out_nw == mn + 4, "dual basic patched %p words %zu of %zu (%s)", (void *)p, out_nw, mn, err);
        if (p) {
            CHECK(has_deco(p, out_nw, 8, 30, 0), "dual basic: out1 Location 0");
            CHECK(has_deco(p, out_nw, 8, 32, 1), "dual basic: out1 Index 1");
            CHECK(!has_deco(p, out_nw, 8, 30, 1), "dual basic: Location 1 removed");
            if (val) CHECK(validate11(p, out_nw, "dual basic"), "dual basic module valid under vulkan1.1");
            free(p);
        }
        // Fragment with BuiltIn gl_FragDepth
        mn = build_dual_module(m, DSM_FRAG_DEPTH);
        err[0] = 0; out_nw = 0;
        p = vka_spv_dual_src(m, mn, &out_nw, err, sizeof err);
        CHECK(p && out_nw == mn + 4, "dual BuiltIn depth patched %p words %zu of %zu (%s)", (void *)p, out_nw, mn, err);
        if (p) {
            if (val) CHECK(validate11(p, out_nw, "dual BuiltIn depth"), "dual BuiltIn depth module valid under vulkan1.1");
            free(p);
        }
        // Vertex with Loc 0 + Loc 1 left untouched: NULL, empty err
        mn = build_dual_module(m, DSM_VERTEX);
        err[0] = 'x'; out_nw = 99;
        p = vka_spv_dual_src(m, mn, &out_nw, err, sizeof err);
        CHECK(!p && err[0] == '\0', "dual vertex left untouched (%s)", err);
        free(p);
        // Component on Location 1 refused
        mn = build_dual_module(m, DSM_FRAG_COMPONENT);
        err[0] = 0;
        p = vka_spv_dual_src(m, mn, &out_nw, err, sizeof err);
        CHECK(!p && err[0], "dual Component on Location 1 refused (%s)", err);
        free(p);
        // Existing Index refused
        mn = build_dual_module(m, DSM_FRAG_INDEX);
        err[0] = 0;
        p = vka_spv_dual_src(m, mn, &out_nw, err, sizeof err);
        CHECK(!p && err[0], "dual existing Index refused (%s)", err);
        free(p);
        // Missing Location 1 refused
        mn = build_dual_module(m, DSM_FRAG_NO_LOC1);
        err[0] = 0;
        p = vka_spv_dual_src(m, mn, &out_nw, err, sizeof err);
        CHECK(!p && err[0], "dual missing Location 1 refused (%s)", err);
        free(p);
        // Malformed inputs
        mn = build_dual_module(m, DSM_FRAG_BASIC);
        err[0] = 0;
        p = vka_spv_dual_src(NULL, mn, &out_nw, err, sizeof err);
        CHECK(!p && err[0], "dual null module refused (%s)", err);
        err[0] = 0;
        p = vka_spv_dual_src(m, 4, &out_nw, err, sizeof err);
        CHECK(!p && err[0], "dual short header refused (%s)", err);
        memcpy(tmp, m, mn * sizeof *m); tmp[0] = 0;
        err[0] = 0;
        p = vka_spv_dual_src(tmp, mn, &out_nw, err, sizeof err);
        CHECK(!p && err[0], "dual bad magic refused (%s)", err);
        memcpy(tmp, m, mn * sizeof *m); tmp[5] = 0;
        err[0] = 'x';
        p = vka_spv_dual_src(tmp, mn, &out_nw, err, sizeof err);
        CHECK(!p, "dual malformed instruction returned NULL");
        free(p);
    }
    {   // vka_spv_nonuniform_ubo_arrays
        uint32_t m[256], tmp[256];
        size_t mn, out_nw = 99;
        uint32_t marked = 7, *p;
        char err[200];
        // dynamic descriptor array index: caps + extension + NonUniform on access-chain result and index
        mn = build_nonuniform_module(m, NUA_BASE);
        err[0] = 0; out_nw = 99; marked = 7;
        p = vka_spv_nonuniform_ubo_arrays(m, mn, &out_nw, &marked, err, sizeof err);
        CHECK(p && marked == 2 && out_nw == mn + 18, "nonuniform base patched %p marked %u words %zu of %zu (%s)", (void *)p, marked, out_nw, mn, err);
        if (p) {
            CHECK(p[1] == m[1] && p[3] == m[3], "nonuniform base keeps version and id bound");
            CHECK(count_op(p, out_nw, 17) == 3, "nonuniform base: two capabilities added (%d)", count_op(p, out_nw, 17));
            CHECK(count_op(p, out_nw, 10) == 1, "nonuniform base: SPV_EXT_descriptor_indexing added (%d)", count_op(p, out_nw, 10));
            CHECK(count_deco3(p, out_nw, 5300) == 2, "nonuniform base: two NonUniform decorations (%d)", count_deco3(p, out_nw, 5300));
            CHECK(has_deco_nonuniform(p, out_nw, 21) && has_deco_nonuniform(p, out_nw, 22), "nonuniform base: index and access chain marked");
            if (val) {
                CHECK(validate11(p, out_nw, "nonuniform base"), "nonuniform base valid under vulkan1.1");
                CHECK(validate12(p, out_nw, "nonuniform base"), "nonuniform base valid under vulkan1.2");
            }
            free(p);
        }
        // constant descriptor index with dynamic member array index: no false positive, empty err
        mn = build_nonuniform_module(m, NUA_CONST_IDX_DYN_MEMBER);
        err[0] = 'x'; out_nw = 99; marked = 7;
        p = vka_spv_nonuniform_ubo_arrays(m, mn, &out_nw, &marked, err, sizeof err);
        CHECK(!p && err[0] == '\0' && out_nw == 0 && marked == 0, "nonuniform const index no-op (%s, %zu, %u)", err, out_nw, marked);
        free(p);
        // single Block UBO (not a descriptor array): no-op, empty err
        mn = build_nonuniform_module(m, NUA_SINGLE_BLOCK);
        err[0] = 'x'; out_nw = 99; marked = 7;
        p = vka_spv_nonuniform_ubo_arrays(m, mn, &out_nw, &marked, err, sizeof err);
        CHECK(!p && err[0] == '\0' && out_nw == 0 && marked == 0, "nonuniform single block no-op (%s, %zu, %u)", err, out_nw, marked);
        free(p);
        // already decorated with caps + extension + both NonUniform decorations: no-op, no duplicates
        mn = build_nonuniform_module(m, NUA_ALREADY);
        err[0] = 'x'; out_nw = 99; marked = 7;
        p = vka_spv_nonuniform_ubo_arrays(m, mn, &out_nw, &marked, err, sizeof err);
        CHECK(!p && err[0] == '\0' && out_nw == 0 && marked == 0, "nonuniform already decorated no-op (%s, %zu, %u)", err, out_nw, marked);
        free(p);
        if (val) {
            CHECK(validate11(m, mn, "nonuniform already baseline"), "nonuniform already baseline valid under vulkan1.1");
            CHECK(validate12(m, mn, "nonuniform already baseline"), "nonuniform already baseline valid under vulkan1.2");
        }
        // partially decorated (access chain already NonUniform): only the index is added, caps/extension not duplicated
        mn = build_nonuniform_module(m, NUA_PARTIAL);
        err[0] = 0; out_nw = 99; marked = 7;
        p = vka_spv_nonuniform_ubo_arrays(m, mn, &out_nw, &marked, err, sizeof err);
        CHECK(p && marked == 1 && out_nw == mn + 3, "nonuniform partial patched %p marked %u words %zu of %zu (%s)", (void *)p, marked, out_nw, mn, err);
        if (p) {
            CHECK(count_op(p, out_nw, 17) == 3 && count_op(p, out_nw, 10) == 1, "nonuniform partial: no duplicate caps/extension");
            CHECK(count_deco3(p, out_nw, 5300) == 2 && has_deco_nonuniform(p, out_nw, 21) && has_deco_nonuniform(p, out_nw, 22),
                  "nonuniform partial: existing result kept, index added");
            if (val) {
                CHECK(validate11(p, out_nw, "nonuniform partial"), "nonuniform partial valid under vulkan1.1");
                CHECK(validate12(p, out_nw, "nonuniform partial"), "nonuniform partial valid under vulkan1.2");
            }
            free(p);
        }
        // malformed inputs
        mn = build_nonuniform_module(m, NUA_BASE);
        err[0] = 0; out_nw = 99; marked = 7;
        p = vka_spv_nonuniform_ubo_arrays(NULL, mn, &out_nw, &marked, err, sizeof err);
        CHECK(!p && err[0] && out_nw == 0 && marked == 0, "nonuniform null module refused (%s)", err);
        err[0] = 0; marked = 7;
        p = vka_spv_nonuniform_ubo_arrays(m, mn, NULL, &marked, err, sizeof err);
        CHECK(!p && err[0] && marked == 0, "nonuniform null out_nw refused (%s)", err);
        err[0] = 0; out_nw = 99; marked = 7;
        p = vka_spv_nonuniform_ubo_arrays(m, 4, &out_nw, &marked, err, sizeof err);
        CHECK(!p && err[0] && out_nw == 0 && marked == 0, "nonuniform short header refused (%s)", err);
        memcpy(tmp, m, mn * sizeof *m); tmp[0] = 0;
        err[0] = 0; out_nw = 99; marked = 7;
        p = vka_spv_nonuniform_ubo_arrays(tmp, mn, &out_nw, &marked, err, sizeof err);
        CHECK(!p && err[0] && out_nw == 0 && marked == 0, "nonuniform bad magic refused (%s)", err);
        memcpy(tmp, m, mn * sizeof *m); tmp[5] = 0;
        err[0] = 0; out_nw = 99; marked = 7;
        p = vka_spv_nonuniform_ubo_arrays(tmp, mn, &out_nw, &marked, err, sizeof err);
        CHECK(!p && err[0] && out_nw == 0 && marked == 0, "nonuniform zero wordCount refused (%s)", err);
        memcpy(tmp, m, mn * sizeof *m); tmp[5] = (0xffffu << 16) | (tmp[5] & 0xffffu);
        err[0] = 0; out_nw = 99; marked = 7;
        p = vka_spv_nonuniform_ubo_arrays(tmp, mn, &out_nw, &marked, err, sizeof err);
        CHECK(!p && err[0] && out_nw == 0 && marked == 0, "nonuniform out-of-bounds wordCount refused (%s)", err);
        // truncated OpTypePointer (len 2) inside a module that still has an OpTypeArray and OpAccessChain:
        // Pass 1 must apply the same length guards as Pass 0 and return NULL cleanly (no NULL deref or heap overrun)
        mn = build_nonuniform_module(m, NUA_BASE);
        memcpy(tmp, m, 5 * sizeof(uint32_t));
        size_t tn = 5, found_ptr = 0;
        for (size_t i = 5; i < mn;) {
            uint32_t inst = m[i], op = inst & 0xffffu, n = inst >> 16;
            if (op == 32 && n == 4 && m[i + 1] == 14) {   // PTR_U_DESC: keep header + id only
                tmp[tn++] = (2u << 16) | 32u;
                tmp[tn++] = m[i + 1];
                i += 4; found_ptr = 1; continue;
            }
            memcpy(tmp + tn, m + i, (size_t)n * sizeof(uint32_t));
            tn += n; i += n;
        }
        CHECK(found_ptr && tn == mn - 2, "nonuniform truncated pointer module built (%zu of %zu)", tn, mn);
        err[0] = 'x'; out_nw = 99; marked = 7;
        p = vka_spv_nonuniform_ubo_arrays(tmp, tn, &out_nw, &marked, err, sizeof err);
        CHECK(!p && err[0] == '\0' && out_nw == 0 && marked == 0, "nonuniform truncated OpTypePointer handled cleanly (%s, %zu, %u)", err, out_nw, marked);
        free(p);
    }

    // ---- vka_spv_tess_clamp ----
    {
        // Minimal standalone TCS (OutputVertices 1, no GLSL.std.450 import) matching Witcher 3 hs_c0/hs_c1 scalar OpAccessChain store pattern:
        // 4 stores to TessLevelOuter[0..3] and 2 stores to TessLevelInner[0..1], including a 0.0 discard value.
        uint32_t ts[256]; size_t tn = 0;
        ts[tn++] = 0x07230203u; ts[tn++] = 0x00010300u; ts[tn++] = 0u; ts[tn++] = 29u; ts[tn++] = 0u;
        ts[tn++] = (2u << 16) | 17u; ts[tn++] = 1u;                                              // Shader
        ts[tn++] = (2u << 16) | 17u; ts[tn++] = 3u;                                              // Tessellation
        ts[tn++] = (3u << 16) | 14u; ts[tn++] = 0u; ts[tn++] = 1u;                               // Logical GLSL450
        ts[tn++] = (7u << 16) | 15u; ts[tn++] = 1u; ts[tn++] = 1u; ts[tn++] = 0x6e69616du; ts[tn++] = 0u; ts[tn++] = 2u; ts[tn++] = 3u;
        ts[tn++] = (4u << 16) | 16u; ts[tn++] = 1u; ts[tn++] = 26u; ts[tn++] = 1u;               // OutputVertices 1
        ts[tn++] = (3u << 16) | 71u; ts[tn++] = 2u; ts[tn++] = 15u;                              // Patch
        ts[tn++] = (4u << 16) | 71u; ts[tn++] = 2u; ts[tn++] = 11u; ts[tn++] = 11u;              // BuiltIn TessLevelOuter
        ts[tn++] = (3u << 16) | 71u; ts[tn++] = 3u; ts[tn++] = 15u;                              // Patch
        ts[tn++] = (4u << 16) | 71u; ts[tn++] = 3u; ts[tn++] = 11u; ts[tn++] = 12u;              // BuiltIn TessLevelInner
        ts[tn++] = (2u << 16) | 19u; ts[tn++] = 4u;                                              // void
        ts[tn++] = (3u << 16) | 33u; ts[tn++] = 5u; ts[tn++] = 4u;                               // OpTypeFunction void()
        ts[tn++] = (3u << 16) | 22u; ts[tn++] = 6u; ts[tn++] = 32u;                              // f32
        ts[tn++] = (4u << 16) | 21u; ts[tn++] = 7u; ts[tn++] = 32u; ts[tn++] = 1u;               // i32
        ts[tn++] = (4u << 16) | 21u; ts[tn++] = 8u; ts[tn++] = 32u; ts[tn++] = 0u;               // u32
        ts[tn++] = (4u << 16) | 43u; ts[tn++] = 8u; ts[tn++] = 9u; ts[tn++] = 4u;                // u32 4
        ts[tn++] = (4u << 16) | 43u; ts[tn++] = 8u; ts[tn++] = 10u; ts[tn++] = 2u;               // u32 2
        ts[tn++] = (4u << 16) | 28u; ts[tn++] = 11u; ts[tn++] = 6u; ts[tn++] = 9u;               // f32[4]
        ts[tn++] = (4u << 16) | 28u; ts[tn++] = 12u; ts[tn++] = 6u; ts[tn++] = 10u;              // f32[2]
        ts[tn++] = (4u << 16) | 32u; ts[tn++] = 13u; ts[tn++] = 3u; ts[tn++] = 11u;              // ptr Output f32[4]
        ts[tn++] = (4u << 16) | 32u; ts[tn++] = 14u; ts[tn++] = 3u; ts[tn++] = 12u;              // ptr Output f32[2]
        ts[tn++] = (4u << 16) | 32u; ts[tn++] = 15u; ts[tn++] = 3u; ts[tn++] = 6u;               // ptr Output f32
        ts[tn++] = (4u << 16) | 59u; ts[tn++] = 13u; ts[tn++] = 2u; ts[tn++] = 3u;               // outer
        ts[tn++] = (4u << 16) | 59u; ts[tn++] = 14u; ts[tn++] = 3u; ts[tn++] = 3u;               // inner
        ts[tn++] = (4u << 16) | 43u; ts[tn++] = 7u; ts[tn++] = 16u; ts[tn++] = 0u;               // int 0
        ts[tn++] = (4u << 16) | 43u; ts[tn++] = 7u; ts[tn++] = 17u; ts[tn++] = 1u;               // int 1
        ts[tn++] = (4u << 16) | 43u; ts[tn++] = 7u; ts[tn++] = 18u; ts[tn++] = 2u;               // int 2
        ts[tn++] = (4u << 16) | 43u; ts[tn++] = 7u; ts[tn++] = 19u; ts[tn++] = 3u;               // int 3
        ts[tn++] = (4u << 16) | 43u; ts[tn++] = 6u; ts[tn++] = 20u; ts[tn++] = 0x41800000u;      // float 16.0
        ts[tn++] = (4u << 16) | 43u; ts[tn++] = 6u; ts[tn++] = 21u; ts[tn++] = 0x00000000u;      // float 0.0
        ts[tn++] = (5u << 16) | 54u; ts[tn++] = 4u; ts[tn++] = 1u; ts[tn++] = 0u; ts[tn++] = 5u; // OpFunction
        ts[tn++] = (2u << 16) | 248u; ts[tn++] = 22u;                                            // OpLabel
        ts[tn++] = (5u << 16) | 65u; ts[tn++] = 15u; ts[tn++] = 23u; ts[tn++] = 2u; ts[tn++] = 16u;
        ts[tn++] = (3u << 16) | 62u; ts[tn++] = 23u; ts[tn++] = 20u;                             // outer[0] = 16
        ts[tn++] = (5u << 16) | 65u; ts[tn++] = 15u; ts[tn++] = 24u; ts[tn++] = 2u; ts[tn++] = 17u;
        ts[tn++] = (3u << 16) | 62u; ts[tn++] = 24u; ts[tn++] = 20u;                             // outer[1] = 16
        ts[tn++] = (5u << 16) | 65u; ts[tn++] = 15u; ts[tn++] = 25u; ts[tn++] = 2u; ts[tn++] = 18u;
        ts[tn++] = (3u << 16) | 62u; ts[tn++] = 25u; ts[tn++] = 21u;                             // outer[2] = 0
        ts[tn++] = (5u << 16) | 65u; ts[tn++] = 15u; ts[tn++] = 26u; ts[tn++] = 2u; ts[tn++] = 19u;
        ts[tn++] = (3u << 16) | 62u; ts[tn++] = 26u; ts[tn++] = 20u;                             // outer[3] = 16
        ts[tn++] = (5u << 16) | 65u; ts[tn++] = 15u; ts[tn++] = 27u; ts[tn++] = 3u; ts[tn++] = 16u;
        ts[tn++] = (3u << 16) | 62u; ts[tn++] = 27u; ts[tn++] = 20u;                             // inner[0] = 16
        ts[tn++] = (5u << 16) | 65u; ts[tn++] = 15u; ts[tn++] = 28u; ts[tn++] = 3u; ts[tn++] = 17u;
        ts[tn++] = (3u << 16) | 62u; ts[tn++] = 28u; ts[tn++] = 20u;                             // inner[1] = 16
        ts[tn++] = (1u << 16) | 253u;                                                            // OpReturn
        ts[tn++] = (1u << 16) | 56u;                                                             // OpFunctionEnd

        if (val) CHECK(validate(ts, tn, "tcs scalar baseline"), "tcs scalar baseline valid");

        // Disabled (max=0, scale=1) -> NULL, changed=0, empty err
        size_t on = 99; int ch = 7; char e[256] = "x";
        uint32_t *p = vka_spv_tess_clamp(ts, tn, 0.0f, 1.0f, &on, &ch, e, sizeof e);
        CHECK(!p && ch == 0 && on == 0 && e[0] == 0, "tess_clamp disabled no-op (%d %zu %s)", ch, on, e);

        // Non-TCS (Vertex) module -> NULL, changed=0, empty err
        uint32_t vs_mod[256]; memcpy(vs_mod, ts, tn * 4);
        vs_mod[13] = 0u;   // ExecutionModel Vertex
        ch = 7; on = 99; e[0] = 'x';
        p = vka_spv_tess_clamp(vs_mod, tn, 6.0f, 0.5f, &on, &ch, e, sizeof e);
        CHECK(!p && ch == 0 && on == 0 && e[0] == 0, "tess_clamp non-TCS no-op (%d %zu %s)", ch, on, e);

        // max only (8.0) -> 6 stores rewritten, 6 OpFOrdGreaterThan, 6 OpSelect, 6 NMin, 0 NMax, valid
        ch = 0; on = 0; e[0] = 0;
        p = vka_spv_tess_clamp(ts, tn, 8.0f, 1.0f, &on, &ch, e, sizeof e);
        CHECK(p && ch == 6, "tess_clamp max=8 (%p ch=%d err=%s)", (void *)p, ch, e);
        if (p) {
            CHECK(count_op(p, on, 186) == 6 && count_op(p, on, 169) == 6 && count_op(p, on, 12) == 6 && count_op(p, on, 133) == 0,
                  "tess_clamp max=8 structure (gt=%d sel=%d ext=%d mul=%d)",
                  count_op(p, on, 186), count_op(p, on, 169), count_op(p, on, 12), count_op(p, on, 133));
            CHECK(count_op(p, on, 11) == 1, "tess_clamp inserted GLSL.std.450 import");
            if (val) CHECK(validate(p, on, "tcs scalar max=8"), "tcs scalar max=8 valid");
            free(p);
        }

        // max=1.0 / max=0.25->1.0 / max=1.0+scale=0.5 all take the clamp_one fast-path:
        // OpSelect(OpFOrdGreaterThan(v, 0.0), 1.0, 0.0) with NO OpExtInst, NO OpFMul, NO GLSL.std.450 import inserted
        {
            static const struct { float mx, sc; const char *tag; } cases[] = {
                {1.0f, 1.0f, "tcs scalar max=1"},
                {0.25f, 1.0f, "tcs scalar max=0.25->1.0"},
                {1.0f, 0.5f, "tcs scalar max=1 scale=0.5"},
            };
            for (size_t ci = 0; ci < sizeof cases / sizeof *cases; ci++) {
                ch = 0; on = 0; e[0] = 0;
                p = vka_spv_tess_clamp(ts, tn, cases[ci].mx, cases[ci].sc, &on, &ch, e, sizeof e);
                CHECK(p && ch == 6, "%s (%p ch=%d err=%s)", cases[ci].tag, (void *)p, ch, e);
                if (p) {
                    int found_one = 0;
                    uint32_t one_id = 0;
                    for (size_t i = 5; i < on;) {
                        uint32_t op = p[i] & 0xffffu, ln = p[i] >> 16;
                        if (op == 43 && ln == 4 && p[i + 1] == 6u && p[i + 3] == 0x3f800000u) { found_one = 1; one_id = p[i + 2]; }
                        i += ln;
                    }
                    int sel_ok = 0;
                    for (size_t i = 5; i < on;) {
                        uint32_t op = p[i] & 0xffffu, ln = p[i] >> 16;
                        if (op == 169 && ln == 6 && p[i + 4] == one_id && p[i + 5] == 21u) sel_ok++;
                        i += ln;
                    }
                    CHECK(found_one && sel_ok == 6, "%s select arms (one=%d sel_ok=%d)", cases[ci].tag, found_one, sel_ok);
                    CHECK(count_op(p, on, 186) == 6 && count_op(p, on, 169) == 6 &&
                          count_op(p, on, 12) == 0 && count_op(p, on, 133) == 0 && count_op(p, on, 11) == 0,
                          "%s fast-path structure (gt=%d sel=%d ext=%d mul=%d imp=%d)",
                          cases[ci].tag, count_op(p, on, 186), count_op(p, on, 169),
                          count_op(p, on, 12), count_op(p, on, 133), count_op(p, on, 11));
                    if (val) CHECK(validate(p, on, cases[ci].tag), "%s valid", cases[ci].tag);
                    free(p);
                }
            }
        }

        // scale only (0.5) -> 6 FMul, 6 NMax, 6 gt, 6 sel
        ch = 0; on = 0; e[0] = 0;
        p = vka_spv_tess_clamp(ts, tn, 0.0f, 0.5f, &on, &ch, e, sizeof e);
        CHECK(p && ch == 6, "tess_clamp scale=0.5 (%p ch=%d err=%s)", (void *)p, ch, e);
        if (p) {
            CHECK(count_op(p, on, 186) == 6 && count_op(p, on, 169) == 6 && count_op(p, on, 12) == 6 && count_op(p, on, 133) == 6,
                  "tess_clamp scale=0.5 structure (gt=%d sel=%d ext=%d mul=%d)",
                  count_op(p, on, 186), count_op(p, on, 169), count_op(p, on, 12), count_op(p, on, 133));
            if (val) CHECK(validate(p, on, "tcs scalar scale=0.5"), "tcs scalar scale=0.5 valid");
            free(p);
        }

        // max + scale (6.0, 0.5) -> 6 FMul, 12 ExtInst (6 NMax + 6 NMin), 6 gt, 6 sel
        ch = 0; on = 0; e[0] = 0;
        p = vka_spv_tess_clamp(ts, tn, 6.0f, 0.5f, &on, &ch, e, sizeof e);
        CHECK(p && ch == 6, "tess_clamp max=6 scale=0.5 (%p ch=%d err=%s)", (void *)p, ch, e);
        if (p) {
            CHECK(count_op(p, on, 186) == 6 && count_op(p, on, 169) == 6 && count_op(p, on, 12) == 12 && count_op(p, on, 133) == 6,
                  "tess_clamp max+scale structure (gt=%d sel=%d ext=%d mul=%d)",
                  count_op(p, on, 186), count_op(p, on, 169), count_op(p, on, 12), count_op(p, on, 133));
            if (val) CHECK(validate(p, on, "tcs scalar max=6 scale=0.5"), "tcs scalar max=6 scale=0.5 valid");
            free(p);
        }

        // Struct-member OpMemberDecorate BuiltIn 11|12 + whole-array OpStore (float[4] and float[2])
        uint32_t tb[256]; size_t bn = 0;
        tb[bn++] = 0x07230203u; tb[bn++] = 0x00010300u; tb[bn++] = 0u; tb[bn++] = 26u; tb[bn++] = 0u;
        tb[bn++] = (2u << 16) | 17u; tb[bn++] = 1u;                                              // Shader
        tb[bn++] = (2u << 16) | 17u; tb[bn++] = 3u;                                              // Tessellation
        tb[bn++] = (6u << 16) | 11u; tb[bn++] = 2u;                                              // OpExtInstImport %2 "GLSL.std.450"
        memcpy(tb + bn, "GLSL.std.450\0\0\0", 16); bn += 4;
        tb[bn++] = (3u << 16) | 14u; tb[bn++] = 0u; tb[bn++] = 1u;                               // Logical GLSL450
        tb[bn++] = (6u << 16) | 15u; tb[bn++] = 1u; tb[bn++] = 1u; tb[bn++] = 0x6e69616du; tb[bn++] = 0u; tb[bn++] = 3u;
        tb[bn++] = (4u << 16) | 16u; tb[bn++] = 1u; tb[bn++] = 26u; tb[bn++] = 4u;               // OutputVertices 4
        tb[bn++] = (3u << 16) | 71u; tb[bn++] = 4u; tb[bn++] = 2u;                               // Block
        tb[bn++] = (4u << 16) | 72u; tb[bn++] = 4u; tb[bn++] = 0u; tb[bn++] = 15u;               // member 0 Patch
        tb[bn++] = (5u << 16) | 72u; tb[bn++] = 4u; tb[bn++] = 0u; tb[bn++] = 11u; tb[bn++] = 11u; // member 0 TessLevelOuter
        tb[bn++] = (4u << 16) | 72u; tb[bn++] = 4u; tb[bn++] = 1u; tb[bn++] = 15u;               // member 1 Patch
        tb[bn++] = (5u << 16) | 72u; tb[bn++] = 4u; tb[bn++] = 1u; tb[bn++] = 11u; tb[bn++] = 12u; // member 1 TessLevelInner
        tb[bn++] = (2u << 16) | 19u; tb[bn++] = 5u;                                              // void
        tb[bn++] = (3u << 16) | 33u; tb[bn++] = 6u; tb[bn++] = 5u;                               // fn void()
        tb[bn++] = (3u << 16) | 22u; tb[bn++] = 7u; tb[bn++] = 32u;                              // f32
        tb[bn++] = (4u << 16) | 21u; tb[bn++] = 8u; tb[bn++] = 32u; tb[bn++] = 1u;               // i32
        tb[bn++] = (4u << 16) | 21u; tb[bn++] = 9u; tb[bn++] = 32u; tb[bn++] = 0u;               // u32
        tb[bn++] = (4u << 16) | 43u; tb[bn++] = 9u; tb[bn++] = 10u; tb[bn++] = 4u;               // u32 4
        tb[bn++] = (4u << 16) | 43u; tb[bn++] = 9u; tb[bn++] = 11u; tb[bn++] = 2u;               // u32 2
        tb[bn++] = (4u << 16) | 28u; tb[bn++] = 12u; tb[bn++] = 7u; tb[bn++] = 10u;              // f32[4]
        tb[bn++] = (4u << 16) | 28u; tb[bn++] = 13u; tb[bn++] = 7u; tb[bn++] = 11u;              // f32[2]
        tb[bn++] = (4u << 16) | 30u; tb[bn++] = 4u; tb[bn++] = 12u; tb[bn++] = 13u;              // struct { f32[4], f32[2] }
        tb[bn++] = (4u << 16) | 32u; tb[bn++] = 14u; tb[bn++] = 3u; tb[bn++] = 4u;               // ptr Output struct
        tb[bn++] = (4u << 16) | 32u; tb[bn++] = 15u; tb[bn++] = 3u; tb[bn++] = 12u;              // ptr Output f32[4]
        tb[bn++] = (4u << 16) | 32u; tb[bn++] = 16u; tb[bn++] = 3u; tb[bn++] = 13u;              // ptr Output f32[2]
        tb[bn++] = (4u << 16) | 59u; tb[bn++] = 14u; tb[bn++] = 3u; tb[bn++] = 3u;               // Output block var
        tb[bn++] = (4u << 16) | 43u; tb[bn++] = 8u; tb[bn++] = 17u; tb[bn++] = 0u;               // int 0
        tb[bn++] = (4u << 16) | 43u; tb[bn++] = 8u; tb[bn++] = 18u; tb[bn++] = 1u;               // int 1
        tb[bn++] = (4u << 16) | 43u; tb[bn++] = 7u; tb[bn++] = 19u; tb[bn++] = 0x41400000u;      // float 12.0
        tb[bn++] = (4u << 16) | 43u; tb[bn++] = 7u; tb[bn++] = 20u; tb[bn++] = 0u;               // float 0.0
        tb[bn++] = (7u << 16) | 44u; tb[bn++] = 12u; tb[bn++] = 21u; tb[bn++] = 19u; tb[bn++] = 20u; tb[bn++] = 19u; tb[bn++] = 19u; // arr4
        tb[bn++] = (5u << 16) | 44u; tb[bn++] = 13u; tb[bn++] = 22u; tb[bn++] = 19u; tb[bn++] = 19u;                                   // arr2
        tb[bn++] = (5u << 16) | 54u; tb[bn++] = 5u; tb[bn++] = 1u; tb[bn++] = 0u; tb[bn++] = 6u;
        tb[bn++] = (2u << 16) | 248u; tb[bn++] = 23u;
        tb[bn++] = (5u << 16) | 65u; tb[bn++] = 15u; tb[bn++] = 24u; tb[bn++] = 3u; tb[bn++] = 17u;
        tb[bn++] = (3u << 16) | 62u; tb[bn++] = 24u; tb[bn++] = 21u;                             // block.outer = arr4
        tb[bn++] = (5u << 16) | 65u; tb[bn++] = 16u; tb[bn++] = 25u; tb[bn++] = 3u; tb[bn++] = 18u;
        tb[bn++] = (3u << 16) | 62u; tb[bn++] = 25u; tb[bn++] = 22u;                             // block.inner = arr2
        tb[bn++] = (1u << 16) | 253u;
        tb[bn++] = (1u << 16) | 56u;

        if (val) CHECK(validate(tb, bn, "tcs struct baseline"), "tcs struct baseline valid");
        ch = 0; on = 0; e[0] = 0;
        p = vka_spv_tess_clamp(tb, bn, 6.0f, 0.5f, &on, &ch, e, sizeof e);
        CHECK(p && ch == 2, "tess_clamp struct whole-array (%p ch=%d err=%s)", (void *)p, ch, e);
        if (p) {
            CHECK(count_op(p, on, 81) == 6 && count_op(p, on, 80) == 2 &&
                  count_op(p, on, 186) == 6 && count_op(p, on, 169) == 6 &&
                  count_op(p, on, 133) == 6 && count_op(p, on, 12) == 12 &&
                  count_op(p, on, 11) == 1,
                  "tess_clamp struct structure (ex=%d cc=%d gt=%d sel=%d mul=%d ext=%d imp=%d)",
                  count_op(p, on, 81), count_op(p, on, 80), count_op(p, on, 186),
                  count_op(p, on, 169), count_op(p, on, 133), count_op(p, on, 12), count_op(p, on, 11));
            if (val) CHECK(validate(p, on, "tcs struct max=6 scale=0.5"), "tcs struct max=6 scale=0.5 valid");
            free(p);
        }
        // Whole-array struct clamp_one fast-path (max=1.0, scale=0.5)
        ch = 0; on = 0; e[0] = 0;
        p = vka_spv_tess_clamp(tb, bn, 1.0f, 0.5f, &on, &ch, e, sizeof e);
        CHECK(p && ch == 2, "tess_clamp struct fast-path (%p ch=%d err=%s)", (void *)p, ch, e);
        if (p) {
            CHECK(count_op(p, on, 81) == 6 && count_op(p, on, 80) == 2 &&
                  count_op(p, on, 186) == 6 && count_op(p, on, 169) == 6 &&
                  count_op(p, on, 133) == 0 && count_op(p, on, 12) == 0,
                  "tess_clamp struct fast-path structure (ex=%d cc=%d gt=%d sel=%d mul=%d ext=%d)",
                  count_op(p, on, 81), count_op(p, on, 80), count_op(p, on, 186),
                  count_op(p, on, 169), count_op(p, on, 133), count_op(p, on, 12));
            if (val) CHECK(validate(p, on, "tcs struct max=1 scale=0.5"), "tcs struct max=1 scale=0.5 valid");
            free(p);
        }

        // Malformed inputs
        ch = 7; on = 99; e[0] = 0;
        p = vka_spv_tess_clamp(NULL, tn, 6.0f, 1.0f, &on, &ch, e, sizeof e);
        CHECK(!p && ch == 0 && e[0] != 0, "tess_clamp null module refused (%s)", e);
        ch = 7; on = 99; e[0] = 0;
        p = vka_spv_tess_clamp(ts, 4, 6.0f, 1.0f, &on, &ch, e, sizeof e);
        CHECK(!p && ch == 0 && e[0] != 0, "tess_clamp short header refused (%s)", e);
        memcpy(vs_mod, ts, tn * 4); vs_mod[0] = 0;
        ch = 7; on = 99; e[0] = 0;
        p = vka_spv_tess_clamp(vs_mod, tn, 6.0f, 1.0f, &on, &ch, e, sizeof e);
        CHECK(!p && ch == 0 && e[0] != 0, "tess_clamp bad magic refused (%s)", e);
    }

    printf("t_android_spvpatch: %s%s\n", g_fail ? "FAILED" : "ok", val ? "" : " (no spirv-val: structure only)");
    return g_fail != 0;
}
