// SPDX-License-Identifier: MIT
//! SPIR-V texture sampling, query, and storage image read/write/atomic emission
//! (`CodeGen/Spirv/Instructions.cs`).
//!
//! Covers `nxnative:` markers `NX-017`..`NX-027`:
//! - `NX-017`: `buffer_bias` / `bias_buffer_image_coordinate` (Metal buffer texture/image view offsets)
//! - `NX-018`: 64-bit `rg32ui` image atomic pair (`SURED.U64` / PR #1801)
//! - `NX-019`: indexed image pool arrays on `MetalImageAtomics`
//! - `NX-020`..`NX-023`, `NX-026`: buffer image/texture coordinate & query-size biasing
//! - `NX-024`, `NX-025`: dynamic non-constant AOFFI / 4-offset `TLD4.PTP` gather lowering
//! - Plus TOTKDroid 1/256 texel coordinate snapping (`snap_texture_coords`), D16 shadow cascade
//!   rounding, NaN coordinate `nfZero` guard, and `NonUniform` descriptor indexing decoration.

use polar_xlate_ir::ast::{AstOperationData, AstTextureOpData};
use polar_xlate_ir::{
    AggregateType, SamplerType, ShaderStage, TextureFlags, TextureFormat, XlateError, XlateResult,
};

use crate::ctx::{CodeGenContext, OperationResult, SamplerDeclaration};
use crate::writer::{
    Capability, Decoration, ImageOperandsMask, InstHandle, Op, SelectionControlMask, StorageClass,
};

use super::src_at;

fn tex_meta(op: &AstOperationData) -> XlateResult<AstTextureOpData> {
    op.texture.ok_or_else(|| {
        XlateError::Internal(format!(
            "Operation {:?} is missing AstTextureOpData.",
            op.inst
        ))
    })
}

fn mark_non_uniform(context: &mut CodeGenContext<'_>, inst: InstHandle, always: bool) {
    if always
        || context
            .host_capabilities
            .supports_shader_non_uniform_indexing
    {
        if !context.was_non_uniform_access_declared {
            context.module.add_extension("SPV_EXT_descriptor_indexing");
            context.module.add_capability(Capability::ShaderNonUniform);
            context
                .module
                .add_capability(Capability::SampledImageArrayNonUniformIndexing);
            context
                .module
                .add_capability(Capability::StorageImageArrayNonUniformIndexing);
        }
        context.module.decorate(inst, Decoration::NonUniform, &[]);
        context.was_non_uniform_access_declared = true;
    }
}

/// Polar `nxnative` (`NX-017`): load the element lead offset for a buffer texture or buffer image
/// from `Constants.NxBufferImageBiasBank`, or `None` when no bias entry applies.
fn buffer_bias(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    tex: &AstTextureOpData,
) -> XlateResult<Option<InstHandle>> {
    let is_image = op.inst.is_image();
    let pair = tex.texture_set_and_binding();
    let maybe_index = if is_image {
        context.properties.buffer_image_biases.get(&pair).copied()
    } else {
        context.properties.buffer_texture_biases.get(&pair).copied()
    };
    let Some(index) = maybe_index else {
        return Ok(None);
    };

    let t_u32 = context.type_u32();
    let t_s32 = context.type_s32();

    let sampler_indexed = !is_image
        && context
            .samplers
            .get(&pair)
            .is_some_and(|decl| decl.is_indexed);

    let (element, component) = if sampler_indexed {
        let idx_s32 = context.get(AggregateType::S32, src_at(op, 0)?)?;
        let idx_u32 = context.module.bitcast(t_u32, idx_s32);
        let c_idx = context.module.constant_i32(t_u32, index);
        let entry = context.module.i_add(t_u32, idx_u32, c_idx);
        let c2 = context.module.constant_i32(t_u32, 2);
        let c3 = context.module.constant_i32(t_u32, 3);
        (
            context.module.shift_right_logical(t_u32, entry, c2),
            context.module.bitwise_and(t_u32, entry, c3),
        )
    } else {
        (
            context.module.constant_i32(t_s32, index >> 2),
            context.module.constant_i32(t_s32, index & 3),
        )
    };

    let cb_binding = context.properties.buffer_image_bias_binding;
    let cb_var = context
        .constant_buffers
        .get(&cb_binding)
        .copied()
        .ok_or_else(|| {
            XlateError::Internal(format!(
                "Buffer image bias constant buffer binding {cb_binding} was not declared."
            ))
        })?;
    let ptr_ty = context.module.type_pointer(StorageClass::Uniform, t_u32);
    let c0 = context.module.constant_i32(t_s32, 0);
    let bias_ptr = context
        .module
        .access_chain(ptr_ty, cb_var, &[c0, element, component]);
    Ok(Some(context.module.load(t_u32, bias_ptr, None, &[])))
}

fn bias_buffer_image_coordinate(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    tex: &AstTextureOpData,
    coordinate: InstHandle,
) -> XlateResult<InstHandle> {
    let Some(bias) = buffer_bias(context, op, tex)? else {
        return Ok(coordinate);
    };

    let t_u32 = context.type_u32();
    let t_s32 = context.type_s32();
    let t_bool = context.type_bool();
    let original = context.module.bitcast(t_u32, coordinate);
    let moved = context.module.i_add(t_u32, original, bias);
    let before = context.module.u_less_than(t_bool, moved, bias);
    let selected = context.module.select(t_u32, before, original, moved);
    Ok(context.module.bitcast(t_s32, selected))
}

