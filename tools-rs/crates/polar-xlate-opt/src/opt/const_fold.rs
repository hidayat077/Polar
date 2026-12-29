// SPDX-License-Identifier: MIT
//! Constant folding pass (`ConstantFolding.cs`).
//!
//! Evaluates pure operations whose source operands are all `OperandType::Constant`,
//! turning them into `Instruction::COPY` of the folded constant (or `Cbuf(slot, offset)`
//! for constant-addressed constant buffer loads).

use polar_xlate_emit::ResourceManager;
use polar_xlate_ir::{ir_consts, Instruction, IrArena, NodeId, OperandType, StorageKind};

/// Attempt to constant-fold `node` in place (`ConstantFolding.RunPass`).
pub fn run_pass(arena: &mut IrArena, resource_manager: &ResourceManager, node: NodeId) {
    if !are_all_sources_constant(arena, node) {
        return;
    }

    let Some(op) = arena.op(node) else {
        return;
    };
    let inst = op.inst;
    let storage_kind = op.storage_kind;
    let index = op.index;
    let sources: Vec<i32> = op
        .sources
        .iter()
        .filter_map(|&id| arena.operand(id).map(|o| o.value))
        .collect();

    if sources.len() != op.sources.len() {
        return;
    }

    match inst {
        Instruction::ADD if sources.len() >= 2 => {
            fold_i32(arena, node, sources[0].wrapping_add(sources[1]));
        }
        Instruction::BIT_COUNT if !sources.is_empty() => {
            fold_i32(arena, node, (sources[0] as u32).count_ones() as i32);
        }
        Instruction::BITWISE_AND if sources.len() >= 2 => {
            fold_i32(arena, node, sources[0] & sources[1]);
        }
        Instruction::BITWISE_EXCLUSIVE_OR if sources.len() >= 2 => {
            fold_i32(arena, node, sources[0] ^ sources[1]);
        }
        Instruction::BITWISE_NOT if !sources.is_empty() => {
            fold_i32(arena, node, !sources[0]);
        }
        Instruction::BITWISE_OR if sources.len() >= 2 => {
            fold_i32(arena, node, sources[0] | sources[1]);
        }
        Instruction::BITFIELD_EXTRACT_S32 if sources.len() >= 3 => {
            let extracted = bitfield_extract(sources[0], sources[1], sources[2]);
            let shift = 32i32.wrapping_sub(sources[2]) as u32;
            let value = extracted.wrapping_shl(shift).wrapping_shr(shift);
            fold_i32(arena, node, value);
        }
        Instruction::BITFIELD_EXTRACT_U32 if sources.len() >= 3 => {
            let value = bitfield_extract(sources[0], sources[1], sources[2]);
            fold_i32(arena, node, value);
        }
        Instruction::CLAMP if sources.len() >= 3 => {
            if let Some(clamped) = clamp_i32(sources[0], sources[1], sources[2]) {
                fold_i32(arena, node, clamped);
            }
        }
        Instruction::CLAMP_U32 if sources.len() >= 3 => {
            if let Some(clamped) =
                clamp_u32(sources[0] as u32, sources[1] as u32, sources[2] as u32)
            {
                fold_i32(arena, node, clamped as i32);
            }
        }
        Instruction::COMPARE_EQUAL if sources.len() >= 2 => {
            fold_bool(arena, node, sources[0] == sources[1]);
        }
        Instruction::COMPARE_GREATER if sources.len() >= 2 => {
            fold_bool(arena, node, sources[0] > sources[1]);
        }
        Instruction::COMPARE_GREATER_OR_EQUAL if sources.len() >= 2 => {
            fold_bool(arena, node, sources[0] >= sources[1]);
        }
        Instruction::COMPARE_GREATER_OR_EQUAL_U32 if sources.len() >= 2 => {
            fold_bool(arena, node, (sources[0] as u32) >= (sources[1] as u32));
        }
        Instruction::COMPARE_GREATER_U32 if sources.len() >= 2 => {
            fold_bool(arena, node, (sources[0] as u32) > (sources[1] as u32));
        }
        Instruction::COMPARE_LESS if sources.len() >= 2 => {
            fold_bool(arena, node, sources[0] < sources[1]);
        }
        Instruction::COMPARE_LESS_OR_EQUAL if sources.len() >= 2 => {
            fold_bool(arena, node, sources[0] <= sources[1]);
        }
        Instruction::COMPARE_LESS_OR_EQUAL_U32 if sources.len() >= 2 => {
            fold_bool(arena, node, (sources[0] as u32) <= (sources[1] as u32));
        }
        Instruction::COMPARE_LESS_U32 if sources.len() >= 2 => {
            fold_bool(arena, node, (sources[0] as u32) < (sources[1] as u32));
        }
        Instruction::COMPARE_NOT_EQUAL if sources.len() >= 2 => {
            fold_bool(arena, node, sources[0] != sources[1]);
        }
        Instruction::DIVIDE if sources.len() >= 2 => {
            let val = if sources[1] != 0 {
                sources[0].wrapping_div(sources[1])
            } else {
                0
            };
            fold_i32(arena, node, val);
        }
        inst if inst == (Instruction::FP32 | Instruction::ADD) && sources.len() >= 2 => {
            fold_f32(
                arena,
                node,
                bits_to_f32(sources[0]) + bits_to_f32(sources[1]),
            );
        }
        inst if inst == (Instruction::FP32 | Instruction::CLAMP) && sources.len() >= 3 => {
            if let Some(clamped) = clamp_f32(
                bits_to_f32(sources[0]),
                bits_to_f32(sources[1]),
                bits_to_f32(sources[2]),
            ) {
                fold_f32(arena, node, clamped);
            }
        }
        inst if inst == (Instruction::FP32 | Instruction::COMPARE_EQUAL) && sources.len() >= 2 => {
            fold_bool(
                arena,
                node,
                bits_to_f32(sources[0]) == bits_to_f32(sources[1]),
            );
        }
        inst if inst == (Instruction::FP32 | Instruction::COMPARE_GREATER)
            && sources.len() >= 2 =>
        {
            fold_bool(
                arena,
                node,
                bits_to_f32(sources[0]) > bits_to_f32(sources[1]),
            );
        }
        inst if inst == (Instruction::FP32 | Instruction::COMPARE_GREATER_OR_EQUAL)
            && sources.len() >= 2 =>
        {
            fold_bool(
                arena,
                node,
                bits_to_f32(sources[0]) >= bits_to_f32(sources[1]),
            );
        }
        inst if inst == (Instruction::FP32 | Instruction::COMPARE_LESS) && sources.len() >= 2 => {
            fold_bool(
                arena,
                node,
                bits_to_f32(sources[0]) < bits_to_f32(sources[1]),
            );
        }
        inst if inst == (Instruction::FP32 | Instruction::COMPARE_LESS_OR_EQUAL)
            && sources.len() >= 2 =>
        {
            fold_bool(
                arena,
                node,
                bits_to_f32(sources[0]) <= bits_to_f32(sources[1]),
            );
        }
        inst if inst == (Instruction::FP32 | Instruction::COMPARE_NOT_EQUAL)
            && sources.len() >= 2 =>
        {
            fold_bool(
                arena,
                node,
                bits_to_f32(sources[0]) != bits_to_f32(sources[1]),
            );
        }
        inst if inst == (Instruction::FP32 | Instruction::DIVIDE) && sources.len() >= 2 => {
            fold_f32(
                arena,
                node,
                bits_to_f32(sources[0]) / bits_to_f32(sources[1]),
            );
        }
        inst if inst == (Instruction::FP32 | Instruction::MULTIPLY) && sources.len() >= 2 => {
            fold_f32(
                arena,
                node,
                bits_to_f32(sources[0]) * bits_to_f32(sources[1]),
            );
        }
        inst if inst == (Instruction::FP32 | Instruction::NEGATE) && !sources.is_empty() => {
            fold_f32(arena, node, -bits_to_f32(sources[0]));
        }
        inst if inst == (Instruction::FP32 | Instruction::SUBTRACT) && sources.len() >= 2 => {
            fold_f32(
                arena,
                node,
                bits_to_f32(sources[0]) - bits_to_f32(sources[1]),
            );
        }
        Instruction::IS_NAN if !sources.is_empty() => {
            fold_bool(arena, node, bits_to_f32(sources[0]).is_nan());
        }
        Instruction::LOAD => {
            if storage_kind == StorageKind::ConstantBuffer && sources.len() == 4 {
                let binding = sources[0];
                let field_index = sources[1];
                if let Some(cbuf_slot) = resource_manager.try_get_constant_buffer_slot(binding) {
                    if field_index == 0 {
                        let vec_index = sources[2];
                        let elem_index = sources[3];
                        let cbuf_offset = vec_index.wrapping_mul(4).wrapping_add(elem_index);
                        let cbuf = arena.cbuf(cbuf_slot, cbuf_offset);
                        arena.turn_into_copy(node, cbuf);
                    }
                }
            }
        }
        Instruction::MAXIMUM if sources.len() >= 2 => {
            fold_i32(arena, node, sources[0].max(sources[1]));
        }
        Instruction::MAXIMUM_U32 if sources.len() >= 2 => {
            fold_i32(
                arena,
                node,
                (sources[0] as u32).max(sources[1] as u32) as i32,
            );
        }
        Instruction::MINIMUM if sources.len() >= 2 => {
            fold_i32(arena, node, sources[0].min(sources[1]));
        }
        Instruction::MINIMUM_U32 if sources.len() >= 2 => {
            fold_i32(
                arena,
                node,
                (sources[0] as u32).min(sources[1] as u32) as i32,
            );
        }
        Instruction::MULTIPLY if sources.len() >= 2 => {
            fold_i32(arena, node, sources[0].wrapping_mul(sources[1]));
        }
        Instruction::NEGATE if !sources.is_empty() => {
            fold_i32(arena, node, sources[0].wrapping_neg());
        }
        Instruction::SHIFT_LEFT if sources.len() >= 2 => {
            fold_i32(arena, node, sources[0].wrapping_shl(sources[1] as u32));
        }
        Instruction::SHIFT_RIGHT_S32 if sources.len() >= 2 => {
            fold_i32(arena, node, sources[0].wrapping_shr(sources[1] as u32));
        }
        Instruction::SHIFT_RIGHT_U32 if sources.len() >= 2 => {
            fold_i32(
                arena,
                node,
                (sources[0] as u32).wrapping_shr(sources[1] as u32) as i32,
            );
        }
        Instruction::SUBTRACT if sources.len() >= 2 => {
            fold_i32(arena, node, sources[0].wrapping_sub(sources[1]));
        }
        Instruction::UNPACK_HALF_2X16 if !sources.is_empty() => {
            let shift = index.wrapping_mul(16) as u32;
            let half_bits = ((sources[0].wrapping_shr(shift)) & 0xffff) as u16;
            fold_f32(arena, node, f16_bits_to_f32(half_bits));
        }
        _ => {}
    }
}

