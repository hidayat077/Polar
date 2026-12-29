// SPDX-License-Identifier: MIT
//! SPIR-V built-in I/O mapping and stage-to-ExecutionModel conversion.
//!
//! Ported 1:1 from `CodeGen/Spirv/IoMap.cs` and `CodeGen/Spirv/EnumConversion.cs`.

use polar_xlate_ir::{
    AggregateType, IoVariable, ShaderStage, StorageKind, XlateError, XlateResult,
};

use crate::writer::{BuiltIn, ExecutionModel};

/// At least 16 attributes are guaranteed by the Vulkan/SPIR-V specification (`IoMap.MaxAttributes`).
pub const MAX_ATTRIBUTES: i32 = 16;

/// Convert a [`ShaderStage`] into its SPIR-V [`ExecutionModel`] (`EnumConversion.Convert`).
#[inline]
pub const fn stage_to_execution_model(stage: ShaderStage) -> ExecutionModel {
    match stage {
        ShaderStage::Compute => ExecutionModel::GLCompute,
        ShaderStage::Vertex => ExecutionModel::Vertex,
        ShaderStage::TessellationControl => ExecutionModel::TessellationControl,
        ShaderStage::TessellationEvaluation => ExecutionModel::TessellationEvaluation,
        ShaderStage::Geometry => ExecutionModel::Geometry,
        ShaderStage::Fragment => ExecutionModel::Fragment,
    }
}

/// Map an IR [`IoVariable`] to its SPIR-V [`BuiltIn`] decoration and [`AggregateType`]
/// (`IoMap.GetSpirvBuiltIn`). Returns `None` for non-builtin / invalid variables.
pub const fn get_spirv_built_in(io_variable: IoVariable) -> Option<(BuiltIn, AggregateType)> {
    use AggregateType as T;
    let vec2_f32 = T::from_bits(T::VECTOR2.bits() | T::FP32.bits());
    let vec3_f32 = T::from_bits(T::VECTOR3.bits() | T::FP32.bits());
    let vec4_f32 = T::from_bits(T::VECTOR4.bits() | T::FP32.bits());
    let vec3_u32 = T::from_bits(T::VECTOR3.bits() | T::U32.bits());
    let vec4_u32 = T::from_bits(T::VECTOR4.bits() | T::U32.bits());
    let arr_f32 = T::from_bits(T::ARRAY.bits() | T::FP32.bits());
    let arr_s32 = T::from_bits(T::ARRAY.bits() | T::S32.bits());

    match io_variable {
        IoVariable::BaryCoord => Some((BuiltIn::BaryCoordKHR, vec3_f32)),
        IoVariable::BaryCoordNoPersp => Some((BuiltIn::BaryCoordNoPerspKHR, vec3_f32)),
        IoVariable::BaseInstance => Some((BuiltIn::BaseInstance, T::S32)),
        IoVariable::BaseVertex => Some((BuiltIn::BaseVertex, T::S32)),
        IoVariable::ClipDistance => Some((BuiltIn::ClipDistance, arr_f32)),
        IoVariable::CtaId => Some((BuiltIn::WorkgroupId, vec3_u32)),
        IoVariable::DrawIndex => Some((BuiltIn::DrawIndex, T::S32)),
        IoVariable::FragmentCoord => Some((BuiltIn::FragCoord, vec4_f32)),
        IoVariable::FragmentOutputDepth => Some((BuiltIn::FragDepth, T::FP32)),
        IoVariable::FrontFacing => Some((BuiltIn::FrontFacing, T::BOOL)),
        IoVariable::HelperInvocation => Some((BuiltIn::HelperInvocation, T::BOOL)),
        IoVariable::GlobalId => Some((BuiltIn::GlobalInvocationId, vec3_u32)),
        IoVariable::InstanceId => Some((BuiltIn::InstanceId, T::S32)),
        IoVariable::InstanceIndex => Some((BuiltIn::InstanceIndex, T::S32)),
        IoVariable::InvocationId => Some((BuiltIn::InvocationId, T::S32)),
        IoVariable::Layer => Some((BuiltIn::Layer, T::S32)),
        IoVariable::PatchVertices => Some((BuiltIn::PatchVertices, T::S32)),
        IoVariable::PointCoord => Some((BuiltIn::PointCoord, vec2_f32)),
        IoVariable::PointSize => Some((BuiltIn::PointSize, T::FP32)),
        IoVariable::Position => Some((BuiltIn::Position, vec4_f32)),
        IoVariable::PrimitiveId => Some((BuiltIn::PrimitiveId, T::S32)),
        IoVariable::SampleMaskIn => Some((BuiltIn::SampleMask, arr_s32)),
        IoVariable::SampleId => Some((BuiltIn::SampleId, T::S32)),
        IoVariable::SubgroupEqMask => Some((BuiltIn::SubgroupEqMask, vec4_u32)),
        IoVariable::SubgroupGeMask => Some((BuiltIn::SubgroupGeMask, vec4_u32)),
        IoVariable::SubgroupGtMask => Some((BuiltIn::SubgroupGtMask, vec4_u32)),
        IoVariable::SubgroupLaneId => Some((BuiltIn::SubgroupLocalInvocationId, T::U32)),
        IoVariable::SubgroupLeMask => Some((BuiltIn::SubgroupLeMask, vec4_u32)),
        IoVariable::SubgroupLtMask => Some((BuiltIn::SubgroupLtMask, vec4_u32)),
        IoVariable::TessellationCoord => Some((BuiltIn::TessCoord, vec3_f32)),
        IoVariable::TessellationLevelInner => Some((BuiltIn::TessLevelInner, arr_f32)),
        IoVariable::TessellationLevelOuter => Some((BuiltIn::TessLevelOuter, arr_f32)),
        IoVariable::ThreadId => Some((BuiltIn::LocalInvocationId, vec3_u32)),
        IoVariable::ThreadKill => Some((BuiltIn::HelperInvocation, T::BOOL)),
        IoVariable::VertexId => Some((BuiltIn::VertexId, T::S32)),
        IoVariable::VertexIndex => Some((BuiltIn::VertexIndex, T::S32)),
        IoVariable::ViewportIndex => Some((BuiltIn::ViewportIndex, T::S32)),
        IoVariable::ViewportMask => Some((BuiltIn::ViewportMaskNV, arr_s32)),
        _ => None,
    }
}