/// Emit `Instruction::IMAGE_ATOMIC` (`Instructions.GenerateImageAtomic`, `NX-018`..`NX-020`).
pub fn generate_image_atomic(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let tex = tex_meta(op)?;
    let component_type = tex.format.component_type();
    let is_array = tex.ty.intersects(SamplerType::ARRAY);
    let mut src_index = 0usize;

    let pair = tex.texture_set_and_binding();
    let decl =
        context.images.get(&pair).copied().ok_or_else(|| {
            XlateError::Internal(format!("Storage image {pair:?} was not declared."))
        })?;
    let mut image = decl.image;

    let bounded = context.host_capabilities.metal_image_atomics;
    if bounded
        && (tex.flags.intersects(TextureFlags::ATOMIC_BOUNDS_MASK)
            || tex.flags.intersects(TextureFlags::ATOMIC_PREDICATE_RESULT))
    {
        return Err(XlateError::UnsupportedOpcode(
            "Metal image atomics require IGN without a predicate result; TRAP semantics are not implemented."
                .to_string(),
        ));
    }

    // nxnative (NX-018): 64-bit max/min on rg32ui image (PR #1801).
    let atomic_op = tex.flags & TextureFlags::ATOMIC_MASK;
    let wide = bounded && tex.format == TextureFormat::R32G32Uint;
    if wide
        && (decl.is_indexed
            || !tex.flags.intersects(TextureFlags::ATOMIC_DISCARD_RESULT)
            || (atomic_op != TextureFlags::MINIMUM && atomic_op != TextureFlags::MAXIMUM)
            || tex.ty == SamplerType::TEXTURE_BUFFER)
    {
        return Err(XlateError::UnsupportedOpcode(
            "Metal 64-bit image atomics support a max or min with no result on 2D/2D-array/3D images only."
                .to_string(),
        ));
    }

    // nxnative (NX-019): indexed image pool arrays & Metal 32-bit surface validation.
    let valid_metal_type = tex.ty == SamplerType::TEXTURE_BUFFER
        || tex.ty == SamplerType::TEXTURE_2D
        || tex.ty == (SamplerType::TEXTURE_2D | SamplerType::ARRAY)
        || tex.ty == SamplerType::TEXTURE_3D;
    let valid_metal_fmt =
        tex.format == TextureFormat::R32Uint || tex.format == TextureFormat::R32Sint || wide;
    if bounded && (!valid_metal_type || !valid_metal_fmt) {
        return Err(XlateError::UnsupportedOpcode(
            "Metal image atomics support 32-bit buffer/2D/2D-array/3D images only.".to_string(),
        ));
    }

    let result_type = context.get_type(component_type, 1)?;
    let image_ptr_type = context
        .module
        .type_pointer(StorageClass::Image, result_type);

    if decl.is_indexed {
        let tex_idx = context.get(AggregateType::S32, src_at(op, src_index)?)?;
        src_index += 1;
        image = context
            .module
            .access_chain(decl.image_pointer_type, image, &[tex_idx]);
        mark_non_uniform(context, image, false);
    }

    let coords_count = tex.ty.dimensions()? as usize;
    let p_count = coords_count + usize::from(is_array);

    let p_coords = if p_count > 1 {
        let mut elems = Vec::with_capacity(p_count);
        for _ in 0..p_count {
            elems.push(context.get(AggregateType::S32, src_at(op, src_index)?)?);
            src_index += 1;
        }
        let t_s32 = context.type_s32();
        let vec_ty = context.module.type_vector(t_s32, p_count as u32);
        context.module.composite_construct(vec_ty, &elems)
    } else {
        let raw = context.get(AggregateType::S32, src_at(op, src_index)?)?;
        src_index += 1;
        // nxnative (NX-020): buffer image coordinate bias.
        bias_buffer_image_coordinate(context, op, &tex, raw)?
    };

    let value = context.get(component_type, src_at(op, src_index)?)?;
    src_index += 1;
    let value_high = if wide {
        let v = context.get(component_type, src_at(op, src_index)?)?;
        src_index += 1;
        Some(v)
    } else {
        None
    };

    let mut valid_lbl = InstHandle::NONE;
    let mut invalid_lbl = InstHandle::NONE;
    let mut merge_lbl = InstHandle::NONE;

    if bounded {
        let t_u32 = context.type_u32();
        let coord_ty = if p_count == 1 {
            t_u32
        } else {
            context.module.type_vector(t_u32, p_count as u32)
        };
        let t_bool = context.type_bool();
        let cmp_ty = if p_count == 1 {
            t_bool
        } else {
            context.module.type_vector(t_bool, p_count as u32)
        };
        let coords = context.module.bitcast(coord_ty, p_coords);
        let loaded = context.module.load(decl.image_type, image, None, &[]);
        let extent = context.module.image_query_size(coord_ty, loaded);
        let mut inside = context.module.u_less_than(cmp_ty, coords, extent);
        if p_count != 1 {
            inside = context.module.all(t_bool, inside);
        }

        valid_lbl = context.module.new_label();
        merge_lbl = context.module.new_label();
        invalid_lbl = if tex.flags.intersects(TextureFlags::ATOMIC_DISCARD_RESULT) {
            merge_lbl
        } else {
            context.module.new_label()
        };
        context
            .module
            .selection_merge(merge_lbl, SelectionControlMask::MASK_NONE);
        context
            .module
            .branch_conditional(inside, valid_lbl, invalid_lbl);
        context.module.add_label(valid_lbl)?;
    }

    let t_u32 = context.type_u32();
    let c0_u = context.module.constant_i32(t_u32, 0);
    let c1_u = context.module.constant_i32(t_u32, 1);
    let pointer = context
        .module
        .image_texel_pointer(image_ptr_type, image, p_coords, c0_u);

    let mut result = match atomic_op {
        TextureFlags::ADD => context
            .module
            .atomic_i_add(result_type, pointer, c1_u, c0_u, value),
        TextureFlags::MINIMUM => {
            if component_type == AggregateType::S32 {
                context
                    .module
                    .atomic_s_min(result_type, pointer, c1_u, c0_u, value)
            } else {
                context
                    .module
                    .atomic_u_min(result_type, pointer, c1_u, c0_u, value)
            }
        }
        TextureFlags::MAXIMUM => {
            if component_type == AggregateType::S32 {
                context
                    .module
                    .atomic_s_max(result_type, pointer, c1_u, c0_u, value)
            } else {
                context
                    .module
                    .atomic_u_max(result_type, pointer, c1_u, c0_u, value)
            }
        }
        TextureFlags::INCREMENT => {
            context
                .module
                .atomic_i_increment(result_type, pointer, c1_u, c0_u)
        }
        TextureFlags::DECREMENT => {
            context
                .module
                .atomic_i_decrement(result_type, pointer, c1_u, c0_u)
        }
        TextureFlags::BITWISE_AND => {
            context
                .module
                .atomic_and(result_type, pointer, c1_u, c0_u, value)
        }
        TextureFlags::BITWISE_OR => {
            context
                .module
                .atomic_or(result_type, pointer, c1_u, c0_u, value)
        }
        TextureFlags::BITWISE_XOR => {
            context
                .module
                .atomic_xor(result_type, pointer, c1_u, c0_u, value)
        }
        TextureFlags::SWAP => {
            context
                .module
                .atomic_exchange(result_type, pointer, c1_u, c0_u, value)
        }
        TextureFlags::CAS => {
            let cas_val = context.get(component_type, src_at(op, src_index)?)?;
            context.module.atomic_compare_exchange(
                result_type,
                pointer,
                c1_u,
                c0_u,
                c0_u,
                cas_val,
                value,
            )
        }
        _ => context
            .module
            .atomic_i_add(result_type, pointer, c1_u, c0_u, value),
    };

    if let Some(val_hi) = value_high {
        result = if atomic_op == TextureFlags::MINIMUM {
            context
                .module
                .atomic_u_min(result_type, pointer, c1_u, c0_u, val_hi)
        } else {
            context
                .module
                .atomic_u_max(result_type, pointer, c1_u, c0_u, val_hi)
        };
    }

    if bounded {
        context.module.branch(merge_lbl);
        if tex.flags.intersects(TextureFlags::ATOMIC_DISCARD_RESULT) {
            context.module.add_label(merge_lbl)?;
            result = context.module.constant_i32(result_type, 0);
        } else {
            context.module.add_label(invalid_lbl)?;
            context.module.branch(merge_lbl);
            context.module.add_label(merge_lbl)?;
            let zero_res = context.module.constant_i32(result_type, 0);
            result = context
                .module
                .phi(result_type, &[(result, valid_lbl), (zero_res, invalid_lbl)]);
        }
    }

    Ok(OperationResult::new(component_type, result))
}

