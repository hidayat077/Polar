// SPIR-V rewrites made by the replay at pipeline time (vka_spvpatch.c). Plain C, no Vulkan
#pragma once
#include <stddef.h>
#include <stdint.h>
#include "vka_gkey.h"
// The vertex module w (nw words) with the vec4 float Input variables at the locations of umask retyped as uvec4 and those of smask as ivec4, every load of them bit-cast back
// to float: the shader then sees the integer register bits Maxwell's fetch gives an integer format. A malloc'd copy (*out_nw words), or NULL with the reason in err
uint32_t *vka_spv_vin_retype(const uint32_t *w, size_t nw, uint32_t umask, uint32_t smask, size_t *out_nw, char *err, size_t errn);
// Subgroup operations and built-ins rewritten as subgroups of one invocation, for a stage the device runs none in (vka_spvpatch.c). A malloc'd copy (*out_nw words,
// *changed = 1), NULL with err empty when the module has none, NULL with the reason in err when it cannot be rewritten
uint32_t *vka_spv_subgroup_single(const uint32_t *w, size_t nw, size_t *out_nw, int *changed, char *err, size_t errn);
// 1 when module w (nw words) decorates BuiltIn SubgroupId or NumSubgroups: it addresses whole subgroups, which vka_spv_subgroup_single leaves as the device has them
int vka_spv_subgroup_rows(const uint32_t *w, size_t nw);
// 1 when module w (nw words) declares the FragmentBarycentricKHR capability (5284, SPIR-V): a fragment shader whose subgroup rewrites
// (vka_spv_subgroup_single, vka_spv_quad_shfl) crash Turnip's ir3 compiler (Devil May Cry 5, 2026-12-09: the rewritten modules are
// spirv-val clean, the driver dereferences a null shader variant in ir3_get_addr0); the rewrites leave such a module as built
int vka_spv_has_barycentric(const uint32_t *w, size_t nw);
// A geometry shader's memory writes, counted (the return; -1 with err on failure) and, with out and a count above 0, the module with each of them made only by the run of
// the shader that first claims its primitive in the storage buffer at set 0 binding (zeroed for each draw, a word per primitive), malloc'd (*out_nw words): vka_spvpatch.c
int vka_spv_gs_claim(const uint32_t *w, size_t nw, uint32_t binding, uint32_t **out, size_t *out_nw, char *err, size_t errn);
// A pixel shader's float colour outputs at the locations of umask / smask as unsigned / signed integers of their bits (each store bit-cast), for integer attachments: malloc'd
// (*out_nw words), NULL with the reason in err (vka_spvpatch.c)
uint32_t *vka_spv_fout_retype(const uint32_t *w, size_t nw, uint32_t umask, uint32_t smask, size_t *out_nw, char *err, size_t errn);
// The module's OpEntryPoint execution model (0 Vertex, 3 Geometry, 4 Fragment, 5 GLCompute, ...), or -1 when not SPIR-V / malformed / no OpEntryPoint.
int vka_spv_entry_model(const uint32_t *w, size_t nw);
// A pixel shader writing outputs at Location 0 and Location 1 rewritten for dual-source blending: Location 1 -> Location 0, Index 1. Malloc'd (*out_nw words), or NULL with err.
uint32_t *vka_spv_dual_src(const uint32_t *w, size_t nw, size_t *out_nw, char *err, size_t errn);
// Virtual-pool SSBO software page table (BDA): rewrites BufferBlock uint[] SSBOs at set 0 bindings base + b (bit b in ssbo_mask) to look up a 64 KiB-page
// uint64_t VkDeviceAddress table bound in the same SSBO slot (clamped to the trailing sink entry via OpArrayLength) and access via PhysicalStorageBuffer64.
// Malloc'd (*out_nw words), or NULL with err if unsupported or none matched.
uint32_t *vka_spv_vpool_ssbo(const uint32_t *w, size_t nw, uint32_t base, vka_bmask ssbo_mask, size_t *out_nw, char *err, size_t errn);
// A compute-like module's specialization constants made plain constants, SpecId spec_id taking value, when it reads a subgroup lane built-in (Qualcomm's driver reads the
// lane as 0 in such a module that has any specialization constant): malloc'd (*out_nw words), NULL when there is nothing to do or it cannot (vka_spvpatch.c)
uint32_t *vka_spv_spec_freeze(const uint32_t *w, size_t nw, uint32_t spec_id, uint32_t value, size_t *out_nw);
// The module's float storage images of unknown format at set 0 bindings base + n (n in umask / smask) as images of uint / int sampled type, each read and written texel
// bit-cast, for integer textures bound to them (a formatted surface access moves register bits the texture's format reads): malloc'd (*out_nw words), NULL with the reason in err
uint32_t *vka_spv_img_retype(const uint32_t *w, size_t nw, uint32_t base, vka_bmask umask, vka_bmask smask, size_t *out_nw, char *err, size_t errn);
// The module's float / sint storage texel buffer arrays at set 1 binding 3 (the pool texel binding, DMSH_VK_POOL_TEXEL_BINDING)
// as uint storage texel arrays, each read bit-cast back to the float / sint vector the body expects and each texel written the
// bit-cast of its float / sint vector: the bits pass unchanged, as on the Switch, while the pool slot holds a uint view of the
// same memory (vka_tex.c write_tex installs uint views for R32-family pool buffers when DM_VK_POOL_TEXEL_RETYPE is on). A uint
// binding-3 variable (pool atomics) is left untouched. Malloc'd (*out_nw words), NULL with err empty when the module has no such
// variable, NULL with the reason in err when it cannot be rewritten (vka_spvpatch.c)
uint32_t *vka_spv_pool_texel_uint(const uint32_t *w, size_t nw, size_t *out_nw, char *err, size_t errn);
// An instanced variant of a vertex or pixel shader: reads of the uniform block at `binding` moved by a per-instance offset (a uint vertex input at `loc`, passed flat to
// the pixel shader), malloc'd (*out_nw words), NULL with the reason in err (vka_spvpatch.c)
uint32_t *vka_spv_instance(const uint32_t *w, size_t nw, uint32_t binding, uint32_t loc, size_t *out_nw, char *err, size_t errn);
// A geometry shader with outputs added for the pixel shader's inputs it does not write, each copied from the vertex shader's output at the same location for the vertex
// emitted (or null when the vertex shader has none): the passthrough copies a shader translated alone lacks (vka_spvpatch.c). A malloc'd copy (*out_nw words; *copied /
// *nulled the locations added); NULL with err empty when the pixel shader reads nothing more, NULL with the reason in err when it cannot be made
uint32_t *vka_spv_gs_link(const uint32_t *gw, size_t gn, const uint32_t *vw, size_t vn, const uint32_t *fw, size_t fn, uint32_t *copied, uint32_t *nulled, size_t *out_nw, char *err, size_t errn);
// A geometry shader that may emit nothing for a primitive made to emit one degenerate primitive instead (Adreno's binning pass; vka_spvpatch.c). NULL with err empty: nothing to do
uint32_t *vka_spv_gs_fill(const uint32_t *w, size_t nw, size_t *out_nw, char *err, size_t errn);
// A pixel shader's colour outputs: the components each location's stores can write (bit c of comp[loc]), for the colour write mask: 0, or -1 when the module is not read
int vka_spv_fout_comps(const uint32_t *w, size_t nw, uint8_t comp[8]);
// A module whose GLSL.std.450 InverseSqrt of a scalar float is preceded by NMax with the smallest normal float: Vulkan returns Inf for InverseSqrt(0) and the next
// 0*Inf is NaN, where Maxwell's RSQ gives a finite value. A malloc'd copy (*out_nw words; *changed), NULL with err empty when there is nothing to change
uint32_t *vka_spv_safe_rsqrt(const uint32_t *w, size_t nw, size_t *out_nw, int *changed, char *err, size_t errn);
// A scalar float OpFDiv has its divisor clamped to +/- the smallest normal float when |divisor| is smaller, so 1/0 cannot become Inf and a later
// 0*Inf cannot become NaN (Maxwell gave a large finite quotient). Vector divisions take the same guard with a matching vector bool condition type.
// NULL with err empty when there is nothing to change, NULL with the reason in err when it cannot be rewritten.
uint32_t *vka_spv_safe_fdiv(const uint32_t *w, size_t nw, size_t *out_nw, int *changed, char *err, size_t errn);
// GLSL.std.450 guards only: Sqrt(31) preceded by NMax(x,0.0) and Log2(30) by NMax(x,smallest_normal), so degenerate inputs cannot make NaN.
// FMin/FMax/FClamp are deliberately not rewritten (NMin/NMax/NClamp would turn NaN into a solid operand value; vka_spvpatch.c safe_fminmax comment).
// Scalar and float-vector operands. A malloc'd copy (*out_nw words; *changed), NULL with err empty when nothing
// to change, NULL with err on failure.
uint32_t *vka_spv_safe_fminmax(const uint32_t *w, size_t nw, size_t *out_nw, int *changed, char *err, size_t errn);
// Sanitize a fragment shader's float colour/depth outputs and float image writes: kill NaN to 0.0 (OpFOrdEqual+OpSelect), then symmetrically clamp to
// [-max_val,+max_val] (default 64512.0) so B10G11R11_UFLOAT_PACK32 cannot overflow to Inf and signed G-Buffer targets keep negative values. inf_zero=1 instead
// replaces any out-of-range or non-finite component (NaN, +/-Inf, |x|>max) with 0.0 via OpFOrdGreaterThanEqual+OpFOrdLessThanEqual+OpLogicalAnd+OpSelect.
// Skips BuiltIn outputs (FragDepth etc.) and integer outputs/images. A malloc'd copy (*out_nw words; *changed), NULL with err empty when nothing to change.
uint32_t *vka_spv_sanitize_outputs(const uint32_t *w, size_t nw, size_t *out_nw, int *changed, char *err, size_t errn, int inf_zero, float max_val);
// Texture-use feedback for the texture pool (vka_spvpatch.c vka_spv_pool_fb): before each read of the pool (a one-index access chain into the sampled-image array at set
// `set` binding `tex_binding`) the module sets bit (id & 31) of word id >> 5 of a storage buffer at set `fb_set` binding `fb_binding`, id the index's low 20 bits: an atomic
// OR when a load finds the bit clear. flags: VKA_PFB_VTX_STORES (the device has vertexPipelineStoresAndAtomics: vertex, tessellation and geometry modules may take it),
// VKA_PFB_EARLY (a pixel shader whose tests can give the same result early gets EarlyFragmentTests: its stores would otherwise move its depth test after shading),
// VKA_PFB_ELECT (a compute shader gates the load/atomic on OpGroupNonUniformAllEqual + OpGroupNonUniformElect: when every active lane reads the same pool ID only the elected lane touches the bitmap; divergent indexes run the plain check on every lane, exactly as without it). dm/gfx/vk_android/vka_tex.c "Texture pool reads" gates it on the device's compute subgroup vote support.
// alpha_spec: the SpecId of the alpha test's function (DMSH_VK_SPEC_ALPHA_FUNC). A malloc'd copy (*out_nw words; *sites the reads given code; *early 0 no mode added,
// 1 added and right for every pipeline without alpha to coverage, 2 added and right only with the alpha test off too); NULL with err empty when the module reads no pool,
// NULL with the reason in err when it cannot take the code (the module is then used as it is: its pool reads report nothing)
enum { VKA_PFB_VTX_STORES = 1, VKA_PFB_EARLY = 2, VKA_PFB_ELECT = 4 };
uint32_t *vka_spv_pool_fb(const uint32_t *w, size_t nw, uint32_t set, uint32_t tex_binding, uint32_t fb_set, uint32_t fb_binding, unsigned flags, uint32_t alpha_spec, size_t *out_nw, int *sites, int *early, char *err, size_t errn);
// SnapTextureCoords lod clamp: a constant negative float lod converted to int for OpImageQuerySizeLod (the translator's vertex
// texture-coordinate snap; UE passes Lod=-1 for base level, legal on NVN, undefined behaviour for the query in Vulkan —
// a driver may answer size 0, making the snap divide 0/0 and sample at NaN: Persona 3 Reload's VAT crowd NPCs froze at bind
// pose). The lod operand of each such query becomes the module's int constant 0 of the same type. A malloc'd copy (*out_nw
// words, *changed queries clamped), NULL when there is nothing to clamp (vka_spvpatch.c)
uint32_t *vka_spv_snap_clamp(const uint32_t *w, size_t nw, size_t *out_nw, int *changed);
// A pixel shader's user inputs moved to other locations, or made constant, for another earlier stage than its own (vka_spvpatch.c vka_spv_input_remap): the input at location
// L < 16 moves to nibble L of map, or with nibble 0xf becomes a Private (0, 0, 0, 1). A malloc'd copy (*out_nw words; *moved / *consts the original locations of each kind);
// NULL with err empty when nothing changes, NULL with the reason in err when it cannot be made
uint32_t *vka_spv_input_remap(const uint32_t *w, size_t nw, uint64_t map, size_t *out_nw, uint32_t *moved, uint32_t *consts, char *err, size_t errn);
// Arrays of sampled images over a table of handles in a uniform buffer, read through the texture pool instead (vka_spvpatch.c vka_spv_table_pool): per table
// its array's set 0 binding, the uniform buffer's set 0 binding and the byte offset of the table's entry 0 in it. The array's variable becomes one sampler; each read
// loads entry k's handle from the buffer and takes its texture ID's element of the pool's sampled images (set pool_set, binding pool_binding, IDs clamped to max_id).
// A malloc'd copy (*out_nw words; *sites the element loads rewritten); NULL with err empty when the module reads none of the arrays, NULL with the reason in err when it
// cannot be rewritten
typedef struct { uint32_t binding, ubo_binding, off; } vka_tabpool;
uint32_t *vka_spv_table_pool(const uint32_t *w, size_t nw, const vka_tabpool *t, int nt, uint32_t pool_set, uint32_t pool_binding, uint32_t max_id, size_t *out_nw, int *sites, char *err, size_t errn);
// Preserve the rounding of scalar arithmetic feeding a direct FragDepth store (NoContraction). NULL if no decorations are needed.
uint32_t *vka_spv_precise_depth(const uint32_t *words, size_t count, size_t *out_count);
// A pixel shader's warp shuffles inside a quad (the translator's ShuffleXor helper with index 1, 2 or 3, or its Shuffle helper, under a mask that keeps every
// source lane in its quad) made quad swaps and broadcasts (use_deriv == 0), or core fine derivatives over FragCoord parity (use_deriv != 0, for GPUs without fragment
// subgroups or quad operations) (vka_spvpatch.c vka_spv_quad_shfl). A malloc'd copy (*out_nw words; *sites the calls replaced); NULL with err empty when there is none,
// NULL with the reason in err when it cannot be rewritten
uint32_t *vka_spv_quad_shfl(const uint32_t *w, size_t nw, int use_deriv, size_t *out_nw, int *sites, char *err, size_t errn);
// Remaps OpDecorate DescriptorSet indices s < 4 to map[s] (used for 4-set independent-sets GPL layouts). Returns a malloc'd copy (nw words), or NULL on invalid SPIR-V.
uint32_t *vka_spv_remap_sets(const uint32_t *w, size_t nw, const uint32_t map[4], int *changed);
// IO locations 64..75 (the translator's per-vertex dm_pv inputs at 64 + 3*attribute + vertex and the matching
// dm_pad vertex outputs) mapped to 20..31 (loc - 44), a pure function of the location so every stage of a
// pipeline stays matched: Turnip's nir_assign_io_var_locations indexes a 96-entry stack table by
// location + VARYING_SLOT_VAR0 and overflows it at Vulkan location 64 (Devil May Cry 5 vertex shaders
// fc31b4357ee82395, 2566f165591ee751 crash vkCreateGraphicsPipelines at the title transition), and locations
// 32..63 it misclassifies through its patch-slot handling in nir_gather_info. A malloc'd copy (*out_nw words;
// *changed), NULL with err empty when no location is high, NULL with the reason in err when it cannot be
// remapped safely (a location >= 76, or a target another variable already uses: used as built)
uint32_t *vka_spv_remap_high_locations(const uint32_t *w, size_t nw, size_t *out_nw, int *changed, char *err, size_t errn);
// BaryCoordKHR / BaryCoordNoPerspKHR loads (the translator's vec3 barycentric inputs, read per component
// through access chains for manual interpolation with the per-vertex dm_pv inputs) replaced by the centroid
// weights (1/3, 1/3, 1/3), and the FragmentBarycentricKHR capability, its SPIR-V extension and the barycentric
// variables removed: for a driver without VK_KHR_fragment_shader_barycentric, whose compiler has no
// load_barycentric_coord_* case and crashes forming the error (Turnip's ir3, Devil May Cry 5's a2773b3d0a9cfb60
// and e2d0fdcf8f6b936f). The affected attributes shade flat per triangle instead of interpolating. A malloc'd
// copy (*out_nw words; *changed), NULL with err empty when the module uses no barycentric inputs, NULL with
// the reason in err when it cannot be rewritten safely (a PerVertexKHR decoration/capability, or a barycentric
// variable used other than by those loads: used as built)
uint32_t *vka_spv_lower_barycentric_fallback(const uint32_t *w, size_t nw, size_t *out_nw, int *changed, char *err, size_t errn);
// Move OpMemberDecorate(..., ArrayStride, ...) onto the member's OpTypeArray / OpTypeRuntimeArray and strip the invalid member
// decoration (Hagi's NVIDIA-lenient SPIR-V): a malloc'd copy (*out_nw words; *moved type decorations added, *stripped member
// decorations removed). NULL with err empty when the module has no such member decoration; NULL with the reason in err when
// malformed, conflicting or otherwise unsafe (the module is then used as it is).
uint32_t *vka_spv_fix_member_strides(const uint32_t *w, size_t nw, size_t *out_nw, uint32_t *moved, uint32_t *stripped, char *err, size_t errn);
// Add ColMajor (row_major == 0) or RowMajor (row_major != 0) to every struct member that has MatrixStride but no ColMajor/RowMajor.
// A malloc'd copy (*out_nw words; *fixed decorations inserted), NULL with err empty when nothing needs changing, NULL with err when
// malformed or the MatrixStride member is not a matrix (directly or through an array).
uint32_t *vka_spv_fix_matrix_layout(const uint32_t *w, size_t nw, int row_major, size_t *out_nw, uint32_t *fixed, char *err, size_t errn);
// Mark non-constant accesses to uniform-buffer descriptor arrays (a Uniform variable whose type is an array of Block structs) as NonUniform,
// adding ShaderNonUniform + UniformBufferArrayNonUniformIndexing and, before SPIR-V 1.5, SPV_EXT_descriptor_indexing. A malloc'd copy
// (*out_nw words; *marked newly decorated ids), NULL with err empty when the module has no such access or nothing to change, NULL with the reason in err.
uint32_t *vka_spv_nonuniform_ubo_arrays(const uint32_t *w, size_t nw, size_t *out_nw, uint32_t *marked, char *err, size_t errn);
// Cap and/or scale positive BuiltIn TessLevelOuter (11) / TessLevelInner (12) stores in a TessellationControl module (DM_VK_TESS_MAX /
// DM_VK_TESS_SCALE), strictly preserving <= 0.0 patch-culling discards and NaN via OpFOrdGreaterThan(v, 0.0) + OpSelect. When
// max_level == 1.0f (after clamping (0, 1) to 1.0f), emits the fast-path OpSelect(v > 0.0, 1.0, 0.0) without GLSL.std.450 or scale
// math so drivers can DCE dead tess-level computations. Handles both standalone Output variables and interface-block struct members,
// scalar OpAccessChain/OpInBoundsAccessChain stores and whole-array float[1..4] stores. A malloc'd copy (*out_nw words; *changed
// rewritten OpStore count), NULL with err empty when disabled, not TCS, or nothing to rewrite; NULL with err on malformed input / OOM.
uint32_t *vka_spv_tess_clamp(const uint32_t *w, size_t nw, float max_level, float scale,
                             size_t *out_nw, int *changed, char *err, size_t errn);