fn are_all_sources_constant(arena: &IrArena, node: NodeId) -> bool {
    let Some(op) = arena.op(node) else {
        return false;
    };
    op.sources.iter().all(|&src| {
        arena
            .operand(src)
            .is_some_and(|o| o.ty == OperandType::Constant)
    })
}

/// Mirror `BitfieldExtensions.Extract(this int value, int lsb, int length)`.
#[inline]
fn bitfield_extract(value: i32, lsb: i32, length: i32) -> i32 {
    let shifted = (value as u32).wrapping_shr((lsb & 31) as u32);
    let mask = (!0u32).wrapping_shr(32i32.wrapping_sub(length) as u32);
    (shifted & mask) as i32
}

#[inline]
fn bits_to_f32(bits: i32) -> f32 {
    f32::from_bits(bits as u32)
}

#[inline]
fn fold_i32(arena: &mut IrArena, node: NodeId, value: i32) {
    let c = arena.const_i32(value);
    arena.turn_into_copy(node, c);
}

#[inline]
fn fold_f32(arena: &mut IrArena, node: NodeId, value: f32) {
    let c = arena.const_i32(value.to_bits() as i32);
    arena.turn_into_copy(node, c);
}

#[inline]
fn fold_bool(arena: &mut IrArena, node: NodeId, value: bool) {
    fold_i32(
        arena,
        node,
        if value {
            ir_consts::TRUE
        } else {
            ir_consts::FALSE
        },
    );
}

