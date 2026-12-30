// SPDX-License-Identifier: MIT
//! SPIR-V module builder, declarations, instruction emission, task/mesh entry generation,
//! and in-memory job orchestrator (port of `Spv.Generator`, `CodeGen/Spirv`, and `Program.cs`).

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

pub mod codegen;
pub mod ctx;
pub mod decl;
pub mod gen;
pub mod inst;
pub mod io_map;
pub mod mesh_entry;
pub mod runner;
pub mod structuring;
pub mod writer;

use polar_xlate_decoders::ShaderArchitecture;
use polar_xlate_ir::{XlateError, XlateResult};
use polar_xlate_opt::optimize_placeholder;
use serde_json::Value;

pub use codegen::{build_res_json, generate_vertical_slice};
pub use runner::XlateScratch;
pub use structuring::{
    make_straight_line_program, StructuredBlock, StructuredFunction, StructuredProgramSkeleton,
};
pub use writer::{SpvWriter, SPV_MAGIC, SPV_VERSION_1_3};

/// In-memory output produced by translating a single shader job.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct XlateOutput {
    /// Primary SPIR-V binary encoded as little-endian 32-bit words.
    pub spirv_words: Vec<u32>,
    /// Optional companion `.reader.spv` module when required by the shader job.
    pub reader_spirv_words: Option<Vec<u32>>,
    /// Diagnostic and metadata notes mirroring `res.json`'s `notes` list.
    pub notes: Vec<String>,
    /// Reflection metadata JSON matching `dmsh_xlate`'s `<key>.res.json`.
    pub res_json: Value,
}

/// Placeholder SPIR-V generation entrypoint (kept for legacy scaffold callers).
pub fn generate_placeholder(arch: ShaderArchitecture) -> XlateResult<XlateOutput> {
    let _ = optimize_placeholder(arch);
    Err(XlateError::UnimplementedStage(
        "SPIR-V code generator is not yet implemented".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xlate_output_default_is_empty() {
        let out = XlateOutput::default();
        assert!(out.spirv_words.is_empty());
        assert!(out.reader_spirv_words.is_none());
        assert!(out.notes.is_empty());
        assert!(matches!(
            generate_placeholder(ShaderArchitecture::Maxwell),
            Err(XlateError::UnimplementedStage(_))
        ));
    }

    #[test]
    fn spv_writer_emits_valid_header_and_string_words() {
        let mut w = SpvWriter::default();
        w.add_capability(writer::cap::SHADER);
        w.set_memory_model(
            writer::model::ADDRESSING_LOGICAL,
            writer::model::MEMORY_GLSL450,
        );
        let ty_void = w.type_void();
        let ty_fn = w.type_function(ty_void, &[]);
        let fn_id = w.begin_function(ty_void, ty_fn);
        w.add_entry_point(writer::exec_model::FRAGMENT, fn_id, "main", &[]);
        w.add_execution_mode(fn_id, writer::exec_mode::ORIGIN_UPPER_LEFT, &[]);
        let _lbl = w.emit_label();
        w.emit_return();
        w.end_function();

        let words = w.finish();
        assert_eq!(words[0], SPV_MAGIC);
        assert_eq!(words[1], SPV_VERSION_1_3);
        assert!(words[3] > fn_id);
        assert_eq!(words[4], 0);
    }
}
