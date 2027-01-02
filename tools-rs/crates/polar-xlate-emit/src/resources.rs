// SPDX-License-Identifier: MIT
//! Shader resource manager: constant buffer, storage buffer, texture, image, local/shared
//! memory allocation, and all 21 Polar `nxnative:` resource patches (`NX-157`..`NX-177`).
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Translation/ResourceManager.cs`.

use std::collections::{BTreeMap, BTreeSet};

use polar_xlate_ir::{
    constants, AggregateType, BufferDefinition, BufferDescriptor, BufferLayout, BufferUsageFlags,
    FuncId, GpuAccessor, InputTopology, Instruction, IrArena, MemoryDefinition, NodeId,
    SamplerType, SetBindingPair, ShaderProperties, ShaderStage, StructureField, StructureType,
    SupportBuffer, TextureDefinition, TextureDescriptor, TextureFlags, TextureFormat,
    TextureHandle, TextureUsageFlags,
};

use crate::definitions::ResourceReservations;

/// Constant buffer slot sentinel used by `GlobalToStorage` for the host global-memory pool table
/// and compute shared-memory spill buffer (`GlobalToStorage.GmemMapCbSlot`).
pub const GMEM_MAP_CB_SLOT: i32 = 0xff;

const DEFAULT_LOCAL_MEMORY_SIZE: i32 = 128;
const DEFAULT_SHARED_MEMORY_SIZE: i32 = 4096;
const STAGE_PREFIXES: [&str; 6] = ["cp", "vp", "tcp", "tep", "gp", "fp"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct TextureInfo {
    cbuf_slot: i32,
    handle: i32,
    array_length: i32,
    separate: bool,
    ty: SamplerType,
    format: TextureFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct TextureMeta {
    set: i32,
    binding: i32,
    accurate_type: bool,
    ty: SamplerType,
    usage_flags: TextureUsageFlags,
}

/// Manages descriptor bindings, memories, and Polar Metal/Vulkan resource bounds tables
/// (`ResourceManager.cs`).
///
/// Uses insertion-ordered vectors paired with `BTreeMap` lookup indices so descriptor
/// ordering matches C# `Dictionary` insertion order with 100% determinism.
#[derive(Debug, Clone)]
pub struct ResourceManager {
    stage: ShaderStage,
    stage_prefix: &'static str,

    cb_slot_to_binding_map: Vec<SetBindingPair>,
    sb_slot_to_binding_map: Vec<SetBindingPair>,
    sb_slot_written: u32,
    /// Polar `nxnative` (`NX-157`): `TranslationFlags::METAL_STORAGE_BOUNDS`.
    sb_slot_bounded: u32,

    /// Insertion-ordered `(packed_key, slot)` pairs for storage buffer slots.
    sb_slots_order: Vec<(i32, i32)>,
    sb_slots: BTreeMap<i32, i32>,

    used_constant_buffer_bindings: BTreeSet<i32>,

    /// Insertion-ordered `(TextureInfo, TextureMeta)` lists + index maps.
    used_textures_order: Vec<(TextureInfo, TextureMeta)>,
    used_textures_index: BTreeMap<TextureInfo, usize>,
    used_images_order: Vec<(TextureInfo, TextureMeta)>,
    used_images_index: BTreeMap<TextureInfo, usize>,

    pub local_memory_id: i32,
    pub shared_memory_id: i32,
    /// Polar `nxnative` (`NX-161`): Ampere HMMA shared scratch memory ID.
    pub hmma_scratch_memory_id: i32,
    raw_vector_memory_id: i32,

    pub local_vertex_data_memory_id: i32,
    pub local_topology_remap_memory_id: i32,
    pub local_vertex_index_vertex_rate_memory_id: i32,
    pub local_vertex_index_instance_rate_memory_id: i32,
    pub local_geometry_output_vertex_count_memory_id: i32,
    pub local_geometry_output_index_count_memory_id: i32,
    pub local_geometry_primitive_open_memory_id: i32,

    pub properties: ShaderProperties,
    pub reservations: Option<ResourceReservations>,

    /// Polar `nxnative` (`NX-158`): `TranslationFlags::METAL_UNIFORM_BOUNDS`.
    pub uniform_bounds: bool,
    /// Polar `nxnative` (`NX-159`): `TranslationFlags::METAL_BUFFER_IMAGE_BIAS`.
    pub buffer_image_bias: bool,
    /// Polar `nxnative` (`NX-160`): `TranslationFlags::METAL_STORAGE_BOUNDS`.
    pub storage_bounds: bool,

    buffer_image_bias_by_handle: BTreeMap<(bool, i32, i32), i32>,
    buffer_bias_entries: i32,
}

impl ResourceManager {
    pub fn new(stage: ShaderStage, reservations: Option<ResourceReservations>) -> Self {
        let mut properties = ShaderProperties::new();
        properties.add_or_update_constant_buffer(BufferDefinition::new(
            BufferLayout::Std140,
            0,
            SupportBuffer::BINDING,
            "support_buffer",
            SupportBuffer::structure_type(),
        ));

        Self {
            stage,
            stage_prefix: Self::get_shader_stage_prefix(stage),
            cb_slot_to_binding_map: vec![
                SetBindingPair::new(-1, -1);
                (constants::NX_STORAGE_LENGTHS_BANK as usize) + 1
            ],
            sb_slot_to_binding_map: vec![SetBindingPair::new(-1, -1); 32],
            sb_slot_written: 0,
            sb_slot_bounded: 0,
            sb_slots_order: Vec::new(),
            sb_slots: BTreeMap::new(),
            used_constant_buffer_bindings: BTreeSet::new(),
            used_textures_order: Vec::new(),
            used_textures_index: BTreeMap::new(),
            used_images_order: Vec::new(),
            used_images_index: BTreeMap::new(),
            local_memory_id: -1,
            shared_memory_id: -1,
            hmma_scratch_memory_id: -1,
            raw_vector_memory_id: -1,
            local_vertex_data_memory_id: 0,
            local_topology_remap_memory_id: 0,
            local_vertex_index_vertex_rate_memory_id: 0,
            local_vertex_index_instance_rate_memory_id: 0,
            local_geometry_output_vertex_count_memory_id: 0,
            local_geometry_output_index_count_memory_id: 0,
            local_geometry_primitive_open_memory_id: 0,
            properties,
            reservations,
            uniform_bounds: false,
            buffer_image_bias: false,
            storage_bounds: false,
            buffer_image_bias_by_handle: BTreeMap::new(),
            buffer_bias_entries: 0,
        }
    }

    pub fn set_current_local_memory(&mut self, mut size: i32, is_used: bool) {
        if is_used {
            if size <= 0 {
                size = DEFAULT_LOCAL_MEMORY_SIZE;
            }
            let lmem = MemoryDefinition::new(
                "local_memory",
                AggregateType::ARRAY | AggregateType::U32,
                div_round_up(size, 4),
                false,
            );
            self.local_memory_id = self.properties.add_local_memory(lmem);
        } else {
            self.local_memory_id = -1;
        }
    }

    pub fn set_current_shared_memory(&mut self, mut size: i32, is_used: bool) {
        if is_used {
            if size <= 0 {
                size = DEFAULT_SHARED_MEMORY_SIZE;
            }
            let smem = MemoryDefinition::new(
                "shared_memory",
                AggregateType::ARRAY | AggregateType::U32,
                div_round_up(size, 4),
                false,
            );
            self.shared_memory_id = self.properties.add_shared_memory(smem);
        } else {
            self.shared_memory_id = -1;
        }
    }

    /// Polar `nxnative` (`NX-161`): Ampere HMMA shared scratch memory (256 words per subgroup).
    pub fn get_hmma_scratch_memory_id(&mut self, subgroups: i32) -> i32 {
        if self.hmma_scratch_memory_id < 0 {
            self.hmma_scratch_memory_id = self.properties.add_shared_memory(MemoryDefinition::new(
                "hmma_scratch",
                AggregateType::ARRAY | AggregateType::U32,
                256 * subgroups,
                false,
            ));
        }
        self.hmma_scratch_memory_id
    }

    pub fn set_vertex_as_compute_local_memories(
        &mut self,
        stage: ShaderStage,
        input_topology: InputTopology,
    ) {
        let (output_size, geom_input_fixed) = match &self.reservations {
            Some(res) => (res.output_size_per_invocation, res.geometry_input_fixed),
            None => (0, false),
        };

        self.local_vertex_data_memory_id = self.add_memory_definition(
            "local_vertex_data",
            AggregateType::ARRAY | AggregateType::FP32,
            output_size,
        );

        if stage == ShaderStage::Vertex {
            self.local_vertex_index_vertex_rate_memory_id =
                self.add_memory_definition("local_vertex_index_vr", AggregateType::U32, 1);
            self.local_vertex_index_instance_rate_memory_id =
                self.add_memory_definition("local_vertex_index_ir", AggregateType::U32, 1);
        } else if stage == ShaderStage::Geometry {
            self.local_topology_remap_memory_id = self.add_memory_definition(
                "local_topology_remap",
                AggregateType::ARRAY | AggregateType::U32,
                input_topology.input_vertex_count(),
            );
            self.local_geometry_output_vertex_count_memory_id =
                self.add_memory_definition("local_geometry_output_vertex", AggregateType::U32, 1);
            self.local_geometry_output_index_count_memory_id =
                self.add_memory_definition("local_geometry_output_index", AggregateType::U32, 1);
            if geom_input_fixed {
                self.local_geometry_primitive_open_memory_id = self.add_memory_definition(
                    "local_geometry_primitive_open",
                    AggregateType::U32,
                    1,
                );
            }
        }
    }

    /// Polar `nxnative` (`NX-162`): zero-initialized per-helper pool-table last entry cache.
    pub fn add_raw_last_entry_memory(&mut self) -> i32 {
        let name = format!("gmem_last_{}", self.properties.local_memories.len());
        self.properties
            .add_local_memory(MemoryDefinition::new(name, AggregateType::U32, 1, true))
    }

    /// Polar `nxnative` (`NX-163`): shared 3-word private buffer for raw vector loads (words 1..3).
    pub fn get_raw_vector_memory(&mut self) -> i32 {
        if self.raw_vector_memory_id < 0 {
            self.raw_vector_memory_id = self.properties.add_local_memory(MemoryDefinition::new(
                "gmem_vec",
                AggregateType::ARRAY | AggregateType::U32,
                3,
                false,
            ));
        }
        self.raw_vector_memory_id
    }

    fn add_memory_definition(&mut self, name: &str, ty: AggregateType, array_length: i32) -> i32 {
        self.properties
            .add_local_memory(MemoryDefinition::new(name, ty, array_length, false))
    }

    /// Allocate or return the binding for constant buffer `slot` (`GetConstantBufferBinding`).
    /// Includes `NX-164` (`UniformBounds` registration for game uniform slots 3..17).
    pub fn get_constant_buffer_binding(
        &mut self,
        gpu_accessor: &mut dyn GpuAccessor,
        slot: i32,
    ) -> i32 {
        let slot_idx = slot as usize;
        if slot_idx >= self.cb_slot_to_binding_map.len() {
            return -1;
        }
        let mut pair = self.cb_slot_to_binding_map[slot_idx];
        if pair.binding < 0 {
            pair = gpu_accessor.create_constant_buffer_binding(slot);
            self.cb_slot_to_binding_map[slot_idx] = pair;
            self.add_new_constant_buffer(
                pair.set_index,
                pair.binding,
                format!("{}_c{slot}", self.stage_prefix),
            );

            // nxnative (NX-164): game uniform slots 3..17 are bounded when MetalUniformBounds is active.
            if self.uniform_bounds
                && (constants::NX_FIRST_UNIFORM_SLOT
                    ..constants::NX_FIRST_UNIFORM_SLOT + constants::NX_UNIFORM_SLOTS)
                    .contains(&slot)
            {
                self.properties.add_bounded_constant_buffer(
                    pair.binding,
                    slot - constants::NX_FIRST_UNIFORM_SLOT,
                );
            }
        }
        pair.binding
    }

    /// Polar `nxnative` (`NX-165`): record a read of a bounded game uniform slot.
    pub fn note_uniform_read(
        &mut self,
        gpu_accessor: &mut dyn GpuAccessor,
        binding: i32,
        fixed_offset: bool,
        word: i32,
    ) {
        let Some(&size_index) = self.properties.bounded_constant_buffers.get(&binding) else {
            return;
        };

        if fixed_offset {
            let idx = size_index as usize;
            if idx < self.properties.fixed_uniform_words.len() {
                self.properties.fixed_uniform_words[idx] =
                    self.properties.fixed_uniform_words[idx].max(word + 1);
            }
        } else {
            self.properties.uniform_sizes_binding = self.get_uniform_sizes_binding(gpu_accessor);
        }
    }

    /// Polar `nxnative` (`NX-166`): uniform sizes table at bank `NX_UNIFORM_SIZES_BANK` (25).
    fn get_uniform_sizes_binding(&mut self, gpu_accessor: &mut dyn GpuAccessor) -> i32 {
        let slot = constants::NX_UNIFORM_SIZES_BANK;
        let slot_idx = slot as usize;
        let mut pair = self.cb_slot_to_binding_map[slot_idx];

        if pair.binding < 0 {
            pair = gpu_accessor.create_constant_buffer_binding(slot);
            self.cb_slot_to_binding_map[slot_idx] = pair;

            let ty = StructureType::new(vec![StructureField::new(
                AggregateType::ARRAY | AggregateType::VECTOR4 | AggregateType::U32,
                "data",
                ((constants::NX_UNIFORM_SLOTS + 3) / 4) as usize,
            )]);

            self.properties
                .add_or_update_constant_buffer(BufferDefinition::new(
                    BufferLayout::Std140,
                    pair.set_index,
                    pair.binding,
                    format!("{}_c{slot}", self.stage_prefix),
                    ty,
                ));
            self.set_used_constant_buffer_binding(pair.binding);
        }

        pair.binding
    }

    /// Polar `nxnative` (`NX-167`): assign buffer image / buffer texture offset-table indices.
    pub fn note_buffer_resource(
        &mut self,
        gpu_accessor: &mut dyn GpuAccessor,
        is_image: bool,
        set_index: i32,
        binding: i32,
    ) {
        let pair = SetBindingPair::new(set_index, binding);
        let already_noted = if is_image {
            self.properties.buffer_image_biases.contains_key(&pair)
        } else {
            self.properties.buffer_texture_biases.contains_key(&pair)
        };
        if !self.buffer_image_bias || already_noted {
            return;
        }

        let def_array_len = if is_image {
            self.properties.images.get(&pair).map(|d| d.array_length)
        } else {
            self.properties.textures.get(&pair).map(|d| d.array_length)
        };
        let Some(array_length) = def_array_len else {
            return;
        };
        if array_length < 1 || (is_image && array_length != 1) {
            return;
        }

        let list = if is_image {
            &self.used_images_order
        } else {
            &self.used_textures_order
        };
        let handle = list
            .iter()
            .find(|(_, meta)| meta.set == set_index && meta.binding == binding)
            .map(|(info, _)| (is_image, info.cbuf_slot, info.handle));

        let Some(handle_key) = handle else {
            return;
        };

        let index = if let Some(&existing) = self.buffer_image_bias_by_handle.get(&handle_key) {
            existing
        } else {
            if self.buffer_bias_entries + array_length > constants::NX_BUFFER_IMAGE_BIASES {
                return;
            }
            let idx = self.buffer_bias_entries;
            self.buffer_bias_entries += array_length;
            self.buffer_image_bias_by_handle.insert(handle_key, idx);
            idx
        };

        if is_image {
            self.properties.add_buffer_image_bias(pair, index);
        } else {
            self.properties.add_buffer_texture_bias(pair, index);
        }

        self.properties.buffer_image_bias_binding =
            self.get_buffer_image_bias_binding(gpu_accessor);
    }

    /// Polar `nxnative` (`NX-168`): buffer image/texture offset table at bank `NX_BUFFER_IMAGE_BIAS_BANK` (26).
    fn get_buffer_image_bias_binding(&mut self, gpu_accessor: &mut dyn GpuAccessor) -> i32 {
        let slot = constants::NX_BUFFER_IMAGE_BIAS_BANK;
        let slot_idx = slot as usize;
        let mut pair = self.cb_slot_to_binding_map[slot_idx];

        if pair.binding < 0 {
            pair = gpu_accessor.create_constant_buffer_binding(slot);
            self.cb_slot_to_binding_map[slot_idx] = pair;
            self.set_used_constant_buffer_binding(pair.binding);
        }

        let ty = StructureType::new(vec![StructureField::new(
            AggregateType::ARRAY | AggregateType::VECTOR4 | AggregateType::U32,
            "data",
            ((self.buffer_bias_entries + 3) / 4) as usize,
        )]);

        self.properties
            .add_or_update_constant_buffer(BufferDefinition::new(
                BufferLayout::Std140,
                pair.set_index,
                pair.binding,
                format!("{}_c{slot}", self.stage_prefix),
                ty,
            ));

        pair.binding
    }

    /// Allocate or return the binding for a storage buffer identified by `(sb_cb_slot, sb_cb_offset)`.
    /// Includes `NX-169` (`MetalStorageBounds` on game uniform/push-constant SB slots, excluding `GMEM_MAP_CB_SLOT`).
    pub fn try_get_storage_buffer_binding(
        &mut self,
        gpu_accessor: &mut dyn GpuAccessor,
        sb_cb_slot: i32,
        sb_cb_offset: i32,
        write: bool,
    ) -> Option<i32> {
        let slot = self.try_get_sb_slot(sb_cb_slot as u8, sb_cb_offset as u16)?;
        let slot_idx = slot as usize;
        let mut pair = self.sb_slot_to_binding_map[slot_idx];

        if pair.binding < 0 {
            pair = gpu_accessor.create_storage_buffer_binding(slot);
            self.sb_slot_to_binding_map[slot_idx] = pair;
            self.add_new_storage_buffer(
                pair.set_index,
                pair.binding,
                format!("{}_s{slot}", self.stage_prefix),
            );
        }

        if write {
            self.sb_slot_written |= 1u32 << (slot as u32);
        }

        // nxnative (NX-169): bound storage buffers whose address comes from c[3..] / c[24], not c[0] or GmemMapCbSlot (0xff).
        if self.storage_bounds
            && sb_cb_slot >= constants::NX_FIRST_UNIFORM_SLOT
            && sb_cb_slot != GMEM_MAP_CB_SLOT
            && (self.sb_slot_bounded & (1u32 << (slot as u32))) == 0
        {
            self.sb_slot_bounded |= 1u32 << (slot as u32);
            self.properties
                .add_bounded_storage_buffer(pair.binding, slot);
            self.properties.storage_lengths_binding =
                self.get_storage_lengths_binding(gpu_accessor);
        }

        Some(pair.binding)
    }

    /// Polar `nxnative` (`NX-170`): storage buffer length table at bank `NX_STORAGE_LENGTHS_BANK` (27).
    fn get_storage_lengths_binding(&mut self, gpu_accessor: &mut dyn GpuAccessor) -> i32 {
        let slot = constants::NX_STORAGE_LENGTHS_BANK;
        let slot_idx = slot as usize;
        let mut pair = self.cb_slot_to_binding_map[slot_idx];

        if pair.binding < 0 {
            pair = gpu_accessor.create_constant_buffer_binding(slot);
            self.cb_slot_to_binding_map[slot_idx] = pair;

            let ty = StructureType::new(vec![StructureField::new(
                AggregateType::ARRAY | AggregateType::VECTOR4 | AggregateType::U32,
                "data",
                (constants::NX_STORAGE_LENGTH_SLOTS * 2 / 4) as usize,
            )]);

            self.properties
                .add_or_update_constant_buffer(BufferDefinition::new(
                    BufferLayout::Std140,
                    pair.set_index,
                    pair.binding,
                    format!("{}_c{slot}", self.stage_prefix),
                    ty,
                ));
            self.set_used_constant_buffer_binding(pair.binding);
        }

        pair.binding
    }

    fn try_get_sb_slot(&mut self, sb_cb_slot: u8, sb_cb_offset: u16) -> Option<i32> {
        let key = pack_sb_cb_info(sb_cb_slot as i32, sb_cb_offset as i32);
        if let Some(&slot) = self.sb_slots.get(&key) {
            return Some(slot);
        }
        let slot = self.sb_slots_order.len() as i32;
        if (slot as usize) >= self.sb_slot_to_binding_map.len() {
            return None;
        }
        self.sb_slots.insert(key, slot);
        self.sb_slots_order.push((key, slot));
        Some(slot)
    }

    pub fn try_get_constant_buffer_slot(&self, binding: i32) -> Option<i32> {
        self.cb_slot_to_binding_map
            .iter()
            .position(|pair| pair.binding == binding)
            .map(|i| i as i32)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn get_texture_or_image_binding(
        &mut self,
        gpu_accessor: &mut dyn GpuAccessor,
        inst: Instruction,
        ty: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        cbuf_slot: i32,
        handle: i32,
        array_length: i32,
        separate: bool,
    ) -> SetBindingPair {
        let base_inst = inst & Instruction::MASK;
        let is_image = base_inst.is_image();
        let is_write = base_inst.is_image_store();
        let accurate_type = !base_inst.is_texture_query();
        let int_coords = is_image
            || flags.contains(TextureFlags::INT_COORDS)
            || base_inst == Instruction::TEXTURE_QUERY_SIZE;
        let coherent = flags.contains(TextureFlags::COHERENT);

        let effective_format = if is_image {
            format
        } else {
            TextureFormat::Unknown
        };

        let pair = self.get_texture_or_image_binding_inner(
            gpu_accessor,
            cbuf_slot,
            handle,
            array_length,
            ty,
            effective_format,
            is_image,
            int_coords,
            is_write,
            accurate_type,
            coherent,
            separate,
        );

        gpu_accessor.register_texture(handle, cbuf_slot);
        pair
    }

    #[allow(clippy::too_many_arguments)]
    fn get_texture_or_image_binding_inner(
        &mut self,
        gpu_accessor: &mut dyn GpuAccessor,
        cbuf_slot: i32,
        handle: i32,
        array_length: i32,
        ty: SamplerType,
        format: TextureFormat,
        is_image: bool,
        int_coords: bool,
        write: bool,
        accurate_type: bool,
        coherent: bool,
        separate: bool,
    ) -> SetBindingPair {
        let dimensions = if ty == SamplerType::NONE {
            0
        } else {
            ty.dimensions().unwrap_or(0)
        };

        let mut usage_flags = TextureUsageFlags::NONE;
        if int_coords {
            usage_flags |= TextureUsageFlags::NEEDS_SCALE_VALUE;
            let can_scale = self.stage.supports_render_scale()
                && array_length == 1
                && !write
                && dimensions == 2;
            if !can_scale {
                usage_flags |= TextureUsageFlags::RES_SCALE_UNSUPPORTED;
            }
        }
        if write {
            usage_flags |= TextureUsageFlags::IMAGE_STORE;
        }
        if coherent {
            usage_flags |= TextureUsageFlags::IMAGE_COHERENT;
        }

        let key_type = if array_length > 1 {
            ty
        } else {
            SamplerType::NONE
        };
        let info = TextureInfo {
            cbuf_slot,
            handle,
            array_length,
            separate,
            ty: key_type,
            format,
        };
        let mut meta = TextureMeta {
            set: 0,
            binding: 0,
            accurate_type,
            ty,
            usage_flags,
        };

        let (order, index_map) = if is_image {
            (&mut self.used_images_order, &mut self.used_images_index)
        } else {
            (&mut self.used_textures_order, &mut self.used_textures_index)
        };

        let (set_index, binding) = if let Some(&pos) = index_map.get(&info) {
            let existing = order[pos].1;
            let merged = merge_texture_meta(meta, existing);
            order[pos].1 = merged;
            meta = merged;
            (existing.set, existing.binding)
        } else {
            let extra_set = if array_length > 1 {
                gpu_accessor.create_extra_set()
            } else {
                -1
            };
            let (s, b) = if extra_set >= 0 {
                (extra_set, 0)
            } else {
                let is_buffer = (ty & SamplerType::MASK) == SamplerType::TEXTURE_BUFFER;
                let pair = if is_image {
                    gpu_accessor.create_image_binding(array_length, is_buffer)
                } else {
                    gpu_accessor.create_texture_binding(array_length, is_buffer)
                };
                (pair.set_index, pair.binding)
            };
            meta.set = s;
            meta.binding = b;
            let pos = order.len();
            order.push((info, meta));
            index_map.insert(info, pos);
            (s, b)
        };

        let mut prefix = String::from(if is_image { "i" } else { "t" });
        if array_length != 1 && ty != SamplerType::NONE {
            if let Ok(short) = ty.short_type_name() {
                prefix.push_str(&short);
            }
        }

        let name_suffix = if is_image {
            if cbuf_slot < 0 {
                format!("{prefix}_tcb_{handle:X}_{}", format.to_glsl_format())
            } else {
                format!(
                    "{prefix}_cb{cbuf_slot}_{handle:X}_{}",
                    format.to_glsl_format()
                )
            }
        } else if ty == SamplerType::NONE {
            if cbuf_slot < 0 {
                format!("s_tcb_{handle:X}")
            } else {
                format!("s_cb{cbuf_slot}_{handle:X}")
            }
        } else if cbuf_slot < 0 {
            format!("{prefix}_tcb_{handle:X}")
        } else {
            format!("{prefix}_cb{cbuf_slot}_{handle:X}")
        };

        let definition = TextureDefinition::new(
            set_index,
            binding,
            array_length,
            separate,
            format!("{}_{name_suffix}", self.stage_prefix),
            meta.ty,
            info.format,
            meta.usage_flags,
        );

        if is_image {
            self.properties.add_or_update_image(definition);
        } else {
            self.properties.add_or_update_texture(definition);
        }

        SetBindingPair::new(set_index, binding)
    }

    /// Polar `nxnative` (`NX-171`): return all accurate sampler types recorded for the non-array
    /// texture/image handle at `(cbuf_slot, texture_offset)` for `BindlessElimination::TryTableHandle`.
    pub fn get_texture_types(
        &self,
        cbuf_slot: i32,
        texture_offset: i32,
        is_image: bool,
    ) -> Vec<SamplerType> {
        let mut types = Vec::new();
        let list = if is_image {
            &self.used_images_order
        } else {
            &self.used_textures_order
        };
        for &(info, meta) in list {
            let (offset, _, _) = TextureHandle::unpack_offsets(info.handle);
            let (slot, _) = TextureHandle::unpack_slots(info.cbuf_slot, cbuf_slot);
            if info.array_length == 1
                && meta.accurate_type
                && slot == cbuf_slot
                && offset == texture_offset
            {
                types.push(meta.ty);
            }
        }
        types
    }

    /// Polar `nxnative` (`NX-172`): unify mixed plain + array 1D/2D texture accesses on the
    /// same binding to `SamplerType::ARRAY` (PRAGMATA fix), inserting layer `0`/`0.0f` on
    /// plain `TextureSample` ops.
    pub fn unify_array_types(&mut self, arena: &mut IrArena, funcs: &[FuncId]) {
        let mut ops: BTreeMap<SetBindingPair, Vec<NodeId>> = BTreeMap::new();

        for &func_id in funcs {
            let blocks = match arena.function(func_id) {
                Some(f) => f.blocks.clone(),
                None => continue,
            };
            for block_id in blocks {
                let mut node = arena.block_head(block_id);
                while node.is_some() {
                    let next = arena.next_node(node);
                    if let Some(op) = arena.op(node) {
                        if let Some(tex) = op.texture.as_deref() {
                            if !op.inst.is_image()
                                && !tex.flags.contains(TextureFlags::BINDLESS)
                                && tex.ty != SamplerType::NONE
                            {
                                let pair = SetBindingPair::new(tex.set, tex.binding);
                                ops.entry(pair).or_default().push(node);
                            }
                        }
                    }
                    node = next;
                }
            }
        }

        for (pair, list) in ops {
            let Some(definition) = self.properties.textures.get(&pair).cloned() else {
                continue;
            };
            if definition.array_length != 1 || list.is_empty() {
                continue;
            }

            let Some(first_type) = arena
                .op(list[0])
                .and_then(|o| o.texture.as_deref())
                .map(|t| t.ty)
            else {
                continue;
            };
            let kind = first_type & SamplerType::MASK;
            if kind != SamplerType::TEXTURE_1D && kind != SamplerType::TEXTURE_2D {
                continue;
            }

            let mut same_kind = true;
            let mut has_array = false;
            let mut has_plain = false;

            for &node in &list {
                let Some(st) = arena
                    .op(node)
                    .and_then(|o| o.texture.as_deref())
                    .map(|t| t.ty)
                else {
                    same_kind = false;
                    break;
                };
                if (st & SamplerType::MASK) != kind || st.contains(SamplerType::MULTISAMPLE) {
                    same_kind = false;
                    break;
                }
                if st.contains(SamplerType::ARRAY) {
                    has_array = true;
                } else {
                    has_plain = true;
                }
            }

            if !same_kind || !has_array || !has_plain {
                continue;
            }

            for &node in &list {
                let Some((inst, st, flags)) = arena
                    .op(node)
                    .and_then(|o| o.texture.as_deref().map(|t| (o.inst, t.ty, t.flags)))
                else {
                    continue;
                };
                if st.contains(SamplerType::ARRAY) {
                    continue;
                }

                if inst == Instruction::TEXTURE_SAMPLE {
                    let int_coords = flags.contains(TextureFlags::INT_COORDS);
                    let layer = if int_coords {
                        arena.const_i32(0)
                    } else {
                        arena.const_f32(0.0)
                    };
                    if let Ok(dims) = st.dimensions() {
                        arena.insert_source(node, dims as usize, layer);
                    }
                }

                if let Some(tex) = arena.op_mut(node).and_then(|o| o.texture.as_mut()) {
                    tex.ty |= SamplerType::ARRAY;
                }
            }

            let mut updated_def = definition;
            updated_def.ty |= SamplerType::ARRAY;
            self.properties.add_or_update_texture(updated_def);

            for (_, meta) in &mut self.used_textures_order {
                if meta.set == pair.set_index
                    && meta.binding == pair.binding
                    && meta.ty != SamplerType::NONE
                {
                    meta.ty |= SamplerType::ARRAY;
                }
            }
        }
    }

    pub fn set_usage_flags_for_texture_query(&mut self, binding: i32, ty: SamplerType) {
        for (info, meta) in &mut self.used_textures_order {
            if meta.binding == binding {
                meta.usage_flags |= TextureUsageFlags::NEEDS_SCALE_VALUE;
                let dims = ty.dimensions().unwrap_or(0);
                let can_scale =
                    self.stage.supports_render_scale() && info.array_length == 1 && dims == 2;
                if !can_scale {
                    meta.usage_flags |= TextureUsageFlags::RES_SCALE_UNSUPPORTED;
                }
                break;
            }
        }
    }

    #[inline]
    pub fn set_used_constant_buffer_binding(&mut self, binding: i32) {
        self.used_constant_buffer_bindings.insert(binding);
    }

    /// Return constant buffer descriptors including `NX-173` (`fixed_size = fixed_uniform_words * 4`).
    pub fn get_constant_buffer_descriptors(&self) -> Vec<BufferDescriptor> {
        let mut descriptors = Vec::with_capacity(self.used_constant_buffer_bindings.len());

        for (slot, &pair) in self.cb_slot_to_binding_map.iter().enumerate() {
            if pair.binding >= 0 && self.used_constant_buffer_bindings.contains(&pair.binding) {
                let fixed_size = self
                    .properties
                    .bounded_constant_buffers
                    .get(&pair.binding)
                    .map_or(0, |&size_idx| {
                        self.properties
                            .fixed_uniform_words
                            .get(size_idx as usize)
                            .copied()
                            .unwrap_or(0)
                            * 4
                    });
                descriptors.push(BufferDescriptor::new_constant(
                    pair.set_index,
                    pair.binding,
                    slot as i32,
                    fixed_size,
                ));
            }
        }

        descriptors
    }

    /// Return storage buffer descriptors including `NX-174` (`BufferUsageFlags::BOUNDED`).
    pub fn get_storage_buffer_descriptors(&self) -> Vec<BufferDescriptor> {
        let mut descriptors = Vec::with_capacity(self.sb_slots_order.len());

        for &(key, slot) in &self.sb_slots_order {
            let pair = self.sb_slot_to_binding_map[slot as usize];
            if pair.binding >= 0 {
                let (sb_cb_slot, sb_cb_offset) = unpack_sb_cb_info(key);
                let mut flags = if (self.sb_slot_written & (1u32 << (slot as u32))) != 0 {
                    BufferUsageFlags::WRITE
                } else {
                    BufferUsageFlags::NONE
                };
                if (self.sb_slot_bounded & (1u32 << (slot as u32))) != 0 {
                    flags |= BufferUsageFlags::BOUNDED;
                }
                descriptors.push(BufferDescriptor::new_storage(
                    pair.set_index,
                    pair.binding,
                    slot,
                    sb_cb_slot,
                    sb_cb_offset,
                    flags,
                ));
            }
        }

        descriptors
    }

    /// Return texture descriptors with `NX-175` / `NX-177` (`buffer_texture_biases`).
    pub fn get_texture_descriptors(&self, include_arrays: bool) -> Vec<TextureDescriptor> {
        self.get_descriptors(
            &self.used_textures_order,
            include_arrays,
            &self.properties.buffer_texture_biases,
        )
    }

    /// Return image descriptors with `NX-176` / `NX-177` (`buffer_image_biases`).
    pub fn get_image_descriptors(&self, include_arrays: bool) -> Vec<TextureDescriptor> {
        self.get_descriptors(
            &self.used_images_order,
            include_arrays,
            &self.properties.buffer_image_biases,
        )
    }

    fn get_descriptors(
        &self,
        used_resources: &[(TextureInfo, TextureMeta)],
        include_arrays: bool,
        bias_map: &BTreeMap<SetBindingPair, i32>,
    ) -> Vec<TextureDescriptor> {
        let mut descriptors = Vec::with_capacity(used_resources.len());
        let mut has_any_array = false;

        for &(info, meta) in used_resources {
            if info.array_length > 1 {
                has_any_array = true;
                continue;
            }
            let bias = bias_map
                .get(&SetBindingPair::new(meta.set, meta.binding))
                .copied()
                .unwrap_or(-1);
            descriptors.push(TextureDescriptor::new(
                meta.set,
                meta.binding,
                meta.ty,
                info.format,
                info.cbuf_slot,
                info.handle,
                info.array_length,
                info.separate,
                meta.usage_flags,
                bias,
            ));
        }

        if has_any_array && include_arrays {
            for &(info, meta) in used_resources {
                if info.array_length <= 1 {
                    continue;
                }
                let bias = bias_map
                    .get(&SetBindingPair::new(meta.set, meta.binding))
                    .copied()
                    .unwrap_or(-1);
                descriptors.push(TextureDescriptor::new(
                    meta.set,
                    meta.binding,
                    meta.ty,
                    info.format,
                    info.cbuf_slot,
                    info.handle,
                    info.array_length,
                    info.separate,
                    meta.usage_flags,
                    bias,
                ));
            }
        }

        descriptors
    }

    pub fn try_get_cbuf_slot_and_handle_for_texture(&self, binding: i32) -> Option<(i32, i32)> {
        self.used_textures_order
            .iter()
            .find(|(_, meta)| meta.binding == binding)
            .map(|(info, _)| (info.cbuf_slot, info.handle))
    }

    pub fn find_texture_descriptor_index(&self, binding: i32) -> Option<usize> {
        self.get_texture_descriptors(true)
            .iter()
            .position(|d| d.binding == binding)
    }

    pub fn find_image_descriptor_index(&self, binding: i32) -> Option<usize> {
        self.get_image_descriptors(true)
            .iter()
            .position(|d| d.binding == binding)
    }

    pub fn is_array_of_textures_or_images(&self, binding: i32, is_image: bool) -> bool {
        let list = if is_image {
            &self.used_images_order
        } else {
            &self.used_textures_order
        };
        list.iter()
            .find(|(_, meta)| meta.binding == binding)
            .is_some_and(|(info, _)| info.array_length != 1)
    }

    fn add_new_constant_buffer(&mut self, set_index: i32, binding: i32, name: String) {
        let ty = StructureType::new(vec![StructureField::new(
            AggregateType::ARRAY | AggregateType::VECTOR4 | AggregateType::FP32,
            "data",
            constants::CONSTANT_BUFFER_SIZE / 16,
        )]);
        self.properties
            .add_or_update_constant_buffer(BufferDefinition::new(
                BufferLayout::Std140,
                set_index,
                binding,
                name,
                ty,
            ));
    }

    fn add_new_storage_buffer(&mut self, set_index: i32, binding: i32, name: String) {
        let ty = StructureType::new(vec![StructureField::new(
            AggregateType::ARRAY | AggregateType::U32,
            "data",
            0,
        )]);
        self.properties
            .add_or_update_storage_buffer(BufferDefinition::new(
                BufferLayout::Std430,
                set_index,
                binding,
                name,
                ty,
            ));
    }

    #[inline]
    pub const fn get_shader_stage_prefix(stage: ShaderStage) -> &'static str {
        let idx = stage as usize;
        if idx >= STAGE_PREFIXES.len() {
            "invalid"
        } else {
            STAGE_PREFIXES[idx]
        }
    }
}

#[inline]
fn merge_texture_meta(mut meta: TextureMeta, existing: TextureMeta) -> TextureMeta {
    meta.set = existing.set;
    meta.binding = existing.binding;
    meta.usage_flags |= existing.usage_flags;
    if existing.accurate_type {
        meta.accurate_type = true;
        meta.ty = existing.ty;
    }
    meta
}

#[inline]
const fn div_round_up(value: i32, divisor: i32) -> i32 {
    (value + divisor - 1) / divisor
}

#[inline]
const fn pack_sb_cb_info(sb_cb_slot: i32, sb_cb_offset: i32) -> i32 {
    sb_cb_offset | (sb_cb_slot << 16)
}

#[inline]
const fn unpack_sb_cb_info(key: i32) -> (i32, i32) {
    (((key >> 16) as u8) as i32, (key as u16) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use polar_xlate_ir::{IrFunction, PolarAccessor, XlateJob};

    #[test]
    fn resource_manager_uniform_storage_and_buffer_image_bounds_nxnative() {
        let job = XlateJob::default();
        let mut acc = PolarAccessor::new(&[], &job, None, None);
        let mut rm = ResourceManager::new(ShaderStage::Fragment, None);
        rm.uniform_bounds = true;
        rm.buffer_image_bias = true;
        rm.storage_bounds = true;

        // c[0] is NOT bounded; c[3] IS bounded (size_index 0).
        let b_c0 = rm.get_constant_buffer_binding(&mut acc, 0);
        let b_c3 = rm.get_constant_buffer_binding(&mut acc, 3);
        rm.set_used_constant_buffer_binding(b_c0);
        rm.set_used_constant_buffer_binding(b_c3);
        assert!(!rm.properties.bounded_constant_buffers.contains_key(&b_c0));
        assert_eq!(rm.properties.bounded_constant_buffers.get(&b_c3), Some(&0));

        // Fixed read at word 7 -> fixed_size = 8 * 4 = 32 bytes; dynamic read declares bank 25.
        rm.note_uniform_read(&mut acc, b_c3, true, 7);
        assert_eq!(rm.properties.uniform_sizes_binding, -1);
        rm.note_uniform_read(&mut acc, b_c3, false, 0);
        assert!(rm.properties.uniform_sizes_binding >= 0);

        let cb_descs = rm.get_constant_buffer_descriptors();
        let c3_desc = cb_descs.iter().find(|d| d.slot == 3);
        assert!(c3_desc.is_some_and(|d| d.fixed_size == 32));
        assert!(cb_descs
            .iter()
            .any(|d| (d.slot as i32) == constants::NX_UNIFORM_SIZES_BANK));

        // Storage buffer from c[3] is bounded; GMEM_MAP_CB_SLOT (0xff) is NOT bounded.
        let sb_game = rm
            .try_get_storage_buffer_binding(&mut acc, 3, 0x10, true)
            .unwrap_or_else(|| unreachable!());
        let sb_pool = rm
            .try_get_storage_buffer_binding(&mut acc, GMEM_MAP_CB_SLOT, 0, false)
            .unwrap_or_else(|| unreachable!());
        assert!(rm.properties.bounded_storage_buffers.contains_key(&sb_game));
        assert!(!rm.properties.bounded_storage_buffers.contains_key(&sb_pool));
        assert!(rm.properties.storage_lengths_binding >= 0);

        let sb_descs = rm.get_storage_buffer_descriptors();
        assert_eq!(sb_descs.len(), 2);
        assert!(sb_descs[0]
            .flags
            .contains(BufferUsageFlags::WRITE | BufferUsageFlags::BOUNDED));
        assert!(!sb_descs[1].flags.contains(BufferUsageFlags::BOUNDED));

        // Buffer texture bias (bank 26).
        let tb = rm.get_texture_or_image_binding(
            &mut acc,
            Instruction::TEXTURE_SAMPLE,
            SamplerType::TEXTURE_BUFFER,
            TextureFormat::Unknown,
            TextureFlags::INT_COORDS,
            2,
            0x44,
            1,
            false,
        );
        rm.note_buffer_resource(&mut acc, false, tb.set_index, tb.binding);
        assert_eq!(rm.properties.buffer_texture_biases.get(&tb), Some(&0));
        assert!(rm.properties.buffer_image_bias_binding >= 0);
        let tex_descs = rm.get_texture_descriptors(true);
        assert_eq!(tex_descs[0].buffer_bias, 0);

        // HMMA scratch, raw last entry (zero_init), raw vector memory.
        let hmma_id = rm.get_hmma_scratch_memory_id(4);
        assert_eq!(
            rm.properties
                .shared_memories
                .get(&hmma_id)
                .map(|m| m.array_length),
            Some(1024)
        );
        let last_id = rm.add_raw_last_entry_memory();
        assert!(rm
            .properties
            .local_memories
            .get(&last_id)
            .is_some_and(|m| m.zero_init && m.name == "gmem_last_0"));
        let vec_id = rm.get_raw_vector_memory();
        assert_eq!(rm.get_raw_vector_memory(), vec_id);
    }

    #[test]
    fn resource_manager_unify_array_types_pragmata_nx172() {
        let job = XlateJob::default();
        let mut acc = PolarAccessor::new(&[], &job, None, None);
        let mut rm = ResourceManager::new(ShaderStage::Fragment, None);

        let pair = rm.get_texture_or_image_binding(
            &mut acc,
            Instruction::TEXTURE_SAMPLE,
            SamplerType::TEXTURE_2D,
            TextureFormat::Unknown,
            TextureFlags::NONE,
            2,
            0x3041_000E,
            1,
            false,
        );
        let pair2 = rm.get_texture_or_image_binding(
            &mut acc,
            Instruction::TEXTURE_SAMPLE,
            SamplerType::TEXTURE_2D | SamplerType::ARRAY,
            TextureFormat::Unknown,
            TextureFlags::NONE,
            2,
            0x3041_000E,
            1,
            false,
        );
        assert_eq!(pair, pair2);

        // Build IR with one plain 2D sample (2 coords) and one 2D array sample (3 coords) on `pair`.
        let mut arena = IrArena::new();
        let blk = arena.alloc_block(0);
        let u = arena.const_f32(0.5);
        let v = arena.const_f32(0.25);
        let layer = arena.const_f32(1.0);
        let d0 = arena.local();
        let d1 = arena.local();

        let plain_op = arena.alloc_texture_op(
            Instruction::TEXTURE_SAMPLE,
            SamplerType::TEXTURE_2D,
            TextureFormat::Unknown,
            TextureFlags::NONE,
            pair.set_index,
            pair.binding,
            0,
            &[d0],
            &[u, v],
        );
        let arr_op = arena.alloc_texture_op(
            Instruction::TEXTURE_SAMPLE,
            SamplerType::TEXTURE_2D | SamplerType::ARRAY,
            TextureFormat::Unknown,
            TextureFlags::NONE,
            pair.set_index,
            pair.binding,
            0,
            &[d1],
            &[u, v, layer],
        );
        arena.push_back(blk, plain_op);
        arena.push_back(blk, arr_op);
        let func_id = arena.alloc_function(IrFunction::new(vec![blk], "main", false, 0, 0));

        rm.unify_array_types(&mut arena, &[func_id]);

        // Plain 2D sample must now be 2D|ARRAY with a 0.0f layer inserted at source index 2.
        let op = arena.op(plain_op).unwrap_or_else(|| unreachable!());
        assert_eq!(
            op.texture.as_deref().map(|t| t.ty),
            Some(SamplerType::TEXTURE_2D | SamplerType::ARRAY)
        );
        assert_eq!(op.sources.len(), 3);
        assert_eq!(arena.operand(op.sources[2]).map(|o| o.as_f32()), Some(0.0));
        assert_eq!(
            rm.properties.textures.get(&pair).map(|d| d.ty),
            Some(SamplerType::TEXTURE_2D | SamplerType::ARRAY)
        );
        assert_eq!(
            rm.get_texture_descriptors(true)[0].ty,
            SamplerType::TEXTURE_2D | SamplerType::ARRAY
        );
    }
}
