// SPDX-License-Identifier: MIT
//! Maxwell attribute map (`AttributeMap.cs`) and attribute I/O emitters (`InstEmitAttribute.cs`).
//!
//! Ported 1:1 from:
//! - `Ryujinx.Graphics.Shader/Instructions/AttributeMap.cs`
//! - `Ryujinx.Graphics.Shader/Instructions/InstEmitAttribute.cs`
//!
//! Includes all 7 Polar `nxnative:` patches:
//! - `NX-052`: `AttributeMap` barycentric coordinates `0x3a8` (`BaryCoordNoPersp`) and
//!   `0x3b4` (`BaryCoord`)
//! - `NX-053`: `AttributeMap::create_output_store` for `DirectCbeWrites` hull shader outputs
//! - `NX-062`: `emit_ipa` optional `at: Option<OperandId>` offset parameter (Ampere `AIpa`)
//! - `NX-063`: perspective `BaryCoord` (`0x3b4..0x3bc`) multiplied by `FragmentCoord.w`
//! - `NX-064`: `IPA` offset evaluation via `DDX`/`DDY` derivatives (`s4 / 16` in bits 8..11 / 24..27)
//! - `NX-065`: `ISBERD.O` with `uses_direct_cbe` loads `IoVariable::IsbeOutput`
//! - `NX-066`: `is_interpolated_float` helper gating derivative offset evaluation

use std::collections::BTreeMap;
use std::sync::OnceLock;

use polar_xlate_decoders::inst_decoders::{
    InstAl2p, InstAld, InstAst, InstIpa, InstIsberd, InstOutC, InstOutI, InstOutR, IpaOp, OutType,
};
use polar_xlate_ir::{
    attribute_consts, constants, register_consts, AggregateType, AttributeType, GpuAccessor,
    Instruction, IoVariable, IrArena, NodeId, OperandId, PixelImap, Register, RegisterType,
    ShaderStage, StorageKind, SupportBuffer, SupportBufferField, TargetApi, XlateResult,
};

use super::core::{get_dest, get_src_reg};
use crate::definitions::ShaderDefinitions;
use crate::EmitterContext;

// ============================================================================
// AttributeMap.cs
// ============================================================================

const STAGE_VERTEX: u8 = 1 << (ShaderStage::Vertex as u8);
const STAGE_TESS_CTRL: u8 = 1 << (ShaderStage::TessellationControl as u8);
const STAGE_TESS_EVAL: u8 = 1 << (ShaderStage::TessellationEvaluation as u8);
const STAGE_GEOMETRY: u8 = 1 << (ShaderStage::Geometry as u8);
const STAGE_FRAGMENT: u8 = 1 << (ShaderStage::Fragment as u8);

const STAGE_NONE: u8 = 0;
const STAGE_TESSELLATION: u8 = STAGE_TESS_CTRL | STAGE_TESS_EVAL;
const STAGE_VERTEX_TESS_GEOM: u8 = STAGE_VERTEX | STAGE_TESSELLATION | STAGE_GEOMETRY;
const STAGE_TESS_GEOM_FRAG: u8 = STAGE_TESSELLATION | STAGE_GEOMETRY | STAGE_FRAGMENT;
const STAGE_ALL_GRAPHICS: u8 = STAGE_VERTEX | STAGE_TESSELLATION | STAGE_GEOMETRY | STAGE_FRAGMENT;

#[derive(Debug, Clone, Copy)]
struct AttributeEntry {
    base_offset: i32,
    ty: AggregateType,
    io_variable: IoVariable,
    input_mask: u8,
    output_mask: u8,
}

static ATTRIBUTES: OnceLock<BTreeMap<i32, AttributeEntry>> = OnceLock::new();
static ATTRIBUTES_PER_PATCH: OnceLock<BTreeMap<i32, AttributeEntry>> = OnceLock::new();

fn attributes_map() -> &'static BTreeMap<i32, AttributeEntry> {
    ATTRIBUTES.get_or_init(create_map)
}

fn attributes_per_patch_map() -> &'static BTreeMap<i32, AttributeEntry> {
    ATTRIBUTES_PER_PATCH.get_or_init(create_per_patch_map)
}

