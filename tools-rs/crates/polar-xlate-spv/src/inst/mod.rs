// SPDX-License-Identifier: MIT
//! SPIR-V instruction emission from Structured IR AST operations (`CodeGen/Spirv/Instructions.cs`).
//!
//! Covers all core ALU, comparison, conversion, bitwise, logical, barrier (`NX-015`, `NX-016`),
//! subgroup, swizzle, pack/unpack, call/return, control-flow, texture/image (`texture.rs`,
//! `NX-017`..`NX-027`), and storage/atomic/I/O (`storage.rs`, `NX-028`..`NX-036`) emitters.

pub mod storage;
pub mod texture;

#[cfg(test)]
mod tests;

use polar_xlate_ir::ast::{AstBlockType, AstOperationData};
use polar_xlate_ir::{
    AggregateType, AstNodeId, Instruction, IoDefinition, IoVariable, OperandType, StorageKind,
    XlateError, XlateResult,
};

use crate::ctx::{
    BinaryOpFn, CodeGenContext, OperationResult, QuaternaryOpFn, SpirvDelegates, TernaryOpFn,
    UnaryOpFn,
};
use crate::io_map;
use crate::writer::{Decoration, InstHandle, MemorySemanticsMask, Scope};

const DEFAULT_MEMORY_SEMANTICS: MemorySemanticsMask = MemorySemanticsMask::from_bits(
    MemorySemanticsMask::IMAGE_MEMORY.bits()
        | MemorySemanticsMask::ATOMIC_COUNTER_MEMORY.bits()
        | MemorySemanticsMask::WORKGROUP_MEMORY.bits()
        | MemorySemanticsMask::UNIFORM_MEMORY.bits()
        | MemorySemanticsMask::ACQUIRE_RELEASE.bits(),
);

