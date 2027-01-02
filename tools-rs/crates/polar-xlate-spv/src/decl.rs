// SPDX-License-Identifier: MIT
//! SPIR-V resource, memory, buffer, sampler, image, and I/O declarations.
//!
//! Ported 1:1 from `CodeGen/Spirv/Declarations.cs` including all 10 `nxnative:` markers
//! (`NX-005`..`NX-014`).

use std::collections::{BTreeMap, BTreeSet};

use polar_xlate_ir::ast::{StructuredFunction, StructuredProgramInfo};
use polar_xlate_ir::{
    AggregateType, BufferDefinition, BufferLayout, IoDefinition, IoVariable, MemoryDefinition,
    MeshShaderInfo, PixelImap, SamplerType, SetBindingPair, ShaderStage, SharedSpillInfo,
    StorageKind, TargetApi, TextureDefinition, TextureFormat, TextureUsageFlags, XlateError,
    XlateResult,
};

use crate::ctx::{CodeGenContext, ImageDeclaration, SamplerDeclaration};
use crate::io_map;
use crate::writer::{
    BuiltIn, Capability, Decoration, Dim, ImageFormat, InstHandle, SpvOperand, StorageClass,
};

/// Polar `nxnative` (`NX-005`): starting location for LDTRAM per-vertex inputs
/// (`IoVariable::UserDefinedPerVertex`), past every regular attribute location (32).
pub const PER_VERTEX_LOCATION_BASE: i32 = 64;

/// `AccessQualifier.ReadWrite = 2` (`OpTypeImage` Sampled = 2 for storage images).
const IMAGE_SAMPLED_STORAGE: u32 = 2;

/// Declare function parameters for `function` (`Declarations.DeclareParameters`).
pub fn declare_parameters(
    context: &mut CodeGenContext<'_>,
    function: &StructuredFunction,
) -> XlateResult<()> {
    declare_param_slice(context, &function.in_arguments, 0)?;
    declare_param_slice(
        context,
        &function.out_arguments,
        function.in_arguments.len() as i32,
    )
}

fn declare_param_slice(
    context: &mut CodeGenContext<'_>,
    arg_types: &[AggregateType],
    mut arg_index: i32,
) -> XlateResult<()> {
    for &arg_type in arg_types {
        let spv_ty = context.get_type(arg_type, 1)?;
        let ptr_ty = context.module.type_pointer(StorageClass::Function, spv_ty);
        let spv_arg = context.module.function_parameter(ptr_ty);
        context.declare_argument(arg_index, spv_arg);
        arg_index += 1;
    }
    Ok(())
}

/// Declare all function-scope local variables (`Declarations.DeclareLocals`).
pub fn declare_locals(
    context: &mut CodeGenContext<'_>,
    function: &StructuredFunction,
) -> XlateResult<()> {
    for &local_id in &function.locals {
        let var_type = context
            .info
            .arena
            .operand(local_id)
            .map_or(AggregateType::S32, |o| o.var_type);
        let spv_ty = context.get_type(var_type, 1)?;
        let ptr_ty = context.module.type_pointer(StorageClass::Function, spv_ty);
        let spv_local = context
            .module
            .variable(ptr_ty, StorageClass::Function, None);
        context.module.add_local_variable(spv_local)?;
        context.declare_local(local_id, spv_local);
    }
    Ok(())
}

/// Declare all module-level resources, memories, samplers, images, I/O variables, and shared-spill
/// state (`Declarations.DeclareAll`).
pub fn declare_all(context: &mut CodeGenContext<'_>) -> XlateResult<()> {
    let cb_defs: Vec<BufferDefinition> = context
        .properties
        .constant_buffers
        .values()
        .cloned()
        .collect();
    let sb_defs: Vec<BufferDefinition> = context
        .properties
        .storage_buffers
        .values()
        .cloned()
        .collect();
    let local_mems: Vec<(i32, MemoryDefinition)> = context
        .properties
        .local_memories
        .iter()
        .map(|(&id, m)| (id, m.clone()))
        .collect();
    let shared_mems: Vec<(i32, MemoryDefinition)> = context
        .properties
        .shared_memories
        .iter()
        .map(|(&id, m)| (id, m.clone()))
        .collect();
    let textures: Vec<TextureDefinition> = context.properties.textures.values().cloned().collect();
    let images: Vec<TextureDefinition> = context.properties.images.values().cloned().collect();
    let shared_spill = context.properties.shared_spill;

    declare_buffers(context, &cb_defs, false)?;
    declare_buffers(context, &sb_defs, true)?;
    declare_memories(context, &local_mems, StorageClass::Private)?;
    declare_memories(context, &shared_mems, StorageClass::Workgroup)?;
    declare_samplers(context, &textures)?;
    declare_images(context, &images)?;
    declare_inputs_and_outputs(context, context.info)?;

    if let Some(spill) = shared_spill {
        declare_shared_spill(context, spill)?;
    }

    Ok(())
}

