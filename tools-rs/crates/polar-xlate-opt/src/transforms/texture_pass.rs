// SPDX-License-Identifier: MIT
//! Texture sampling/query lowering transform pass (`TexturePass.cs`).
//!
//! Handles render-scale `TexelFetchScale` / `TextureSizeUnscale`, non-normalized coordinate
//! normalization, gather bias (`query_host_gather_bias_precision`), non-constant texture offset
//! and multi-offset gather emulation, and software SNORM buffer-texture normalization.

use polar_xlate_emit::ResourceManager;
use polar_xlate_ir::{
    FeatureFlags, GpuAccessor, Instruction, IrArena, NodeId, OperandId, OperandType, SamplerType,
    ShaderStage, TargetLanguage, TextureFlags, TextureFormat,
};

use crate::helpers::{HelperFunctionManager, HelperFunctionName};

use super::TransformContext;

#[inline]
pub fn is_enabled(
    _gpu_accessor: &dyn GpuAccessor,
    _stage: ShaderStage,
    _target_language: TargetLanguage,
    _used_features: FeatureFlags,
) -> bool {
    true
}

/// Apply all texture lowering sub-transforms to `node` (`TexturePass.RunPass`).
pub fn run_pass(ctx: &mut TransformContext<'_>, mut node: NodeId) -> NodeId {
    let Some((inst, ty)) = ctx
        .arena
        .op(node)
        .and_then(|op| op.texture.as_deref().map(|m| (op.inst, m.ty)))
    else {
        return node;
    };

    node = insert_texel_fetch_scale(ctx.arena, ctx.hfm, node, ctx.resource_manager, ctx.stage);
    node = insert_texture_size_unscale(ctx.arena, ctx.hfm, node, ctx.resource_manager, ctx.stage);

    if inst == Instruction::TEXTURE_SAMPLE {
        node = insert_coord_normalization(
            ctx.arena,
            ctx.hfm,
            node,
            ctx.resource_manager,
            ctx.gpu_accessor,
            ctx.stage,
        );
        node = insert_coord_gather_bias(ctx.arena, node, ctx.resource_manager, ctx.gpu_accessor);
        node = insert_const_offsets(
            ctx.arena,
            node,
            ctx.resource_manager,
            ctx.gpu_accessor,
            ctx.stage,
        );

        if ty == SamplerType::TEXTURE_BUFFER
            && !ctx
                .gpu_accessor
                .query_host_supports_snorm_buffer_texture_format()
        {
            node =
                insert_snorm_normalization(ctx.arena, node, ctx.resource_manager, ctx.gpu_accessor);
        }
    }

    node
}

fn insert_texel_fetch_scale(
    arena: &mut IrArena,
    hfm: &mut HelperFunctionManager,
    node: NodeId,
    resource_manager: &ResourceManager,
    stage: ShaderStage,
) -> NodeId {
    let Some((inst, ty, flags, binding)) = arena.op(node).and_then(|op| {
        op.texture
            .as_deref()
            .map(|m| (op.inst, m.ty, m.flags, m.binding))
    }) else {
        return node;
    };

    let is_bindless = flags.intersects(TextureFlags::BINDLESS);
    let int_coords = flags.intersects(TextureFlags::INT_COORDS);
    let is_image = is_image_instruction_with_scale(inst);
    let is_indexed = resource_manager.is_array_of_textures_or_images(binding, is_image);

    if (inst == Instruction::TEXTURE_SAMPLE || is_image)
        && (int_coords || is_image)
        && !is_bindless
        && !is_indexed
        && stage.supports_render_scale()
        && type_supports_scale(ty)
    {
        let Ok(function_id) =
            hfm.get_or_create_function_id(arena, HelperFunctionName::TexelFetchScale)
        else {
            return node;
        };

        let sampler_index = if is_image {
            let tex_count = resource_manager.get_texture_descriptors(false).len();
            let img_idx = resource_manager
                .find_image_descriptor_index(binding)
                .map_or(-1, |i| i as i32);
            tex_count as i32 + img_idx
        } else {
            resource_manager
                .find_texture_descriptor_index(binding)
                .map_or(-1, |i| i as i32)
        };

        let coords_count = ty.dimensions().unwrap_or(0) as usize;
        let coords_index = usize::from(is_bindless);

        for index in 0..coords_count {
            let Some(coord_src) = arena
                .op(node)
                .and_then(|op| op.get_source(coords_index + index))
            else {
                continue;
            };
            let scaled_coord = arena.local();
            let fn_c = arena.const_i32(function_id as i32);
            let samp_c = arena.const_i32(sampler_index);

            let call_op = if stage == ShaderStage::Fragment {
                let idx_c = arena.const_i32(index as i32);
                arena.alloc_indexed_op(
                    Instruction::CALL,
                    0,
                    scaled_coord,
                    &[fn_c, coord_src, samp_c, idx_c],
                )
            } else {
                arena.alloc_indexed_op(
                    Instruction::CALL,
                    0,
                    scaled_coord,
                    &[fn_c, coord_src, samp_c],
                )
            };

            arena.insert_before(node, call_op);
            arena.set_source(node, coords_index + index, scaled_coord);
        }
    }

    node
}

