// SPDX-License-Identifier: MIT
//! SPIR-V storage/buffer/memory/I/O load, store, and atomic emission
//! (`CodeGen/Spirv/Instructions.cs`).
//!
//! Covers `nxnative:` markers `NX-028`..`NX-036`:
//! - `NX-028`: `bounded_atomic` (`TranslationFlags::METAL_STORAGE_BOUNDS`)
//! - `NX-029`: `try_get_bounded_storage_pointer` (`Constants::NX_STORAGE_LENGTHS_BANK`)
//! - `NX-030`: `try_generate_indexed_fragment_input_load` (direct / `OpSwitch` per-location reads)
//! - `NX-031`: `MemoryAccessMask::ALIGNED` (4) on physical storage buffer `Load`/`Store`
//! - `NX-032`: `generate_raw_vector_load` (`StorageKind::GlobalMemoryVector`)
//! - `NX-033`: `try_generate_bounded_uniform_load` (`TranslationFlags::METAL_UNIFORM_BOUNDS`)
//! - `NX-034`: `StorageKind::GlobalMemory` 64-bit `OpConvertUToPtr` physical pointer
//! - `NX-035`: `IoVariable::UserDefinedPerVertex` LDTRAM `vec4` input
//! - `NX-036`: `get_shared_spill_pointer` (`data[shared_spill_base + index]`)
//! - Plus Switch 2 mesh plane stores routed to `CodeGenContext::mesh_plane_store`.

use polar_xlate_ir::ast::AstOperationData;
use polar_xlate_ir::{
    AggregateType, Instruction, IoDefinition, IoVariable, OperandType, SharedSpillInfo,
    StorageKind, XlateError, XlateResult,
};

use crate::ctx::{CodeGenContext, OperationResult, QuaternaryOpFn};
use crate::decl::shared_storage_class;
use crate::io_map;
use crate::writer::{InstHandle, MemoryAccessMask, SelectionControlMask, SpvOperand, StorageClass};

use super::src_at;

/// Emit binary atomic memory operation (`Instructions.GenerateAtomicMemoryBinary`).
pub fn generate_atomic_memory_binary(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit: QuaternaryOpFn,
) -> XlateResult<OperationResult> {
    let (elem_ptr, var_type, in_bounds) =
        if let Some((ptr, ty, ib)) = try_get_bounded_storage_pointer(context, op)? {
            (ptr, ty, Some(ib))
        } else {
            let (ptr, ty) = get_storage_pointer(context, op)?;
            (ptr, ty, None)
        };

    let val_idx = op.sources_count().checked_sub(1).ok_or_else(|| {
        XlateError::Internal(format!(
            "Atomic operation {:?} has no value source.",
            op.inst
        ))
    })?;
    let value = context.get(var_type, src_at(op, val_idx)?)?;
    let t_u32 = context.type_u32();
    let one = context.module.constant_i32(t_u32, 1);
    let zero = context.module.constant_i32(t_u32, 0);

    bounded_atomic(context, var_type, in_bounds, |ctx| {
        let spv_ty = ctx.get_type(var_type, 1)?;
        Ok(emit(&mut ctx.module, spv_ty, elem_ptr, one, zero, value))
    })
}

/// Emit `Instruction::ATOMIC_COMPARE_AND_SWAP` (`Instructions.GenerateAtomicMemoryCas`).
pub fn generate_atomic_memory_cas(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let (elem_ptr, var_type, in_bounds) =
        if let Some((ptr, ty, ib)) = try_get_bounded_storage_pointer(context, op)? {
            (ptr, ty, Some(ib))
        } else {
            let (ptr, ty) = get_storage_pointer(context, op)?;
            (ptr, ty, None)
        };

    let count = op.sources_count();
    if count < 2 {
        return Err(XlateError::Internal(
            "AtomicCompareAndSwap requires comparator and value sources.".to_string(),
        ));
    }
    let value0 = context.get(var_type, src_at(op, count - 2)?)?;
    let value1 = context.get(var_type, src_at(op, count - 1)?)?;
    let t_u32 = context.type_u32();
    let one = context.module.constant_i32(t_u32, 1);
    let zero = context.module.constant_i32(t_u32, 0);

    bounded_atomic(context, var_type, in_bounds, |ctx| {
        let spv_ty = ctx.get_type(var_type, 1)?;
        Ok(ctx
            .module
            .atomic_compare_exchange(spv_ty, elem_ptr, one, zero, zero, value1, value0))
    })
}

