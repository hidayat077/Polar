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
pub use polar_xlate_ir::{BlockId, FuncId, NodeId, OperandId, XlateError, XlateResult, NONE};
pub use polar_xlate_spv::XlateOutput;

/// Environment switch selecting which shader translator backend `polar-vk-build` uses
/// (`csharp`, `shadow`, or `rust`).
pub const ENV_XLATE_BACKEND: &str = "DMSH_VK_XLATE_BACKEND";

/// Environment switch (`1`) allowing `polar-vk-build` to fall back to the C# translator when
/// `polar-xlate` returns [`XlateError::UnsupportedOpcode`] or [`XlateError::UnimplementedStage`].
pub const ENV_XLATE_FALLBACK: &str = "DMSH_VK_XLATE_FALLBACK";

/// Runtime translator backend selected by [`ENV_XLATE_BACKEND`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum XlateBackend {
    /// Production C# translator (`libdmsh_xlate.so` / `dmsh_xlate`). Default during Stages 7.0–7.9.
    #[default]
    CSharp,
    /// Run both C# and Rust translators on each shader, compare outputs, and keep the C# result.
    Shadow,
    /// Run pure-Rust `polar-xlate` in-memory without `libdmsh_xlate.so`.
    Rust,
}

impl XlateBackend {
    /// Parse a `DMSH_VK_XLATE_BACKEND` value (case-insensitive). Empty/unset defaults to `CSharp`.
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

/// Placeholder in-memory shader translation entrypoint (implemented in WU-7.3.4 and WU-7.8.5).
pub fn translate_job(arch: ShaderArchitecture) -> XlateResult<XlateOutput> {
    #[cfg(feature = "ampere-mesh-gpl")]
    let _mesh_dispatcher = mesh_gpl::AmpereMeshEmitter::new();

    spv::generate_placeholder(arch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_env_parsing_defaults_and_validates() {
        assert_eq!(XlateBackend::from_env_value(None), Ok(XlateBackend::CSharp));
        assert_eq!(
            XlateBackend::from_env_value(Some("")),
            Ok(XlateBackend::CSharp)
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
}