fn insert_texture_size_unscale(
    arena: &mut IrArena,
    hfm: &mut HelperFunctionManager,
    node: NodeId,
    resource_manager: &ResourceManager,
    stage: ShaderStage,
) -> NodeId {
    let Some((inst, ty, flags, binding, comp_index, dests)) = arena.op(node).and_then(|op| {
        let m = op.texture.as_deref()?;
        Some((
            op.inst,
            m.ty,
            m.flags,
            m.binding,
            op.index,
            op.dests.clone(),
        ))
    }) else {
        return node;
    };

    let is_bindless = flags.intersects(TextureFlags::BINDLESS);
    let is_indexed = resource_manager.is_array_of_textures_or_images(binding, false);

    if inst == Instruction::TEXTURE_QUERY_SIZE
        && comp_index < 2
        && !is_bindless
        && !is_indexed
        && stage.supports_render_scale()
        && type_supports_scale(ty)
    {
        let Ok(function_id) =
            hfm.get_or_create_function_id(arena, HelperFunctionName::TextureSizeUnscale)
        else {
            return node;
        };
        let sampler_index = resource_manager
            .find_texture_descriptor_index(binding)
            .map_or(-1, |i| i as i32);

        for &dest in dests.iter().rev() {
            let unscaled_size = arena.local();
            // Replace all uses before adding the call (which reads `dest`).
            let _ = arena.replace_all_uses(dest, unscaled_size);

            let fn_c = arena.const_i32(function_id as i32);
            let samp_c = arena.const_i32(sampler_index);
            let call =
                arena.alloc_indexed_op(Instruction::CALL, 0, unscaled_size, &[fn_c, dest, samp_c]);
            arena.insert_after(node, call);
        }
    }

    node
}

fn insert_coord_normalization(
    arena: &mut IrArena,
    hfm: &mut HelperFunctionManager,
    node: NodeId,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    stage: ShaderStage,
) -> NodeId {
    let Some((ty, format, flags, set, binding)) = arena.op(node).and_then(|op| {
        op.texture
            .as_deref()
            .map(|m| (m.ty, m.format, m.flags, m.set, m.binding))
    }) else {
        return node;
    };

    let is_bindless = flags.intersects(TextureFlags::BINDLESS);
    let is_indexed = resource_manager.is_array_of_textures_or_images(binding, false);

    if is_bindless || is_indexed {
        return node;
    }

    let Some((cbuf_slot, handle)) =
        resource_manager.try_get_cbuf_slot_and_handle_for_texture(binding)
    else {
        return node;
    };

    let int_coords = flags.intersects(TextureFlags::INT_COORDS);
    let is_coord_normalized = gpu_accessor.query_texture_coord_normalized(handle, cbuf_slot);
    if is_coord_normalized || int_coords {
        return node;
    }

    let coords_count = ty.dimensions().unwrap_or(0) as usize;
    let norm_coords_count = if (ty & SamplerType::MASK) == SamplerType::TEXTURE_CUBE {
        2
    } else {
        coords_count
    };

    for index in 0..norm_coords_count {
        let Some(source) = arena.op(node).and_then(|op| op.get_source(index)) else {
            continue;
        };
        let coord_size = arena.local();
        let zero = arena.const_i32(0);
        let tex_size_node = arena.alloc_texture_op(
            Instruction::TEXTURE_QUERY_SIZE,
            ty,
            format,
            flags,
            set,
            binding,
            index as i32,
            &[coord_size],
            &[zero],
        );
        arena.insert_before(node, tex_size_node);

        resource_manager.set_usage_flags_for_texture_query(binding, ty);

        let coord_size_f = generate_i2f(arena, node, coord_size);
        let coord_normalized = arena.local();
        let div_op = arena.alloc_op(
            Instruction::FP32 | Instruction::DIVIDE,
            coord_normalized,
            &[source, coord_size_f],
        );
        arena.insert_before(node, div_op);
        arena.set_source(node, index, coord_normalized);

        let _ = insert_texture_size_unscale(arena, hfm, tex_size_node, resource_manager, stage);
    }

    node
}