/// Polar `nxnative` (`NX-006`): declare the `Coherent` decoration, `WorkgroupId`/`NumWorkgroups`
/// inputs, and `Private` slice-base word for compute shared memory spilled to a storage buffer.
fn declare_shared_spill(
    context: &mut CodeGenContext<'_>,
    spill: SharedSpillInfo,
) -> XlateResult<()> {
    let sb_var = context
        .storage_buffers
        .get(&spill.binding)
        .copied()
        .ok_or_else(|| {
            XlateError::Internal(format!(
                "Shared spill storage buffer binding {} was not declared.",
                spill.binding
            ))
        })?;
    context.module.decorate(sb_var, Decoration::Coherent, &[]);

    let workgroup_id = IoDefinition::new(StorageKind::Input, IoVariable::CtaId, 0, 0);
    if !context.inputs.contains_key(&workgroup_id) {
        declare_input_or_output(context, workgroup_id, false, false, PixelImap::Unused, 0)?;
    }

    let t_u32 = context.type_u32();
    let t_uvec3 = context.module.type_vector(t_u32, 3);
    let ptr_in_uvec3 = context.module.type_pointer(StorageClass::Input, t_uvec3);
    let num_workgroups = context
        .module
        .variable(ptr_in_uvec3, StorageClass::Input, None);
    context.module.decorate(
        num_workgroups,
        Decoration::BuiltIn,
        &[SpvOperand::U32(BuiltIn::NumWorkgroups as u32)],
    );
    context.module.name(num_workgroups, "dm_num_workgroups");
    context.module.add_global_variable(num_workgroups)?;
    context.extra_interface.push(num_workgroups);

    let ptr_priv_u32 = context.module.type_pointer(StorageClass::Private, t_u32);
    let spill_base = context
        .module
        .variable(ptr_priv_u32, StorageClass::Private, None);
    context.module.name(spill_base, "dm_shared_spill_base");
    context.module.add_global_variable(spill_base)?;
    context.shared_spill_base = spill_base;
    Ok(())
}

/// Polar `nxnative` (`NX-007`): emit the start-of-`main` prologue computing this workgroup's slice
/// offset `(linear_workgroup_id % slices) * spill.words` into `context.shared_spill_base`.
pub fn generate_shared_spill_base(
    context: &mut CodeGenContext<'_>,
    spill: SharedSpillInfo,
) -> XlateResult<()> {
    let t_u32 = context.type_u32();
    let t_bool = context.type_bool();
    let t_uvec3 = context.module.type_vector(t_u32, 3);

    let wg_id_var = context
        .inputs
        .get(&IoDefinition::new(
            StorageKind::Input,
            IoVariable::CtaId,
            0,
            0,
        ))
        .copied()
        .ok_or_else(|| {
            XlateError::Internal("WorkgroupId input not declared for shared spill.".to_string())
        })?;
    let num_wg_var = context.extra_interface.first().copied().ok_or_else(|| {
        XlateError::Internal("NumWorkgroups input not declared for shared spill.".to_string())
    })?;
    let sb_var = context
        .storage_buffers
        .get(&spill.binding)
        .copied()
        .ok_or_else(|| {
            XlateError::Internal(format!(
                "Shared spill storage buffer binding {} not declared.",
                spill.binding
            ))
        })?;

    let id = context.module.load(t_uvec3, wg_id_var, None, &[]);
    let count = context.module.load(t_uvec3, num_wg_var, None, &[]);

    let id_z = context.module.composite_extract(t_u32, id, &[2]);
    let id_y = context.module.composite_extract(t_u32, id, &[1]);
    let id_x = context.module.composite_extract(t_u32, id, &[0]);
    let cnt_y = context.module.composite_extract(t_u32, count, &[1]);
    let cnt_x = context.module.composite_extract(t_u32, count, &[0]);

    let mul_zy = context.module.i_mul(t_u32, id_z, cnt_y);
    let add_y = context.module.i_add(t_u32, mul_zy, id_y);
    let mul_x = context.module.i_mul(t_u32, add_y, cnt_x);
    let linear = context.module.i_add(t_u32, mul_x, id_x);

    let words = context.module.constant_i32(t_u32, spill.words);
    let arr_len = context.module.array_length(t_u32, sb_var, 0);
    let slices_raw = context.module.u_div(t_u32, arr_len, words);
    let one = context.module.constant_i32(t_u32, 1);

    // Guard against a buffer smaller than one slice so `UMod` never divides by 0.
    let under_one = context.module.u_less_than(t_bool, slices_raw, one);
    let slices = context.module.select(t_u32, under_one, one, slices_raw);

    let slice_idx = context.module.u_mod(t_u32, linear, slices);
    let base = context.module.i_mul(t_u32, slice_idx, words);
    context
        .module
        .store(context.shared_spill_base, base, None, &[]);
    Ok(())
}

/// Polar `nxnative`: Switch 2 task/mesh payload memory lives in `TaskPayloadWorkgroupEXT`
/// (`Declarations.SharedStorageClass`).
#[inline]
pub fn shared_storage_class(storage: StorageClass, memory: &MemoryDefinition) -> StorageClass {
    if storage == StorageClass::Workgroup && memory.name == MeshShaderInfo::PAYLOAD_NAME {
        StorageClass::TaskPayloadWorkgroupEXT
    } else {
        storage
    }
}

