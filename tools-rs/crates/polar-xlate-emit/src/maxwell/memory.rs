// SPDX-License-Identifier: MIT
//! Maxwell memory load/store/atomic emitters (`ATOM`, `ATOMS`, `LDC`, `LDG`, `LDL`, `LDS`,
//! `RED`, `STG`, `STL`, `STS`).
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Instructions/InstEmitMemory.cs`.
//!
//! Includes Polar `nxnative:` patches:
//! - `NX-068`: `emit_atomic_add_f32` (`RED.F32.FTZ.RN` / `ATOM.F32.FTZ.RN`) CAS retry loop
//! - `NX-069`: `LDG.64` / `LDG.128` vector metadata (`global_vector_count`, `global_vector_word`,
//!   `global_vector_group`)

use polar_xlate_decoders::inst_decoders::{
    AddressMode, AtomOp, AtomSize, AtomsSize, InstAtom, InstAtoms, InstLdc, InstLdg, InstLdl,
    InstLds, InstRed, InstStg, InstStl, InstSts, LsSize, LsSize2,
};
use polar_xlate_ir::{
    register_consts, OperandId, OperandType, Register, RegisterType, ShaderStage, StorageKind,
    XlateResult,
};

use super::core::{
    get_dest, get_src_reg, imm16_to_sint, imm24_to_sint, sign_extend_to_32, zero_extend_to_32,
};
use crate::EmitterContext;

pub fn emit_atom(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstAtom);

    let s_offset = op.imm20().wrapping_shl(12) >> 12;
    let (addr_low, addr_high) = get_40bits_address(
        context,
        Register::new(op.src_a(), RegisterType::Gpr),
        op.e(),
        s_offset,
    );
    let value = get_src_reg(context, op.src_b(), false);

    let res = emit_atomic_op(
        context,
        StorageKind::GlobalMemory,
        op.op(),
        op.size(),
        addr_low,
        addr_high,
        value,
    );
    let dest = get_dest(context, op.dest());
    context.copy(dest, res);
    Ok(())
}

pub fn emit_atoms(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    if let Some(stage) = context.env().map(|env| env.stage()) {
        if stage != ShaderStage::Compute {
            context.log(&format!(
                "Atoms instruction is not valid on \"{stage:?}\" stage."
            ));
            return Ok(());
        }
    }

    let op = context.decode_op(InstAtoms);

    let raw_a = get_src_reg(context, op.src_a(), false);
    let c2 = context.const_i32(2);
    let mut offset = context.shift_right_u32(raw_a, c2);

    let s_offset = op.imm22().wrapping_shl(10) >> 10;
    let c_off = context.const_i32(s_offset);
    offset = context.iadd(offset, c_off);

    let value = get_src_reg(context, op.src_b(), false);

    let size = match op.atoms_size() {
        AtomsSize::S32 => AtomSize::S32,
        AtomsSize::U64 => AtomSize::U64,
        AtomsSize::S64 => AtomSize::S64,
        _ => AtomSize::U32,
    };

    let shared_id = context
        .resource_manager()
        .map_or(0, |rm| rm.shared_memory_id);
    let id = context.const_i32(shared_id);
    let res = emit_atomic_op(
        context,
        StorageKind::SharedMemory,
        op.atom_op(),
        size,
        id,
        offset,
        value,
    );
    let dest = get_dest(context, op.dest());
    context.copy(dest, res);
    Ok(())
}

pub fn emit_ldc(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLdc);

    if op.ls_size().raw() > LsSize2::B64.raw() {
        context.log(&format!("Invalid LDC size: {}.", op.ls_size().raw()));
        return Ok(());
    }

    let is_small_int = op.ls_size().raw() < LsSize2::B32.raw();
    let count = if op.ls_size() == LsSize2::B64 { 2 } else { 1 };

    let mut slot = context.const_i32(op.cbuf_slot());
    let mut src_a = get_src_reg(context, op.src_a(), false);

    if op.address_mode() == AddressMode::IS || op.address_mode() == AddressMode::ISL {
        let c16_a = context.const_i32(16);
        let c16_b = context.const_i32(16);
        let bank_off = context.bitfield_extract_u32(src_a, c16_a, c16_b);
        slot = context.iadd(slot, bank_off);
        let mask = context.const_i32(0xffff);
        src_a = context.bitwise_and(src_a, mask);
    }

    let c_off = context.const_i32(imm16_to_sint(op.cbuf_offset()));
    let addr = context.iadd(src_a, c_off);
    let c2 = context.const_i32(2);
    let word_offset = context.shift_right_u32(addr, c2);

    for index in 0..count {
        let dest = Register::new(op.dest() + index, RegisterType::Gpr);
        if dest.is_rz() {
            break;
        }

        let c_idx = context.const_i32(index);
        let offset = context.iadd(word_offset, c_idx);
        let mut value = emit_load_constant(context, slot, offset, None);

        if is_small_int {
            let bit_off = get_bit_offset(context, addr);
            value = extract_small_int(context, LsSize::from_u8(op.ls_size().raw()), bit_off, value);
        }

        let dst = context.register(dest);
        context.copy(dst, value);
    }

    Ok(())
}

pub fn emit_ldg(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLdg);
    emit_ldg_inner(
        context,
        op.ls_size(),
        op.src_a(),
        op.dest(),
        imm24_to_sint(op.imm24()),
        op.e(),
    );
    Ok(())
}

pub fn emit_ldl(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstLdl);
    let src_a = get_src_reg(context, op.src_a(), false);
    emit_load(
        context,
        StorageKind::LocalMemory,
        op.ls_size(),
        src_a,
        op.dest(),
        imm24_to_sint(op.imm24()),
    );
    Ok(())
}

pub fn emit_lds(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    if let Some(stage) = context.env().map(|env| env.stage()) {
        if stage != ShaderStage::Compute {
            context.log(&format!(
                "Lds instruction is not valid on \"{stage:?}\" stage."
            ));
            return Ok(());
        }
    }

    let op = context.decode_op(InstLds);
    let src_a = get_src_reg(context, op.src_a(), false);
    emit_load(
        context,
        StorageKind::SharedMemory,
        op.ls_size(),
        src_a,
        op.dest(),
        imm24_to_sint(op.imm24()),
    );
    Ok(())
}

pub fn emit_red(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstRed);
    let (addr_low, addr_high) = get_40bits_address(
        context,
        Register::new(op.src_a(), RegisterType::Gpr),
        op.e(),
        op.imm20(),
    );
    let val = get_dest(context, op.src_b());
    let _ = emit_atomic_op(
        context,
        StorageKind::GlobalMemory,
        AtomOp::from_u8(op.red_op().raw()),
        op.red_size(),
        addr_low,
        addr_high,
        val,
    );
    Ok(())
}

pub fn emit_stg(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstStg);
    emit_stg_inner(
        context,
        op.ls_size(),
        op.src_a(),
        op.dest(),
        imm24_to_sint(op.imm24()),
        op.e(),
    );
    Ok(())
}

pub fn emit_stl(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstStl);
    let src_a = get_src_reg(context, op.src_a(), false);
    emit_store(
        context,
        StorageKind::LocalMemory,
        op.ls_size(),
        src_a,
        op.dest(),
        imm24_to_sint(op.imm24()),
    );
    Ok(())
}

pub fn emit_sts(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    if let Some(stage) = context.env().map(|env| env.stage()) {
        if stage != ShaderStage::Compute {
            context.log(&format!(
                "Sts instruction is not valid on \"{stage:?}\" stage."
            ));
            return Ok(());
        }
    }

    let op = context.decode_op(InstSts);
    let src_a = get_src_reg(context, op.src_a(), false);
    emit_store(
        context,
        StorageKind::SharedMemory,
        op.ls_size(),
        src_a,
        op.dest(),
        imm24_to_sint(op.imm24()),
    );
    Ok(())
}

/// Emit a constant-buffer word load (shared with Ampere `ALdc`).
///
/// `banks`: optional bitmask of candidate banks for runtime-indexed slots (`LDC.IS`).
pub fn emit_load_constant(
    context: &mut EmitterContext<'_>,
    slot: OperandId,
    offset: OperandId,
    banks: Option<u32>,
) -> OperandId {
    let c2 = context.const_i32(2);
    let vec_index = context.shift_right_u32(offset, c2);
    let c3 = context.const_i32(3);
    let elem_index = context.bitwise_and(offset, c3);

    let const_slot = context
        .arena
        .operand(slot)
        .filter(|opnd| opnd.ty == OperandType::Constant)
        .map(|opnd| opnd.value);

    if let Some(slot_val) = const_slot {
        let binding = context.get_constant_buffer_binding(slot_val);
        let c0 = context.const_i32(0);
        context.load_binding_3(
            StorageKind::ConstantBuffer,
            binding,
            c0,
            vec_index,
            elem_index,
        )
    } else {
        let mut value = context.const_i32(0);
        let mut cb_use_mask = banks.unwrap_or_else(|| {
            context
                .env()
                .map_or(0, |env| env.gpu_accessor.query_constant_buffer_use())
        });

        while cb_use_mask != 0 {
            let cb_index = cb_use_mask.trailing_zeros() as i32;
            let binding = context.get_constant_buffer_binding(cb_index);

            let c_idx = context.const_i32(cb_index);
            let is_current = context.icompare_equal(slot, c_idx);
            let c0 = context.const_i32(0);
            let current_value = context.load_binding_3(
                StorageKind::ConstantBuffer,
                binding,
                c0,
                vec_index,
                elem_index,
            );
            value = context.conditional_select(is_current, current_value, value);

            cb_use_mask &= !(1u32 << (cb_index as u32));
        }

        value
    }
}

/// `nxnative:` (`NX-068`) Float atomic add (`RED.F32.FTZ.RN` and `ATOM.F32.FTZ.RN`)
/// lowered as a compare-and-swap retry loop returning the pre-add value.
pub fn emit_atomic_add_f32(
    context: &mut EmitterContext<'_>,
    storage_kind: StorageKind,
    e0: OperandId,
    e1: OperandId,
    value: OperandId,
) -> OperandId {
    let lbl_retry = context.label();
    context.mark_label(lbl_retry);

    let expected = context.load_raw(storage_kind, e0, e1);
    let sum = context.fp_add(expected, value);
    let found = context.atomic_compare_and_swap_raw(storage_kind, e0, e1, expected, sum);
    let retry = context.icompare_not_equal(found, expected);
    context.branch_if_true(lbl_retry, retry);

    found
}

/// Shared memory/global atomic operation emitter (reused by Ampere).
pub fn emit_atomic_op(
    context: &mut EmitterContext<'_>,
    storage_kind: StorageKind,
    op: AtomOp,
    ty: AtomSize,
    e0: OperandId,
    e1: OperandId,
    value: OperandId,
) -> OperandId {
    match op {
        AtomOp::ADD => {
            if ty == AtomSize::S32 || ty == AtomSize::U32 {
                context.atomic_add_raw(storage_kind, e0, e1, value)
            } else if ty == AtomSize::F32_FTZ_RN {
                emit_atomic_add_f32(context, storage_kind, e0, e1, value)
            } else {
                context.log(&format!("Invalid reduction type: {}.", ty.raw()));
                context.const_i32(0)
            }
        }
        AtomOp::MIN => {
            if ty == AtomSize::S32 {
                context.atomic_min_s32_raw(storage_kind, e0, e1, value)
            } else if ty == AtomSize::U32 {
                context.atomic_min_u32_raw(storage_kind, e0, e1, value)
            } else {
                context.log(&format!("Invalid reduction type: {}.", ty.raw()));
                context.const_i32(0)
            }
        }
        AtomOp::MAX => {
            if ty == AtomSize::S32 {
                context.atomic_max_s32_raw(storage_kind, e0, e1, value)
            } else if ty == AtomSize::U32 {
                context.atomic_max_u32_raw(storage_kind, e0, e1, value)
            } else {
                context.log(&format!("Invalid reduction type: {}.", ty.raw()));
                context.const_i32(0)
            }
        }
        AtomOp::AND => {
            if ty == AtomSize::S32 || ty == AtomSize::U32 {
                context.atomic_and_raw(storage_kind, e0, e1, value)
            } else {
                context.log(&format!("Invalid reduction type: {}.", ty.raw()));
                context.const_i32(0)
            }
        }
        AtomOp::OR => {
            if ty == AtomSize::S32 || ty == AtomSize::U32 {
                context.atomic_or_raw(storage_kind, e0, e1, value)
            } else {
                context.log(&format!("Invalid reduction type: {}.", ty.raw()));
                context.const_i32(0)
            }
        }
        AtomOp::XOR => {
            if ty == AtomSize::S32 || ty == AtomSize::U32 {
                context.atomic_xor_raw(storage_kind, e0, e1, value)
            } else {
                context.log(&format!("Invalid reduction type: {}.", ty.raw()));
                context.const_i32(0)
            }
        }
        AtomOp::EXCH => {
            if ty == AtomSize::S32 || ty == AtomSize::U32 {
                context.atomic_swap_raw(storage_kind, e0, e1, value)
            } else {
                context.log(&format!("Invalid reduction type: {}.", ty.raw()));
                context.const_i32(0)
            }
        }
        other => {
            context.log(&format!("Invalid atomic operation: {}.", other.raw()));
            context.const_i32(0)
        }
    }
}

pub fn emit_load(
    context: &mut EmitterContext<'_>,
    storage_kind: StorageKind,
    size: LsSize2,
    src_a: OperandId,
    rd: i32,
    offset: i32,
) {
    if size.raw() > LsSize2::B128.raw() {
        context.log(&format!("Invalid load size: {}.", size.raw()));
        return;
    }

    let id = context.resource_manager().map_or(0, |rm| {
        if storage_kind == StorageKind::LocalMemory {
            rm.local_memory_id
        } else {
            rm.shared_memory_id
        }
    });
    let is_small_int = size.raw() < LsSize2::B32.raw();
    let count = match size {
        LsSize2::B64 => 2,
        LsSize2::B128 => 4,
        _ => 1,
    };

    let base_offset = context.copy_to_local(src_a);

    for index in 0..count {
        let dest = Register::new(rd + index, RegisterType::Gpr);
        if dest.is_rz() {
            break;
        }

        let c_off = context.const_i32(offset.wrapping_add(index * 4));
        let byte_offset = context.iadd(base_offset, c_off);
        let c2 = context.const_i32(2);
        let word_offset = context.shift_right_u32(byte_offset, c2);
        let bit_offset = get_bit_offset(context, byte_offset);
        let mut value = context.load_binding_1(storage_kind, id, word_offset);

        if is_small_int {
            value = extract_small_int(context, LsSize::from_u8(size.raw()), bit_offset, value);
        }

        let dst = context.register(dest);
        context.copy(dst, value);
    }
}

pub fn emit_ldg_inner(
    context: &mut EmitterContext<'_>,
    size: LsSize,
    ra: i32,
    rd: i32,
    offset: i32,
    extended: bool,
) {
    let count = get_vector_count(size);
    let storage_kind = get_storage_kind(size);

    let (_, addr_high) = get_40bits_address(
        context,
        Register::new(ra, RegisterType::Gpr),
        extended,
        offset,
    );

    let ra_op = context.register_parts(ra, RegisterType::Gpr);
    let src_a = context.copy_to_local(ra_op);

    // nxnative: (NX-069) mark all words of LDG.64 / LDG.128 as one vector global load.
    let vector = count > 1
        && storage_kind == StorageKind::GlobalMemory
        && rd + count <= register_consts::REGISTER_ZERO_INDEX;
    let group = if vector {
        context.global_vector_groups += 1;
        context.global_vector_groups
    } else {
        0
    };

    for index in 0..count {
        let dest = Register::new(rd + index, RegisterType::Gpr);
        if dest.is_rz() {
            break;
        }

        let c_off = context.const_i32(offset.wrapping_add(index * 4));
        let addr_low = context.iadd(src_a, c_off);
        let value = context.load_raw(storage_kind, addr_low, addr_high);

        if vector {
            if let Some(asg_node) = context.arena.operand(value).map(|o| o.asg_op) {
                if let Some(load) = context.arena.op_mut(asg_node) {
                    load.global_vector_count = count;
                    load.global_vector_word = index;
                    load.global_vector_group = group;
                }
            }
        }

        let dst = context.register(dest);
        context.copy(dst, value);
    }
}

pub fn emit_store(
    context: &mut EmitterContext<'_>,
    storage_kind: StorageKind,
    size: LsSize2,
    src_a: OperandId,
    rd: i32,
    offset: i32,
) {
    if size.raw() > LsSize2::B128.raw() {
        context.log(&format!("Invalid store size: {}.", size.raw()));
        return;
    }

    let id = context.resource_manager().map_or(0, |rm| {
        if storage_kind == StorageKind::LocalMemory {
            rm.local_memory_id
        } else {
            rm.shared_memory_id
        }
    });
    let is_small_int = size.raw() < LsSize2::B32.raw();
    let count = match size {
        LsSize2::B64 => 2,
        LsSize2::B128 => 4,
        _ => 1,
    };

    let base_offset = context.copy_to_local(src_a);

    for index in 0..count {
        let is_rz = rd + index >= register_consts::REGISTER_ZERO_INDEX;
        let mut value =
            context.register_parts(if is_rz { rd } else { rd + index }, RegisterType::Gpr);
        let c_off = context.const_i32(offset.wrapping_add(index * 4));
        let byte_offset = context.iadd(base_offset, c_off);
        let c2 = context.const_i32(2);
        let word_offset = context.shift_right_u32(byte_offset, c2);
        let bit_offset = get_bit_offset(context, byte_offset);

        if is_small_int && storage_kind == StorageKind::LocalMemory {
            let word = context.load_binding_1(storage_kind, id, word_offset);
            value = insert_small_int(
                context,
                LsSize::from_u8(size.raw()),
                bit_offset,
                word,
                value,
            );
        }

        if storage_kind == StorageKind::LocalMemory {
            context.store_binding_1(storage_kind, id, word_offset, value);
        } else if storage_kind == StorageKind::SharedMemory {
            match size {
                LsSize2::U8 | LsSize2::S8 => {
                    context.store_binding_1(StorageKind::SharedMemory8, id, byte_offset, value);
                }
                LsSize2::U16 | LsSize2::S16 => {
                    context.store_binding_1(StorageKind::SharedMemory16, id, byte_offset, value);
                }
                _ => {
                    context.store_binding_1(storage_kind, id, word_offset, value);
                }
            }
        }
    }
}

pub fn emit_stg_inner(
    context: &mut EmitterContext<'_>,
    size: LsSize2,
    ra: i32,
    rd: i32,
    offset: i32,
    extended: bool,
) {
    if size.raw() > LsSize2::B128.raw() {
        context.log(&format!("Invalid store size: {}.", size.raw()));
        return;
    }

    let ls_size = LsSize::from_u8(size.raw());
    let count = get_vector_count(ls_size);
    let storage_kind = get_storage_kind(ls_size);

    let (_, addr_high) = get_40bits_address(
        context,
        Register::new(ra, RegisterType::Gpr),
        extended,
        offset,
    );

    let ra_op = context.register_parts(ra, RegisterType::Gpr);
    let src_a = context.copy_to_local(ra_op);

    for index in 0..count {
        let is_rz = rd + index >= register_consts::REGISTER_ZERO_INDEX;
        let value = context.register_parts(if is_rz { rd } else { rd + index }, RegisterType::Gpr);
        let c_off = context.const_i32(offset.wrapping_add(index * 4));
        let addr_low_offset = context.iadd(src_a, c_off);
        context.store_raw(storage_kind, addr_low_offset, addr_high, value);
    }
}

#[inline]
pub const fn get_storage_kind(size: LsSize) -> StorageKind {
    match size {
        LsSize::U8 => StorageKind::GlobalMemoryU8,
        LsSize::S8 => StorageKind::GlobalMemoryS8,
        LsSize::U16 => StorageKind::GlobalMemoryU16,
        LsSize::S16 => StorageKind::GlobalMemoryS16,
        _ => StorageKind::GlobalMemory,
    }
}

#[inline]
pub const fn get_vector_count(size: LsSize) -> i32 {
    match size {
        LsSize::B64 => 2,
        LsSize::B128 | LsSize::UB128 => 4,
        _ => 1,
    }
}

pub fn get_40bits_address(
    context: &mut EmitterContext<'_>,
    ra: Register,
    extended: bool,
    offset: i32,
) -> (OperandId, OperandId) {
    let mut addr_low = context.register(ra);
    let mut addr_high = if extended && !ra.is_rz() {
        context.register_parts(ra.index + 1, RegisterType::Gpr)
    } else {
        context.const_i32(0)
    };

    let offs = context.const_i32(offset);
    addr_low = context.iadd(addr_low, offs);

    if extended {
        let carry = context.icompare_less_unsigned(addr_low, offs);
        let c1 = context.const_i32(1);
        let c0 = context.const_i32(0);
        let carry_val = context.conditional_select(carry, c1, c0);
        addr_high = context.iadd(addr_high, carry_val);
    }

    (addr_low, addr_high)
}

#[inline]
pub fn get_bit_offset(context: &mut EmitterContext<'_>, base_offset: OperandId) -> OperandId {
    let c3_a = context.const_i32(3);
    let masked = context.bitwise_and(base_offset, c3_a);
    let c3_b = context.const_i32(3);
    context.shift_left(masked, c3_b)
}

pub fn extract_small_int(
    context: &mut EmitterContext<'_>,
    size: LsSize,
    bit_offset: OperandId,
    value: OperandId,
) -> OperandId {
    let value = context.shift_right_u32(value, bit_offset);
    match size {
        LsSize::U8 => zero_extend_to_32(context, value, 8),
        LsSize::U16 => zero_extend_to_32(context, value, 16),
        LsSize::S8 => sign_extend_to_32(context, value, 8),
        LsSize::S16 => sign_extend_to_32(context, value, 16),
        _ => value,
    }
}

pub fn insert_small_int(
    context: &mut EmitterContext<'_>,
    size: LsSize,
    bit_offset: OperandId,
    word: OperandId,
    value: OperandId,
) -> OperandId {
    match size {
        LsSize::U8 | LsSize::S8 => {
            let mask = context.const_i32(0xff);
            let v = context.bitwise_and(value, mask);
            let c8 = context.const_i32(8);
            context.bitfield_insert(word, v, bit_offset, c8)
        }
        LsSize::U16 | LsSize::S16 => {
            let mask = context.const_i32(0xffff);
            let v = context.bitwise_and(value, mask);
            let c16 = context.const_i32(16);
            context.bitfield_insert(word, v, bit_offset, c16)
        }
        _ => value,
    }
}
