// SPDX-License-Identifier: MIT
//! Per-stage shader definitions, transform-feedback attribute mapping, and
//! vertex/geometry-as-compute resource reservations.
//!
//! Ported from:
//! - `Ryujinx.Graphics.Shader/Translation/ShaderDefinitions.cs` (including `NX-178`, `NX-179`)
//! - `Ryujinx.Graphics.Shader/Translation/ResourceReservations.cs`

use std::collections::BTreeMap;

use polar_xlate_decoders::DecodeStageInfo;
use polar_xlate_ir::{
    attribute_consts, AggregateType, AlphaTestOp, AttributeType, GpuAccessor, GpuGraphicsState,
    ImapPixelType, InputTopology, IoDefinition, IoUsage, IoVariable, OutputTopology,
    SetBindingPair, ShaderStage, StorageKind, TessPatchType, TessSpacing, TransformFeedbackOutput,
};

/// Constant buffer, storage buffer, and texture slot reservations for transform feedback
/// emulation and vertex/geometry-as-compute (`ResourceReservations.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceReservations {
    pub vertex_info_constant_buffer_binding: i32,
    pub vertex_output_storage_buffer_binding: i32,
    pub geometry_vertex_output_storage_buffer_binding: i32,
    pub geometry_index_output_storage_buffer_binding: i32,
    pub index_buffer_texture_binding: i32,
    pub topology_remap_buffer_texture_binding: i32,

    pub reserved_constant_buffers: i32,
    pub reserved_storage_buffers: i32,
    pub reserved_textures: i32,
    pub reserved_images: i32,
    pub geometry_input_fixed: bool,
    pub input_size_per_invocation: i32,
    pub output_size_per_invocation: i32,

    tfe_buffer_sb_base_binding: i32,
    vertex_buffer_texture_base_binding: i32,
    offsets: BTreeMap<IoDefinition, i32>,
}

impl ResourceReservations {
    pub const TFE_BUFFERS_COUNT: i32 = 4;
    pub const MAX_VERTEX_BUFFER_TEXTURES: i32 = 32;
    const TEXTURE_SET_INDEX: i32 = 2;

    pub fn new(is_transform_feedback_emulated: bool, vertex_as_compute: bool) -> Self {
        let mut reserved_constant_buffers = 1;
        let mut reserved_storage_buffers = 0;
        let mut reserved_textures = 0;
        let reserved_images = 0;

        let mut tfe_buffer_sb_base_binding = 0;
        if is_transform_feedback_emulated {
            tfe_buffer_sb_base_binding = reserved_storage_buffers;
            reserved_storage_buffers = Self::TFE_BUFFERS_COUNT;
        }

        let mut vertex_info_constant_buffer_binding = 0;
        let mut vertex_output_storage_buffer_binding = 0;
        let mut geometry_vertex_output_storage_buffer_binding = 0;
        let mut geometry_index_output_storage_buffer_binding = 0;
        let mut index_buffer_texture_binding = 0;
        let mut topology_remap_buffer_texture_binding = 0;
        let mut vertex_buffer_texture_base_binding = 0;

        if vertex_as_compute {
            vertex_info_constant_buffer_binding = reserved_constant_buffers;
            reserved_constant_buffers += 1;

            vertex_output_storage_buffer_binding = reserved_storage_buffers;
            reserved_storage_buffers += 1;

            geometry_vertex_output_storage_buffer_binding = reserved_storage_buffers;
            reserved_storage_buffers += 1;

            geometry_index_output_storage_buffer_binding = reserved_storage_buffers;
            reserved_storage_buffers += 1;

            index_buffer_texture_binding = reserved_textures;
            topology_remap_buffer_texture_binding = reserved_textures + 1;
            vertex_buffer_texture_base_binding = reserved_textures + 2;
            reserved_textures += 2 + Self::MAX_VERTEX_BUFFER_TEXTURES;
        }

        Self {
            vertex_info_constant_buffer_binding,
            vertex_output_storage_buffer_binding,
            geometry_vertex_output_storage_buffer_binding,
            geometry_index_output_storage_buffer_binding,
            index_buffer_texture_binding,
            topology_remap_buffer_texture_binding,
            reserved_constant_buffers,
            reserved_storage_buffers,
            reserved_textures,
            reserved_images,
            geometry_input_fixed: false,
            input_size_per_invocation: 0,
            output_size_per_invocation: 0,
            tfe_buffer_sb_base_binding,
            vertex_buffer_texture_base_binding,
            offsets: BTreeMap::new(),
        }
    }

