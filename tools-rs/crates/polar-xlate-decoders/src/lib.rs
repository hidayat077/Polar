// SPDX-License-Identifier: MIT
//! Maxwell (SM50/SM53) and Ampere (SM86 / NVN2) instruction decoders and CFG walkers.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

use polar_xlate_ir::{XlateError, XlateResult};

/// Guest NVIDIA shader instruction set architecture supported by the decoders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShaderArchitecture {
    /// Switch 1 Maxwell (64-bit instruction words, 0x50-byte SPH).
    Maxwell,
    /// Switch 2 Ampere SM86 / NVN2 (128-bit instruction words, 0x80-byte SPH).
    AmpereSm86,
}

/// Placeholder entrypoint for decoding a shader program into basic blocks (implemented in WU-7.2).
pub fn decode_placeholder(arch: ShaderArchitecture) -> XlateResult<()> {
    Err(XlateError::UnimplementedStage(format!(
        "decoder for {arch:?} is not yet implemented"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_reports_unimplemented_stage() {
        let err = decode_placeholder(ShaderArchitecture::Maxwell);
        assert!(matches!(err, Err(XlateError::UnimplementedStage(_))));
        let err = decode_placeholder(ShaderArchitecture::AmpereSm86);
        assert!(matches!(err, Err(XlateError::UnimplementedStage(_))));
    }
}
