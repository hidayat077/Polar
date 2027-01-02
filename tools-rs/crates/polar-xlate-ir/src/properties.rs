// SPDX-License-Identifier: MIT
//! Structured-IR resource declarations and shader properties shared across
//! `polar-xlate-opt`, `polar-xlate-emit`, and `polar-xlate-spv`.
//!
//! Ported from:
//! - `StructuredIr/BufferLayout.cs`
//! - `StructuredIr/BufferDefinition.cs`
//! - `StructuredIr/MemoryDefinition.cs`
//! - `StructuredIr/TextureDefinition.cs`
//! - `StructuredIr/IoDefinition.cs`
//! - `StructuredIr/SharedSpillInfo.cs`
//! - `StructuredIr/MeshShaderInfo.cs`
//! - `StructuredIr/ShaderProperties.cs`
//! - `Translation/TransformFeedbackOutput.cs`

use std::collections::{BTreeMap, BTreeSet};

use crate::accessor::GpuAccessor;
use crate::flags::{AggregateType, SamplerType, TextureUsageFlags, TranslationFlags};
use crate::ir::{IoVariable, StorageKind};
use crate::types::{constants, SetBindingPair, StructureType, TextureFormat};
use crate::{XlateError, XlateResult};

/// Memory layout convention for declared uniform/storage buffers (`BufferLayout.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum BufferLayout {
    Std140 = 0,
    Std430 = 1,
}

/// Declared uniform or storage buffer interface block (`BufferDefinition.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferDefinition {
    pub layout: BufferLayout,
    pub set: i32,
    pub binding: i32,
    pub name: String,
    pub ty: StructureType,
}

impl BufferDefinition {
    pub fn new(
        layout: BufferLayout,
        set: i32,
        binding: i32,
        name: impl Into<String>,
        ty: StructureType,
    ) -> Self {
        Self {
            layout,
            set,
            binding,
            name: name.into(),
            ty,
        }
    }
}

/// Declared local (private) or shared (workgroup) memory variable (`MemoryDefinition.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryDefinition {
    pub name: String,
    pub ty: AggregateType,
    pub array_length: i32,
    /// Polar (`nxnative`): emit a SPIR-V null initializer so the memory starts at zero per invocation.
    pub zero_init: bool,
}

impl MemoryDefinition {
    pub fn new(
        name: impl Into<String>,
        ty: AggregateType,
        array_length: i32,
        zero_init: bool,
    ) -> Self {
        Self {
            name: name.into(),
            ty,
            array_length,
            zero_init,
        }
    }
}

/// Declared sampled texture or storage image binding (`TextureDefinition.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextureDefinition {
    pub set: i32,
    pub binding: i32,
    pub array_length: i32,
    pub separate: bool,
    pub name: String,
    pub ty: SamplerType,
    pub format: TextureFormat,
    pub flags: TextureUsageFlags,
}

impl TextureDefinition {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        set: i32,
        binding: i32,
        array_length: i32,
        separate: bool,
        name: impl Into<String>,
        ty: SamplerType,
        format: TextureFormat,
        flags: TextureUsageFlags,
    ) -> Self {
        Self {
            set,
            binding,
            array_length,
            separate,
            name: name.into(),
            ty,
            format,
            flags,
        }
    }

    pub fn simple(set: i32, binding: i32, name: impl Into<String>, ty: SamplerType) -> Self {
        Self::new(
            set,
            binding,
            1,
            false,
            name,
            ty,
            TextureFormat::Unknown,
            TextureUsageFlags::NONE,
        )
    }

    #[inline]
    pub fn with_flag(&self, flag: TextureUsageFlags) -> Self {
        let mut copy = self.clone();
        copy.flags |= flag;
        copy
    }
}

/// Identifies a single stage input/output variable component (`IoDefinition.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IoDefinition {
    pub storage_kind: StorageKind,
    pub io_variable: IoVariable,
    pub location: i32,
    pub component: i32,
}

impl IoDefinition {
    #[inline]
    pub const fn new(
        storage_kind: StorageKind,
        io_variable: IoVariable,
        location: i32,
        component: i32,
    ) -> Self {
        Self {
            storage_kind,
            io_variable,
            location,
            component,
        }
    }
}

