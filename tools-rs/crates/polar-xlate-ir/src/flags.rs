// SPDX-License-Identifier: MIT
//! Bitflag and packed enum types ported 1:1 from `Ryujinx.Graphics.Shader/*.cs`
//! and `Translation/{AggregateType,TranslationFlags}.cs`.

use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, Not};

use crate::{XlateError, XlateResult};

macro_rules! impl_bitflags {
    ($name:ident, $raw:ty) => {
        impl $name {
            /// Empty bitset (`0`).
            pub const NONE: Self = Self(0);

            /// Construct from raw bits.
            #[inline]
            pub const fn from_bits(bits: $raw) -> Self {
                Self(bits)
            }

            /// Return the underlying raw bit representation.
            #[inline]
            pub const fn bits(self) -> $raw {
                self.0
            }

            /// Return `true` when no bits are set.
            #[inline]
            pub const fn is_empty(self) -> bool {
                self.0 == 0
            }

            /// Return `true` when all bits in `other` are set in `self`.
            #[inline]
            pub const fn contains(self, other: Self) -> bool {
                (self.0 & other.0) == other.0
            }

            /// Return `true` when any bit in `other` is set in `self`.
            #[inline]
            pub const fn intersects(self, other: Self) -> bool {
                (self.0 & other.0) != 0
            }

            /// Bitwise union (`const`-friendly).
            #[inline]
            pub const fn union(self, other: Self) -> Self {
                Self(self.0 | other.0)
            }

            /// Bitwise intersection (`const`-friendly).
            #[inline]
            pub const fn intersection(self, other: Self) -> Self {
                Self(self.0 & other.0)
            }

            /// Bitwise difference (`self & !other`, `const`-friendly).
            #[inline]
            pub const fn difference(self, other: Self) -> Self {
                Self(self.0 & !other.0)
            }
        }

        impl Default for $name {
            #[inline]
            fn default() -> Self {
                Self::NONE
            }
        }

        impl BitOr for $name {
            type Output = Self;
            #[inline]
            fn bitor(self, rhs: Self) -> Self {
                Self(self.0 | rhs.0)
            }
        }

        impl BitOrAssign for $name {
            #[inline]
            fn bitor_assign(&mut self, rhs: Self) {
                self.0 |= rhs.0;
            }
        }

        impl BitAnd for $name {
            type Output = Self;
            #[inline]
            fn bitand(self, rhs: Self) -> Self {
                Self(self.0 & rhs.0)
            }
        }

        impl BitAndAssign for $name {
            #[inline]
            fn bitand_assign(&mut self, rhs: Self) {
                self.0 &= rhs.0;
            }
        }

        impl Not for $name {
            type Output = Self;
            #[inline]
            fn not(self) -> Self {
                Self(!self.0)
            }
        }
    };
}

/// Flags indicating how a buffer is used in a shader (`BufferUsageFlags.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct BufferUsageFlags(pub u8);

impl_bitflags!(BufferUsageFlags, u8);

impl BufferUsageFlags {
    /// Buffer is written to (`1 << 0`).
    pub const WRITE: Self = Self(1 << 0);
    /// Storage buffer whose accesses are bounded by the host's length table
    /// (`nxnative:` `TranslationFlags::METAL_STORAGE_BOUNDS`, `1 << 1`).
    pub const BOUNDED: Self = Self(1 << 1);
}

/// Flags indicating how a texture or image is used in a shader (`TextureUsageFlags.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct TextureUsageFlags(pub u32);

impl_bitflags!(TextureUsageFlags, u32);

impl TextureUsageFlags {
    /// Integer sampled textures must be noted for resolution scaling (`1 << 0`).
    pub const RES_SCALE_UNSUPPORTED: Self = Self(1 << 0);
    /// Texture requires resolution scale value (`1 << 1`).
    pub const NEEDS_SCALE_VALUE: Self = Self(1 << 1);
    /// Image is written by store/atomic operations (`1 << 2`).
    pub const IMAGE_STORE: Self = Self(1 << 2);
    /// Image requires coherent memory semantics (`1 << 3`).
    pub const IMAGE_COHERENT: Self = Self(1 << 3);
}

/// Element/vector/array aggregate type flags (`Translation/AggregateType.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct AggregateType(pub u32);

impl_bitflags!(AggregateType, u32);

impl AggregateType {
    pub const INVALID: Self = Self(0);
    pub const VOID: Self = Self(1);
    pub const BOOL: Self = Self(2);
    pub const FP32: Self = Self(3);
    pub const FP64: Self = Self(4);
    pub const S32: Self = Self(5);
    pub const U32: Self = Self(6);

    pub const ELEMENT_TYPE_MASK: Self = Self(0xff);

    pub const ELEMENT_COUNT_SHIFT: u32 = 8;
    pub const ELEMENT_COUNT_MASK: Self = Self(3 << Self::ELEMENT_COUNT_SHIFT);