fn create_map() -> BTreeMap<i32, AttributeEntry> {
    let mut map = BTreeMap::new();

    add_attr(
        &mut map,
        0x060,
        AggregateType::S32,
        IoVariable::PrimitiveId,
        STAGE_TESS_GEOM_FRAG,
        STAGE_GEOMETRY,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x064,
        AggregateType::S32,
        IoVariable::Layer,
        STAGE_FRAGMENT,
        STAGE_VERTEX_TESS_GEOM,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x068,
        AggregateType::S32,
        IoVariable::ViewportIndex,
        STAGE_FRAGMENT,
        STAGE_VERTEX_TESS_GEOM,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x06c,
        AggregateType::FP32,
        IoVariable::PointSize,
        STAGE_NONE,
        STAGE_VERTEX_TESS_GEOM,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x070,
        AggregateType::VECTOR4 | AggregateType::FP32,
        IoVariable::Position,
        STAGE_TESS_GEOM_FRAG,
        STAGE_VERTEX_TESS_GEOM,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x080,
        AggregateType::VECTOR4 | AggregateType::FP32,
        IoVariable::UserDefined,
        STAGE_ALL_GRAPHICS,
        STAGE_VERTEX_TESS_GEOM,
        32,
        0x400,
    );
    add_attr(
        &mut map,
        0x280,
        AggregateType::VECTOR4 | AggregateType::FP32,
        IoVariable::FrontColorDiffuse,
        STAGE_TESS_GEOM_FRAG,
        STAGE_VERTEX_TESS_GEOM,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x290,
        AggregateType::VECTOR4 | AggregateType::FP32,
        IoVariable::FrontColorSpecular,
        STAGE_TESS_GEOM_FRAG,
        STAGE_VERTEX_TESS_GEOM,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x2a0,
        AggregateType::VECTOR4 | AggregateType::FP32,
        IoVariable::BackColorDiffuse,
        STAGE_TESS_GEOM_FRAG,
        STAGE_VERTEX_TESS_GEOM,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x2b0,
        AggregateType::VECTOR4 | AggregateType::FP32,
        IoVariable::BackColorSpecular,
        STAGE_TESS_GEOM_FRAG,
        STAGE_VERTEX_TESS_GEOM,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x2c0,
        AggregateType::ARRAY | AggregateType::FP32,
        IoVariable::ClipDistance,
        STAGE_TESS_GEOM_FRAG,
        STAGE_VERTEX_TESS_GEOM,
        8,
        0x400,
    );
    add_attr(
        &mut map,
        0x2e0,
        AggregateType::VECTOR2 | AggregateType::FP32,
        IoVariable::PointCoord,
        STAGE_FRAGMENT,
        STAGE_NONE,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x2e8,
        AggregateType::FP32,
        IoVariable::FogCoord,
        STAGE_TESS_GEOM_FRAG,
        STAGE_VERTEX_TESS_GEOM,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x2f0,
        AggregateType::VECTOR2 | AggregateType::FP32,
        IoVariable::TessellationCoord,
        STAGE_TESS_EVAL,
        STAGE_NONE,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x2f8,
        AggregateType::S32,
        IoVariable::InstanceId,
        STAGE_VERTEX,
        STAGE_NONE,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x2fc,
        AggregateType::S32,
        IoVariable::VertexId,
        STAGE_VERTEX,
        STAGE_NONE,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x300,
        AggregateType::VECTOR4 | AggregateType::FP32,
        IoVariable::TextureCoord,
        STAGE_TESS_GEOM_FRAG,
        STAGE_VERTEX_TESS_GEOM,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x3a0,
        AggregateType::ARRAY | AggregateType::S32,
        IoVariable::ViewportMask,
        STAGE_FRAGMENT,
        STAGE_VERTEX_TESS_GEOM,
        1,
        0x400,
    );
    // nxnative: (NX-052) pixel barycentric coordinates: 3 words each (`0x3a8..0x3b0` screen-linear,
    // `0x3b4..0x3bc` perspective divided by w in `emit_ipa`).
    add_attr(
        &mut map,
        0x3a8,
        AggregateType::VECTOR3 | AggregateType::FP32,
        IoVariable::BaryCoordNoPersp,
        STAGE_FRAGMENT,
        STAGE_NONE,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        attribute_consts::BARY_COORD_X,
        AggregateType::VECTOR3 | AggregateType::FP32,
        IoVariable::BaryCoord,
        STAGE_FRAGMENT,
        STAGE_NONE,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x3fc,
        AggregateType::BOOL,
        IoVariable::FrontFacing,
        STAGE_FRAGMENT,
        STAGE_NONE,
        1,
        0x400,
    );

    map
}

fn create_per_patch_map() -> BTreeMap<i32, AttributeEntry> {
    let mut map = BTreeMap::new();

    add_attr(
        &mut map,
        0x000,
        AggregateType::VECTOR4 | AggregateType::FP32,
        IoVariable::TessellationLevelOuter,
        STAGE_TESS_EVAL,
        STAGE_TESS_CTRL,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x010,
        AggregateType::VECTOR2 | AggregateType::FP32,
        IoVariable::TessellationLevelInner,
        STAGE_TESS_EVAL,
        STAGE_TESS_CTRL,
        1,
        0x400,
    );
    add_attr(
        &mut map,
        0x018,
        AggregateType::VECTOR4 | AggregateType::FP32,
        IoVariable::UserDefined,
        STAGE_TESS_EVAL,
        STAGE_TESS_CTRL,
        31,
        0x200,
    );

    map
}

#[allow(clippy::too_many_arguments)]
fn add_attr(
    attributes: &mut BTreeMap<i32, AttributeEntry>,
    mut offset: i32,
    ty: AggregateType,
    io_variable: IoVariable,
    input_mask: u8,
    output_mask: u8,
    count: i32,
    upper_bound: i32,
) {
    let base_offset = offset;
    let elements_count = get_element_count(ty);

    for _ in 0..count {
        for _ in 0..elements_count {
            attributes.insert(
                offset,
                AttributeEntry {
                    base_offset,
                    ty,
                    io_variable,
                    input_mask,
                    output_mask,
                },
            );
            offset += 4;
            if offset >= upper_bound {
                return;
            }
        }
    }
}

