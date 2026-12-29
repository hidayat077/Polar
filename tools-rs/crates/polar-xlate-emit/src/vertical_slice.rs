// SPDX-License-Identifier: MIT
//! Minimal Maxwell vertical-slice instruction emitter (`MOV`/`FADD`/`EXIT`/`NOP`).
//!
//! Used by WU-7.3.4 to validate the full decode → emit → CFG/SSA → structuring → SPIR-V →
//! `spirv-val` → `xlate-diff` pipeline before WU-7.4.1..7.4.5 populate the complete Maxwell
//! emitter tables.

use polar_xlate_decoders::inst_decoders::{Ccc, InstExit};
use polar_xlate_decoders::{EmitterKind, InstOp, MaxwellEmitter};
use polar_xlate_ir::XlateError;

use crate::maxwell::emit_maxwell;
use crate::EmitterContext;

/// Emit IR for one Maxwell instruction supported by the WU-7.3.4 vertical slice plus all
/// emitters landed in Stage 7.4 (`maxwell::emit_maxwell`).
///
/// Returns `Ok(())` when lowered, or `Err(XlateError::UnsupportedOpcode)` for opcodes
/// scheduled for later WUs.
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
        _ => emit_maxwell(context, op),
    }
}