/// Transform feedback output mapping for one vertex attribute word (`TransformFeedbackOutput.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TransformFeedbackOutput {
    pub valid: bool,
    pub buffer: i32,
    pub offset: i32,
    pub stride: i32,
}

impl TransformFeedbackOutput {
    #[inline]
    pub const fn new(buffer: i32, offset: i32, stride: i32) -> Self {
        Self {
            valid: true,
            buffer,
            offset,
            stride,
        }
    }
}

/// Polar (`nxnative`): compute shared memory spilled to a host-bound storage buffer
/// when the program exceeds `QueryHostComputeSharedMemoryMax` (`SharedSpillInfo.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedSpillInfo {
    pub memory_id: i32,
    pub binding: i32,
    pub words: i32,
}

impl SharedSpillInfo {
    #[inline]
    pub const fn new(memory_id: i32, binding: i32, words: i32) -> Self {
        Self {
            memory_id,
            binding,
            words,
        }
    }
}

/// Polar (`nxnative`, after azmasm/switch2mac, MIT): Switch 2 NVN2 task/mesh program
/// layout and stage memory identifiers (`MeshShaderInfo.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshShaderInfo {
    pub is_task: bool,
    pub max_vertices: i32,
    pub max_primitives: i32,
    pub payload_bytes: i32,
    pub payload_words: i32,
    pub planes: Vec<i32>,
    pub primitive_planes: Vec<i32>,
    pub pad_locations: Vec<i32>,
    pub primitive_words: i32,
    pub primitive_vertices: i32,
    pub gl_depth_spec_id: i32,
    pub payload_memory_id: i32,
    pub plane_memory_id: i32,
    pub primitive_memory_id: i32,
}

impl MeshShaderInfo {
    pub const PAYLOAD_NAME: &'static str = "task_payload";
    /// A per-primitive value no output takes (its stores are dropped).
    pub const NO_OUTPUT: i32 = -3;
    /// Point size plane code (SPH output map system value at attribute 0x6c); per-vertex only.
    pub const POINT_SIZE_PLANE: i32 = 4 + 4 * 32;