/// Emit an IR load for a guest attribute offset (`AttributeMap.GenerateAttributeLoad`).
pub fn generate_attribute_load(
    context: &mut EmitterContext<'_>,
    mut prim_vertex: Option<OperandId>,
    offset: i32,
    is_output: bool,
    is_per_patch: bool,
) -> OperandId {
    let map = if is_per_patch {
        attributes_per_patch_map()
    } else {
        attributes_map()
    };

    let Some(&entry) = map.get(&offset) else {
        context.log(&format!("Attribute offset 0x{offset:X} is not valid."));
        return context.const_i32(0);
    };

    let Some((stage, supported, has_per_loc, ty)) = context.env().map(|env| {
        let stage = env.stage();
        let inner_index = (offset - entry.base_offset) / 4;
        let io_var = resolve_io_variable(stage, &entry);
        let supported = is_supported_by_host(env.gpu_accessor, stage, entry.io_variable);
        let has_per_loc = env
            .definitions
            .has_per_location_input_or_output(io_var, is_output);
        let ty = resolve_attr_type(env.definitions, is_output, inner_index, &entry);
        (stage, supported, has_per_loc, ty)
    }) else {
        return context.const_i32(0);
    };

    let valid_use_mask = if is_output {
        entry.output_mask
    } else {
        entry.input_mask
    };

    if ((1u8 << (stage as u8)) & valid_use_mask) == STAGE_NONE {
        context.log(&format!(
            "Attribute offset 0x{offset:X} ({:?}) is not valid for stage {stage:?}.",
            entry.io_variable
        ));
        return context.const_i32(0);
    }

    if !supported {
        context.log(&format!(
            "Attribute offset 0x{offset:X} ({:?}) is not supported by the host for stage {stage:?}.",
            entry.io_variable
        ));
        return context.const_i32(0);
    }

    if has_invocation_id(stage, is_output) && !is_per_patch {
        prim_vertex = Some(context.load_io(StorageKind::Input, IoVariable::InvocationId, None));
    }

    let inner_offset = offset - entry.base_offset;
    let inner_index = inner_offset / 4;

    let storage_kind = if is_per_patch {
        if is_output {
            StorageKind::OutputPerPatch
        } else {
            StorageKind::InputPerPatch
        }
    } else if is_output {
        StorageKind::Output
    } else {
        StorageKind::Input
    };

    let io_variable = resolve_io_variable(stage, &entry);
    let element_count = get_element_count(ty);
    let is_array = ty.contains(AggregateType::ARRAY);
    let has_array_index = is_array || has_per_loc;
    let has_element_index = element_count > 1;

    if has_array_index && has_element_index {
        let array_index = inner_index / element_count;
        let element_index = inner_index - (array_index * element_count);
        let c_arr = context.const_i32(array_index);
        let c_elem = context.const_i32(element_index);

        if prim_vertex.is_none() || is_array {
            context.load_io_array(storage_kind, io_variable, prim_vertex, c_arr, c_elem)
        } else {
            context.load_io_array(
                storage_kind,
                io_variable,
                Some(c_arr),
                prim_vertex.unwrap_or(OperandId::NONE),
                c_elem,
            )
        }
    } else if has_array_index || has_element_index {
        let c_idx = context.const_i32(inner_index);
        if prim_vertex.is_none() || is_array || !has_array_index {
            context.load_io_elem(storage_kind, io_variable, prim_vertex, c_idx)
        } else {
            context.load_io_elem(
                storage_kind,
                io_variable,
                Some(c_idx),
                prim_vertex.unwrap_or(OperandId::NONE),
            )
        }
    } else {
        context.load_io(storage_kind, io_variable, prim_vertex)
    }
}

/// Emit an IR store for a guest output attribute offset (`AttributeMap.GenerateAttributeStore`).
pub fn generate_attribute_store(
    context: &mut EmitterContext<'_>,
    offset: i32,
    is_per_patch: bool,
    value: OperandId,
) {
    let map = if is_per_patch {
        attributes_per_patch_map()
    } else {
        attributes_map()
    };

    let Some(&entry) = map.get(&offset) else {
        context.log(&format!("Attribute offset 0x{offset:X} is not valid."));
        return;
    };

    let Some((stage, supported, has_per_loc, ty)) = context.env().map(|env| {
        let stage = env.stage();
        let inner_index = (offset - entry.base_offset) / 4;
        let io_var = resolve_io_variable(stage, &entry);
        let supported = is_supported_by_host(env.gpu_accessor, stage, entry.io_variable);
        let has_per_loc = env
            .definitions
            .has_per_location_input_or_output(io_var, true);
        let ty = resolve_attr_type(env.definitions, true, inner_index, &entry);
        (stage, supported, has_per_loc, ty)
    }) else {
        return;
    };

    if ((1u8 << (stage as u8)) & entry.output_mask) == STAGE_NONE {
        context.log(&format!(
            "Attribute offset 0x{offset:X} ({:?}) is not valid for stage {stage:?}.",
            entry.io_variable
        ));
        return;
    }

    if !supported {
        context.log(&format!(
            "Attribute offset 0x{offset:X} ({:?}) is not supported by the host for stage {stage:?}.",
            entry.io_variable
        ));
        return;
    }

    let invocation_id = if has_invocation_id(stage, true) && !is_per_patch {
        Some(context.load_io(StorageKind::Input, IoVariable::InvocationId, None))
    } else {
        None
    };

    let inner_offset = offset - entry.base_offset;
    let inner_index = inner_offset / 4;
    let storage_kind = if is_per_patch {
        StorageKind::OutputPerPatch
    } else {
        StorageKind::Output
    };
    let io_variable = resolve_io_variable(stage, &entry);
    let element_count = get_element_count(ty);
    let is_array = ty.contains(AggregateType::ARRAY);
    let has_array_index = is_array || has_per_loc;
    let has_element_index = element_count > 1;

    if has_array_index && has_element_index {
        let array_index = inner_index / element_count;
        let element_index = inner_index - (array_index * element_count);
        let c_arr = context.const_i32(array_index);
        let c_elem = context.const_i32(element_index);

        if invocation_id.is_none() || is_array {
            context.store_io_array(
                storage_kind,
                io_variable,
                invocation_id,
                c_arr,
                c_elem,
                value,
            );
        } else {
            context.store_io_array(
                storage_kind,
                io_variable,
                Some(c_arr),
                invocation_id.unwrap_or(OperandId::NONE),
                c_elem,
                value,
            );
        }
    } else if has_array_index || has_element_index {
        let c_idx = context.const_i32(inner_index);
        if invocation_id.is_none() || is_array || !has_array_index {
            context.store_io_elem(storage_kind, io_variable, invocation_id, c_idx, value);
        } else {
            context.store_io_elem(
                storage_kind,
                io_variable,
                Some(c_idx),
                invocation_id.unwrap_or(OperandId::NONE),
                value,
            );
        }
    } else {
        context.store_io(storage_kind, io_variable, invocation_id, value);
    }
}