fn declare_memories(
    context: &mut CodeGenContext<'_>,
    memories: &[(i32, MemoryDefinition)],
    storage: StorageClass,
) -> XlateResult<()> {
    let spill_mem_id = context.properties.shared_spill.map(|s| s.memory_id);

    for (id, memory) in memories {
        // nxnative (NX-008): spilled shared memory lives in the spill storage buffer instead.
        if storage == StorageClass::Workgroup && spill_mem_id == Some(*id) {
            continue;
        }

        let memory_storage = shared_storage_class(storage, memory);

        // nxnative (NX-009): allocate an independent OpTypeArray ID so Workgroup/Private memory
        // never reuses a Uniform/StorageBuffer array type carrying `ArrayStride 16`
        // (Vulkan VUID-StandaloneSpirv-None-10684: Orbitals, 24 compute shaders).
        let spv_type = if memory.ty.intersects(AggregateType::ARRAY) && memory.array_length > 0 {
            let elem_ty = context.get_type(memory.ty.difference(AggregateType::ARRAY), 1)?;
            let t_u32 = context.type_u32();
            let len_const = context.module.constant_i32(t_u32, memory.array_length);
            context.module.type_array(elem_ty, len_const, true)
        } else {
            context.get_type(memory.ty, memory.array_length)?
        };

        let ptr_ty = context.module.type_pointer(memory_storage, spv_type);
        let init = if memory.zero_init {
            Some(context.module.constant_null(spv_type))
        } else {
            None
        };
        let var = context.module.variable(ptr_ty, memory_storage, init);
        context.module.add_global_variable(var)?;

        if storage == StorageClass::Private {
            context.local_memories.insert(*id, var);
        } else {
            context.shared_memories.insert(*id, var);
        }
    }

    Ok(())
}

fn declare_buffers(
    context: &mut CodeGenContext<'_>,
    buffers: &[BufferDefinition],
    is_buffer: bool,
) -> XlateResult<()> {
    let mut decorated_types = BTreeSet::new();

    for buffer in buffers {
        let set_index = if context.target_api == TargetApi::Vulkan {
            buffer.set
        } else {
            0
        };
        let alignment = if buffer.layout == BufferLayout::Std140 {
            16
        } else {
            4
        };
        let alignment_mask = alignment - 1;
        let mut offset = 0usize;

        let fields = &buffer.ty.fields;
        let mut field_types = Vec::with_capacity(fields.len());
        let mut field_offsets = Vec::with_capacity(fields.len());

        for field in fields {
            let field_size = (field.ty.size_in_bytes() + alignment_mask) & !alignment_mask;
            let spv_field_ty = context.get_type(field.ty, field.array_length as i32)?;

            field_types.push(spv_field_ty);
            field_offsets.push(offset);

            if field.ty.intersects(AggregateType::ARRAY) {
                if decorated_types.insert(spv_field_ty) {
                    context.module.decorate(
                        spv_field_ty,
                        Decoration::ArrayStride,
                        &[SpvOperand::U32(field_size as u32)],
                    );
                }
                offset += field_size * field.array_length;
            } else {
                offset += field_size;
            }
        }

        let struct_type = context.module.type_struct(false, &field_types);

        if decorated_types.insert(struct_type) {
            let block_dec =
                if is_buffer && context.buffer_storage_class(true) == StorageClass::Uniform {
                    Decoration::BufferBlock
                } else {
                    Decoration::Block
                };
            context.module.decorate(struct_type, block_dec, &[]);

            for (field_index, &field_offset) in field_offsets.iter().enumerate() {
                context.module.member_decorate(
                    struct_type,
                    field_index as u32,
                    Decoration::Offset,
                    &[SpvOperand::U32(field_offset as u32)],
                );
            }
        }

        let storage_class = context.buffer_storage_class(is_buffer);
        let ptr_type = context.module.type_pointer(storage_class, struct_type);
        let var = context.module.variable(ptr_type, storage_class, None);

        context.module.name(var, &buffer.name);
        context.module.decorate(
            var,
            Decoration::DescriptorSet,
            &[SpvOperand::U32(set_index as u32)],
        );
        context.module.decorate(
            var,
            Decoration::Binding,
            &[SpvOperand::U32(buffer.binding as u32)],
        );
        context.module.add_global_variable(var)?;

        if is_buffer {
            context.storage_buffers.insert(buffer.binding, var);
        } else {
            context.constant_buffers.insert(buffer.binding, var);
        }
    }

    Ok(())
}

