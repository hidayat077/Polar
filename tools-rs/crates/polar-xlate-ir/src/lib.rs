// SPDX-License-Identifier: MIT
//! Core IR, dense arena handles, CFG/SSA types, structured AST, GPU accessor traits,
//! and shader header definitions for the pure-Rust Maxwell/Ampere-to-SPIR-V translator.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

pub mod accessor;
pub mod arena;
pub mod ast;
pub mod block;
pub mod cfg;
pub mod flags;
pub mod fxhash;
pub mod handle;
pub mod header;
pub mod ir;
pub mod profile;
pub mod properties;
pub mod small_list;
pub mod state;
pub mod types;
pub mod usage;

use std::fmt;

pub use accessor::{
    format_sampler_type_csharp, nvn_c2, GpuAccessor, ImageSlotFact, PolarAccessor, XlateJob,
};
pub use arena::IrArena;
pub use ast::{
    phi_remove, AstArena, AstAssignmentData, AstBlockData, AstBlockEvent, AstBlockType,
    AstBlockVisitor, AstNodeKind, AstNodeSlot, AstOperandData, AstOperationData, AstTextureOpData,
    GotoStatement, HelperFunctionsMask, InstructionInfo, OperandInfo, StructuredFunction,
    StructuredProgramInfo,
};
pub use block::BasicBlock;
pub use cfg::IrFunction;
pub use header::{
    bitfield, ImapPixelType, PixelImap, ShaderHeader, AMPERE_HEADER_SIZE, MAXWELL_HEADER_SIZE,
};
pub use ir::{
    ir_consts, register_consts, Instruction, IoVariable, IrNodeKind, IrNodeSlot, Operand,
    OperandType, OperationData, PhiNodeData, PhiSource, Register, RegisterType, StorageKind,
    TextureFlags, TextureOpMeta,
};
pub use profile::XlatePhaseTimes;
pub use small_list::{SmallInlineIntoIter, SmallInlineVec};

pub use flags::{
    AggregateType, AttributeType, BufferUsageFlags, SamplerType, TextureUsageFlags,
    TranslationFlags,
};
pub use fxhash::{FxBuildHasher, FxHashMap, FxHashSet, FxHasher};
pub use handle::{TextureHandle, TextureHandleType};
pub use properties::{
    BufferDefinition, BufferLayout, IoDefinition, MemoryDefinition, MeshShaderInfo,
    ShaderProperties, SharedSpillInfo, TextureDefinition, TransformFeedbackOutput,
};
pub use state::{
    GpuGraphicsState, SupportBuffer, SupportBufferField, Vector4, VertexInfoBuffer,
    VertexInfoBufferField,
};
pub use types::{
    constants, AlphaTestOp, BufferDescriptor, InputTopology, OutputTopology,
    ResourceReservationCounts, SetBindingPair, ShaderLogger, ShaderProgram, ShaderProgramInfo,
    ShaderStage, StructureField, StructureType, TargetApi, TargetLanguage, TessPatchType,
    TessSpacing, TextureDescriptor, TextureFormat, TranslationOptions,
};
pub use usage::{attribute_consts, AttributeUsage, FeatureFlags, IoUsage};

/// Sentinel value representing an absent handle in dense arena storage.
pub const NONE: u32 = u32::MAX;

macro_rules! define_arena_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub u32);

        impl $name {
            /// Sentinel representing no entry.
            pub const NONE: Self = Self(NONE);

            /// Create a handle from a zero-based arena index.
            #[inline]
            pub const fn from_index(index: usize) -> Option<Self> {
                if index < (NONE as usize) {
                    Some(Self(index as u32))
                } else {
                    None
                }
            }

            /// Return `true` when this handle is the [`NONE`] sentinel.
            #[inline]
            pub const fn is_none(self) -> bool {
                self.0 == NONE
            }

            /// Return `true` when this handle points to a valid arena slot.
            #[inline]
            pub const fn is_some(self) -> bool {
                self.0 != NONE
            }

            /// Convert to a `usize` slice index when non-sentinel.
            #[inline]
            pub const fn index(self) -> Option<usize> {
                if self.0 == NONE {
                    None
                } else {
                    Some(self.0 as usize)
                }
            }
        }

        impl Default for $name {
            #[inline]
            fn default() -> Self {
                Self::NONE
            }
        }
    };
}

define_arena_id!(
    /// Dense arena index for an IR operation or AST node.
    NodeId
);
define_arena_id!(
    /// Dense arena index for an IR operand.
    OperandId
);
define_arena_id!(
    /// Dense arena index for a basic block.
    BlockId
);
define_arena_id!(
    /// Dense arena index for a decoded or IR function.
    FuncId
);
define_arena_id!(
    /// Dense arena index for a structured AST node.
    AstNodeId
);

