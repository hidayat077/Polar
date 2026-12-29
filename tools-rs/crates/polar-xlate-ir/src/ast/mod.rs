// SPDX-License-Identifier: MIT
//! Structured IR (AST) data structures, dense arena, block visitor, instruction/operand
//! type metadata, and SSA phi elimination.
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/StructuredIr/`:
//! - `IAstNode.cs`, `AstNode.cs`, `AstBlockType.cs`, `AstBlock.cs`
//! - `AstBlockVisitor.cs`, `AstAssignment.cs`, `AstComment.cs`, `AstHelper.cs`
//! - `AstOperand.cs`, `AstOperation.cs`, `AstTextureOperation.cs`
//! - `GotoStatement.cs`, `HelperFunctionsMask.cs`, `InstructionInfo.cs`, `OperandInfo.cs`
//! - `PhiFunctions.cs`, `StructuredFunction.cs`, `StructuredProgramInfo.cs`
//!
//! Resource/property definitions (`BufferLayout`, `BufferDefinition`, `MemoryDefinition`,
//! `TextureDefinition`, `IoDefinition`, `SharedSpillInfo`, `MeshShaderInfo`, `ShaderProperties`)
//! live in [`crate::properties`].

pub mod arena;
pub mod inst_info;
pub mod phi;
pub mod visitor;

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, Not};

use crate::flags::{AggregateType, SamplerType};
use crate::ir::{Instruction, OperandType, StorageKind, TextureFlags};
use crate::properties::IoDefinition;
use crate::types::{SetBindingPair, TextureFormat};
use crate::AstNodeId;

pub use arena::AstArena;
pub use inst_info::{InstructionInfo, OperandInfo};
pub use phi::phi_remove;
pub use visitor::{AstBlockEvent, AstBlockVisitor};

/// Control-flow kind of a structured AST block (`AstBlockType.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum AstBlockType {
    DoWhile = 0,
    If = 1,
    Else = 2,
    ElseIf = 3,
    Main = 4,
    While = 5,
}

/// Payload for an [`AstNodeKind::Block`] node (`AstBlock.cs`).
///
/// Child AST nodes are linked intrusively via `head` and `tail` handles into [`AstArena`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AstBlockData {
    pub ty: AstBlockType,
    pub condition: AstNodeId,
    pub head: AstNodeId,
    pub tail: AstNodeId,
    pub len: usize,
}

impl AstBlockData {
    #[inline]
    pub const fn new(ty: AstBlockType, condition: AstNodeId) -> Self {
        Self {
            ty,
            condition,
            head: AstNodeId::NONE,
            tail: AstNodeId::NONE,
            len: 0,
        }
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Payload for an [`AstNodeKind::Assignment`] node (`AstAssignment.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AstAssignmentData {
    pub destination: AstNodeId,
    pub source: AstNodeId,
}

/// Payload for an [`AstNodeKind::Operand`] node (`AstOperand.cs`).
///
/// Uses [`BTreeSet`] for `defs` and `uses` so iteration order is strictly deterministic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AstOperandData {
    pub defs: BTreeSet<AstNodeId>,
    pub uses: BTreeSet<AstNodeId>,
    pub ty: OperandType,
    pub var_type: AggregateType,
    pub value: i32,
}

impl AstOperandData {
    #[inline]
    pub fn new(ty: OperandType, value: i32) -> Self {
        Self {
            defs: BTreeSet::new(),
            uses: BTreeSet::new(),
            ty,
            var_type: AggregateType::S32,
            value,
        }
    }

    #[inline]
    pub fn with_var_type(ty: OperandType, var_type: AggregateType, value: i32) -> Self {
        Self {
            defs: BTreeSet::new(),
            uses: BTreeSet::new(),
            ty,
            var_type,
            value,
        }
    }
}

/// Texture/image metadata attached to an [`AstOperationData`] (`AstTextureOperation.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AstTextureOpData {
    pub ty: SamplerType,
    pub format: TextureFormat,
    pub flags: TextureFlags,
    pub set: i32,
    pub binding: i32,
    pub sampler_set: i32,
    pub sampler_binding: i32,
}

impl AstTextureOpData {
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub const fn new(
        ty: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        set: i32,
        binding: i32,
        sampler_set: i32,
        sampler_binding: i32,
    ) -> Self {
        Self {
            ty,
            format,
            flags,
            set,
            binding,
            sampler_set,
            sampler_binding,
        }
    }

    #[inline]
    pub const fn is_separate(&self) -> bool {
        self.sampler_binding >= 0
    }

    #[inline]
    pub const fn texture_set_and_binding(&self) -> SetBindingPair {
        SetBindingPair::new(self.set, self.binding)
    }

    #[inline]
    pub const fn sampler_set_and_binding(&self) -> SetBindingPair {
        SetBindingPair::new(self.sampler_set, self.sampler_binding)
    }
}

/// Payload for an [`AstNodeKind::Operation`] node (`AstOperation.cs` + `AstTextureOperation.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AstOperationData {
    pub inst: Instruction,
    pub storage_kind: StorageKind,
    pub force_precise: bool,
    pub index: i32,
    pub sources: Vec<AstNodeId>,
    /// Number of leading entries in `sources` that are input uses; remaining entries
    /// (for multi-output calls) are destination defs.
    pub in_sources_count: usize,
    /// Present when this operation is an `AstTextureOperation`.
    pub texture: Option<AstTextureOpData>,
}

impl AstOperationData {
    #[inline]
    pub fn sources_count(&self) -> usize {
        self.sources.len()
    }

    #[inline]
    pub fn get_source(&self, index: usize) -> Option<AstNodeId> {
        self.sources.get(index).copied()
    }

    /// Compute the vector type corresponding to the bitmask stored in `self.index`
    /// (`AstOperation.GetVectorType`).
    #[inline]
    pub fn get_vector_type(&self, scalar_type: AggregateType) -> AggregateType {
        let components_count = (self.index as u32).count_ones();
        match components_count {
            2 => scalar_type | AggregateType::VECTOR2,
            3 => scalar_type | AggregateType::VECTOR3,
            4 => scalar_type | AggregateType::VECTOR4,
            _ => scalar_type,
        }
    }
}

/// Discriminated payload for a node stored in [`AstArena`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AstNodeKind {
    Block(AstBlockData),
    Assignment(AstAssignmentData),
    Comment(String),
    Operand(AstOperandData),
    Operation(AstOperationData),
}

/// Intrusive doubly-linked slot in [`AstArena`] (`IAstNode.cs` / `AstNode.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AstNodeSlot {
    pub parent: AstNodeId,
    pub prev: AstNodeId,
    pub next: AstNodeId,
    pub kind: AstNodeKind,
}

