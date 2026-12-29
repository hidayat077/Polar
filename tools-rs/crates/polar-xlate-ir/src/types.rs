// SPDX-License-Identifier: MIT
//! Core shader enums, descriptors, constants, and program metadata ported 1:1 from
//! root `Ryujinx.Graphics.Shader/*.cs` and companion `Translation`/`StructuredIr` types.

use crate::flags::{
    AggregateType, BufferUsageFlags, SamplerType, TextureUsageFlags, TranslationFlags,
};

/// Architectural and Polar-local translation constants (`Constants.cs`).
pub mod constants {
    /// Constant buffer size in bytes (`0x10000` = 64 KiB).
    pub const CONSTANT_BUFFER_SIZE: usize = 0x10000;

    /// Maximum vertex attributes in `ALL_ATTRIBUTES_MASK`.
    pub const MAX_ATTRIBUTES: usize = 16;

    /// Bitmask covering all 16 attributes (`0xFFFF`).
    pub const ALL_ATTRIBUTES_MASK: i32 = (u32::MAX >> (32 - MAX_ATTRIBUTES)) as i32;

    /// NVN c[0] byte offset for `BaseVertex`.
    pub const NVN_BASE_VERTEX_BYTE_OFFSET: i32 = 0x640;
    /// NVN c[0] byte offset for `BaseInstance`.
    pub const NVN_BASE_INSTANCE_BYTE_OFFSET: i32 = 0x644;
    /// NVN c[0] byte offset for `DrawIndex`.
    pub const NVN_DRAW_INDEX_BYTE_OFFSET: i32 = 0x648;

    /// `nxnative:` first game uniform slot (`c[3]..c[16]`) for `TranslationFlags::METAL_UNIFORM_BOUNDS`.
    pub const NX_FIRST_UNIFORM_SLOT: i32 = 3;
    /// `nxnative:` number of game uniform slots per stage (NVN's 14 slots).
    pub const NX_UNIFORM_SLOTS: i32 = 14;
    /// `nxnative:` constant buffer bank holding per-slot uniform byte bounds (`DMSH_CBSIZE_BANK`).
    pub const NX_UNIFORM_SIZES_BANK: i32 = 25;

    /// `nxnative:` constant buffer bank holding buffer-texture/image view element biases (`DMSH_TBIAS_BANK`).
    pub const NX_BUFFER_IMAGE_BIAS_BANK: i32 = 26;
    /// `nxnative:` maximum tracked buffer-texture/image bias entries.
    pub const NX_BUFFER_IMAGE_BIASES: i32 = 512;

    /// `nxnative:` constant buffer bank holding storage-buffer length pairs (`DMSH_SBLEN_BANK`).
    pub const NX_STORAGE_LENGTHS_BANK: i32 = 27;
    /// `nxnative:` maximum tracked storage-buffer length slots.
    pub const NX_STORAGE_LENGTH_SLOTS: i32 = 32;

    /// Number of emulated transform feedback storage buffers (`ResourceReservations.TfeBuffersCount`).
    pub const TFE_BUFFERS_COUNT: usize = 4;
    /// Maximum reserved vertex buffer textures for vertex-as-compute (`ResourceReservations.MaxVertexBufferTextures`).
    pub const MAX_VERTEX_BUFFER_TEXTURES: usize = 32;
}

/// Alpha test comparison operator (`AlphaTestOp.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(i32)]
pub enum AlphaTestOp {
    Never = 1,
    Less = 2,
    Equal = 3,
    LessOrEqual = 4,
    Greater = 5,
    NotEqual = 6,
    GreaterOrEqual = 7,
    Always = 8,
}

/// Geometry input primitive topology (`InputTopology.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum InputTopology {
    Points = 0,
    Lines = 1,
    LinesAdjacency = 2,
    Triangles = 3,
    TrianglesAdjacency = 4,
}