/// `nxnative:` (`NX-053`) Build a standalone `Store(Output, ...)` IR node for a per-vertex
/// output word (used by `DirectCbeWrites` to lower hull shader circular-buffer stores).
///
/// Returns `Err(reason)` when the word is not a valid output of the stage.
pub fn create_output_store(
    arena: &mut IrArena,
    definitions: &ShaderDefinitions,
    gpu_accessor: &dyn GpuAccessor,
    offset: i32,
    mut invocation_id: Option<OperandId>,
    value: OperandId,
) -> Result<NodeId, String> {
    let Some(&entry) = attributes_map().get(&offset) else {
        return Err(format!("attribute offset 0x{offset:X} is not valid"));
    };

    let stage = definitions.stage;
    if ((1u8 << (stage as u8)) & entry.output_mask) == STAGE_NONE
        || !is_supported_by_host(gpu_accessor, stage, entry.io_variable)
    {
        return Err(format!(
            "attribute offset 0x{offset:X} ({:?}) is not an output of stage {stage:?} here",
            entry.io_variable
        ));
    }

    if !has_invocation_id(stage, true) {
        invocation_id = None;
    }

    let inner_index = (offset - entry.base_offset) / 4;
    let io_variable = resolve_io_variable(stage, &entry);
    let ty = resolve_attr_type(definitions, true, inner_index, &entry);
    let element_count = get_element_count(ty);

    let is_array = ty.contains(AggregateType::ARRAY);
    let has_array_index =
        is_array || definitions.has_per_location_input_or_output(io_variable, true);
    let has_element_index = element_count > 1;

    let mut sources = Vec::with_capacity(5);
    sources.push(arena.const_i32(io_variable as i32));

    if has_array_index && has_element_index {
        let array_index = inner_index / element_count;
        let element_index = inner_index - (array_index * element_count);

        if invocation_id.is_none() || is_array {
            if let Some(inv) = invocation_id {
                sources.push(inv);
            }
            sources.push(arena.const_i32(array_index));
        } else {
            sources.push(arena.const_i32(array_index));
            if let Some(inv) = invocation_id {
                sources.push(inv);
            }
        }
        sources.push(arena.const_i32(element_index));
    } else if has_array_index || has_element_index {
        if invocation_id.is_none() || is_array || !has_array_index {
            if let Some(inv) = invocation_id {
                sources.push(inv);
            }
            sources.push(arena.const_i32(inner_index));
        } else {
            sources.push(arena.const_i32(inner_index));
            if let Some(inv) = invocation_id {
                sources.push(inv);
            }
        }
    } else if let Some(inv) = invocation_id {
        sources.push(inv);
    }

    sources.push(value);

    Ok(arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::Output,
        OperandId::NONE,
        &sources,
    ))
}

/// Resolve the output [`IoVariable`] and location for an attribute byte offset
/// (`AttributeMap.GetIoVariable`).
pub fn get_io_variable(definitions: &ShaderDefinitions, offset: i32) -> (IoVariable, i32) {
    let Some(&entry) = attributes_map().get(&offset) else {
        return (IoVariable::Invalid, 0);
    };

    if ((1u8 << (definitions.stage as u8)) & entry.output_mask) == STAGE_NONE {
        return (IoVariable::Invalid, 0);
    }

    let location = if definitions.has_per_location_input_or_output(entry.io_variable, true) {
        (offset - entry.base_offset) / 16
    } else {
        0
    };

    (resolve_io_variable(definitions.stage, &entry), location)
}

#[inline]
pub const fn has_primitive_vertex(stage: ShaderStage, is_output: bool) -> bool {
    if is_output {
        return false;
    }
    matches!(
        stage,
        ShaderStage::TessellationControl
            | ShaderStage::TessellationEvaluation
            | ShaderStage::Geometry
    )
}

#[inline]
pub const fn has_invocation_id(stage: ShaderStage, is_output: bool) -> bool {
    is_output && matches!(stage, ShaderStage::TessellationControl)
}

fn is_supported_by_host(
    gpu_accessor: &dyn GpuAccessor,
    stage: ShaderStage,
    io_variable: IoVariable,
) -> bool {
    if io_variable == IoVariable::ViewportIndex
        && !matches!(stage, ShaderStage::Geometry | ShaderStage::Fragment)
    {
        gpu_accessor.query_host_supports_viewport_index_vertex_tessellation()
    } else if io_variable == IoVariable::ViewportMask {
        gpu_accessor.query_host_supports_viewport_mask()
    } else {
        true
    }
}

#[inline]
const fn resolve_io_variable(stage: ShaderStage, entry: &AttributeEntry) -> IoVariable {
    if matches!(entry.io_variable, IoVariable::Position) && matches!(stage, ShaderStage::Fragment) {
        IoVariable::FragmentCoord
    } else {
        entry.io_variable
    }
}

fn resolve_attr_type(
    definitions: &ShaderDefinitions,
    is_output: bool,
    inner_index: i32,
    entry: &AttributeEntry,
) -> AggregateType {
    if entry.io_variable == IoVariable::UserDefined {
        definitions.get_user_defined_type((inner_index / 4) as usize, is_output)
    } else if entry.io_variable == IoVariable::FragmentOutputColor {
        definitions.get_fragment_output_color_type((inner_index / 4) as usize)
    } else {
        entry.ty
    }
}