    pub fn with_io_usage(
        gpu_accessor: &dyn GpuAccessor,
        is_transform_feedback_emulated: bool,
        vertex_as_compute: bool,
        vac_input: Option<IoUsage>,
        vac_output: IoUsage,
    ) -> Self {
        let mut res = Self::new(is_transform_feedback_emulated, vertex_as_compute);
        if vertex_as_compute {
            res.geometry_input_fixed = gpu_accessor.query_geometry_input_fixed();
            if let Some(input_usage) = vac_input {
                res.input_size_per_invocation = if res.geometry_input_fixed {
                    res.fill_geometry_input_map()
                } else {
                    res.fill_io_offset_map(gpu_accessor, StorageKind::Input, input_usage)
                };
            }
            res.output_size_per_invocation =
                res.fill_io_offset_map(gpu_accessor, StorageKind::Output, vac_output);
        }
        res
    }

    #[inline]
    pub const fn output_size_in_bytes_per_invocation(&self) -> i32 {
        self.output_size_per_invocation * 4
    }

    #[inline]
    pub fn offsets(&self) -> &BTreeMap<IoDefinition, i32> {
        &self.offsets
    }

    /// Matches `dmsh_geometry.py`: independent stages meet through the fixed 144-word Maxwell attribute map.
    fn fill_geometry_input_map(&mut self) -> i32 {
        for c in 0..4 {
            self.offsets.insert(
                IoDefinition::new(StorageKind::Input, IoVariable::Position, 0, c),
                c,
            );
        }
        self.offsets.insert(
            IoDefinition::new(StorageKind::Input, IoVariable::PointSize, 0, 0),
            4,
        );
        for c in 0..8 {
            self.offsets.insert(
                IoDefinition::new(StorageKind::Input, IoVariable::ClipDistance, 0, c),
                5 + c,
            );
        }
        self.offsets.insert(
            IoDefinition::new(StorageKind::Input, IoVariable::Layer, 0, 0),
            13,
        );
        self.offsets.insert(
            IoDefinition::new(StorageKind::Input, IoVariable::ViewportIndex, 0, 0),
            14,
        );
        for a in 0..32 {
            for c in 0..4 {
                self.offsets.insert(
                    IoDefinition::new(StorageKind::Input, IoVariable::UserDefined, a, c),
                    16 + 4 * a + c,
                );
            }
        }
        144
    }

