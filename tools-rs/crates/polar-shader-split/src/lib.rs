//! Core shader extraction scanner, record formats, `skey` hashing, and NRO collection
//! for Polar (`WU-2.4`, port of `dm/gfx/tools/shader_split.py` core & `dm/tools/nro_collect.py`).

#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]

pub mod formats;
pub mod key;
pub mod nro_collect;
pub mod scanner;