fn declare_samplers(
    context: &mut CodeGenContext<'_>,
    samplers: &[TextureDefinition],
) -> XlateResult<()> {
    for sampler in samplers {
        let set_index = if context.target_api == TargetApi::Vulkan {
            sampler.set
        } else {
            0
        };

        let (image_type, sampled_image_type) = if sampler.ty != SamplerType::NONE {
            let dim = get_dim(sampler.ty)?;
            let t_fp32 = context.type_fp32();
            let img_ty = context.module.type_image(
                t_fp32,
                dim,
                u32::from(sampler.ty.intersects(SamplerType::SHADOW)),
                sampler.ty.intersects(SamplerType::ARRAY),
                sampler.ty.intersects(SamplerType::MULTISAMPLE),
                1,
                ImageFormat::Unknown,
            );
            let sampled_ty = context.module.type_sampled_image(img_ty);
            (img_ty, sampled_ty)
        } else {
            let s = context.module.type_sampler();
            (s, s)
        };

        let sampled_or_separate_ty = if sampler.separate {
            image_type
        } else {
            sampled_image_type
        };
        let ptr_ty = context
            .module
            .type_pointer(StorageClass::UniformConstant, sampled_or_separate_ty);

        let array_ptr_ty = if sampler.array_length == 0 {
            let arr_ty = context
                .module
                .type_runtime_array(sampled_or_separate_ty, false);
            context
                .module
                .type_pointer(StorageClass::UniformConstant, arr_ty)
        } else if sampler.array_length != 1 {
            let t_u32 = context.type_u32();
            let len_c = context.module.constant_i32(t_u32, sampler.array_length);
            let arr_ty = context
                .module
                .type_array(sampled_or_separate_ty, len_c, false);
            context
                .module
                .type_pointer(StorageClass::UniformConstant, arr_ty)
        } else {
            ptr_ty
        };

        let var = context
            .module
            .variable(array_ptr_ty, StorageClass::UniformConstant, None);

        let pair = SetBindingPair::new(sampler.set, sampler.binding);
        context.samplers.insert(
            pair,
            SamplerDeclaration::new(
                image_type,
                sampled_image_type,
                ptr_ty,
                var,
                sampler.array_length != 1,
                sampler.array_length > 1
                    && sampler.array_length <= SamplerDeclaration::SHADER_INDEXED_MAX_LENGTH,
            ),
        );
        context.samplers_types.insert(pair, sampler.ty);

        context.module.name(var, &sampler.name);
        context.module.decorate(
            var,
            Decoration::DescriptorSet,
            &[SpvOperand::U32(set_index as u32)],
        );
        context.module.decorate(
            var,
            Decoration::Binding,
            &[SpvOperand::U32(sampler.binding as u32)],
        );
        context.module.add_global_variable(var)?;
    }

    Ok(())
}

fn declare_images(
    context: &mut CodeGenContext<'_>,
    images: &[TextureDefinition],
) -> XlateResult<()> {
    let mut extended_formats = false;

    for image in images {
        let set_index = if context.target_api == TargetApi::Vulkan {
            image.set
        } else {
            0
        };
        let dim = get_dim(image.ty)?;

        // nxnative (NX-010): the rg32ui image of a 64-bit image atomic is an extended storage
        // format in SPIR-V (PR #1801).
        if context.host_capabilities.metal_image_atomics
            && image.format == TextureFormat::R32G32Uint
            && !extended_formats
        {
            extended_formats = true;
            context
                .module
                .add_capability(Capability::StorageImageExtendedFormats);
        }

        let comp_ty = context.get_type(image.format.component_type(), 1)?;
        let image_type = context.module.type_image(
            comp_ty,
            dim,
            u32::from(image.ty.intersects(SamplerType::SHADOW)),
            image.ty.intersects(SamplerType::ARRAY),
            image.ty.intersects(SamplerType::MULTISAMPLE),
            IMAGE_SAMPLED_STORAGE,
            get_image_format(image.format),
        );

        let ptr_ty = context
            .module
            .type_pointer(StorageClass::UniformConstant, image_type);
        let array_ptr_ty = if image.array_length == 0 {
            let arr_ty = context.module.type_runtime_array(image_type, false);
            context
                .module
                .type_pointer(StorageClass::UniformConstant, arr_ty)
        } else if image.array_length != 1 {
            let t_u32 = context.type_u32();
            let len_c = context.module.constant_i32(t_u32, image.array_length);
            let arr_ty = context.module.type_array(image_type, len_c, false);
            context
                .module
                .type_pointer(StorageClass::UniformConstant, arr_ty)
        } else {
            ptr_ty
        };

        let var = context
            .module
            .variable(array_ptr_ty, StorageClass::UniformConstant, None);

        context.images.insert(
            SetBindingPair::new(image.set, image.binding),
            ImageDeclaration::new(image_type, ptr_ty, var, image.array_length != 1),
        );

        context.module.name(var, &image.name);
        context.module.decorate(
            var,
            Decoration::DescriptorSet,
            &[SpvOperand::U32(set_index as u32)],
        );
        context.module.decorate(
            var,
            Decoration::Binding,
            &[SpvOperand::U32(image.binding as u32)],
        );

        if image.flags.intersects(TextureUsageFlags::IMAGE_COHERENT) {
            context.module.decorate(var, Decoration::Coherent, &[]);
        }

        context.module.add_global_variable(var)?;
    }

    Ok(())
}

pub fn get_dim(ty: SamplerType) -> XlateResult<Dim> {
    match ty.intersection(SamplerType::MASK) {
        SamplerType::TEXTURE_1D => Ok(Dim::Dim1D),
        SamplerType::TEXTURE_2D => Ok(Dim::Dim2D),
        SamplerType::TEXTURE_3D => Ok(Dim::Dim3D),
        SamplerType::TEXTURE_CUBE => Ok(Dim::Cube),
        SamplerType::TEXTURE_BUFFER => Ok(Dim::Buffer),
        other => Err(XlateError::InvalidInput(format!(
            "Invalid sampler type \"{other:?}\"."
        ))),
    }
}

