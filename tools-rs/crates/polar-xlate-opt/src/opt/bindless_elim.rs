// SPDX-License-Identifier: MIT
//! Bindless texture/image handle elimination pass (`BindlessElimination.cs`).
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Translation/Optimizations/BindlessElimination.cs`,
//! preserving all 20 `nxnative:` invariants (`NX-109`..`NX-128`):
//! - `NX-109`..`NX-113`: NVN `c[2]` table geometry and `NVN_SLOT_ARRAY_LENGTH = 32`
//! - `NX-114`: `defer_several` two-sweep candidate resolution (`try_table_handle`)
//! - `NX-115`, `NX-120`, `NX-123`: `DMSH_BINDLESS_TRACE` diagnostic tree (`describe`)
//! - `NX-116`..`NX-119`, `NX-121`, `NX-122`: phi & top-level `BitwiseOr` candidate harvesting
//!   across `c[2]` and game uniform buffers `c[3..16]` (nx2android #243, UE 5.4, FF Resonance,
//!   PRAGMATA loaded-handle pool guard)
//! - `NX-124`, `NX-125`: pooled texture/image bindless access from arbitrary handle sources
//! - `NX-126`: commutative sampler/texture OR ordering (Star Fox)
//! - `NX-127`, `NX-128`: transitive loop-phi equivalence (`try_get_operation`) including
//!   constant sampler OR operands (MHRise)

use std::collections::BTreeSet;

use polar_xlate_emit::maxwell::core::SAMPLE_1D_AS_2D;
use polar_xlate_emit::ResourceManager;
use polar_xlate_ir::{
    constants, BlockId, GpuAccessor, Instruction, IrArena, IrNodeKind, NodeId, OperandId,
    OperandType, SamplerType, ShaderProperties, StorageKind, TextureFlags, TextureFormat,
    TextureHandle, TextureHandleType, XlateError, XlateResult,
};

use super::bindless_array::MINIMUM_ARRAY_LENGTH;
use super::utils;

/// `nxnative:` (`NX-109`) NVN texture/image handle constant buffer slot (`c[2]`).
const NVN_TEXTURE_BUFFER_INDEX: i32 = 2;
/// `nxnative:` (`NX-110`) Slot array length for non-pooled arrays in `generate_bindless_access`.
const NVN_SLOT_ARRAY_LENGTH: i32 = 32;
/// `nxnative:` (`NX-111`) `c[2]` handle stride (`dmsh_abi.h DMSH_C2_ROW`).
const NVN_HANDLE_STRIDE: i32 = 8;
/// `nxnative:` (`NX-112`) `c[2]` combined texture table base (`dmsh_abi.h DMSH_C2_TEX`).
const NVN_COMBINED_TEX_BASE: i32 = 0x20;
/// `nxnative:` (`NX-113`) `c[2]` separate sampler table base (`dmsh_abi.h DMSH_C2_SAMP`, 128 slots).
const NVN_SEPARATE_SAMPLER_BASE: i32 = 0x568;
const NVN_SEPARATE_SAMPLER_END: i32 = NVN_SEPARATE_SAMPLER_BASE + NVN_HANDLE_STRIDE * 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableHandle {
    None,
    Set,
    Deferred,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HandleCandidate {
    texture: OperandId,
    sampler: Option<OperandId>,
}

/// Resolve bindless texture and image operations in `block` (`BindlessElimination.RunPass`).
///
/// `nxnative:` (`NX-114`): when `defer_several` is `true`, reads whose handle merges multiple
/// `c[2]`/`c[3..16]` candidates are deferred to the second sweep once all static reads have
/// registered their shapes.
pub fn run_pass(
    arena: &mut IrArena,
    block: BlockId,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    defer_several: bool,
) -> XlateResult<()> {
    let mut cur = arena.block_head(block);
    while cur.is_some() {
        let next = arena.next_node(cur);

        let Some((inst, ty, format, flags)) = arena.op(cur).and_then(|op| {
            op.texture
                .as_deref()
                .map(|m| (op.inst, m.ty, m.format, m.flags))
        }) else {
            cur = next;
            continue;
        };

        if !flags.intersects(TextureFlags::BINDLESS) {
            cur = next;
            continue;
        }

        if try_convert_bindless(arena, block, resource_manager, gpu_accessor, cur)? {
            cur = next;
            continue;
        }

        let table = try_table_handle(
            arena,
            block,
            resource_manager,
            gpu_accessor,
            cur,
            defer_several,
        )?;
        if table == TableHandle::Deferred {
            cur = next;
            continue;
        }

        let converted = table == TableHandle::Set
            && try_convert_bindless(arena, block, resource_manager, gpu_accessor, cur)?;

        if !converted
            && inst == Instruction::IMAGE_ATOMIC
            && flags.contains(TextureFlags::ATOMIC_METAL)
        {
            if format == TextureFormat::Unknown {
                let atomic_op = flags & TextureFlags::ATOMIC_MASK;
                if atomic_op == TextureFlags::MINIMUM || atomic_op == TextureFlags::MAXIMUM {
                    return Err(XlateError::UnsupportedOpcode(
                        "Metal image min/max requires known descriptor signedness.".to_owned(),
                    ));
                }
                if let Some(meta) = arena.op_mut(cur).and_then(|op| op.texture.as_mut()) {
                    meta.format = TextureFormat::R32Uint;
                }
            }

            if !generate_bindless_access(arena, resource_manager, gpu_accessor, cur) {
                return Err(XlateError::UnsupportedOpcode(
                    "Metal image atomics require a statically resolved image handle.".to_owned(),
                ));
            }

            cur = next;
            continue;
        }

        if !converted && !generate_bindless_access(arena, resource_manager, gpu_accessor, cur) {
            // Could not resolve bindless access: replace all destinations with 0 and delete node.
            let (cur_inst, cur_ty, cur_fmt, dests, handle_src) = match arena.op(cur) {
                Some(op) => (
                    op.inst,
                    op.texture.as_deref().map_or(ty, |m| m.ty),
                    op.texture.as_deref().map_or(format, |m| m.format),
                    op.dests.clone(),
                    op.get_source(0).unwrap_or(OperandId::NONE),
                ),
                None => {
                    cur = next;
                    continue;
                }
            };

            let type_name = if cur_inst.is_image() {
                cur_ty
                    .glsl_image_type_name(cur_fmt.component_type())
                    .unwrap_or_else(|_| format!("{cur_ty:?}"))
            } else {
                cur_ty
                    .glsl_texture_type_name()
                    .unwrap_or_else(|_| format!("{cur_ty:?}"))
            };

            gpu_accessor.log(&format!(
                "Failed to find handle source for bindless access of type \"{type_name}\"."
            ));

            // nxnative (NX-115): diagnostic handle description under DMSH_BINDLESS_TRACE.
            if bindless_trace_enabled() {
                eprintln!(
                    "bindless {type_name} handle: {}",
                    describe(arena, handle_src, 0)
                );
            }

            for dest in dests {
                let zero = arena.const_i32(0);
                let copy = arena.alloc_op(Instruction::COPY, dest, &[zero]);
                arena.insert_before(cur, copy);
            }

            utils::delete_node(arena, cur);
        }

        cur = next;
    }

    Ok(())
}

/// Return `true` when `leaf` is produced by a memory/helper load (`BindlessElimination.IsLoaded`).
fn is_loaded(arena: &IrArena, leaf: OperandId) -> bool {
    let asg = arena.operand(leaf).map_or(NodeId::NONE, |o| o.asg_op);
    arena.op(asg).is_some_and(|op| {
        matches!(op.inst, Instruction::LOAD | Instruction::CALL)
            || (op.inst == Instruction::COPY && op.storage_kind != StorageKind::None)
    })
}

/// Return `true` when `tex_op` is indexed via the global texture/image pool rather than a 32-slot
/// array (`BindlessElimination.IsPooled`).
#[inline]
const fn is_pooled(inst: Instruction, ty: SamplerType) -> bool {
    inst.is_image() || (ty.0 & SamplerType::MASK.0) != SamplerType::TEXTURE_BUFFER.0
}

/// `nxnative:` (`NX-116`..`NX-120`) Harvest NVN texture/image handle candidates from a phi tree
/// or top-level `BitwiseOr`, emitting runtime handle selection when multiple compatible candidates
/// reach the same read.
fn try_table_handle(
    arena: &mut IrArena,
    block: BlockId,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    node: NodeId,
    defer_several: bool,
) -> XlateResult<TableHandle> {
    let Some((inst, ty, format, flags, set, binding, comp_index, handle)) =
        arena.op(node).and_then(|op| {
            let meta = op.texture.as_deref()?;
            Some((
                op.inst,
                meta.ty,
                meta.format,
                meta.flags,
                meta.set,
                meta.binding,
                op.index,
                op.get_source(0)?,
            ))
        })
    else {
        return Ok(TableHandle::None);
    };

    let handle_asg = arena.operand(handle).map_or(NodeId::NONE, |o| o.asg_op);
    let is_phi_or_or = arena.phi(handle_asg).is_some()
        || arena
            .op(handle_asg)
            .is_some_and(|op| op.inst == Instruction::BITWISE_OR);

    // nxnative (NX-117): top-level BitwiseOr (R = word; R |= other word) is also handled here.
    if !is_phi_or_or || is_bindless_handle_allowed(arena, handle) {
        return Ok(TableHandle::None);
    }

    let pooled = is_pooled(inst, ty);
    let mut found: Vec<HandleCandidate> = Vec::new();

    for leaf in phi_leaves(arena, handle) {
        if is_table_word(arena, leaf) {
            add_candidate(arena, &mut found, leaf, None);
        } else if !inst.is_image()
            && arena
                .operand(leaf)
                .and_then(|o| arena.op(o.asg_op))
                .is_some_and(|op| op.inst == Instruction::BITWISE_OR && op.sources.len() >= 2)
        {
            let (or_s0, or_s1) = match arena.operand(leaf).and_then(|o| arena.op(o.asg_op)) {
                Some(op) => (op.sources[0], op.sources[1]),
                None => continue,
            };
            let textures = phi_leaves(arena, or_s0);
            let samplers = phi_leaves(arena, or_s1);

            if pooled
                && (textures.iter().any(|&l| is_loaded(arena, l))
                    || samplers.iter().any(|&l| is_loaded(arena, l)))
            {
                return Ok(TableHandle::None);
            }

            for &texture in &textures {
                for &sampler in &samplers {
                    let (t, sm) =
                        if is_sampler_word(arena, texture) && !is_sampler_word(arena, sampler) {
                            (sampler, texture)
                        } else {
                            (texture, sampler)
                        };

                    // nxnative (NX-118): c[2] texture tables or c[3..16] game uniform buffers
                    // ORed with a same-bank sampler word or a constant sampler (low 20 bits == 0).
                    let valid_sampler = is_same_bank_word(arena, sm, t)
                        || arena.operand(sm).is_some_and(|o| {
                            o.ty == OperandType::Constant && (o.value & 0xfffff) == 0
                        });
                    if is_handle_texture_word(arena, t) && valid_sampler {
                        add_candidate(arena, &mut found, t, Some(sm));
                    }
                }
            }
        } else if arena
            .operand(leaf)
            .and_then(|o| arena.op(o.asg_op))
            .is_some_and(|op| op.inst == Instruction::LOAD)
            || (pooled && is_loaded(arena, leaf))
        {
            return Ok(TableHandle::None);
        }
    }

    // nxnative (NX-119): drop standalone words that are already part of an ORed candidate.
    let snapshot = found.clone();
    found.retain(|cand| {
        if cand.sampler.is_some() {
            return true;
        }
        let cand_val = arena.operand(cand.texture).map(|o| o.value);
        !snapshot.iter().any(|other| {
            let Some(other_sm) = other.sampler else {
                return false;
            };
            let other_tex_val = arena.operand(other.texture).map(|o| o.value);
            let other_sm_cbuf = arena
                .operand(other_sm)
                .filter(|o| o.ty == OperandType::ConstantBuffer)
                .map(|o| o.value);
            other_tex_val == cand_val || other_sm_cbuf == cand_val
        })
    });

    if found.len() > 1 {
        if inst.is_image_store() {
            return Ok(TableHandle::None);
        }

        if defer_several {
            return Ok(TableHandle::Deferred);
        }

        found.retain(|cand| {
            let Some(tex_op) = arena.operand(cand.texture) else {
                return false;
            };
            let types = resource_manager.get_texture_types(
                tex_op.cbuf_slot(),
                tex_op.cbuf_offset(),
                inst.is_image(),
            );
            types.into_iter().all(|t| same_shape(t, ty))
        });
    }

    if found.is_empty() {
        return Ok(TableHandle::None);
    }

    let last = found.len() - 1;
    let orig_sources = arena
        .op(node)
        .map(|o| o.sources.clone())
        .unwrap_or_default();
    let dests_count = arena.op(node).map_or(0, |o| o.dests.len());

    let mut matches: Vec<OperandId> = Vec::with_capacity(last);
    let mut results: Vec<Vec<OperandId>> = Vec::with_capacity(last);

    for &cand in &found[..last] {
        let candidate = candidate_handle(arena, node, cand);
        let mut sources = orig_sources.clone();
        if !sources.is_empty() {
            sources[0] = candidate;
        }
        let mut cand_dests = Vec::with_capacity(dests_count);
        for _ in 0..dests_count {
            cand_dests.push(arena.local());
        }

        let read_node = arena.alloc_texture_op(
            inst,
            ty,
            format,
            flags,
            set,
            binding,
            comp_index,
            &cand_dests,
            &sources,
        );
        arena.insert_before(node, read_node);

        if !try_convert_bindless(arena, block, resource_manager, gpu_accessor, read_node)? {
            for &d in &cand_dests {
                let zero = arena.const_i32(0);
                let copy = arena.alloc_op(Instruction::COPY, d, &[zero]);
                arena.insert_before(read_node, copy);
            }
            utils::delete_node(arena, read_node);
        }

        let match_op = arena.local();
        let cmp = arena.alloc_op(Instruction::COMPARE_EQUAL, match_op, &[handle, candidate]);
        arena.insert_before(node, cmp);

        matches.push(match_op);
        results.push(cand_dests);
    }

    let last_candidate = candidate_handle(arena, node, found[last]);
    arena.set_source(node, 0, last_candidate);

    let mut after = node;
    if last > 0 {
        for dest_index in 0..dests_count {
            let Some(dest) = arena.op(node).and_then(|o| o.get_dest(dest_index)) else {
                continue;
            };
            let mut value = arena.local();
            arena.set_dest(node, dest_index, value);

            for (index, (&match_op, res_vec)) in
                matches.iter().zip(results.iter()).enumerate().rev()
            {
                let selected = if index == 0 { dest } else { arena.local() };
                let Some(&res_dest) = res_vec.get(dest_index) else {
                    continue;
                };
                let sel = arena.alloc_op(
                    Instruction::CONDITIONAL_SELECT,
                    selected,
                    &[match_op, res_dest, value],
                );
                arena.insert_after(after, sel);
                after = sel;
                value = selected;
            }
        }
    }

    if found.len() == 1 {
        gpu_accessor
            .log("Bindless handle taken from the one constant buffer handle among its phi inputs.");
    } else {
        gpu_accessor.log(&format!(
            "Bindless handle chosen at run time among {} constant buffer handles of its phi inputs.",
            found.len()
        ));
    }

    // nxnative (NX-120): diagnostic trace when DMSH_BINDLESS_TRACE is set.
    if bindless_trace_enabled() {
        eprintln!(
            "bindless handle from {} phi candidate(s): {}",
            found.len(),
            describe(arena, handle, 0)
        );
    }

    Ok(TableHandle::Set)
}

fn same_shape(ty: SamplerType, op_ty: SamplerType) -> bool {
    const SHAPE: SamplerType =
        SamplerType(SamplerType::MASK.0 | SamplerType::ARRAY.0 | SamplerType::MULTISAMPLE.0);

    #[inline]
    const fn normalize(t: SamplerType) -> SamplerType {
        let masked = SamplerType(t.0 & SHAPE.0);
        if masked.0 == SamplerType::TEXTURE_BUFFER.0 {
            SamplerType::TEXTURE_1D
        } else {
            masked
        }
    }

    normalize(ty) == normalize(op_ty)
}

fn candidate_handle(arena: &mut IrArena, before_node: NodeId, cand: HandleCandidate) -> OperandId {
    let Some(sampler) = cand.sampler else {
        return cand.texture;
    };
    let combined = arena.local();
    let or_op = arena.alloc_op(Instruction::BITWISE_OR, combined, &[cand.texture, sampler]);
    arena.insert_before(before_node, or_op);
    combined
}

/// Return `true` when `operand` is a `c[2]` word inside the NVN texture/image handle tables.
fn is_table_word(arena: &IrArena, operand: OperandId) -> bool {
    let Some(op) = arena.operand(operand) else {
        return false;
    };
    if op.ty != OperandType::ConstantBuffer || op.cbuf_slot() != NVN_TEXTURE_BUFFER_INDEX {
        return false;
    }
    let offset = op.cbuf_offset().wrapping_mul(4);
    (NVN_COMBINED_TEX_BASE..NVN_SEPARATE_SAMPLER_BASE).contains(&offset)
        && (offset - NVN_COMBINED_TEX_BASE) % NVN_HANDLE_STRIDE == 0
}

/// `nxnative:` (`NX-121`) A constant-buffer word that can hold an NVN texture handle
/// (`c[2]` texture tables or game uniform buffers `c[3..16]`).
fn is_handle_texture_word(arena: &IrArena, operand: OperandId) -> bool {
    let Some(op) = arena.operand(operand) else {
        return false;
    };
    if op.ty != OperandType::ConstantBuffer {
        return false;
    }
    let slot = op.cbuf_slot();
    if slot == NVN_TEXTURE_BUFFER_INDEX {
        return is_table_word(arena, operand);
    }
    (constants::NX_FIRST_UNIFORM_SLOT
        ..constants::NX_FIRST_UNIFORM_SLOT + constants::NX_UNIFORM_SLOTS)
        .contains(&slot)
}

/// `nxnative:` (`NX-122`) A sampler word from the same constant-buffer bank as `word`
/// (nx2android #243).
fn is_same_bank_word(arena: &IrArena, operand: OperandId, word: OperandId) -> bool {
    let (Some(o), Some(w)) = (arena.operand(operand), arena.operand(word)) else {
        return false;
    };
    o.ty == OperandType::ConstantBuffer && o.cbuf_slot() == w.cbuf_slot()
}

fn is_sampler_word(arena: &IrArena, operand: OperandId) -> bool {
    let Some(op) = arena.operand(operand) else {
        return false;
    };
    if op.ty != OperandType::ConstantBuffer || op.cbuf_slot() != NVN_TEXTURE_BUFFER_INDEX {
        return false;
    }
    let offset = op.cbuf_offset().wrapping_mul(4);
    (NVN_SEPARATE_SAMPLER_BASE..NVN_SEPARATE_SAMPLER_END).contains(&offset)
}

fn add_candidate(
    arena: &IrArena,
    found: &mut Vec<HandleCandidate>,
    texture: OperandId,
    sampler: Option<OperandId>,
) {
    let Some(tex_val) = arena.operand(texture).map(|o| o.value) else {
        return;
    };
    let samp_key = sampler.and_then(|s| arena.operand(s).map(|o| (o.ty, o.value)));

    for existing in found.iter() {
        let ex_tex_val = arena.operand(existing.texture).map(|o| o.value);
        if ex_tex_val != Some(tex_val) {
            continue;
        }
        let ex_samp_key = existing
            .sampler
            .and_then(|s| arena.operand(s).map(|o| (o.ty, o.value)));
        if ex_samp_key == samp_key {
            return;
        }
    }

    found.push(HandleCandidate { texture, sampler });
}

/// `nxnative:` (`NX-123`) Format an operand tree up to 4 levels deep for `DMSH_BINDLESS_TRACE`.
pub(crate) fn describe(arena: &IrArena, operand: OperandId, depth: usize) -> String {
    if operand.is_none() {
        return "null".to_owned();
    }
    let Some(op) = arena.operand(operand) else {
        return "null".to_owned();
    };
    match op.ty {
        OperandType::ConstantBuffer => {
            return format!("c[{}][0x{:x}]", op.cbuf_slot(), op.cbuf_offset() * 4);
        }
        OperandType::Constant => return format!("0x{:x}", op.value),
        OperandType::Undefined => return "undefined".to_owned(),
        OperandType::Register => return format!("r{}", op.value),
        _ => {}
    }
    if depth > 4 {
        return "...".to_owned();
    }
    let asg = op.asg_op;
    if let Some(slot) = arena.node_slot(asg) {
        match &slot.kind {
            IrNodeKind::Phi(phi) => {
                let parts: Vec<String> = phi
                    .sources
                    .iter()
                    .map(|s| describe(arena, s.operand, depth + 1))
                    .collect();
                return format!("phi({})", parts.join(", "));
            }
            IrNodeKind::Operation(node_op) => {
                let parts: Vec<String> = node_op
                    .sources
                    .iter()
                    .map(|&s| describe(arena, s, depth + 1))
                    .collect();
                let kind = if node_op.storage_kind != StorageKind::None {
                    format!(".{:?}", node_op.storage_kind)
                } else {
                    String::new()
                };
                return format!("{:?}{kind}({})", node_op.inst, parts.join(", "));
            }
        }
    }
    format!("{:?}", op.ty)
}

fn phi_leaves(arena: &IrArena, operand: OperandId) -> Vec<OperandId> {
    let mut leaves = Vec::new();
    let mut visited: BTreeSet<NodeId> = BTreeSet::new();
    let mut pending = vec![operand];

    while let Some(current) = pending.pop() {
        let asg = arena.operand(current).map_or(NodeId::NONE, |o| o.asg_op);
        if let Some(phi) = arena.phi(asg) {
            if visited.insert(asg) {
                for src in &phi.sources {
                    pending.push(src.operand);
                }
            }
        } else {
            leaves.push(current);
        }
    }

    leaves
}

fn generate_bindless_access(
    arena: &mut IrArena,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    node: NodeId,
) -> bool {
    if !gpu_accessor.query_host_supports_separate_sampler() {
        return false;
    }

    let Some((inst, ty, format, flags, bindless_handle)) = arena.op(node).and_then(|op| {
        let meta = op.texture.as_deref()?;
        Some((op.inst, meta.ty, meta.format, meta.flags, op.get_source(0)?))
    }) else {
        return false;
    };

    // nxnative (NX-124, NX-125): pooled textures (all non-buffer sampled textures) and all images
    // index the global pool directly from any handle source; only sampled buffer textures remain
    // gated by `is_bindless_handle_allowed` and capped at `NVN_SLOT_ARRAY_LENGTH`.
    let pooled = is_pooled(inst, ty);
    if !pooled && !is_bindless_handle_allowed(arena, bindless_handle) {
        return false;
    }

    let texture_handle = arena.local();
    let sampler_handle = arena.local();
    let texture_index = arena.local();

    let c_tex_mask = arena.const_i32(0xfffff);
    let c_shift20 = arena.const_i32(20);
    let op_and = arena.alloc_op(
        Instruction::BITWISE_AND,
        texture_handle,
        &[bindless_handle, c_tex_mask],
    );
    let op_shr = arena.alloc_op(
        Instruction::SHIFT_RIGHT_U32,
        sampler_handle,
        &[bindless_handle, c_shift20],
    );
    arena.insert_before(node, op_and);
    arena.insert_before(node, op_shr);

    let texture_pool_length = if pooled {
        MINIMUM_ARRAY_LENGTH.max(gpu_accessor.query_texture_array_length_from_pool())
    } else {
        NVN_SLOT_ARRAY_LENGTH
    };

    let c_tex_max = arena.const_i32(texture_pool_length - 1);
    let op_tmin = arena.alloc_op(
        Instruction::MINIMUM_U32,
        texture_index,
        &[texture_handle, c_tex_max],
    );
    arena.insert_before(node, op_tmin);
    arena.set_source(node, 0, texture_index);

    let has_sampler = !inst.is_image();
    let direct_handle = TextureHandle::pack_offsets(0, 0, TextureHandleType::Direct);

    let texture_pair = resource_manager.get_texture_or_image_binding(
        gpu_accessor,
        inst,
        ty,
        format,
        flags & !TextureFlags::BINDLESS,
        0,
        direct_handle,
        texture_pool_length,
        has_sampler,
    );

    if has_sampler {
        let sampler_index = arena.local();
        let sampler_pool_length = if pooled {
            MINIMUM_ARRAY_LENGTH.max(gpu_accessor.query_sampler_array_length_from_pool())
        } else {
            NVN_SLOT_ARRAY_LENGTH
        };

        let c_samp_max = arena.const_i32(sampler_pool_length - 1);
        let op_smin = arena.alloc_op(
            Instruction::MINIMUM_U32,
            sampler_index,
            &[sampler_handle, c_samp_max],
        );
        arena.insert_before(node, op_smin);
        arena.insert_source(node, 1, sampler_index);

        let sampler_pair = resource_manager.get_texture_or_image_binding(
            gpu_accessor,
            inst,
            SamplerType::NONE,
            format,
            TextureFlags::NONE,
            0,
            direct_handle,
            sampler_pool_length,
            false,
        );

        arena.tex_turn_into_array(node, texture_pair, Some(sampler_pair));
    } else {
        arena.tex_turn_into_array(node, texture_pair, None);
    }

    true
}

fn is_bindless_handle_allowed(arena: &IrArena, bindless_handle: OperandId) -> bool {
    let asg = arena
        .operand(bindless_handle)
        .map_or(NodeId::NONE, |o| o.asg_op);
    if let Some(phi) = arena.phi(asg) {
        for src in &phi.sources {
            let src_asg = arena
                .operand(src.operand)
                .map_or(NodeId::NONE, |o| o.asg_op);
            if arena.phi(src_asg).is_none() && !is_bindless_access_allowed(arena, src.operand) {
                return false;
            }
        }
        return true;
    }

    is_bindless_access_allowed(arena, bindless_handle)
}

fn is_bindless_access_allowed(arena: &IrArena, bindless_handle: OperandId) -> bool {
    let Some(op_info) = arena.operand(bindless_handle) else {
        return false;
    };
    if op_info.ty == OperandType::ConstantBuffer {
        return true;
    }
    arena.op(op_info.asg_op).is_some_and(|op| {
        op.inst == Instruction::LOAD
            && matches!(
                op.storage_kind,
                StorageKind::Input | StorageKind::StorageBuffer
            )
    })
}

fn try_convert_bindless(
    arena: &mut IrArena,
    block: BlockId,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    node: NodeId,
) -> XlateResult<bool> {
    let Some((inst, ty, format, flags, raw_handle)) = arena.op(node).and_then(|op| {
        let meta = op.texture.as_deref()?;
        Some((op.inst, meta.ty, meta.format, meta.flags, op.get_source(0)?))
    }) else {
        return Ok(false);
    };

    if inst == Instruction::TEXTURE_SAMPLE || inst.is_texture_query() {
        let mut bindless_handle = raw_handle;

        // Skip shuffle used by some textureGrad implementations.
        if let Some(shfl_src) = arena
            .operand(bindless_handle)
            .and_then(|o| arena.op(o.asg_op))
            .filter(|op| op.inst == Instruction::SHUFFLE)
            .and_then(|op| op.get_source(0))
        {
            bindless_handle = shfl_src;
        }

        bindless_handle = utils::find_last_operation(arena, bindless_handle, block, true);

        let rewrite_sampler_type = ty == SamplerType::TEXTURE_BUFFER
            || inst == Instruction::TEXTURE_QUERY_SAMPLES
            || inst == Instruction::TEXTURE_QUERY_SIZE;

        if let Some(cb) = arena
            .operand(bindless_handle)
            .filter(|o| o.ty == OperandType::ConstantBuffer)
        {
            let (cbuf_offset, cbuf_slot) = (cb.cbuf_offset(), cb.cbuf_slot());
            set_handle(
                arena,
                resource_manager,
                gpu_accessor,
                node,
                cbuf_offset,
                cbuf_slot,
                rewrite_sampler_type,
                false,
            );
            return Ok(true);
        }

        let bh_asg = arena
            .operand(bindless_handle)
            .map_or(NodeId::NONE, |o| o.asg_op);
        let Some(handle_combine_id) = try_get_operation(arena, bh_asg) else {
            return Ok(false);
        };
        let Some((raw_src0, raw_src1)) = arena.op(handle_combine_id).and_then(|op| {
            if op.inst == Instruction::BITWISE_OR && op.sources.len() >= 2 {
                Some((op.sources[0], op.sources[1]))
            } else {
                None
            }
        }) else {
            return Ok(false);
        };

        let mut src0 = utils::find_last_operation(arena, raw_src0, block, true);
        let mut src1 = utils::find_last_operation(arena, raw_src1, block, true);

        // Canonicalize constant to src1.
        if arena
            .operand(src0)
            .is_some_and(|o| o.ty == OperandType::Constant)
            && arena
                .operand(src1)
                .is_some_and(|o| o.ty != OperandType::Constant)
        {
            std::mem::swap(&mut src0, &mut src1);
        }

        // nxnative (NX-126): compiler may OR sampler word first (Star Fox).
        if is_sampler_word(arena, src0) && !is_sampler_word(arena, src1) {
            std::mem::swap(&mut src0, &mut src1);
        }

        let mut handle_type = TextureHandleType::SeparateSamplerHandle;

        let src0_asg = arena.operand(src0).map_or(NodeId::NONE, |o| o.asg_op);
        let src1_asg = arena.operand(src1).map_or(NodeId::NONE, |o| o.asg_op);

        if let Some(src0_op_inst) = arena.op(src0_asg).map(|o| o.inst) {
            if src0_op_inst == Instruction::BITWISE_AND
                && arena
                    .op(src1_asg)
                    .is_some_and(|o| o.inst == Instruction::BITWISE_AND)
            {
                let mut m0 = get_source_for_masked_handle(arena, src0_asg, 0x000f_ffff);
                let mut m1 = get_source_for_masked_handle(arena, src1_asg, 0xfff0_0000);
                if m0.is_none() || m1.is_none() {
                    m0 = get_source_for_masked_handle(arena, src1_asg, 0x000f_ffff);
                    m1 = get_source_for_masked_handle(arena, src0_asg, 0xfff0_0000);
                }
                let (Some(s0), Some(s1)) = (m0, m1) else {
                    return Ok(false);
                };
                src0 = s0;
                src1 = s1;
            } else if src0_op_inst == Instruction::SHIFT_LEFT {
                let shift_src = arena.op(src0_asg).and_then(|o| {
                    if o.sources.len() >= 2
                        && arena
                            .operand(o.sources[1])
                            .is_some_and(|s| s.ty == OperandType::Constant && s.value == 20)
                    {
                        Some(o.sources[0])
                    } else {
                        None
                    }
                });
                if let Some(shifted) = shift_src {
                    src0 = src1;
                    src1 = shifted;
                    handle_type = TextureHandleType::SeparateSamplerId;
                }
            }
        } else if arena
            .op(src1_asg)
            .is_some_and(|o| o.inst == Instruction::SHIFT_LEFT)
        {
            let shift_src = arena.op(src1_asg).and_then(|o| {
                if o.sources.len() >= 2
                    && arena
                        .operand(o.sources[1])
                        .is_some_and(|s| s.ty == OperandType::Constant && s.value == 20)
                {
                    Some(o.sources[0])
                } else {
                    None
                }
            });
            if let Some(shifted) = shift_src {
                src1 = shifted;
                handle_type = TextureHandleType::SeparateSamplerId;
            }
        } else if arena
            .operand(src1)
            .is_some_and(|o| o.ty == OperandType::Constant && (o.value & 0xfffff) == 0)
        {
            handle_type = TextureHandleType::SeparateConstantSamplerHandle;
        }

        let Some((src0_slot, src0_offset)) = arena
            .operand(src0)
            .filter(|o| o.ty == OperandType::ConstantBuffer)
            .map(|o| (o.cbuf_slot(), o.cbuf_offset()))
        else {
            return Ok(false);
        };

        if handle_type == TextureHandleType::SeparateConstantSamplerHandle {
            let samp_val = arena.operand(src1).map_or(0, |o| o.value);
            set_handle(
                arena,
                resource_manager,
                gpu_accessor,
                node,
                TextureHandle::pack_offsets(
                    src0_offset,
                    (samp_val.wrapping_shr(20)) & 0xfff,
                    handle_type,
                ),
                TextureHandle::pack_slots(src0_slot, 0),
                rewrite_sampler_type,
                false,
            );
            return Ok(true);
        } else if let Some((src1_slot, src1_offset)) = arena
            .operand(src1)
            .filter(|o| o.ty == OperandType::ConstantBuffer)
            .map(|o| (o.cbuf_slot(), o.cbuf_offset()))
        {
            set_handle(
                arena,
                resource_manager,
                gpu_accessor,
                node,
                TextureHandle::pack_offsets(src0_offset, src1_offset, handle_type),
                TextureHandle::pack_slots(src0_slot, src1_slot),
                rewrite_sampler_type,
                false,
            );
            return Ok(true);
        }
    } else if inst.is_image() {
        let src0 = utils::find_last_operation(arena, raw_handle, block, true);
        if let Some((cbuf_slot, cbuf_offset)) = arena
            .operand(src0)
            .filter(|o| o.ty == OperandType::ConstantBuffer)
            .map(|o| (o.cbuf_slot(), o.cbuf_offset()))
        {
            if format == TextureFormat::Unknown {
                let resolved_fmt = if inst == Instruction::IMAGE_ATOMIC {
                    ShaderProperties::get_texture_format_atomic(
                        gpu_accessor,
                        cbuf_offset,
                        cbuf_slot,
                        flags.contains(TextureFlags::ATOMIC_METAL),
                    )?
                } else {
                    ShaderProperties::get_texture_format(gpu_accessor, cbuf_offset, cbuf_slot)
                };
                if let Some(meta) = arena.op_mut(node).and_then(|op| op.texture.as_mut()) {
                    meta.format = resolved_fmt;
                }
            }

            let rewrite_sampler_type = ty == SamplerType::TEXTURE_BUFFER;
            set_handle(
                arena,
                resource_manager,
                gpu_accessor,
                node,
                cbuf_offset,
                cbuf_slot,
                rewrite_sampler_type,
                true,
            );
            return Ok(true);
        }
    }

    Ok(false)
}

/// `nxnative:` (`NX-127`) Transitive phi walk for handle equivalence (handles kept in loop
/// variables across nested phis, e.g. MHRise).
fn try_get_operation(arena: &IrArena, mut asg_op: NodeId) -> Option<NodeId> {
    if arena.phi(asg_op).is_some() {
        let mut first_src: Option<OperandId> = None;
        let mut visited: BTreeSet<NodeId> = BTreeSet::new();
        let mut pending = vec![asg_op];

        while let Some(current) = pending.pop() {
            if !visited.insert(current) {
                continue;
            }
            let Some(phi) = arena.phi(current) else {
                continue;
            };
            for src in &phi.sources {
                let src_asg = arena
                    .operand(src.operand)
                    .map_or(NodeId::NONE, |o| o.asg_op);
                if arena.phi(src_asg).is_some() {
                    pending.push(src_asg);
                } else if let Some(first) = first_src {
                    if !is_same_handle_operand(arena, first, src.operand) {
                        return None;
                    }
                } else {
                    first_src = Some(src.operand);
                }
            }
        }

        let first = first_src?;
        asg_op = arena.operand(first)?.asg_op;
    }

    arena.op(asg_op).map(|_| asg_op)
}

/// `nxnative:` (`NX-128`) Handle equivalence for `try_get_operation`, supporting both
/// `cbuf | cbuf` and `cbuf | constant_sampler`.
fn is_same_handle_operand(arena: &IrArena, x: OperandId, y: OperandId) -> bool {
    if x == y {
        return true;
    }

    let (Some(ox), Some(oy)) = (arena.operand(x), arena.operand(y)) else {
        return false;
    };
    if ox.ty != OperandType::LocalVariable || oy.ty != OperandType::LocalVariable {
        return false;
    }

    let (Some(x_op), Some(y_op)) = (arena.op(ox.asg_op), arena.op(oy.asg_op)) else {
        return false;
    };
    if x_op.inst != Instruction::BITWISE_OR
        || y_op.inst != Instruction::BITWISE_OR
        || x_op.sources.len() < 2
        || y_op.sources.len() < 2
    {
        return false;
    }

    are_both_equal_cbufs(arena, x_op.sources[0], y_op.sources[0])
        && (are_both_equal_cbufs(arena, x_op.sources[1], y_op.sources[1])
            || are_both_equal_consts(arena, x_op.sources[1], y_op.sources[1]))
}

#[inline]
fn are_both_equal_cbufs(arena: &IrArena, x: OperandId, y: OperandId) -> bool {
    let (Some(ox), Some(oy)) = (arena.operand(x), arena.operand(y)) else {
        return false;
    };
    ox.ty == OperandType::ConstantBuffer
        && oy.ty == OperandType::ConstantBuffer
        && ox.value == oy.value
}

#[inline]
fn are_both_equal_consts(arena: &IrArena, x: OperandId, y: OperandId) -> bool {
    let (Some(ox), Some(oy)) = (arena.operand(x), arena.operand(y)) else {
        return false;
    };
    ox.ty == OperandType::Constant && oy.ty == OperandType::Constant && ox.value == oy.value
}

fn get_source_for_masked_handle(arena: &IrArena, asg_op: NodeId, mask: u32) -> Option<OperandId> {
    let op = arena.op(asg_op)?;
    if op.sources.len() < 2 {
        return None;
    }
    let src0 = op.sources[0];
    let src1 = op.sources[1];
    let (o0, o1) = (arena.operand(src0)?, arena.operand(src1)?);

    match (o0.ty, o1.ty) {
        (OperandType::ConstantBuffer, OperandType::ConstantBuffer) => {
            // Avoid constant buffer 1 (compiler constants).
            Some(if o0.cbuf_slot() == 1 { src1 } else { src0 })
        }
        (OperandType::ConstantBuffer, OperandType::Constant) => {
            ((o1.value as u32) == mask).then_some(src0)
        }
        (OperandType::Constant, OperandType::ConstantBuffer) => {
            ((o0.value as u32) == mask).then_some(src1)
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn set_handle(
    arena: &mut IrArena,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    node: NodeId,
    cbuf_offset: i32,
    cbuf_slot: i32,
    rewrite_sampler_type: bool,
    is_image: bool,
) {
    if rewrite_sampler_type {
        let mut new_type = gpu_accessor.query_sampler_type(cbuf_offset, cbuf_slot);
        let op_info = arena
            .op(node)
            .and_then(|op| op.texture.as_deref().map(|m| (op.inst, m.ty, m.flags)));

        if let Some((inst, cur_ty, cur_flags)) = op_info {
            if inst.is_texture_query() {
                if let Some(meta) = arena.op_mut(node).and_then(|op| op.texture.as_mut()) {
                    meta.ty = new_type;
                }
            } else if cur_ty == SamplerType::TEXTURE_BUFFER && new_type == SamplerType::TEXTURE_1D {
                let mut coords_count = 2usize;
                if SAMPLE_1D_AS_2D {
                    new_type = SamplerType::TEXTURE_2D;
                    let zero = arena.const_i32(0);
                    arena.insert_source(node, coords_count, zero);
                    coords_count += 1;
                }

                if !is_image
                    && cur_flags.contains(TextureFlags::INT_COORDS)
                    && !cur_flags.contains(TextureFlags::LOD_LEVEL)
                {
                    arena.tex_set_lod_level_flag(node);
                    let zero = arena.const_i32(0);
                    arena.insert_source(node, coords_count, zero);
                }

                if let Some(meta) = arena.op_mut(node).and_then(|op| op.texture.as_mut()) {
                    meta.ty = new_type;
                }
            }
        }
    }

    let Some((inst, ty, format, flags)) = arena.op(node).and_then(|op| {
        op.texture
            .as_deref()
            .map(|m| (op.inst, m.ty, m.format, m.flags))
    }) else {
        return;
    };

    let pair = resource_manager.get_texture_or_image_binding(
        gpu_accessor,
        inst,
        ty,
        format,
        flags & !TextureFlags::BINDLESS,
        cbuf_slot,
        cbuf_offset,
        1,
        false,
    );

    arena.tex_set_binding(node, pair);
}

#[inline]
fn bindless_trace_enabled() -> bool {
    std::env::var_os("DMSH_BINDLESS_TRACE").is_some()
}