impl InputTopology {
    #[inline]
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Points),
            1 => Some(Self::Lines),
            2 => Some(Self::LinesAdjacency),
            3 => Some(Self::Triangles),
            4 => Some(Self::TrianglesAdjacency),
            _ => None,
        }
    }

    #[inline]
    pub const fn glsl_str(self) -> &'static str {
        match self {
            Self::Points => "points",
            Self::Lines => "lines",
            Self::LinesAdjacency => "lines_adjacency",
            Self::Triangles => "triangles",
            Self::TrianglesAdjacency => "triangles_adjacency",
        }
    }

    #[inline]
    pub const fn input_vertex_count(self) -> i32 {
        match self {
            Self::Points => 1,
            Self::Lines => 2,
            Self::LinesAdjacency => 4,
            Self::Triangles => 3,
            Self::TrianglesAdjacency => 6,
        }
    }

    #[inline]
    pub const fn input_vertex_count_no_adjacency(self) -> i32 {
        match self {
            Self::Points => 1,
            Self::Lines | Self::LinesAdjacency => 2,
            Self::Triangles | Self::TrianglesAdjacency => 3,
        }
    }
}

/// Geometry output primitive topology (`OutputTopology.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(i32)]
pub enum OutputTopology {
    PointList = 1,
    LineStrip = 6,
    TriangleStrip = 7,
}

impl OutputTopology {
    #[inline]
    pub const fn from_i32(raw: i32) -> Option<Self> {
        match raw {
            1 => Some(Self::PointList),
            6 => Some(Self::LineStrip),
            7 => Some(Self::TriangleStrip),
            _ => None,
        }
    }

    #[inline]
    pub const fn glsl_str(self) -> &'static str {
        match self {
            Self::PointList => "points",
            Self::LineStrip => "line_strip",
            Self::TriangleStrip => "triangle_strip",
        }
    }
}

/// Tessellation patch domain type (`TessPatchType.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(i32)]
pub enum TessPatchType {
    Isolines = 0,
    Triangles = 1,
    Quads = 2,
}

impl TessPatchType {
    #[inline]
    pub const fn glsl_str(self) -> &'static str {
        match self {
            Self::Isolines => "isolines",
            Self::Triangles => "triangles",
            Self::Quads => "quads",
        }
    }
}

/// Tessellation spacing mode (`TessSpacing.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(i32)]
pub enum TessSpacing {
    EqualSpacing = 0,
    FractionalEvenSpacing = 1,
    FractionalOddSpacing = 2,
}

impl TessSpacing {
    #[inline]
    pub const fn glsl_str(self) -> &'static str {
        match self {
            Self::EqualSpacing => "equal_spacing",
            Self::FractionalEvenSpacing => "fractional_even_spacing",
            Self::FractionalOddSpacing => "fractional_odd_spacing",
        }
    }
}

/// Logical shader pipeline stage (`ShaderStage.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum ShaderStage {
    Compute = 0,
    Vertex = 1,
    TessellationControl = 2,
    TessellationEvaluation = 3,
    Geometry = 4,
    Fragment = 5,
}

impl ShaderStage {
    /// Number of valid shader stages (`ShaderStage.Count`).
    pub const COUNT: usize = 6;

    /// Return `true` when this stage supports resolution render scaling.
    #[inline]
    pub const fn supports_render_scale(self) -> bool {
        matches!(self, Self::Vertex | Self::Fragment | Self::Compute)
    }

    /// Return `true` when this stage is vertex, tessellation, or geometry.
    #[inline]
    pub const fn is_vtg(self) -> bool {
        matches!(
            self,
            Self::Vertex
                | Self::TessellationControl
                | Self::TessellationEvaluation
                | Self::Geometry
        )
    }
}

