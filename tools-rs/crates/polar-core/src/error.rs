//! Polar exit codes and structured error type.

use std::fmt;
use std::io;

/// Tool succeeded.
pub const EXIT_OK: i32 = 0;

/// General tool failure.
pub const EXIT_ERR: i32 = 1;

/// `shader_sample` detected differences (not accepted).
pub const EXIT_SAMPLE_DIFF: i32 = 10;

/// `shader_sample` stopped before reaching a verdict.
pub const EXIT_SAMPLE_STOPPED: i32 = 12;

/// Tool was cancelled via interrupt (`128 + SIGINT`, matches `PackEngine.INTERRUPTED`).
pub const EXIT_INTERRUPTED: i32 = 130;

/// Convenient result alias for Polar core operations.
pub type Result<T> = std::result::Result<T, PolarError>;

/// Structured error returned by Polar Rust tools.
#[derive(Debug)]
pub enum PolarError {
    /// Operation was cancelled cooperatively (`EXIT_INTERRUPTED`).
    Interrupted,
    /// Underlying I/O error with context.
    Io { context: String, source: io::Error },
    /// Invalid CLI arguments, environment value, or input contract violation.
    InvalidInput(String),
    /// Requested functionality is not yet implemented or not enabled.
    Unsupported(String),
    /// Explicit exit code with an optional diagnostic message.
    Exit { code: i32, message: Option<String> },
}

impl PolarError {
    /// Wrap an `io::Error` with contextual information.
    pub fn io(context: impl Into<String>, source: io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    /// Map this error to the Polar process / JNI exit code contract.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Interrupted => EXIT_INTERRUPTED,
            Self::Io { .. } | Self::InvalidInput(_) | Self::Unsupported(_) => EXIT_ERR,
            Self::Exit { code, .. } => *code,
        }
    }

    /// Return `true` when this error represents a cooperative interruption.
    pub fn is_interrupted(&self) -> bool {
        matches!(self, Self::Interrupted)
            || matches!(
                self,
                Self::Exit {
                    code: EXIT_INTERRUPTED,
                    ..
                }
            )
    }
}

impl fmt::Display for PolarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Interrupted => write!(f, "[dm_pack] interrupted"),
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::InvalidInput(msg) | Self::Unsupported(msg) => write!(f, "{msg}"),
            Self::Exit {
                code,
                message: Some(msg),
            } => write!(f, "{msg} (exit {code})"),
            Self::Exit {
                code,
                message: None,
            } => write!(f, "exit {code}"),
        }
    }
}

impl std::error::Error for PolarError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_match_polar_contract() {
        assert_eq!(EXIT_OK, 0);
        assert_eq!(EXIT_ERR, 1);
        assert_eq!(EXIT_SAMPLE_DIFF, 10);
        assert_eq!(EXIT_SAMPLE_STOPPED, 12);
        assert_eq!(EXIT_INTERRUPTED, 130);
    }

    #[test]
    fn error_exit_code_mapping() {
        assert_eq!(PolarError::Interrupted.exit_code(), EXIT_INTERRUPTED);
        assert!(PolarError::Interrupted.is_interrupted());

        let io_err = PolarError::io(
            "opening log",
            io::Error::new(io::ErrorKind::NotFound, "missing"),
        );
        assert_eq!(io_err.exit_code(), EXIT_ERR);
        assert!(!io_err.is_interrupted());
        assert!(io_err.to_string().contains("opening log"));

        let diff_err = PolarError::Exit {
            code: EXIT_SAMPLE_DIFF,
            message: Some("sample mismatch".to_owned()),
        };
        assert_eq!(diff_err.exit_code(), EXIT_SAMPLE_DIFF);
        assert!(!diff_err.is_interrupted());
    }
}
