// SPDX-License-Identifier: MIT
//! Public facade for the pure-Rust Maxwell/Ampere-to-SPIR-V shader translator (`polar-xlate`).
//!
//! By default this crate links only MIT-licensed translator crates. Enabling the optional
//! `ampere-mesh-gpl` Cargo feature links `polar-xlate-mesh-gpl` (`GPL-3.0-or-later`) to
//! handle NVN2 Ampere task/mesh stage-memory opcodes.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

pub use polar_xlate_decoders as decoders;
pub use polar_xlate_emit as emit;
pub use polar_xlate_ir as ir;
pub use polar_xlate_opt as opt;
pub use polar_xlate_spv as spv;

#[cfg(feature = "ampere-mesh-gpl")]
pub use polar_xlate_mesh_gpl as mesh_gpl;

pub use polar_xlate_decoders::ShaderArchitecture;
pub use polar_xlate_ir::{
    BlockId, FuncId, NodeId, OperandId, PolarAccessor, TargetApi, TargetLanguage, TranslationFlags,
    TranslationOptions, XlateError, XlateJob, XlatePhaseTimes, XlateResult, NONE,
};
pub use polar_xlate_spv::{XlateOutput, XlateScratch};

/// Environment switch selecting which shader translator backend `polar-vk-build` uses
/// (`csharp`, `shadow`, or `rust`).
pub const ENV_XLATE_BACKEND: &str = "DMSH_VK_XLATE_BACKEND";

/// Environment switch (`1`) allowing `polar-vk-build` to fall back to the C# translator when
/// `polar-xlate` returns [`XlateError::UnsupportedOpcode`] or [`XlateError::UnimplementedStage`].
pub const ENV_XLATE_FALLBACK: &str = "DMSH_VK_XLATE_FALLBACK";

/// Runtime translator backend selected by [`ENV_XLATE_BACKEND`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum XlateBackend {
    /// Legacy C# translator (`libdmsh_xlate.so` / `dmsh_xlate`). Opt-in via `DMSH_VK_XLATE_BACKEND=csharp`.
    CSharp,
    /// Run both C# and Rust translators on each shader, compare outputs, and keep the C# result.
    Shadow,
    /// Run pure-Rust `polar-xlate` in-memory without `libdmsh_xlate.so` (default since Stage 7.10).
    #[default]
    Rust,
}

impl XlateBackend {
    /// Parse a `DMSH_VK_XLATE_BACKEND` value (case-insensitive). Empty/unset defaults to `Rust`.
    pub fn from_env_value(raw: Option<&str>) -> XlateResult<Self> {
        let Some(value) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(Self::default());
        };
        match value.to_ascii_lowercase().as_str() {
            "csharp" | "c#" => Ok(Self::CSharp),
            "shadow" => Ok(Self::Shadow),
            "rust" => Ok(Self::Rust),
            other => Err(XlateError::InvalidInput(format!(
                "invalid {ENV_XLATE_BACKEND} value {other:?} (expected csharp, shadow, or rust)"
            ))),
        }
    }

    /// Return the canonical lowercase switch value.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CSharp => "csharp",
            Self::Shadow => "shadow",
            Self::Rust => "rust",
        }
    }
}

/// Parse a `DMSH_VK_XLATE_FALLBACK` environment value. Only `"1"` enables fallback.
#[inline]
pub fn parse_fallback_env(raw: Option<&str>) -> bool {
    raw.map(str::trim) == Some("1")
}

/// Return `true` when compiled with the optional `ampere-mesh-gpl` feature.
#[inline]
pub const fn has_ampere_mesh_gpl() -> bool {
    cfg!(feature = "ampere-mesh-gpl")
}

/// Compute `TranslationFlags` for a shader job matching `dm/gfx/tools/dmsh_xlate/Program.cs`.
#[inline]
pub fn translation_flags_for_job(job: &XlateJob) -> TranslationFlags {
    spv::runner::translation_flags_for_job(job)
}

/// Translate a single shader job completely in-memory (`PolarAccessor` → `TranslatorContext` →
/// CFG/SSA/Optimizer/Transforms/`SharedMemoryFence` → `make_structured_program` →
/// `polar-xlate-spv::gen` / `mesh_entry` → `VertexCounterLowering` → [`XlateOutput`]).
pub fn translate_job_in_memory(code: &[u8], job: &XlateJob) -> XlateResult<XlateOutput> {
    translate_job_in_memory_impl(code, job, None, None)
}

