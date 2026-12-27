//! Game engine archive and container parsers for Polar (`WU-2.1`, `WU-2.2`, `WU-2.3`).

#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]

pub mod boot_nro;
pub mod cpk;
pub mod cra;
pub mod forge;
pub mod frostbite;
pub mod kit;
pub mod lspk;
pub mod oodle_bridge;
pub mod smash_arc;
pub mod ttdat;
pub mod ue_ondevice;
pub mod uepak;
pub mod unityfs;
pub mod vbf;
pub mod vfs3;