    fn fill_io_offset_map(
        &mut self,
        gpu_accessor: &dyn GpuAccessor,
        storage_kind: StorageKind,
        vac_usage: IoUsage,
    ) -> i32 {
        let mut offset = 0i32;

        for c in 0..4 {
            self.offsets.insert(
                IoDefinition::new(storage_kind, IoVariable::Position, 0, c),
                offset,
            );
            offset += 1;
        }

        self.offsets.insert(
            IoDefinition::new(storage_kind, IoVariable::PointSize, 0, 0),
            offset,
        );
        offset += 1;

        let mut clip_map = vac_usage.clip_distances_written as u32;
        while clip_map != 0 {
            let index = clip_map.trailing_zeros() as i32;
            self.offsets.insert(
                IoDefinition::new(storage_kind, IoVariable::ClipDistance, 0, index),
                offset,
            );
            offset += 1;
            clip_map &= !(1u32 << (index as u32));
        }

        if vac_usage.uses_rt_layer() {
            self.offsets.insert(
                IoDefinition::new(storage_kind, IoVariable::Layer, 0, 0),
                offset,
            );
            offset += 1;
        }

        if vac_usage.uses_viewport_index()
            && gpu_accessor.query_host_supports_viewport_index_vertex_tessellation()
        {
            self.offsets.insert(
                IoDefinition::new(storage_kind, IoVariable::ViewportIndex, 0, 0),
                offset,
            );
            offset += 1;
        }

        if vac_usage.uses_viewport_mask() && gpu_accessor.query_host_supports_viewport_mask() {
            self.offsets.insert(
                IoDefinition::new(storage_kind, IoVariable::ViewportMask, 0, 0),
                offset,
            );
            offset += 1;
        }

        let mut user_map = vac_usage.user_defined_map as u32;
        while user_map != 0 {
            let location = user_map.trailing_zeros() as i32;
            for c in 0..4 {
                self.offsets.insert(
                    IoDefinition::new(storage_kind, IoVariable::UserDefined, location, c),
                    offset,
                );
                offset += 1;
            }
            user_map &= !(1u32 << (location as u32));
        }

        offset
    }

    #[inline]
    pub const fn is_vector_or_array_variable(variable: IoVariable) -> bool {
        matches!(variable, IoVariable::ClipDistance | IoVariable::Position)
    }

    #[inline]
    pub const fn get_tfe_buffer_storage_buffer_binding(&self, buffer_index: i32) -> i32 {
        self.tfe_buffer_sb_base_binding + buffer_index
    }

    #[inline]
    pub const fn get_vertex_buffer_texture_binding(&self, va_location: i32) -> i32 {
        self.vertex_buffer_texture_base_binding + va_location
    }

    #[inline]
    pub const fn get_vertex_buffer_texture_set_and_binding(
        &self,
        va_location: i32,
    ) -> SetBindingPair {
        SetBindingPair::new(
            Self::TEXTURE_SET_INDEX,
            self.get_vertex_buffer_texture_binding(va_location),
        )
    }

    #[inline]
    pub const fn get_index_buffer_texture_set_and_binding(&self) -> SetBindingPair {
        SetBindingPair::new(Self::TEXTURE_SET_INDEX, self.index_buffer_texture_binding)
    }

    #[inline]
    pub const fn get_topology_remap_buffer_texture_set_and_binding(&self) -> SetBindingPair {
        SetBindingPair::new(
            Self::TEXTURE_SET_INDEX,
            self.topology_remap_buffer_texture_binding,
        )
    }

    #[inline]
    pub fn try_get_offset(
        &self,
        storage_kind: StorageKind,
        io_variable: IoVariable,
        location: i32,
        component: i32,
    ) -> Option<i32> {
        self.offsets
            .get(&IoDefinition::new(
                storage_kind,
                io_variable,
                location,
                component,
            ))
            .copied()
    }