fn insert_coord_gather_bias(
    arena: &mut IrArena,
    node: NodeId,
    resource_manager: &ResourceManager,
    gpu_accessor: &dyn GpuAccessor,
) -> NodeId {
    let Some((ty, format, flags, set, binding)) = arena.op(node).and_then(|op| {
        op.texture
            .as_deref()
            .map(|m| (m.ty, m.format, m.flags, m.set, m.binding))
    }) else {
        return node;
    };

    let is_bindless = flags.intersects(TextureFlags::BINDLESS);
    let is_gather = flags.intersects(TextureFlags::GATHER);
    let gather_bias_precision = gpu_accessor.query_host_gather_bias_precision();

    if !is_gather || gather_bias_precision == 0 {
        return node;
    }

    let is_indexed = resource_manager.is_array_of_textures_or_images(binding, false);
    let coords_count = ty.dimensions().unwrap_or(0) as usize;
    let coords_index = usize::from(is_bindless || is_indexed);
    let norm_coords_count = if (ty & SamplerType::MASK) == SamplerType::TEXTURE_CUBE {
        2
    } else {
        coords_count
    };

    let scale_factor = (1u32.wrapping_shl((gather_bias_precision + 1) as u32)) as f32;

    for index in 0..norm_coords_count {
        let coord_size = arena.local();
        let scaled_size = arena.local();
        let bias = arena.local();
        let zero = arena.const_i32(0);

        let tex_size_sources: Vec<OperandId> = if is_bindless || is_indexed {
            let Some(h) = arena.op(node).and_then(|op| op.get_source(0)) else {
                continue;
            };
            vec![h, zero]
        } else {
            vec![zero]
        };

        let size_node = arena.alloc_texture_op(
            Instruction::TEXTURE_QUERY_SIZE,
            ty,
            format,
            flags,
            set,
            binding,
            index as i32,
            &[coord_size],
            &tex_size_sources,
        );
        arena.insert_before(node, size_node);

        let size_f = generate_i2f(arena, node, coord_size);
        let c_scale = arena.const_f32(scale_factor);
        let mul_op = arena.alloc_op(
            Instruction::FP32 | Instruction::MULTIPLY,
            scaled_size,
            &[size_f, c_scale],
        );
        arena.insert_before(node, mul_op);

        let c1f = arena.const_f32(1.0);
        let div_op = arena.alloc_op(
            Instruction::FP32 | Instruction::DIVIDE,
            bias,
            &[c1f, scaled_size],
        );
        arena.insert_before(node, div_op);

        let Some(source) = arena
            .op(node)
            .and_then(|op| op.get_source(coords_index + index))
        else {
            continue;
        };
        let coord_biased = arena.local();
        let add_op = arena.alloc_op(
            Instruction::FP32 | Instruction::ADD,
            coord_biased,
            &[source, bias],
        );
        arena.insert_before(node, add_op);
        arena.set_source(node, coords_index + index, coord_biased);
    }

    node
}

