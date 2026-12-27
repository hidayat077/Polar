//! Core runtime primitives shared across Polar Rust tools (`polar-cli` and
//! `polar-android-jni`).

#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]

pub mod cancel;
pub mod env;
pub mod error;
pub mod log;

pub use cancel::CancelToken;
pub use env::EnvOverlay;
pub use error::{
    PolarError, Result, EXIT_ERR, EXIT_INTERRUPTED, EXIT_OK, EXIT_SAMPLE_DIFF, EXIT_SAMPLE_STOPPED,
};
pub use log::LogSink;
