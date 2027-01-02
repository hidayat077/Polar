// SPDX-License-Identifier: MIT
//! Dense arena storage and intrusive doubly-linked block operations for the Structured IR AST.
//!
//! Ported 1:1 from `StructuredIr/AstBlock.cs`, `StructuredIr/AstAssignment.cs`,
//! `StructuredIr/AstOperation.cs`, `StructuredIr/AstTextureOperation.cs`,
//! `StructuredIr/AstOperand.cs`, `StructuredIr/AstComment.cs`, and `StructuredIr/AstHelper.cs`.

use crate::flags::{AggregateType, SamplerType};
use crate::ir::{Instruction, Operand, OperandType, StorageKind, TextureFlags};
use crate::types::TextureFormat;
use crate::{AstNodeId, XlateError, XlateResult};

use super::{
    AstAssignmentData, AstBlockData, AstBlockType, AstNodeKind, AstNodeSlot, AstOperandData,
    AstOperationData, AstTextureOpData,
};

/// Dense arena owning all structured AST nodes and maintaining def/use sets automatically.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AstArena {
    nodes: Vec<AstNodeSlot>,
}

impl AstArena {
    #[inline]
    pub fn new() -> Self {
        Self { nodes: Vec::new() }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    #[inline]
    pub fn clear(&mut self) {
        self.nodes.clear();
    }

    /// Clear all AST nodes and shrink backing capacity down to `max_nodes` if oversized.
    pub fn clear_capped(&mut self, max_nodes: usize) {
        self.nodes.clear();
        if self.nodes.capacity() > max_nodes {
            self.nodes.shrink_to(max_nodes);
        }
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.nodes.capacity()
    }

    fn push_slot(&mut self, kind: AstNodeKind) -> AstNodeId {
        let id = AstNodeId(self.nodes.len() as u32);
        self.nodes.push(AstNodeSlot {
            parent: AstNodeId::NONE,
            prev: AstNodeId::NONE,
            next: AstNodeId::NONE,
            kind,
        });
        id
    }

    // ---- Def / Use tracking (`AstHelper.{AddUse,AddDef,RemoveUse,RemoveDef}`) ----

    /// Record `parent` as a use of `node` when `node` is a `LocalVariable` operand.
    pub fn add_use(&mut self, node: AstNodeId, parent: AstNodeId) {
        if let Some(op) = self.operand_mut(node) {
            if op.ty == OperandType::LocalVariable {
                op.uses.insert(parent);
            }
        }
    }

    /// Record `parent` as a def of `node` when `node` is a `LocalVariable` operand.
    pub fn add_def(&mut self, node: AstNodeId, parent: AstNodeId) {
        if let Some(op) = self.operand_mut(node) {
            if op.ty == OperandType::LocalVariable {
                op.defs.insert(parent);
            }
        }
    }

    /// Remove `parent` from `node`'s use set when `node` is a `LocalVariable` operand.
    pub fn remove_use(&mut self, node: AstNodeId, parent: AstNodeId) {
        if let Some(op) = self.operand_mut(node) {
            if op.ty == OperandType::LocalVariable {
                op.uses.remove(&parent);
            }
        }
    }

    /// Remove `parent` from `node`'s def set when `node` is a `LocalVariable` operand.
    pub fn remove_def(&mut self, node: AstNodeId, parent: AstNodeId) {
        if let Some(op) = self.operand_mut(node) {
            if op.ty == OperandType::LocalVariable {
                op.defs.remove(&parent);
            }
        }
    }

    // ---- Node constructors ----

    /// Allocate a structured block with an optional condition expression (`AstBlock`).
    pub fn alloc_block(&mut self, ty: AstBlockType, condition: AstNodeId) -> AstNodeId {
        let id = self.push_slot(AstNodeKind::Block(AstBlockData::new(ty, condition)));
        if condition.is_some() {
            self.add_use(condition, id);
        }
        id
    }

    /// Allocate an assignment node (`AstHelper.Assign` / `AstAssignment`).
    pub fn alloc_assignment(&mut self, destination: AstNodeId, source: AstNodeId) -> AstNodeId {
        let id = self.push_slot(AstNodeKind::Assignment(AstAssignmentData {
            destination,
            source,
        }));
        self.add_def(destination, id);
        self.add_use(source, id);
        id
    }

    /// Shorthand alias for [`Self::alloc_assignment`] (`AstHelper.Assign`).
    #[inline]
    pub fn assign(&mut self, destination: AstNodeId, source: AstNodeId) -> AstNodeId {
        self.alloc_assignment(destination, source)
    }

    /// Allocate a comment node (`AstComment`).
    pub fn alloc_comment(&mut self, comment: impl Into<String>) -> AstNodeId {
        self.push_slot(AstNodeKind::Comment(comment.into()))
    }

    /// Allocate an operand with explicit type and integer value (`AstOperand`).
    pub fn alloc_operand(&mut self, ty: OperandType, value: i32) -> AstNodeId {
        self.push_slot(AstNodeKind::Operand(AstOperandData::new(ty, value)))
    }

    /// Allocate an AST operand cloned from an IR [`Operand`] (`AstOperand(Operand)`).
    pub fn operand_from_ir(&mut self, operand: &Operand) -> AstNodeId {
        self.alloc_operand(operand.ty, operand.value)
    }

    /// Allocate an integer constant operand (`AstHelper.Const`).
    #[inline]
    pub fn const_operand(&mut self, value: i32) -> AstNodeId {
        self.alloc_operand(OperandType::Constant, value)
    }

    /// Allocate a local variable operand with the given [`AggregateType`] (`AstHelper.Local`).
    pub fn local_operand(&mut self, var_type: AggregateType) -> AstNodeId {
        self.push_slot(AstNodeKind::Operand(AstOperandData::with_var_type(
            OperandType::LocalVariable,
            var_type,
            0,
        )))
    }

    /// Allocate a full operation node (`AstOperation`).
    ///
    /// Sources `0..in_sources_count` are registered as uses; sources `in_sources_count..`
    /// (for multi-destination `Call` out-arguments) are registered as defs.
    pub fn alloc_op(
        &mut self,
        inst: Instruction,
        storage_kind: StorageKind,
        force_precise: bool,
        index: i32,
        sources: Vec<AstNodeId>,
        in_sources_count: usize,
    ) -> AstNodeId {
        let clamped_in = in_sources_count.min(sources.len());
        let id = self.push_slot(AstNodeKind::Operation(AstOperationData {
            inst,
            storage_kind,
            force_precise,
            index,
            sources: Vec::new(),
            in_sources_count: clamped_in,
            texture: None,
        }));
        for (i, &src) in sources.iter().enumerate() {
            if i < clamped_in {
                self.add_use(src, id);
            } else {
                self.add_def(src, id);
            }
        }
        if let Some(op) = self.operation_mut(id) {
            op.sources = sources;
        }
        id
    }

    /// Allocate a plain operation with `StorageKind::None`, `force_precise = false`, `index = 0`,
    /// and all sources treated as input uses (`AstOperation(Instruction, params IAstNode[])`).
    #[inline]
    pub fn alloc_op_simple(&mut self, inst: Instruction, sources: Vec<AstNodeId>) -> AstNodeId {
        let count = sources.len();
        self.alloc_op(inst, StorageKind::None, false, 0, sources, count)
    }

    /// Allocate a texture/image operation node (`AstTextureOperation`).
    #[allow(clippy::too_many_arguments)]
    pub fn alloc_texture_op(
        &mut self,
        inst: Instruction,
        ty: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        set: i32,
        binding: i32,
        sampler_set: i32,
        sampler_binding: i32,
        index: i32,
        sources: Vec<AstNodeId>,
    ) -> AstNodeId {
        let count = sources.len();
        let id = self.alloc_op(inst, StorageKind::None, false, index, sources, count);
        if let Some(op) = self.operation_mut(id) {
            op.texture = Some(AstTextureOpData::new(
                ty,
                format,
                flags,
                set,
                binding,
                sampler_set,
                sampler_binding,
            ));
        }
        id
    }

    /// Build `LogicalNot(cond)` (`AstHelper.InverseCond`).
    #[inline]
    pub fn inverse_cond(&mut self, cond: AstNodeId) -> AstNodeId {
        self.alloc_op_simple(Instruction::LOGICAL_NOT, vec![cond])
    }

    // ---- Slot & payload accessors ----

    #[inline]
    pub fn slot(&self, id: AstNodeId) -> Option<&AstNodeSlot> {
        id.index().and_then(|i| self.nodes.get(i))
    }

    #[inline]
    pub fn slot_mut(&mut self, id: AstNodeId) -> Option<&mut AstNodeSlot> {
        id.index().and_then(|i| self.nodes.get_mut(i))
    }

    #[inline]
    pub fn kind(&self, id: AstNodeId) -> Option<&AstNodeKind> {
        self.slot(id).map(|s| &s.kind)
    }

    #[inline]
    pub fn is_block(&self, id: AstNodeId) -> bool {
        matches!(self.kind(id), Some(AstNodeKind::Block(_)))
    }

    #[inline]
    pub fn block(&self, id: AstNodeId) -> Option<&AstBlockData> {
        match self.kind(id) {
            Some(AstNodeKind::Block(b)) => Some(b),
            _ => None,
        }
    }

    #[inline]
    pub fn block_mut(&mut self, id: AstNodeId) -> Option<&mut AstBlockData> {
        match self.slot_mut(id).map(|s| &mut s.kind) {
            Some(AstNodeKind::Block(b)) => Some(b),
            _ => None,
        }
    }

    #[inline]
    pub fn assignment(&self, id: AstNodeId) -> Option<&AstAssignmentData> {
        match self.kind(id) {
            Some(AstNodeKind::Assignment(a)) => Some(a),
            _ => None,
        }
    }

    #[inline]
    pub fn comment(&self, id: AstNodeId) -> Option<&str> {
        match self.kind(id) {
            Some(AstNodeKind::Comment(c)) => Some(c.as_str()),
            _ => None,
        }
    }

    #[inline]
    pub fn operand(&self, id: AstNodeId) -> Option<&AstOperandData> {
        match self.kind(id) {
            Some(AstNodeKind::Operand(o)) => Some(o),
            _ => None,
        }
    }

    #[inline]
    pub fn operand_mut(&mut self, id: AstNodeId) -> Option<&mut AstOperandData> {
        match self.slot_mut(id).map(|s| &mut s.kind) {
            Some(AstNodeKind::Operand(o)) => Some(o),
            _ => None,
        }
    }

    #[inline]
    pub fn operation(&self, id: AstNodeId) -> Option<&AstOperationData> {
        match self.kind(id) {
            Some(AstNodeKind::Operation(o)) => Some(o),
            _ => None,
        }
    }

    #[inline]
    pub fn operation_mut(&mut self, id: AstNodeId) -> Option<&mut AstOperationData> {
        match self.slot_mut(id).map(|s| &mut s.kind) {
            Some(AstNodeKind::Operation(o)) => Some(o),
            _ => None,
        }
    }

    #[inline]
    pub fn texture_op(&self, id: AstNodeId) -> Option<&AstTextureOpData> {
        self.operation(id).and_then(|o| o.texture.as_ref())
    }

    // ---- Intrusive tree links (`AstHelper.{Next,Previous}` & `AstBlock`) ----

    #[inline]
    pub fn parent(&self, id: AstNodeId) -> AstNodeId {
        self.slot(id).map_or(AstNodeId::NONE, |s| s.parent)
    }

    #[inline]
    pub fn next(&self, id: AstNodeId) -> AstNodeId {
        self.slot(id).map_or(AstNodeId::NONE, |s| s.next)
    }

    #[inline]
    pub fn prev(&self, id: AstNodeId) -> AstNodeId {
        self.slot(id).map_or(AstNodeId::NONE, |s| s.prev)
    }

    #[inline]
    pub fn block_first(&self, block: AstNodeId) -> AstNodeId {
        self.block(block).map_or(AstNodeId::NONE, |b| b.head)
    }

    #[inline]
    pub fn block_last(&self, block: AstNodeId) -> AstNodeId {
        self.block(block).map_or(AstNodeId::NONE, |b| b.tail)
    }

    #[inline]
    pub fn block_len(&self, block: AstNodeId) -> usize {
        self.block(block).map_or(0, |b| b.len)
    }

    /// Collect all direct children of `block` in linked-list order.
    pub fn block_children(&self, block: AstNodeId) -> Vec<AstNodeId> {
        let mut out = Vec::with_capacity(self.block_len(block));
        let mut cur = self.block_first(block);
        while cur.is_some() {
            out.push(cur);
            cur = self.next(cur);
        }
        out
    }

    fn ensure_detached(&self, node: AstNodeId) -> XlateResult<()> {
        let slot = self
            .slot(node)
            .ok_or_else(|| XlateError::Internal(format!("Invalid AST node handle {node:?}.")))?;
        if slot.parent.is_some() {
            return Err(XlateError::Internal(
                "Node already belongs to a block.".to_string(),
            ));
        }
        Ok(())
    }

    /// Append `node` to the end of `block` (`AstBlock.Add`).
    pub fn block_add(&mut self, block: AstNodeId, node: AstNodeId) -> XlateResult<()> {
        self.ensure_detached(node)?;
        let old_tail = self
            .block(block)
            .ok_or_else(|| XlateError::Internal(format!("Node {block:?} is not an AstBlock.")))?
            .tail;

        if let Some(slot) = self.slot_mut(node) {
            slot.parent = block;
            slot.prev = old_tail;
            slot.next = AstNodeId::NONE;
        }
        if old_tail.is_some() {
            if let Some(t) = self.slot_mut(old_tail) {
                t.next = node;
            }
        } else if let Some(b) = self.block_mut(block) {
            b.head = node;
        }
        if let Some(b) = self.block_mut(block) {
            b.tail = node;
            b.len += 1;
        }
        Ok(())
    }

    /// Prepend `node` to the beginning of `block` (`AstBlock.AddFirst`).
    pub fn block_add_first(&mut self, block: AstNodeId, node: AstNodeId) -> XlateResult<()> {
        self.ensure_detached(node)?;
        let old_head = self
            .block(block)
            .ok_or_else(|| XlateError::Internal(format!("Node {block:?} is not an AstBlock.")))?
            .head;

        if let Some(slot) = self.slot_mut(node) {
            slot.parent = block;
            slot.prev = AstNodeId::NONE;
            slot.next = old_head;
        }
        if old_head.is_some() {
            if let Some(h) = self.slot_mut(old_head) {
                h.prev = node;
            }
        } else if let Some(b) = self.block_mut(block) {
            b.tail = node;
        }
        if let Some(b) = self.block_mut(block) {
            b.head = node;
            b.len += 1;
        }
        Ok(())
    }

    /// Insert `node` immediately before `next_node` inside `block` (`AstBlock.AddBefore`).
    pub fn block_add_before(
        &mut self,
        block: AstNodeId,
        next_node: AstNodeId,
        node: AstNodeId,
    ) -> XlateResult<()> {
        self.ensure_detached(node)?;
        let (anchor_parent, old_prev) = self
            .slot(next_node)
            .map(|s| (s.parent, s.prev))
            .ok_or_else(|| {
                XlateError::Internal(format!("Invalid anchor AST node handle {next_node:?}."))
            })?;
        if anchor_parent != block {
            return Err(XlateError::Internal(
                "Anchor node does not belong to target AstBlock.".to_string(),
            ));
        }

        if let Some(slot) = self.slot_mut(node) {
            slot.parent = block;
            slot.prev = old_prev;
            slot.next = next_node;
        }
        if let Some(n) = self.slot_mut(next_node) {
            n.prev = node;
        }
        if old_prev.is_some() {
            if let Some(p) = self.slot_mut(old_prev) {
                p.next = node;
            }
        } else if let Some(b) = self.block_mut(block) {
            b.head = node;
        }
        if let Some(b) = self.block_mut(block) {
            b.len += 1;
        }
        Ok(())
    }

    /// Insert `node` immediately after `prev_node` inside `block` (`AstBlock.AddAfter`).
    pub fn block_add_after(
        &mut self,
        block: AstNodeId,
        prev_node: AstNodeId,
        node: AstNodeId,
    ) -> XlateResult<()> {
        self.ensure_detached(node)?;
        let (anchor_parent, old_next) = self
            .slot(prev_node)
            .map(|s| (s.parent, s.next))
            .ok_or_else(|| {
                XlateError::Internal(format!("Invalid anchor AST node handle {prev_node:?}."))
            })?;
        if anchor_parent != block {
            return Err(XlateError::Internal(
                "Anchor node does not belong to target AstBlock.".to_string(),
            ));
        }

        if let Some(slot) = self.slot_mut(node) {
            slot.parent = block;
            slot.prev = prev_node;
            slot.next = old_next;
        }
        if let Some(p) = self.slot_mut(prev_node) {
            p.next = node;
        }
        if old_next.is_some() {
            if let Some(n) = self.slot_mut(old_next) {
                n.prev = node;
            }
        } else if let Some(b) = self.block_mut(block) {
            b.tail = node;
        }
        if let Some(b) = self.block_mut(block) {
            b.len += 1;
        }
        Ok(())
    }

    /// Remove `node` from `block` (`AstBlock.Remove`), clearing `parent`, `prev`, and `next`.
    ///
    /// Matches C#'s `AstBlock.Remove`: does not remove `node` from operand def/use sets
    /// (allowing nodes to be moved between blocks during structuring).
    pub fn block_remove(&mut self, block: AstNodeId, node: AstNodeId) -> XlateResult<()> {
        let (parent, prev, next) = self
            .slot(node)
            .map(|s| (s.parent, s.prev, s.next))
            .ok_or_else(|| XlateError::Internal(format!("Invalid AST node handle {node:?}.")))?;
        if parent != block {
            return Err(XlateError::Internal(
                "Node does not belong to target AstBlock.".to_string(),
            ));
        }

        if prev.is_some() {
            if let Some(p) = self.slot_mut(prev) {
                p.next = next;
            }
        } else if let Some(b) = self.block_mut(block) {
            b.head = next;
        }

        if next.is_some() {
            if let Some(n) = self.slot_mut(next) {
                n.prev = prev;
            }
        } else if let Some(b) = self.block_mut(block) {
            b.tail = prev;
        }

        if let Some(slot) = self.slot_mut(node) {
            slot.parent = AstNodeId::NONE;
            slot.prev = AstNodeId::NONE;
            slot.next = AstNodeId::NONE;
        }
        if let Some(b) = self.block_mut(block) {
            b.len = b.len.saturating_sub(1);
        }
        Ok(())
    }

    // ---- Condition & operand setters maintaining def/use invariants ----

    /// Update `block.condition` (`AstBlock.Condition = value`), updating operand use sets.
    pub fn set_block_condition(&mut self, block: AstNodeId, condition: AstNodeId) {
        let old = match self.block(block) {
            Some(b) => b.condition,
            None => return,
        };
        if old.is_some() {
            self.remove_use(old, block);
        }
        if condition.is_some() {
            self.add_use(condition, block);
        }
        if let Some(b) = self.block_mut(block) {
            b.condition = condition;
        }
    }

    /// Replace `block.condition` with `LogicalAnd(block.condition, cond)` (`AstBlock.AndCondition`).
    pub fn block_and_condition(&mut self, block: AstNodeId, cond: AstNodeId) {
        let Some(old) = self.block(block).map(|b| b.condition) else {
            return;
        };
        let combined = self.alloc_op_simple(Instruction::LOGICAL_AND, vec![old, cond]);
        self.set_block_condition(block, combined);
    }

    /// Replace `block.condition` with `LogicalOr(block.condition, cond)` (`AstBlock.OrCondition`).
    pub fn block_or_condition(&mut self, block: AstNodeId, cond: AstNodeId) {
        let Some(old) = self.block(block).map(|b| b.condition) else {
            return;
        };
        let combined = self.alloc_op_simple(Instruction::LOGICAL_OR, vec![old, cond]);
        self.set_block_condition(block, combined);
    }

    /// Convert `block` into `AstBlockType::If` with condition `cond` (`AstBlock.TurnIntoIf`).
    pub fn block_turn_into_if(&mut self, block: AstNodeId, cond: AstNodeId) {
        self.set_block_condition(block, cond);
        if let Some(b) = self.block_mut(block) {
            b.ty = AstBlockType::If;
        }
    }

    /// Convert `block` into `AstBlockType::ElseIf` (`AstBlock.TurnIntoElseIf`).
    pub fn block_turn_into_else_if(&mut self, block: AstNodeId) {
        if let Some(b) = self.block_mut(block) {
            b.ty = AstBlockType::ElseIf;
        }
    }

    /// Update `assignment.source` (`AstAssignment.Source = value`), updating operand use sets.
    pub fn set_assignment_source(&mut self, assignment: AstNodeId, source: AstNodeId) {
        let old = match self.assignment(assignment) {
            Some(a) => a.source,
            None => return,
        };
        if old.is_some() {
            self.remove_use(old, assignment);
        }
        if source.is_some() {
            self.add_use(source, assignment);
        }
        if let Some(AstNodeKind::Assignment(a)) = self.slot_mut(assignment).map(|s| &mut s.kind) {
            a.source = source;
        }
    }

    /// Update `op.sources[index]` (`AstOperation.SetSource`), updating operand use sets.
    pub fn set_op_source(&mut self, op: AstNodeId, index: usize, source: AstNodeId) {
        let old = match self
            .operation(op)
            .and_then(|o| o.sources.get(index).copied())
        {
            Some(prev) => prev,
            None => return,
        };
        if old.is_some() {
            self.remove_use(old, op);
        }
        if source.is_some() {
            self.add_use(source, op);
        }
        if let Some(o) = self.operation_mut(op) {
            if let Some(slot) = o.sources.get_mut(index) {
                *slot = source;
            }
        }
    }
}