/// Emit SPIR-V instructions for an AST `Operation` node (`Instructions.Generate`).
pub fn generate(
    context: &mut CodeGenContext<'_>,
    op_node: AstNodeId,
) -> XlateResult<OperationResult> {
    let op = context
        .info
        .arena
        .operation(op_node)
        .ok_or_else(|| XlateError::Internal(format!("Invalid AST operation node {op_node:?}.")))?
        .clone();

    let d = &SpirvDelegates::INSTANCE;

    match op.inst.base() {
        Instruction::ABSOLUTE => {
            generate_unary(context, &op, Some(d.glsl_f_abs), Some(d.glsl_s_abs))
        }
        Instruction::ADD => generate_binary(context, &op, Some(d.f_add), Some(d.i_add)),
        Instruction::ATOMIC_ADD => {
            storage::generate_atomic_memory_binary(context, &op, d.atomic_i_add)
        }
        Instruction::ATOMIC_AND => {
            storage::generate_atomic_memory_binary(context, &op, d.atomic_and)
        }
        Instruction::ATOMIC_COMPARE_AND_SWAP => storage::generate_atomic_memory_cas(context, &op),
        Instruction::ATOMIC_MIN_S32 => {
            storage::generate_atomic_memory_binary(context, &op, d.atomic_s_min)
        }
        Instruction::ATOMIC_MIN_U32 => {
            storage::generate_atomic_memory_binary(context, &op, d.atomic_u_min)
        }
        Instruction::ATOMIC_MAX_S32 => {
            storage::generate_atomic_memory_binary(context, &op, d.atomic_s_max)
        }
        Instruction::ATOMIC_MAX_U32 => {
            storage::generate_atomic_memory_binary(context, &op, d.atomic_u_max)
        }
        Instruction::ATOMIC_OR => storage::generate_atomic_memory_binary(context, &op, d.atomic_or),
        Instruction::ATOMIC_SWAP => {
            storage::generate_atomic_memory_binary(context, &op, d.atomic_exchange)
        }
        Instruction::ATOMIC_XOR => {
            storage::generate_atomic_memory_binary(context, &op, d.atomic_xor)
        }
        Instruction::BALLOT => generate_ballot(context, &op),
        Instruction::BARRIER => generate_barrier(context),
        Instruction::SUBGROUP_BARRIER => generate_subgroup_barrier(context),
        Instruction::BIT_COUNT => generate_unary_s32(context, &op, d.bit_count),
        Instruction::BITFIELD_EXTRACT_S32 => {
            generate_bitfield_extract_s32(context, &op, d.bit_field_s_extract)
        }
        Instruction::BITFIELD_EXTRACT_U32 => {
            generate_ternary_u32(context, &op, d.bit_field_u_extract)
        }
        Instruction::BITFIELD_INSERT => generate_bitfield_insert(context, &op, d.bit_field_insert),
        Instruction::BITFIELD_REVERSE => generate_unary_s32(context, &op, d.bit_reverse),
        Instruction::BITWISE_AND => generate_binary_s32(context, &op, d.bitwise_and),
        Instruction::BITWISE_EXCLUSIVE_OR => generate_binary_s32(context, &op, d.bitwise_xor),
        Instruction::BITWISE_NOT => generate_unary_s32(context, &op, d.not),
        Instruction::BITWISE_OR => generate_binary_s32(context, &op, d.bitwise_or),
        Instruction::CALL => generate_call(context, &op),
        Instruction::CEILING => generate_unary(context, &op, Some(d.glsl_ceil), None),
        Instruction::CLAMP => {
            generate_ternary(context, &op, Some(d.glsl_f_clamp), Some(d.glsl_s_clamp))
        }
        Instruction::CLAMP_U32 => generate_ternary_u32(context, &op, d.glsl_u_clamp),
        Instruction::COMMENT => Ok(OperationResult::INVALID),
        Instruction::COMPARE_EQUAL => generate_compare(context, &op, d.f_ord_equal, d.i_equal),
        Instruction::COMPARE_GREATER => {
            generate_compare(context, &op, d.f_ord_greater_than, d.s_greater_than)
        }
        Instruction::COMPARE_GREATER_OR_EQUAL => generate_compare(
            context,
            &op,
            d.f_ord_greater_than_equal,
            d.s_greater_than_equal,
        ),
        Instruction::COMPARE_GREATER_OR_EQUAL_U32 => {
            generate_compare_u32(context, &op, d.u_greater_than_equal)
        }
        Instruction::COMPARE_GREATER_U32 => generate_compare_u32(context, &op, d.u_greater_than),
        Instruction::COMPARE_LESS => {
            generate_compare(context, &op, d.f_ord_less_than, d.s_less_than)
        }
        Instruction::COMPARE_LESS_OR_EQUAL => {
            generate_compare(context, &op, d.f_ord_less_than_equal, d.s_less_than_equal)
        }
        Instruction::COMPARE_LESS_OR_EQUAL_U32 => {
            generate_compare_u32(context, &op, d.u_less_than_equal)
        }
        Instruction::COMPARE_LESS_U32 => generate_compare_u32(context, &op, d.u_less_than),
        Instruction::COMPARE_NOT_EQUAL => {
            generate_compare(context, &op, d.f_ord_not_equal, d.i_not_equal)
        }
        Instruction::CONDITIONAL_SELECT => generate_conditional_select(context, &op),
        Instruction::CONVERT_FP32_TO_FP64 => generate_convert_fp32_to_fp64(context, &op),
        Instruction::CONVERT_FP32_TO_S32 => generate_convert_fp32_to_s32(context, &op),
        Instruction::CONVERT_FP32_TO_U32 => generate_convert_fp32_to_u32(context, &op),
        Instruction::CONVERT_FP64_TO_FP32 => generate_convert_fp64_to_fp32(context, &op),
        Instruction::CONVERT_FP64_TO_S32 => generate_convert_fp64_to_s32(context, &op),
        Instruction::CONVERT_FP64_TO_U32 => generate_convert_fp64_to_u32(context, &op),
        Instruction::CONVERT_S32_TO_FP32 => generate_convert_s32_to_fp32(context, &op),
        Instruction::CONVERT_S32_TO_FP64 => generate_convert_s32_to_fp64(context, &op),
        Instruction::CONVERT_U32_TO_FP32 => generate_convert_u32_to_fp32(context, &op),
        Instruction::CONVERT_U32_TO_FP64 => generate_convert_u32_to_fp64(context, &op),
        Instruction::COSINE => generate_unary(context, &op, Some(d.glsl_cos), None),
        Instruction::DDX => generate_unary_fp32(context, &op, d.d_pdx),
        Instruction::DDY => generate_unary_fp32(context, &op, d.d_pdy),
        Instruction::DISCARD => {
            context.module.kill();
            Ok(OperationResult::INVALID)
        }
        Instruction::DIVIDE => generate_binary(context, &op, Some(d.f_div), Some(d.s_div)),
        Instruction::EMIT_VERTEX => {
            context.module.emit_vertex();
            Ok(OperationResult::INVALID)
        }
        Instruction::END_PRIMITIVE => {
            context.module.end_primitive();
            Ok(OperationResult::INVALID)
        }
        Instruction::EXPONENT_B2 => generate_unary(context, &op, Some(d.glsl_exp2), None),
        Instruction::FSI_BEGIN => {
            if context.host_capabilities.supports_fragment_shader_interlock {
                context.module.begin_invocation_interlock_ext();
            }
            Ok(OperationResult::INVALID)
        }
        Instruction::FSI_END => {
            if context.host_capabilities.supports_fragment_shader_interlock {
                context.module.end_invocation_interlock_ext();
            }
            Ok(OperationResult::INVALID)
        }
        Instruction::FIND_LSB => {
            let src = context.get_u32(src_at(&op, 0)?)?;
            let t_u32 = context.type_u32();
            Ok(OperationResult::new(
                AggregateType::U32,
                context.module.glsl_find_i_lsb(t_u32, src),
            ))
        }
        Instruction::FIND_MSB_S32 => {
            let src = context.get_s32(src_at(&op, 0)?)?;
            let t_u32 = context.type_u32();
            Ok(OperationResult::new(
                AggregateType::U32,
                context.module.glsl_find_s_msb(t_u32, src),
            ))
        }
        Instruction::FIND_MSB_U32 => {
            let src = context.get_u32(src_at(&op, 0)?)?;
            let t_u32 = context.type_u32();
            Ok(OperationResult::new(
                AggregateType::U32,
                context.module.glsl_find_u_msb(t_u32, src),
            ))
        }
        Instruction::FLOOR => generate_unary(context, &op, Some(d.glsl_floor), None),
        Instruction::FUSED_MULTIPLY_ADD => generate_ternary(context, &op, Some(d.glsl_fma), None),
        Instruction::GROUP_MEMORY_BARRIER => {
            let t_u32 = context.type_u32();
            let scope = context.module.constant_i32(t_u32, Scope::Workgroup as i32);
            let sem = context
                .module
                .constant_i32(t_u32, DEFAULT_MEMORY_SEMANTICS.bits() as i32);
            context.module.memory_barrier(scope, sem);
            Ok(OperationResult::INVALID)
        }
        Instruction::IMAGE_ATOMIC => texture::generate_image_atomic(context, &op),
        Instruction::IMAGE_LOAD => texture::generate_image_load(context, &op),
        Instruction::IMAGE_STORE => texture::generate_image_store(context, &op),
        Instruction::IS_NAN => generate_is_nan(context, &op),
        Instruction::LOAD => storage::generate_load_or_store(context, &op, false),
        Instruction::LOD => texture::generate_lod(context, &op),
        Instruction::LOGARITHM_B2 => generate_unary(context, &op, Some(d.glsl_log2), None),
        Instruction::LOGICAL_AND => generate_binary_bool(context, &op, d.logical_and),
        Instruction::LOGICAL_EXCLUSIVE_OR => {
            generate_binary_bool(context, &op, d.logical_not_equal)
        }
        Instruction::LOGICAL_NOT => generate_unary_bool(context, &op, d.logical_not),
        Instruction::LOGICAL_OR => generate_binary_bool(context, &op, d.logical_or),
        Instruction::LOOP_BREAK => generate_loop_break(context),
        Instruction::LOOP_CONTINUE => generate_loop_continue(context),
        Instruction::MAXIMUM => {
            generate_binary(context, &op, Some(d.glsl_f_max), Some(d.glsl_s_max))
        }
        Instruction::MAXIMUM_U32 => generate_binary_u32(context, &op, d.glsl_u_max),
        Instruction::MEMORY_BARRIER => {
            let t_u32 = context.type_u32();
            let scope = context.module.constant_i32(t_u32, Scope::Device as i32);
            let sem = context
                .module
                .constant_i32(t_u32, DEFAULT_MEMORY_SEMANTICS.bits() as i32);
            context.module.memory_barrier(scope, sem);
            Ok(OperationResult::INVALID)
        }
        Instruction::MINIMUM => {
            generate_binary(context, &op, Some(d.glsl_f_min), Some(d.glsl_s_min))
        }
        Instruction::MINIMUM_U32 => generate_binary_u32(context, &op, d.glsl_u_min),
        Instruction::MODULO => generate_binary(context, &op, Some(d.f_mod), None),
        Instruction::MULTIPLY => generate_binary(context, &op, Some(d.f_mul), Some(d.i_mul)),
        Instruction::MULTIPLY_HIGH_S32 => generate_multiply_high_s32(context, &op),
        Instruction::MULTIPLY_HIGH_U32 => generate_multiply_high_u32(context, &op),
        Instruction::NEGATE => generate_unary(context, &op, Some(d.f_negate), Some(d.s_negate)),
        Instruction::PACK_DOUBLE_2X32 => generate_pack_double_2x32(context, &op),
        Instruction::PACK_HALF_2X16 => generate_pack_half_2x16(context, &op),
        Instruction::RECIPROCAL_SQUARE_ROOT => {
            generate_unary(context, &op, Some(d.glsl_inverse_sqrt), None)
        }
        Instruction::RETURN => generate_return(context, &op),
        Instruction::ROUND => generate_unary(context, &op, Some(d.glsl_round_even), None),
        Instruction::SHIFT_LEFT => generate_binary_s32(context, &op, d.shift_left_logical),
        Instruction::SHIFT_RIGHT_S32 => generate_binary_s32(context, &op, d.shift_right_arithmetic),
        Instruction::SHIFT_RIGHT_U32 => generate_binary_s32(context, &op, d.shift_right_logical),
        Instruction::SHUFFLE => generate_shuffle(
            context,
            &op,
            crate::writer::ModuleBuilder::group_non_uniform_shuffle,
        ),
        Instruction::SHUFFLE_DOWN => generate_shuffle(
            context,
            &op,
            crate::writer::ModuleBuilder::group_non_uniform_shuffle_down,
        ),
        Instruction::SHUFFLE_UP => generate_shuffle(
            context,
            &op,
            crate::writer::ModuleBuilder::group_non_uniform_shuffle_up,
        ),
        Instruction::SHUFFLE_XOR => generate_shuffle(
            context,
            &op,
            crate::writer::ModuleBuilder::group_non_uniform_shuffle_xor,
        ),
        Instruction::SINE => generate_unary(context, &op, Some(d.glsl_sin), None),
        // nxnative: Ampere MUFU.TANH
        Instruction::HYPERBOLIC_TANGENT => generate_unary(context, &op, Some(d.glsl_tanh), None),
        Instruction::SQUARE_ROOT => generate_unary(context, &op, Some(d.glsl_sqrt), None),
        Instruction::STORE => storage::generate_load_or_store(context, &op, true),
        Instruction::SUBTRACT => generate_binary(context, &op, Some(d.f_sub), Some(d.i_sub)),
        Instruction::SWIZZLE_ADD => generate_swizzle_add(context, &op),
        Instruction::TEXTURE_SAMPLE => texture::generate_texture_sample(context, &op),
        Instruction::TEXTURE_QUERY_SAMPLES => texture::generate_texture_query_samples(context, &op),
        Instruction::TEXTURE_QUERY_SIZE => texture::generate_texture_query_size(context, &op),
        Instruction::TRUNCATE => generate_unary(context, &op, Some(d.glsl_trunc), None),
        Instruction::UNPACK_DOUBLE_2X32 => generate_unpack_double_2x32(context, &op),
        Instruction::UNPACK_HALF_2X16 => generate_unpack_half_2x16(context, &op),
        Instruction::VECTOR_EXTRACT => generate_vector_extract(context, &op),
        Instruction::VOTE_ALL => generate_vote(
            context,
            &op,
            crate::writer::ModuleBuilder::group_non_uniform_all,
        ),
        Instruction::VOTE_ALL_EQUAL => generate_vote(
            context,
            &op,
            crate::writer::ModuleBuilder::group_non_uniform_all_equal,
        ),
        Instruction::VOTE_ANY => generate_vote(
            context,
            &op,
            crate::writer::ModuleBuilder::group_non_uniform_any,
        ),
        other => Err(XlateError::UnsupportedOpcode(format!(
            "Unimplemented SPIR-V instruction {:?}.",
            other
        ))),
    }
}

