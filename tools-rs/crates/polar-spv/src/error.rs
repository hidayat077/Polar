//! Error type for SPIR-V parsing, reflection, and rewriting.

use std::fmt;

use polar_core::PolarError;

/// Result alias for `polar-spv` operations.
pub type SpvResult<T> = std::result::Result<T, SpvError>;

/// Structured error produced while parsing or rewriting a SPIR-V module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpvError {
    /// Input bytes are too short, not 4-byte aligned, have a bad magic, or have a truncated instruction.
    Malformed(String),
    /// A rewrite or reflection rule encountered an unsupported SPIR-V shape (`ValueError` in Python).
    InvalidShape(String),
}

impl fmt::Display for SpvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(msg) | Self::InvalidShape(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for SpvError {}

impl From<SpvError> for PolarError {
    fn from(err: SpvError) -> Self {
        PolarError::InvalidInput(err.to_string())
    }
}