/// Polar `nxnative` (`NX-028`): guard an atomic on a bounded storage buffer so out-of-bounds
/// accesses leave memory untouched and return 0.
fn bounded_atomic<F>(
    context: &mut CodeGenContext<'_>,
    var_type: AggregateType,
    in_bounds: Option<InstHandle>,
    emit: F,
) -> XlateResult<OperationResult>
where
    F: FnOnce(&mut CodeGenContext<'_>) -> XlateResult<InstHandle>,
{
    let Some(cond) = in_bounds else {
        let val = emit(context)?;
        return Ok(OperationResult::new(var_type, val));
    };

    let valid = context.module.new_label();
    let invalid = context.module.new_label();
    let merge = context.module.new_label();
    context
        .module
        .selection_merge(merge, SelectionControlMask::MASK_NONE);
    context.module.branch_conditional(cond, valid, invalid);
    context.module.add_label(valid)?;
    let result = emit(context)?;
    context.module.branch(merge);
    context.module.add_label(invalid)?;
    context.module.branch(merge);
    context.module.add_label(merge)?;

    let spv_ty = context.get_type(var_type, 1)?;
    let zero = if var_type == AggregateType::S32 {
        context.module.constant_i32(spv_ty, 0)
    } else {
        context.module.constant_u32(spv_ty, 0)
    };
    let phi = context
        .module
        .phi(spv_ty, &[(result, valid), (zero, invalid)]);
    Ok(OperationResult::new(var_type, phi))
}

/// Polar `nxnative` (`NX-029`): check word index against the host's storage-lengths table
/// (`Constants::NX_STORAGE_LENGTHS_BANK`) using `u32(idx) + before < total`, returning
/// `(clamped_pointer, var_type, in_bounds)` for bounded storage buffers.
fn try_get_bounded_storage_pointer(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<Option<(InstHandle, AggregateType, InstHandle)>> {
    if op.storage_kind != StorageKind::StorageBuffer {
        return Ok(None);
    }

    let Some(binding_val) = op
        .get_source(0)
        .and_then(|s| context.info.arena.operand(s))
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value)
    else {
        return Ok(None);
    };

    let Some(&length_index) = context.properties.bounded_storage_buffers.get(&binding_val) else {
        return Ok(None);
    };

    let values = if op.inst == Instruction::ATOMIC_COMPARE_AND_SWAP {
        2usize
    } else if op.inst == Instruction::STORE || op.inst.is_atomic() {
        1usize
    } else {
        0usize
    };

    let field_node = op.get_source(1);
    let field_val = field_node
        .and_then(|s| context.info.arena.operand(s))
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value);

    if op.sources_count().saturating_sub(values) != 3 {
        return Err(XlateError::Internal(format!(
            "A storage buffer access with {} sources cannot be bounded (binding {binding_val}).",
            op.sources_count()
        )));
    }
    let Some(field_idx) = field_val else {
        return Err(XlateError::Internal(format!(
            "A storage buffer access with non-constant field index cannot be bounded (binding {binding_val})."
        )));
    };

    let table_binding = context.properties.storage_lengths_binding;
    if table_binding < 0 {
        return Err(XlateError::Internal(format!(
            "A bounded storage buffer has no length table (binding {binding_val})."
        )));
    }
    let table_var = context
        .constant_buffers
        .get(&table_binding)
        .copied()
        .ok_or_else(|| {
            XlateError::Internal(format!(
                "Storage lengths constant buffer binding {table_binding} was not declared."
            ))
        })?;
    let sb_var = context
        .storage_buffers
        .get(&binding_val)
        .copied()
        .ok_or_else(|| {
            XlateError::Internal(format!(
                "Bounded storage buffer binding {binding_val} was not declared."
            ))
        })?;

    let t_u32 = context.type_u32();
    let t_s32 = context.type_s32();
    let t_bool = context.type_bool();
    let ptr_uni_u32 = context.module.type_pointer(StorageClass::Uniform, t_u32);
    let c0_s = context.module.constant_i32(t_s32, 0);

    let read_word = |ctx: &mut CodeGenContext<'_>, k: i32| -> InstHandle {
        let vec_idx = ctx.module.constant_i32(t_s32, k >> 2);
        let elem_idx = ctx.module.constant_i32(t_s32, k & 3);
        let p = ctx
            .module
            .access_chain(ptr_uni_u32, table_var, &[c0_s, vec_idx, elem_idx]);
        ctx.module.load(t_u32, p, None, &[])
    };

    let before = read_word(context, 2 * length_index);
    let total = read_word(context, 2 * length_index + 1);
    let index = context.get(AggregateType::S32, src_at(op, 2)?)?;
    let idx_u32 = context.module.bitcast(t_u32, index);
    let shifted = context.module.i_add(t_u32, idx_u32, before);
    let in_bounds = context.module.u_less_than(t_bool, shifted, total);

    let field_ty = context
        .properties
        .storage_buffers
        .get(&binding_val)
        .and_then(|b| b.ty.fields.get(field_idx as usize))
        .map(|f| f.ty.intersection(AggregateType::ELEMENT_TYPE_MASK))
        .ok_or_else(|| {
            XlateError::Internal(format!(
                "Invalid field index {field_idx} on storage buffer binding {binding_val}."
            ))
        })?;
    let spv_var_ty = context.get_type(field_ty, 1)?;
    let ptr_ty = context
        .module
        .type_pointer(StorageClass::Uniform, spv_var_ty);
    let field_idx_spv = context.get(AggregateType::S32, src_at(op, 1)?)?;
    let safe_index = context.module.select(t_s32, in_bounds, index, c0_s);
    let pointer = context
        .module
        .access_chain(ptr_ty, sb_var, &[field_idx_spv, safe_index]);

    Ok(Some((pointer, field_ty, in_bounds)))
}

