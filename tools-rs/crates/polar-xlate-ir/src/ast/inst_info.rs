// SPDX-License-Identifier: MIT
//! Instruction and operand type metadata for the Structured IR.
//!
//! Ported 1:1 from `StructuredIr/InstructionInfo.cs` and `StructuredIr/OperandInfo.cs`.

use crate::flags::AggregateType;
use crate::ir::{Instruction, OperandType};
use crate::{XlateError, XlateResult};

use super::AstOperandData;

/// Static instruction destination/source type signature table (`InstructionInfo.cs`).
pub struct InstructionInfo;

impl InstructionInfo {
    /// Lookup `(dest_type, src_types)` for a base instruction opcode (`inst & Instruction::MASK`).
    ///
    /// Matches C#'s `_infoTbl` static initializer entry-for-entry (including `HyperbolicTangent`).
    const fn entry(base: Instruction) -> (AggregateType, &'static [AggregateType]) {
        use AggregateType as T;
        match base {
            Instruction::ATOMIC_ADD => (T::U32, &[T::S32, T::S32, T::U32]),
            Instruction::ATOMIC_AND => (T::U32, &[T::S32, T::S32, T::U32]),
            Instruction::ATOMIC_COMPARE_AND_SWAP => (T::U32, &[T::S32, T::S32, T::U32, T::U32]),
            Instruction::ATOMIC_MAX_S32 => (T::S32, &[T::S32, T::S32, T::S32]),
            Instruction::ATOMIC_MAX_U32 => (T::U32, &[T::S32, T::S32, T::U32]),
            Instruction::ATOMIC_MIN_S32 => (T::S32, &[T::S32, T::S32, T::S32]),
            Instruction::ATOMIC_MIN_U32 => (T::U32, &[T::S32, T::S32, T::U32]),
            Instruction::ATOMIC_OR => (T::U32, &[T::S32, T::S32, T::U32]),
            Instruction::ATOMIC_SWAP => (T::U32, &[T::S32, T::S32, T::U32]),
            Instruction::ATOMIC_XOR => (T::U32, &[T::S32, T::S32, T::U32]),
            Instruction::ABSOLUTE => (T::SCALAR, &[T::SCALAR]),
            Instruction::ADD => (T::SCALAR, &[T::SCALAR, T::SCALAR]),
            Instruction::BALLOT => (T::U32, &[T::BOOL]),
            Instruction::BIT_COUNT => (T::S32, &[T::S32]),
            Instruction::BITFIELD_EXTRACT_S32 => (T::S32, &[T::S32, T::S32, T::S32]),
            Instruction::BITFIELD_EXTRACT_U32 => (T::U32, &[T::U32, T::S32, T::S32]),
            Instruction::BITFIELD_INSERT => (T::S32, &[T::S32, T::S32, T::S32, T::S32]),
            Instruction::BITFIELD_REVERSE => (T::S32, &[T::S32]),
            Instruction::BITWISE_AND => (T::S32, &[T::S32, T::S32]),
            Instruction::BITWISE_EXCLUSIVE_OR => (T::S32, &[T::S32, T::S32]),
            Instruction::BITWISE_NOT => (T::S32, &[T::S32]),
            Instruction::BITWISE_OR => (T::S32, &[T::S32, T::S32]),
            Instruction::BRANCH_IF_TRUE => (T::VOID, &[T::BOOL]),
            Instruction::BRANCH_IF_FALSE => (T::VOID, &[T::BOOL]),
            Instruction::CALL => (T::SCALAR, &[]),
            Instruction::CEILING => (T::SCALAR, &[T::SCALAR, T::SCALAR]),
            Instruction::CLAMP => (T::SCALAR, &[T::SCALAR, T::SCALAR, T::SCALAR]),
            Instruction::CLAMP_U32 => (T::U32, &[T::U32, T::U32, T::U32]),
            Instruction::COMPARE_EQUAL => (T::BOOL, &[T::SCALAR, T::SCALAR]),
            Instruction::COMPARE_GREATER => (T::BOOL, &[T::SCALAR, T::SCALAR]),
            Instruction::COMPARE_GREATER_OR_EQUAL => (T::BOOL, &[T::SCALAR, T::SCALAR]),
            Instruction::COMPARE_GREATER_OR_EQUAL_U32 => (T::BOOL, &[T::U32, T::U32]),
            Instruction::COMPARE_GREATER_U32 => (T::BOOL, &[T::U32, T::U32]),
            Instruction::COMPARE_LESS => (T::BOOL, &[T::SCALAR, T::SCALAR]),
            Instruction::COMPARE_LESS_OR_EQUAL => (T::BOOL, &[T::SCALAR, T::SCALAR]),
            Instruction::COMPARE_LESS_OR_EQUAL_U32 => (T::BOOL, &[T::U32, T::U32]),
            Instruction::COMPARE_LESS_U32 => (T::BOOL, &[T::U32, T::U32]),
            Instruction::COMPARE_NOT_EQUAL => (T::BOOL, &[T::SCALAR, T::SCALAR]),
            Instruction::CONDITIONAL_SELECT => (T::SCALAR, &[T::BOOL, T::SCALAR, T::SCALAR]),
            Instruction::CONVERT_FP32_TO_FP64 => (T::FP64, &[T::FP32]),
            Instruction::CONVERT_FP64_TO_FP32 => (T::FP32, &[T::FP64]),
            Instruction::CONVERT_FP32_TO_S32 => (T::S32, &[T::FP32]),
            Instruction::CONVERT_FP32_TO_U32 => (T::U32, &[T::FP32]),
            Instruction::CONVERT_FP64_TO_S32 => (T::S32, &[T::FP64]),
            Instruction::CONVERT_FP64_TO_U32 => (T::U32, &[T::FP64]),
            Instruction::CONVERT_S32_TO_FP32 => (T::FP32, &[T::S32]),
            Instruction::CONVERT_S32_TO_FP64 => (T::FP64, &[T::S32]),
            Instruction::CONVERT_U32_TO_FP32 => (T::FP32, &[T::U32]),
            Instruction::CONVERT_U32_TO_FP64 => (T::FP64, &[T::U32]),
            Instruction::COSINE => (T::SCALAR, &[T::SCALAR]),
            Instruction::DDX => (T::FP32, &[T::FP32]),
            Instruction::DDY => (T::FP32, &[T::FP32]),
            Instruction::DIVIDE => (T::SCALAR, &[T::SCALAR, T::SCALAR]),
            Instruction::EXPONENT_B2 => (T::SCALAR, &[T::SCALAR]),
            Instruction::FIND_LSB => (T::S32, &[T::S32]),
            Instruction::FIND_MSB_S32 => (T::S32, &[T::S32]),
            Instruction::FIND_MSB_U32 => (T::S32, &[T::U32]),
            Instruction::FLOOR => (T::SCALAR, &[T::SCALAR]),
            Instruction::FUSED_MULTIPLY_ADD => (T::SCALAR, &[T::SCALAR, T::SCALAR, T::SCALAR]),
            Instruction::IMAGE_LOAD => (T::FP32, &[]),
            Instruction::IMAGE_STORE => (T::VOID, &[]),
            Instruction::IMAGE_ATOMIC => (T::S32, &[]),
            Instruction::IS_NAN => (T::BOOL, &[T::SCALAR]),
            Instruction::LOAD => (T::FP32, &[]),
            Instruction::LOD => (T::FP32, &[]),
            Instruction::LOGARITHM_B2 => (T::SCALAR, &[T::SCALAR]),
            Instruction::LOGICAL_AND => (T::BOOL, &[T::BOOL, T::BOOL]),
            Instruction::LOGICAL_EXCLUSIVE_OR => (T::BOOL, &[T::BOOL, T::BOOL]),
            Instruction::LOGICAL_NOT => (T::BOOL, &[T::BOOL]),
            Instruction::LOGICAL_OR => (T::BOOL, &[T::BOOL, T::BOOL]),
            Instruction::MAXIMUM => (T::SCALAR, &[T::SCALAR, T::SCALAR]),
            Instruction::MAXIMUM_U32 => (T::U32, &[T::U32, T::U32]),
            Instruction::MINIMUM => (T::SCALAR, &[T::SCALAR, T::SCALAR]),
            Instruction::MINIMUM_U32 => (T::U32, &[T::U32, T::U32]),
            Instruction::MODULO => (T::SCALAR, &[T::SCALAR, T::SCALAR]),
            Instruction::MULTIPLY => (T::SCALAR, &[T::SCALAR, T::SCALAR]),
            Instruction::MULTIPLY_HIGH_S32 => (T::S32, &[T::S32, T::S32]),
            Instruction::MULTIPLY_HIGH_U32 => (T::U32, &[T::U32, T::U32]),
            Instruction::NEGATE => (T::SCALAR, &[T::SCALAR]),
            Instruction::PACK_DOUBLE_2X32 => (T::FP64, &[T::U32, T::U32]),
            Instruction::PACK_HALF_2X16 => (T::U32, &[T::FP32, T::FP32]),
            Instruction::RECIPROCAL_SQUARE_ROOT => (T::SCALAR, &[T::SCALAR]),
            Instruction::RETURN => (T::VOID, &[T::U32]),
            Instruction::ROUND => (T::SCALAR, &[T::SCALAR]),
            Instruction::SHIFT_LEFT => (T::S32, &[T::S32, T::S32]),
            Instruction::SHIFT_RIGHT_S32 => (T::S32, &[T::S32, T::S32]),
            Instruction::SHIFT_RIGHT_U32 => (T::U32, &[T::U32, T::S32]),
            Instruction::SHUFFLE => (T::FP32, &[T::FP32, T::U32]),
            Instruction::SHUFFLE_DOWN => (T::FP32, &[T::FP32, T::U32]),
            Instruction::SHUFFLE_UP => (T::FP32, &[T::FP32, T::U32]),
            Instruction::SHUFFLE_XOR => (T::FP32, &[T::FP32, T::U32]),
            Instruction::SINE => (T::SCALAR, &[T::SCALAR]),
            Instruction::HYPERBOLIC_TANGENT => (T::SCALAR, &[T::SCALAR]),
            Instruction::SQUARE_ROOT => (T::SCALAR, &[T::SCALAR]),
            Instruction::STORE => (T::VOID, &[]),
            Instruction::SUBTRACT => (T::SCALAR, &[T::SCALAR, T::SCALAR]),
            Instruction::SWIZZLE_ADD => (T::FP32, &[T::FP32, T::FP32, T::S32]),
            Instruction::TEXTURE_SAMPLE => (T::FP32, &[]),
            Instruction::TEXTURE_QUERY_SAMPLES => (T::S32, &[T::S32]),
            Instruction::TEXTURE_QUERY_SIZE => (T::S32, &[T::S32, T::S32]),
            Instruction::TRUNCATE => (T::SCALAR, &[T::SCALAR]),
            Instruction::UNPACK_DOUBLE_2X32 => (T::U32, &[T::FP64]),
            Instruction::UNPACK_HALF_2X16 => (T::FP32, &[T::U32]),
            Instruction::VECTOR_EXTRACT => (T::SCALAR, &[T::VECTOR4, T::S32]),
            Instruction::VOTE_ALL => (T::BOOL, &[T::BOOL]),
            Instruction::VOTE_ALL_EQUAL => (T::BOOL, &[T::BOOL]),
            Instruction::VOTE_ANY => (T::BOOL, &[T::BOOL]),
            _ => (T::SCALAR, &[]),
        }
    }

