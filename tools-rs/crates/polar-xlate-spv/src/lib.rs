// SPDX-License-Identifier: MIT
//! SPIR-V module builder, declarations, instruction emission, task/mesh entry generation,
//! and in-memory job orchestrator (port of `Spv.Generator`, `CodeGen/Spirv`, and `Program.cs`).

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

use polar_xlate_decoders::ShaderArchitecture;
use polar_xlate_ir::{XlateError, XlateResult};
use polar_xlate_opt::optimize_placeholder;

/// In-memory output produced by translating a single shader job.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct XlateOutput {
    /// Primary SPIR-V binary encoded as little-endian 32-bit words.
    pub spirv_words: Vec<u32>,
    /// Optional companion `.reader.spv` module when required by the shader job.
    pub reader_spirv_words: Option<Vec<u32>>,
    /// Diagnostic and metadata notes mirroring `res.json`'s `notes` list.
    pub notes: Vec<String>,
}

/// Placeholder SPIR-V generation entrypoint (implemented in WU-7.3.4 and WU-7.8).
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
}