/// Emit `Instruction::IMAGE_LOAD` (`Instructions.GenerateImageLoad`, `NX-021`).
pub fn generate_image_load(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let tex = tex_meta(op)?;
    let component_type = tex.format.component_type();
    let is_array = tex.ty.intersects(SamplerType::ARRAY);
    let mut src_index = 0usize;

    let pair = tex.texture_set_and_binding();
    let decl =
        context.images.get(&pair).copied().ok_or_else(|| {
            XlateError::Internal(format!("Storage image {pair:?} was not declared."))
        })?;
    let mut image = decl.image;

    if decl.is_indexed {
        let tex_idx = context.get(AggregateType::S32, src_at(op, src_index)?)?;
        src_index += 1;
        image = context
            .module
            .access_chain(decl.image_pointer_type, image, &[tex_idx]);
        mark_non_uniform(context, image, false);
    }

    image = context.module.load(decl.image_type, image, None, &[]);
    if decl.is_indexed {
        mark_non_uniform(context, image, false);
    }

    let coords_count = tex.ty.dimensions()? as usize;
    let p_count = coords_count + usize::from(is_array);

    let p_coords = if p_count > 1 {
        let mut elems = Vec::with_capacity(p_count);
        for _ in 0..p_count {
            elems.push(context.get(AggregateType::S32, src_at(op, src_index)?)?);
            src_index += 1;
        }
        let t_s32 = context.type_s32();
        let vec_ty = context.module.type_vector(t_s32, p_count as u32);
        context.module.composite_construct(vec_ty, &elems)
    } else {
        let raw = context.get(AggregateType::S32, src_at(op, src_index)?)?;
        // nxnative (NX-021): buffer image coordinate bias.
        bias_buffer_image_coordinate(context, op, &tex, raw)?
    };

    let comp_spv_ty = context.get_type(component_type, 1)?;
    let swizzled_ty = op.get_vector_type(component_type);
    let vec4_ty = context.module.type_vector(comp_spv_ty, 4);
    let texel = context.module.image_read(
        vec4_ty,
        image,
        p_coords,
        Some(ImageOperandsMask::MASK_NONE),
        &[],
    );
    let result = get_swizzled_result(context, texel, swizzled_ty, op.index)?;
    Ok(OperationResult::new(component_type, result))
}

