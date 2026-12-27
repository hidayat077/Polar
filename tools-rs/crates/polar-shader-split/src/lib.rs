//! Shader extraction scanner, archive job planners, deterministic parallel pipeline,
//! resumable `ScanCache`, targeted split, and NRO collection for Polar
//! (`WU-2.4` + `WU-2.5`, port of `dm/gfx/tools/shader_split.py` & `dm/tools/nro_collect.py`).

#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]

pub mod formats;
pub mod jobs;
pub mod key;
pub mod nro_collect;
pub mod pipeline;
pub mod resume;
pub mod scanner;
pub mod targeted;
pub mod writer;