#[inline]
pub(crate) fn src_at(op: &AstOperationData, idx: usize) -> XlateResult<AstNodeId> {
    op.get_source(idx).ok_or_else(|| {
        XlateError::Internal(format!(
            "Missing source {idx} for AST operation {:?}.",
            op.inst
        ))
    })
}

fn generate_ballot(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let cond = context.get(AggregateType::BOOL, src_at(op, 0)?)?;
    let t_u32 = context.type_u32();
    let uvec4 = context.module.type_vector(t_u32, 4);
    let exec = context.module.constant_i32(t_u32, Scope::Subgroup as i32);
    let mask_vec = context.module.group_non_uniform_ballot(uvec4, exec, cond);
    let mask = context
        .module
        .composite_extract(t_u32, mask_vec, &[op.index as u32]);
    Ok(OperationResult::new(AggregateType::U32, mask))
}

fn generate_barrier(context: &mut CodeGenContext<'_>) -> XlateResult<OperationResult> {
    let curr_is_main = context
        .info
        .arena
        .block(context.current_block)
        .is_some_and(|b| b.ty == AstBlockType::Main);
    if !context.host_capabilities.supports_shader_barrier_divergence
        && (!curr_is_main || context.may_have_returned || !context.is_main_function)
    {
        context
            .logger
            .log("Shader has barrier on potentially divergent block, the barrier will be removed.");
        return Ok(OperationResult::INVALID);
    }

    let t_u32 = context.type_u32();
    let scope = context.module.constant_i32(t_u32, Scope::Workgroup as i32);
    let sem = context
        .module
        .constant_i32(t_u32, shared_semantics(context).bits() as i32);
    context.module.control_barrier(scope, scope, sem);
    Ok(OperationResult::INVALID)
}

