// SPDX-License-Identifier: MIT
//! Bindless-to-descriptor-array lowering pass (`BindlessToArray.cs`).
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Translation/Optimizations/BindlessToArray.cs`,
//! including `nxnative:` markers:
//! - `NX-129`: `NVN_SLOT_ARRAY_LENGTH = 32`
//! - `NX-130`: cap non-`c[2]` image / buffer-texture arrays at `NVN_SLOT_ARRAY_LENGTH` (32)
//! - `NX-131`: offset-based array start (`base_offset / 8 >= length`, Fire Emblem Fortune's Weave)
//! - `NX-132`: `try_array_base` matching `((index + const_byte_offset) >> 2) >> 2`

use polar_xlate_emit::ResourceManager;
use polar_xlate_ir::{
    BlockId, GpuAccessor, Instruction, IrArena, NodeId, OperandId, OperandType, SamplerType,
    StorageKind, TextureFlags, TextureHandle, TextureHandleType,
};

use super::utils;

const NVN_TEXTURE_BUFFER_INDEX: i32 = 2;
/// `nxnative:` (`NX-129`) Maximum slot array length for non-pooled non-`c[2]` image/buffer-texture
/// arrays (matches `BindlessElimination::NVN_SLOT_ARRAY_LENGTH`, nx2android #243).
const NVN_SLOT_ARRAY_LENGTH: i32 = 32;
const HARDCODED_ARRAY_LENGTH_OGL: i32 = 4;

/// 1 and 0 elements are not considered descriptor arrays (`BindlessToArray.MinimumArrayLength`).
pub const MINIMUM_ARRAY_LENGTH: i32 = 2;

/// OpenGL bindless-to-array lowering pass (`BindlessToArray.RunPassOgl`).
pub fn run_pass_ogl(
    arena: &mut IrArena,
    block: BlockId,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
) {
    let mut cur = arena.block_head(block);
    while cur.is_some() {
        let next = arena.next_node(cur);

        let Some((handle_src, _)) = bindless_tex_handle(arena, cur) else {
            cur = next;
            continue;
        };

        let handle_asg = arena.operand(handle_src).map_or(NodeId::NONE, |o| o.asg_op);
        let Some((ldc_src0, ldc_src1, ldc_src2)) = match_cbuf_load_4(arena, handle_asg) else {
            cur = next;
            continue;
        };

        let Some(src0_slot) = arena
            .operand(ldc_src0)
            .filter(|o| o.ty == OperandType::Constant)
            .and_then(|o| resource_manager.try_get_constant_buffer_slot(o.value))
        else {
            cur = next;
            continue;
        };
        if src0_slot != NVN_TEXTURE_BUFFER_INDEX {
            cur = next;
            continue;
        }

        if !arena
            .operand(ldc_src1)
            .is_some_and(|o| o.ty == OperandType::Constant && o.value == 0)
        {
            cur = next;
            continue;
        }

        let Some((source, add_const)) = match_ogl_shr_shr_add(arena, ldc_src2) else {
            cur = next;
            continue;
        };

        turn_into_array(
            arena,
            resource_manager,
            gpu_accessor,
            cur,
            NVN_TEXTURE_BUFFER_INDEX,
            add_const / 4,
            HARDCODED_ARRAY_LENGTH_OGL,
        );

        let index = arena.local();
        let c3 = arena.const_i32(3);
        let shr_by_3 = arena.alloc_op(Instruction::SHIFT_RIGHT_U32, index, &[source, c3]);
        arena.insert_before(cur, shr_by_3);
        arena.set_source(cur, 0, index);

        cur = next;
    }
}

/// Vulkan/SPIR-V bindless-to-array lowering pass (`BindlessToArray.RunPass`).
pub fn run_pass(
    arena: &mut IrArena,
    block: BlockId,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
) {
    let mut cur = arena.block_head(block);
    while cur.is_some() {
        let next = arena.next_node(cur);

        let Some((raw_handle, (inst, ty))) = bindless_tex_handle(arena, cur) else {
            cur = next;
            continue;
        };

        let bindless_handle = utils::find_last_operation(arena, raw_handle, block, true);
        let mut handle_asg = arena
            .operand(bindless_handle)
            .map_or(NodeId::NONE, |o| o.asg_op);
        if arena.op(handle_asg).is_none() {
            cur = next;
            continue;
        }

        let mut secondary_cbuf_slot = 0i32;
        let mut secondary_cbuf_offset = 0i32;
        let mut has_secondary_handle = false;

        if arena
            .op(handle_asg)
            .is_some_and(|op| op.inst == Instruction::BITWISE_OR && op.sources.len() >= 2)
        {
            let (raw_s0, raw_s1) = match arena.op(handle_asg) {
                Some(op) => (op.sources[0], op.sources[1]),
                None => {
                    cur = next;
                    continue;
                }
            };
            let src0 = utils::find_last_operation(arena, raw_s0, block, true);
            let src1 = utils::find_last_operation(arena, raw_s1, block, true);

            let src0_cbuf = arena
                .operand(src0)
                .filter(|o| o.ty == OperandType::ConstantBuffer)
                .map(|o| (o.cbuf_slot(), o.cbuf_offset()));
            let src1_cbuf = arena
                .operand(src1)
                .filter(|o| o.ty == OperandType::ConstantBuffer)
                .map(|o| (o.cbuf_slot(), o.cbuf_offset()));
            let src0_asg = arena.operand(src0).map_or(NodeId::NONE, |o| o.asg_op);
            let src1_asg = arena.operand(src1).map_or(NodeId::NONE, |o| o.asg_op);

            if let Some((slot, off)) = src0_cbuf {
                if arena.op(src1_asg).is_some() {
                    handle_asg = src1_asg;
                    secondary_cbuf_slot = slot;
                    secondary_cbuf_offset = off;
                    has_secondary_handle = true;
                }
            } else if let Some((slot, off)) = src1_cbuf {
                if arena.op(src0_asg).is_some() {
                    handle_asg = src0_asg;
                    secondary_cbuf_slot = slot;
                    secondary_cbuf_offset = off;
                    has_secondary_handle = true;
                }
            }
        }

        let Some((ldc_src0, ldc_src1, ldc_vec_index, ldc_elem_index)) =
            match_cbuf_load_4_full(arena, handle_asg)
        else {
            cur = next;
            continue;
        };

        let Some(mut src0_cbuf_slot) = arena
            .operand(ldc_src0)
            .filter(|o| o.ty == OperandType::Constant)
            .and_then(|o| resource_manager.try_get_constant_buffer_slot(o.value))
        else {
            cur = next;
            continue;
        };

        // Expect field index 0.
        if !arena
            .operand(ldc_src1)
            .is_some_and(|o| o.ty == OperandType::Constant && o.value == 0)
        {
            cur = next;
            continue;
        }

        let vec_is_local = arena
            .operand(ldc_vec_index)
            .is_some_and(|o| o.ty == OperandType::LocalVariable);
        let elem_is_local = arena
            .operand(ldc_elem_index)
            .is_some_and(|o| o.ty == OperandType::LocalVariable);
        if !vec_is_local || !elem_is_local {
            cur = next;
            continue;
        }

        // Snapshot Ampere compute c[0] layout if applicable before mutating gpu_accessor.
        let compute_layout_fields: Option<(i32, i32, i32, i32, Option<i32>)> =
            if src0_cbuf_slot == 0 && !inst.is_image() {
                gpu_accessor
                    .query_ampere_compute_c0_layout()
                    .and_then(|layout| {
                        if layout.len() >= 5 {
                            Some((
                                layout[0],
                                layout[1],
                                layout[2],
                                layout[4],
                                layout.get(7).copied(),
                            ))
                        } else {
                            None
                        }
                    })
            } else {
                None
            };
        let native_compute = compute_layout_fields.is_some();

        if native_compute {
            // NVN2 compute indexed sampled-texture handles live in per-shader c[0] and map onto
            // canonical c[2] tables.
            src0_cbuf_slot = NVN_TEXTURE_BUFFER_INDEX;
        }

        let (cbuf_slot, handle_index) = if has_secondary_handle {
            (
                TextureHandle::pack_slots(src0_cbuf_slot, secondary_cbuf_slot),
                TextureHandle::pack_offsets(
                    0,
                    secondary_cbuf_offset,
                    TextureHandleType::SeparateSamplerHandle,
                ),
            )
        } else {
            (src0_cbuf_slot, 0)
        };

        let mut length = MINIMUM_ARRAY_LENGTH
            .max(gpu_accessor.query_texture_array_length_from_buffer(src0_cbuf_slot));

        // nxnative (NX-130): images and buffer textures in non-c[2] banks keep at most 32 slots.
        if src0_cbuf_slot != NVN_TEXTURE_BUFFER_INDEX
            && (inst.is_image() || (ty & SamplerType::MASK) == SamplerType::TEXTURE_BUFFER)
        {
            length = length.min(NVN_SLOT_ARRAY_LENGTH);
        }

        // nxnative (NX-131): handles at a computed index past a constant base beyond `length`
        // start the array at `base_offset / 4` (Fire Emblem Fortune's Weave cube maps).
        if !native_compute && !has_secondary_handle {
            if let Some((table_index, base_offset)) = try_array_base(arena, ldc_vec_index) {
                if base_offset / 8 >= length {
                    turn_into_array(
                        arena,
                        resource_manager,
                        gpu_accessor,
                        cur,
                        cbuf_slot,
                        base_offset / 4,
                        length,
                    );

                    let element = arena.local();
                    let element_min = arena.local();
                    let c3 = arena.const_i32(3);
                    let c_max = arena.const_i32(length - 1);

                    let op_shr =
                        arena.alloc_op(Instruction::SHIFT_RIGHT_U32, element, &[table_index, c3]);
                    let op_min =
                        arena.alloc_op(Instruction::MINIMUM_U32, element_min, &[element, c_max]);
                    arena.insert_before(cur, op_shr);
                    arena.insert_before(cur, op_min);
                    arena.set_source(cur, 0, element_min);

                    cur = next;
                    continue;
                }
            }
        }

        turn_into_array(
            arena,
            resource_manager,
            gpu_accessor,
            cur,
            cbuf_slot,
            handle_index,
            length,
        );

        let vec_index = arena.local();
        let elem_index = arena.local();
        let mut index = arena.local();
        let index_min = arena.local();
        let c1_a = arena.const_i32(1);
        let c1_b = arena.const_i32(1);

        let op_shl = arena.alloc_op(Instruction::SHIFT_LEFT, vec_index, &[ldc_vec_index, c1_a]);
        let op_shr = arena.alloc_op(
            Instruction::SHIFT_RIGHT_U32,
            elem_index,
            &[ldc_elem_index, c1_b],
        );
        let op_add = arena.alloc_op(Instruction::ADD, index, &[vec_index, elem_index]);
        arena.insert_before(cur, op_shl);
        arena.insert_before(cur, op_shr);
        arena.insert_before(cur, op_add);

        if let Some((l0, l1, l2, l4, l7)) = compute_layout_fields {
            let push0 = (l4 + 15) & !15;
            let push1 = l7.map_or(0, |v| (v + 15) & !15);
            let combined_base = 0x10 + push0 + push1 + 0x10 * (l0 + l1);
            let separate_base = combined_base + 8 * l2;

            let combined = arena.local();
            let separate = arena.local();
            let before_separate = arena.local();
            let mapped = arena.local();

            let c_comb = arena.const_i32((0x20 - combined_base) / 8);
            let c_sep = arena.const_i32((0x168 - separate_base) / 8);
            let c_sep_row = arena.const_i32(separate_base / 8);

            let op_comb = arena.alloc_op(Instruction::ADD, combined, &[index, c_comb]);
            let op_sep = arena.alloc_op(Instruction::ADD, separate, &[index, c_sep]);
            let op_cmp = arena.alloc_op(
                Instruction::COMPARE_LESS_U32,
                before_separate,
                &[index, c_sep_row],
            );
            let op_sel = arena.alloc_op(
                Instruction::CONDITIONAL_SELECT,
                mapped,
                &[before_separate, combined, separate],
            );
            arena.insert_before(cur, op_comb);
            arena.insert_before(cur, op_sep);
            arena.insert_before(cur, op_cmp);
            arena.insert_before(cur, op_sel);
            index = mapped;
        }

        let c_max = arena.const_i32(length - 1);
        let op_min = arena.alloc_op(Instruction::MINIMUM_U32, index_min, &[index, c_max]);
        arena.insert_before(cur, op_min);
        arena.set_source(cur, 0, index_min);

        cur = next;
    }
}

/// `nxnative:` (`NX-132`) Match a constant-buffer load vector index of the form
/// `((index + const_byte_offset) >> 2) >> 2` (with optional `+ 0` between shifts),
/// returning `(index, byte_offset)` when `byte_offset > 0 && (byte_offset & 7) == 0`.
fn try_array_base(arena: &IrArena, vec_index: OperandId) -> Option<(OperandId, i32)> {
    fn shift_by_2(arena: &IrArena, operand: OperandId) -> Option<OperandId> {
        let asg = arena.operand(operand)?.asg_op;
        let op = arena.op(asg)?;
        if op.inst == Instruction::SHIFT_RIGHT_U32
            && op.sources.len() >= 2
            && arena
                .operand(op.sources[1])
                .is_some_and(|o| o.ty == OperandType::Constant && o.value == 2)
        {
            Some(op.sources[0])
        } else {
            None
        }
    }

    let mut word = shift_by_2(arena, vec_index)?;

    if let Some(plus0) = arena
        .operand(word)
        .and_then(|o| arena.op(o.asg_op))
        .filter(|op| {
            op.inst == Instruction::ADD
                && op.sources.len() >= 2
                && arena
                    .operand(op.sources[1])
                    .is_some_and(|o| o.ty == OperandType::Constant && o.value == 0)
        })
    {
        word = plus0.sources[0];
    }

    let address = shift_by_2(arena, word)?;
    let add_op = arena.operand(address).and_then(|o| arena.op(o.asg_op))?;
    if add_op.inst != Instruction::ADD || add_op.sources.len() < 2 {
        return None;
    }
    let byte_offset = arena
        .operand(add_op.sources[1])
        .filter(|o| o.ty == OperandType::Constant)?
        .value;

    if byte_offset > 0 && (byte_offset & 7) == 0 {
        Some((add_op.sources[0], byte_offset))
    } else {
        None
    }
}

fn turn_into_array(
    arena: &mut IrArena,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    node: NodeId,
    cbuf_slot: i32,
    handle_index: i32,
    length: i32,
) {
    let Some((inst, ty, format, flags)) = arena.op(node).and_then(|op| {
        op.texture
            .as_deref()
            .map(|m| (op.inst, m.ty, m.format, m.flags))
    }) else {
        return;
    };

    let set_and_binding = resource_manager.get_texture_or_image_binding(
        gpu_accessor,
        inst,
        ty,
        format,
        flags & !TextureFlags::BINDLESS,
        cbuf_slot,
        handle_index,
        length,
        false,
    );

    arena.tex_turn_into_array(node, set_and_binding, None);
}

fn bindless_tex_handle(
    arena: &IrArena,
    node: NodeId,
) -> Option<(OperandId, (Instruction, SamplerType))> {
    let op = arena.op(node)?;
    let meta = op.texture.as_deref()?;
    if !meta.flags.intersects(TextureFlags::BINDLESS) || op.sources.is_empty() {
        return None;
    }
    Some((op.sources[0], (op.inst, meta.ty)))
}

fn match_cbuf_load_4(arena: &IrArena, node: NodeId) -> Option<(OperandId, OperandId, OperandId)> {
    let (s0, s1, s2, _) = match_cbuf_load_4_full(arena, node)?;
    Some((s0, s1, s2))
}

fn match_cbuf_load_4_full(
    arena: &IrArena,
    node: NodeId,
) -> Option<(OperandId, OperandId, OperandId, OperandId)> {
    let op = arena.op(node)?;
    if op.inst == Instruction::LOAD
        && op.storage_kind == StorageKind::ConstantBuffer
        && op.sources.len() == 4
    {
        Some((op.sources[0], op.sources[1], op.sources[2], op.sources[3]))
    } else {
        None
    }
}

fn match_ogl_shr_shr_add(arena: &IrArena, ldc_src2: OperandId) -> Option<(OperandId, i32)> {
    let shr1 = arena.operand(ldc_src2).and_then(|o| arena.op(o.asg_op))?;
    if shr1.inst != Instruction::SHIFT_RIGHT_U32 || shr1.sources.is_empty() {
        return None;
    }
    let shr2 = arena
        .operand(shr1.sources[0])
        .and_then(|o| arena.op(o.asg_op))?;
    if shr2.inst != Instruction::SHIFT_RIGHT_U32 || shr2.sources.is_empty() {
        return None;
    }
    let add = arena
        .operand(shr2.sources[0])
        .and_then(|o| arena.op(o.asg_op))?;
    if add.inst != Instruction::ADD || add.sources.len() < 2 {
        return None;
    }
    let add_const = arena
        .operand(add.sources[1])
        .filter(|o| o.ty == OperandType::Constant)?
        .value;
    Some((add.sources[0], add_const))
}
