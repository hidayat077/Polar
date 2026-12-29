// SPDX-License-Identifier: MIT
//! GPU graphics state and host support/vertex-info uniform buffer layouts ported 1:1 from
//! `GpuGraphicsState.cs`, `SupportBuffer.cs`, and `VertexInfoBuffer.cs`.

use std::mem::{offset_of, size_of};

use crate::flags::{AggregateType, AttributeType};
use crate::types::{
    constants, AlphaTestOp, InputTopology, StructureField, StructureType, TessPatchType,
    TessSpacing,
};

/// Four-component std140-aligned vector (`SupportBuffer.cs::Vector4<T>`).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct Vector4<T> {
    pub x: T,
    pub y: T,
    pub z: T,
    pub w: T,
}

/// Field indices inside [`SupportBuffer`] (must match struct field order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(usize)]
pub enum SupportBufferField {
    FragmentAlphaTest = 0,
    FragmentIsBgra = 1,
    ViewportInverse = 2,
    ViewportSize = 3,
    FragmentRenderScaleCount = 4,
    RenderScale = 5,
    TfeOffset = 6,
    TfeVertexCount = 7,
}

/// Host support uniform buffer (`SupportBuffer.cs`).
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct SupportBuffer {
    pub fragment_alpha_test: Vector4<i32>,
    pub fragment_is_bgra: [Vector4<i32>; Self::FRAGMENT_IS_BGRA_COUNT],
    pub viewport_inverse: Vector4<f32>,
    pub viewport_size: Vector4<f32>,
    pub fragment_render_scale_count: Vector4<i32>,
    /// 1 for the render target, 64 for textures, and 8 for images (`73` total).
    pub render_scale: [Vector4<f32>; Self::RENDER_SCALE_MAX_COUNT],
    pub tfe_offset: Vector4<i32>,
    pub tfe_vertex_count: Vector4<i32>,
}

impl SupportBuffer {
    pub const BINDING: i32 = 0;

    pub const FRAGMENT_IS_BGRA_COUNT: usize = 8;
    /// One for the render target, 64 for textures, and 8 for images (`73`).
    pub const RENDER_SCALE_MAX_COUNT: usize = 1 + 64 + 8;

    pub const FIELD_SIZE: usize = size_of::<Vector4<f32>>();
    pub const REQUIRED_SIZE: usize = size_of::<Self>();

    pub const FRAGMENT_ALPHA_TEST_OFFSET: usize = offset_of!(Self, fragment_alpha_test);
    pub const FRAGMENT_IS_BGRA_OFFSET: usize = offset_of!(Self, fragment_is_bgra);
    pub const VIEWPORT_INVERSE_OFFSET: usize = offset_of!(Self, viewport_inverse);
    pub const VIEWPORT_SIZE_OFFSET: usize = offset_of!(Self, viewport_size);
    pub const FRAGMENT_RENDER_SCALE_COUNT_OFFSET: usize =
        offset_of!(Self, fragment_render_scale_count);
    pub const GRAPHICS_RENDER_SCALE_OFFSET: usize = offset_of!(Self, render_scale);
    pub const COMPUTE_RENDER_SCALE_OFFSET: usize =
        Self::GRAPHICS_RENDER_SCALE_OFFSET + Self::FIELD_SIZE;
    pub const TFE_OFFSET_OFFSET: usize = offset_of!(Self, tfe_offset);
    pub const TFE_VERTEX_COUNT_OFFSET: usize = offset_of!(Self, tfe_vertex_count);

    /// Return the IR [`StructureType`] layout matching `SupportBuffer.GetStructureType()`.
    pub fn structure_type() -> StructureType {
        StructureType::new(vec![
            StructureField::scalar(AggregateType::U32, "alpha_test"),
            StructureField::new(
                AggregateType::ARRAY.union(AggregateType::U32),
                "is_bgra",
                Self::FRAGMENT_IS_BGRA_COUNT,
            ),
            StructureField::scalar(
                AggregateType::VECTOR4.union(AggregateType::FP32),
                "viewport_inverse",
            ),
            StructureField::scalar(
                AggregateType::VECTOR4.union(AggregateType::FP32),
                "viewport_size",
            ),
            StructureField::scalar(AggregateType::S32, "frag_scale_count"),
            StructureField::new(
                AggregateType::ARRAY.union(AggregateType::FP32),
                "render_scale",
                Self::RENDER_SCALE_MAX_COUNT,
            ),
            StructureField::scalar(
                AggregateType::VECTOR4.union(AggregateType::S32),
                "tfe_offset",
            ),
            StructureField::scalar(AggregateType::S32, "tfe_vertex_count"),
        ])
    }
}