fn insert_const_offsets(
    arena: &mut IrArena,
    mut node: NodeId,
    resource_manager: &ResourceManager,
    gpu_accessor: &dyn GpuAccessor,
    stage: ShaderStage,
) -> NodeId {
    let Some((ty, format, flags, set, binding, comp_index, orig_dests, orig_sources)) =
        arena.op(node).and_then(|op| {
            let m = op.texture.as_deref()?;
            Some((
                m.ty,
                m.format,
                m.flags,
                m.set,
                m.binding,
                op.index,
                op.dests.clone(),
                op.sources.clone(),
            ))
        })
    else {
        return node;
    };

    let has_offset = flags.intersects(TextureFlags::OFFSET);
    let has_offsets = flags.intersects(TextureFlags::OFFSETS);
    let needs_offsets_emulation =
        has_offsets && !gpu_accessor.query_host_supports_texture_gather_offsets();
    let has_invalid_offset = needs_offsets_emulation
        || ((has_offset || has_offsets)
            && !gpu_accessor.query_host_supports_non_constant_texture_offset());

    if !has_invalid_offset {
        return node;
    }

    let is_bindless = flags.intersects(TextureFlags::BINDLESS);
    let is_gather = flags.intersects(TextureFlags::GATHER);
    let has_derivatives = flags.intersects(TextureFlags::DERIVATIVES);
    let int_coords = flags.intersects(TextureFlags::INT_COORDS);
    let has_lod_bias = flags.intersects(TextureFlags::LOD_BIAS);
    let has_lod_level = flags.intersects(TextureFlags::LOD_LEVEL);

    let is_array = ty.intersects(SamplerType::ARRAY);
    let is_multisample = ty.intersects(SamplerType::MULTISAMPLE);
    let is_shadow = ty.intersects(SamplerType::SHADOW);

    let coords_count = ty.dimensions().unwrap_or(0) as usize;
    let offsets_count = if has_offsets {
        coords_count * 4
    } else if has_offset {
        coords_count
    } else {
        0
    };

    if orig_sources.len() < offsets_count {
        return node;
    }

    let is_indexed = resource_manager.is_array_of_textures_or_images(binding, false);

    let mut copy_count = usize::from(is_bindless || is_indexed);
    let lod_len = copy_count + coords_count;
    if lod_len > orig_sources.len() {
        return node;
    }
    let lod_sources: Vec<OperandId> = orig_sources[..lod_len].to_vec();

    copy_count += coords_count;
    if is_array {
        copy_count += 1;
    }
    if is_shadow {
        copy_count += 1;
    }
    if has_derivatives {
        copy_count += coords_count * 2;
    }
    if is_multisample || has_lod_level {
        copy_count += 1;
    }

    if copy_count + offsets_count > orig_sources.len() {
        return node;
    }

    let mut sources: Vec<OperandId> = Vec::with_capacity(orig_sources.len() - offsets_count);
    sources.extend_from_slice(&orig_sources[..copy_count]);

    let offsets: Vec<OperandId> = orig_sources[copy_count..copy_count + offsets_count].to_vec();
    let are_all_offsets_const = offsets.iter().all(|&o| {
        arena
            .operand(o)
            .is_some_and(|op| op.ty == OperandType::Constant)
    });

    if !needs_offsets_emulation && are_all_offsets_const {
        return node;
    }

    let mut src_idx = copy_count + offsets_count;
    if has_lod_bias && src_idx < orig_sources.len() {
        sources.push(orig_sources[src_idx]);
        src_idx += 1;
    }
    if is_gather && !is_shadow && src_idx < orig_sources.len() {
        sources.push(orig_sources[src_idx]);
    }

    let coords_index = usize::from(is_bindless || is_indexed);
    let bindless_handle = (is_bindless || is_indexed)
        .then(|| sources.first().copied())
        .flatten();
    let old_node = node;
    let stripped_flags = flags & !(TextureFlags::OFFSET | TextureFlags::OFFSETS);

    if is_gather && !is_shadow && has_offsets {
        let mut new_sources = sources.clone();
        let tex_sizes = insert_texture_base_size(
            arena,
            old_node,
            ty,
            format,
            flags,
            set,
            binding,
            bindless_handle,
            coords_count,
        );

        let mut dest_index = 0usize;
        for comp in 0..4 {
            if ((comp_index >> comp) & 1) == 0 {
                continue;
            }
            for index in 0..coords_count {
                let int_offset = offsets[index + comp * coords_count];
                let off_f = generate_i2f(arena, old_node, int_offset);
                let sz_f = generate_i2f(arena, old_node, tex_sizes[index]);
                let offset = arena.local();
                let div_op = arena.alloc_op(
                    Instruction::FP32 | Instruction::DIVIDE,
                    offset,
                    &[off_f, sz_f],
                );
                arena.insert_before(old_node, div_op);

                let source = sources[coords_index + index];
                let coord_plus_offset = arena.local();
                let add_op = arena.alloc_op(
                    Instruction::FP32 | Instruction::ADD,
                    coord_plus_offset,
                    &[source, offset],
                );
                arena.insert_before(old_node, add_op);
                new_sources[coords_index + index] = coord_plus_offset;
            }

            let Some(&dest) = orig_dests.get(dest_index) else {
                break;
            };
            dest_index += 1;

            let new_tex = arena.alloc_texture_op(
                Instruction::TEXTURE_SAMPLE,
                ty,
                format,
                stripped_flags,
                set,
                binding,
                1 << 3, // W component: i=0, j=0
                &[dest],
                &new_sources,
            );
            arena.insert_before(old_node, new_tex);
            node = new_tex;
        }
    } else {
        if int_coords {
            for index in 0..coords_count {
                let source = sources[coords_index + index];
                let coord_plus_offset = arena.local();
                let add_op = arena.alloc_op(
                    Instruction::ADD,
                    coord_plus_offset,
                    &[source, offsets[index]],
                );
                arena.insert_before(old_node, add_op);
                sources[coords_index + index] = coord_plus_offset;
            }
        } else {
            let tex_sizes = if is_gather {
                insert_texture_base_size(
                    arena,
                    old_node,
                    ty,
                    format,
                    flags,
                    set,
                    binding,
                    bindless_handle,
                    coords_count,
                )
            } else {
                insert_texture_lod(
                    arena,
                    old_node,
                    ty,
                    format,
                    flags,
                    set,
                    binding,
                    &lod_sources,
                    bindless_handle,
                    coords_count,
                    stage,
                )
            };

            for index in 0..coords_count {
                let int_offset = offsets[index];
                let off_f = generate_i2f(arena, old_node, int_offset);
                let sz_f = generate_i2f(arena, old_node, tex_sizes[index]);
                let offset = arena.local();
                let div_op = arena.alloc_op(
                    Instruction::FP32 | Instruction::DIVIDE,
                    offset,
                    &[off_f, sz_f],
                );
                arena.insert_before(old_node, div_op);

                let source = sources[coords_index + index];
                let coord_plus_offset = arena.local();
                let add_op = arena.alloc_op(
                    Instruction::FP32 | Instruction::ADD,
                    coord_plus_offset,
                    &[source, offset],
                );
                arena.insert_before(old_node, add_op);
                sources[coords_index + index] = coord_plus_offset;
            }
        }

        let new_tex = arena.alloc_texture_op(
            Instruction::TEXTURE_SAMPLE,
            ty,
            format,
            stripped_flags,
            set,
            binding,
            comp_index,
            &orig_dests,
            &sources,
        );
        arena.insert_before(old_node, new_tex);
        node = new_tex;
    }

    // `new_tex` already updated `asg_op` on every dest in `orig_dests`; `remove_node` safely
    // unlinks `old_node` and detaches its old source uses without disturbing the new defs.
    arena.remove_node(old_node);
    node
}