pub const fn get_image_format(format: TextureFormat) -> ImageFormat {
    match format {
        TextureFormat::Unknown => ImageFormat::Unknown,
        TextureFormat::R8Unorm => ImageFormat::R8,
        TextureFormat::R8Snorm => ImageFormat::R8Snorm,
        TextureFormat::R8Uint => ImageFormat::R8ui,
        TextureFormat::R8Sint => ImageFormat::R8i,
        TextureFormat::R16Float => ImageFormat::R16f,
        TextureFormat::R16Unorm => ImageFormat::R16,
        TextureFormat::R16Snorm => ImageFormat::R16Snorm,
        TextureFormat::R16Uint => ImageFormat::R16ui,
        TextureFormat::R16Sint => ImageFormat::R16i,
        TextureFormat::R32Float => ImageFormat::R32f,
        TextureFormat::R32Uint => ImageFormat::R32ui,
        TextureFormat::R32Sint => ImageFormat::R32i,
        TextureFormat::R8G8Unorm => ImageFormat::Rg8,
        TextureFormat::R8G8Snorm => ImageFormat::Rg8Snorm,
        TextureFormat::R8G8Uint => ImageFormat::Rg8ui,
        TextureFormat::R8G8Sint => ImageFormat::Rg8i,
        TextureFormat::R16G16Float => ImageFormat::Rg16f,
        TextureFormat::R16G16Unorm => ImageFormat::Rg16,
        TextureFormat::R16G16Snorm => ImageFormat::Rg16Snorm,
        TextureFormat::R16G16Uint => ImageFormat::Rg16ui,
        TextureFormat::R16G16Sint => ImageFormat::Rg16i,
        TextureFormat::R32G32Float => ImageFormat::Rg32f,
        TextureFormat::R32G32Uint => ImageFormat::Rg32ui,
        TextureFormat::R32G32Sint => ImageFormat::Rg32i,
        TextureFormat::R8G8B8A8Unorm => ImageFormat::Rgba8,
        TextureFormat::R8G8B8A8Snorm => ImageFormat::Rgba8Snorm,
        TextureFormat::R8G8B8A8Uint => ImageFormat::Rgba8ui,
        TextureFormat::R8G8B8A8Sint => ImageFormat::Rgba8i,
        TextureFormat::R16G16B16A16Float => ImageFormat::Rgba16f,
        TextureFormat::R16G16B16A16Unorm => ImageFormat::Rgba16,
        TextureFormat::R16G16B16A16Snorm => ImageFormat::Rgba16Snorm,
        TextureFormat::R16G16B16A16Uint => ImageFormat::Rgba16ui,
        TextureFormat::R16G16B16A16Sint => ImageFormat::Rgba16i,
        TextureFormat::R32G32B32A32Float => ImageFormat::Rgba32f,
        TextureFormat::R32G32B32A32Uint => ImageFormat::Rgba32ui,
        TextureFormat::R32G32B32A32Sint => ImageFormat::Rgba32i,
        TextureFormat::R10G10B10A2Unorm => ImageFormat::Rgb10A2,
        TextureFormat::R10G10B10A2Uint => ImageFormat::Rgb10a2ui,
        TextureFormat::R11G11B10Float => ImageFormat::R11fG11fB10f,
    }
}

fn declare_inputs_and_outputs(
    context: &mut CodeGenContext<'_>,
    info: &StructuredProgramInfo,
) -> XlateResult<()> {
    let mut first_location = i32::MAX;

    if context.definitions.stage == ShaderStage::Fragment && context.definitions.dual_source_blend()
    {
        for io_def in &info.io_definitions {
            if io_def.io_variable == IoVariable::FragmentOutputColor
                && io_def.location < first_location
            {
                first_location = io_def.location;
            }
        }
    }

    let io_defs: Vec<IoDefinition> = info.io_definitions.iter().copied().collect();

    for io_def in io_defs {
        let mut iq = PixelImap::Unused;

        if context.definitions.stage == ShaderStage::Fragment {
            let io_var = io_def.io_variable;
            if io_var == IoVariable::UserDefined {
                iq = context
                    .definitions
                    .imap_types
                    .get(io_def.location as usize)
                    .copied()
                    .unwrap_or_default()
                    .first_used_type();
            } else if io_var == IoVariable::UserDefinedPerVertex {
                // nxnative (NX-011): a vertex's own word, not interpolated (LDTRAM).
                iq = PixelImap::Constant;
            } else if let Some((_, var_ty)) = io_map::get_spirv_built_in(io_var) {
                let elem_ty = var_ty.intersection(AggregateType::ELEMENT_TYPE_MASK);
                if matches!(elem_ty, AggregateType::S32 | AggregateType::U32) {
                    iq = PixelImap::Constant;
                }
            }
        } else if io_map::is_per_vertex_built_in(io_def.io_variable) {
            continue;
        }

        let is_output = io_def.storage_kind.is_output();
        let is_per_patch = io_def.storage_kind.is_per_patch();
        declare_input_or_output(context, io_def, is_output, is_per_patch, iq, first_location)?;
    }

    declare_per_vertex_block(context)
}

