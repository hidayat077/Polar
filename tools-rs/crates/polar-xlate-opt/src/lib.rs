// SPDX-License-Identifier: MIT
//! SSA construction, resource management, optimization passes, IR transforms,
//! control-flow structuring, and AST optimization for `polar-xlate`.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

pub mod func_match;
pub mod helpers;
pub mod opt;
pub mod ssa;
pub mod structuring;
pub mod transforms;
pub mod translator;
#[cfg(test)]
mod translator_tests;

use polar_xlate_decoders::ShaderArchitecture;
use polar_xlate_emit::emitter_ready;
use polar_xlate_ir::{XlateError, XlatePhaseTimes, XlateResult};

pub use helpers::{
    HelperFunctionManager, HelperFunctionName, HMMA_IN_ARGUMENTS, SHARED_FENCE_NAME,
};
pub use polar_xlate_emit::{
    definitions, resources, ResourceManager, ResourceReservations, ShaderDefinitions,
    GMEM_MAP_CB_SLOT,
};
pub use ssa::{
    find_dominance_frontiers, find_dominators, fixup_calls, rename_ssa, run_register_usage,
    AttributeUsage, ControlFlowGraph, FunctionRegisterUsage, IoUsage,
};
pub use structuring::{
    make_structured_program, make_structured_program_profiled, make_structured_program_with_arena,
    StructuredProgramContext,
};
pub use translator::{
    combine_functions, get_transform_feedback_outputs, FunctionCode, HostCapabilities,
    LoweringPassContext, PipelineHooks, TranslatedIr, TranslatorContext, SHARED_SPILL_CB_OFFSET,
};

/// Run the full Stage 7.6 SSA optimizer and transform pipeline on one function
/// (`Optimizer.RunPass` + `TransformPasses.RunPass`).
pub fn run_opt_and_transforms(ctx: &mut LoweringPassContext<'_>) -> XlateResult<()> {
    opt::run_pass(ctx)?;
    let mut tctx = transforms::TransformContext::from_lowering(ctx);
    transforms::run_pass(&mut tctx);
    Ok(())
}

/// Same as [`run_opt_and_transforms`], recording optimizer and transform sub-pass timings.
pub fn run_opt_and_transforms_profiled(
    ctx: &mut LoweringPassContext<'_>,
    profile: &mut XlatePhaseTimes,
) -> XlateResult<()> {
    opt::run_pass_profiled(ctx, profile)?;
    let t_transforms = std::time::Instant::now();
    let mut tctx = transforms::TransformContext::from_lowering(ctx);
    transforms::run_pass(&mut tctx);
    profile.transforms_ns += t_transforms.elapsed().as_nanos() as u64;
    Ok(())
}

/// Placeholder structuring pipeline entrypoint (implemented in WU-7.7).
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