/// Polar `nxnative` (`NX-015`): workgroup barrier orders `WorkgroupMemory`, plus `UniformMemory`
/// when compute shared memory is spilled into a storage buffer (`SharedSpillInfo`).
#[inline]
fn shared_semantics(context: &CodeGenContext<'_>) -> MemorySemanticsMask {
    let semantics = MemorySemanticsMask::WORKGROUP_MEMORY | MemorySemanticsMask::ACQUIRE_RELEASE;
    if context.properties.shared_spill.is_some() {
        semantics | MemorySemanticsMask::UNIFORM_MEMORY
    } else {
        semantics
    }
}

/// Polar `nxnative` (`NX-016`): subgroup-scope barrier ordering shared/spilled memory across
/// lanes of one subgroup (`TensorPass` / Metal `simdgroup_barrier`).
fn generate_subgroup_barrier(context: &mut CodeGenContext<'_>) -> XlateResult<OperationResult> {
    let t_u32 = context.type_u32();
    let scope = context.module.constant_i32(t_u32, Scope::Subgroup as i32);
    let sem = context
        .module
        .constant_i32(t_u32, shared_semantics(context).bits() as i32);
    context.module.control_barrier(scope, scope, sem);
    Ok(OperationResult::INVALID)
}

fn generate_call(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let func_id_node = src_at(op, 0)?;
    let func_id = context
        .info
        .arena
        .operand(func_id_node)
        .filter(|o| o.ty == OperandType::Constant)
        .map(|o| o.value)
        .ok_or_else(|| {
            XlateError::Internal("Call target function index must be a constant.".to_string())
        })?;

    let (info_idx, spv_func) = context.get_function(func_id)?;
    let ret_type = context
        .info
        .functions
        .get(info_idx)
        .map_or(AggregateType::VOID, |f| f.return_type);

    let mut args = Vec::with_capacity(op.sources_count().saturating_sub(1));
    for i in 1..op.sources_count() {
        let arg_node = src_at(op, i)?;
        let is_local = context
            .info
            .arena
            .operand(arg_node)
            .is_some_and(|o| o.ty == OperandType::LocalVariable);
        if !is_local {
            return Err(XlateError::Internal(
                "SPIR-V function call argument must be a local variable.".to_string(),
            ));
        }
        args.push(context.get_local_pointer(arg_node)?);
    }

    let spv_ret_ty = context.get_type(ret_type, 1)?;
    let res = context.module.function_call(spv_ret_ty, spv_func, &args);
    Ok(OperationResult::new(ret_type, res))
}

fn generate_conditional_select(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let cond = context.get(AggregateType::BOOL, src_at(op, 0)?)?;
    if op.inst.is_fp64() {
        let a = context.get_fp64(src_at(op, 1)?)?;
        let b = context.get_fp64(src_at(op, 2)?)?;
        let ty = context.type_fp64();
        Ok(OperationResult::new(
            AggregateType::FP64,
            context.module.select(ty, cond, a, b),
        ))
    } else if op.inst.is_fp32() {
        let a = context.get_fp32(src_at(op, 1)?)?;
        let b = context.get_fp32(src_at(op, 2)?)?;
        let ty = context.type_fp32();
        Ok(OperationResult::new(
            AggregateType::FP32,
            context.module.select(ty, cond, a, b),
        ))
    } else {
        let a = context.get_s32(src_at(op, 1)?)?;
        let b = context.get_s32(src_at(op, 2)?)?;
        let ty = context.type_s32();
        Ok(OperationResult::new(
            AggregateType::S32,
            context.module.select(ty, cond, a, b),
        ))
    }
}