fn declare_per_vertex_block(context: &mut CodeGenContext<'_>) -> XlateResult<()> {
    let stage = context.definitions.stage;
    if !stage.is_vtg() {
        return Ok(());
    }

    if stage != ShaderStage::Vertex {
        let in_struct_ty = create_per_vertex_struct_type(context)?;
        let array_size = if stage == ShaderStage::Geometry {
            context.definitions.input_topology().input_vertex_count()
        } else {
            32
        };
        let t_u32 = context.type_u32();
        let len_c = context.module.constant_i32(t_u32, array_size);
        let in_arr_ty = context.module.type_array(in_struct_ty, len_c, false);
        let in_ptr_ty = context.module.type_pointer(StorageClass::Input, in_arr_ty);
        let in_var = context
            .module
            .variable(in_ptr_ty, StorageClass::Input, None);

        context.module.name(in_var, "gl_in");
        context.module.add_global_variable(in_var)?;
        context.inputs.insert(
            IoDefinition::new(StorageKind::Input, IoVariable::Position, 0, 0),
            in_var,
        );

        if stage == ShaderStage::Geometry
            && context.definitions.gp_passthrough
            && context
                .host_capabilities
                .supports_geometry_shader_passthrough
        {
            for member in 0..4u32 {
                context.module.member_decorate(
                    in_struct_ty,
                    member,
                    Decoration::PassthroughNV,
                    &[],
                );
            }
        }
    }

    let out_struct_ty = create_per_vertex_struct_type(context)?;

    for (io_var, field_index) in [
        (IoVariable::Position, 0u32),
        (IoVariable::PointSize, 1u32),
        (IoVariable::ClipDistance, 2u32),
    ] {
        if let Some(tfo) = context
            .definitions
            .try_get_transform_feedback_output(io_var, 0, 0)
        {
            context.module.member_decorate(
                out_struct_ty,
                field_index,
                Decoration::XfbBuffer,
                &[SpvOperand::U32(tfo.buffer as u32)],
            );
            context.module.member_decorate(
                out_struct_ty,
                field_index,
                Decoration::XfbStride,
                &[SpvOperand::U32(tfo.stride as u32)],
            );
            context.module.member_decorate(
                out_struct_ty,
                field_index,
                Decoration::Offset,
                &[SpvOperand::U32(tfo.offset as u32)],
            );
        }
    }

    let out_ty = if stage == ShaderStage::TessellationControl {
        let t_u32 = context.type_u32();
        let len_c = context
            .module
            .constant_i32(t_u32, context.definitions.threads_per_input_primitive);
        context.module.type_array(out_struct_ty, len_c, false)
    } else {
        out_struct_ty
    };

    let out_ptr_ty = context.module.type_pointer(StorageClass::Output, out_ty);
    let out_var = context
        .module
        .variable(out_ptr_ty, StorageClass::Output, None);
    context.module.add_global_variable(out_var)?;
    context.outputs.insert(
        IoDefinition::new(StorageKind::Output, IoVariable::Position, 0, 0),
        out_var,
    );

    Ok(())
}

fn create_per_vertex_struct_type(context: &mut CodeGenContext<'_>) -> XlateResult<InstHandle> {
    let t_f32 = context.type_fp32();
    let t_vec4 = context.module.type_vector(t_f32, 4);
    let t_u32 = context.type_u32();
    let c8 = context.module.constant_i32(t_u32, 8);
    let c1 = context.module.constant_i32(t_u32, 1);
    let arr8 = context.module.type_array(t_f32, c8, false);
    let arr1 = context.module.type_array(t_f32, c1, false);

    let per_vertex = context
        .module
        .type_struct(true, &[t_vec4, t_f32, arr8, arr1]);

    context.module.name(per_vertex, "gl_PerVertex");
    context.module.member_name(per_vertex, 0, "gl_Position");
    context.module.member_name(per_vertex, 1, "gl_PointSize");
    context.module.member_name(per_vertex, 2, "gl_ClipDistance");
    context.module.member_name(per_vertex, 3, "gl_CullDistance");

    context.module.decorate(per_vertex, Decoration::Block, &[]);
    if context.host_capabilities.reduced_precision {
        context
            .module
            .member_decorate(per_vertex, 0, Decoration::Invariant, &[]);
    }

    context.module.member_decorate(
        per_vertex,
        0,
        Decoration::BuiltIn,
        &[SpvOperand::U32(BuiltIn::Position as u32)],
    );
    context.module.member_decorate(
        per_vertex,
        1,
        Decoration::BuiltIn,
        &[SpvOperand::U32(BuiltIn::PointSize as u32)],
    );
    context.module.member_decorate(
        per_vertex,
        2,
        Decoration::BuiltIn,
        &[SpvOperand::U32(BuiltIn::ClipDistance as u32)],
    );
    context.module.member_decorate(
        per_vertex,
        3,
        Decoration::BuiltIn,
        &[SpvOperand::U32(BuiltIn::CullDistance as u32)],
    );

    Ok(per_vertex)
}