/// Polar `nxnative` (`NX-030`): read indexed fragment inputs directly from per-location `Input`
/// vec4 variables (constant index) or via `OpSwitch` + `OpPhi` (dynamic index).
fn try_generate_indexed_fragment_input_load(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<Option<OperationResult>> {
    if context.indexed_fragment_inputs.is_empty() || op.sources_count() < 2 {
        return Ok(None);
    }

    let is_user_defined = op
        .get_source(0)
        .and_then(|s| context.info.arena.operand(s))
        .is_some_and(|o| {
            o.ty == OperandType::Constant
                && IoVariable::from_i32(o.value) == Some(IoVariable::UserDefined)
        });
    if !is_user_defined {
        return Ok(None);
    }

    let inputs = context.indexed_fragment_inputs.clone();
    let scalar_type = context.indexed_fragment_input_scalar_type;
    let scalar_spv_ty = context.get_type(scalar_type, 1)?;
    let vec_spv_ty = context.indexed_fragment_input_elem_type;
    let t_s32 = context.type_s32();

    let has_component = op.sources_count() >= 3;
    let const_comp = if has_component {
        op.get_source(2)
            .and_then(|s| context.info.arena.operand(s))
            .filter(|o| o.ty == OperandType::Constant)
            .map(|o| o.value)
    } else {
        None
    };

    let zero_scalar = |ctx: &mut CodeGenContext<'_>| -> InstHandle {
        match scalar_type {
            AggregateType::FP32 => ctx.module.constant_f32(scalar_spv_ty, 0.0_f32),
            AggregateType::S32 => ctx.module.constant_i32(scalar_spv_ty, 0),
            _ => ctx.module.constant_u32(scalar_spv_ty, 0),
        }
    };

    let zero_vec = |ctx: &mut CodeGenContext<'_>| -> InstHandle {
        let z = zero_scalar(ctx);
        ctx.module.constant_composite(vec_spv_ty, &[z, z, z, z])
    };

    let load_loc = |ctx: &mut CodeGenContext<'_>, loc: usize, scalar_only: bool| -> InstHandle {
        if scalar_only {
            let comp_val = const_comp.unwrap_or(0);
            if (comp_val as u32) >= 4 {
                return zero_scalar(ctx);
            }
            let ptr_ty = ctx.module.type_pointer(StorageClass::Input, scalar_spv_ty);
            let c_comp = ctx.module.constant_i32(t_s32, comp_val);
            let ptr = ctx.module.access_chain(ptr_ty, inputs[loc], &[c_comp]);
            ctx.module.load(scalar_spv_ty, ptr, None, &[])
        } else {
            ctx.module.load(vec_spv_ty, inputs[loc], None, &[])
        }
    };

    if let Some(loc_val) = op
        .get_source(1)
        .and_then(|s| context.info.arena.operand(s))
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value)
    {
        if (loc_val as u32) >= (inputs.len() as u32) {
            let res = if has_component {
                OperationResult::new(scalar_type, zero_scalar(context))
            } else {
                OperationResult::new(AggregateType::VECTOR4 | scalar_type, zero_vec(context))
            };
            return Ok(Some(res));
        }

        let loc = loc_val as usize;
        if const_comp.is_some() {
            let val = load_loc(context, loc, true);
            return Ok(Some(OperationResult::new(scalar_type, val)));
        } else if has_component {
            let vec = load_loc(context, loc, false);
            let comp_idx = context.get(AggregateType::S32, src_at(op, 2)?)?;
            let val = context
                .module
                .vector_extract_dynamic(scalar_spv_ty, vec, comp_idx);
            return Ok(Some(OperationResult::new(scalar_type, val)));
        } else {
            let vec = load_loc(context, loc, false);
            return Ok(Some(OperationResult::new(
                AggregateType::VECTOR4 | scalar_type,
                vec,
            )));
        }
    }

    // Dynamic attribute index -> OpSwitch across all declared per-location inputs.
    let loc_idx = context.get(AggregateType::S32, src_at(op, 1)?)?;
    let switch_ty = if const_comp.is_some() {
        scalar_spv_ty
    } else {
        vec_spv_ty
    };
    let default_label = context.module.new_label();
    let merge_label = context.module.new_label();
    let mut case_labels = Vec::with_capacity(inputs.len());
    let mut switch_targets = Vec::with_capacity(inputs.len());

    for i in 0..inputs.len() {
        let lbl = context.module.new_label();
        case_labels.push(lbl);
        switch_targets.push((SpvOperand::I32(i as i32), lbl));
    }

    context
        .module
        .selection_merge(merge_label, SelectionControlMask::MASK_NONE);
    context
        .module
        .switch(loc_idx, default_label, &switch_targets);

    let mut phi_pairs = Vec::with_capacity(inputs.len() + 1);
    for (i, &case_lbl) in case_labels.iter().enumerate() {
        context.module.add_label(case_lbl)?;
        let val = load_loc(context, i, const_comp.is_some());
        context.module.branch(merge_label);
        phi_pairs.push((val, case_lbl));
    }

    context.module.add_label(default_label)?;
    let default_val = if const_comp.is_some() {
        zero_scalar(context)
    } else {
        zero_vec(context)
    };
    context.module.branch(merge_label);
    phi_pairs.push((default_val, default_label));

    context.module.add_label(merge_label)?;
    let selected = context.module.phi(switch_ty, &phi_pairs);

    if const_comp.is_some() {
        Ok(Some(OperationResult::new(scalar_type, selected)))
    } else if has_component {
        let comp_idx = context.get(AggregateType::S32, src_at(op, 2)?)?;
        let val = context
            .module
            .vector_extract_dynamic(scalar_spv_ty, selected, comp_idx);
        Ok(Some(OperationResult::new(scalar_type, val)))
    } else {
        Ok(Some(OperationResult::new(
            AggregateType::VECTOR4 | scalar_type,
            selected,
        )))
    }
}