fn generate_convert_fp32_to_fp64(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let src = context.get_fp32(src_at(op, 0)?)?;
    let ty = context.type_fp64();
    Ok(OperationResult::new(
        AggregateType::FP64,
        context.module.f_convert(ty, src),
    ))
}

fn generate_convert_fp32_to_s32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let src = context.get_fp32(src_at(op, 0)?)?;
    let ty = context.type_s32();
    Ok(OperationResult::new(
        AggregateType::S32,
        context.module.convert_f_to_s(ty, src),
    ))
}

fn generate_convert_fp32_to_u32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let src = context.get_fp32(src_at(op, 0)?)?;
    let ty = context.type_u32();
    Ok(OperationResult::new(
        AggregateType::U32,
        context.module.convert_f_to_u(ty, src),
    ))
}

fn generate_convert_fp64_to_fp32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let src = context.get_fp64(src_at(op, 0)?)?;
    let ty = context.type_fp32();
    Ok(OperationResult::new(
        AggregateType::FP32,
        context.module.f_convert(ty, src),
    ))
}

fn generate_convert_fp64_to_s32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let src = context.get_fp64(src_at(op, 0)?)?;
    let ty = context.type_s32();
    Ok(OperationResult::new(
        AggregateType::S32,
        context.module.convert_f_to_s(ty, src),
    ))
}

fn generate_convert_fp64_to_u32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let src = context.get_fp64(src_at(op, 0)?)?;
    let ty = context.type_u32();
    Ok(OperationResult::new(
        AggregateType::U32,
        context.module.convert_f_to_u(ty, src),
    ))
}

fn generate_convert_s32_to_fp32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let src = context.get_s32(src_at(op, 0)?)?;
    let ty = context.type_fp32();
    Ok(OperationResult::new(
        AggregateType::FP32,
        context.module.convert_s_to_f(ty, src),
    ))
}

fn generate_convert_s32_to_fp64(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let src = context.get_s32(src_at(op, 0)?)?;
    let ty = context.type_fp64();
    Ok(OperationResult::new(
        AggregateType::FP64,
        context.module.convert_s_to_f(ty, src),
    ))
}

fn generate_convert_u32_to_fp32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let src = context.get_u32(src_at(op, 0)?)?;
    let ty = context.type_fp32();
    Ok(OperationResult::new(
        AggregateType::FP32,
        context.module.convert_u_to_f(ty, src),
    ))
}

fn generate_convert_u32_to_fp64(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let src = context.get_u32(src_at(op, 0)?)?;
    let ty = context.type_fp64();
    Ok(OperationResult::new(
        AggregateType::FP64,
        context.module.convert_u_to_f(ty, src),
    ))
}

fn generate_is_nan(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let src_node = src_at(op, 0)?;
    let val = if op.inst.is_fp64() {
        context.get_fp64(src_node)?
    } else {
        context.get_fp32(src_node)?
    };
    let t_bool = context.type_bool();
    Ok(OperationResult::new(
        AggregateType::BOOL,
        context.module.is_nan(t_bool, val),
    ))
}

fn generate_loop_break(context: &mut CodeGenContext<'_>) -> XlateResult<OperationResult> {
    let mut loop_block = context.current_block;
    while loop_block.is_some()
        && !context
            .info
            .arena
            .block(loop_block)
            .is_some_and(|b| b.ty == AstBlockType::DoWhile)
    {
        loop_block = context.info.arena.parent(loop_block);
    }
    let parent = context.info.arena.parent(loop_block);
    let target = context.get_next_label(parent);
    context.module.branch(target);
    Ok(OperationResult::INVALID)
}

fn generate_loop_continue(context: &mut CodeGenContext<'_>) -> XlateResult<OperationResult> {
    let mut loop_block = context.current_block;
    while loop_block.is_some()
        && !context
            .info
            .arena
            .block(loop_block)
            .is_some_and(|b| b.ty == AstBlockType::DoWhile)
    {
        loop_block = context.info.arena.parent(loop_block);
    }
    let &(_, continue_target) = context.loop_targets.get(&loop_block).ok_or_else(|| {
        XlateError::Internal(format!(
            "LoopContinue outside registered DoWhile block {loop_block:?}."
        ))
    })?;
    context.module.branch(continue_target);
    Ok(OperationResult::INVALID)
}

fn generate_multiply_high_s32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let a = context.get_s32(src_at(op, 0)?)?;
    let b = context.get_s32(src_at(op, 1)?)?;
    let t_s32 = context.type_s32();
    let struct_ty = context.module.type_struct(false, &[t_s32, t_s32]);
    let mul = context.module.s_mul_extended(struct_ty, a, b);
    let hi = context.module.composite_extract(t_s32, mul, &[1]);
    Ok(OperationResult::new(AggregateType::S32, hi))
}

fn generate_multiply_high_u32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let a = context.get_u32(src_at(op, 0)?)?;
    let b = context.get_u32(src_at(op, 1)?)?;
    let t_u32 = context.type_u32();
    let struct_ty = context.module.type_struct(false, &[t_u32, t_u32]);
    let mul = context.module.u_mul_extended(struct_ty, a, b);
    let hi = context.module.composite_extract(t_u32, mul, &[1]);
    Ok(OperationResult::new(AggregateType::U32, hi))
}

fn generate_pack_double_2x32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let v0 = context.get_u32(src_at(op, 0)?)?;
    let v1 = context.get_u32(src_at(op, 1)?)?;
    let t_u32 = context.type_u32();
    let t_uvec2 = context.module.type_vector(t_u32, 2);
    let vec = context.module.composite_construct(t_uvec2, &[v0, v1]);
    let t_fp64 = context.type_fp64();
    let res = context.module.glsl_pack_double_2x32(t_fp64, vec);
    Ok(OperationResult::new(AggregateType::FP64, res))
}