/// Same as [`translate_job_in_memory`], reusing a per-worker [`XlateScratch`] across shaders.
pub fn translate_job_in_memory_with_scratch(
    code: &[u8],
    job: &XlateJob,
    scratch: &mut XlateScratch,
) -> XlateResult<XlateOutput> {
    translate_job_in_memory_impl(code, job, Some(scratch), None)
}

/// Same as [`translate_job_in_memory`], recording opt-in per-phase timings into `profile`.
pub fn translate_job_in_memory_profiled(
    code: &[u8],
    job: &XlateJob,
    profile: &mut XlatePhaseTimes,
) -> XlateResult<XlateOutput> {
    translate_job_in_memory_impl(code, job, None, Some(profile))
}

/// Same as [`translate_job_in_memory`], reusing [`XlateScratch`] and recording phase timings.
pub fn translate_job_in_memory_profiled_with_scratch(
    code: &[u8],
    job: &XlateJob,
    scratch: &mut XlateScratch,
    profile: &mut XlatePhaseTimes,
) -> XlateResult<XlateOutput> {
    translate_job_in_memory_impl(code, job, Some(scratch), Some(profile))
}

fn translate_job_in_memory_impl(
    code: &[u8],
    job: &XlateJob,
    scratch: Option<&mut XlateScratch>,
    profile: Option<&mut XlatePhaseTimes>,
) -> XlateResult<XlateOutput> {
    #[cfg(feature = "ampere-mesh-gpl")]
    let mesh_dispatcher = mesh_gpl::AmpereMeshEmitter::new();

    let mut emit_error: Option<XlateError> = None;
    let mut emitter = |ectx: &mut emit::EmitterContext<'_>, op: decoders::InstOp| {
        if emit_error.is_some() {
            return;
        }
        let res = if op.is_ampere {
            #[cfg(feature = "ampere-mesh-gpl")]
            {
                emit::emit_ampere_with_mesh(ectx, op, Some(&mesh_dispatcher))
            }
            #[cfg(not(feature = "ampere-mesh-gpl"))]
            {
                emit::emit_ampere(ectx, op)
            }
        } else {
            emit::emit_maxwell(ectx, op)
        };
        if let Err(err) = res {
            emit_error = Some(err);
        }
    };

    let output = match (scratch, profile) {
        (Some(sc), Some(p)) => {
            spv::runner::run_job_profiled_with_scratch(code, job, &mut emitter, sc, p)?
        }
        (Some(sc), None) => spv::runner::run_job_with_scratch(code, job, &mut emitter, sc)?,
        (None, Some(p)) => spv::runner::run_job_profiled(code, job, &mut emitter, p)?,
        (None, None) => spv::runner::run_job(code, job, &mut emitter)?,
    };
    if let Some(err) = emit_error {
        return Err(err);
    }
    Ok(output)
}