/// Emit `Instruction::LOAD` or `Instruction::STORE` (`Instructions.GenerateLoadOrStore`,
/// `NX-031`, mesh plane store).
pub fn generate_load_or_store(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    is_store: bool,
) -> XlateResult<OperationResult> {
    // nxnative: Switch 2 mesh program plane stores go directly through `MeshPlaneStore(word, value)`.
    if is_store && op.storage_kind == StorageKind::SharedMemory && op.sources_count() == 3 {
        if let Some(mesh) = context.properties.mesh.as_ref() {
            let is_plane_mem = !mesh.is_task
                && op
                    .get_source(0)
                    .and_then(|s| context.info.arena.operand(s))
                    .is_some_and(|o| {
                        o.ty == OperandType::Constant && o.value == mesh.plane_memory_id
                    });
            if is_plane_mem {
                let word = context.get(AggregateType::U32, src_at(op, 1)?)?;
                let value = context.get(AggregateType::U32, src_at(op, 2)?)?;
                let t_void = context.type_void();
                let plane_fn = context.mesh_plane_store();
                context
                    .module
                    .function_call(t_void, plane_fn, &[word, value]);
                return Ok(OperationResult::INVALID);
            }
        }
    }

    if !is_store && op.storage_kind == StorageKind::GlobalMemoryVector {
        return generate_raw_vector_load(context, op);
    }

    if !is_store && op.storage_kind == StorageKind::ConstantBuffer {
        if let Some(bounded) = try_generate_bounded_uniform_load(context, op)? {
            return Ok(bounded);
        }
    }

    if !is_store && op.storage_kind == StorageKind::Input {
        if let Some(indexed) = try_generate_indexed_fragment_input_load(context, op)? {
            return Ok(indexed);
        }
    }

    if let Some((bounded_ptr, bounded_ty, in_bounds)) =
        try_get_bounded_storage_pointer(context, op)?
    {
        if is_store {
            let valid = context.module.new_label();
            let merge = context.module.new_label();
            context
                .module
                .selection_merge(merge, SelectionControlMask::MASK_NONE);
            context.module.branch_conditional(in_bounds, valid, merge);
            context.module.add_label(valid)?;
            let val_src = src_at(op, op.sources_count() - 1)?;
            let val = context.get(bounded_ty, val_src)?;
            context.module.store(bounded_ptr, val, None, &[]);
            context.module.branch(merge);
            context.module.add_label(merge)?;
            return Ok(OperationResult::INVALID);
        }

        let spv_ty = context.get_type(bounded_ty, 1)?;
        let zero = match bounded_ty {
            AggregateType::FP32 => context.module.constant_f32(spv_ty, 0.0_f32),
            AggregateType::S32 => context.module.constant_i32(spv_ty, 0),
            _ => context.module.constant_u32(spv_ty, 0),
        };
        let loaded = context.module.load(spv_ty, bounded_ptr, None, &[]);
        let res = context.module.select(spv_ty, in_bounds, loaded, zero);
        return Ok(OperationResult::new(bounded_ty, res));
    }

    let (pointer, var_type) = get_storage_pointer(context, op)?;

    // nxnative (NX-031): loads and stores through a physical storage buffer pointer must state
    // explicit 4-byte alignment.
    let physical = op.storage_kind == StorageKind::GlobalMemory;
    let mem_access = if physical {
        Some(MemoryAccessMask::ALIGNED)
    } else {
        None
    };
    let align_ops = if physical {
        [SpvOperand::I32(4)]
    } else {
        [SpvOperand::I32(0)]
    };
    let align_slice: &[SpvOperand] = if physical { &align_ops } else { &[] };

    if is_store {
        let val_src = src_at(op, op.sources_count() - 1)?;
        let val = context.get(var_type, val_src)?;
        context.module.store(pointer, val, mem_access, align_slice);
        Ok(OperationResult::INVALID)
    } else {
        let spv_ty = context.get_type(var_type, 1)?;
        let loaded = context
            .module
            .load(spv_ty, pointer, mem_access, align_slice);
        Ok(OperationResult::new(var_type, loaded))
    }
}