    /// Return the destination variable type for `inst` (`InstructionInfo.GetDestVarType`).
    pub fn get_dest_var_type(inst: Instruction) -> XlateResult<AggregateType> {
        let (dest_ty, _) = Self::entry(inst.base());
        Self::get_final_var_type(dest_ty, inst)
    }

    /// Return the source variable type at `index` for `inst` (`InstructionInfo.GetSrcVarType`).
    pub fn get_src_var_type(inst: Instruction, index: usize) -> XlateResult<AggregateType> {
        if matches!(
            inst,
            Instruction::IMAGE_LOAD
                | Instruction::IMAGE_STORE
                | Instruction::IMAGE_ATOMIC
                | Instruction::LOD
                | Instruction::TEXTURE_SAMPLE
        ) {
            return Ok(AggregateType::FP32);
        }

        if inst == Instruction::CALL
            || inst == Instruction::LOAD
            || inst == Instruction::STORE
            || inst.is_atomic()
        {
            return Ok(AggregateType::S32);
        }

        let (_, src_types) = Self::entry(inst.base());
        let ty = *src_types.get(index).ok_or_else(|| {
            XlateError::Internal(format!(
                "Source index {index} out of range for instruction {:?}.",
                inst
            ))
        })?;
        Self::get_final_var_type(ty, inst)
    }