    pub fn new(is_task: bool, layout: &[i32], primitive_vertices: i32) -> XlateResult<Self> {
        if layout.len() < 3 {
            let kind = if is_task { "task" } else { "mesh" };
            return Err(XlateError::UnsupportedOpcode(format!(
                "{kind} program without a mesh layout (job \"mesh\": max vertices, max primitives, payload bytes, planes ...)"
            )));
        }

        let max_vertices = layout[0];
        let max_primitives = layout[1];
        let payload_bytes = layout[2];

        let prim_split = layout[3..].iter().position(|&v| v == -1).map(|i| i + 3);
        let pad_split = layout[3..].iter().position(|&v| v == -2).map(|i| i + 3);
        let end = layout.len();
        let plane_end = prim_split.or(pad_split).unwrap_or(end);
        let prim_end = pad_split.unwrap_or(end);

        let planes = layout[3..plane_end].to_vec();
        let primitive_planes = match prim_split {
            Some(s) if s < prim_end => layout[s + 1..prim_end].to_vec(),
            _ => Vec::new(),
        };
        let pad_locations = match pad_split {
            Some(s) if s < end => layout[s + 1..end].to_vec(),
            _ => Vec::new(),
        };

        let is_mesh = !is_task;
        let points = is_mesh && primitive_vertices == 1;

        if is_mesh {
            if !(1..=256).contains(&max_vertices) || !(1..=256).contains(&max_primitives) {
                return Err(XlateError::UnsupportedOpcode(format!(
                    "mesh program with {max_vertices} vertices / {max_primitives} primitives at most (1-256 each)"
                )));
            }

            let bad_plane = planes
                .iter()
                .any(|&p| !(0..=Self::POINT_SIZE_PLANE).contains(&p));
            let bad_prim_plane = primitive_planes
                .iter()
                .any(|&p| p != Self::NO_OUTPUT && !(4..Self::POINT_SIZE_PLANE).contains(&p));
            let bad_pad = pad_locations.iter().any(|&g| !(0..32).contains(&g));

            let unique_planes: BTreeSet<i32> = planes.iter().copied().collect();
            let non_dropped_prims: Vec<i32> = primitive_planes
                .iter()
                .copied()
                .filter(|&p| p != Self::NO_OUTPUT)
                .collect();
            let unique_prims: BTreeSet<i32> = non_dropped_prims.iter().copied().collect();

            if bad_plane
                || bad_prim_plane
                || bad_pad
                || unique_planes.len() != planes.len()
                || unique_prims.len() != non_dropped_prims.len()
            {
                return Err(XlateError::UnsupportedOpcode(format!(
                    "mesh layout with a plane code out of range or repeated ({layout:?})"
                )));
            }

            if !matches!(primitive_vertices, 1 | 3) {
                return Err(XlateError::UnsupportedOpcode(format!(
                    "mesh program with {primitive_vertices} vertices per primitive (job \"mesh_topology\": 1 points, 3 triangles)"
                )));
            }

            if points && !planes.contains(&Self::POINT_SIZE_PLANE) {
                return Err(XlateError::UnsupportedOpcode(format!(
                    "point mesh program without a point size plane ({layout:?})"
                )));
            }

            let v_locs: BTreeSet<i32> = planes
                .iter()
                .copied()
                .filter(|&p| (4..Self::POINT_SIZE_PLANE).contains(&p))
                .map(|p| (p - 4) >> 2)
                .chain(pad_locations.iter().copied())
                .collect();
            let p_locs: BTreeSet<i32> = non_dropped_prims.iter().map(|&p| (p - 4) >> 2).collect();
            if v_locs.intersection(&p_locs).next().is_some() {
                return Err(XlateError::UnsupportedOpcode(format!(
                    "mesh layout with a generic location both per vertex and per primitive ({layout:?})"
                )));
            }
        } else if !planes.is_empty() || !primitive_planes.is_empty() || !pad_locations.is_empty() {
            return Err(XlateError::UnsupportedOpcode(
                "task program with mesh output planes in its layout".to_owned(),
            ));
        }

        let payload_words = power_of_two(4.max((payload_bytes + 3) / 4));
        let primitive_words = power_of_two(4 + primitive_vertices * 1.max(max_primitives));

        Ok(Self {
            is_task,
            max_vertices,
            max_primitives,
            payload_bytes,
            payload_words,
            planes,
            primitive_planes,
            pad_locations,
            primitive_words,
            primitive_vertices,
            gl_depth_spec_id: -1,
            payload_memory_id: -1,
            plane_memory_id: -1,
            primitive_memory_id: -1,
        })
    }

    pub fn create(
        flags: TranslationFlags,
        gpu_accessor: &dyn GpuAccessor,
    ) -> XlateResult<Option<Self>> {
        let task = flags.contains(TranslationFlags::TASK_SHADER);
        let mesh = flags.contains(TranslationFlags::MESH_SHADER);
        if !task && !mesh {
            return Ok(None);
        }
        if task && mesh {
            return Err(XlateError::UnsupportedOpcode(
                "a program cannot be both a task and a mesh program".to_owned(),
            ));
        }
        let layout = gpu_accessor.query_mesh_shader_layout().unwrap_or(&[]);
        let prim_verts = if task {
            3
        } else {
            gpu_accessor.query_mesh_shader_topology()
        };
        let mut info = Self::new(task, layout, prim_verts)?;
        info.gl_depth_spec_id = gpu_accessor.query_mesh_shader_gl_depth_spec_id();
        Ok(Some(info))
    }

    #[inline]
    pub const fn is_mesh(&self) -> bool {
        !self.is_task
    }

    #[inline]
    pub const fn points(&self) -> bool {
        !self.is_task && self.primitive_vertices == 1
    }

    #[inline]
    pub const fn chunks(n: i32) -> i32 {
        (n + 31) / 32
    }

    #[inline]
    pub fn vertex_chunk_words(&self) -> i32 {
        (self.planes.len() as i32) * 32
    }

    #[inline]
    pub fn primitive_base_word(&self) -> i32 {
        Self::chunks(self.max_vertices) * self.vertex_chunk_words()
    }

    #[inline]
    pub fn primitive_chunk_words(&self) -> i32 {
        (self.primitive_planes.len() as i32) * 32
    }

    #[inline]
    pub fn plane_words(&self) -> i32 {
        self.primitive_base_word()
            + Self::chunks(self.max_primitives) * self.primitive_chunk_words()
    }

