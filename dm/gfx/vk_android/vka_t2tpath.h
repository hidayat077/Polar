// How a texture-to-texture copy is done on Vulkan (vka_exec.c copy_t2t)
#ifndef VKA_T2TPATH_H
#define VKA_T2TPATH_H
enum {
    T2T_COPY = 1,     // vkCmdCopyImage: same size, no mirror, same block size and sample count
    T2T_BLIT,         // vkCmdBlitImage: scaled or mirrored, between formats of one kind
    T2T_DEPTH_DRAW,   // a full-viewport draw that samples the source and writes gl_FragDepth
    T2T_NONE,         // needs a draw the replay has not got: not done
};
// exact: a plain copy is possible; skind, dkind: vka_fmt.kind of the source and destination (0 float / unorm / snorm, 1 uint, 2 sint, 3 depth, 4 stencil, 5 depth-stencil);
// compressed: either is block-compressed; ms: either is multisampled; blit_dst: the destination's VkFormat has VK_FORMAT_FEATURE_BLIT_DST_BIT (optimal tiling).
// A blit into a format without BLIT_DST is invalid, and Vulkan does not require it for depth formats: Adreno 830's system driver has none for D16, D32, D24S8 or D32S8. A depth
// destination is then drawn; a stencil or depth-stencil one is not done (gl_FragDepth writes no stencil), nor is a colour one (no format of the games' needs it so far)
static inline int t2t_path(int exact, int skind, int dkind, int compressed, int ms, int blit_dst) {
    if (exact) return T2T_COPY;
    if (skind != dkind || (skind && skind < 3) || compressed || ms) return T2T_NONE;
    if (!blit_dst) return dkind == 3 ? T2T_DEPTH_DRAW : T2T_NONE;
    return T2T_BLIT;
}
// The copy-format decision (vka_exec.c copy_t2t, vka_tex.c vka_tex_copy_mirror_t2t). Effective formats are the textures' / views' raw formats (VkFormat and block
// geometry, sRGB stored as its UNORM twin); image formats are the backing VkImages' own formats. A raw vkCmdCopyImage moves bits and is valid only when both sides
// have the same effective format and block geometry, and the two VkImages are size-compatible. When either effective format is a view over a differently formatted
// image, a blit/resolve fallback must bridge that side through a temporary image in the effective format (VkImage blits cannot take views). CPU mirroring is raw
// bit copying into guest storage and is safe only when the effective formats agree and neither view overrides its texture's format.
typedef struct {
    unsigned sf_vk, sf_bpb, sf_bw, sf_bh;       // effective source raw format and block geometry
    unsigned df_vk, df_bpb, df_bw, df_bh;       // effective destination raw format and block geometry
    unsigned simg_vk, simg_bpb, simg_bw, simg_bh;   // backing source VkImage format and block geometry
    unsigned dimg_vk, dimg_bpb, dimg_bw, dimg_bh;   // backing destination VkImage format and block geometry
    int same_size, no_mirror, same_samples;
    int src_view_overrides, dst_view_overrides;     // a view's set_format differs from its texture's format
} t2t_fmt_in;
typedef struct {
    int raw_copy;       // record vkCmdCopyImage directly
    int same_eff_fmt;   // effective formats and block geometry equal (raw bit-copy semantics)
    int src_bridge;     // blit/resolve fallback needs a temporary source image in sf_vk
    int dst_bridge;     // blit/resolve fallback needs a temporary destination image in df_vk
    int mirror_ok;      // CPU raw mirroring is format-safe (caller also checks flags/size)
} t2t_fmt_plan;
// Whether an uncompressed colour copy disagrees on sRGB encoding. Backing VkImages store sRGB formats as their UNORM twins, so
// comparing raw .vk formats alone would raw-copy or blit without the sRGB transfer curve (darkening linear -> sRGB window copies).
static inline int t2t_srgb_diff(int skind, int sbw, int sbh, int ssrgb,
                                int dkind, int dbw, int dbh, int dsrgb) {
    return !skind && !dkind && sbw == 1 && sbh == 1 && dbw == 1 && dbh == 1 && ssrgb != dsrgb;
}
static inline t2t_fmt_plan t2t_fmt_decide(const t2t_fmt_in *in) {
    t2t_fmt_plan p = {0};
    int same_eff = in->sf_vk == in->df_vk && in->sf_bpb == in->df_bpb && in->sf_bw == in->df_bw && in->sf_bh == in->df_bh;
    int same_img = in->simg_bpb == in->dimg_bpb && in->simg_bw == in->dimg_bw && in->simg_bh == in->dimg_bh;
    int src_diff = in->simg_vk != in->sf_vk || in->simg_bpb != in->sf_bpb || in->simg_bw != in->sf_bw || in->simg_bh != in->sf_bh;
    int dst_diff = in->dimg_vk != in->df_vk || in->dimg_bpb != in->df_bpb || in->dimg_bw != in->df_bw || in->dimg_bh != in->df_bh;
    p.same_eff_fmt = same_eff;
    p.raw_copy = in->same_size && in->no_mirror && in->same_samples && same_eff && same_img;
    p.src_bridge = !p.raw_copy && src_diff;
    p.dst_bridge = !p.raw_copy && dst_diff;
    p.mirror_ok = same_eff && !in->src_view_overrides && !in->dst_view_overrides;
    return p;
}
#endif