/// Polar `nxnative` (`NX-032`): raw 64/128-bit vector load through a `PhysicalStorageBuffer`
/// pointer (`StorageKind::GlobalMemoryVector`), returning word 0 and storing words `1..count` into
/// the destination local memory array.
fn generate_raw_vector_load(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let count = op
        .get_source(2)
        .and_then(|s| context.info.arena.operand(s))
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value)
        .ok_or_else(|| {
            XlateError::Internal(
                "The word count of a GlobalMemoryVector load must be a constant.".to_string(),
            )
        })?;
    let memory_id = op
        .get_source(3)
        .and_then(|s| context.info.arena.operand(s))
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value)
        .ok_or_else(|| {
            XlateError::Internal(
                "The local memory ID of a GlobalMemoryVector load must be a constant.".to_string(),
            )
        })?;

    let t_u32 = context.type_u32();
    let t_s32 = context.type_s32();
    let t_u64 = context.module.type_int(64, false);
    let vec_ty = context.module.type_vector(t_u32, count as u32);
    let uvec2_ty = context.module.type_vector(t_u32, 2);

    let lo = context.get(AggregateType::U32, src_at(op, 0)?)?;
    let hi = context.get(AggregateType::U32, src_at(op, 1)?)?;
    let addr_words = context.module.composite_construct(uvec2_ty, &[lo, hi]);
    let addr_u64 = context.module.bitcast(t_u64, addr_words);
    let ptr_ty = context
        .module
        .type_pointer(StorageClass::PhysicalStorageBuffer, vec_ty);
    let pointer = context.module.convert_u_to_ptr(ptr_ty, addr_u64);

    let value = context.module.load(
        vec_ty,
        pointer,
        Some(MemoryAccessMask::ALIGNED),
        &[SpvOperand::I32(4)],
    );

    let local_mem_var = context
        .local_memories
        .get(&memory_id)
        .copied()
        .ok_or_else(|| {
            XlateError::Internal(format!(
                "Local memory {memory_id} for GlobalMemoryVector load was not declared."
            ))
        })?;
    let word_ptr_ty = context.module.type_pointer(StorageClass::Private, t_u32);

    for word in 1..count {
        let idx_c = context.module.constant_i32(t_s32, word - 1);
        let elem_ptr = context
            .module
            .access_chain(word_ptr_ty, local_mem_var, &[idx_c]);
        let comp = context
            .module
            .composite_extract(t_u32, value, &[word as u32]);
        context.module.store(elem_ptr, comp, None, &[]);
    }

    let word0 = context.module.composite_extract(t_u32, value, &[0]);
    Ok(OperationResult::new(AggregateType::U32, word0))
}