    pub const SCALAR: Self = Self(0 << Self::ELEMENT_COUNT_SHIFT);
    pub const VECTOR2: Self = Self(1 << Self::ELEMENT_COUNT_SHIFT);
    pub const VECTOR3: Self = Self(2 << Self::ELEMENT_COUNT_SHIFT);
    pub const VECTOR4: Self = Self(3 << Self::ELEMENT_COUNT_SHIFT);

    pub const ARRAY: Self = Self(1 << 10);

    /// Size in bytes of one element or vector (`AggregateTypeExtensions.GetSizeInBytes`).
    #[inline]
    pub const fn size_in_bytes(self) -> usize {
        let mut element_size = match self.0 & Self::ELEMENT_TYPE_MASK.0 {
            2 | 3 | 5 | 6 => 4, // Bool | FP32 | S32 | U32
            4 => 8,             // FP64
            _ => 0,
        };

        match self.0 & Self::ELEMENT_COUNT_MASK.0 {
            x if x == Self::VECTOR2.0 => element_size *= 2,
            x if x == Self::VECTOR3.0 => element_size *= 3,
            x if x == Self::VECTOR4.0 => element_size *= 4,
            _ => {}
        }

        element_size
    }
}

/// Vertex attribute / fragment output component type with packing bits (`AttributeType.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct AttributeType(pub u8);

impl_bitflags!(AttributeType, u8);

impl AttributeType {
    pub const FLOAT: Self = Self(0);
    pub const SINT: Self = Self(1);
    pub const UINT: Self = Self(2);
    pub const SSCALED: Self = Self(3);
    pub const USCALED: Self = Self(4);

    pub const PACKED: Self = Self(1 << 6);
    pub const PACKED_RGB10A2_SIGNED: Self = Self(1 << 7);
    pub const ANY_PACKED: Self = Self((1 << 6) | (1 << 7));

    /// Convert unpacked attribute type to its IR [`AggregateType`] (`AttributeType.Aggregate`).
    pub fn aggregate(self) -> XlateResult<AggregateType> {
        match self.difference(Self::ANY_PACKED) {
            Self::FLOAT => Ok(AggregateType::FP32),
            Self::SINT => Ok(AggregateType::S32),
            Self::UINT => Ok(AggregateType::U32),
            _ => Err(XlateError::InvalidInput(format!(
                "Invalid attribute type \"{}\".",
                self.0
            ))),
        }
    }

    /// Convert unpacked attribute type to [`AggregateType`], respecting `supports_scaled_formats`
    /// (`AttributeType.AsAggregate`).
    pub fn as_aggregate(self, supports_scaled_formats: bool) -> XlateResult<AggregateType> {
        match self.difference(Self::ANY_PACKED) {
            Self::FLOAT => Ok(AggregateType::FP32),
            Self::SINT => Ok(AggregateType::S32),
            Self::UINT => Ok(AggregateType::U32),
            Self::SSCALED => Ok(if supports_scaled_formats {
                AggregateType::FP32
            } else {
                AggregateType::S32
            }),
            Self::USCALED => Ok(if supports_scaled_formats {
                AggregateType::FP32
            } else {
                AggregateType::U32
            }),
            _ => Err(XlateError::InvalidInput(format!(
                "Invalid attribute type \"{}\".",
                self.0
            ))),
        }
    }
}

/// Sampler/texture/image dimensionality and modifier flags (`SamplerType.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct SamplerType(pub u32);

impl_bitflags!(SamplerType, u32);

impl SamplerType {
    pub const TEXTURE_1D: Self = Self(1);
    pub const TEXTURE_BUFFER: Self = Self(2);
    pub const TEXTURE_2D: Self = Self(3);
    pub const TEXTURE_3D: Self = Self(4);
    pub const TEXTURE_CUBE: Self = Self(5);

    pub const MASK: Self = Self(0xff);

    pub const ARRAY: Self = Self(1 << 8);
    pub const MULTISAMPLE: Self = Self(1 << 9);
    pub const SHADOW: Self = Self(1 << 10);

    /// Coordinate dimensionality (1, 2, or 3) (`SamplerType.Dimensions`).
    pub fn dimensions(self) -> XlateResult<u32> {
        match self.intersection(Self::MASK) {
            Self::TEXTURE_1D | Self::TEXTURE_BUFFER => Ok(1),
            Self::TEXTURE_2D => Ok(2),
            Self::TEXTURE_3D | Self::TEXTURE_CUBE => Ok(3),
            _ => Err(XlateError::InvalidInput(format!(
                "Invalid sampler type \"{}\".",
                self.0
            ))),
        }
    }

    /// Short canonical identifier suffix used in binding names (`SamplerType.ShortTypeName`).
    pub fn short_type_name(self) -> XlateResult<String> {
        let base = match self.intersection(Self::MASK) {
            Self::TEXTURE_1D => "1d",
            Self::TEXTURE_BUFFER => "b",
            Self::TEXTURE_2D => "2d",
            Self::TEXTURE_3D => "3d",
            Self::TEXTURE_CUBE => "cube",
            _ => {
                return Err(XlateError::InvalidInput(format!(
                    "Invalid sampler type \"{}\".",
                    self.0
                )));
            }
        };
        let mut name = String::from(base);
        if self.intersects(Self::MULTISAMPLE) {
            name.push_str("ms");
        }
        if self.intersects(Self::ARRAY) {
            name.push('a');
        }
        if self.intersects(Self::SHADOW) {
            name.push('s');
        }
        Ok(name)
    }

