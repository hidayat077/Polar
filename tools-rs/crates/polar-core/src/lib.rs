//! Core runtime primitives and Phase 1 bring-up parsers shared across Polar Rust
//! tools (`polar-cli` and `polar-android-jni`).

#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]

pub mod cancel;
pub mod cnmt;
pub mod env;
pub mod error;
pub mod game;
pub mod issue_digest;
pub mod log;
pub mod nacp;
pub mod nso;
pub mod nso_syms;
pub mod nsp;
pub mod nup;
pub mod nup_meta;
pub mod pack_dump;
pub mod profile_guess;
pub mod romfs;
pub mod romfs_image;
pub mod settings;

pub use cancel::CancelToken;
pub use env::EnvOverlay;
pub use error::{
    PolarError, Result, EXIT_ERR, EXIT_INTERRUPTED, EXIT_OK, EXIT_SAMPLE_DIFF, EXIT_SAMPLE_STOPPED,
};
pub use log::LogSink;
