// SPDX-License-Identifier: MIT
//! Core IR, dense arena handles, CFG/SSA types, structured AST, GPU accessor traits,
//! and shader header definitions for the pure-Rust Maxwell/Ampere-to-SPIR-V translator.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

use std::fmt;

/// Sentinel value representing an absent handle in dense arena storage.
pub const NONE: u32 = u32::MAX;

macro_rules! define_arena_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub u32);

        impl $name {
            /// Sentinel representing no entry.
            pub const NONE: Self = Self(NONE);

            /// Create a handle from a zero-based arena index.
            #[inline]
            pub const fn from_index(index: usize) -> Option<Self> {
                if index < (NONE as usize) {
                    Some(Self(index as u32))
                } else {
                    None
                }
            }

            /// Return `true` when this handle is the [`NONE`] sentinel.
            #[inline]
            pub const fn is_none(self) -> bool {
                self.0 == NONE
            }

            /// Return `true` when this handle points to a valid arena slot.
            #[inline]
            pub const fn is_some(self) -> bool {
                self.0 != NONE
            }

            /// Convert to a `usize` slice index when non-sentinel.
            #[inline]
            pub const fn index(self) -> Option<usize> {
                if self.0 == NONE {
                    None
                } else {
                    Some(self.0 as usize)
                }
            }
        }

        impl Default for $name {
            #[inline]
            fn default() -> Self {
                Self::NONE
            }
        }
    };
}

define_arena_id!(
    /// Dense arena index for an IR operation or AST node.
    NodeId
);
define_arena_id!(
    /// Dense arena index for an IR operand.
    OperandId
);
define_arena_id!(
    /// Dense arena index for a basic block.
    BlockId
);
define_arena_id!(
    /// Dense arena index for a decoded or IR function.
    FuncId
);

/// Error type returned by the `polar-xlate*` shader translation pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XlateError {
    /// Encountered a guest instruction opcode that is not supported yet.
    UnsupportedOpcode(String),
    /// Requested a shader stage or pipeline phase that is not implemented yet.
    UnimplementedStage(String),
    /// Malformed or truncated Maxwell/Ampere shader program header.
    InvalidHeader(String),
    /// Invalid translator configuration or input parameters.
    InvalidInput(String),
    /// Unexpected internal invariant violation.
    Internal(String),
}

impl XlateError {
    /// Return `true` when `DMSH_VK_XLATE_FALLBACK=1` is permitted to fall back to the
    /// C# translator for this error during bring-up.
    #[inline]
    pub const fn is_fallback_eligible(&self) -> bool {
        matches!(
            self,
            Self::UnsupportedOpcode(_) | Self::UnimplementedStage(_)
        )
    }
}

impl fmt::Display for XlateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedOpcode(msg) => write!(f, "unsupported opcode: {msg}"),
            Self::UnimplementedStage(msg) => write!(f, "unimplemented stage: {msg}"),
            Self::InvalidHeader(msg) => write!(f, "invalid shader header: {msg}"),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::Internal(msg) => write!(f, "internal translator error: {msg}"),
        }
    }
}

impl std::error::Error for XlateError {}

/// Convenience result alias for `polar-xlate*` crates.
pub type XlateResult<T> = Result<T, XlateError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arena_handles_preserve_none_sentinel() {
        assert!(NodeId::NONE.is_none());
        assert!(!NodeId::NONE.is_some());
        assert_eq!(NodeId::NONE.index(), None);
        assert_eq!(NodeId::default(), NodeId::NONE);

        assert_eq!(OperandId::from_index(0), Some(OperandId(0)));
        assert_eq!(BlockId::from_index(42), Some(BlockId(42)));
        assert_eq!(FuncId::from_index(NONE as usize), None);

        let id = NodeId(7);
        assert!(id.is_some());
        assert_eq!(id.index(), Some(7));
    }

    #[test]
    fn fallback_eligibility_matches_bringup_policy() {
        assert!(XlateError::UnsupportedOpcode("0x0".to_owned()).is_fallback_eligible());
        assert!(XlateError::UnimplementedStage("mesh".to_owned()).is_fallback_eligible());
        assert!(!XlateError::InvalidHeader("bad sph".to_owned()).is_fallback_eligible());
        assert!(!XlateError::InvalidInput("bad arg".to_owned()).is_fallback_eligible());
        assert!(!XlateError::Internal("bug".to_owned()).is_fallback_eligible());
    }
}