fn generate_pack_half_2x16(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let v0 = context.get_fp32(src_at(op, 0)?)?;
    let v1 = context.get_fp32(src_at(op, 1)?)?;
    let t_fp32 = context.type_fp32();
    let t_vec2 = context.module.type_vector(t_fp32, 2);
    let vec = context.module.composite_construct(t_vec2, &[v0, v1]);
    let t_u32 = context.type_u32();
    let res = context.module.glsl_pack_half_2x16(t_u32, vec);
    Ok(OperationResult::new(AggregateType::U32, res))
}

fn generate_return(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    context.may_have_returned = true;
    if op.sources_count() != 0 {
        let ret_ty = context
            .current_function_index
            .and_then(|idx| context.info.functions.get(idx))
            .map_or(AggregateType::S32, |f| f.return_type);
        let val = context.get(ret_ty, src_at(op, 0)?)?;
        context.module.return_value(val);
    } else {
        context.module.ret();
    }
    Ok(OperationResult::INVALID)
}

fn generate_shuffle(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit: TernaryOpFn,
) -> XlateResult<OperationResult> {
    let value = context.get_fp32(src_at(op, 0)?)?;
    let index = context.get_u32(src_at(op, 1)?)?;
    let t_u32 = context.type_u32();
    let scope = context.module.constant_i32(t_u32, Scope::Subgroup as i32);
    let t_fp32 = context.type_fp32();
    let res = emit(&mut context.module, t_fp32, scope, value, index);
    Ok(OperationResult::new(AggregateType::FP32, res))
}

fn generate_swizzle_add(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let x = context.get(AggregateType::FP32, src_at(op, 0)?)?;
    let y = context.get(AggregateType::FP32, src_at(op, 1)?)?;
    let mask = context.get(AggregateType::U32, src_at(op, 2)?)?;

    let t_fp32 = context.type_fp32();
    let t_u32 = context.type_u32();
    let v4float = context.module.type_vector(t_fp32, 4);
    let one = context.module.constant_f32(t_fp32, 1.0_f32);
    let minus_one = context.module.constant_f32(t_fp32, -1.0_f32);
    let zero = context.module.constant_f32(t_fp32, 0.0_f32);
    let x_lut = context
        .module
        .constant_composite(v4float, &[one, minus_one, one, zero]);
    let y_lut = context
        .module
        .constant_composite(v4float, &[one, one, minus_one, one]);

    let three = context.module.constant_i32(t_u32, 3);
    let c1 = context.module.constant_i32(t_u32, 1);

    let thread_id = get_scalar_input(context, IoVariable::SubgroupLaneId)?;
    let shift0 = context.module.bitwise_and(t_u32, thread_id, three);
    let shift = context.module.shift_left_logical(t_u32, shift0, c1);
    let lut_idx0 = context.module.shift_right_logical(t_u32, mask, shift);
    let lut_idx = context.module.bitwise_and(t_u32, lut_idx0, three);

    let x_lut_val = context
        .module
        .vector_extract_dynamic(t_fp32, x_lut, lut_idx);
    let y_lut_val = context
        .module
        .vector_extract_dynamic(t_fp32, y_lut, lut_idx);
    let x_res = context.module.f_mul(t_fp32, x, x_lut_val);
    let y_res = context.module.f_mul(t_fp32, y, y_lut_val);
    let res = context.module.f_add(t_fp32, x_res, y_res);
    Ok(OperationResult::new(AggregateType::FP32, res))
}

fn generate_unpack_double_2x32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let val = context.get_fp64(src_at(op, 0)?)?;
    let t_u32 = context.type_u32();
    let t_uvec2 = context.module.type_vector(t_u32, 2);
    let vec = context.module.glsl_unpack_double_2x32(t_uvec2, val);
    let res = context
        .module
        .composite_extract(t_u32, vec, &[op.index as u32]);
    Ok(OperationResult::new(AggregateType::U32, res))
}

fn generate_unpack_half_2x16(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let val = context.get_u32(src_at(op, 0)?)?;
    let t_fp32 = context.type_fp32();
    let t_vec2 = context.module.type_vector(t_fp32, 2);
    let vec = context.module.glsl_unpack_half_2x16(t_vec2, val);
    let res = context
        .module
        .composite_extract(t_fp32, vec, &[op.index as u32]);
    Ok(OperationResult::new(AggregateType::FP32, res))
}

fn generate_vector_extract(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
) -> XlateResult<OperationResult> {
    let (vector, vector_ty) = context.get_with_type(src_at(op, 0)?)?;
    let scalar_ty = vector_ty.difference(AggregateType::ELEMENT_COUNT_MASK);
    let res_ty = context.get_type(scalar_ty, 1)?;
    let idx_node = src_at(op, 1)?;

    let res = if let Some(idx_op) = context
        .info
        .arena
        .operand(idx_node)
        .filter(|o| o.ty == OperandType::Constant)
    {
        context
            .module
            .composite_extract(res_ty, vector, &[idx_op.value as u32])
    } else {
        let index = context.get(AggregateType::S32, idx_node)?;
        context.module.vector_extract_dynamic(res_ty, vector, index)
    };
    Ok(OperationResult::new(scalar_ty, res))
}

fn generate_vote(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit: BinaryOpFn,
) -> XlateResult<OperationResult> {
    let pred = context.get(AggregateType::BOOL, src_at(op, 0)?)?;
    let t_u32 = context.type_u32();
    let exec = context.module.constant_i32(t_u32, Scope::Subgroup as i32);
    let t_bool = context.type_bool();
    let res = emit(&mut context.module, t_bool, exec, pred);
    Ok(OperationResult::new(AggregateType::BOOL, res))
}

