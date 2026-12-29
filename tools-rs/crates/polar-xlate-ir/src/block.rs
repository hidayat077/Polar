// SPDX-License-Identifier: MIT
//! Basic block representation backed by intrusive doubly-linked lists in [`crate::arena::IrArena`]
//! (ported 1:1 from `IntermediateRepresentation/BasicBlock.cs`).

use std::collections::BTreeSet;

use crate::{BlockId, NodeId};

/// Basic block inside a function CFG (`BasicBlock.cs`).
///
/// Operations and phi nodes are linked intrusively via `head` and `tail` handles into
/// [`crate::arena::IrArena`], allowing O(1) insertion/unlinking and safe mutation while iterating.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BasicBlock {
    pub index: i32,
    pub head: NodeId,
    pub tail: NodeId,
    pub len: usize,
    pub next: BlockId,
    pub branch: BlockId,
    pub predecessors: Vec<BlockId>,
    /// Deterministic dominance frontier set (`BTreeSet` instead of C# `HashSet`).
    pub dominance_frontiers: BTreeSet<BlockId>,
    pub immediate_dominator: BlockId,
}

impl BasicBlock {
    #[inline]
    pub fn new(index: i32) -> Self {
        Self {
            index,
            head: NodeId::NONE,
            tail: NodeId::NONE,
            len: 0,
            next: BlockId::NONE,
            branch: BlockId::NONE,
            predecessors: Vec::new(),
            dominance_frontiers: BTreeSet::new(),
            immediate_dominator: BlockId::NONE,
        }
    }

    /// Return `true` when this block has an explicit branch target (`BasicBlock.HasBranch`).
    #[inline]
    pub const fn has_branch(&self) -> bool {
        self.branch.is_some()
    }

    /// Return `true` when this block is the entry block (`index == 0`) or has predecessors
    /// (`BasicBlock.Reachable`).
    #[inline]
    pub fn reachable(&self) -> bool {
        self.index == 0 || !self.predecessors.is_empty()
    }

    /// Return `true` when the block has no linked operations or phi nodes.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}
