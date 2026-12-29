// SPDX-License-Identifier: MIT
//! CFG-to-AST structuring passes (`StructuredIr/{StructuredProgram,StructuredProgramContext,GotoElimination,LoopExitCohort}.cs`).

pub mod context;
pub mod goto_elim;
pub mod loop_cohort;
pub mod program;

#[cfg(test)]
mod tests;

pub use context::StructuredProgramContext;
pub use program::make_structured_program;