/// Field indices inside [`VertexInfoBuffer`] (must match struct field order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(usize)]
pub enum VertexInfoBufferField {
    VertexCounts = 0,
    GeometryCounts = 1,
    VertexStrides = 2,
    VertexOffsets = 3,
}

/// Vertex-as-compute state uniform buffer (`VertexInfoBuffer.cs`).
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct VertexInfoBuffer {
    pub vertex_counts: Vector4<i32>,
    pub geometry_counts: Vector4<i32>,
    pub vertex_strides: [Vector4<i32>; constants::MAX_VERTEX_BUFFER_TEXTURES],
    pub vertex_offsets: [Vector4<i32>; constants::MAX_VERTEX_BUFFER_TEXTURES],
}

impl VertexInfoBuffer {
    pub const REQUIRED_SIZE: usize = size_of::<Self>();

    pub const VERTEX_COUNTS_OFFSET: usize = offset_of!(Self, vertex_counts);
    pub const GEOMETRY_COUNTS_OFFSET: usize = offset_of!(Self, geometry_counts);
    pub const VERTEX_STRIDES_OFFSET: usize = offset_of!(Self, vertex_strides);
    pub const VERTEX_OFFSETS_OFFSET: usize = offset_of!(Self, vertex_offsets);

    /// Return the IR [`StructureType`] layout matching `VertexInfoBuffer.GetStructureType()`.
    pub fn structure_type() -> StructureType {
        let vec4_u32 = AggregateType::VECTOR4.union(AggregateType::U32);
        let arr_vec4_u32 = AggregateType::ARRAY.union(vec4_u32);
        StructureType::new(vec![
            StructureField::scalar(vec4_u32, "vertex_counts"),
            StructureField::scalar(vec4_u32, "geometry_counts"),
            StructureField::new(
                arr_vec4_u32,
                "vertex_strides",
                constants::MAX_VERTEX_BUFFER_TEXTURES,
            ),
            StructureField::new(
                arr_vec4_u32,
                "vertex_offsets",
                constants::MAX_VERTEX_BUFFER_TEXTURES,
            ),
        ])
    }
}

/// GPU graphics pipeline state queried during shader translation (`GpuGraphicsState.cs`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GpuGraphicsState {
    pub early_z_force: bool,
    pub topology: InputTopology,
    pub tess_cw: bool,
    pub tess_patch_type: TessPatchType,
    pub tess_spacing: TessSpacing,
    pub alpha_to_coverage_enable: bool,
    pub alpha_to_coverage_dither_enable: bool,
    pub viewport_transform_disable: bool,
    pub depth_mode: bool,
    pub program_point_size_enable: bool,
    pub point_size: f32,
    pub alpha_test_compare: AlphaTestOp,
    pub alpha_test_reference: f32,
    pub attribute_types: [AttributeType; 32],
    pub has_constant_buffer_draw_parameters: bool,
    pub fragment_output_types: [AttributeType; 8],
    pub dual_source_blend_enable: bool,
    pub y_negate_enabled: bool,
    pub origin_upper_left: bool,
    pub halve_primitive_id: bool,
}

impl Default for GpuGraphicsState {
    fn default() -> Self {
        Self {
            early_z_force: false,
            topology: InputTopology::Triangles,
            tess_cw: false,
            tess_patch_type: TessPatchType::Triangles,
            tess_spacing: TessSpacing::EqualSpacing,
            alpha_to_coverage_enable: false,
            alpha_to_coverage_dither_enable: false,
            viewport_transform_disable: false,
            depth_mode: false,
            program_point_size_enable: false,
            point_size: 1.0,
            alpha_test_compare: AlphaTestOp::Always,
            alpha_test_reference: 0.0,
            attribute_types: [AttributeType::FLOAT; 32],
            has_constant_buffer_draw_parameters: false,
            fragment_output_types: [AttributeType::FLOAT; 8],
            dual_source_blend_enable: false,
            y_negate_enabled: false,
            origin_upper_left: true,
            halve_primitive_id: false,
        }
    }
}