    /// Sorted distinct per-vertex generic attribute locations.
    pub fn vertex_locations(&self) -> Vec<i32> {
        let set: BTreeSet<i32> = self
            .planes
            .iter()
            .copied()
            .filter(|&p| (4..Self::POINT_SIZE_PLANE).contains(&p))
            .map(|p| (p - 4) >> 2)
            .chain(self.pad_locations.iter().copied())
            .collect();
        set.into_iter().collect()
    }

    /// Sorted distinct per-primitive generic attribute locations.
    pub fn primitive_locations(&self) -> Vec<i32> {
        let set: BTreeSet<i32> = self
            .primitive_planes
            .iter()
            .copied()
            .filter(|&p| p != Self::NO_OUTPUT)
            .map(|p| (p - 4) >> 2)
            .collect();
        set.into_iter().collect()
    }

    pub fn declare(&mut self, properties: &mut ShaderProperties) {
        if self.is_task {
            self.declare_payload(properties);
        } else if self.plane_memory_id < 0 {
            self.plane_memory_id = properties.add_shared_memory(MemoryDefinition::new(
                "mesh_vertex_planes",
                AggregateType::ARRAY | AggregateType::U32,
                1,
                false,
            ));
            self.primitive_memory_id = properties.add_shared_memory(MemoryDefinition::new(
                "mesh_primitives",
                AggregateType::ARRAY | AggregateType::U32,
                self.primitive_words,
                false,
            ));
        }
    }

    pub fn declare_payload(&mut self, properties: &mut ShaderProperties) {
        if self.payload_memory_id < 0 {
            self.payload_memory_id = properties.add_shared_memory(MemoryDefinition::new(
                Self::PAYLOAD_NAME,
                AggregateType::ARRAY | AggregateType::U32,
                self.payload_words,
                false,
            ));
        }
    }
}

#[inline]
const fn power_of_two(n: i32) -> i32 {
    let mut p = 1i32;
    while p < n {
        p <<= 1;
    }
    p
}

/// Declared buffers, textures, images, memories, and Polar-specific bounds/spill tables
/// for one translated shader (`ShaderProperties.cs`).
///
/// Uses `BTreeMap` throughout so declaration ordering is strictly deterministic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderProperties {
    pub constant_buffers: BTreeMap<i32, BufferDefinition>,
    pub storage_buffers: BTreeMap<i32, BufferDefinition>,
    pub textures: BTreeMap<SetBindingPair, TextureDefinition>,
    pub images: BTreeMap<SetBindingPair, TextureDefinition>,
    pub local_memories: BTreeMap<i32, MemoryDefinition>,
    pub shared_memories: BTreeMap<i32, MemoryDefinition>,

    /// Polar (`nxnative`): untraced global memory access uses physical storage buffer pointers.
    pub uses_physical_pointers: bool,
    /// Polar (`nxnative`): Switch 2 task/mesh layout and stage memories.
    pub mesh: Option<MeshShaderInfo>,
    /// Polar (`nxnative`): compute shared memory spilled to a storage buffer.
    pub shared_spill: Option<SharedSpillInfo>,

    /// Polar (`nxnative`): uniform bounds (`TranslationFlags::METAL_UNIFORM_BOUNDS`).
    pub bounded_constant_buffers: BTreeMap<i32, i32>,
    pub fixed_uniform_words: [i32; constants::NX_UNIFORM_SLOTS as usize],
    pub uniform_sizes_binding: i32,

    /// Polar (`nxnative`): buffer image/texture offset table (`TranslationFlags::METAL_BUFFER_IMAGE_BIAS`).
    pub buffer_image_biases: BTreeMap<SetBindingPair, i32>,
    pub buffer_texture_biases: BTreeMap<SetBindingPair, i32>,
    pub buffer_image_bias_binding: i32,

    /// Polar (`nxnative`): storage buffer bounds (`TranslationFlags::METAL_STORAGE_BOUNDS`).
    pub bounded_storage_buffers: BTreeMap<i32, i32>,
    pub storage_lengths_binding: i32,
}

impl Default for ShaderProperties {
    fn default() -> Self {
        Self::new()
    }
}

