// SPDX-License-Identifier: MIT
//! Compatibility entry point forwarding directly to [`crate::maxwell::emit_maxwell`].
//!
//! Originally introduced in WU-7.3.4 for the Early Vertical Slice Gate; all vertical-slice
//! instructions (`MOV`, `FADD`, `EXIT`, `NOP`) are now handled by `crate::maxwell`.

use polar_xlate_decoders::InstOp;
use polar_xlate_ir::XlateError;

use crate::maxwell::emit_maxwell;
use crate::EmitterContext;

/// Emit IR for one Maxwell instruction via [`emit_maxwell`].
#[inline]
pub fn emit_vertical_slice_maxwell(
    context: &mut EmitterContext<'_>,
    op: InstOp,
) -> Result<(), XlateError> {
    emit_maxwell(context, op)
}
