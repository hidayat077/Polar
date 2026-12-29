// SPDX-License-Identifier: MIT
//! Maxwell and Ampere (non-GPL) instruction emitters, `EmitterContext`, shader definitions,
//! and resource manager.
//!
//! This crate is strictly MIT-licensed and intentionally excludes NVN2 Ampere task/mesh
//! stage-memory opcode decoding (isolated in `polar-xlate-mesh-gpl`).

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

pub mod ampere;
pub mod context;
pub mod definitions;
pub mod maxwell;
pub mod resources;
pub mod vertical_slice;

use polar_xlate_decoders::{InstOp, ShaderArchitecture};
use polar_xlate_ir::{XlateError, XlateResult};

pub use ampere::{emit_ampere, emit_ampere_with_mesh};
pub use context::{AmpereWriteDeferrer, DeferredWrite, EmitEnv, EmitterContext};
pub use definitions::{ResourceReservations, ShaderDefinitions};
pub use maxwell::emit_maxwell;
pub use resources::{ResourceManager, GMEM_MAP_CB_SLOT};
pub use vertical_slice::emit_vertical_slice_maxwell;

/// Extension hook allowing an external crate (specifically `polar-xlate-mesh-gpl` when
/// enabled via the `ampere-mesh-gpl` Cargo feature) to supply Ampere task/mesh stage-memory
/// instruction lowering without introducing GPL code into MIT crates.
pub trait AmpereMeshDispatch: Send + Sync {
    /// Return whether this dispatcher handles the given Ampere 12-bit opcode.
    fn handles_opcode(&self, opcode: u16) -> bool;

    /// Emit IR for a single Ampere task/mesh stage-memory instruction into `context`.
    fn emit_stage_memory(&self, context: &mut EmitterContext<'_>, op: InstOp) -> XlateResult<()>;
}

/// Return whether full instruction emitters are wired for `arch`.
pub fn emitter_ready(arch: ShaderArchitecture) -> bool {
    matches!(
        arch,
        ShaderArchitecture::Maxwell | ShaderArchitecture::AmpereSm86
    )
}

/// Default error returned when Ampere task/mesh lowering is requested without the
/// `ampere-mesh-gpl` feature enabled.
pub fn unsupported_mesh_stage_error(opcode: u16) -> XlateError {
    XlateError::UnsupportedOpcode(format!(
        "ampere task/mesh opcode 0x{opcode:03x} requires the `ampere-mesh-gpl` feature"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emitter_readiness_tracks_implemented_architectures() {
        assert!(emitter_ready(ShaderArchitecture::Maxwell));
        assert!(emitter_ready(ShaderArchitecture::AmpereSm86));
        assert!(unsupported_mesh_stage_error(0x000).is_fallback_eligible());
    }
}
