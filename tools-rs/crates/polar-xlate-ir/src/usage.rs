// SPDX-License-Identifier: MIT
//! Shared shader feature flags, attribute address constants, and per-stage
//! attribute/IO usage tracking produced during decoding and consumed by translation.
//!
//! Ported from:
//! - `Ryujinx.Graphics.Shader/Translation/FeatureFlags.cs`
//! - `Ryujinx.Graphics.Shader/Translation/AttributeConsts.cs`
//! - `Ryujinx.Graphics.Shader/Translation/AttributeUsage.cs`
//! - `Ryujinx.Graphics.Shader/Translation/IoUsage.cs`

use std::collections::{BTreeMap, BTreeSet};
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign};

use crate::accessor::GpuAccessor;
use crate::types::constants;

/// Features used by a shader that influence header declarations and transform passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct FeatureFlags(u32);

impl FeatureFlags {
    pub const NONE: Self = Self(0);
    /// Affected by resolution scaling.
    pub const FRAG_COORD_XY: Self = Self(1 << 1);
    pub const BINDLESS: Self = Self(1 << 2);
    pub const INSTANCE_ID: Self = Self(1 << 3);
    pub const DRAW_PARAMETERS: Self = Self(1 << 4);
    pub const RT_LAYER: Self = Self(1 << 5);
    pub const SHUFFLE: Self = Self(1 << 6);
    pub const VIEWPORT_INDEX: Self = Self(1 << 7);
    pub const VIEWPORT_MASK: Self = Self(1 << 8);
    pub const FIXED_FUNC_ATTR: Self = Self(1 << 9);
    pub const LOCAL_MEMORY: Self = Self(1 << 10);
    pub const SHARED_MEMORY: Self = Self(1 << 11);
    pub const STORE: Self = Self(1 << 12);
    pub const VTG_AS_COMPUTE: Self = Self(1 << 13);
    /// Polar (`nxnative`): hull shader reads the circular buffer address (`S2R` 21/22)
    /// and writes control points there (`DirectCbeWrites`).
    pub const DIRECT_CBE: Self = Self(1 << 14);

    #[inline]
    pub const fn from_bits_truncate(bits: u32) -> Self {
        Self(bits)
    }

    #[inline]
    pub const fn bits(self) -> u32 {
        self.0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }
}

impl BitOr for FeatureFlags {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for FeatureFlags {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for FeatureFlags {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for FeatureFlags {
    #[inline]
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

/// Guest Maxwell/Ampere attribute memory byte offsets (`AttributeConsts.cs`).
pub mod attribute_consts {
    pub const PRIMITIVE_ID: i32 = 0x060;
    pub const LAYER: i32 = 0x064;
    pub const VIEWPORT_INDEX: i32 = 0x068;
    pub const POSITION_X: i32 = 0x070;
    pub const POSITION_Y: i32 = 0x074;
    pub const FRONT_COLOR_DIFFUSE_R: i32 = 0x280;
    pub const BACK_COLOR_DIFFUSE_R: i32 = 0x2a0;
    pub const CLIP_DISTANCE_0: i32 = 0x2c0;
    pub const CLIP_DISTANCE_1: i32 = 0x2c4;
    pub const CLIP_DISTANCE_2: i32 = 0x2c8;
    pub const CLIP_DISTANCE_3: i32 = 0x2cc;
    pub const CLIP_DISTANCE_4: i32 = 0x2d0;
    pub const CLIP_DISTANCE_5: i32 = 0x2d4;
    pub const CLIP_DISTANCE_6: i32 = 0x2d8;
    pub const CLIP_DISTANCE_7: i32 = 0x2dc;
    pub const FOG_COORD: i32 = 0x2e8;
    pub const TESS_COORD_X: i32 = 0x2f0;
    pub const TESS_COORD_Y: i32 = 0x2f4;
    pub const INSTANCE_ID: i32 = 0x2f8;
    pub const VERTEX_ID: i32 = 0x2fc;
    pub const TEX_COORD_COUNT: i32 = 10;
    pub const TEX_COORD_BASE: i32 = 0x300;
    pub const TEX_COORD_END: i32 = TEX_COORD_BASE + TEX_COORD_COUNT * 16;
    pub const VIEWPORT_MASK: i32 = 0x3a0;
    /// Polar (`nxnative`): Ampere/Maxwell barycentric coordinate attribute offset.
    pub const BARY_COORD_X: i32 = 0x3b4;
    pub const FRONT_FACING: i32 = 0x3fc;

    pub const USER_ATTRIBUTES_COUNT: i32 = 32;
    pub const USER_ATTRIBUTE_BASE: i32 = 0x80;
    pub const USER_ATTRIBUTE_END: i32 = USER_ATTRIBUTE_BASE + USER_ATTRIBUTES_COUNT * 16;