/// Error type returned by the `polar-xlate*` shader translation pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XlateError {
    /// Encountered a guest instruction opcode that is not supported yet.
    UnsupportedOpcode(String),
    /// Requested a shader stage or pipeline phase that is not implemented yet.
    UnimplementedStage(String),
    /// Malformed or truncated Maxwell/Ampere shader program header.
    InvalidHeader(String),
    /// Invalid translator configuration or input parameters.
    InvalidInput(String),
    /// Unexpected internal invariant violation.
    Internal(String),
}

impl XlateError {
    /// Return `true` when `DMSH_VK_XLATE_FALLBACK=1` is permitted to fall back to the
    /// C# translator for this error during bring-up.
    #[inline]
    pub const fn is_fallback_eligible(&self) -> bool {
        matches!(
            self,
            Self::UnsupportedOpcode(_) | Self::UnimplementedStage(_)
        )
    }
}

impl fmt::Display for XlateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedOpcode(msg) => write!(f, "unsupported opcode: {msg}"),
            Self::UnimplementedStage(msg) => write!(f, "unimplemented stage: {msg}"),
            Self::InvalidHeader(msg) => write!(f, "invalid shader header: {msg}"),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::Internal(msg) => write!(f, "internal translator error: {msg}"),
        }
    }
}

impl std::error::Error for XlateError {}