/// Emit `Instruction::IMAGE_STORE` (`Instructions.GenerateImageStore`, `NX-022`).
pub fn generate_image_store(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let tex = tex_meta(op)?;
    let is_array = tex.ty.intersects(SamplerType::ARRAY);
    let mut src_index = 0usize;

    let pair = tex.texture_set_and_binding();
    let decl =
        context.images.get(&pair).copied().ok_or_else(|| {
            XlateError::Internal(format!("Storage image {pair:?} was not declared."))
        })?;
    let mut image = decl.image;

    if decl.is_indexed {
        let tex_idx = context.get(AggregateType::S32, src_at(op, src_index)?)?;
        src_index += 1;
        image = context
            .module
            .access_chain(decl.image_pointer_type, image, &[tex_idx]);
        mark_non_uniform(context, image, false);
    }

    image = context.module.load(decl.image_type, image, None, &[]);
    if decl.is_indexed {
        mark_non_uniform(context, image, false);
    }

    let coords_count = tex.ty.dimensions()? as usize;
    let p_count = coords_count + usize::from(is_array);

    let p_coords = if p_count > 1 {
        let mut elems = Vec::with_capacity(p_count);
        for _ in 0..p_count {
            elems.push(context.get(AggregateType::S32, src_at(op, src_index)?)?);
            src_index += 1;
        }
        let t_s32 = context.type_s32();
        let vec_ty = context.module.type_vector(t_s32, p_count as u32);
        context.module.composite_construct(vec_ty, &elems)
    } else {
        let raw = context.get(AggregateType::S32, src_at(op, src_index)?)?;
        src_index += 1;
        // nxnative (NX-022): buffer image coordinate bias.
        bias_buffer_image_coordinate(context, op, &tex, raw)?
    };

    let component_type = tex.format.component_type();
    let mut c_elems = Vec::with_capacity(4);
    for _ in 0..4 {
        if src_index < op.sources_count() {
            c_elems.push(context.get(component_type, src_at(op, src_index)?)?);
            src_index += 1;
        } else {
            let zero = match component_type {
                AggregateType::S32 => {
                    let t = context.type_s32();
                    context.module.constant_i32(t, 0)
                }
                AggregateType::U32 => {
                    let t = context.type_u32();
                    context.module.constant_u32(t, 0)
                }
                _ => {
                    let t = context.type_fp32();
                    context.module.constant_f32(t, 0.0_f32)
                }
            };
            c_elems.push(zero);
        }
    }

    let comp_spv_ty = context.get_type(component_type, 1)?;
    let vec4_ty = context.module.type_vector(comp_spv_ty, 4);
    let texel = context.module.composite_construct(vec4_ty, &c_elems);
    context.module.image_write(
        image,
        p_coords,
        texel,
        Some(ImageOperandsMask::MASK_NONE),
        &[],
    );
    Ok(OperationResult::INVALID)
}

/// Emit `Instruction::LOD` (`Instructions.GenerateLod`).
pub fn generate_lod(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let tex = tex_meta(op)?;
    let mut src_index = 0usize;

    let pair = tex.texture_set_and_binding();
    let decl = context
        .samplers
        .get(&pair)
        .copied()
        .ok_or_else(|| XlateError::Internal(format!("Sampler {pair:?} was not declared.")))?;
    let image = generate_sampled_image_load(context, op, &tex, decl, &mut src_index)?;

    let p_count = tex.ty.dimensions()? as usize;
    let p_coords = if p_count > 1 {
        let mut elems = Vec::with_capacity(p_count);
        for _ in 0..p_count {
            elems.push(context.get(AggregateType::FP32, src_at(op, src_index)?)?);
            src_index += 1;
        }
        let t_f32 = context.type_fp32();
        let vec_ty = context.module.type_vector(t_f32, p_count as u32);
        context.module.composite_construct(vec_ty, &elems)
    } else {
        context.get(AggregateType::FP32, src_at(op, src_index)?)?
    };

    let t_f32 = context.type_fp32();
    let vec2_ty = context.module.type_vector(t_f32, 2);
    let packed = context.module.image_query_lod(vec2_ty, image, p_coords);
    let res = context
        .module
        .composite_extract(t_f32, packed, &[op.index as u32]);
    Ok(OperationResult::new(AggregateType::FP32, res))
}