#[allow(clippy::too_many_arguments)]
fn insert_texture_base_size(
    arena: &mut IrArena,
    before: NodeId,
    ty: SamplerType,
    format: TextureFormat,
    flags: TextureFlags,
    set: i32,
    binding: i32,
    bindless_handle: Option<OperandId>,
    coords_count: usize,
) -> Vec<OperandId> {
    let mut tex_sizes = Vec::with_capacity(coords_count);
    for index in 0..coords_count {
        let sz = arena.local();
        let zero = arena.const_i32(0);
        let sources: Vec<OperandId> = match bindless_handle {
            Some(h) => vec![h, zero],
            None => vec![zero],
        };
        let q = arena.alloc_texture_op(
            Instruction::TEXTURE_QUERY_SIZE,
            ty,
            format,
            flags,
            set,
            binding,
            index as i32,
            &[sz],
            &sources,
        );
        arena.insert_before(before, q);
        tex_sizes.push(sz);
    }
    tex_sizes
}

#[allow(clippy::too_many_arguments)]
fn insert_texture_lod(
    arena: &mut IrArena,
    before: NodeId,
    ty: SamplerType,
    format: TextureFormat,
    flags: TextureFlags,
    set: i32,
    binding: i32,
    lod_sources: &[OperandId],
    bindless_handle: Option<OperandId>,
    coords_count: usize,
    stage: ShaderStage,
) -> Vec<OperandId> {
    let lod = if stage == ShaderStage::Fragment {
        let l = arena.local();
        let lod_op = arena.alloc_texture_op(
            Instruction::LOD,
            ty,
            format,
            flags,
            set,
            binding,
            0,
            &[l],
            lod_sources,
        );
        arena.insert_before(before, lod_op);
        l
    } else {
        arena.const_i32(0)
    };

    let mut tex_sizes = Vec::with_capacity(coords_count);
    for index in 0..coords_count {
        let sz = arena.local();
        let lod_i = generate_f2i(arena, before, lod);
        let sources: Vec<OperandId> = match bindless_handle {
            Some(h) => vec![h, lod_i],
            None => vec![lod_i],
        };
        let q = arena.alloc_texture_op(
            Instruction::TEXTURE_QUERY_SIZE,
            ty,
            format,
            flags,
            set,
            binding,
            index as i32,
            &[sz],
            &sources,
        );
        arena.insert_before(before, q);
        tex_sizes.push(sz);
    }
    tex_sizes
}