#[inline]
const fn get_element_count(ty: AggregateType) -> i32 {
    let masked = AggregateType::from_bits(ty.bits() & AggregateType::ELEMENT_COUNT_MASK.bits());
    if masked.bits() == AggregateType::VECTOR2.bits() {
        2
    } else if masked.bits() == AggregateType::VECTOR3.bits() {
        3
    } else if masked.bits() == AggregateType::VECTOR4.bits() {
        4
    } else {
        1
    }
}

// ============================================================================
// InstEmitAttribute.cs
// ============================================================================

pub fn emit_al2p(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstAl2p);
    let src_a = get_src_reg(context, op.src_a(), false);
    let c_imm = context.const_i32(op.imm11());
    let sum = context.iadd(src_a, c_imm);
    let dest = get_dest(context, op.dest());
    context.copy(dest, sum);
    Ok(())
}

pub fn emit_ald(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstAld);
    emit_ald_inner(
        context,
        op.dest(),
        op.src_a(),
        op.src_b(),
        op.imm11(),
        i32::from(op.al_size().raw()),
        op.p(),
        op.o(),
        op.phys(),
    );
    Ok(())
}

/// Shared Maxwell (`ALD`) and Ampere (`AAld`) attribute load emitter.
#[allow(clippy::too_many_arguments)]
pub fn emit_ald_inner(
    context: &mut EmitterContext<'_>,
    dest: i32,
    src_a: i32,
    src_b: i32,
    imm11: i32,
    al_size: i32,
    p: bool,
    o: bool,
    phys: bool,
) {
    let stage = context
        .env()
        .map_or(ShaderStage::Compute, |env| env.stage());
    let mut has_prim_vertex = has_primitive_vertex(stage, o) && !p;
    if !phys {
        has_prim_vertex &= attr_has_primitive_vertex(imm11);
    }

    let prim_vertex = if has_prim_vertex {
        let reg_b = get_src_reg(context, src_b, false);
        Some(context.copy_to_local(reg_b))
    } else {
        None
    };

    for index in 0..=al_size {
        let rd = Register::new(dest + index, RegisterType::Gpr);
        if rd.is_rz() {
            break;
        }

        if phys {
            let reg_a = get_src_reg(context, src_a, false);
            let c_base = context.const_i32(attribute_consts::USER_ATTRIBUTE_BASE);
            let offset = context.isubtract(reg_a, c_base);
            let c4 = context.const_i32(4);
            let vec_index = context.shift_right_u32(offset, c4);
            let c2 = context.const_i32(2);
            let shifted = context.shift_right_u32(offset, c2);
            let c3 = context.const_i32(3);
            let elem_index = context.bitwise_and(shifted, c3);

            let storage_kind = if o {
                StorageKind::Output
            } else {
                StorageKind::Input
            };
            let loaded = context.load_io_array(
                storage_kind,
                IoVariable::UserDefined,
                prim_vertex,
                vec_index,
                elem_index,
            );
            let dst = context.register(rd);
            context.copy(dst, loaded);
        } else if src_b == register_consts::REGISTER_ZERO_INDEX || p {
            let offset = fixed_func_to_user_attribute(context, imm11 + index * 4, o);
            let is_output = o && can_load_output(offset);

            if !p && !is_output {
                if let Some(value) = try_convert_id_to_index_for_vulkan(context, offset) {
                    let dst = context.register(rd);
                    context.copy(dst, value);
                    continue;
                }
            }

            let mut value = generate_attribute_load(context, prim_vertex, offset, is_output, p);

            let scaled_check = context.env().map(|env| {
                let needs_scaled_conv = (!env.definitions.supports_scaled_vertex_formats
                    || context.vertex_as_compute)
                    && env.stage() == ShaderStage::Vertex
                    && !o
                    && (0x80..0x280).contains(&offset);
                let attr_type = if needs_scaled_conv {
                    Some(
                        env.definitions
                            .get_attribute_type(((offset - 0x80) >> 4) as usize),
                    )
                } else {
                    None
                };
                let halve_prim = offset == attribute_consts::PRIMITIVE_ID
                    && env.definitions.halve_primitive_id();
                (attr_type, halve_prim)
            });

            if let Some((attr_type, halve_prim)) = scaled_check {
                if let Some(attr_ty) = attr_type {
                    if attr_ty == AttributeType::SSCALED {
                        value = context.iconvert_s32_to_fp32(value);
                    } else if attr_ty == AttributeType::USCALED {
                        value = context.iconvert_u32_to_fp32(value);
                    }
                } else if halve_prim {
                    let c1 = context.const_i32(1);
                    value = context.shift_right_s32(value, c1);
                }
            }

            let dst = context.register(rd);
            context.copy(dst, value);
        } else {
            let offset = fixed_func_to_user_attribute(context, imm11 + index * 4, o);
            let is_output = o && can_load_output(offset);
            let val = generate_attribute_load(context, prim_vertex, offset, is_output, false);
            let dst = context.register(rd);
            context.copy(dst, val);
        }
    }
}

pub fn emit_ast(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstAst);
    emit_ast_inner(
        context,
        op.src_a(),
        op.src_b(),
        op.imm11(),
        i32::from(op.al_size().raw()),
        op.p(),
        op.phys(),
    );
    Ok(())
}

