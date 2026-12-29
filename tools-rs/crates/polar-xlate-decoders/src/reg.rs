// SPDX-License-Identifier: MIT
//! Register re-exports and core Maxwell bitfield decoder aliases used by the CFG walker.
//!
//! All 292 Maxwell instruction decoders and 78 enums live in [`crate::inst_decoders`].

pub use polar_xlate_ir::{register_consts, Register, RegisterType};

pub use crate::inst_decoders::{
    Ccc, InstAld, InstAst, InstBrx, InstConditional, InstImnmxI, InstIpa, InstLdc, InstS2r,
    InstShlI, SReg,
};