#[inline]
fn clamp_i32(value: i32, min: i32, max: i32) -> Option<i32> {
    if min > max {
        None
    } else {
        Some(value.clamp(min, max))
    }
}

#[inline]
fn clamp_u32(value: u32, min: u32, max: u32) -> Option<u32> {
    if min > max {
        None
    } else {
        Some(value.clamp(min, max))
    }
}

#[inline]
fn clamp_f32(value: f32, min: f32, max: f32) -> Option<f32> {
    if min > max {
        return None;
    }
    if value < min {
        Some(min)
    } else if value > max {
        Some(max)
    } else {
        Some(value)
    }
}

/// Exact IEEE 754 binary16 (`u16`) to binary32 (`f32`) widening
/// (`(float)BitConverter.UInt16BitsToHalf(ushort)`).
pub fn f16_bits_to_f32(half_bits: u16) -> f32 {
    let sign = ((half_bits & 0x8000) as u32) << 16;
    let exp = ((half_bits >> 10) & 0x1f) as u32;
    let mant = (half_bits & 0x03ff) as u32;

    let f32_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            // Subnormal binary16: (-1)^s * 2^-14 * (mant / 2^10) = (-1)^s * 2^-24 * mant.
            let lz = mant.leading_zeros();
            let shift = lz - 21;
            let f32_exp = (134 - lz) << 23;
            let f32_mant = ((mant << shift) & 0x03ff) << 13;
            sign | f32_exp | f32_mant
        }
    } else if exp == 31 {
        if mant == 0 {
            sign | 0x7f80_0000
        } else {
            // Quiet NaN preserving payload bits.
            sign | 0x7fc0_0000 | (mant << 13)
        }
    } else {
        let f32_exp = (exp + 112) << 23;
        let f32_mant = mant << 13;
        sign | f32_exp | f32_mant
    };

    f32::from_bits(f32_bits)
}
