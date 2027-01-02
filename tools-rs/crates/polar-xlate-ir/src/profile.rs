// SPDX-License-Identifier: MIT
//! Opt-in per-phase timing accumulator for diagnostic profiling (`polar-tool xlate-diff --profile`).
//!
//! Production callers (`polar_xlate::translate_job_in_memory`) pass no profiler and never call
//! `std::time::Instant::now()`.

/// Nanosecond timings for one shader translation (or summed across a corpus).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct XlatePhaseTimes {
    /// End-to-end wall time spent inside `run_job_profiled`.
    pub total_ns: u64,
    /// Phase 1: SPH header parsing and Maxwell/Ampere CFG decoding (`TranslatorContext::create`).
    pub decode_cfg_ns: u64,
    /// Phase 2: IR emission (`TranslatorContext::emit_shader`, `func_match`, `spill_shared_memory`).
    pub emit_ir_ns: u64,
    /// Phase 3: SSA construction total (`cfg_create_ns` + `dominators_ns` + `rename_ssa_ns` + reg usage/fixup).
    pub ssa_ns: u64,
    pub cfg_create_ns: u64,
    pub dominators_ns: u64,
    pub rename_ssa_ns: u64,
    /// Phase 4: Optimizer + Transforms + SharedMemoryFence + array type unification.
    pub opt_transforms_ns: u64,
    pub opt_fixpoint_ns: u64,
    pub global_to_storage_ns: u64,
    pub bindless_ns: u64,
    pub transforms_ns: u64,
    pub shared_fence_ns: u64,
    /// Phase 5: CFG-to-AST structuring + goto elimination + loop cohort + AST optimizer.
    pub structuring_ast_opt_ns: u64,
    pub structuring_build_ns: u64,
    pub goto_elim_ns: u64,
    pub loop_cohort_ns: u64,
    pub ast_opt_ns: u64,
    /// Phase 6: SPIR-V codegen + `ModuleBuilder::generate_words`.
    pub spv_codegen_ns: u64,
    pub spv_decl_ns: u64,
    pub spv_funcs_ns: u64,
    pub spv_serialize_ns: u64,
    /// Phase 7: `build_res_json` (`serde_json::Value` tree) and post-pass checks (`uses_float64`, TotK lowering).
    pub res_json_build_ns: u64,
    pub post_pass_ns: u64,
    /// Retry / companion pass totals (included in the per-phase totals above for retry passes).
    pub pass2_ns: u64,
    pub softfloat64_retry_ns: u64,
    pub reader_spv_ns: u64,
    /// Counts of shaders and optional passes executed.
    pub shader_count: u64,
    pub pass2_count: u64,
    pub softfloat64_count: u64,
    pub reader_count: u64,
}

impl XlatePhaseTimes {
    /// Accumulate another timing sample into `self`.
    #[inline]
    pub fn add_from(&mut self, other: &Self) {
        self.total_ns += other.total_ns;
        self.decode_cfg_ns += other.decode_cfg_ns;
        self.emit_ir_ns += other.emit_ir_ns;
        self.ssa_ns += other.ssa_ns;
        self.cfg_create_ns += other.cfg_create_ns;
        self.dominators_ns += other.dominators_ns;
        self.rename_ssa_ns += other.rename_ssa_ns;
        self.opt_transforms_ns += other.opt_transforms_ns;
        self.opt_fixpoint_ns += other.opt_fixpoint_ns;
        self.global_to_storage_ns += other.global_to_storage_ns;
        self.bindless_ns += other.bindless_ns;
        self.transforms_ns += other.transforms_ns;
        self.shared_fence_ns += other.shared_fence_ns;
        self.structuring_ast_opt_ns += other.structuring_ast_opt_ns;
        self.structuring_build_ns += other.structuring_build_ns;
        self.goto_elim_ns += other.goto_elim_ns;
        self.loop_cohort_ns += other.loop_cohort_ns;
        self.ast_opt_ns += other.ast_opt_ns;
        self.spv_codegen_ns += other.spv_codegen_ns;
        self.spv_decl_ns += other.spv_decl_ns;
        self.spv_funcs_ns += other.spv_funcs_ns;
        self.spv_serialize_ns += other.spv_serialize_ns;
        self.res_json_build_ns += other.res_json_build_ns;
        self.post_pass_ns += other.post_pass_ns;
        self.pass2_ns += other.pass2_ns;
        self.softfloat64_retry_ns += other.softfloat64_retry_ns;
        self.reader_spv_ns += other.reader_spv_ns;
        self.shader_count += other.shader_count;
        self.pass2_count += other.pass2_count;
        self.softfloat64_count += other.softfloat64_count;
        self.reader_count += other.reader_count;
    }

    /// Sum of the 7 primary non-overlapping phases (excluding `reader_spv_ns` which is reported separately).
    #[inline]
    pub const fn primary_sum_ns(&self) -> u64 {
        self.decode_cfg_ns
            + self.emit_ir_ns
            + self.ssa_ns
            + self.opt_transforms_ns
            + self.structuring_ast_opt_ns
            + self.spv_codegen_ns
            + self.res_json_build_ns
            + self.post_pass_ns
    }
}