    pub const USER_ATTRIBUTE_PER_PATCH_BASE: i32 = 0x18;
    pub const USER_ATTRIBUTE_PER_PATCH_END: i32 = 0x200;
}

/// Summary of stage-interface IO features and user-defined attribute mask (`IoUsage.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IoUsage {
    used_features: FeatureFlags,
    pub clip_distances_written: u8,
    pub user_defined_map: i32,
}

impl IoUsage {
    #[inline]
    pub const fn new(
        used_features: FeatureFlags,
        clip_distances_written: u8,
        user_defined_map: i32,
    ) -> Self {
        Self {
            used_features,
            clip_distances_written,
            user_defined_map,
        }
    }

    #[inline]
    pub const fn uses_rt_layer(self) -> bool {
        self.used_features.contains(FeatureFlags::RT_LAYER)
    }

    #[inline]
    pub const fn uses_viewport_index(self) -> bool {
        self.used_features.contains(FeatureFlags::VIEWPORT_INDEX)
    }

    #[inline]
    pub const fn uses_viewport_mask(self) -> bool {
        self.used_features.contains(FeatureFlags::VIEWPORT_MASK)
    }

    #[inline]
    pub const fn combine(self, other: Self) -> Self {
        Self {
            used_features: FeatureFlags::from_bits_truncate(
                self.used_features.bits() | other.used_features.bits(),
            ),
            clip_distances_written: self.clip_distances_written | other.clip_distances_written,
            user_defined_map: self.user_defined_map | other.user_defined_map,
        }
    }
}

/// Tracks regular and per-patch user attribute reads/writes across pipeline stages (`AttributeUsage.cs`).
///
/// Uses `BTreeSet` / `BTreeMap` instead of hash collections so per-patch location
/// assignment order is strictly deterministic.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AttributeUsage {
    pub next_uses_fixed_func_attributes: bool,
    pub used_input_attributes: i32,
    pub used_output_attributes: i32,
    pub used_input_attributes_per_patch: BTreeSet<i32>,
    pub used_output_attributes_per_patch: BTreeSet<i32>,
    pub next_used_input_attributes_per_patch: BTreeSet<i32>,
    pub passthrough_attributes: i32,
    next_used_input_attributes: i32,
    this_used_input_attributes: i32,
    per_patch_attribute_locations: Option<BTreeMap<i32, i32>>,
    pub next_input_attributes_components: u128,
    pub this_input_attributes_components: u128,
}

impl AttributeUsage {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn set_input_user_attribute(&mut self, index: i32, component: i32) {
        let mask = 1i32.wrapping_shl(index as u32);
        self.used_input_attributes |= mask;
        self.this_used_input_attributes |= mask;
        let shift = (index.wrapping_mul(4).wrapping_add(component)) as u32;
        self.this_input_attributes_components |= 1u128.wrapping_shl(shift);
    }

    #[inline]
    pub fn set_input_user_attribute_per_patch(&mut self, index: i32) {
        self.used_input_attributes_per_patch.insert(index);
    }

    #[inline]
    pub fn set_output_user_attribute(&mut self, index: i32) {
        self.used_output_attributes |= 1i32.wrapping_shl(index as u32);
    }

    #[inline]
    pub fn set_output_user_attribute_per_patch(&mut self, index: i32) {
        self.used_output_attributes_per_patch.insert(index);
    }

    /// Merge input attribute usage from the immediately following graphics stage.
    pub fn merge_from_next_stage(
        &mut self,
        gp_passthrough: bool,
        next_uses_fixed_function_attributes: bool,
        next_stage: &mut Self,
        gpu_accessor: &mut dyn GpuAccessor,
    ) {
        self.next_input_attributes_components = next_stage.this_input_attributes_components;
        self.next_used_input_attributes_per_patch =
            next_stage.used_input_attributes_per_patch.clone();
        self.next_uses_fixed_func_attributes = next_uses_fixed_function_attributes;
        self.merge_output_user_attributes(
            gp_passthrough,
            next_stage.used_input_attributes,
            &next_stage.used_input_attributes_per_patch,
        );

        if !self.used_output_attributes_per_patch.is_empty() {
            // Regular and per-patch input/output locations cannot overlap, so assign
            // per-patch attributes to unused regular input/output locations.
            let mut locations_map = BTreeMap::new();
            let mut free_mask = !self.used_output_attributes;

            for &attr in &self.used_output_attributes_per_patch {
                let location = (free_mask as u32).trailing_zeros() as i32;
                if location == 32 {
                    gpu_accessor.log(&format!(
                        "No enough free locations for patch input/output 0x{attr:X}."
                    ));
                    break;
                }

                locations_map.insert(attr, location);
                free_mask &= !(1i32.wrapping_shl(location as u32));
            }

            next_stage.per_patch_attribute_locations = Some(locations_map.clone());
            self.per_patch_attribute_locations = Some(locations_map);
        }
    }