/// Polar `nxnative` (`NX-033`): bound computed-offset reads of game uniform slots against
/// `Constants::NX_UNIFORM_SIZES_BANK`, returning 0 out of bounds while leaving fixed-offset reads
/// zero-padded by the host.
fn try_generate_bounded_uniform_load(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<Option<OperationResult>> {
    let Some(binding_val) = op
        .get_source(0)
        .and_then(|s| context.info.arena.operand(s))
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value)
    else {
        return Ok(None);
    };

    let Some(&size_index) = context
        .properties
        .bounded_constant_buffers
        .get(&binding_val)
    else {
        return Ok(None);
    };

    let field_idx = op
        .get_source(1)
        .and_then(|s| context.info.arena.operand(s))
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value);
    if op.sources_count() != 4 {
        return Err(XlateError::Internal(format!(
            "A uniform slot read with {} sources cannot be bounded (binding {binding_val}).",
            op.sources_count()
        )));
    }
    let Some(field_idx) = field_idx else {
        return Err(XlateError::Internal(format!(
            "A uniform slot read with non-constant field index cannot be bounded (binding {binding_val})."
        )));
    };

    let vec_node = src_at(op, 2)?;
    let elem_node = src_at(op, 3)?;

    let fixed_vec = context
        .info
        .arena
        .operand(vec_node)
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value);
    let fixed_elem = context
        .info
        .arena
        .operand(elem_node)
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value);

    if let (Some(fv), Some(fe)) = (fixed_vec, fixed_elem) {
        let word_idx = fv * 4 + fe;
        let extent = context
            .properties
            .fixed_uniform_words
            .get(size_index as usize)
            .copied()
            .unwrap_or(0);
        if word_idx >= extent {
            return Err(XlateError::Internal(format!(
                "A uniform slot read at fixed word {word_idx} is past the slot's fixed extent of {extent} words (binding {binding_val})."
            )));
        }
        return Ok(None);
    }

    let sizes_binding = context.properties.uniform_sizes_binding;
    if sizes_binding < 0 {
        return Err(XlateError::Internal(format!(
            "A uniform slot read at a computed offset has no size table (binding {binding_val})."
        )));
    }

    let sizes_var = context
        .constant_buffers
        .get(&sizes_binding)
        .copied()
        .ok_or_else(|| {
            XlateError::Internal(format!(
                "Uniform sizes constant buffer binding {sizes_binding} was not declared."
            ))
        })?;
    let cb_var = context
        .constant_buffers
        .get(&binding_val)
        .copied()
        .ok_or_else(|| {
            XlateError::Internal(format!(
                "Bounded constant buffer binding {binding_val} was not declared."
            ))
        })?;

    let var_type = context
        .properties
        .constant_buffers
        .get(&binding_val)
        .and_then(|b| b.ty.fields.get(field_idx as usize))
        .map(|f| f.ty.intersection(AggregateType::ELEMENT_TYPE_MASK))
        .ok_or_else(|| {
            XlateError::Internal(format!(
                "Invalid field index {field_idx} on constant buffer binding {binding_val}."
            ))
        })?;

    let spv_ty = context.get_type(var_type, 1)?;
    let t_u32 = context.type_u32();
    let t_s32 = context.type_s32();
    let t_bool = context.type_bool();
    let ptr_uni_u32 = context.module.type_pointer(StorageClass::Uniform, t_u32);
    let c0_s = context.module.constant_i32(t_s32, 0);
    let c_sz_vec = context.module.constant_i32(t_s32, size_index >> 2);
    let c_sz_elem = context.module.constant_i32(t_s32, size_index & 3);
    let size_ptr =
        context
            .module
            .access_chain(ptr_uni_u32, sizes_var, &[c0_s, c_sz_vec, c_sz_elem]);
    let size_bytes = context.module.load(t_u32, size_ptr, None, &[]);
    let c2_u = context.module.constant_u32(t_u32, 2);
    let size_words = context.module.shift_right_logical(t_u32, size_bytes, c2_u);

    let vec = context.get(AggregateType::S32, vec_node)?;
    let elem = context.get(AggregateType::S32, elem_node)?;
    let vec_u = context.module.bitcast(t_u32, vec);
    let elem_u = context.module.bitcast(t_u32, elem);
    let vec_shl = context.module.shift_left_logical(t_u32, vec_u, c2_u);
    let word = context.module.bitwise_or(t_u32, vec_shl, elem_u);
    let in_bounds = context.module.u_less_than(t_bool, word, size_words);

    let ptr_uni_ty = context.module.type_pointer(StorageClass::Uniform, spv_ty);
    let field_idx_spv = context.get(AggregateType::S32, src_at(op, 1)?)?;
    let safe_vec = context.module.select(t_s32, in_bounds, vec, c0_s);
    let pointer = context
        .module
        .access_chain(ptr_uni_ty, cb_var, &[field_idx_spv, safe_vec, elem]);

    let zero = match var_type {
        AggregateType::FP32 => context.module.constant_f32(spv_ty, 0.0_f32),
        AggregateType::U32 => context.module.constant_u32(spv_ty, 0),
        AggregateType::S32 => context.module.constant_i32(spv_ty, 0),
        _ => {
            return Err(XlateError::Internal(format!(
                "A uniform slot read of type {var_type:?} cannot be bounded."
            )));
        }
    };

    let loaded = context.module.load(spv_ty, pointer, None, &[]);
    let selected = context.module.select(spv_ty, in_bounds, loaded, zero);
    Ok(Some(OperationResult::new(var_type, selected)))
}