/// Goto / label pair tracked during CFG structuring (`GotoStatement.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GotoStatement {
    /// Handle to the `AstOperation` branch node (`Instruction::BRANCH*`).
    pub goto_op: AstNodeId,
    /// Handle to the `AstAssignment` label reset node (`flag = false`).
    pub label: AstNodeId,
    pub is_loop: bool,
}

impl GotoStatement {
    #[inline]
    pub const fn new(goto_op: AstNodeId, label: AstNodeId, is_loop: bool) -> Self {
        Self {
            goto_op,
            label,
            is_loop,
        }
    }

    /// Condition variable (`Label.Destination`).
    #[inline]
    pub fn condition(&self, arena: &AstArena) -> AstNodeId {
        arena
            .assignment(self.label)
            .map_or(AstNodeId::NONE, |a| a.destination)
    }

    /// Return `true` when the branch is unconditional (`Goto.Inst == Instruction.Branch`).
    #[inline]
    pub fn is_unconditional(&self, arena: &AstArena) -> bool {
        arena
            .operation(self.goto_op)
            .is_some_and(|op| op.inst == Instruction::BRANCH)
    }
}

/// Bitmask of auxiliary helper functions required by the structured shader (`HelperFunctionsMask.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct HelperFunctionsMask(pub u32);

impl HelperFunctionsMask {
    pub const NONE: Self = Self(0);
    pub const MULTIPLY_HIGH_S32: Self = Self(1 << 2);
    pub const MULTIPLY_HIGH_U32: Self = Self(1 << 3);
    pub const SWIZZLE_ADD: Self = Self(1 << 10);
    pub const FSI: Self = Self(1 << 11);

    #[inline]
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    #[inline]
    pub const fn bits(self) -> u32 {
        self.0
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }
}

impl Default for HelperFunctionsMask {
    #[inline]
    fn default() -> Self {
        Self::NONE
    }
}

impl BitOr for HelperFunctionsMask {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for HelperFunctionsMask {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for HelperFunctionsMask {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for HelperFunctionsMask {
    #[inline]
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

impl Not for HelperFunctionsMask {
    type Output = Self;
    #[inline]
    fn not(self) -> Self {
        Self(!self.0)
    }
}

/// Structured AST representation of a single shader function (`StructuredFunction.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuredFunction {
    pub main_block: AstNodeId,
    pub name: String,
    pub return_type: AggregateType,
    pub in_arguments: Vec<AggregateType>,
    pub out_arguments: Vec<AggregateType>,
    /// Local variable operands declared in this function (deterministic `BTreeSet`).
    pub locals: BTreeSet<AstNodeId>,
}

impl StructuredFunction {
    pub fn new(
        main_block: AstNodeId,
        name: impl Into<String>,
        return_type: AggregateType,
        in_arguments: Vec<AggregateType>,
        out_arguments: Vec<AggregateType>,
    ) -> Self {
        Self {
            main_block,
            name: name.into(),
            return_type,
            in_arguments,
            out_arguments,
            locals: BTreeSet::new(),
        }
    }

    /// Look up the type of positional argument `index` (in-arguments followed by out-arguments).
    #[inline]
    pub fn get_argument_type(&self, index: usize) -> Option<AggregateType> {
        if index < self.in_arguments.len() {
            self.in_arguments.get(index).copied()
        } else {
            self.out_arguments
                .get(index - self.in_arguments.len())
                .copied()
        }
    }
}

/// Complete structured shader program produced by CFG structuring (`StructuredProgramInfo.cs`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StructuredProgramInfo {
    pub arena: AstArena,
    pub functions: Vec<StructuredFunction>,
    /// Stage input/output variable definitions referenced by the program (deterministic `BTreeSet`).
    pub io_definitions: BTreeSet<IoDefinition>,
    pub helper_functions_mask: HelperFunctionsMask,
}

impl StructuredProgramInfo {
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }
}
