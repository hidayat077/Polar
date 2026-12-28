//! Polar AArch64 NSO/NRO binary rewriter and code-analysis crate (Phase 5 — WU-5A).
//!
//! Modules:
//! - [`accel`]: Pure-Rust absorption of `dm/tools/patchnso_accel.c`
//! - [`asm`]: AArch64 instruction encoders (`dm/tools/nso_asm.py`)
//! - [`capstone`]: Safe RAII Capstone 5 AArch64 disassembler (`capstone-sys`, zero-alloc scan loops)
//! - [`code`]: `.eh_frame_hdr`/FDE/LSDA, text data-blocks, `out_store`, `sead` scanner (`dm/tools/nso_code.py`)
//! - [`fnmap`]: Cross-build masked function/global mapper (`dm/tools/nso_fnmap.py`)
//! - [`exefs_patch`]: IPS/IPS32/`.pchtxt` ExeFS code patch loader & applier (`dm/tools/exefs_patch.py`)
//! - [`loader_census`]: Dynamic proc-loader slot & call-site census (`dm/tools/loader_census.py`)
//! - [`match_ir`]: Conservative unwind-function fingerprinting & anchor matcher (`dm/tools/nso_match.py`)
//! - [`jump_solver`]: Relational dataflow jump-table solver (`dm/tools/jump_solver.py`)
//! - [`patch_nso`]: Core NSO/NRO rewriter (`dm/tools/patch_nso.py`)

#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]

pub mod accel;
pub mod asm;
pub mod capstone;
pub mod code;
pub mod exefs_patch;
pub mod fnmap;
pub mod jump_solver;
pub mod loader_census;
pub mod match_ir;
pub mod patch_nso;