fn declare_input_or_output(
    context: &mut CodeGenContext<'_>,
    io_def: IoDefinition,
    is_output: bool,
    is_per_patch: bool,
    iq: PixelImap,
    first_location: i32,
) -> XlateResult<()> {
    let io_var = io_def.io_variable;
    let storage_class = if is_output {
        StorageClass::Output
    } else {
        StorageClass::Input
    };

    let (is_built_in, built_in, mut var_type) = match io_var {
        IoVariable::UserDefined => (
            false,
            BuiltIn::Position,
            context
                .definitions
                .get_user_defined_type(io_def.location as usize, is_output),
        ),
        // nxnative (NX-012): LDTRAM's inputs, the words of a vec4 (an attribute's four words are untyped).
        IoVariable::UserDefinedPerVertex => (
            false,
            BuiltIn::Position,
            AggregateType::VECTOR4 | AggregateType::FP32,
        ),
        IoVariable::FragmentOutputColor => (
            false,
            BuiltIn::Position,
            context
                .definitions
                .get_fragment_output_color_type(io_def.location as usize),
        ),
        _ => {
            let Some((bi, ty)) = io_map::get_spirv_built_in(io_var) else {
                return Err(XlateError::Internal(format!(
                    "Unknown I/O variable {io_var:?}."
                )));
            };
            (true, bi, ty)
        }
    };

    let has_component = context
        .definitions
        .has_per_location_input_or_output_component(
            io_var,
            io_def.location,
            io_def.component,
            is_output,
        );

    if has_component {
        var_type &= AggregateType::ELEMENT_TYPE_MASK;
    } else if io_var == IoVariable::UserDefined
        && context
            .definitions
            .has_transform_feedback_outputs(is_output)
    {
        var_type &= AggregateType::ELEMENT_TYPE_MASK;
        let vec_flag = match context
            .definitions
            .get_transform_feedback_output_components(io_def.location, io_def.component)
        {
            2 => AggregateType::VECTOR2,
            3 => AggregateType::VECTOR3,
            4 => AggregateType::VECTOR4,
            _ => AggregateType::INVALID,
        };
        var_type |= vec_flag;
    }

    if context.definitions.stage == ShaderStage::Fragment
        && !is_output
        && !is_per_patch
        && io_var == IoVariable::UserDefined
        && context.definitions.ia_indexing
        && !has_component
        && io_def.location == 0
    {
        return declare_split_indexed_fragment_inputs(context, var_type);
    }

    let mut spv_type =
        context.get_type(var_type, io_map::get_spirv_built_in_array_length(io_var))?;
    let mut built_in_passthrough = false;

    if !is_per_patch && io_map::is_per_vertex(io_var, context.definitions.stage, is_output) {
        let array_size = if context.definitions.stage == ShaderStage::Geometry {
            context.definitions.input_topology().input_vertex_count()
        } else {
            32
        };
        let t_u32 = context.type_u32();
        let len_c = context.module.constant_i32(t_u32, array_size);
        spv_type = context.module.type_array(spv_type, len_c, false);

        if context.definitions.gp_passthrough
            && context
                .host_capabilities
                .supports_geometry_shader_passthrough
        {
            built_in_passthrough = true;
        }
    }

    if context.definitions.stage == ShaderStage::TessellationControl && is_output && !is_per_patch {
        let t_u32 = context.type_u32();
        let len_c = context
            .module
            .constant_i32(t_u32, context.definitions.threads_per_input_primitive);
        spv_type = context.module.type_array(spv_type, len_c, false);
    }

    let spv_ptr_type = context.module.type_pointer(storage_class, spv_type);
    let spv_var = context.module.variable(spv_ptr_type, storage_class, None);

    if built_in_passthrough {
        context
            .module
            .decorate(spv_var, Decoration::PassthroughNV, &[]);
    }

    if is_built_in {
        if is_per_patch {
            context.module.decorate(spv_var, Decoration::Patch, &[]);
        }
        if context.host_capabilities.reduced_precision && io_var == IoVariable::Position {
            context.module.decorate(spv_var, Decoration::Invariant, &[]);
        }
        context.module.decorate(
            spv_var,
            Decoration::BuiltIn,
            &[SpvOperand::U32(built_in as u32)],
        );
    } else if is_per_patch {
        context.module.decorate(spv_var, Decoration::Patch, &[]);
        if io_var == IoVariable::UserDefined {
            let loc = context
                .attribute_usage
                .get_per_patch_attribute_location(io_def.location);
            context.module.decorate(
                spv_var,
                Decoration::Location,
                &[SpvOperand::U32(loc as u32)],
            );
        }
    } else if io_var == IoVariable::UserDefined {
        context.module.decorate(
            spv_var,
            Decoration::Location,
            &[SpvOperand::U32(io_def.location as u32)],
        );

        if has_component {
            context.module.decorate(
                spv_var,
                Decoration::Component,
                &[SpvOperand::U32(io_def.component as u32)],
            );
        }

        let passthrough_mask = context.attribute_usage.passthrough_attributes as u32;
        if !is_output
            && !is_per_patch
            && (io_def.location as u32) < 32
            && (passthrough_mask & (1u32 << (io_def.location as u32))) != 0
            && context
                .host_capabilities
                .supports_geometry_shader_passthrough
        {
            context
                .module
                .decorate(spv_var, Decoration::PassthroughNV, &[]);
        }
    } else if io_var == IoVariable::UserDefinedPerVertex {
        // nxnative (NX-013): one input per triangle vertex at locations past regular attributes,
        // named `dm_pv<loc>_<vertex>` for `dmsh_rewrite.per_vertex`.
        let loc = PER_VERTEX_LOCATION_BASE + io_def.location;
        context.module.decorate(
            spv_var,
            Decoration::Location,
            &[SpvOperand::U32(loc as u32)],
        );
        context.module.name(
            spv_var,
            &format!("dm_pv{}_{}", io_def.location / 3, io_def.location % 3),
        );
    } else if io_var == IoVariable::FragmentOutputColor {
        let loc = io_def.location;
        if context.definitions.stage == ShaderStage::Fragment
            && context.definitions.dual_source_blend()
        {
            let index = loc.wrapping_sub(first_location);
            if (index as u32) < 2 {
                context.module.decorate(
                    spv_var,
                    Decoration::Location,
                    &[SpvOperand::U32(first_location as u32)],
                );
                context.module.decorate(
                    spv_var,
                    Decoration::Index,
                    &[SpvOperand::U32(index as u32)],
                );
            } else {
                context.module.decorate(
                    spv_var,
                    Decoration::Location,
                    &[SpvOperand::U32(loc as u32)],
                );
            }
        } else {
            context.module.decorate(
                spv_var,
                Decoration::Location,
                &[SpvOperand::U32(loc as u32)],
            );
        }
    }

    if !is_output {
        match iq {
            PixelImap::Constant => {
                context.module.decorate(spv_var, Decoration::Flat, &[]);
            }
            PixelImap::ScreenLinear => {
                context
                    .module
                    .decorate(spv_var, Decoration::NoPerspective, &[]);
            }
            PixelImap::Unused | PixelImap::Perspective => {}
        }
    } else if let Some(tfo) = context.definitions.try_get_transform_feedback_output(
        io_var,
        io_def.location,
        io_def.component,
    ) {
        context.module.decorate(
            spv_var,
            Decoration::XfbBuffer,
            &[SpvOperand::U32(tfo.buffer as u32)],
        );
        context.module.decorate(
            spv_var,
            Decoration::XfbStride,
            &[SpvOperand::U32(tfo.stride as u32)],
        );
        context.module.decorate(
            spv_var,
            Decoration::Offset,
            &[SpvOperand::U32(tfo.offset as u32)],
        );
    }

    context.module.add_global_variable(spv_var)?;

    let dict: &mut BTreeMap<IoDefinition, InstHandle> = if is_per_patch {
        if is_output {
            &mut context.outputs_per_patch
        } else {
            &mut context.inputs_per_patch
        }
    } else if is_output {
        &mut context.outputs
    } else {
        &mut context.inputs
    };
    dict.insert(io_def, spv_var);

    Ok(())
}