    #[inline]
    pub fn try_get_user_offset(
        &self,
        storage_kind: StorageKind,
        location: i32,
        component: i32,
    ) -> Option<i32> {
        self.try_get_offset(storage_kind, IoVariable::UserDefined, location, component)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct TransformFeedbackVariable {
    io_variable: IoVariable,
    location: i32,
    component: i32,
}

/// Per-stage shader definitions and state (`ShaderDefinitions.cs`).
#[derive(Debug, Clone, PartialEq)]
pub struct ShaderDefinitions {
    graphics_state: GpuGraphicsState,
    pub stage: ShaderStage,

    pub compute_local_size_x: i32,
    pub compute_local_size_y: i32,
    pub compute_local_size_z: i32,

    pub gp_passthrough: bool,
    pub last_in_vertex_pipeline: bool,

    /// Polar `nxnative` (`NX-178`): header output words (`ShaderHeader::output_words`)
    /// and per-patch attribute word count for hull shaders writing directly to CBE (`DirectCbeWrites`).
    pub output_words: Vec<i32>,
    pub per_patch_attribute_count: i32,

    pub threads_per_input_primitive: i32,
    pub output_topology: OutputTopology,
    pub max_output_vertices: i32,

    pub imap_types: Vec<ImapPixelType>,
    pub ia_indexing: bool,
    pub oa_indexing: bool,

    pub omap_targets: i32,
    pub omap_sample_mask: bool,
    pub omap_depth: bool,

    pub supports_scaled_vertex_formats: bool,
    pub transform_feedback_enabled: bool,
    transform_feedback_outputs: Vec<TransformFeedbackOutput>,
    transform_feedback_definitions: BTreeMap<TransformFeedbackVariable, TransformFeedbackOutput>,
}

impl ShaderDefinitions {
    pub fn new_compute(
        stage: ShaderStage,
        compute_local_size_x: i32,
        compute_local_size_y: i32,
        compute_local_size_z: i32,
    ) -> Self {
        Self {
            graphics_state: GpuGraphicsState::default(),
            stage,
            compute_local_size_x,
            compute_local_size_y,
            compute_local_size_z,
            gp_passthrough: false,
            last_in_vertex_pipeline: false,
            output_words: Vec::new(),
            per_patch_attribute_count: 0,
            threads_per_input_primitive: 0,
            output_topology: OutputTopology::PointList,
            max_output_vertices: 0,
            imap_types: Vec::new(),
            ia_indexing: false,
            oa_indexing: false,
            omap_targets: 0,
            omap_sample_mask: false,
            omap_depth: false,
            supports_scaled_vertex_formats: false,
            transform_feedback_enabled: false,
            transform_feedback_outputs: Vec::new(),
            transform_feedback_definitions: BTreeMap::new(),
        }
    }

    pub fn new_transform_feedback(
        stage: ShaderStage,
        transform_feedback_vec_map: u64,
        transform_feedback_outputs: Option<Vec<TransformFeedbackOutput>>,
    ) -> Self {
        let mut defs = Self::new_compute(stage, 0, 0, 0);
        if let Some(outputs) = transform_feedback_outputs {
            defs.transform_feedback_enabled = true;
            defs.transform_feedback_outputs = outputs;
            defs.populate_transform_feedback_definitions(transform_feedback_vec_map);
        }
        defs
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_graphics(
        stage: ShaderStage,
        graphics_state: GpuGraphicsState,
        gp_passthrough: bool,
        threads_per_input_primitive: i32,
        output_topology: OutputTopology,
        max_output_vertices: i32,
        imap_types: Vec<ImapPixelType>,
        omap_targets: i32,
        omap_sample_mask: bool,
        omap_depth: bool,
        supports_scaled_vertex_formats: bool,
        transform_feedback_vec_map: u64,
        transform_feedback_outputs: Option<Vec<TransformFeedbackOutput>>,
    ) -> Self {
        // Native geometry passthrough inherits the input primitive; its SPH output
        // declaration is unused. Compute emulation must expose the same primitive.
        let resolved_output_topology = if gp_passthrough {
            match graphics_state.topology {
                InputTopology::Points => OutputTopology::PointList,
                InputTopology::Lines | InputTopology::LinesAdjacency => OutputTopology::LineStrip,
                _ => OutputTopology::TriangleStrip,
            }
        } else {
            output_topology
        };
        let resolved_max_output_vertices = if gp_passthrough {
            graphics_state.topology.input_vertex_count_no_adjacency()
        } else {
            max_output_vertices
        };
        let last_in_vertex_pipeline = (stage as u8) < (ShaderStage::Fragment as u8);
        let tfb_enabled = transform_feedback_outputs.is_some();

        let mut defs = Self {
            graphics_state,
            stage,
            compute_local_size_x: 0,
            compute_local_size_y: 0,
            compute_local_size_z: 0,
            gp_passthrough,
            last_in_vertex_pipeline,
            output_words: Vec::new(),
            per_patch_attribute_count: 0,
            threads_per_input_primitive,
            output_topology: resolved_output_topology,
            max_output_vertices: resolved_max_output_vertices,
            imap_types,
            ia_indexing: false,
            oa_indexing: false,
            omap_targets,
            omap_sample_mask,
            omap_depth,
            supports_scaled_vertex_formats,
            transform_feedback_enabled: tfb_enabled,
            transform_feedback_outputs: transform_feedback_outputs.unwrap_or_default(),
            transform_feedback_definitions: BTreeMap::new(),
        };

        if defs.transform_feedback_enabled {
            defs.populate_transform_feedback_definitions(transform_feedback_vec_map);
        }

        defs
    }

    /// Build a [`DecodeStageInfo`] bridge for `polar-xlate-decoders`.
    pub fn to_decode_stage_info(&self) -> DecodeStageInfo {
        DecodeStageInfo {
            stage: self.stage,
            output_words: self.output_words.clone(),
            input_indexing: self.ia_indexing,
            output_indexing: self.oa_indexing,
        }
    }

    /// Sync indexing flags back from `DecodeStageInfo` after decoding.
    pub fn apply_decode_stage_info(&mut self, info: &DecodeStageInfo) {
        if info.input_indexing {
            self.enable_input_indexing();
        }
        if info.output_indexing {
            self.enable_output_indexing();
        }
    }

    #[inline]
    pub const fn tess_cw(&self) -> bool {
        self.graphics_state.tess_cw
    }

    #[inline]
    pub const fn tess_patch_type(&self) -> TessPatchType {
        self.graphics_state.tess_patch_type
    }

    #[inline]
    pub const fn tess_spacing(&self) -> TessSpacing {
        self.graphics_state.tess_spacing
    }

    #[inline]
    pub const fn alpha_to_coverage_dither_enable(&self) -> bool {
        self.graphics_state.alpha_to_coverage_enable
            && self.graphics_state.alpha_to_coverage_dither_enable
    }

    #[inline]
    pub const fn viewport_transform_disable(&self) -> bool {
        self.graphics_state.viewport_transform_disable
    }

    #[inline]
    pub const fn depth_mode(&self) -> bool {
        self.graphics_state.depth_mode
    }

    #[inline]
    pub const fn point_size(&self) -> f32 {
        self.graphics_state.point_size
    }

    #[inline]
    pub const fn alpha_test_compare(&self) -> AlphaTestOp {
        self.graphics_state.alpha_test_compare
    }

    #[inline]
    pub const fn alpha_test_reference(&self) -> f32 {
        self.graphics_state.alpha_test_reference
    }

    #[inline]
    pub const fn input_topology(&self) -> InputTopology {
        self.graphics_state.topology
    }

    #[inline]
    pub const fn dual_source_blend(&self) -> bool {
        self.graphics_state.dual_source_blend_enable
    }

    #[inline]
    pub const fn early_z_force(&self) -> bool {
        self.graphics_state.early_z_force
    }

    #[inline]
    pub const fn y_negate_enabled(&self) -> bool {
        self.graphics_state.y_negate_enabled
    }

    #[inline]
    pub const fn origin_upper_left(&self) -> bool {
        self.graphics_state.origin_upper_left
    }

    #[inline]
    pub const fn halve_primitive_id(&self) -> bool {
        self.graphics_state.halve_primitive_id
    }

    #[inline]
    pub fn enable_input_indexing(&mut self) {
        self.ia_indexing = true;
    }

    #[inline]
    pub fn enable_output_indexing(&mut self) {
        self.oa_indexing = true;
    }

    fn populate_transform_feedback_definitions(&mut self, mut tfb_vec_map: u64) {
        while tfb_vec_map != 0 {
            let vec_index = tfb_vec_map.trailing_zeros() as i32;
            for sub_index in 0..4 {
                let word_offset = (vec_index * 4 + sub_index) as usize;
                let byte_offset = (word_offset as i32) * 4;

                let Some(&tfb_out) = self.transform_feedback_outputs.get(word_offset) else {
                    continue;
                };
                if tfb_out.valid {
                    let (io_variable, location) = self.get_output_io_variable(byte_offset);
                    let component = if self.has_per_location_input_or_output_component(
                        io_variable,
                        location,
                        sub_index,
                        true,
                    ) {
                        sub_index
                    } else {
                        0
                    };

                    let key = TransformFeedbackVariable {
                        io_variable,
                        location,
                        component,
                    };
                    self.transform_feedback_definitions
                        .entry(key)
                        .or_insert(tfb_out);
                }
            }
            tfb_vec_map &= !(1u64 << (vec_index as u32));
        }
    }

    /// Map a guest attribute byte offset to `(IoVariable, location)` for outputs
    /// (`AttributeMap.GetIoVariable(ShaderDefinitions, int, out int)`).
    pub fn get_output_io_variable(&self, offset: i32) -> (IoVariable, i32) {
        let stage = self.stage;
        let is_vtg = stage.is_vtg();

        let (base_offset, raw_io, valid_output) = match offset {
            0x060 => (
                0x060,
                IoVariable::PrimitiveId,
                stage == ShaderStage::Geometry,
            ),
            0x064 => (0x064, IoVariable::Layer, is_vtg),
            0x068 => (0x068, IoVariable::ViewportIndex, is_vtg),
            0x06c => (0x06c, IoVariable::PointSize, is_vtg),
            0x070..=0x07c if (offset & 3) == 0 => (0x070, IoVariable::Position, is_vtg),
            0x080..=0x27c if (offset & 3) == 0 => (0x080, IoVariable::UserDefined, is_vtg),
            0x280..=0x28c if (offset & 3) == 0 => (0x280, IoVariable::FrontColorDiffuse, is_vtg),
            0x290..=0x29c if (offset & 3) == 0 => (0x290, IoVariable::FrontColorSpecular, is_vtg),
            0x2a0..=0x2ac if (offset & 3) == 0 => (0x2a0, IoVariable::BackColorDiffuse, is_vtg),
            0x2b0..=0x2bc if (offset & 3) == 0 => (0x2b0, IoVariable::BackColorSpecular, is_vtg),
            0x2c0..=0x2dc if (offset & 3) == 0 => (0x2c0, IoVariable::ClipDistance, is_vtg),
            0x2e8 => (0x2e8, IoVariable::FogCoord, is_vtg),
            0x300..=0x30c if (offset & 3) == 0 => (0x300, IoVariable::TextureCoord, is_vtg),
            0x3a0 => (0x3a0, IoVariable::ViewportMask, is_vtg),
            _ => return (IoVariable::Invalid, 0),
        };

        if !valid_output {
            return (IoVariable::Invalid, 0);
        }

        let location = if self.has_per_location_input_or_output(raw_io, true) {
            (offset - base_offset) / 16
        } else {
            0
        };

        let resolved_io = if raw_io == IoVariable::Position && stage == ShaderStage::Fragment {
            IoVariable::FragmentCoord
        } else {
            raw_io
        };

        (resolved_io, location)
    }

    pub fn try_get_transform_feedback_output(
        &self,
        io_variable: IoVariable,
        location: i32,
        component: i32,
    ) -> Option<TransformFeedbackOutput> {
        if !self.has_any_transform_feedback_outputs() {
            return None;
        }
        let key = TransformFeedbackVariable {
            io_variable,
            location,
            component,
        };
        self.transform_feedback_definitions.get(&key).copied()
    }

    #[inline]
    fn has_any_transform_feedback_outputs(&self) -> bool {
        self.transform_feedback_enabled
            && (self.last_in_vertex_pipeline || self.stage == ShaderStage::Fragment)
    }

    #[inline]
    pub const fn has_transform_feedback_outputs(&self, is_output: bool) -> bool {
        self.transform_feedback_enabled
            && ((is_output && self.last_in_vertex_pipeline)
                || (!is_output && matches!(self.stage, ShaderStage::Fragment)))
    }

    /// Polar `nxnative` (`NX-179`): `UserDefinedPerVertex` (LDTRAM) inputs are per-location.
    #[inline]
    pub const fn has_per_location_input_or_output(
        &self,
        io_variable: IoVariable,
        is_output: bool,
    ) -> bool {
        if matches!(io_variable, IoVariable::UserDefined) {
            return (!is_output && !self.ia_indexing) || (is_output && !self.oa_indexing);
        }
        matches!(io_variable, IoVariable::FragmentOutputColor)
            || (matches!(io_variable, IoVariable::UserDefinedPerVertex) && !is_output)
    }

    pub fn has_per_location_input_or_output_component(
        &self,
        io_variable: IoVariable,
        location: i32,
        component: i32,
        is_output: bool,
    ) -> bool {
        if io_variable != IoVariable::UserDefined || !self.has_transform_feedback_outputs(is_output)
        {
            return false;
        }
        self.get_transform_feedback_output_components(location, component) == 1
    }

    #[inline]
    pub fn get_transform_feedback_output(&self, word_offset: usize) -> TransformFeedbackOutput {
        self.transform_feedback_outputs
            .get(word_offset)
            .copied()
            .unwrap_or_default()
    }

    #[inline]
    pub fn get_transform_feedback_output_at(
        &self,
        location: i32,
        component: i32,
    ) -> TransformFeedbackOutput {
        let word_offset =
            ((attribute_consts::USER_ATTRIBUTE_BASE / 4) + location * 4 + component) as usize;
        self.get_transform_feedback_output(word_offset)
    }

    pub fn get_transform_feedback_output_components(&self, location: i32, component: i32) -> i32 {
        let base_index = ((attribute_consts::USER_ATTRIBUTE_BASE / 4) + location * 4) as usize;
        let index = base_index + (component as usize);
        let mut count = 1usize;

        while count < 4 {
            let prev = self.get_transform_feedback_output(base_index + count - 1);
            let curr = self.get_transform_feedback_output(base_index + count);
            if !prev.valid || !curr.valid || prev.offset + 4 != curr.offset {
                break;
            }
            count += 1;
        }

        if base_index + count <= index {
            return 1;
        }
        count as i32
    }

    pub fn get_fragment_output_color_type(&self, location: usize) -> AggregateType {
        let elem = self
            .graphics_state
            .fragment_output_types
            .get(location)
            .and_then(|ty| ty.aggregate().ok())
            .unwrap_or(AggregateType::FP32);
        AggregateType::VECTOR4 | elem
    }

    pub fn get_user_defined_type(&self, location: usize, is_output: bool) -> AggregateType {
        if (!is_output && self.ia_indexing) || (is_output && self.oa_indexing) {
            return AggregateType::ARRAY | AggregateType::VECTOR4 | AggregateType::FP32;
        }
        let elem = if self.stage == ShaderStage::Vertex && !is_output {
            self.graphics_state
                .attribute_types
                .get(location)
                .and_then(|ty| ty.as_aggregate(self.supports_scaled_vertex_formats).ok())
                .unwrap_or(AggregateType::FP32)
        } else {
            AggregateType::FP32
        };
        AggregateType::VECTOR4 | elem
    }

    #[inline]
    pub fn get_attribute_type(&self, location: usize) -> AttributeType {
        self.graphics_state
            .attribute_types
            .get(location)
            .copied()
            .unwrap_or(AttributeType::FLOAT)
    }

    #[inline]
    pub fn is_attribute_sint(&self, location: usize) -> bool {
        let raw = self.get_attribute_type(location).bits() & !AttributeType::ANY_PACKED.bits();
        raw == AttributeType::SINT.bits()
    }

    #[inline]
    pub fn is_attribute_packed(&self, location: usize) -> bool {
        self.get_attribute_type(location)
            .contains(AttributeType::PACKED)
    }

    #[inline]
    pub fn is_attribute_packed_rgb10a2_signed(&self, location: usize) -> bool {
        self.get_attribute_type(location)
            .contains(AttributeType::PACKED_RGB10A2_SIGNED)
    }

    pub fn get_geometry_output_index_buffer_stride_per_instance(&self, fixed_input: bool) -> i32 {
        if fixed_input {
            return self.max_output_vertices * 2;
        }
        let extra = match self.output_topology {
            OutputTopology::LineStrip => self.max_output_vertices / 2,
            OutputTopology::TriangleStrip => self.max_output_vertices / 3,
            _ => self.max_output_vertices,
        };
        self.max_output_vertices + extra
    }

    pub fn get_geometry_output_index_buffer_stride(&self, fixed_input: bool) -> i32 {
        self.get_geometry_output_index_buffer_stride_per_instance(fixed_input)
            * self.threads_per_input_primitive
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use polar_xlate_ir::{FeatureFlags, PolarAccessor, XlateJob};

    #[test]
    fn shader_definitions_nxnative_and_passthrough_parity() {
        let gs = GpuGraphicsState {
            topology: InputTopology::TrianglesAdjacency,
            ..Default::default()
        };

        let mut defs = ShaderDefinitions::new_graphics(
            ShaderStage::Geometry,
            gs,
            true,
            2,
            OutputTopology::PointList,
            16,
            Vec::new(),
            0,
            false,
            false,
            false,
            0,
            None,
        );
        // Geometry passthrough overrides topology -> TriangleStrip and max_output_vertices -> 3.
        assert_eq!(defs.output_topology, OutputTopology::TriangleStrip);
        assert_eq!(defs.max_output_vertices, 3);
        assert_eq!(defs.get_geometry_output_index_buffer_stride(false), 8);
        assert_eq!(defs.get_geometry_output_index_buffer_stride(true), 12);

        // NX-178: OutputWords + PerPatchAttributeCount bridge to DecodeStageInfo.
        defs.output_words = vec![0x80, 0x90];
        defs.per_patch_attribute_count = 4;
        let mut info = defs.to_decode_stage_info();
        assert_eq!(info.output_words, vec![0x80, 0x90]);
        info.enable_input_indexing();
        defs.apply_decode_stage_info(&info);
        assert!(defs.ia_indexing);
        assert!(!defs.oa_indexing);

        // NX-179: UserDefinedPerVertex (LDTRAM) inputs are per-location; outputs are not.
        assert!(defs.has_per_location_input_or_output(IoVariable::UserDefinedPerVertex, false));
        assert!(!defs.has_per_location_input_or_output(IoVariable::UserDefinedPerVertex, true));
        assert!(defs.has_per_location_input_or_output(IoVariable::FragmentOutputColor, true));
    }

    #[test]
    fn resource_reservations_tfe_and_vac_layout_parity() {
        let res = ResourceReservations::new(true, true);
        assert_eq!(res.reserved_constant_buffers, 2);
        assert_eq!(res.reserved_storage_buffers, 7);
        assert_eq!(res.reserved_textures, 34);
        assert_eq!(res.get_tfe_buffer_storage_buffer_binding(2), 2);
        assert_eq!(res.get_vertex_buffer_texture_binding(5), 7);

        let job = XlateJob::default();
        let acc = PolarAccessor::new(&[], &job, None, None);
        let io_in = IoUsage::new(FeatureFlags::RT_LAYER, 0b11, 0b101);
        let io_out = IoUsage::new(FeatureFlags::NONE, 0, 0b1);
        let vac = ResourceReservations::with_io_usage(&acc, false, true, Some(io_in), io_out);
        // Position(4) + PointSize(1) + ClipDistance(2) + Layer(1) + 2 user attrs * 4 = 16 words.
        assert_eq!(vac.input_size_per_invocation, 16);
        // Position(4) + PointSize(1) + 1 user attr * 4 = 9 words -> 36 bytes.
        assert_eq!(vac.output_size_per_invocation, 9);
        assert_eq!(vac.output_size_in_bytes_per_invocation(), 36);
        assert_eq!(vac.try_get_user_offset(StorageKind::Input, 2, 1), Some(13));
    }
}