    fn get_final_var_type(ty: AggregateType, inst: Instruction) -> XlateResult<AggregateType> {
        if ty == AggregateType::SCALAR {
            if inst.is_fp32() {
                Ok(AggregateType::FP32)
            } else if inst.is_fp64() {
                Ok(AggregateType::FP64)
            } else {
                Ok(AggregateType::S32)
            }
        } else if ty == AggregateType::VOID {
            Err(XlateError::Internal(format!(
                "Invalid operand for instruction \"{inst:?}\"."
            )))
        } else {
            Ok(ty)
        }
    }

    /// Return `true` when `inst` is a unary operation (`InstructionInfo.IsUnary`).
    #[inline]
    pub fn is_unary(inst: Instruction) -> bool {
        if inst == Instruction::COPY {
            return true;
        }
        if inst == Instruction::TEXTURE_SAMPLE {
            return false;
        }
        let (_, src_types) = Self::entry(inst.base());
        src_types.len() == 1
    }
}

/// Operand variable type resolution (`OperandInfo.cs`).
pub struct OperandInfo;

impl OperandInfo {
    /// Return the resolved variable type of an [`AstOperandData`] (`OperandInfo.GetVarType(AstOperand)`).
    #[inline]
    pub fn get_var_type(operand: &AstOperandData) -> XlateResult<AggregateType> {
        if operand.ty == OperandType::LocalVariable {
            Ok(operand.var_type)
        } else {
            Self::get_operand_type_var_type(operand.ty)
        }
    }

    /// Return the default variable type of a non-local [`OperandType`] (`OperandInfo.GetVarType(OperandType)`).
    #[inline]
    pub fn get_operand_type_var_type(ty: OperandType) -> XlateResult<AggregateType> {
        match ty {
            OperandType::Argument | OperandType::Constant | OperandType::Undefined => {
                Ok(AggregateType::S32)
            }
            _ => Err(XlateError::Internal(format!(
                "Invalid operand type \"{ty:?}\"."
            ))),
        }
    }
}
