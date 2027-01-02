// SPDX-License-Identifier: MIT
//! Depth-first structured AST block visitor (`StructuredIr/AstBlockVisitor.cs`).

use crate::AstNodeId;

use super::{AstArena, AstBlockType};

/// Event produced by [`AstBlockVisitor::next_event`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AstBlockEvent {
    /// Entered a child [`AstBlockType`] block (`AstBlockVisitor.BlockEntered`).
    BlockEntered(AstNodeId),
    /// Visited a non-block AST node inside `block`.
    Node { block: AstNodeId, node: AstNodeId },
    /// Left a non-`Main` block after visiting all its children (`AstBlockVisitor.BlockLeft`).
    BlockLeft(AstNodeId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VisitorPhase {
    Advance,
    Unwind,
}

/// Stateful depth-first visitor over an [`AstArena`] block tree (`AstBlockVisitor.cs`).
///
/// Mirrors C#'s `AstBlockVisitor.Visit()` semantics:
/// - Does not borrow [`AstArena`] across steps, so callers (such as `AstOptimizer`) may mutate
///   the arena and remove the currently yielded node without invalidating iteration.
/// - Reads `next` *before* yielding [`AstBlockEvent::Node`], matching C# `IAstNode next = Next(node); yield return node;`.
#[derive(Debug, Clone)]
pub struct AstBlockVisitor {
    block: AstNodeId,
    cursor: AstNodeId,
    phase: VisitorPhase,
}

impl AstBlockVisitor {
    /// Construct a visitor rooted at `main_block` (`AstBlockVisitor(AstBlock mainBlock)`).
    #[inline]
    pub fn new(arena: &AstArena, main_block: AstNodeId) -> Self {
        let cursor = arena.block_first(main_block);
        let phase = if cursor.is_some() {
            VisitorPhase::Advance
        } else {
            VisitorPhase::Unwind
        };
        Self {
            block: main_block,
            cursor,
            phase,
        }
    }

    /// Current active block (`AstBlockVisitor.Block`).
    #[inline]
    pub const fn block(&self) -> AstNodeId {
        self.block
    }

    /// Advance one step, returning the next enter/node/leave event or `None` when finished.
    pub fn next_event(&mut self, arena: &AstArena) -> Option<AstBlockEvent> {
        loop {
            match self.phase {
                VisitorPhase::Advance => {
                    if self.cursor.is_none() {
                        self.phase = VisitorPhase::Unwind;
                        continue;
                    }

                    if arena.is_block(self.cursor) {
                        let child_block = self.cursor;
                        self.block = child_block;
                        self.cursor = arena.block_first(child_block);
                        if self.cursor.is_none() {
                            self.phase = VisitorPhase::Unwind;
                        }
                        return Some(AstBlockEvent::BlockEntered(child_block));
                    }

                    let node = self.cursor;
                    self.cursor = arena.next(node);
                    if self.cursor.is_none() {
                        self.phase = VisitorPhase::Unwind;
                    }
                    return Some(AstBlockEvent::Node {
                        block: self.block,
                        node,
                    });
                }
                VisitorPhase::Unwind => {
                    if self.cursor.is_some() {
                        self.phase = VisitorPhase::Advance;
                        continue;
                    }

                    let is_main = arena
                        .block(self.block)
                        .is_none_or(|b| b.ty == AstBlockType::Main);
                    if is_main {
                        return None;
                    }

                    let left = self.block;
                    self.cursor = arena.next(left);
                    self.block = arena.parent(left);
                    if self.cursor.is_some() {
                        self.phase = VisitorPhase::Advance;
                    }
                    return Some(AstBlockEvent::BlockLeft(left));
                }
            }
        }
    }

    /// Convenience helper that skips enter/leave events and yields the next leaf AST node.
    #[inline]
    pub fn next_node(&mut self, arena: &AstArena) -> Option<(AstNodeId, AstNodeId)> {
        while let Some(ev) = self.next_event(arena) {
            if let AstBlockEvent::Node { block, node } = ev {
                return Some((block, node));
            }
        }
        None
    }
}