/// Legacy placeholder entrypoint kept for backward-compatibility tests.
pub fn translate_job(arch: ShaderArchitecture) -> XlateResult<XlateOutput> {
    #[cfg(feature = "ampere-mesh-gpl")]
    let _mesh_dispatcher = mesh_gpl::AmpereMeshEmitter::new();

    spv::generate_placeholder(arch)
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    fn build_maxwell_ps_micro_shader() -> Vec<u8> {
        // 0x50-byte Maxwell Fragment SPH: stage=5 (Fragment), omap_targets=0xf (RT0 RGBA).
        let mut code = vec![0u8; ir::MAXWELL_HEADER_SIZE];
        let w0: u32 = 5 << 10;
        code[0..4].copy_from_slice(&w0.to_le_bytes());
        code[0x48..0x4c].copy_from_slice(&0x0000_000f_u32.to_le_bytes());

        let pt = 7u64 << 16;
        let mov32i = |rd: u64, val: f32| -> u64 {
            0x0100_0000_0000_0000_u64 | pt | rd | (0xf_u64 << 12) | (u64::from(val.to_bits()) << 20)
        };
        let fadd_r = |rd: u64, ra: u64, rb: u64| -> u64 {
            0x5c58_0000_0000_0000_u64 | pt | rd | (ra << 8) | (rb << 20)
        };
        let mov_r = |rd: u64, ra: u64| -> u64 {
            0x5c98_0000_0000_0000_u64 | pt | rd | (ra << 20) | (0xf_u64 << 39)
        };
        let fadd32i = |rd: u64, ra: u64, val: f32| -> u64 {
            0x0800_0000_0000_0000_u64 | pt | rd | (ra << 8) | (u64::from(val.to_bits()) << 20)
        };
        let exit = 0xe300_0000_0007_000f_u64;

        // Maxwell bundles: 1 schedule word + 3 instruction words per 32-byte block.
        let bundle0 = [
            0u64,
            mov32i(0, 0.25), // R0 = 0.25
            mov32i(1, 0.5),  // R1 = 0.5
            fadd_r(0, 0, 1), // R0 = R0 + R1 = 0.75
        ];
        let bundle1 = [
            0u64,
            mov_r(2, 0),         // R2 = R0
            fadd32i(3, 2, 0.25), // R3 = R2 + 0.25 = 1.0
            exit,                // EXIT -> writes out_color0 = (R0, R1, R2, R3)
        ];

        for word in bundle0.into_iter().chain(bundle1) {
            code.extend_from_slice(&word.to_le_bytes());
        }
        code
    }

    #[test]
    fn backend_env_parsing_defaults_and_validates() {
        assert_eq!(XlateBackend::from_env_value(None), Ok(XlateBackend::Rust));
        assert_eq!(
            XlateBackend::from_env_value(Some("")),
            Ok(XlateBackend::Rust)
        );
        assert_eq!(
            XlateBackend::from_env_value(Some("csharp")),
            Ok(XlateBackend::CSharp)
        );
        assert_eq!(
            XlateBackend::from_env_value(Some("SHADOW")),
            Ok(XlateBackend::Shadow)
        );
        assert_eq!(
            XlateBackend::from_env_value(Some(" rust ")),
            Ok(XlateBackend::Rust)
        );
        assert!(matches!(
            XlateBackend::from_env_value(Some("bogus")),
            Err(XlateError::InvalidInput(_))
        ));
        assert_eq!(XlateBackend::CSharp.as_str(), "csharp");
        assert_eq!(XlateBackend::Shadow.as_str(), "shadow");
        assert_eq!(XlateBackend::Rust.as_str(), "rust");
    }

    #[test]
    fn fallback_env_parsing_matches_strict_flag() {
        assert!(!parse_fallback_env(None));
        assert!(!parse_fallback_env(Some("")));
        assert!(!parse_fallback_env(Some("0")));
        assert!(parse_fallback_env(Some("1")));
        assert!(parse_fallback_env(Some(" 1 ")));
    }

    #[test]
    fn translate_job_stub_returns_unimplemented_stage() {
        let res = translate_job(ShaderArchitecture::Maxwell);
        assert!(matches!(res, Err(XlateError::UnimplementedStage(_))));
        assert_eq!(has_ampere_mesh_gpl(), cfg!(feature = "ampere-mesh-gpl"));
    }

    #[test]
    fn vertical_slice_maxwell_mov_fadd_exit_passes_spirv_val() {
        let code = build_maxwell_ps_micro_shader();
        let job = XlateJob {
            key: "vertical_slice_ps".to_owned(),
            stage: "ps".to_owned(),
            ssbo_align: Some(16),
            debug: false,
            ..Default::default()
        };

        let out = match translate_job_in_memory(&code, &job) {
            Ok(o) => o,
            Err(e) => panic!("vertical slice translation failed: {e}"),
        };

        assert_eq!(out.spirv_words.first().copied(), Some(spv::SPV_MAGIC));
        assert_eq!(out.spirv_words.get(1).copied(), Some(spv::SPV_VERSION_1_3));
        assert!(out.notes.is_empty());
        assert_eq!(out.res_json["key"], "vertical_slice_ps");
        assert_eq!(out.res_json["stage"], "ps");
        assert_eq!(out.res_json["frag_out_map"], 0xf);
        assert_eq!(out.res_json["uses_frag_coord"], false);

        // Validate generated SPIR-V with spirv-val if available on the host.
        if let Ok(status) = Command::new("spirv-val").arg("--version").output() {
            if status.status.success() {
                let tmp = std::env::temp_dir().join("polar_xlate_vertical_slice_test.spv");
                let bytes: Vec<u8> = out
                    .spirv_words
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .collect();
                if std::fs::write(&tmp, &bytes).is_ok() {
                    let val = Command::new("spirv-val")
                        .arg("--target-env")
                        .arg("vulkan1.3")
                        .arg(&tmp)
                        .output();
                    let _ = std::fs::remove_file(&tmp);
                    match val {
                        Ok(o) => {
                            assert!(
                                o.status.success(),
                                "spirv-val failed: {}",
                                String::from_utf8_lossy(&o.stderr)
                            );
                        }
                        Err(e) => panic!("failed to invoke spirv-val: {e}"),
                    }
                }
            }
        }
    }

    #[test]
    fn xlate_scratch_clear_capped_shrinks_oversized_buffers() {
        let mut scratch = XlateScratch::new();
        let over_nodes = spv::runner::SCRATCH_MAX_IR_NODES + 2_048;
        let over_ops = spv::runner::SCRATCH_MAX_IR_OPERANDS + 2_048;
        let over_ast = spv::runner::SCRATCH_MAX_AST_NODES + 2_048;
        let over_spv = spv::runner::SCRATCH_MAX_SPV_INSTS + 2_048;

        for _ in 0..over_nodes {
            scratch.ir_arena.alloc_comment("c");
        }
        for _ in 0..over_ops {
            scratch.ir_arena.const_i32(1);
        }
        for _ in 0..over_ast {
            scratch.ast_arena.alloc_comment("a");
        }
        let _ = scratch.spv_module.type_void();
        for _ in 0..over_spv {
            let _ = scratch.spv_module.new_label();
        }

        let (ir_nodes_before, ir_ops_before) = scratch.ir_arena.capacities();
        assert!(ir_nodes_before > spv::runner::SCRATCH_MAX_IR_NODES);
        assert!(ir_ops_before > spv::runner::SCRATCH_MAX_IR_OPERANDS);
        assert!(scratch.ast_arena.capacity() > spv::runner::SCRATCH_MAX_AST_NODES);
        assert!(scratch.spv_module.insts_capacity() > spv::runner::SCRATCH_MAX_SPV_INSTS);

        scratch.clear_capped();

        let (ir_nodes_after, ir_ops_after) = scratch.ir_arena.capacities();
        assert_eq!(scratch.ir_arena.nodes_len(), 0);
        assert_eq!(scratch.ir_arena.operands_len(), 0);
        assert_eq!(scratch.ast_arena.len(), 0);
        assert!(ir_nodes_after <= spv::runner::SCRATCH_MAX_IR_NODES);
        assert!(ir_ops_after <= spv::runner::SCRATCH_MAX_IR_OPERANDS);
        assert!(scratch.ast_arena.capacity() <= spv::runner::SCRATCH_MAX_AST_NODES);
        assert!(scratch.spv_module.insts_capacity() <= spv::runner::SCRATCH_MAX_SPV_INSTS);
    }

    #[test]
    fn xlate_scratch_reused_across_20_shaders_matches_fresh() {
        let mut reused = XlateScratch::new();
        let base_code = build_maxwell_ps_micro_shader();

        // Always test 20 distinct synthetic job configurations so CI validates scratch isolation
        // even without an external corpus.
        for i in 0..20usize {
            let job = XlateJob {
                key: format!("scratch_test_{i:02}"),
                stage: "ps".to_owned(),
                ssbo_align: if i % 2 == 0 { Some(16) } else { None },
                debug: i % 3 == 0,
                ..Default::default()
            };
            let mut code = base_code.clone();
            // Vary the fragment output target mask across runs (RT0 subsets).
            let omap = ((i as u32) % 15) + 1;
            code[0x48..0x4c].copy_from_slice(&omap.to_le_bytes());

            let out_reused = translate_job_in_memory_with_scratch(&code, &job, &mut reused)
                .unwrap_or_else(|e| panic!("reused translation {i} failed: {e}"));
            let out_fresh = translate_job_in_memory(&code, &job)
                .unwrap_or_else(|e| panic!("fresh translation {i} failed: {e}"));
            assert_eq!(
                out_reused, out_fresh,
                "state leaked in XlateScratch on synthetic shader {i}"
            );
        }
    }
}
