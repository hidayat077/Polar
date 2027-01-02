//! Polar AArch64/ARM32 NSO/NRO binary rewriter and code-analysis crate (Phase 5 — WU-5A/5B).
//!
//! Modules:
//! - [`accel`]: Pure-Rust absorption of `dm/tools/patchnso_accel.c`
//! - [`arm32`]: ARM32/Thumb AOT helpers (`arm32_asm.py`, `arm32_thumb.py`, `libarm32_xlate.so` FFI)
//! - [`asm`]: AArch64 instruction encoders (`dm/tools/nso_asm.py`)
//! - [`capstone`]: Safe RAII Capstone 5 AArch64/Thumb disassembler (`capstone-sys`)
//! - [`code`]: `.eh_frame_hdr`/FDE/LSDA, text data-blocks, `out_store`, `sead` scanner (`dm/tools/nso_code.py`)
//! - [`engine`]: Engine detectors (`ue_*`, `unity_*`, `monolith_*`, `re_engine_region`, `snowdrop_pools`) and `engine_patches`
//! - [`exefs_patch`]: IPS/IPS32/`.pchtxt` ExeFS code patch loader & applier (`dm/tools/exefs_patch.py`)
//! - [`fnmap`]: Cross-build masked function/global mapper (`dm/tools/nso_fnmap.py`)
//! - [`fps_target`]: Target frame-rate detectors (`dm/tools/fps_target.py`)
//! - [`jump_solver`]: Relational dataflow jump-table solver (`dm/tools/jump_solver.py`)
//! - [`loader_census`]: Dynamic proc-loader slot & call-site census (`dm/tools/loader_census.py`)
//! - [`match_ir`]: Conservative unwind-function fingerprinting & anchor matcher (`dm/tools/nso_match.py`)
//! - [`nvn_slots_got`]: GOT-based NVN proc-loader slot & use surface (`dm/tools/nvn_slots_got.py`)
//! - [`patch_nso`]: Core NSO/NRO rewriter + `DefaultPatchHooks` (`dm/tools/patch_nso.py`)
//! - [`scene_res`]: BYML/SARC/zstd scene resolution overlay generator (`dm/tools/scene_res.py`)
//! - [`sdk_patches`]: SDK-wide `CUTS` and structural `MATCH_CUTS['sdk']` (`dm/tools/sdk_patches.py`)

#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]

pub mod accel;
pub mod arm32;
pub mod asm;
pub mod capstone;
pub mod code;
pub mod engine;
pub mod exefs_patch;
pub mod fnmap;
pub mod fps_target;
pub mod game_patches;
pub mod jump_solver;
pub mod loader_census;
pub mod match_ir;
pub mod nvn_slots_got;
pub mod pack_android;
pub mod patch_nso;
pub mod scene_res;
pub mod sdk_patches;
