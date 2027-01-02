// How a texture-to-texture copy is done on Vulkan (dm/gfx/vk_android/vka_t2tpath.h): a plain copy when it can be one; a scaled or mirrored copy is a blit only into a format the
// driver reports as a blit destination. Vulkan does not require BLIT_DST for depth formats, and Adreno 830's system driver has none for D16, D32, D24S8 or D32S8. Mario Tennis
// Fever fills its 7168x7168 static shadow map's level 1 with a scaled depth copy from level 0; blitted there, the level stayed unwritten and far shadows were lost
#include <stdio.h>
#include "../../gfx/vk_android/vka_t2tpath.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    enum { COLOR = 0, UINT = 1, DEPTH = 3, STENCIL = 4, DS = 5 };
    CHECK(t2t_path(1, DEPTH, DEPTH, 0, 0, 0) == T2T_COPY, "a same-size depth copy was not a plain copy");
    CHECK(t2t_path(1, COLOR, COLOR, 0, 0, 1) == T2T_COPY, "a same-size colour copy was not a plain copy");
    CHECK(t2t_path(0, COLOR, COLOR, 0, 0, 1) == T2T_BLIT, "a scaled colour copy into a blit destination was not a blit");
    CHECK(t2t_path(0, DEPTH, DEPTH, 0, 0, 1) == T2T_BLIT, "a scaled depth copy into a format that is a blit destination was not a blit");
    CHECK(t2t_path(0, DEPTH, DEPTH, 0, 0, 0) == T2T_DEPTH_DRAW, "a scaled depth copy into a format that is no blit destination was not drawn (the shadow map's level 1 stays unwritten)");
    CHECK(t2t_path(0, DS, DS, 0, 0, 0) == T2T_NONE, "a scaled depth-stencil copy into no blit destination was blitted (invalid; a draw cannot write stencil)");
    CHECK(t2t_path(0, STENCIL, STENCIL, 0, 0, 0) == T2T_NONE, "a scaled stencil copy into no blit destination was blitted (invalid)");
    CHECK(t2t_path(0, COLOR, COLOR, 0, 0, 0) == T2T_NONE, "a scaled colour copy into a format that is no blit destination was blitted (invalid)");
    CHECK(t2t_path(0, UINT, UINT, 0, 0, 1) == T2T_NONE, "a scaled integer copy was blitted");
    CHECK(t2t_path(0, COLOR, DEPTH, 0, 0, 1) == T2T_NONE, "a copy between a colour and a depth format was blitted");
    CHECK(t2t_path(0, COLOR, COLOR, 1, 0, 1) == T2T_NONE, "a scaled compressed copy was blitted");
    CHECK(t2t_path(0, DEPTH, DEPTH, 0, 1, 0) == T2T_NONE, "a scaled multisampled depth copy was drawn");

    // Effective copy-format decisions (vka_exec.c copy_t2t, vka_tex.c vka_tex_copy_mirror_t2t). Formats are VkFormat values: RGBA8=37, A2B10G10R10=64,
    // B10G11R11=122; all are 4-byte 1x1 texel formats.
    enum { RGBA8 = 37, A2B10 = 64, B10G11R11 = 122 };
    #define FMT(v) .sf_vk = (v), .sf_bpb = 4, .sf_bw = 1, .sf_bh = 1
    #define DFMT(v) .df_vk = (v), .df_bpb = 4, .df_bw = 1, .df_bh = 1
    #define SIMG(v) .simg_vk = (v), .simg_bpb = 4, .simg_bw = 1, .simg_bh = 1
    #define DIMG(v) .dimg_vk = (v), .dimg_bpb = 4, .dimg_bw = 1, .dimg_bh = 1
    // South Park: both textures are RGBA8 (37); the source image is shared with an A2B10G10R10 (64) image. Raw copy, no bridge, mirror format-safe.
    t2t_fmt_plan p = t2t_fmt_decide(&(t2t_fmt_in){FMT(RGBA8), DFMT(RGBA8), SIMG(A2B10), DIMG(RGBA8), .same_size = 1, .no_mirror = 1, .same_samples = 1});
    CHECK(p.raw_copy && p.same_eff_fmt && !p.src_bridge && !p.dst_bridge && p.mirror_ok,
          "South Park RGBA8 over image 64 -> RGBA8: expected raw copy, no bridge, mirror allowed (raw=%d same=%d sb=%d db=%d mir=%d)",
          p.raw_copy, p.same_eff_fmt, p.src_bridge, p.dst_bridge, p.mirror_ok);
    // NieR da416dd2: B10G11R11 (122) -> RGBA8 (37) with matching images: conversion blit, no bridge, mirror disallowed.
    p = t2t_fmt_decide(&(t2t_fmt_in){FMT(B10G11R11), DFMT(RGBA8), SIMG(B10G11R11), DIMG(RGBA8), .same_size = 1, .no_mirror = 1, .same_samples = 1});
    CHECK(!p.raw_copy && !p.same_eff_fmt && !p.src_bridge && !p.dst_bridge && !p.mirror_ok,
          "NieR B10G11R11 -> RGBA8: expected conversion blit, no bridge, mirror rejected (raw=%d same=%d sb=%d db=%d mir=%d)",
          p.raw_copy, p.same_eff_fmt, p.src_bridge, p.dst_bridge, p.mirror_ok);
    // Shared-image conversion: effective RGBA8 (37) -> A2B10G10R10 (64) over shared image 64: conversion needs a source bridge.
    p = t2t_fmt_decide(&(t2t_fmt_in){FMT(RGBA8), DFMT(A2B10), SIMG(A2B10), DIMG(A2B10), .same_size = 1, .no_mirror = 1, .same_samples = 1});
    CHECK(!p.raw_copy && !p.same_eff_fmt && p.src_bridge && !p.dst_bridge && !p.mirror_ok,
          "shared-image conversion 37 -> 64 over image 64: expected conversion with src bridge (raw=%d same=%d sb=%d db=%d mir=%d)",
          p.raw_copy, p.same_eff_fmt, p.src_bridge, p.dst_bridge, p.mirror_ok);
    // Shared-image scaled/mirrored same-format copy: effective 37 -> 37 over images 64 -> 37: blit needs a source bridge even without conversion.
    p = t2t_fmt_decide(&(t2t_fmt_in){FMT(RGBA8), DFMT(RGBA8), SIMG(A2B10), DIMG(RGBA8), .same_size = 0, .no_mirror = 0, .same_samples = 1});
    CHECK(!p.raw_copy && p.same_eff_fmt && p.src_bridge && !p.dst_bridge && p.mirror_ok,
          "shared-image scaled RGBA8 over image 64 -> RGBA8: expected blit with src bridge (raw=%d same=%d sb=%d db=%d mir=%d)",
          p.raw_copy, p.same_eff_fmt, p.src_bridge, p.dst_bridge, p.mirror_ok);
    // set_format view override: source texture is RGBA8 (37) over image 37, view asks for A2B10G10R10 (64), destination is RGBA8 (37):
    // effective formats differ -> conversion, source bridge, and CPU mirror rejected because the view overrides the texture format.
    p = t2t_fmt_decide(&(t2t_fmt_in){FMT(A2B10), DFMT(RGBA8), SIMG(RGBA8), DIMG(RGBA8), .same_size = 1, .no_mirror = 1, .same_samples = 1,
                                      .src_view_overrides = 1});
    CHECK(!p.raw_copy && !p.same_eff_fmt && p.src_bridge && !p.dst_bridge && !p.mirror_ok,
          "set_format override 37->64: expected conversion with src bridge and mirror rejected (raw=%d same=%d sb=%d db=%d mir=%d)",
          p.raw_copy, p.same_eff_fmt, p.src_bridge, p.dst_bridge, p.mirror_ok);
    // A view override that leaves the effective formats equal still disables CPU mirroring (the mirror path would use the texture format).
    p = t2t_fmt_decide(&(t2t_fmt_in){FMT(A2B10), DFMT(A2B10), SIMG(RGBA8), DIMG(A2B10), .same_size = 1, .no_mirror = 1, .same_samples = 1,
                                      .src_view_overrides = 1});
    CHECK(p.raw_copy && p.same_eff_fmt && !p.src_bridge && !p.dst_bridge && !p.mirror_ok,
          "set_format override with equal effective formats: raw copy but mirror rejected (raw=%d same=%d sb=%d db=%d mir=%d)",
          p.raw_copy, p.same_eff_fmt, p.src_bridge, p.dst_bridge, p.mirror_ok);
    // sRGB encoding mismatches (backing VkImages store RGBA8_SRGB=43 as RGBA8_UNORM=37).
    enum { RGBA8_SRGB = 43 };
    CHECK(t2t_srgb_diff(COLOR, 1, 1, 0, COLOR, 1, 1, 1) == 1, "linear -> sRGB must require conversion");
    CHECK(t2t_srgb_diff(COLOR, 1, 1, 1, COLOR, 1, 1, 0) == 1, "sRGB -> linear must require conversion");
    CHECK(t2t_srgb_diff(COLOR, 1, 1, 1, COLOR, 1, 1, 1) == 0, "sRGB -> sRGB should keep raw format");
    CHECK(t2t_srgb_diff(COLOR, 1, 1, 0, COLOR, 1, 1, 0) == 0, "linear -> linear should keep raw format");
    CHECK(t2t_srgb_diff(COLOR, 4, 4, 0, COLOR, 4, 4, 1) == 0, "compressed BC/ASTC copy must not request blit sRGB conversion");
    CHECK(t2t_srgb_diff(UINT, 1, 1, 0, COLOR, 1, 1, 1) == 0, "integer copy must not request blit sRGB conversion");
    // Link's Awakening / Echoes of Wisdom: B10G11R11 (122, linear) -> RGBA8_SRGB (eff 43 over backing image 37): conversion blit with dst bridge.
    p = t2t_fmt_decide(&(t2t_fmt_in){FMT(B10G11R11), DFMT(RGBA8_SRGB), SIMG(B10G11R11), DIMG(RGBA8), .same_size = 0, .no_mirror = 1, .same_samples = 1});
    CHECK(!p.raw_copy && !p.same_eff_fmt && !p.src_bridge && p.dst_bridge && !p.mirror_ok,
          "LA/EoW B10G11R11 -> RGBA8_SRGB: expected conversion blit with dst bridge (raw=%d same=%d sb=%d db=%d mir=%d)",
          p.raw_copy, p.same_eff_fmt, p.src_bridge, p.dst_bridge, p.mirror_ok);
    // Same-size RGBA8_UNORM (37) -> RGBA8_SRGB (eff 43 over image 37): must not raw-copy; needs dst bridge.
    p = t2t_fmt_decide(&(t2t_fmt_in){FMT(RGBA8), DFMT(RGBA8_SRGB), SIMG(RGBA8), DIMG(RGBA8), .same_size = 1, .no_mirror = 1, .same_samples = 1});
    CHECK(!p.raw_copy && !p.same_eff_fmt && !p.src_bridge && p.dst_bridge && !p.mirror_ok,
          "RGBA8_UNORM -> RGBA8_SRGB: expected conversion blit with dst bridge (raw=%d same=%d sb=%d db=%d mir=%d)",
          p.raw_copy, p.same_eff_fmt, p.src_bridge, p.dst_bridge, p.mirror_ok);
    // Same-size RGBA8_SRGB (eff 43 over image 37) -> RGBA8_UNORM (37): must not raw-copy; needs src bridge.
    p = t2t_fmt_decide(&(t2t_fmt_in){FMT(RGBA8_SRGB), DFMT(RGBA8), SIMG(RGBA8), DIMG(RGBA8), .same_size = 1, .no_mirror = 1, .same_samples = 1});
    CHECK(!p.raw_copy && !p.same_eff_fmt && p.src_bridge && !p.dst_bridge && !p.mirror_ok,
          "RGBA8_SRGB -> RGBA8_UNORM: expected conversion blit with src bridge (raw=%d same=%d sb=%d db=%d mir=%d)",
          p.raw_copy, p.same_eff_fmt, p.src_bridge, p.dst_bridge, p.mirror_ok);
    // Same-size RGBA8_SRGB -> RGBA8_SRGB (eff stays 37 when t2t_srgb_diff == 0): raw copy, no bridge, mirror allowed.
    p = t2t_fmt_decide(&(t2t_fmt_in){FMT(RGBA8), DFMT(RGBA8), SIMG(RGBA8), DIMG(RGBA8), .same_size = 1, .no_mirror = 1, .same_samples = 1});
    CHECK(p.raw_copy && p.same_eff_fmt && !p.src_bridge && !p.dst_bridge && p.mirror_ok,
          "RGBA8_SRGB -> RGBA8_SRGB: expected raw copy, no bridge (raw=%d same=%d sb=%d db=%d mir=%d)",
          p.raw_copy, p.same_eff_fmt, p.src_bridge, p.dst_bridge, p.mirror_ok);
    // sRGB-only view override (e.g. 0x25 -> 0x38): must bridge source and disable CPU mirror.
    p = t2t_fmt_decide(&(t2t_fmt_in){FMT(RGBA8_SRGB), DFMT(RGBA8), SIMG(RGBA8), DIMG(RGBA8), .same_size = 1, .no_mirror = 1, .same_samples = 1,
                                      .src_view_overrides = 1});
    CHECK(!p.raw_copy && !p.same_eff_fmt && p.src_bridge && !p.dst_bridge && !p.mirror_ok,
          "sRGB view override 0x25->0x38: expected src bridge and mirror rejected (raw=%d same=%d sb=%d db=%d mir=%d)",
          p.raw_copy, p.same_eff_fmt, p.src_bridge, p.dst_bridge, p.mirror_ok);
    #undef FMT
    #undef DFMT
    #undef SIMG
    #undef DIMG
    printf("%s: %s\n", __FILE__, fails ? "FAILED" : "ok");
    return fails != 0;
}