/// Round 2D texture coordinates to 1/256 of a texel (with optional `+1/1024` gather nudge)
/// matching Maxwell's 8-bit sub-texel unit (TOTKDroid 8adbc5c / c02a43f).
fn snap_texture_coords(
    context: &mut CodeGenContext<'_>,
    image: InstHandle,
    p_coords: InstHandle,
    lod: InstHandle,
    p_count: usize,
    nudge: f32,
) -> InstHandle {
    let t_f32 = context.type_fp32();
    let t_s32 = context.type_s32();
    let vec_f = context.module.type_vector(t_f32, p_count as u32);
    let vec_s = context.module.type_vector(t_s32, p_count as u32);
    let size = context.module.image_query_size_lod(vec_s, image, lod);
    let size_f = context.module.convert_s_to_f(vec_f, size);
    let c256 = context.module.constant_f32(t_f32, 256.0_f32);
    let c_half = context.module.constant_f32(t_f32, 0.5_f32);
    let c_nudge = if nudge != 0.0 {
        context.module.constant_f32(t_f32, nudge)
    } else {
        InstHandle::NONE
    };

    let mut elems = Vec::with_capacity(p_count);
    for i in 0..p_count {
        let coord = context
            .module
            .composite_extract(t_f32, p_coords, &[i as u32]);
        if i >= 2 {
            // Array layer passes through unchanged.
            elems.push(coord);
            continue;
        }
        let dim_f = context.module.composite_extract(t_f32, size_f, &[i as u32]);
        let scale = context.module.f_mul(t_f32, dim_f, c256);
        let scaled = context.module.f_mul(t_f32, coord, scale);
        let biased = context.module.f_add(t_f32, scaled, c_half);
        let rounded = context.module.glsl_floor(t_f32, biased);
        let numerator = if nudge != 0.0 {
            context.module.f_add(t_f32, rounded, c_nudge)
        } else {
            rounded
        };
        let div = context.module.f_div(t_f32, numerator, scale);

        context
            .module
            .decorate(scale, Decoration::NoContraction, &[]);
        context
            .module
            .decorate(scaled, Decoration::NoContraction, &[]);
        context
            .module
            .decorate(biased, Decoration::NoContraction, &[]);
        if nudge != 0.0 {
            context
                .module
                .decorate(numerator, Decoration::NoContraction, &[]);
        }
        context.module.decorate(div, Decoration::NoContraction, &[]);
        elems.push(div);
    }

    context.module.composite_construct(vec_f, &elems)
}