/// Convenience result alias for `polar-xlate*` crates.
pub type XlateResult<T> = Result<T, XlateError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arena_handles_preserve_none_sentinel() {
        assert!(NodeId::NONE.is_none());
        assert!(!NodeId::NONE.is_some());
        assert_eq!(NodeId::NONE.index(), None);
        assert_eq!(NodeId::default(), NodeId::NONE);

        assert_eq!(OperandId::from_index(0), Some(OperandId(0)));
        assert_eq!(BlockId::from_index(42), Some(BlockId(42)));
        assert_eq!(FuncId::from_index(NONE as usize), None);

        let id = NodeId(7);
        assert!(id.is_some());
        assert_eq!(id.index(), Some(7));
    }

    #[test]
    fn fallback_eligibility_matches_bringup_policy() {
        assert!(XlateError::UnsupportedOpcode("0x0".to_owned()).is_fallback_eligible());
        assert!(XlateError::UnimplementedStage("mesh".to_owned()).is_fallback_eligible());
        assert!(!XlateError::InvalidHeader("bad sph".to_owned()).is_fallback_eligible());
        assert!(!XlateError::InvalidInput("bad arg".to_owned()).is_fallback_eligible());
        assert!(!XlateError::Internal("bug".to_owned()).is_fallback_eligible());
    }

    #[test]
    fn bitflag_parity_including_polar_local_bits_5_to_9() {
        // TranslationFlags bits 0..9 (Polar local layout: Task/Mesh on 5..6, Metal bounds on 7..9).
        assert_eq!(TranslationFlags::NONE.bits(), 0);
        assert_eq!(TranslationFlags::VERTEX_A.bits(), 1 << 0);
        assert_eq!(TranslationFlags::COMPUTE.bits(), 1 << 1);
        assert_eq!(TranslationFlags::DEBUG_MODE.bits(), 1 << 2);
        assert_eq!(TranslationFlags::METAL_IMAGE_ATOMICS.bits(), 1 << 3);
        assert_eq!(TranslationFlags::AMPERE.bits(), 1 << 4);
        assert_eq!(TranslationFlags::TASK_SHADER.bits(), 1 << 5);
        assert_eq!(TranslationFlags::MESH_SHADER.bits(), 1 << 6);
        assert_eq!(TranslationFlags::METAL_UNIFORM_BOUNDS.bits(), 1 << 7);
        assert_eq!(TranslationFlags::METAL_BUFFER_IMAGE_BIAS.bits(), 1 << 8);
        assert_eq!(TranslationFlags::METAL_STORAGE_BOUNDS.bits(), 1 << 9);

        let mesh_flags =
            TranslationFlags::COMPUTE | TranslationFlags::AMPERE | TranslationFlags::MESH_SHADER;
        assert!(mesh_flags.contains(TranslationFlags::MESH_SHADER));
        assert!(!mesh_flags.contains(TranslationFlags::TASK_SHADER));

        // BufferUsageFlags (nxnative: Bounded = 1 << 1).
        assert_eq!(BufferUsageFlags::NONE.bits(), 0);
        assert_eq!(BufferUsageFlags::WRITE.bits(), 1);
        assert_eq!(BufferUsageFlags::BOUNDED.bits(), 2);

        // TextureUsageFlags.
        assert_eq!(TextureUsageFlags::RES_SCALE_UNSUPPORTED.bits(), 1);
        assert_eq!(TextureUsageFlags::NEEDS_SCALE_VALUE.bits(), 2);
        assert_eq!(TextureUsageFlags::IMAGE_STORE.bits(), 4);
        assert_eq!(TextureUsageFlags::IMAGE_COHERENT.bits(), 8);

        // SamplerType bits & formatting.
        assert_eq!(SamplerType::TEXTURE_1D.bits(), 1);
        assert_eq!(SamplerType::TEXTURE_BUFFER.bits(), 2);
        assert_eq!(SamplerType::TEXTURE_2D.bits(), 3);
        assert_eq!(SamplerType::TEXTURE_3D.bits(), 4);
        assert_eq!(SamplerType::TEXTURE_CUBE.bits(), 5);
        assert_eq!(SamplerType::MASK.bits(), 0xff);
        assert_eq!(SamplerType::ARRAY.bits(), 1 << 8);
        assert_eq!(SamplerType::MULTISAMPLE.bits(), 1 << 9);
        assert_eq!(SamplerType::SHADOW.bits(), 1 << 10);

        let st = SamplerType::TEXTURE_2D
            | SamplerType::MULTISAMPLE
            | SamplerType::ARRAY
            | SamplerType::SHADOW;
        assert_eq!(st.dimensions(), Ok(2));
        assert_eq!(st.short_type_name().as_deref(), Ok("2dmsas"));
        assert_eq!(
            st.glsl_sampler_type_name().as_deref(),
            Ok("sampler2DMSArrayShadow")
        );
        assert_eq!(
            st.glsl_texture_type_name().as_deref(),
            Ok("texture2DMSArray")
        );
        assert_eq!(
            (SamplerType::TEXTURE_2D | SamplerType::ARRAY)
                .glsl_image_type_name(AggregateType::U32)
                .as_deref(),
            Ok("uimage2DArray")
        );

        // AttributeType bits & aggregate conversion.
        assert_eq!(AttributeType::PACKED.bits(), 1 << 6);
        assert_eq!(AttributeType::PACKED_RGB10A2_SIGNED.bits(), 1 << 7);
        assert_eq!(AttributeType::ANY_PACKED.bits(), 0xC0);
        assert_eq!(
            (AttributeType::UINT | AttributeType::PACKED).aggregate(),
            Ok(AggregateType::U32)
        );
        assert_eq!(
            AttributeType::SSCALED.as_aggregate(true),
            Ok(AggregateType::FP32)
        );
        assert_eq!(
            AttributeType::SSCALED.as_aggregate(false),
            Ok(AggregateType::S32)
        );
        assert_eq!(
            AttributeType::USCALED.as_aggregate(false),
            Ok(AggregateType::U32)
        );
        assert!(AttributeType::SSCALED.aggregate().is_err());

        // AggregateType sizes.
        assert_eq!(AggregateType::FP32.size_in_bytes(), 4);
        assert_eq!(AggregateType::FP64.size_in_bytes(), 8);
        assert_eq!(
            (AggregateType::VECTOR4 | AggregateType::FP32).size_in_bytes(),
            16
        );
        assert_eq!(
            (AggregateType::VECTOR3 | AggregateType::FP64).size_in_bytes(),
            24
        );
    }

    #[test]
    fn texture_handle_pack_unpack_and_read_packed_id_parity() {
        // PackSlots / UnpackSlots.
        let packed_same = TextureHandle::pack_slots(2, 2);
        assert_eq!(TextureHandle::unpack_slots(packed_same, 0), (2, 2));
        let packed_diff = TextureHandle::pack_slots(3, 5);
        assert_eq!(TextureHandle::unpack_slots(packed_diff, 2), (3, 5));
        let packed_zero_high = 4; // high == 0 -> sampler inherits texture slot
        assert_eq!(TextureHandle::unpack_slots(packed_zero_high, 2), (4, 4));
        // Negative slots -> defaultTextureBufferIndex for both.
        assert_eq!(TextureHandle::unpack_slots(-1, 2), (2, 2));
        // PackSlots with cbufSlot1 == 0 sets high = 1, unpacking back to 0.
        let packed_s0 = TextureHandle::pack_slots(2, 0);
        assert_eq!(TextureHandle::unpack_slots(packed_s0, 9), (2, 0));

        // PackOffsets / UnpackOffsets across all TextureHandleType variants.
        for ty in [
            TextureHandleType::CombinedSampler,
            TextureHandleType::SeparateSamplerHandle,
            TextureHandleType::SeparateSamplerId,
            TextureHandleType::SeparateConstantSamplerHandle,
            TextureHandleType::Direct,
        ] {
            let h = TextureHandle::pack_offsets(0x5A, 0x15C, ty);
            assert_eq!(TextureHandle::unpack_offsets(h), (0x5A, 0x15C, ty));
        }

        // UnpackTextureId / UnpackSamplerId.
        let real_handle = (0x345 << 20) | 0x12345;
        assert_eq!(TextureHandle::unpack_texture_id(real_handle), 0x12345);
        assert_eq!(TextureHandle::unpack_sampler_id(real_handle), 0x345);

        // ReadPackedId for combined, separate handle, separate ID, and constant sampler ID.
        let tex_buf = [0x0010_0005i32, 0x0000_002A];
        let samp_buf = [0x0120_0000i32, 0x0000_0007];

        let h_comb = TextureHandle::pack_offsets(0, 0, TextureHandleType::CombinedSampler);
        assert_eq!(
            TextureHandle::read_packed_id(h_comb, &tex_buf, &samp_buf),
            0x0010_0005
        );

        let h_sep_handle =
            TextureHandle::pack_offsets(1, 0, TextureHandleType::SeparateSamplerHandle);
        assert_eq!(
            TextureHandle::read_packed_id(h_sep_handle, &tex_buf, &samp_buf),
            0x0120_002A
        );

        let h_sep_id = TextureHandle::pack_offsets(1, 1, TextureHandleType::SeparateSamplerId);
        assert_eq!(
            TextureHandle::read_packed_id(h_sep_id, &tex_buf, &samp_buf),
            (7 << 20) | 0x2A
        );

        let h_const =
            TextureHandle::pack_offsets(1, 9, TextureHandleType::SeparateConstantSamplerHandle);
        assert_eq!(
            TextureHandle::read_packed_id(h_const, &tex_buf, &samp_buf),
            (9 << 20) | 0x2A
        );

        // Out-of-bounds offset reads 0 cleanly.
        let h_oob = TextureHandle::pack_offsets(99, 99, TextureHandleType::SeparateSamplerHandle);
        assert_eq!(TextureHandle::read_packed_id(h_oob, &tex_buf, &samp_buf), 0);
    }

    #[test]
    fn support_buffer_and_vertex_info_buffer_layout_parity() {
        assert_eq!(SupportBuffer::BINDING, 0);
        assert_eq!(SupportBuffer::FIELD_SIZE, 16);
        assert_eq!(SupportBuffer::FRAGMENT_IS_BGRA_COUNT, 8);
        assert_eq!(SupportBuffer::RENDER_SCALE_MAX_COUNT, 73);
        assert_eq!(SupportBuffer::FRAGMENT_ALPHA_TEST_OFFSET, 0);
        assert_eq!(SupportBuffer::FRAGMENT_IS_BGRA_OFFSET, 16);
        assert_eq!(SupportBuffer::VIEWPORT_INVERSE_OFFSET, 144);
        assert_eq!(SupportBuffer::VIEWPORT_SIZE_OFFSET, 160);
        assert_eq!(SupportBuffer::FRAGMENT_RENDER_SCALE_COUNT_OFFSET, 176);
        assert_eq!(SupportBuffer::GRAPHICS_RENDER_SCALE_OFFSET, 192);
        assert_eq!(SupportBuffer::COMPUTE_RENDER_SCALE_OFFSET, 208);
        assert_eq!(SupportBuffer::TFE_OFFSET_OFFSET, 1360);
        assert_eq!(SupportBuffer::TFE_VERTEX_COUNT_OFFSET, 1376);
        assert_eq!(SupportBuffer::REQUIRED_SIZE, 1392);

        let sb_ty = SupportBuffer::structure_type();
        assert_eq!(sb_ty.fields.len(), 8);
        assert_eq!(sb_ty.fields[0].name, "alpha_test");
        assert_eq!(sb_ty.fields[1].array_length, 8);
        assert_eq!(sb_ty.fields[5].array_length, 73);
        assert_eq!(sb_ty.fields[7].name, "tfe_vertex_count");

        assert_eq!(VertexInfoBuffer::VERTEX_COUNTS_OFFSET, 0);
        assert_eq!(VertexInfoBuffer::GEOMETRY_COUNTS_OFFSET, 16);
        assert_eq!(VertexInfoBuffer::VERTEX_STRIDES_OFFSET, 32);
        assert_eq!(VertexInfoBuffer::VERTEX_OFFSETS_OFFSET, 544);
        assert_eq!(VertexInfoBuffer::REQUIRED_SIZE, 1056);

        let vib_ty = VertexInfoBuffer::structure_type();
        assert_eq!(vib_ty.fields.len(), 4);
        assert_eq!(vib_ty.fields[2].array_length, 32);
        assert_eq!(vib_ty.fields[3].array_length, 32);
    }

    #[test]
    fn descriptors_constants_formats_and_reservations_parity() {
        // nxnative constants.
        assert_eq!(constants::CONSTANT_BUFFER_SIZE, 0x10000);
        assert_eq!(constants::ALL_ATTRIBUTES_MASK, 0xFFFF);
        assert_eq!(constants::NX_FIRST_UNIFORM_SLOT, 3);
        assert_eq!(constants::NX_UNIFORM_SLOTS, 14);
        assert_eq!(constants::NX_UNIFORM_SIZES_BANK, 25);
        assert_eq!(constants::NX_BUFFER_IMAGE_BIAS_BANK, 26);
        assert_eq!(constants::NX_BUFFER_IMAGE_BIASES, 512);
        assert_eq!(constants::NX_STORAGE_LENGTHS_BANK, 27);
        assert_eq!(constants::NX_STORAGE_LENGTH_SLOTS, 32);

        // BufferDescriptor (nxnative: FixedSize) & TextureDescriptor (nxnative: BufferBias = -1).
        let cb = BufferDescriptor::new_constant(0, 3, 4, 256);
        assert_eq!(cb.slot, 4);
        assert_eq!(cb.fixed_size, 256);
        assert_eq!(cb.flags, BufferUsageFlags::NONE);

        let sb = BufferDescriptor::new_storage(
            0,
            5,
            1,
            2,
            0x40,
            BufferUsageFlags::WRITE | BufferUsageFlags::BOUNDED,
        );
        assert_eq!(sb.sb_cb_slot, 2);
        assert_eq!(sb.sb_cb_offset, 0x40);
        assert_eq!(sb.fixed_size, 0);
        assert!(sb.flags.contains(BufferUsageFlags::BOUNDED));

        let td = TextureDescriptor::new(
            0,
            7,
            SamplerType::TEXTURE_2D,
            TextureFormat::R8G8B8A8Unorm,
            2,
            0x10,
            1,
            false,
            TextureUsageFlags::NONE,
            -1,
        );
        assert_eq!(td.buffer_bias, -1);

        // TextureFormat round-trip across all 40 variants.
        assert_eq!(TextureFormat::ALL.len(), 40);
        for fmt in TextureFormat::ALL {
            assert_eq!(
                TextureFormat::from_name_ignore_case(&fmt.csharp_name().to_ascii_lowercase()),
                Some(fmt)
            );
        }
        assert_eq!(TextureFormat::R32Uint.to_glsl_format(), "r32ui");
        assert_eq!(TextureFormat::R32Uint.component_type(), AggregateType::U32);
        assert_eq!(TextureFormat::R16Sint.component_type(), AggregateType::S32);
        assert_eq!(
            TextureFormat::R11G11B10Float.component_type(),
            AggregateType::FP32
        );

        // ResourceReservationCounts.
        let r0 = ResourceReservationCounts::new(false, false);
        assert_eq!(
            (
                r0.reserved_constant_buffers,
                r0.reserved_storage_buffers,
                r0.reserved_textures,
                r0.reserved_images
            ),
            (1, 0, 0, 0)
        );
        let r1 = ResourceReservationCounts::new(true, true);
        assert_eq!(
            (
                r1.reserved_constant_buffers,
                r1.reserved_storage_buffers,
                r1.reserved_textures,
                r1.reserved_images
            ),
            (2, 7, 34, 0)
        );

        // ShaderStage & topologies.
        assert!(ShaderStage::Vertex.is_vtg());
        assert!(!ShaderStage::Fragment.is_vtg());
        assert!(ShaderStage::Compute.supports_render_scale());
        assert_eq!(InputTopology::TrianglesAdjacency.input_vertex_count(), 6);
        assert_eq!(
            InputTopology::TrianglesAdjacency.input_vertex_count_no_adjacency(),
            3
        );
        assert_eq!(OutputTopology::TriangleStrip as i32, 7);

        // GpuGraphicsState defaults.
        let gs = GpuGraphicsState::default();
        assert!(gs.origin_upper_left);
        assert_eq!(gs.alpha_test_compare, AlphaTestOp::Always);
        assert_eq!(gs.attribute_types.len(), 32);
        assert_eq!(gs.fragment_output_types.len(), 8);
    }
}
