// SPDX-License-Identifier: MIT
//! CFG-to-AST structuring and AST optimization passes
//! (`StructuredIr/{StructuredProgram,StructuredProgramContext,GotoElimination,LoopExitCohort,AstOptimizer}.cs`).

pub mod ast_opt;
pub mod context;
pub mod goto_elim;
pub mod loop_cohort;
pub mod program;

#[cfg(test)]
mod tests;

pub use context::StructuredProgramContext;
pub use program::{
    make_structured_program, make_structured_program_profiled, make_structured_program_with_arena,
};