/// Emit `Instruction::TEXTURE_SAMPLE` (`Instructions.GenerateTextureSample`, `NX-023`..`NX-025`).
pub fn generate_texture_sample(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let tex = tex_meta(op)?;

    let is_gather = tex.flags.intersects(TextureFlags::GATHER);
    let has_derivatives = tex.flags.intersects(TextureFlags::DERIVATIVES);
    let int_coords = tex.flags.intersects(TextureFlags::INT_COORDS);
    let mut has_lod_bias = tex.flags.intersects(TextureFlags::LOD_BIAS);
    let mut has_lod_level = tex.flags.intersects(TextureFlags::LOD_LEVEL);
    let has_offset = tex.flags.intersects(TextureFlags::OFFSET);
    let has_offsets = tex.flags.intersects(TextureFlags::OFFSETS);

    let is_array = tex.ty.intersects(SamplerType::ARRAY);
    let is_multisample = tex.ty.intersects(SamplerType::MULTISAMPLE);
    let is_shadow = tex.ty.intersects(SamplerType::SHADOW);

    let mut src_index = 0usize;

    let pair = tex.texture_set_and_binding();
    let decl = context
        .samplers
        .get(&pair)
        .copied()
        .ok_or_else(|| XlateError::Internal(format!("Sampler {pair:?} was not declared.")))?;
    let mut image = generate_sampled_image_load(context, op, &tex, decl, &mut src_index)?;

    let coords_count = tex.ty.dimensions()? as usize;
    let mut p_count = coords_count;
    let array_index_elem = if is_array {
        let idx = p_count;
        p_count += 1;
        Some(idx)
    } else {
        None
    };

    let coord_type = if int_coords {
        AggregateType::S32
    } else {
        AggregateType::FP32
    };

    let mut p_coords = if p_count > 1 {
        let mut elems = Vec::with_capacity(p_count);
        for index in 0..p_count {
            if array_index_elem == Some(index) {
                let mut e = context.get(AggregateType::S32, src_at(op, src_index)?)?;
                src_index += 1;
                if !int_coords {
                    let t_f32 = context.type_fp32();
                    e = context.module.convert_s_to_f(t_f32, e);
                }
                elems.push(e);
            } else {
                elems.push(context.get(coord_type, src_at(op, src_index)?)?);
                src_index += 1;
            }
        }
        let elem_spv = if int_coords {
            context.type_s32()
        } else {
            context.type_fp32()
        };
        let vec_ty = context.module.type_vector(elem_spv, p_count as u32);
        context.module.composite_construct(vec_ty, &elems)
    } else {
        let v = context.get(coord_type, src_at(op, src_index)?)?;
        src_index += 1;
        v
    };

    if int_coords && tex.ty == SamplerType::TEXTURE_BUFFER {
        // nxnative (NX-023): buffer texture coordinate bias.
        p_coords = bias_buffer_image_coordinate(context, op, &tex, p_coords)?;
    }

    if !int_coords {
        // NaN coordinate guard (`nfZero`).
        let t_f32 = context.type_fp32();
        let t_bool = context.type_bool();
        let nf_type = if p_count > 1 {
            context.module.type_vector(t_f32, p_count as u32)
        } else {
            t_f32
        };
        let zero_scalar = context.module.constant_f32(t_f32, 0.0_f32);
        let nf_zero = if p_count > 1 {
            let zeros = vec![zero_scalar; p_count];
            context.module.constant_composite(nf_type, &zeros)
        } else {
            zero_scalar
        };
        let nf_bool = if p_count > 1 {
            context.module.type_vector(t_bool, p_count as u32)
        } else {
            t_bool
        };
        let is_nan = context.module.is_nan(nf_bool, p_coords);
        p_coords = context.module.select(nf_type, is_nan, nf_zero, p_coords);
    }

    let d_ref = if is_shadow {
        let mut r = context.get(AggregateType::FP32, src_at(op, src_index)?)?;
        src_index += 1;
        // Round shadow cascade ref to D16 precision (TOTKDroid ebf93f7).
        if is_array {
            let t_f32 = context.type_fp32();
            let c65535 = context.module.constant_f32(t_f32, 65535.0_f32);
            let c_half = context.module.constant_f32(t_f32, 0.5_f32);
            let mul = context.module.f_mul(t_f32, r, c65535);
            let biased = context.module.f_add(t_f32, mul, c_half);
            let rounded = context.module.glsl_floor(t_f32, biased);
            r = context.module.f_div(t_f32, rounded, c65535);
        }
        Some(r)
    } else {
        None
    };

    let derivatives = if has_derivatives {
        let dpdx = assemble_fp32_vec(context, op, coords_count, &mut src_index)?;
        let dpdy = assemble_fp32_vec(context, op, coords_count, &mut src_index)?;
        Some([dpdx, dpdy])
    } else {
        None
    };

    let sample = if is_multisample {
        let v = context.get(AggregateType::S32, src_at(op, src_index)?)?;
        src_index += 1;
        Some(v)
    } else {
        None
    };

    let mut lod = if !is_multisample && has_lod_level {
        let v = context.get(coord_type, src_at(op, src_index)?)?;
        src_index += 1;
        Some(v)
    } else {
        None
    };

    // nxnative (NX-024): runtime texel offsets (Maxwell AOFFI / PTP) cannot go into
    // OpConstantComposite / ConstOffset; use OpCompositeConstruct + Offset instead.
    let mut offsets_const = true;
    let offsets = if has_offset {
        let off = assemble_offset_vector(
            context,
            op,
            coords_count,
            &mut src_index,
            &mut offsets_const,
        )?;
        Some(vec![off])
    } else if has_offsets {
        let mut offs = Vec::with_capacity(4);
        for _ in 0..4 {
            offs.push(assemble_offset_vector(
                context,
                op,
                coords_count,
                &mut src_index,
                &mut offsets_const,
            )?);
        }
        Some(offs)
    } else {
        None
    };

    let mut lod_bias = if has_lod_bias {
        let v = context.get(AggregateType::FP32, src_at(op, src_index)?)?;
        src_index += 1;
        Some(v)
    } else {
        None
    };

    if !is_gather
        && !int_coords
        && !is_multisample
        && !has_lod_level
        && !has_derivatives
        && context.definitions.stage != ShaderStage::Fragment
    {
        // Implicit LOD is only valid in fragment shaders.
        let t_f32 = context.type_fp32();
        lod = Some(lod_bias.unwrap_or_else(|| context.module.constant_f32(t_f32, 0.0_f32)));
        lod_bias = None;
        has_lod_bias = false;
        has_lod_level = true;
    }

    if !int_coords && (tex.ty & SamplerType::MASK) == SamplerType::TEXTURE_2D {
        let snap_image = context.module.image(decl.image_type, image);
        if is_gather {
            let t_s32 = context.type_s32();
            let c0 = context.module.constant_i32(t_s32, 0);
            p_coords = snap_texture_coords(context, snap_image, p_coords, c0, p_count, 0.25_f32);
        } else if context.definitions.stage == ShaderStage::Vertex && !is_shadow && !is_multisample
        {
            let t_s32 = context.type_s32();
            let query_lod = match lod {
                Some(l) => context.module.convert_f_to_s(t_s32, l),
                None => context.module.constant_i32(t_s32, 0),
            };
            p_coords = snap_texture_coords(context, snap_image, p_coords, query_lod, p_count, 0.0);
        }
    }

    let comp_idx = if is_gather && !is_shadow {
        let v = context.get(AggregateType::S32, src_at(op, src_index)?)?;
        Some(v)
    } else {
        None
    };

    let mut operands_list = Vec::new();
    let mut operands_mask = ImageOperandsMask::MASK_NONE;

    if has_lod_bias {
        if let Some(bias) = lod_bias {
            operands_mask |= ImageOperandsMask::BIAS;
            operands_list.push(bias);
        }
    }

    if !is_multisample && has_lod_level {
        if let Some(l) = lod {
            operands_mask |= ImageOperandsMask::LOD;
            operands_list.push(l);
        }
    }

    if let Some([dpdx, dpdy]) = derivatives {
        operands_mask |= ImageOperandsMask::GRAD;
        operands_list.push(dpdx);
        operands_list.push(dpdy);
    }

    if has_offset {
        if let Some(offs) = offsets.as_ref() {
            operands_mask |= if offsets_const {
                ImageOperandsMask::CONST_OFFSET
            } else {
                ImageOperandsMask::OFFSET
            };
            operands_list.push(offs[0]);
        }
    } else if has_offsets && offsets_const {
        if let Some(offs) = offsets.as_ref() {
            operands_mask |= ImageOperandsMask::CONST_OFFSETS;
            let t_s32 = context.type_s32();
            let t_ivec2 = context.module.type_vector(t_s32, 2);
            let t_u32 = context.type_u32();
            let c4 = context.module.constant_i32(t_u32, 4);
            let arr_v2 = context.module.type_array(t_ivec2, c4, false);
            let comp = context
                .module
                .constant_composite(arr_v2, &[offs[0], offs[1], offs[2], offs[3]]);
            operands_list.push(comp);
        }
    }

    if let Some(s) = sample {
        operands_mask |= ImageOperandsMask::SAMPLE;
        operands_list.push(s);
    }

    let color_is_vector = is_gather || !is_shadow;
    let t_f32 = context.type_fp32();
    let result_type = if color_is_vector {
        context.module.type_vector(t_f32, 4)
    } else {
        t_f32
    };

    if int_coords {
        image = context.module.image(decl.image_type, image);
    }

    let mut result = if int_coords {
        context.module.image_fetch(
            result_type,
            image,
            p_coords,
            Some(operands_mask),
            &operands_list,
        )
    } else if is_gather && has_offsets && !offsets_const {
        // nxnative (NX-025): ConstOffsets must be constant. Lower 4-offset dynamic gather into
        // four separate single-offset gathers extracting component w (i0j0) from each.
        let offs = offsets.as_ref().ok_or_else(|| {
            XlateError::Internal("Missing offsets for 4-offset dynamic gather.".to_string())
        })?;
        let mut texels = Vec::with_capacity(4);
        let gather_mask = operands_mask | ImageOperandsMask::OFFSET;
        for &off in offs.iter().take(4) {
            let mut gather_ops = operands_list.clone();
            gather_ops.push(off);
            let texel4 = if let Some(dref) = d_ref {
                context.module.image_dref_gather(
                    result_type,
                    image,
                    p_coords,
                    dref,
                    Some(gather_mask),
                    &gather_ops,
                )
            } else {
                let comp = comp_idx.ok_or_else(|| {
                    XlateError::Internal(
                        "Missing component index for dynamic ImageGather.".to_string(),
                    )
                })?;
                context.module.image_gather(
                    result_type,
                    image,
                    p_coords,
                    comp,
                    Some(gather_mask),
                    &gather_ops,
                )
            };
            texels.push(context.module.composite_extract(t_f32, texel4, &[3]));
        }
        context.module.composite_construct(result_type, &texels)
    } else if is_gather {
        if let Some(dref) = d_ref {
            context.module.image_dref_gather(
                result_type,
                image,
                p_coords,
                dref,
                Some(operands_mask),
                &operands_list,
            )
        } else {
            let comp = comp_idx.ok_or_else(|| {
                XlateError::Internal("Missing component index for ImageGather.".to_string())
            })?;
            context.module.image_gather(
                result_type,
                image,
                p_coords,
                comp,
                Some(operands_mask),
                &operands_list,
            )
        }
    } else if let Some(dref) = d_ref {
        if has_lod_level {
            context.module.image_sample_dref_explicit_lod(
                result_type,
                image,
                p_coords,
                dref,
                operands_mask,
                &operands_list,
            )
        } else {
            context.module.image_sample_dref_implicit_lod(
                result_type,
                image,
                p_coords,
                dref,
                Some(operands_mask),
                &operands_list,
            )
        }
    } else if has_derivatives || has_lod_level {
        context.module.image_sample_explicit_lod(
            result_type,
            image,
            p_coords,
            operands_mask,
            &operands_list,
        )
    } else {
        context.module.image_sample_implicit_lod(
            result_type,
            image,
            p_coords,
            Some(operands_mask),
            &operands_list,
        )
    };

    let mut swizzled_ty = AggregateType::FP32;
    if color_is_vector {
        swizzled_ty = op.get_vector_type(swizzled_ty);
        result = get_swizzled_result(context, result, swizzled_ty, op.index)?;
    }

    Ok(OperationResult::new(swizzled_ty, result))
}