fn get_storage_pointer(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<(InstHandle, AggregateType)> {
    let storage_kind = op.storage_kind;
    let mut src_index = 0usize;
    let mut per_vertex_built_in: Option<IoVariable> = None;

    let (storage_class, var_type, base_obj) = match storage_kind {
        StorageKind::GlobalMemory => {
            // nxnative (NX-034): physical storage buffer pointer from 64-bit host GPU address.
            let t_u32 = context.type_u32();
            let t_u64 = context.module.type_int(64, false);
            let uvec2_ty = context.module.type_vector(t_u32, 2);
            let lo = context.get(AggregateType::U32, src_at(op, 0)?)?;
            let hi = context.get(AggregateType::U32, src_at(op, 1)?)?;
            let addr_words = context.module.composite_construct(uvec2_ty, &[lo, hi]);
            let addr_u64 = context.module.bitcast(t_u64, addr_words);
            let ptr_ty = context
                .module
                .type_pointer(StorageClass::PhysicalStorageBuffer, t_u32);
            let ptr = context.module.convert_u_to_ptr(ptr_ty, addr_u64);
            return Ok((ptr, AggregateType::U32));
        }
        StorageKind::ConstantBuffer | StorageKind::StorageBuffer => {
            let binding_val = context
                .info
                .arena
                .operand(src_at(op, src_index)?)
                .filter(|o| o.ty == OperandType::Constant)
                .map(|o| o.value)
                .ok_or_else(|| {
                    XlateError::Internal(format!(
                        "First input of {:?} with {storage_kind:?} storage must be a constant operand.",
                        op.inst
                    ))
                })?;
            src_index += 1;

            let field_val = context
                .info
                .arena
                .operand(src_at(op, src_index)?)
                .filter(|o| o.ty == OperandType::Constant)
                .map(|o| o.value)
                .ok_or_else(|| {
                    XlateError::Internal(format!(
                        "Second input of {:?} with {storage_kind:?} storage must be a constant operand.",
                        op.inst
                    ))
                })?;

            let is_sb = storage_kind == StorageKind::StorageBuffer;
            let buf = if is_sb {
                context.properties.storage_buffers.get(&binding_val)
            } else {
                context.properties.constant_buffers.get(&binding_val)
            }
            .ok_or_else(|| {
                XlateError::Internal(format!(
                    "{storage_kind:?} binding {binding_val} was not declared in ShaderProperties."
                ))
            })?;
            let field_ty = buf
                .ty
                .fields
                .get(field_val as usize)
                .map(|f| f.ty.intersection(AggregateType::ELEMENT_TYPE_MASK))
                .ok_or_else(|| {
                    XlateError::Internal(format!(
                        "Invalid field index {field_val} for {storage_kind:?} binding {binding_val}."
                    ))
                })?;
            let sc = context.buffer_storage_class(is_sb);
            let var = if is_sb {
                context.storage_buffers.get(&binding_val).copied()
            } else {
                context.constant_buffers.get(&binding_val).copied()
            }
            .ok_or_else(|| {
                XlateError::Internal(format!(
                    "{storage_kind:?} binding {binding_val} variable was not declared."
                ))
            })?;
            (sc, field_ty, var)
        }
        StorageKind::LocalMemory | StorageKind::SharedMemory => {
            let mem_id = context
                .info
                .arena
                .operand(src_at(op, src_index)?)
                .filter(|o| o.ty == OperandType::Constant)
                .map(|o| o.value)
                .ok_or_else(|| {
                    XlateError::Internal(format!(
                        "First input of {:?} with {storage_kind:?} storage must be a constant operand.",
                        op.inst
                    ))
                })?;
            src_index += 1;

            if storage_kind == StorageKind::LocalMemory {
                let mem = context
                    .properties
                    .local_memories
                    .get(&mem_id)
                    .ok_or_else(|| {
                        XlateError::Internal(format!("Local memory {mem_id} not declared."))
                    })?;
                let var = context
                    .local_memories
                    .get(&mem_id)
                    .copied()
                    .ok_or_else(|| {
                        XlateError::Internal(format!(
                            "Local memory {mem_id} variable not declared."
                        ))
                    })?;
                (
                    StorageClass::Private,
                    mem.ty.intersection(AggregateType::ELEMENT_TYPE_MASK),
                    var,
                )
            } else if let Some(spill) = context
                .properties
                .shared_spill
                .filter(|s| s.memory_id == mem_id)
            {
                return get_shared_spill_pointer(context, op, spill, src_index);
            } else {
                let mem = context
                    .properties
                    .shared_memories
                    .get(&mem_id)
                    .ok_or_else(|| {
                        XlateError::Internal(format!("Shared memory {mem_id} not declared."))
                    })?;
                let sc = shared_storage_class(StorageClass::Workgroup, mem);
                let var = context
                    .shared_memories
                    .get(&mem_id)
                    .copied()
                    .ok_or_else(|| {
                        XlateError::Internal(format!(
                            "Shared memory {mem_id} variable not declared."
                        ))
                    })?;
                (
                    sc,
                    mem.ty.intersection(AggregateType::ELEMENT_TYPE_MASK),
                    var,
                )
            }
        }
        StorageKind::Input
        | StorageKind::InputPerPatch
        | StorageKind::Output
        | StorageKind::OutputPerPatch => {
            let var_raw = context
                .info
                .arena
                .operand(src_at(op, src_index)?)
                .filter(|o| o.ty == OperandType::Constant)
                .map(|o| o.value)
                .ok_or_else(|| {
                    XlateError::Internal(format!(
                        "First input of {:?} with {storage_kind:?} storage must be a constant operand.",
                        op.inst
                    ))
                })?;
            src_index += 1;

            let mut io_var = IoVariable::from_i32(var_raw).ok_or_else(|| {
                XlateError::Internal(format!("Unknown IoVariable discriminant {var_raw}."))
            })?;
            let is_output = storage_kind.is_output();
            let is_per_patch = storage_kind.is_per_patch();
            let mut location = 0i32;
            let mut component = 0i32;

            if context
                .definitions
                .has_per_location_input_or_output(io_var, is_output)
            {
                location = context
                    .info
                    .arena
                    .operand(src_at(op, src_index)?)
                    .filter(|o| o.ty == OperandType::Constant)
                    .map(|o| o.value)
                    .ok_or_else(|| {
                        XlateError::Internal(format!(
                            "Second input of {:?} with {storage_kind:?} storage must be a constant operand.",
                            op.inst
                        ))
                    })?;
                src_index += 1;

                if op.sources_count() > src_index {
                    if let Some(elem_val) = op
                        .get_source(src_index)
                        .and_then(|s| context.info.arena.operand(s))
                        .filter(|o| o.ty == OperandType::Constant)
                        .map(|o| o.value)
                    {
                        if context
                            .definitions
                            .has_per_location_input_or_output_component(
                                io_var, location, elem_val, is_output,
                            )
                        {
                            component = elem_val;
                            src_index += 1;
                        }
                    }
                }
            }

            let raw_ty = if io_var == IoVariable::UserDefined {
                context
                    .definitions
                    .get_user_defined_type(location as usize, is_output)
            } else if io_var == IoVariable::UserDefinedPerVertex {
                // nxnative (NX-035): LDTRAM's inputs are untyped vec4 words.
                AggregateType::VECTOR4 | AggregateType::FP32
            } else if io_var == IoVariable::FragmentOutputColor {
                context
                    .definitions
                    .get_fragment_output_color_type(location as usize)
            } else {
                let (_, ty) = io_map::get_spirv_built_in(io_var).ok_or_else(|| {
                    XlateError::Internal(format!("Unknown built-in I/O variable {io_var:?}."))
                })?;
                if io_map::is_per_vertex_built_in(io_var) {
                    per_vertex_built_in = Some(io_var);
                    io_var = IoVariable::Position;
                }
                ty
            };

            let elem_ty = raw_ty.intersection(AggregateType::ELEMENT_TYPE_MASK);
            let sc = if is_output {
                StorageClass::Output
            } else {
                StorageClass::Input
            };
            let io_def = IoDefinition::new(storage_kind, io_var, location, component);
            let dict = if is_per_patch {
                if is_output {
                    &context.outputs_per_patch
                } else {
                    &context.inputs_per_patch
                }
            } else if is_output {
                &context.outputs
            } else {
                &context.inputs
            };
            let var = dict.get(&io_def).copied().ok_or_else(|| {
                XlateError::Internal(format!("I/O variable {io_def:?} was not declared."))
            })?;
            (sc, elem_ty, var)
        }
        other => {
            return Err(XlateError::Internal(format!(
                "Invalid storage kind {other:?}."
            )));
        }
    };

    let is_store_or_atomic = op.inst == Instruction::STORE || op.inst.is_atomic();
    let mut inputs_count = (if is_store_or_atomic {
        op.sources_count().saturating_sub(1)
    } else {
        op.sources_count()
    })
    .saturating_sub(src_index);

    if let Some(pv_var) = per_vertex_built_in {
        let field_idx = io_map::get_per_vertex_struct_field_index(pv_var)? as i32;
        let t_s32 = context.type_s32();
        let mut indexes = Vec::with_capacity(inputs_count + 1);
        if io_map::is_per_vertex_array_built_in(storage_kind, context.definitions.stage) {
            indexes.push(context.get(AggregateType::S32, src_at(op, src_index)?)?);
            src_index += 1;
            indexes.push(context.module.constant_i32(t_s32, field_idx));
        } else {
            indexes.push(context.module.constant_i32(t_s32, field_idx));
        }
        while indexes.len() < inputs_count + 1 {
            indexes.push(context.get(AggregateType::S32, src_at(op, src_index)?)?);
            src_index += 1;
        }
        let spv_ty = context.get_type(var_type, 1)?;
        let ptr_ty = context.module.type_pointer(storage_class, spv_ty);
        return Ok((
            context.module.access_chain(ptr_ty, base_obj, &indexes),
            var_type,
        ));
    }

    if op.inst == Instruction::ATOMIC_COMPARE_AND_SWAP {
        inputs_count = inputs_count.saturating_sub(1);
    }

    if inputs_count == 0 {
        return Ok((base_obj, var_type));
    }

    let mut indexes = Vec::with_capacity(inputs_count);
    for _ in 0..inputs_count {
        indexes.push(context.get(AggregateType::S32, src_at(op, src_index)?)?);
        src_index += 1;
    }
    let spv_ty = context.get_type(var_type, 1)?;
    let ptr_ty = context.module.type_pointer(storage_class, spv_ty);
    Ok((
        context.module.access_chain(ptr_ty, base_obj, &indexes),
        var_type,
    ))
}

/// Polar `nxnative` (`NX-036`): index into the shared-memory spill storage buffer at
/// `data[shared_spill_base + index]`.
fn get_shared_spill_pointer(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    spill: SharedSpillInfo,
    src_index: usize,
) -> XlateResult<(InstHandle, AggregateType)> {
    let is_store_or_atomic = op.inst == Instruction::STORE || op.inst.is_atomic();
    let extra = usize::from(op.inst == Instruction::ATOMIC_COMPARE_AND_SWAP);
    let inputs_count = (if is_store_or_atomic {
        op.sources_count().saturating_sub(1)
    } else {
        op.sources_count()
    })
    .saturating_sub(src_index)
    .saturating_sub(extra);

    if inputs_count != 1 {
        return Err(XlateError::Internal(format!(
            "{:?} on shared memory in the spill buffer has {inputs_count} indexes, not 1.",
            op.inst
        )));
    }

    let t_u32 = context.type_u32();
    let t_s32 = context.type_s32();
    let idx = context.get(AggregateType::U32, src_at(op, src_index)?)?;
    let base = context
        .module
        .load(t_u32, context.shared_spill_base, None, &[]);
    let total_idx = context.module.i_add(t_u32, idx, base);
    let sc = context.buffer_storage_class(true);
    let sb_var = context
        .storage_buffers
        .get(&spill.binding)
        .copied()
        .ok_or_else(|| {
            XlateError::Internal(format!(
                "Shared spill storage buffer binding {} not declared.",
                spill.binding
            ))
        })?;
    let ptr_ty = context.module.type_pointer(sc, t_u32);
    let c0_s = context.module.constant_i32(t_s32, 0);
    let ptr = context
        .module
        .access_chain(ptr_ty, sb_var, &[c0_s, total_idx]);
    Ok((ptr, AggregateType::U32))
}