/// Image / storage-texture texel format (`TextureFormat.cs`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(i32)]
pub enum TextureFormat {
    #[default]
    Unknown = 0,
    R8Unorm,
    R8Snorm,
    R8Uint,
    R8Sint,
    R16Float,
    R16Unorm,
    R16Snorm,
    R16Uint,
    R16Sint,
    R32Float,
    R32Uint,
    R32Sint,
    R8G8Unorm,
    R8G8Snorm,
    R8G8Uint,
    R8G8Sint,
    R16G16Float,
    R16G16Unorm,
    R16G16Snorm,
    R16G16Uint,
    R16G16Sint,
    R32G32Float,
    R32G32Uint,
    R32G32Sint,
    R8G8B8A8Unorm,
    R8G8B8A8Snorm,
    R8G8B8A8Uint,
    R8G8B8A8Sint,
    R16G16B16A16Float,
    R16G16B16A16Unorm,
    R16G16B16A16Snorm,
    R16G16B16A16Uint,
    R16G16B16A16Sint,
    R32G32B32A32Float,
    R32G32B32A32Uint,
    R32G32B32A32Sint,
    R10G10B10A2Unorm,
    R10G10B10A2Uint,
    R11G11B10Float,
}

impl TextureFormat {
    /// All 40 variants in exact C# enum order.
    pub const ALL: [Self; 40] = [
        Self::Unknown,
        Self::R8Unorm,
        Self::R8Snorm,
        Self::R8Uint,
        Self::R8Sint,
        Self::R16Float,
        Self::R16Unorm,
        Self::R16Snorm,
        Self::R16Uint,
        Self::R16Sint,
        Self::R32Float,
        Self::R32Uint,
        Self::R32Sint,
        Self::R8G8Unorm,
        Self::R8G8Snorm,
        Self::R8G8Uint,
        Self::R8G8Sint,
        Self::R16G16Float,
        Self::R16G16Unorm,
        Self::R16G16Snorm,
        Self::R16G16Uint,
        Self::R16G16Sint,
        Self::R32G32Float,
        Self::R32G32Uint,
        Self::R32G32Sint,
        Self::R8G8B8A8Unorm,
        Self::R8G8B8A8Snorm,
        Self::R8G8B8A8Uint,
        Self::R8G8B8A8Sint,
        Self::R16G16B16A16Float,
        Self::R16G16B16A16Unorm,
        Self::R16G16B16A16Snorm,
        Self::R16G16B16A16Uint,
        Self::R16G16B16A16Sint,
        Self::R32G32B32A32Float,
        Self::R32G32B32A32Uint,
        Self::R32G32B32A32Sint,
        Self::R10G10B10A2Unorm,
        Self::R10G10B10A2Uint,
        Self::R11G11B10Float,
    ];