/// Default array length for built-in / indexed array I/O variables (`IoMap.GetSpirvBuiltInArrayLength`).
#[inline]
pub const fn get_spirv_built_in_array_length(io_variable: IoVariable) -> i32 {
    match io_variable {
        IoVariable::ClipDistance => 8,
        IoVariable::TessellationLevelInner => 2,
        IoVariable::TessellationLevelOuter => 4,
        IoVariable::ViewportMask => 1,
        IoVariable::UserDefined => MAX_ATTRIBUTES,
        _ => 1,
    }
}

/// Return `true` when `io_variable` is indexed per input vertex in `stage` (`IoMap.IsPerVertex`).
#[inline]
pub const fn is_per_vertex(io_variable: IoVariable, stage: ShaderStage, is_output: bool) -> bool {
    if is_output {
        return false;
    }
    let stage_ok = matches!(
        stage,
        ShaderStage::TessellationControl
            | ShaderStage::TessellationEvaluation
            | ShaderStage::Geometry
    );
    if !stage_ok {
        return false;
    }
    matches!(
        io_variable,
        IoVariable::Layer
            | IoVariable::ViewportIndex
            | IoVariable::PointSize
            | IoVariable::Position
            | IoVariable::UserDefined
            | IoVariable::ClipDistance
            | IoVariable::PointCoord
            | IoVariable::ViewportMask
    )
}

/// Return `true` when `io_variable` belongs inside the `gl_PerVertex` struct (`IoMap.IsPerVertexBuiltIn`).
#[inline]
pub const fn is_per_vertex_built_in(io_variable: IoVariable) -> bool {
    matches!(
        io_variable,
        IoVariable::Position | IoVariable::PointSize | IoVariable::ClipDistance
    )
}

/// Return `true` when the `gl_PerVertex` variable is an array (`IoMap.IsPerVertexArrayBuiltIn`).
#[inline]
pub const fn is_per_vertex_array_built_in(storage_kind: StorageKind, stage: ShaderStage) -> bool {
    if matches!(storage_kind, StorageKind::Output) {
        matches!(stage, ShaderStage::TessellationControl)
    } else {
        matches!(
            stage,
            ShaderStage::TessellationControl
                | ShaderStage::TessellationEvaluation
                | ShaderStage::Geometry
        )
    }
}

/// Struct field index inside `gl_PerVertex` (`IoMap.GetPerVertexStructFieldIndex`).
pub fn get_per_vertex_struct_field_index(io_variable: IoVariable) -> XlateResult<u32> {
    match io_variable {
        IoVariable::Position => Ok(0),
        IoVariable::PointSize => Ok(1),
        IoVariable::ClipDistance => Ok(2),
        _ => Err(XlateError::Internal(format!(
            "Invalid gl_PerVertex built-in variable {io_variable:?}."
        ))),
    }
}
