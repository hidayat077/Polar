// SPDX-License-Identifier: MIT
//! Texture/sampler handle packing and unpacking ported 1:1 from `TextureHandle.cs`.

/// Encoding kind carried in bits 28..31 of a packed shader texture handle (`TextureHandleType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u32)]
pub enum TextureHandleType {
    /// Must be 0.
    CombinedSampler = 0,
    SeparateSamplerHandle = 1,
    SeparateSamplerId = 2,
    SeparateConstantSamplerHandle = 3,
    Direct = 4,
}

impl TextureHandleType {
    #[inline]
    pub const fn from_u32(raw: u32) -> Option<Self> {
        match raw {
            0 => Some(Self::CombinedSampler),
            1 => Some(Self::SeparateSamplerHandle),
            2 => Some(Self::SeparateSamplerId),
            3 => Some(Self::SeparateConstantSamplerHandle),
            4 => Some(Self::Direct),
            _ => None,
        }
    }
}

/// Helpers for packing/unpacking constant buffer slots, word offsets, and real texture/sampler IDs
/// (`TextureHandle.cs`).
pub struct TextureHandle;

impl TextureHandle {
    /// Pack texture constant-buffer slot and sampler constant-buffer slot into a single `i32`.
    #[inline]
    pub const fn pack_slots(cbuf_slot0: i32, cbuf_slot1: i32) -> i32 {
        cbuf_slot0 | cbuf_slot1.wrapping_add(1).wrapping_shl(16)
    }

    /// Unpack texture and sampler constant-buffer slots from `slots` (`TextureHandle.UnpackSlots`).
    #[inline]
    pub const fn unpack_slots(slots: i32, default_texture_buffer_index: i32) -> (i32, i32) {
        if slots < 0 {
            (default_texture_buffer_index, default_texture_buffer_index)
        } else {
            let high = (slots as u32) >> 16;
            let texture_buffer_index = (slots as u16) as i32;
            let sampler_buffer_index = if high != 0 {
                (high as i32).wrapping_sub(1)
            } else {
                texture_buffer_index
            };
            (texture_buffer_index, sampler_buffer_index)
        }
    }

    /// Pack two 14-bit constant-buffer word offsets and a 4-bit [`TextureHandleType`].
    #[inline]
    pub const fn pack_offsets(cbuf_offset0: i32, cbuf_offset1: i32, ty: TextureHandleType) -> i32 {
        cbuf_offset0 | cbuf_offset1.wrapping_shl(14) | ((ty as i32).wrapping_shl(28))
    }

    /// Unpack `(offset0, offset1, handle_type)` from a packed handle (`TextureHandle.UnpackOffsets`).
    #[inline]
    pub const fn unpack_offsets(handle: i32) -> (i32, i32, TextureHandleType) {
        let off0 = handle & 0x3fff;
        let off1 = (handle >> 14) & 0x3fff;
        let raw_ty = (handle as u32) >> 28;
        let ty = match TextureHandleType::from_u32(raw_ty) {
            Some(t) => t,
            None => TextureHandleType::CombinedSampler,
        };
        (off0, off1, ty)
    }

    /// Unpack the 20-bit texture ID from a real GPU texture handle (`TextureHandle.UnpackTextureId`).
    #[inline]
    pub const fn unpack_texture_id(packed_id: i32) -> i32 {
        packed_id & 0xfffff
    }

    /// Unpack the 12-bit sampler ID from a real GPU texture handle (`TextureHandle.UnpackSamplerId`).
    #[inline]
    pub const fn unpack_sampler_id(packed_id: i32) -> i32 {
        (packed_id >> 20) & 0xfff
    }

    /// Resolve a fake shader word-offset handle against cached texture and sampler constant buffers
    /// (`TextureHandle.ReadPackedId`).
    #[inline]
    pub fn read_packed_id(
        word_offset: i32,
        cached_texture_buffer: &[i32],
        cached_sampler_buffer: &[i32],
    ) -> i32 {
        let (texture_word_offset, sampler_word_offset, handle_type) =
            Self::unpack_offsets(word_offset);

        let mut handle = cached_texture_buffer
            .get(texture_word_offset as usize)
            .copied()
            .unwrap_or(0);

        if handle_type != TextureHandleType::CombinedSampler {
            let mut sampler_handle =
                if handle_type != TextureHandleType::SeparateConstantSamplerHandle {
                    cached_sampler_buffer
                        .get(sampler_word_offset as usize)
                        .copied()
                        .unwrap_or(0)
                } else {
                    sampler_word_offset
                };

            if matches!(
                handle_type,
                TextureHandleType::SeparateSamplerId
                    | TextureHandleType::SeparateConstantSamplerHandle
            ) {
                sampler_handle = sampler_handle.wrapping_shl(20);
            }

            handle |= sampler_handle;
        }

        handle
    }
}