    /// Exact C# `TextureFormat.ToString()` name (used in `.res.json`).
    pub const fn csharp_name(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::R8Unorm => "R8Unorm",
            Self::R8Snorm => "R8Snorm",
            Self::R8Uint => "R8Uint",
            Self::R8Sint => "R8Sint",
            Self::R16Float => "R16Float",
            Self::R16Unorm => "R16Unorm",
            Self::R16Snorm => "R16Snorm",
            Self::R16Uint => "R16Uint",
            Self::R16Sint => "R16Sint",
            Self::R32Float => "R32Float",
            Self::R32Uint => "R32Uint",
            Self::R32Sint => "R32Sint",
            Self::R8G8Unorm => "R8G8Unorm",
            Self::R8G8Snorm => "R8G8Snorm",
            Self::R8G8Uint => "R8G8Uint",
            Self::R8G8Sint => "R8G8Sint",
            Self::R16G16Float => "R16G16Float",
            Self::R16G16Unorm => "R16G16Unorm",
            Self::R16G16Snorm => "R16G16Snorm",
            Self::R16G16Uint => "R16G16Uint",
            Self::R16G16Sint => "R16G16Sint",
            Self::R32G32Float => "R32G32Float",
            Self::R32G32Uint => "R32G32Uint",
            Self::R32G32Sint => "R32G32Sint",
            Self::R8G8B8A8Unorm => "R8G8B8A8Unorm",
            Self::R8G8B8A8Snorm => "R8G8B8A8Snorm",
            Self::R8G8B8A8Uint => "R8G8B8A8Uint",
            Self::R8G8B8A8Sint => "R8G8B8A8Sint",
            Self::R16G16B16A16Float => "R16G16B16A16Float",
            Self::R16G16B16A16Unorm => "R16G16B16A16Unorm",
            Self::R16G16B16A16Snorm => "R16G16B16A16Snorm",
            Self::R16G16B16A16Uint => "R16G16B16A16Uint",
            Self::R16G16B16A16Sint => "R16G16B16A16Sint",
            Self::R32G32B32A32Float => "R32G32B32A32Float",
            Self::R32G32B32A32Uint => "R32G32B32A32Uint",
            Self::R32G32B32A32Sint => "R32G32B32A32Sint",
            Self::R10G10B10A2Unorm => "R10G10B10A2Unorm",
            Self::R10G10B10A2Uint => "R10G10B10A2Uint",
            Self::R11G11B10Float => "R11G11B10Float",
        }
    }

    /// Case-insensitive parser mirroring `Enum.TryParse<TextureFormat>(s, true, out ...)`.
    pub fn from_name_ignore_case(name: &str) -> Option<Self> {
        let trimmed = name.trim();
        Self::ALL
            .into_iter()
            .find(|fmt| fmt.csharp_name().eq_ignore_ascii_case(trimmed))
    }

    /// GLSL layout format qualifier (`TextureFormatExtensions.ToGlslFormat`).
    pub const fn to_glsl_format(self) -> &'static str {
        match self {
            Self::Unknown => "",
            Self::R8Unorm => "r8",
            Self::R8Snorm => "r8_snorm",
            Self::R8Uint => "r8ui",
            Self::R8Sint => "r8i",
            Self::R16Float => "r16f",
            Self::R16Unorm => "r16",
            Self::R16Snorm => "r16_snorm",
            Self::R16Uint => "r16ui",
            Self::R16Sint => "r16i",
            Self::R32Float => "r32f",
            Self::R32Uint => "r32ui",
            Self::R32Sint => "r32i",
            Self::R8G8Unorm => "rg8",
            Self::R8G8Snorm => "rg8_snorm",
            Self::R8G8Uint => "rg8ui",
            Self::R8G8Sint => "rg8i",
            Self::R16G16Float => "rg16f",
            Self::R16G16Unorm => "rg16",
            Self::R16G16Snorm => "rg16_snorm",
            Self::R16G16Uint => "rg16ui",
            Self::R16G16Sint => "rg16i",
            Self::R32G32Float => "rg32f",
            Self::R32G32Uint => "rg32ui",
            Self::R32G32Sint => "rg32i",
            Self::R8G8B8A8Unorm => "rgba8",
            Self::R8G8B8A8Snorm => "rgba8_snorm",
            Self::R8G8B8A8Uint => "rgba8ui",
            Self::R8G8B8A8Sint => "rgba8i",
            Self::R16G16B16A16Float => "rgba16f",
            Self::R16G16B16A16Unorm => "rgba16",
            Self::R16G16B16A16Snorm => "rgba16_snorm",
            Self::R16G16B16A16Uint => "rgba16ui",
            Self::R16G16B16A16Sint => "rgba16i",
            Self::R32G32B32A32Float => "rgba32f",
            Self::R32G32B32A32Uint => "rgba32ui",
            Self::R32G32B32A32Sint => "rgba32i",
            Self::R10G10B10A2Unorm => "rgb10_a2",
            Self::R10G10B10A2Uint => "rgb10_a2ui",
            Self::R11G11B10Float => "r11f_g11f_b10f",
        }
    }

    /// Component [`AggregateType`] (`TextureFormatExtensions.GetComponentType`).
    pub const fn component_type(self) -> AggregateType {
        match self {
            Self::R8Uint
            | Self::R16Uint
            | Self::R32Uint
            | Self::R8G8Uint
            | Self::R16G16Uint
            | Self::R32G32Uint
            | Self::R8G8B8A8Uint
            | Self::R16G16B16A16Uint
            | Self::R32G32B32A32Uint
            | Self::R10G10B10A2Uint => AggregateType::U32,
            Self::R8Sint
            | Self::R16Sint
            | Self::R32Sint
            | Self::R8G8Sint
            | Self::R16G16Sint
            | Self::R32G32Sint
            | Self::R8G8B8A8Sint
            | Self::R16G16B16A16Sint
            | Self::R32G32B32A32Sint => AggregateType::S32,
            _ => AggregateType::FP32,
        }
    }
}