fn get_scalar_input(
    context: &mut CodeGenContext<'_>,
    io_variable: IoVariable,
) -> XlateResult<InstHandle> {
    let (_, raw_ty) = io_map::get_spirv_built_in(io_variable).ok_or_else(|| {
        XlateError::Internal(format!("Unknown scalar built-in input {io_variable:?}."))
    })?;
    let var_ty = raw_ty.intersection(AggregateType::ELEMENT_TYPE_MASK);
    let io_def = IoDefinition::new(StorageKind::Input, io_variable, 0, 0);
    let var = context.inputs.get(&io_def).copied().ok_or_else(|| {
        XlateError::Internal(format!("Scalar input {io_def:?} was not declared."))
    })?;
    let spv_ty = context.get_type(var_ty, 1)?;
    Ok(context.module.load(spv_ty, var, None, &[]))
}

fn generate_compare(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit_f: BinaryOpFn,
    emit_i: BinaryOpFn,
) -> XlateResult<OperationResult> {
    let s0 = src_at(op, 0)?;
    let s1 = src_at(op, 1)?;
    let t_bool = context.type_bool();
    let res = if op.inst.is_fp64() {
        let a = context.get_fp64(s0)?;
        let b = context.get_fp64(s1)?;
        emit_f(&mut context.module, t_bool, a, b)
    } else if op.inst.is_fp32() {
        let a = context.get_fp32(s0)?;
        let b = context.get_fp32(s1)?;
        emit_f(&mut context.module, t_bool, a, b)
    } else {
        let a = context.get_s32(s0)?;
        let b = context.get_s32(s1)?;
        emit_i(&mut context.module, t_bool, a, b)
    };
    Ok(OperationResult::new(AggregateType::BOOL, res))
}

fn generate_compare_u32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit_u: BinaryOpFn,
) -> XlateResult<OperationResult> {
    let a = context.get_u32(src_at(op, 0)?)?;
    let b = context.get_u32(src_at(op, 1)?)?;
    let t_bool = context.type_bool();
    Ok(OperationResult::new(
        AggregateType::BOOL,
        emit_u(&mut context.module, t_bool, a, b),
    ))
}

fn generate_unary(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit_f: Option<UnaryOpFn>,
    emit_i: Option<UnaryOpFn>,
) -> XlateResult<OperationResult> {
    let s0 = src_at(op, 0)?;
    if op.inst.is_fp64() {
        let f = emit_f.ok_or_else(|| {
            XlateError::UnsupportedOpcode(format!("No FP64 emitter for {:?}", op.inst))
        })?;
        let v = context.get_fp64(s0)?;
        let ty = context.type_fp64();
        Ok(OperationResult::new(
            AggregateType::FP64,
            f(&mut context.module, ty, v),
        ))
    } else if op.inst.is_fp32() {
        let f = emit_f.ok_or_else(|| {
            XlateError::UnsupportedOpcode(format!("No FP32 emitter for {:?}", op.inst))
        })?;
        let v = context.get_fp32(s0)?;
        let ty = context.type_fp32();
        Ok(OperationResult::new(
            AggregateType::FP32,
            f(&mut context.module, ty, v),
        ))
    } else {
        let f = emit_i.ok_or_else(|| {
            XlateError::UnsupportedOpcode(format!("No S32 emitter for {:?}", op.inst))
        })?;
        let v = context.get_s32(s0)?;
        let ty = context.type_s32();
        Ok(OperationResult::new(
            AggregateType::S32,
            f(&mut context.module, ty, v),
        ))
    }
}

fn generate_unary_bool(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit: UnaryOpFn,
) -> XlateResult<OperationResult> {
    let v = context.get(AggregateType::BOOL, src_at(op, 0)?)?;
    let ty = context.type_bool();
    Ok(OperationResult::new(
        AggregateType::BOOL,
        emit(&mut context.module, ty, v),
    ))
}

fn generate_unary_fp32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit: UnaryOpFn,
) -> XlateResult<OperationResult> {
    let v = context.get_fp32(src_at(op, 0)?)?;
    let ty = context.type_fp32();
    Ok(OperationResult::new(
        AggregateType::FP32,
        emit(&mut context.module, ty, v),
    ))
}

fn generate_unary_s32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit: UnaryOpFn,
) -> XlateResult<OperationResult> {
    let v = context.get_s32(src_at(op, 0)?)?;
    let ty = context.type_s32();
    Ok(OperationResult::new(
        AggregateType::S32,
        emit(&mut context.module, ty, v),
    ))
}

fn generate_binary(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit_f: Option<BinaryOpFn>,
    emit_i: Option<BinaryOpFn>,
) -> XlateResult<OperationResult> {
    let s0 = src_at(op, 0)?;
    let s1 = src_at(op, 1)?;
    if op.inst.is_fp64() {
        let f = emit_f.ok_or_else(|| {
            XlateError::UnsupportedOpcode(format!("No FP64 emitter for {:?}", op.inst))
        })?;
        let a = context.get_fp64(s0)?;
        let b = context.get_fp64(s1)?;
        let ty = context.type_fp64();
        let res = f(&mut context.module, ty, a, b);
        if !context.host_capabilities.reduced_precision || op.force_precise {
            context.module.decorate(res, Decoration::NoContraction, &[]);
        }
        Ok(OperationResult::new(AggregateType::FP64, res))
    } else if op.inst.is_fp32() {
        let f = emit_f.ok_or_else(|| {
            XlateError::UnsupportedOpcode(format!("No FP32 emitter for {:?}", op.inst))
        })?;
        let a = context.get_fp32(s0)?;
        let b = context.get_fp32(s1)?;
        let ty = context.type_fp32();
        let res = f(&mut context.module, ty, a, b);
        if !context.host_capabilities.reduced_precision || op.force_precise {
            context.module.decorate(res, Decoration::NoContraction, &[]);
        }
        Ok(OperationResult::new(AggregateType::FP32, res))
    } else {
        let f = emit_i.ok_or_else(|| {
            XlateError::UnsupportedOpcode(format!("No S32 emitter for {:?}", op.inst))
        })?;
        let a = context.get_s32(s0)?;
        let b = context.get_s32(s1)?;
        let ty = context.type_s32();
        Ok(OperationResult::new(
            AggregateType::S32,
            f(&mut context.module, ty, a, b),
        ))
    }
}