    /// GLSL combined sampler type name (`SamplerType.GlslSamplerTypeName`).
    pub fn glsl_sampler_type_name(self) -> XlateResult<String> {
        let base = match self.intersection(Self::MASK) {
            Self::NONE => "sampler",
            Self::TEXTURE_1D => "sampler1D",
            Self::TEXTURE_BUFFER => "samplerBuffer",
            Self::TEXTURE_2D => "sampler2D",
            Self::TEXTURE_3D => "sampler3D",
            Self::TEXTURE_CUBE => "samplerCube",
            _ => {
                return Err(XlateError::InvalidInput(format!(
                    "Invalid sampler type \"{}\".",
                    self.0
                )));
            }
        };
        let mut name = String::from(base);
        if self.intersects(Self::MULTISAMPLE) {
            name.push_str("MS");
        }
        if self.intersects(Self::ARRAY) {
            name.push_str("Array");
        }
        if self.intersects(Self::SHADOW) {
            name.push_str("Shadow");
        }
        Ok(name)
    }

    /// GLSL separate texture type name (`SamplerType.GlslTextureTypeName`).
    pub fn glsl_texture_type_name(self) -> XlateResult<String> {
        let base = match self.intersection(Self::MASK) {
            Self::TEXTURE_1D => "texture1D",
            Self::TEXTURE_BUFFER => "textureBuffer",
            Self::TEXTURE_2D => "texture2D",
            Self::TEXTURE_3D => "texture3D",
            Self::TEXTURE_CUBE => "textureCube",
            _ => {
                return Err(XlateError::InvalidInput(format!(
                    "Invalid texture type \"{}\".",
                    self.0
                )));
            }
        };
        let mut name = String::from(base);
        if self.intersects(Self::MULTISAMPLE) {
            name.push_str("MS");
        }
        if self.intersects(Self::ARRAY) {
            name.push_str("Array");
        }
        Ok(name)
    }

    /// GLSL storage image type name (`SamplerType.GetGlslImageTypeName`).
    pub fn glsl_image_type_name(self, component_type: AggregateType) -> XlateResult<String> {
        let base = match self.intersection(Self::MASK) {
            Self::TEXTURE_1D => "image1D",
            Self::TEXTURE_BUFFER => "imageBuffer",
            Self::TEXTURE_2D => "image2D",
            Self::TEXTURE_3D => "image3D",
            Self::TEXTURE_CUBE => "imageCube",
            _ => {
                return Err(XlateError::InvalidInput(format!(
                    "Invalid sampler type \"{}\".",
                    self.0
                )));
            }
        };
        let mut name = String::new();
        match component_type {
            AggregateType::U32 => name.push('u'),
            AggregateType::S32 => name.push('i'),
            _ => {}
        }
        name.push_str(base);
        if self.intersects(Self::MULTISAMPLE) {
            name.push_str("MS");
        }
        if self.intersects(Self::ARRAY) {
            name.push_str("Array");
        }
        Ok(name)
    }
}

/// Shader translation flags (`Translation/TranslationFlags.cs`).
///
/// Preserves Polar's local bit assignments for bits 5–9 (`TaskShader`, `MeshShader`,
/// `MetalUniformBounds`, `MetalBufferImageBias`, `MetalStorageBounds`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct TranslationFlags(pub u32);

impl_bitflags!(TranslationFlags, u32);

impl TranslationFlags {
    pub const VERTEX_A: Self = Self(1 << 0);
    pub const COMPUTE: Self = Self(1 << 1);
    pub const DEBUG_MODE: Self = Self(1 << 2);
    /// Offline Metal: image atomics run natively on the texture (MSL 3.1), guarded for IGN bounds.
    pub const METAL_IMAGE_ATOMICS: Self = Self(1 << 3);
    /// Ampere (SM86 / NVN2, Switch 2) 128-bit instruction stream and 0x80-byte SPH.
    pub const AMPERE: Self = Self(1 << 4);
    /// Switch 2 task shader (with `COMPUTE` and `AMPERE`), emitted as SPIR-V `TaskEXT`.
    pub const TASK_SHADER: Self = Self(1 << 5);
    /// Switch 2 mesh shader (with `COMPUTE` and `AMPERE`), emitted as SPIR-V `MeshEXT`.
    pub const MESH_SHADER: Self = Self(1 << 6);
    /// Offline Metal: clamp/zero reads of game uniform slots (`c[3]..c[16]`) past bound size.
    pub const METAL_UNIFORM_BOUNDS: Self = Self(1 << 7);
    /// Offline Metal: bias buffer texture/image coordinates by host view alignment offset.
    pub const METAL_BUFFER_IMAGE_BIAS: Self = Self(1 << 8);
    /// Offline Metal: guard storage buffer accesses sourced from uniform/push addresses.
    pub const METAL_STORAGE_BOUNDS: Self = Self(1 << 9);
}