impl ShaderProperties {
    pub fn new() -> Self {
        Self {
            constant_buffers: BTreeMap::new(),
            storage_buffers: BTreeMap::new(),
            textures: BTreeMap::new(),
            images: BTreeMap::new(),
            local_memories: BTreeMap::new(),
            shared_memories: BTreeMap::new(),
            uses_physical_pointers: false,
            mesh: None,
            shared_spill: None,
            bounded_constant_buffers: BTreeMap::new(),
            fixed_uniform_words: [0; constants::NX_UNIFORM_SLOTS as usize],
            uniform_sizes_binding: -1,
            buffer_image_biases: BTreeMap::new(),
            buffer_texture_biases: BTreeMap::new(),
            buffer_image_bias_binding: -1,
            bounded_storage_buffers: BTreeMap::new(),
            storage_lengths_binding: -1,
        }
    }

    #[inline]
    pub fn add_bounded_storage_buffer(&mut self, binding: i32, length_index: i32) {
        self.bounded_storage_buffers.insert(binding, length_index);
    }

    #[inline]
    pub fn add_buffer_image_bias(&mut self, image: SetBindingPair, index: i32) {
        self.buffer_image_biases.insert(image, index);
    }

    #[inline]
    pub fn add_buffer_texture_bias(&mut self, texture: SetBindingPair, index: i32) {
        self.buffer_texture_biases.insert(texture, index);
    }

    #[inline]
    pub fn add_bounded_constant_buffer(&mut self, binding: i32, size_index: i32) {
        self.bounded_constant_buffers.insert(binding, size_index);
    }

    #[inline]
    pub fn add_or_update_constant_buffer(&mut self, definition: BufferDefinition) {
        self.constant_buffers.insert(definition.binding, definition);
    }

    #[inline]
    pub fn add_or_update_storage_buffer(&mut self, definition: BufferDefinition) {
        self.storage_buffers.insert(definition.binding, definition);
    }

    #[inline]
    pub fn add_or_update_texture(&mut self, definition: TextureDefinition) {
        self.textures.insert(
            SetBindingPair::new(definition.set, definition.binding),
            definition,
        );
    }

    #[inline]
    pub fn add_or_update_image(&mut self, definition: TextureDefinition) {
        self.images.insert(
            SetBindingPair::new(definition.set, definition.binding),
            definition,
        );
    }

    #[inline]
    pub fn add_local_memory(&mut self, definition: MemoryDefinition) -> i32 {
        let id = self.local_memories.len() as i32;
        self.local_memories.insert(id, definition);
        id
    }

    #[inline]
    pub fn add_shared_memory(&mut self, definition: MemoryDefinition) -> i32 {
        let id = self.shared_memories.len() as i32;
        self.shared_memories.insert(id, definition);
        id
    }

    /// Resolve image descriptor format for non-atomic loads (`ShaderProperties.GetTextureFormat`).
    pub fn get_texture_format(
        gpu_accessor: &mut dyn GpuAccessor,
        handle: i32,
        cbuf_slot: i32,
    ) -> TextureFormat {
        if gpu_accessor.query_host_supports_image_load_formatted() {
            return TextureFormat::Unknown;
        }
        let mut format = gpu_accessor.query_texture_format(handle, cbuf_slot);
        if format == TextureFormat::Unknown {
            gpu_accessor.log(&format!("Unknown format for texture {handle}."));
            format = TextureFormat::R8G8B8A8Unorm;
        }
        format
    }

    /// Resolve image descriptor format for atomic image operations (`ShaderProperties.GetTextureFormatAtomic`).
    pub fn get_texture_format_atomic(
        gpu_accessor: &mut dyn GpuAccessor,
        handle: i32,
        cbuf_slot: i32,
        strict: bool,
    ) -> XlateResult<TextureFormat> {
        let format = gpu_accessor.query_texture_format(handle, cbuf_slot);
        if !matches!(format, TextureFormat::R32Sint | TextureFormat::R32Uint) {
            if strict {
                return Err(XlateError::UnsupportedOpcode(format!(
                    "Metal image atomics require an R32 integer descriptor format, got {format:?}."
                )));
            }
            gpu_accessor.log(&format!(
                "Unsupported format for texture {handle}: {}.",
                format.csharp_name()
            ));
            return Ok(TextureFormat::R32Sint);
        }
        Ok(format)
    }
}