/// Shared Maxwell (`AST`) and Ampere (`AAst`) attribute store emitter.
pub fn emit_ast_inner(
    context: &mut EmitterContext<'_>,
    src_a: i32,
    data: i32,
    imm11: i32,
    al_size: i32,
    p: bool,
    phys: bool,
) {
    let stage = context
        .env()
        .map_or(ShaderStage::Compute, |env| env.stage());

    for index in 0..=al_size {
        if data + index > register_consts::REGISTER_ZERO_INDEX {
            break;
        }

        let rd = Register::new(data + index, RegisterType::Gpr);

        if phys {
            let reg_a = get_src_reg(context, src_a, false);
            let c_base = context.const_i32(attribute_consts::USER_ATTRIBUTE_BASE);
            let offset = context.isubtract(reg_a, c_base);
            let c4 = context.const_i32(4);
            let vec_index = context.shift_right_u32(offset, c4);
            let c2 = context.const_i32(2);
            let shifted = context.shift_right_u32(offset, c2);
            let c3 = context.const_i32(3);
            let elem_index = context.bitwise_and(shifted, c3);
            let invocation_id = if has_invocation_id(stage, true) {
                Some(context.load_io(StorageKind::Input, IoVariable::InvocationId, None))
            } else {
                None
            };
            let val = context.register(rd);
            context.store_io_array(
                StorageKind::Output,
                IoVariable::UserDefined,
                invocation_id,
                vec_index,
                elem_index,
                val,
            );
        } else {
            // TODO: Support indirect stores using Ra.
            let offset = imm11 + index * 4;
            let is_used = context
                .env()
                .is_none_or(|env| env.attribute_usage.is_used_output_attribute(offset));
            if !is_used {
                return;
            }

            let offset = fixed_func_to_user_attribute(context, offset, true);
            let val = context.register(rd);
            generate_attribute_store(context, offset, p, val);
        }
    }
}

pub fn emit_ipa(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIpa);
    let idx_addr = if op.idx() {
        Some(get_src_reg(context, op.src_a(), false))
    } else {
        None
    };
    emit_ipa_inner(
        context,
        idx_addr,
        op.imm10(),
        op.ipa_op(),
        op.src_b(),
        op.sat(),
        op.dest(),
        None,
    );
    Ok(())
}

/// Shared Maxwell (`IPA`) and Ampere (`AIpa`) fragment attribute interpolation emitter.
///
/// Includes Polar `nxnative:` patches:
/// - `NX-062`: `at` optional pixel-centre offset operand (Ampere `AIpa`)
/// - `NX-063`: perspective `BaryCoord` (`0x3b4..0x3bc`) multiplied by `FragmentCoord.w`
/// - `NX-064`: offset interpolation via screen derivatives `DDX`/`DDY`
/// - `NX-066`: `is_interpolated_float` check
#[allow(clippy::too_many_arguments)]
pub fn emit_ipa_inner(
    context: &mut EmitterContext<'_>,
    idx_address: Option<OperandId>,
    imm10: i32,
    ipa_op: IpaOp,
    src_b: i32,
    sat: bool,
    dest: i32,
    at: Option<OperandId>,
) {
    let mut res;
    let mut is_fixed_func = false;

    if let Some(idx_addr) = idx_address {
        let c_base = context.const_i32(attribute_consts::USER_ATTRIBUTE_BASE);
        let offset = context.isubtract(idx_addr, c_base);
        let c4 = context.const_i32(4);
        let vec_index = context.shift_right_u32(offset, c4);
        let c2 = context.const_i32(2);
        let shifted = context.shift_right_u32(offset, c2);
        let c3 = context.const_i32(3);
        let elem_index = context.bitwise_and(shifted, c3);

        res = context.load_io_array(
            StorageKind::Input,
            IoVariable::UserDefined,
            None,
            vec_index,
            elem_index,
        );
        let c3_w = context.const_i32(3);
        let w = context.load_io_elem(StorageKind::Input, IoVariable::FragmentCoord, None, c3_w);
        res = context.fp_multiply(res, w);
    } else {
        let (ff, selected) = try_fixed_func_to_user_attribute_ipa(context, imm10);
        is_fixed_func = ff;
        res = selected;

        if (attribute_consts::USER_ATTRIBUTE_BASE..attribute_consts::USER_ATTRIBUTE_END)
            .contains(&imm10)
        {
            let index = ((imm10 - attribute_consts::USER_ATTRIBUTE_BASE) >> 4) as usize;
            let is_perspective = context.env().is_some_and(|env| {
                env.definitions
                    .imap_types
                    .get(index)
                    .is_some_and(|im| im.first_used_type() == PixelImap::Perspective)
            });
            if is_perspective {
                let c3_w = context.const_i32(3);
                let w =
                    context.load_io_elem(StorageKind::Input, IoVariable::FragmentCoord, None, c3_w);
                res = context.fp_multiply(res, w);
            }
        } else if imm10 == attribute_consts::BARY_COORD_X
            || imm10 == attribute_consts::BARY_COORD_X + 4
            || imm10 == attribute_consts::BARY_COORD_X + 8
        {
            // nxnative: (NX-063) perspective barycentric coordinates are read divided by w.
            let c3_w = context.const_i32(3);
            let w = context.load_io_elem(StorageKind::Input, IoVariable::FragmentCoord, None, c3_w);
            res = context.fp_multiply(res, w);
        } else if imm10 == attribute_consts::POSITION_X || imm10 == attribute_consts::POSITION_Y {
            let c_rs = context.const_i32(SupportBufferField::RenderScale as i32);
            let c0 = context.const_i32(0);
            let render_scale = context.load_binding_2(
                StorageKind::ConstantBuffer,
                SupportBuffer::BINDING,
                c_rs,
                c0,
            );
            res = context.fp_divide(res, render_scale);

            if imm10 == attribute_consts::POSITION_Y {
                let flip_y = context.env().is_some_and(|env| {
                    env.options.target_api != TargetApi::OpenGL
                        && env.definitions.y_negate_enabled()
                });
                if flip_y {
                    let c_vp = context.const_i32(SupportBufferField::ViewportSize as i32);
                    let c1 = context.const_i32(1);
                    let viewport_height =
                        context.load_binding_2(StorageKind::ConstantBuffer, 0, c_vp, c1);
                    res = context.fp_subtract(viewport_height, res);
                }
            }
        } else if imm10 == attribute_consts::PRIMITIVE_ID {
            let halve = context
                .env()
                .is_some_and(|env| env.definitions.halve_primitive_id());
            if halve {
                let c1 = context.const_i32(1);
                res = context.shift_right_s32(res, c1);
            }
        } else if imm10 == attribute_consts::FRONT_FACING {
            let has_bug = context
                .env()
                .is_some_and(|env| env.gpu_accessor.query_host_has_front_facing_bug());
            if has_bug {
                let c1f = context.const_f32(1.0);
                let c0f = context.const_f32(0.0);
                let sel = context.conditional_select(res, c1f, c0f);
                let as_s32 = context.fp32_convert_to_s32(sel);
                let neg = context.inegate(as_s32);
                let c0 = context.const_i32(0);
                res = context.icompare_less(neg, c0);
            }
        }
    }

    if let Some(at_op) = at {
        if ipa_op != IpaOp::CONSTANT && (idx_address.is_some() || is_interpolated_float(imm10)) {
            // nxnative: (NX-064) linear screen-derivative interpolation at signed 1/16 px offset.
            let c20 = context.const_i32(20);
            let ox_shl = context.shift_left(at_op, c20);
            let c28_x = context.const_i32(28);
            let ox_s32 = context.shift_right_s32(ox_shl, c28_x);
            let ox_f32 = context.iconvert_s32_to_fp32(ox_s32);
            let inv16_x = context.const_f32(1.0 / 16.0);
            let ox = context.fp_multiply(ox_f32, inv16_x);

            let c4 = context.const_i32(4);
            let oy_shl = context.shift_left(at_op, c4);
            let c28_y = context.const_i32(28);
            let oy_s32 = context.shift_right_s32(oy_shl, c28_y);
            let oy_f32 = context.iconvert_s32_to_fp32(oy_s32);
            let inv16_y = context.const_f32(1.0 / 16.0);
            let oy = context.fp_multiply(oy_f32, inv16_y);

            let ddx_dst = context.local();
            let ddx = context.add(Instruction::DDX, ddx_dst, &[res]);
            let ddy_dst = context.local();
            let ddy = context.add(Instruction::DDY, ddy_dst, &[res]);

            let dx = context.fp_multiply(ddx, ox);
            let dy = context.fp_multiply(ddy, oy);
            let delta = context.fp_add(dx, dy);
            res = context.fp_add(res, delta);
        }
    }

    if ipa_op == IpaOp::MULTIPLY && !is_fixed_func {
        let multiplier = get_src_reg(context, src_b, false);
        res = context.fp_multiply(res, multiplier);
    }

    res = context.fp_saturate_cond_t(res, sat, Instruction::FP32);
    let dst = get_dest(context, dest);
    context.copy(dst, res);
}