fn generate_binary_bool(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit: BinaryOpFn,
) -> XlateResult<OperationResult> {
    let a = context.get(AggregateType::BOOL, src_at(op, 0)?)?;
    let b = context.get(AggregateType::BOOL, src_at(op, 1)?)?;
    let ty = context.type_bool();
    Ok(OperationResult::new(
        AggregateType::BOOL,
        emit(&mut context.module, ty, a, b),
    ))
}

fn generate_binary_s32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit: BinaryOpFn,
) -> XlateResult<OperationResult> {
    let a = context.get_s32(src_at(op, 0)?)?;
    let b = context.get_s32(src_at(op, 1)?)?;
    let ty = context.type_s32();
    Ok(OperationResult::new(
        AggregateType::S32,
        emit(&mut context.module, ty, a, b),
    ))
}

fn generate_binary_u32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit: BinaryOpFn,
) -> XlateResult<OperationResult> {
    let a = context.get_u32(src_at(op, 0)?)?;
    let b = context.get_u32(src_at(op, 1)?)?;
    let ty = context.type_u32();
    Ok(OperationResult::new(
        AggregateType::U32,
        emit(&mut context.module, ty, a, b),
    ))
}

fn generate_ternary(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit_f: Option<TernaryOpFn>,
    emit_i: Option<TernaryOpFn>,
) -> XlateResult<OperationResult> {
    let s0 = src_at(op, 0)?;
    let s1 = src_at(op, 1)?;
    let s2 = src_at(op, 2)?;
    if op.inst.is_fp64() {
        let f = emit_f.ok_or_else(|| {
            XlateError::UnsupportedOpcode(format!("No FP64 emitter for {:?}", op.inst))
        })?;
        let a = context.get_fp64(s0)?;
        let b = context.get_fp64(s1)?;
        let c = context.get_fp64(s2)?;
        let ty = context.type_fp64();
        let res = f(&mut context.module, ty, a, b, c);
        if !context.host_capabilities.reduced_precision || op.force_precise {
            context.module.decorate(res, Decoration::NoContraction, &[]);
        }
        Ok(OperationResult::new(AggregateType::FP64, res))
    } else if op.inst.is_fp32() {
        let f = emit_f.ok_or_else(|| {
            XlateError::UnsupportedOpcode(format!("No FP32 emitter for {:?}", op.inst))
        })?;
        let a = context.get_fp32(s0)?;
        let b = context.get_fp32(s1)?;
        let c = context.get_fp32(s2)?;
        let ty = context.type_fp32();
        let res = f(&mut context.module, ty, a, b, c);
        if !context.host_capabilities.reduced_precision || op.force_precise {
            context.module.decorate(res, Decoration::NoContraction, &[]);
        }
        Ok(OperationResult::new(AggregateType::FP32, res))
    } else {
        let f = emit_i.ok_or_else(|| {
            XlateError::UnsupportedOpcode(format!("No S32 emitter for {:?}", op.inst))
        })?;
        let a = context.get_s32(s0)?;
        let b = context.get_s32(s1)?;
        let c = context.get_s32(s2)?;
        let ty = context.type_s32();
        Ok(OperationResult::new(
            AggregateType::S32,
            f(&mut context.module, ty, a, b, c),
        ))
    }
}

fn generate_ternary_u32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit: TernaryOpFn,
) -> XlateResult<OperationResult> {
    let a = context.get_u32(src_at(op, 0)?)?;
    let b = context.get_u32(src_at(op, 1)?)?;
    let c = context.get_u32(src_at(op, 2)?)?;
    let ty = context.type_u32();
    Ok(OperationResult::new(
        AggregateType::U32,
        emit(&mut context.module, ty, a, b, c),
    ))
}

fn generate_bitfield_extract_s32(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit: TernaryOpFn,
) -> XlateResult<OperationResult> {
    let a = context.get_s32(src_at(op, 0)?)?;
    let b = context.get_u32(src_at(op, 1)?)?;
    let c = context.get_u32(src_at(op, 2)?)?;
    let ty = context.type_s32();
    Ok(OperationResult::new(
        AggregateType::S32,
        emit(&mut context.module, ty, a, b, c),
    ))
}

fn generate_bitfield_insert(
    context: &mut CodeGenContext<'_>,
    op: &AstOperationData,
    emit: QuaternaryOpFn,
) -> XlateResult<OperationResult> {
    let a = context.get_u32(src_at(op, 0)?)?;
    let b = context.get_u32(src_at(op, 1)?)?;
    let c = context.get_u32(src_at(op, 2)?)?;
    let d = context.get_u32(src_at(op, 3)?)?;
    let ty = context.type_u32();
    Ok(OperationResult::new(
        AggregateType::U32,
        emit(&mut context.module, ty, a, b, c, d),
    ))
}
