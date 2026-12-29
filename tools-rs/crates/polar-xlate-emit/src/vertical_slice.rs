// SPDX-License-Identifier: MIT
//! Minimal Maxwell vertical-slice instruction emitter (`MOV`/`FADD`/`EXIT`/`NOP`).
//!
//! Used by WU-7.3.4 to validate the full decode → emit → CFG/SSA → structuring → SPIR-V →
//! `spirv-val` → `xlate-diff` pipeline before WU-7.4.1..7.4.5 populate the complete Maxwell
//! emitter tables.

use polar_xlate_decoders::inst_decoders::{
    Ccc, InstExit, InstFadd32i, InstFaddI, InstFaddR, InstMov32i, InstMovI, InstMovR,
};
use polar_xlate_decoders::{EmitterKind, InstOp, MaxwellEmitter};
use polar_xlate_ir::{Instruction, RegisterType, XlateError};

use crate::EmitterContext;

/// Expand Maxwell 20-bit float immediate into IEEE-754 f32 bits (`InstEmitHelper.Imm20ToFloat`).
#[inline]
const fn imm20_to_float(imm20: i32) -> i32 {
    imm20 << 12
}

/// Emit IR for one Maxwell instruction supported by the WU-7.3.4 vertical slice.
///
/// Returns `Ok(())` when lowered, or `Err(XlateError::UnsupportedOpcode)` for opcodes
/// scheduled for Stages 7.4–7.5.
pub fn emit_vertical_slice_maxwell(
    context: &mut EmitterContext<'_>,
    op: InstOp,
) -> Result<(), XlateError> {
    let EmitterKind::Maxwell(emitter) = op.emitter else {
        return Err(XlateError::UnsupportedOpcode(format!(
            "vertical slice expects Maxwell opcode, got {:?} at 0x{:x}",
            op.name, op.address
        )));
    };

    match emitter {
        MaxwellEmitter::Nop => Ok(()),
        MaxwellEmitter::MovR => {
            let dec = InstMovR(op.raw_opcode);
            let dst = context.register_parts(dec.dest(), RegisterType::Gpr);
            let src = context.register_parts(dec.src_a(), RegisterType::Gpr);
            context.copy(dst, src);
            Ok(())
        }
        MaxwellEmitter::MovI => {
            let dec = InstMovI(op.raw_opcode);
            let dst = context.register_parts(dec.dest(), RegisterType::Gpr);
            let src = context.const_i32(dec.imm20());
            context.copy(dst, src);
            Ok(())
        }
        MaxwellEmitter::Mov32i => {
            let dec = InstMov32i(op.raw_opcode);
            let dst = context.register_parts(dec.dest(), RegisterType::Gpr);
            let src = context.const_i32(dec.imm32());
            context.copy(dst, src);
            Ok(())
        }
        MaxwellEmitter::FaddR => {
            let dec = InstFaddR(op.raw_opcode);
            if dec.write_cc() {
                return Err(XlateError::UnsupportedOpcode(
                    "FADD.CC not supported in vertical slice".to_owned(),
                ));
            }
            let src_a = context.register_parts(dec.src_a(), RegisterType::Gpr);
            let src_b = context.register_parts(dec.src_b(), RegisterType::Gpr);
            let a = context.fp_abs_neg_t(src_a, dec.abs_a(), dec.neg_a(), Instruction::FP32);
            let b = context.fp_abs_neg_t(src_b, dec.abs_b(), dec.neg_b(), Instruction::FP32);
            let sum = context.fp_add(a, b);
            let res = context.fp_saturate_cond_t(sum, dec.sat(), Instruction::FP32);
            let dst = context.register_parts(dec.dest(), RegisterType::Gpr);
            context.copy(dst, res);
            Ok(())
        }
        MaxwellEmitter::FaddI => {
            let dec = InstFaddI(op.raw_opcode);
            if dec.write_cc() {
                return Err(XlateError::UnsupportedOpcode(
                    "FADD.I.CC not supported in vertical slice".to_owned(),
                ));
            }
            let src_a = context.register_parts(dec.src_a(), RegisterType::Gpr);
            let src_b = context.const_i32(imm20_to_float(dec.imm20()));
            let a = context.fp_abs_neg_t(src_a, dec.abs_a(), dec.neg_a(), Instruction::FP32);
            let b = context.fp_abs_neg_t(src_b, dec.abs_b(), dec.neg_b(), Instruction::FP32);
            let sum = context.fp_add(a, b);
            let res = context.fp_saturate_cond_t(sum, dec.sat(), Instruction::FP32);
            let dst = context.register_parts(dec.dest(), RegisterType::Gpr);
            context.copy(dst, res);
            Ok(())
        }
        MaxwellEmitter::Fadd32i => {
            let dec = InstFadd32i(op.raw_opcode);
            if dec.write_cc() {
                return Err(XlateError::UnsupportedOpcode(
                    "FADD32I.CC not supported in vertical slice".to_owned(),
                ));
            }
            let src_a = context.register_parts(dec.src_a(), RegisterType::Gpr);
            let src_b = context.const_i32(dec.imm32());
            let a = context.fp_abs_neg_t(src_a, dec.abs_a(), dec.neg_a(), Instruction::FP32);
            let b = context.fp_abs_neg_t(src_b, dec.abs_b(), dec.neg_b(), Instruction::FP32);
            let res = context.fp_add(a, b);
            let dst = context.register_parts(dec.dest(), RegisterType::Gpr);
            context.copy(dst, res);
            Ok(())
        }
        MaxwellEmitter::Exit => {
            let dec = InstExit(op.raw_opcode);
            if context.is_non_main {
                context.log("Invalid exit on non-main function.");
                return Ok(());
            }
            if dec.ccc() != Ccc::T {
                return Err(XlateError::UnsupportedOpcode(format!(
                    "conditional EXIT ({:?}) not supported in vertical slice",
                    dec.ccc()
                )));
            }
            if context.prepare_for_return() {
                context.return_void();
            }
            Ok(())
        }
        other => Err(XlateError::UnsupportedOpcode(format!(
            "Maxwell emitter {other:?} ({:?}) at 0x{:x} not yet implemented",
            op.name, op.address
        ))),
    }
}
