// SPDX-License-Identifier: MIT
//! SSA construction, resource management, optimization passes, IR transforms,
//! control-flow structuring, and AST optimization for `polar-xlate`.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

pub mod definitions;
pub mod helpers;
pub mod resources;
pub mod ssa;

use polar_xlate_decoders::ShaderArchitecture;
use polar_xlate_emit::emitter_ready;
use polar_xlate_ir::{XlateError, XlateResult};

pub use definitions::{ResourceReservations, ShaderDefinitions};
pub use helpers::{
    HelperFunctionManager, HelperFunctionName, HMMA_IN_ARGUMENTS, SHARED_FENCE_NAME,
};
pub use resources::{ResourceManager, GMEM_MAP_CB_SLOT};
pub use ssa::{
    find_dominance_frontiers, find_dominators, fixup_calls, rename_ssa, run_register_usage,
    AttributeUsage, ControlFlowGraph, FunctionRegisterUsage, IoUsage,
};

/// Placeholder optimization pipeline entrypoint (implemented across WU-7.3, WU-7.6, and WU-7.7).
pub fn optimize_placeholder(arch: ShaderArchitecture) -> XlateResult<()> {
    let _ = emitter_ready(arch);
    Err(XlateError::UnimplementedStage(
        "SSA optimization and structuring pipeline is not yet implemented".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optimizer_scaffold_returns_unimplemented() {
        let res = optimize_placeholder(ShaderArchitecture::Maxwell);
        assert!(matches!(res, Err(XlateError::UnimplementedStage(_))));
    }
}