/// Descriptor set and binding pair (`SetBindingPair.cs`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SetBindingPair {
    pub set_index: i32,
    pub binding: i32,
}

impl SetBindingPair {
    #[inline]
    pub const fn new(set_index: i32, binding: i32) -> Self {
        Self { set_index, binding }
    }
}

/// Constant or storage buffer reflection descriptor (`BufferDescriptor.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BufferDescriptor {
    pub set: i32,
    pub binding: i32,
    pub slot: u8,
    pub sb_cb_slot: u8,
    pub sb_cb_offset: u16,
    pub flags: BufferUsageFlags,
    /// `nxnative:` highest fixed-offset byte extent read from a game uniform slot
    /// (`ResourceManager.NoteUniformRead`, `TranslationFlags::METAL_UNIFORM_BOUNDS`).
    pub fixed_size: i32,
}

impl BufferDescriptor {
    /// Construct a constant buffer descriptor (`BufferDescriptor(set, binding, slot, fixedSize)`).
    #[inline]
    pub const fn new_constant(set: i32, binding: i32, slot: i32, fixed_size: i32) -> Self {
        Self {
            set,
            binding,
            slot: slot as u8,
            sb_cb_slot: 0,
            sb_cb_offset: 0,
            flags: BufferUsageFlags::NONE,
            fixed_size,
        }
    }

    /// Construct a storage buffer descriptor (`BufferDescriptor(set, binding, slot, sbCbSlot, sbCbOffset, flags)`).
    #[inline]
    pub const fn new_storage(
        set: i32,
        binding: i32,
        slot: i32,
        sb_cb_slot: i32,
        sb_cb_offset: i32,
        flags: BufferUsageFlags,
    ) -> Self {
        Self {
            set,
            binding,
            slot: slot as u8,
            sb_cb_slot: sb_cb_slot as u8,
            sb_cb_offset: sb_cb_offset as u16,
            flags,
            fixed_size: 0,
        }
    }
}

/// Texture or image reflection descriptor (`TextureDescriptor.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TextureDescriptor {
    pub set: i32,
    pub binding: i32,
    pub ty: SamplerType,
    pub format: TextureFormat,
    pub cbuf_slot: i32,
    pub handle_index: i32,
    pub array_length: i32,
    pub separate: bool,
    pub flags: TextureUsageFlags,
    /// `nxnative:` index of a buffer texture or buffer image in the Metal offset bias table
    /// (`TranslationFlags::METAL_BUFFER_IMAGE_BIAS`), or `-1` for any other descriptor.
    pub buffer_bias: i32,
}

impl TextureDescriptor {
    /// Construct a texture/image descriptor with explicit `buffer_bias` (pass `-1` when unused).
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub const fn new(
        set: i32,
        binding: i32,
        ty: SamplerType,
        format: TextureFormat,
        cbuf_slot: i32,
        handle_index: i32,
        array_length: i32,
        separate: bool,
        flags: TextureUsageFlags,
        buffer_bias: i32,
    ) -> Self {
        Self {
            set,
            binding,
            ty,
            format,
            cbuf_slot,
            handle_index,
            array_length,
            separate,
            flags,
            buffer_bias,
        }
    }
}

/// Reserved binding counts for transform feedback / vertex-as-compute (`ResourceReservationCounts.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResourceReservationCounts {
    pub reserved_constant_buffers: i32,
    pub reserved_storage_buffers: i32,
    pub reserved_textures: i32,
    pub reserved_images: i32,
}