fn assemble_fp32_vec(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    count: usize,
    src_index: &mut usize,
) -> XlateResult<InstHandle> {
    if count > 1 {
        let mut elems = Vec::with_capacity(count);
        for _ in 0..count {
            elems.push(context.get(AggregateType::FP32, src_at(op, *src_index)?)?);
            *src_index += 1;
        }
        let t_f32 = context.type_fp32();
        let vec_ty = context.module.type_vector(t_f32, count as u32);
        Ok(context.module.composite_construct(vec_ty, &elems))
    } else {
        let v = context.get(AggregateType::FP32, src_at(op, *src_index)?)?;
        *src_index += 1;
        Ok(v)
    }
}

fn assemble_offset_vector(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    count: usize,
    src_index: &mut usize,
    offsets_const: &mut bool,
) -> XlateResult<InstHandle> {
    if count > 1 {
        let mut elems = Vec::with_capacity(count);
        for _ in 0..count {
            elems.push(context.get(AggregateType::S32, src_at(op, *src_index)?)?);
            *src_index += 1;
        }
        let t_s32 = context.type_s32();
        let vec_ty = context.module.type_vector(t_s32, count as u32);
        let all_const = elems
            .iter()
            .all(|&e| context.module.opcode(e) == Some(Op::Constant));
        if !all_const {
            *offsets_const = false;
            Ok(context.module.composite_construct(vec_ty, &elems))
        } else {
            Ok(context.module.constant_composite(vec_ty, &elems))
        }
    } else {
        let elem = context.get(AggregateType::S32, src_at(op, *src_index)?)?;
        *src_index += 1;
        if context.module.opcode(elem) != Some(Op::Constant) {
            *offsets_const = false;
        }
        Ok(elem)
    }
}

/// Emit `Instruction::TEXTURE_QUERY_SAMPLES` (`Instructions.GenerateTextureQuerySamples`).
pub fn generate_texture_query_samples(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let tex = tex_meta(op)?;
    let mut src_index = 0usize;
    let pair = tex.texture_set_and_binding();
    let decl = context
        .samplers
        .get(&pair)
        .copied()
        .ok_or_else(|| XlateError::Internal(format!("Sampler {pair:?} was not declared.")))?;
    let sampled = generate_sampled_image_load(context, op, &tex, decl, &mut src_index)?;
    let image = context.module.image(decl.image_type, sampled);
    let t_s32 = context.type_s32();
    let res = context.module.image_query_samples(t_s32, image);
    Ok(OperationResult::new(AggregateType::S32, res))
}