pub fn emit_isberd(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstIsberd);

    // nxnative: (NX-065) hull shaders using direct circular-buffer writes read their own
    // outputs via ISBERD.O; `DirectCbeWrites` lowers `IoVariable::IsbeOutput`.
    let uses_direct_cbe = context.env().is_some_and(|env| env.uses_direct_cbe);
    if op.o() && uses_direct_cbe {
        let src_a = get_src_reg(context, op.src_a(), false);
        let loaded = context.load_io(StorageKind::Input, IoVariable::IsbeOutput, Some(src_a));
        let dest = get_dest(context, op.dest());
        context.copy(dest, loaded);
        return Ok(());
    }

    let dest = get_dest(context, op.dest());
    let src_a = get_src_reg(context, op.src_a(), false);
    context.copy(dest, src_a);
    Ok(())
}

pub fn emit_out_r(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstOutR);
    emit_out(
        context,
        (op.out_type().raw() & OutType::EMIT.raw()) != 0,
        (op.out_type().raw() & OutType::CUT.raw()) != 0,
    );
    Ok(())
}

pub fn emit_out_i(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstOutI);
    emit_out(
        context,
        (op.out_type().raw() & OutType::EMIT.raw()) != 0,
        (op.out_type().raw() & OutType::CUT.raw()) != 0,
    );
    Ok(())
}

pub fn emit_out_c(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstOutC);
    emit_out(
        context,
        (op.out_type().raw() & OutType::EMIT.raw()) != 0,
        (op.out_type().raw() & OutType::CUT.raw()) != 0,
    );
    Ok(())
}

pub fn emit_out(context: &mut EmitterContext<'_>, emit: bool, cut: bool) {
    if !(emit || cut) {
        context.log("Invalid OUT encoding.");
    }

    if emit {
        let last_in_vtx = context
            .env()
            .is_some_and(|env| env.definitions.last_in_vertex_pipeline);
        if last_in_vtx {
            let (temp_x, temp_y, temp_z) = context.prepare_for_vertex_return_saving_xyz();

            context.emit_vertex();

            // Restore output position value before transformation.
            if temp_x.is_some() {
                let c0 = context.const_i32(0);
                let dst = context.load_io_elem(StorageKind::Input, IoVariable::Position, None, c0);
                context.copy(dst, temp_x);
            }
            if temp_y.is_some() {
                let c1 = context.const_i32(1);
                let dst = context.load_io_elem(StorageKind::Input, IoVariable::Position, None, c1);
                context.copy(dst, temp_y);
            }
            if temp_z.is_some() {
                let c2 = context.const_i32(2);
                let dst = context.load_io_elem(StorageKind::Input, IoVariable::Position, None, c2);
                context.copy(dst, temp_z);
            }
        } else {
            context.emit_vertex();
        }
    }

    if cut {
        context.end_primitive();
    }
}