impl ResourceReservationCounts {
    /// Compute reserved binding counts matching `ResourceReservations(isTfe, vertexAsCompute)`.
    #[inline]
    pub const fn new(is_transform_feedback_emulated: bool, vertex_as_compute: bool) -> Self {
        let mut reserved_constant_buffers = 1;
        let mut reserved_storage_buffers = if is_transform_feedback_emulated {
            constants::TFE_BUFFERS_COUNT as i32
        } else {
            0
        };
        let mut reserved_textures = 0;

        if vertex_as_compute {
            reserved_constant_buffers += 1;
            reserved_storage_buffers += 3;
            reserved_textures += 2 + constants::MAX_VERTEX_BUFFER_TEXTURES as i32;
        }

        Self {
            reserved_constant_buffers,
            reserved_storage_buffers,
            reserved_textures,
            reserved_images: 0,
        }
    }
}

/// Target host graphics API (`Translation/TargetApi.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetApi {
    OpenGL,
    Vulkan,
}

/// Target code generation language (`Translation/TargetLanguage.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetLanguage {
    Glsl,
    Spirv,
    Arb,
}

/// Translator configuration (`Translation/TranslationOptions.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TranslationOptions {
    pub target_language: TargetLanguage,
    pub target_api: TargetApi,
    pub flags: TranslationFlags,
}

impl TranslationOptions {
    #[inline]
    pub const fn new(
        target_language: TargetLanguage,
        target_api: TargetApi,
        flags: TranslationFlags,
    ) -> Self {
        Self {
            target_language,
            target_api,
            flags,
        }
    }
}

/// Translated shader reflection metadata (`ShaderProgramInfo.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderProgramInfo {
    pub cbuffers: Vec<BufferDescriptor>,
    pub sbuffers: Vec<BufferDescriptor>,
    pub textures: Vec<TextureDescriptor>,
    pub images: Vec<TextureDescriptor>,
    pub stage: ShaderStage,
    pub geometry_vertices_per_primitive: i32,
    pub geometry_max_output_vertices: i32,
    pub threads_per_input_primitive: i32,
    pub uses_frag_coord: bool,
    pub uses_instance_id: bool,
    pub uses_draw_parameters: bool,
    pub uses_rt_layer: bool,
    pub clip_distances_written: u8,
    pub fragment_output_map: i32,
}

/// Translated shader program container (`ShaderProgram.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderProgram {
    pub info: ShaderProgramInfo,
    pub language: TargetLanguage,
    pub code: Option<String>,
    pub binary_code: Option<Vec<u8>>,
}

impl ShaderProgram {
    pub fn from_binary(info: ShaderProgramInfo, language: TargetLanguage, binary: Vec<u8>) -> Self {
        Self {
            info,
            language,
            code: None,
            binary_code: Some(binary),
        }
    }

    pub fn from_source(info: ShaderProgramInfo, language: TargetLanguage, code: String) -> Self {
        Self {
            info,
            language,
            code: Some(code),
            binary_code: None,
        }
    }
}

/// Field description inside a structured IR uniform/storage block (`StructuredIr/StructureType.cs`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StructureField {
    pub ty: AggregateType,
    pub name: String,
    pub array_length: usize,
}

impl StructureField {
    pub fn new(ty: AggregateType, name: impl Into<String>, array_length: usize) -> Self {
        Self {
            ty,
            name: name.into(),
            array_length,
        }
    }

    pub fn scalar(ty: AggregateType, name: impl Into<String>) -> Self {
        Self::new(ty, name, 1)
    }
}

/// Structured IR block type (`StructuredIr/StructureType.cs`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StructureType {
    pub fields: Vec<StructureField>,
}

impl StructureType {
    pub fn new(fields: Vec<StructureField>) -> Self {
        Self { fields }
    }
}

/// Logging sink trait mirroring `Ryujinx.Graphics.Shader.CodeGen.ILogger`.
pub trait ShaderLogger {
    fn log(&mut self, _message: &str) {}
}
