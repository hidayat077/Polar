// SPDX-License-Identifier: GPL-3.0-or-later
//
// Isolated GPL-3.0-or-later crate for Ampere (NVN2, Switch 2) task/mesh stage-memory
// opcode lowering (port target of `InstEmitAmpereMesh.cs` in WU-7.5.4).
//
// This program is free software: you can redistribute it and/or modify it under the terms
// of the GNU General Public License as published by the Free Software Foundation, either
// version 3 of the License, or (at your option) any later version.
//
// This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY;
// without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.
// See the GNU General Public License for more details.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

use polar_xlate_decoders::ShaderArchitecture;
use polar_xlate_emit::AmpereMeshDispatch;
use polar_xlate_ir::{XlateError, XlateResult};

/// Dispatcher for NVN2 Ampere task/mesh stage-memory instructions (ported in WU-7.5.4).
#[derive(Debug, Default, Clone, Copy)]
pub struct AmpereMeshEmitter;

impl AmpereMeshEmitter {
    /// Target architecture handled by this crate.
    pub const ARCHITECTURE: ShaderArchitecture = ShaderArchitecture::AmpereSm86;

    /// Construct a new dispatcher instance.
    #[inline]
    pub const fn new() -> Self {
        Self
    }
}

impl AmpereMeshDispatch for AmpereMeshEmitter {
    fn handles_opcode(&self, _opcode: u16) -> bool {
        false
    }

    fn emit_stage_memory(&self, opcode: u16, _word_lo: u64, _word_hi: u64) -> XlateResult<()> {
        Err(XlateError::UnimplementedStage(format!(
            "ampere mesh stage-memory lowering for opcode 0x{opcode:03x} is scheduled for WU-7.5.4"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesh_emitter_scaffold_is_wired() {
        let emitter = AmpereMeshEmitter::new();
        assert_eq!(
            AmpereMeshEmitter::ARCHITECTURE,
            ShaderArchitecture::AmpereSm86
        );
        assert!(!emitter.handles_opcode(0));
        assert!(matches!(
            emitter.emit_stage_memory(0, 0, 0),
            Err(XlateError::UnimplementedStage(_))
        ));
    }
}