    fn merge_output_user_attributes(
        &mut self,
        gp_passthrough: bool,
        mask: i32,
        per_patch: &BTreeSet<i32>,
    ) {
        self.next_used_input_attributes = mask;

        if gp_passthrough {
            self.passthrough_attributes = mask & !self.used_output_attributes;
        } else {
            self.used_output_attributes |= mask;
            for &attr in per_patch {
                self.used_output_attributes_per_patch.insert(attr);
            }
        }
    }

    #[inline]
    pub fn get_per_patch_attribute_location(&self, index: i32) -> i32 {
        self.per_patch_attribute_locations
            .as_ref()
            .and_then(|map| map.get(&index).copied())
            .unwrap_or(index)
    }

    #[inline]
    pub fn is_used_output_attribute(&self, attr: i32) -> bool {
        if self.next_uses_fixed_func_attributes
            && (attribute_consts::USER_ATTRIBUTE_BASE..attribute_consts::USER_ATTRIBUTE_END)
                .contains(&attr)
        {
            let index = (attr - attribute_consts::USER_ATTRIBUTE_BASE) >> 4;
            return (self.next_used_input_attributes & 1i32.wrapping_shl(index as u32)) != 0;
        }

        true
    }

    pub fn get_free_user_attribute(&self, is_output: bool, index: i32) -> i32 {
        let mut use_mask = if is_output {
            self.next_used_input_attributes
        } else {
            self.this_used_input_attributes
        };
        let mut bit = -1i32;
        let mut remaining = index;

        while use_mask != -1 {
            bit = (!use_mask as u32).trailing_zeros() as i32;

            if bit == 32 {
                bit = -1;
                break;
            } else if remaining < 1 {
                break;
            }

            use_mask |= 1i32.wrapping_shl(bit as u32);
            remaining -= 1;
        }

        bit
    }

    #[inline]
    pub fn set_all_input_user_attributes(&mut self) {
        self.used_input_attributes |= constants::ALL_ATTRIBUTES_MASK;
        let shift = (128 - constants::MAX_ATTRIBUTES * 4) as u32;
        self.this_input_attributes_components |= (!0u128).wrapping_shr(shift);
    }

    #[inline]
    pub fn set_all_output_user_attributes(&mut self) {
        self.used_output_attributes |= constants::ALL_ATTRIBUTES_MASK;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_flags_and_attribute_consts_parity() {
        assert_eq!(FeatureFlags::NONE.bits(), 0);
        assert_eq!(FeatureFlags::FRAG_COORD_XY.bits(), 1 << 1);
        assert_eq!(FeatureFlags::DIRECT_CBE.bits(), 1 << 14);
        assert_eq!(attribute_consts::BARY_COORD_X, 0x3b4);
        assert_eq!(attribute_consts::USER_ATTRIBUTE_BASE, 0x80);
        assert_eq!(attribute_consts::USER_ATTRIBUTE_END, 0x280);
        assert_eq!(attribute_consts::TEX_COORD_END, 0x3a0);
    }

    #[test]
    fn io_usage_combine_and_queries() {
        let a = IoUsage::new(FeatureFlags::RT_LAYER, 0x03, 0x05);
        let b = IoUsage::new(
            FeatureFlags::VIEWPORT_INDEX | FeatureFlags::VIEWPORT_MASK,
            0x0c,
            0x10,
        );
        let c = a.combine(b);
        assert!(c.uses_rt_layer());
        assert!(c.uses_viewport_index());
        assert!(c.uses_viewport_mask());
        assert_eq!(c.clip_distances_written, 0x0f);
        assert_eq!(c.user_defined_map, 0x15);
    }

    #[test]
    fn attribute_usage_masks_and_free_slots() {
        let mut usage = AttributeUsage::new();
        usage.set_input_user_attribute(0, 2);
        usage.set_input_user_attribute(2, 0);
        assert_eq!(usage.used_input_attributes, 0b101);
        assert_eq!(usage.this_input_attributes_components, (1 << 2) | (1 << 8));
        assert_eq!(usage.get_free_user_attribute(false, 0), 1);
        assert_eq!(usage.get_free_user_attribute(false, 1), 3);

        usage.set_all_input_user_attributes();
        assert_eq!(usage.used_input_attributes, constants::ALL_ATTRIBUTES_MASK);
        // Constants.MaxAttributes == 16 -> 64 components (4 per attribute).
        assert_eq!(usage.this_input_attributes_components, u64::MAX as u128);
    }
}
