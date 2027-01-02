// SPDX-License-Identifier: MIT
//! Full Vulkan 1.3 + `SPV_EXT_mesh_shader` SPIR-V binary module builder
//! (ported 1:1 from `Spv.Generator/`).

pub mod legacy;
pub mod module;
pub mod ops;
pub mod spec;

#[cfg(test)]
mod tests;

pub use legacy::*;
pub use module::{InstHandle, ModuleBuilder, SpvId, SpvInst, SpvOperand};
pub use spec::{
    AddressingModel, BuiltIn, Capability, Decoration, Dim, ExecutionMode, ExecutionModel,
    FunctionControlMask, GlslStd450Op, GroupOperation, ImageFormat, ImageOperandsMask,
    LoopControlMask, MemoryAccessMask, MemoryModel, MemorySemanticsMask, Op, Scope,
    SelectionControlMask, StorageClass, SPV_VERSION_1_4, SPV_VERSION_1_5,
};