/// Polar `nxnative` (`NX-014`): always declare indexed fragment inputs as per-location `Input`
/// vec4 variables carrying their SPH interpolation qualifiers, with no `vec4[16]` array or
/// 256-byte thread-stack alloca.
fn declare_split_indexed_fragment_inputs(
    context: &mut CodeGenContext<'_>,
    var_type: AggregateType,
) -> XlateResult<()> {
    let count = io_map::get_spirv_built_in_array_length(IoVariable::UserDefined) as usize;
    let elem_type = context.get_type(var_type.difference(AggregateType::ARRAY), 1)?;
    let elem_ptr_type = context.module.type_pointer(StorageClass::Input, elem_type);
    let mut split_inputs = Vec::with_capacity(count);

    for i in 0..count {
        let imap = context
            .definitions
            .imap_types
            .get(i)
            .copied()
            .unwrap_or_default();
        let mode = imap.first_used_type();

        if mode != PixelImap::Unused
            && ((imap.x != PixelImap::Unused && imap.x != mode)
                || (imap.y != PixelImap::Unused && imap.y != mode)
                || (imap.z != PixelImap::Unused && imap.z != mode)
                || (imap.w != PixelImap::Unused && imap.w != mode))
        {
            context.logger.log(&format!(
                "Indexed fragment input location {i} has mixed component interpolation modes ({:?}, {:?}, {:?}, {:?}); using {:?}.",
                imap.x, imap.y, imap.z, imap.w, mode
            ));
        }

        let elem_var = context
            .module
            .variable(elem_ptr_type, StorageClass::Input, None);
        context
            .module
            .decorate(elem_var, Decoration::Location, &[SpvOperand::U32(i as u32)]);

        match mode {
            PixelImap::Constant => {
                context.module.decorate(elem_var, Decoration::Flat, &[]);
            }
            PixelImap::ScreenLinear => {
                context
                    .module
                    .decorate(elem_var, Decoration::NoPerspective, &[]);
            }
            PixelImap::Unused | PixelImap::Perspective => {}
        }

        context.module.add_global_variable(elem_var)?;
        split_inputs.push(elem_var);
    }

    context.indexed_fragment_inputs = split_inputs;
    context.indexed_fragment_input_elem_type = elem_type;
    context.indexed_fragment_input_scalar_type =
        var_type.intersection(AggregateType::ELEMENT_TYPE_MASK);
    Ok(())
}

#[cfg(test)]
#[path = "decl_tests.rs"]
mod tests;