/// Emit `Instruction::TEXTURE_QUERY_SIZE` (`Instructions.GenerateTextureQuerySize`, `NX-026`/`NX-027`).
pub fn generate_texture_query_size(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let tex = tex_meta(op)?;
    let mut src_index = 0usize;
    let pair = tex.texture_set_and_binding();
    let decl = context
        .samplers
        .get(&pair)
        .copied()
        .ok_or_else(|| XlateError::Internal(format!("Sampler {pair:?} was not declared.")))?;
    let sampled = generate_sampled_image_load(context, op, &tex, decl, &mut src_index)?;
    let image = context.module.image(decl.image_type, sampled);
    let t_s32 = context.type_s32();

    if op.index == 3 {
        return Ok(OperationResult::new(
            AggregateType::S32,
            context.module.image_query_levels(t_s32, image),
        ));
    }

    let sampler_ty = context.samplers_types.get(&pair).copied().unwrap_or(tex.ty);
    let has_lod = !sampler_ty.intersects(SamplerType::MULTISAMPLE)
        && sampler_ty != SamplerType::TEXTURE_BUFFER;
    let mut dimensions = if (sampler_ty & SamplerType::MASK) == SamplerType::TEXTURE_CUBE {
        2usize
    } else {
        sampler_ty.dimensions()? as usize
    };
    if sampler_ty.intersects(SamplerType::ARRAY) {
        dimensions += 1;
    }

    let res_ty = if dimensions == 1 {
        t_s32
    } else {
        context.module.type_vector(t_s32, dimensions as u32)
    };

    let mut result = if has_lod {
        let lod = context.get_s32(src_at(op, src_index)?)?;
        context.module.image_query_size_lod(res_ty, image, lod)
    } else {
        let mut sz = context.module.image_query_size(res_ty, image);
        // nxnative (NX-026/NX-027): subtract buffer view lead offset from reported size.
        if sampler_ty == SamplerType::TEXTURE_BUFFER {
            if let Some(bias) = buffer_bias(context, op, &tex)? {
                let bias_s32 = context.module.bitcast(t_s32, bias);
                sz = context.module.i_sub(t_s32, sz, bias_s32);
            }
        }
        sz
    };

    if dimensions != 1 {
        result = context
            .module
            .composite_extract(t_s32, result, &[op.index as u32]);
    }

    Ok(OperationResult::new(AggregateType::S32, result))
}

fn get_swizzled_result(
    context: &mut CodeGenContext<'_>,
    vector: InstHandle,
    swizzled_result_type: AggregateType,
    mask: i32,
) -> XlateResult<InstHandle> {
    let spv_ty = context.get_type(swizzled_result_type, 1)?;
    if swizzled_result_type.intersects(AggregateType::ELEMENT_COUNT_MASK) {
        let mut components = Vec::with_capacity((mask as u32).count_ones() as usize);
        for i in 0..4u32 {
            if (mask & (1 << i)) != 0 {
                components.push(i);
            }
        }
        Ok(context
            .module
            .vector_shuffle(spv_ty, vector, vector, &components))
    } else {
        let comp_idx = (mask as u32).trailing_zeros();
        Ok(context
            .module
            .composite_extract(spv_ty, vector, &[comp_idx]))
    }
}

fn generate_sampled_image_load(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    tex: &AstTextureOpData,
    decl: SamplerDeclaration,
    src_index: &mut usize,
) -> XlateResult<InstHandle> {
    let mut image = decl.image;
    let image_indexed = decl.is_indexed;

    if image_indexed {
        let tex_idx = context.get(AggregateType::S32, src_at(op, *src_index)?)?;
        *src_index += 1;
        image = context
            .module
            .access_chain(decl.sampled_image_pointer_type, image, &[tex_idx]);
        mark_non_uniform(context, image, decl.is_shader_indexed);
    }

    if tex.is_separate() {
        image = context.module.load(decl.image_type, image, None, &[]);
        if image_indexed {
            mark_non_uniform(context, image, decl.is_shader_indexed);
        }

        let sampler_pair = tex.sampler_set_and_binding();
        let sampler_decl = context
            .samplers
            .get(&sampler_pair)
            .copied()
            .ok_or_else(|| {
                XlateError::Internal(format!(
                    "Separate sampler {sampler_pair:?} was not declared."
                ))
            })?;
        let mut sampler = sampler_decl.image;
        let sampler_indexed = sampler_decl.is_indexed;

        if sampler_indexed {
            let samp_idx = context.get(AggregateType::S32, src_at(op, *src_index)?)?;
            *src_index += 1;
            sampler = context.module.access_chain(
                sampler_decl.sampled_image_pointer_type,
                sampler,
                &[samp_idx],
            );
            mark_non_uniform(context, sampler, sampler_decl.is_shader_indexed);
        }

        sampler = context
            .module
            .load(sampler_decl.image_type, sampler, None, &[]);
        if sampler_indexed {
            mark_non_uniform(context, sampler, sampler_decl.is_shader_indexed);
        }

        image = context
            .module
            .sampled_image(decl.sampled_image_type, image, sampler);
        if image_indexed || sampler_indexed {
            mark_non_uniform(
                context,
                image,
                decl.is_shader_indexed || sampler_decl.is_shader_indexed,
            );
        }
    } else {
        image = context
            .module
            .load(decl.sampled_image_type, image, None, &[]);
        if image_indexed {
            mark_non_uniform(context, image, decl.is_shader_indexed);
        }
    }

    Ok(image)
}