fn insert_snorm_normalization(
    arena: &mut IrArena,
    mut node: NodeId,
    resource_manager: &ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
) -> NodeId {
    let Some((flags, binding, dests)) = arena.op(node).and_then(|op| {
        op.texture
            .as_deref()
            .map(|m| (m.flags, m.binding, op.dests.clone()))
    }) else {
        return node;
    };

    if flags.contains(TextureFlags::BINDLESS) {
        return node;
    }

    let Some((cbuf_slot, handle)) =
        resource_manager.try_get_cbuf_slot_and_handle_for_texture(binding)
    else {
        return node;
    };

    let format = gpu_accessor.query_texture_format(handle, cbuf_slot);
    let max_positive: i32 = match format {
        TextureFormat::R8Snorm | TextureFormat::R8G8Snorm | TextureFormat::R8G8B8A8Snorm => {
            i32::from(i8::MAX)
        }
        TextureFormat::R16Snorm | TextureFormat::R16G16Snorm | TextureFormat::R16G16B16A16Snorm => {
            i32::from(i16::MAX)
        }
        _ => 0,
    };

    if max_positive == 0 {
        return node;
    }

    let scale = 1.0f32 / (max_positive as f32);

    for dest in dests {
        let uses = arena
            .operand(dest)
            .map(|o| o.use_ops.clone())
            .unwrap_or_default();

        let conv_dst = arena.local();
        let conv_op = arena.alloc_op(Instruction::CONVERT_S32_TO_FP32, conv_dst, &[dest]);
        let norm_dst = arena.local();
        let c_scale = arena.const_f32(scale);
        let norm_op = arena.alloc_op(
            Instruction::FP32 | Instruction::MULTIPLY,
            norm_dst,
            &[conv_dst, c_scale],
        );

        arena.insert_after(node, conv_op);
        node = conv_op;
        arena.insert_after(node, norm_op);
        node = norm_op;

        // Replace all prior Operation uses of `dest` with `norm_dst`.
        for use_node in uses {
            let matching_indices: Vec<usize> = match arena.op(use_node) {
                Some(op) => op
                    .sources
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, &src)| (src == dest).then_some(idx))
                    .collect(),
                None => Vec::new(),
            };
            for idx in matching_indices {
                arena.set_source(use_node, idx, norm_dst);
            }
        }
    }

    node
}

fn generate_i2f(arena: &mut IrArena, before: NodeId, value: OperandId) -> OperandId {
    let res = arena.local();
    let op = arena.alloc_op(Instruction::CONVERT_S32_TO_FP32, res, &[value]);
    arena.insert_before(before, op);
    res
}

fn generate_f2i(arena: &mut IrArena, before: NodeId, value: OperandId) -> OperandId {
    let res = arena.local();
    let op = arena.alloc_op(Instruction::CONVERT_FP32_TO_S32, res, &[value]);
    arena.insert_before(before, op);
    res
}

#[inline]
const fn is_image_instruction_with_scale(inst: Instruction) -> bool {
    inst.0 == Instruction::IMAGE_LOAD.0
}

#[inline]
const fn type_supports_scale(ty: SamplerType) -> bool {
    (ty.0 & SamplerType::MASK.0) == SamplerType::TEXTURE_2D.0
}