#[inline]
const fn attr_has_primitive_vertex(attr: i32) -> bool {
    attr != attribute_consts::PRIMITIVE_ID
        && attr != attribute_consts::TESS_COORD_X
        && attr != attribute_consts::TESS_COORD_Y
}

#[inline]
const fn can_load_output(attr: i32) -> bool {
    attr != attribute_consts::TESS_COORD_X && attr != attribute_consts::TESS_COORD_Y
}

/// `nxnative:` (`NX-066`) True for float attributes interpolated by the rasterizer (excludes
/// primitive/layer/viewport indices, viewport mask, and front-facing).
#[inline]
pub const fn is_interpolated_float(attr: i32) -> bool {
    (attr >= attribute_consts::POSITION_X && attr < attribute_consts::VIEWPORT_MASK)
        || (attr >= 0x3a8 && attr < attribute_consts::BARY_COORD_X + 12)
}

fn try_fixed_func_to_user_attribute_ipa(
    context: &mut EmitterContext<'_>,
    attr: i32,
) -> (bool, OperandId) {
    if (attribute_consts::FRONT_COLOR_DIFFUSE_R..attribute_consts::BACK_COLOR_DIFFUSE_R)
        .contains(&attr)
        || attr == attribute_consts::FOG_COORD
        || (attribute_consts::TEX_COORD_BASE..attribute_consts::TEX_COORD_END).contains(&attr)
    {
        let mapped = fixed_func_to_user_attribute(context, attr, false);
        (true, generate_ipa_load(context, mapped))
    } else if (attribute_consts::BACK_COLOR_DIFFUSE_R..attribute_consts::CLIP_DISTANCE_0)
        .contains(&attr)
    {
        let val = if ((attr >> 2) & 3) == 3 {
            1.0_f32
        } else {
            0.0_f32
        };
        (true, context.const_f32(val))
    } else {
        (false, generate_ipa_load(context, attr))
    }
}

#[inline]
fn generate_ipa_load(context: &mut EmitterContext<'_>, offset: i32) -> OperandId {
    generate_attribute_load(context, None, offset, false, false)
}

fn fixed_func_to_user_attribute(
    context: &mut EmitterContext<'_>,
    mut attr: i32,
    is_output: bool,
) -> i32 {
    let Some((stage, supports_layer_vt)) = context.env().map(|env| {
        (
            env.stage(),
            env.gpu_accessor
                .query_host_supports_layer_vertex_tessellation(),
        )
    }) else {
        return attr;
    };

    let fixed_start_attr = if supports_layer_vt { 0 } else { 1 };

    if attr == attribute_consts::LAYER && stage != ShaderStage::Geometry && !supports_layer_vt {
        attr = remap_fixed_func_attr(context, attr, attribute_consts::LAYER, 0, is_output);
        context.set_layer_output_attribute(attr);
    } else if attr == attribute_consts::FOG_COORD {
        attr = remap_fixed_func_attr(
            context,
            attr,
            attribute_consts::FOG_COORD,
            fixed_start_attr,
            is_output,
        );
    } else if (attribute_consts::FRONT_COLOR_DIFFUSE_R..attribute_consts::CLIP_DISTANCE_0)
        .contains(&attr)
    {
        attr = remap_fixed_func_attr(
            context,
            attr,
            attribute_consts::FRONT_COLOR_DIFFUSE_R,
            fixed_start_attr + 1,
            is_output,
        );
    } else if (attribute_consts::TEX_COORD_BASE..attribute_consts::TEX_COORD_END).contains(&attr) {
        attr = remap_fixed_func_attr(
            context,
            attr,
            attribute_consts::TEX_COORD_BASE,
            fixed_start_attr + 5,
            is_output,
        );
    }

    attr
}

fn remap_fixed_func_attr(
    context: &mut EmitterContext<'_>,
    attr: i32,
    base_attr: i32,
    base_index: i32,
    is_output: bool,
) -> i32 {
    let index = (attr - base_attr) >> 4;
    let user_attr_index = context.env().map_or(-1, |env| {
        env.attribute_usage
            .get_free_user_attribute(is_output, base_index + index)
    });

    if (user_attr_index as u32) < (constants::MAX_ATTRIBUTES as u32) {
        attribute_consts::USER_ATTRIBUTE_BASE + user_attr_index * 16 + (attr & 0xf)
    } else {
        context.log(&format!(
            "No enough user attributes for fixed attribute offset 0x{attr:X}."
        ));
        attr
    }
}

fn try_convert_id_to_index_for_vulkan(
    context: &mut EmitterContext<'_>,
    attr: i32,
) -> Option<OperandId> {
    let is_vulkan = context
        .env()
        .is_some_and(|env| env.options.target_api == TargetApi::Vulkan);
    if !is_vulkan {
        return None;
    }

    if attr == attribute_consts::INSTANCE_ID {
        let inst_idx = context.load_io(StorageKind::Input, IoVariable::InstanceIndex, None);
        let base_inst = context.load_io(StorageKind::Input, IoVariable::BaseInstance, None);
        Some(context.isubtract(inst_idx, base_inst))
    } else if attr == attribute_consts::VERTEX_ID {
        Some(context.load_io(StorageKind::Input, IoVariable::VertexIndex, None))
    } else {
        None
    }
}
