// SPDX-License-Identifier: MIT
//! Dense index-handle IR arena with O(1) intrusive doubly-linked lists per basic block,
//! deterministic def-use maintenance, and reusable heap capacity via [`IrArena::clear`].

use crate::block::BasicBlock;
use crate::cfg::IrFunction;
use crate::flags::SamplerType;
use crate::ir::{
    ir_consts, Instruction, IrNodeKind, IrNodeSlot, Operand, OperandType, OperationData,
    PhiNodeData, Register, RegisterType, StorageKind, TextureFlags, TextureOpMeta,
};
use crate::small_list::SmallInlineVec;
use crate::types::{SetBindingPair, TextureFormat};
use crate::{BlockId, FuncId, NodeId, OperandId};

/// Dense arena owning all IR operands, nodes, basic blocks, and functions for a shader translation.
#[derive(Debug, Default, Clone)]
pub struct IrArena {
    operands: Vec<Operand>,
    nodes: Vec<IrNodeSlot>,
    blocks: Vec<BasicBlock>,
    functions: Vec<IrFunction>,
}

impl IrArena {
    /// Construct an empty arena.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear all stored IR entities while keeping backing `Vec` allocations for per-thread reuse.
    pub fn clear(&mut self) {
        self.operands.clear();
        self.nodes.clear();
        self.blocks.clear();
        self.functions.clear();
    }

    /// Clear all stored IR entities and shrink oversized backing buffers so one huge shader
    /// cannot pin memory indefinitely on 8 GB devices.
    pub fn clear_capped(&mut self, max_nodes: usize, max_operands: usize) {
        self.clear();
        if self.nodes.capacity() > max_nodes {
            self.nodes.shrink_to(max_nodes);
        }
        if self.operands.capacity() > max_operands {
            self.operands.shrink_to(max_operands);
        }
        if self.blocks.capacity() > 4_096 {
            self.blocks.shrink_to(4_096);
        }
        if self.functions.capacity() > 256 {
            self.functions.shrink_to(256);
        }
    }

    /// Return `(nodes_capacity, operands_capacity)` for memory-budget tests and diagnostics.
    #[inline]
    pub fn capacities(&self) -> (usize, usize) {
        (self.nodes.capacity(), self.operands.capacity())
    }

    #[inline]
    pub fn operands_len(&self) -> usize {
        self.operands.len()
    }

    #[inline]
    pub fn nodes_len(&self) -> usize {
        self.nodes.len()
    }

    #[inline]
    pub fn blocks_len(&self) -> usize {
        self.blocks.len()
    }

    #[inline]
    pub fn functions_len(&self) -> usize {
        self.functions.len()
    }

    // ---- Operand allocation (`OperandHelper.cs`) ----

    fn push_operand(&mut self, operand: Operand) -> OperandId {
        let id = OperandId(self.operands.len() as u32);
        self.operands.push(operand);
        id
    }

    pub fn argument(&mut self, value: i32) -> OperandId {
        self.push_operand(Operand::new(OperandType::Argument, value))
    }

    pub fn cbuf(&mut self, slot: i32, offset: i32) -> OperandId {
        self.push_operand(Operand::new(
            OperandType::ConstantBuffer,
            Operand::pack_cbuf_info(slot, offset),
        ))
    }

    pub fn const_i32(&mut self, value: i32) -> OperandId {
        self.push_operand(Operand::new(OperandType::Constant, value))
    }

    pub fn const_f32(&mut self, value: f32) -> OperandId {
        self.const_i32(value.to_bits() as i32)
    }

    pub fn label(&mut self) -> OperandId {
        self.push_operand(Operand::new(OperandType::Label, 0))
    }

    pub fn local(&mut self) -> OperandId {
        self.push_operand(Operand::new(OperandType::LocalVariable, 0))
    }

    pub fn register_parts(&mut self, index: i32, ty: RegisterType) -> OperandId {
        self.register(Register::new(index, ty))
    }

    /// Allocate a register operand, folding `RZ`/`URZ` to `0` and `PT`/`UPT` to `-1` (`OperandHelper.Register`).
    pub fn register(&mut self, reg: Register) -> OperandId {
        if reg.is_rz() || reg.is_urz() {
            return self.const_i32(0);
        }
        if reg.is_pt() || reg.is_upt() {
            return self.const_i32(ir_consts::TRUE);
        }
        self.push_operand(Operand::new(
            OperandType::Register,
            Operand::pack_reg_info(reg.index, reg.ty),
        ))
    }

    pub fn undef(&mut self) -> OperandId {
        self.push_operand(Operand::new(OperandType::Undefined, 0))
    }

    #[inline]
    pub fn operand(&self, id: OperandId) -> Option<&Operand> {
        self.operands.get(id.index()?)
    }

    #[inline]
    pub fn operand_mut(&mut self, id: OperandId) -> Option<&mut Operand> {
        self.operands.get_mut(id.index()?)
    }

    // ---- Block & Function allocation ----

    pub fn alloc_block(&mut self, index: i32) -> BlockId {
        let id = BlockId(self.blocks.len() as u32);
        self.blocks.push(BasicBlock::new(index));
        id
    }

    #[inline]
    pub fn block(&self, id: BlockId) -> Option<&BasicBlock> {
        self.blocks.get(id.index()?)
    }

    #[inline]
    pub fn block_mut(&mut self, id: BlockId) -> Option<&mut BasicBlock> {
        self.blocks.get_mut(id.index()?)
    }

    pub fn alloc_function(&mut self, func: IrFunction) -> FuncId {
        let id = FuncId(self.functions.len() as u32);
        self.functions.push(func);
        id
    }

    #[inline]
    pub fn function(&self, id: FuncId) -> Option<&IrFunction> {
        self.functions.get(id.index()?)
    }

    #[inline]
    pub fn function_mut(&mut self, id: FuncId) -> Option<&mut IrFunction> {
        self.functions.get_mut(id.index()?)
    }

    /// Set `block.next = target`, updating `predecessors` lists (`BasicBlock.AddSuccessor`).
    pub fn set_block_next(&mut self, block: BlockId, target: BlockId) {
        let Some(old) = self.block(block).map(|b| b.next) else {
            return;
        };
        if let Some(old_bb) = self.block_mut(old) {
            if let Some(pos) = old_bb.predecessors.iter().position(|&p| p == block) {
                old_bb.predecessors.remove(pos);
            }
        }
        if let Some(new_bb) = self.block_mut(target) {
            new_bb.predecessors.push(block);
        }
        if let Some(bb) = self.block_mut(block) {
            bb.next = target;
        }
    }

    /// Set `block.branch = target`, updating `predecessors` lists (`BasicBlock.AddSuccessor`).
    pub fn set_block_branch(&mut self, block: BlockId, target: BlockId) {
        let Some(old) = self.block(block).map(|b| b.branch) else {
            return;
        };
        if let Some(old_bb) = self.block_mut(old) {
            if let Some(pos) = old_bb.predecessors.iter().position(|&p| p == block) {
                old_bb.predecessors.remove(pos);
            }
        }
        if let Some(new_bb) = self.block_mut(target) {
            new_bb.predecessors.push(block);
        }
        if let Some(bb) = self.block_mut(block) {
            bb.branch = target;
        }
    }

    // ---- Node allocation ----

    fn push_node(&mut self, kind: IrNodeKind) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(IrNodeSlot {
            prev: NodeId::NONE,
            next: NodeId::NONE,
            block: BlockId::NONE,
            alive: true,
            kind,
        });
        id
    }

    fn attach_local_use(&mut self, op_id: OperandId, node: NodeId) {
        if let Some(op) = self.operand_mut(op_id) {
            if op.ty == OperandType::LocalVariable {
                op.add_use(node);
            }
        }
    }

    fn attach_local_dest(&mut self, op_id: OperandId, node: NodeId) {
        if let Some(op) = self.operand_mut(op_id) {
            if op.ty == OperandType::LocalVariable {
                op.asg_op = node;
            }
        }
    }

    fn detach_local_use_if_unused(&mut self, op_id: OperandId, node: NodeId) {
        if self
            .operand(op_id)
            .is_none_or(|op| op.ty != OperandType::LocalVariable)
        {
            return;
        }
        let still_used = self.node_uses_operand(node, op_id);
        if !still_used {
            if let Some(op) = self.operand_mut(op_id) {
                op.remove_use(node);
            }
        }
    }

    fn node_uses_operand(&self, node: NodeId, target: OperandId) -> bool {
        let Some(slot) = self.node_slot(node) else {
            return false;
        };
        match &slot.kind {
            IrNodeKind::Operation(op) => op.sources.contains(&target),
            IrNodeKind::Phi(phi) => phi.sources.iter().any(|s| s.operand == target),
        }
    }

    /// Allocate a standard operation node with a single optional destination (`OperandId::NONE` = void).
    pub fn alloc_op(
        &mut self,
        inst: Instruction,
        dest: OperandId,
        sources: &[OperandId],
    ) -> NodeId {
        let dests = if dest.is_some() {
            SmallInlineVec::from_one(dest)
        } else {
            SmallInlineVec::new()
        };
        self.alloc_op_full(
            inst,
            StorageKind::None,
            0,
            dests,
            SmallInlineVec::from_slice(sources),
            None,
            None,
        )
    }

    /// Allocate a memory/IO operation node carrying a [`StorageKind`].
    pub fn alloc_storage_op(
        &mut self,
        inst: Instruction,
        storage_kind: StorageKind,
        dest: OperandId,
        sources: &[OperandId],
    ) -> NodeId {
        let dests = if dest.is_some() {
            SmallInlineVec::from_one(dest)
        } else {
            SmallInlineVec::new()
        };
        self.alloc_op_full(
            inst,
            storage_kind,
            0,
            dests,
            SmallInlineVec::from_slice(sources),
            None,
            None,
        )
    }

    /// Allocate an indexed operation node (e.g. `Call`, `VectorExtract`).
    pub fn alloc_indexed_op(
        &mut self,
        inst: Instruction,
        index: i32,
        dest: OperandId,
        sources: &[OperandId],
    ) -> NodeId {
        let dests = if dest.is_some() {
            SmallInlineVec::from_one(dest)
        } else {
            SmallInlineVec::new()
        };
        self.alloc_op_full(
            inst,
            StorageKind::None,
            index,
            dests,
            SmallInlineVec::from_slice(sources),
            None,
            None,
        )
    }

    /// Allocate an operation node with multiple destinations.
    pub fn alloc_multi_op(
        &mut self,
        inst: Instruction,
        index: i32,
        dests: &[OperandId],
        sources: &[OperandId],
    ) -> NodeId {
        self.alloc_op_full(
            inst,
            StorageKind::None,
            index,
            SmallInlineVec::from_slice(dests),
            SmallInlineVec::from_slice(sources),
            None,
            None,
        )
    }

    /// Allocate a texture/image operation node (`TextureOperation.cs`).
    #[allow(clippy::too_many_arguments)]
    pub fn alloc_texture_op(
        &mut self,
        inst: Instruction,
        ty: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        set: i32,
        binding: i32,
        comp_index: i32,
        dests: &[OperandId],
        sources: &[OperandId],
    ) -> NodeId {
        let meta = TextureOpMeta::new(ty, format, flags, set, binding);
        self.alloc_op_full(
            inst,
            StorageKind::None,
            comp_index,
            SmallInlineVec::from_slice(dests),
            SmallInlineVec::from_slice(sources),
            Some(Box::new(meta)),
            None,
        )
    }

    /// Allocate a comment node (`CommentNode.cs`).
    pub fn alloc_comment(&mut self, comment: impl Into<String>) -> NodeId {
        self.alloc_op_full(
            Instruction::COMMENT,
            StorageKind::None,
            0,
            SmallInlineVec::new(),
            SmallInlineVec::new(),
            None,
            Some(comment.into().into_boxed_str()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn alloc_op_full(
        &mut self,
        inst: Instruction,
        storage_kind: StorageKind,
        index: i32,
        dests: SmallInlineVec<OperandId, 2>,
        sources: SmallInlineVec<OperandId, 4>,
        texture: Option<Box<TextureOpMeta>>,
        comment: Option<Box<str>>,
    ) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        // Mirror Operation.cs: non-null single dest sets AsgOp; multi-dest checks LocalVariable.
        for &d in &dests {
            if d.is_some() {
                if let Some(op) = self.operand_mut(d) {
                    if op.ty == OperandType::LocalVariable || op.asg_op.is_none() {
                        op.asg_op = id;
                    }
                }
            }
        }
        for &s in &sources {
            self.attach_local_use(s, id);
        }
        self.push_node(IrNodeKind::Operation(OperationData {
            inst,
            storage_kind,
            force_precise: false,
            global_vector_count: 0,
            global_vector_word: 0,
            global_vector_group: 0,
            index,
            dests,
            sources,
            texture,
            comment,
        }))
    }

    /// Allocate an SSA phi node (`PhiNode.cs`).
    pub fn alloc_phi(&mut self, block: BlockId, dest: OperandId) -> NodeId {
        let id = self.push_node(IrNodeKind::Phi(PhiNodeData {
            block,
            dest,
            sources: SmallInlineVec::new(),
            blocks_seen: None,
        }));
        if dest.is_some() {
            if let Some(op) = self.operand_mut(dest) {
                op.asg_op = id;
            }
        }
        id
    }

    // ---- Node accessors ----

    #[inline]
    pub fn node_slot(&self, id: NodeId) -> Option<&IrNodeSlot> {
        self.nodes.get(id.index()?)
    }

    #[inline]
    pub fn node_slot_mut(&mut self, id: NodeId) -> Option<&mut IrNodeSlot> {
        self.nodes.get_mut(id.index()?)
    }

    #[inline]
    pub fn op(&self, id: NodeId) -> Option<&OperationData> {
        match &self.node_slot(id)?.kind {
            IrNodeKind::Operation(op) => Some(op),
            IrNodeKind::Phi(_) => None,
        }
    }

    #[inline]
    pub fn op_mut(&mut self, id: NodeId) -> Option<&mut OperationData> {
        match &mut self.node_slot_mut(id)?.kind {
            IrNodeKind::Operation(op) => Some(op),
            IrNodeKind::Phi(_) => None,
        }
    }

    #[inline]
    pub fn phi(&self, id: NodeId) -> Option<&PhiNodeData> {
        match &self.node_slot(id)?.kind {
            IrNodeKind::Phi(phi) => Some(phi),
            IrNodeKind::Operation(_) => None,
        }
    }

    #[inline]
    pub fn node_dest(&self, id: NodeId) -> OperandId {
        let Some(slot) = self.node_slot(id) else {
            return OperandId::NONE;
        };
        match &slot.kind {
            IrNodeKind::Operation(op) => op.dest(),
            IrNodeKind::Phi(phi) => phi.dest,
        }
    }

    // ---- Intrusive doubly-linked list manipulation ----

    #[inline]
    pub fn block_head(&self, block: BlockId) -> NodeId {
        self.block(block).map_or(NodeId::NONE, |b| b.head)
    }

    #[inline]
    pub fn block_tail(&self, block: BlockId) -> NodeId {
        self.block(block).map_or(NodeId::NONE, |b| b.tail)
    }

    #[inline]
    pub fn next_node(&self, node: NodeId) -> NodeId {
        self.node_slot(node).map_or(NodeId::NONE, |n| n.next)
    }

    #[inline]
    pub fn prev_node(&self, node: NodeId) -> NodeId {
        self.node_slot(node).map_or(NodeId::NONE, |n| n.prev)
    }

    /// Snapshot all linked node IDs in `block` in forward order.
    pub fn block_nodes(&self, block: BlockId) -> Vec<NodeId> {
        let cap = self.block(block).map_or(0, |b| b.len);
        let mut out = Vec::with_capacity(cap);
        let mut cur = self.block_head(block);
        while cur.is_some() {
            out.push(cur);
            cur = self.next_node(cur);
        }
        out
    }

    /// Insert `node` at the start of `block`. If `node` was already linked elsewhere, it is unlinked first.
    pub fn push_front(&mut self, block: BlockId, node: NodeId) {
        if self.block(block).is_none() || self.node_slot(node).is_none() {
            return;
        }
        self.unlink(node);
        let old_head = self.block_head(block);
        if let Some(slot) = self.node_slot_mut(node) {
            slot.prev = NodeId::NONE;
            slot.next = old_head;
            slot.block = block;
            slot.alive = true;
        }
        if old_head.is_some() {
            if let Some(h) = self.node_slot_mut(old_head) {
                h.prev = node;
            }
        }
        if let Some(bb) = self.block_mut(block) {
            bb.head = node;
            if bb.tail.is_none() {
                bb.tail = node;
            }
            bb.len += 1;
        }
    }

    /// Insert `node` at the end of `block`. If `node` was already linked elsewhere, it is unlinked first.
    pub fn push_back(&mut self, block: BlockId, node: NodeId) {
        if self.block(block).is_none() || self.node_slot(node).is_none() {
            return;
        }
        self.unlink(node);
        let old_tail = self.block_tail(block);
        if let Some(slot) = self.node_slot_mut(node) {
            slot.prev = old_tail;
            slot.next = NodeId::NONE;
            slot.block = block;
            slot.alive = true;
        }
        if old_tail.is_some() {
            if let Some(t) = self.node_slot_mut(old_tail) {
                t.next = node;
            }
        }
        if let Some(bb) = self.block_mut(block) {
            if bb.head.is_none() {
                bb.head = node;
            }
            bb.tail = node;
            bb.len += 1;
        }
    }

    /// Insert `node` immediately before `anchor` in `anchor`'s block.
    pub fn insert_before(&mut self, anchor: NodeId, node: NodeId) {
        if anchor == node {
            return;
        }
        let Some(block) = self
            .node_slot(anchor)
            .map(|s| s.block)
            .filter(|b| b.is_some())
        else {
            return;
        };
        if self.node_slot(node).is_none() {
            return;
        }
        self.unlink(node);
        let prev = self.prev_node(anchor);
        if let Some(slot) = self.node_slot_mut(node) {
            slot.prev = prev;
            slot.next = anchor;
            slot.block = block;
            slot.alive = true;
        }
        if prev.is_some() {
            if let Some(p) = self.node_slot_mut(prev) {
                p.next = node;
            }
        } else if let Some(bb) = self.block_mut(block) {
            bb.head = node;
        }
        if let Some(a) = self.node_slot_mut(anchor) {
            a.prev = node;
        }
        if let Some(bb) = self.block_mut(block) {
            bb.len += 1;
        }
    }

    /// Insert `node` immediately after `anchor` in `anchor`'s block.
    pub fn insert_after(&mut self, anchor: NodeId, node: NodeId) {
        if anchor == node {
            return;
        }
        let Some(block) = self
            .node_slot(anchor)
            .map(|s| s.block)
            .filter(|b| b.is_some())
        else {
            return;
        };
        if self.node_slot(node).is_none() {
            return;
        }
        self.unlink(node);
        let next = self.next_node(anchor);
        if let Some(slot) = self.node_slot_mut(node) {
            slot.prev = anchor;
            slot.next = next;
            slot.block = block;
            slot.alive = true;
        }
        if next.is_some() {
            if let Some(n) = self.node_slot_mut(next) {
                n.prev = node;
            }
        } else if let Some(bb) = self.block_mut(block) {
            bb.tail = node;
        }
        if let Some(a) = self.node_slot_mut(anchor) {
            a.next = node;
        }
        if let Some(bb) = self.block_mut(block) {
            bb.len += 1;
        }
    }

    /// Append `node` to `block`, inserting before the trailing control-flow terminator when present
    /// (`BasicBlock.Append`).
    pub fn append_before_terminator(&mut self, block: BlockId, node: NodeId) {
        let tail = self.block_tail(block);
        let tail_is_cf = self.op(tail).is_some_and(|op| op.inst.is_control_flow());
        if tail_is_cf {
            self.insert_before(tail, node);
        } else {
            self.push_back(block, node);
        }
    }

    /// Unlink `node` from its containing basic block in O(1) without destroying its data.
    pub fn unlink(&mut self, node: NodeId) {
        let Some((block, prev, next)) = self
            .node_slot(node)
            .map(|s| (s.block, s.prev, s.next))
            .filter(|(b, _, _)| b.is_some())
        else {
            return;
        };

        if prev.is_some() {
            if let Some(p) = self.node_slot_mut(prev) {
                p.next = next;
            }
        } else if let Some(bb) = self.block_mut(block) {
            bb.head = next;
        }

        if next.is_some() {
            if let Some(n) = self.node_slot_mut(next) {
                n.prev = prev;
            }
        } else if let Some(bb) = self.block_mut(block) {
            bb.tail = prev;
        }

        if let Some(bb) = self.block_mut(block) {
            bb.len = bb.len.saturating_sub(1);
        }

        if let Some(slot) = self.node_slot_mut(node) {
            slot.prev = NodeId::NONE;
            slot.next = NodeId::NONE;
            slot.block = BlockId::NONE;
        }
    }

    /// Unlink `node`, mark it dead, and detach all `LocalVariable` def/use edges.
    pub fn remove_node(&mut self, node: NodeId) {
        self.unlink(node);
        let (dests, sources): (SmallInlineVec<OperandId, 2>, SmallInlineVec<OperandId, 4>) =
            match self.node_slot(node).map(|s| &s.kind) {
                Some(IrNodeKind::Operation(op)) => (op.dests.clone(), op.sources.clone()),
                Some(IrNodeKind::Phi(phi)) => (
                    if phi.dest.is_some() {
                        SmallInlineVec::from_one(phi.dest)
                    } else {
                        SmallInlineVec::new()
                    },
                    phi.sources.iter().map(|s| s.operand).collect(),
                ),
                None => return,
            };
        if let Some(slot) = self.node_slot_mut(node) {
            slot.alive = false;
        }
        for d in dests {
            if let Some(op) = self.operand_mut(d) {
                if op.asg_op == node {
                    op.asg_op = NodeId::NONE;
                }
            }
        }
        for s in sources {
            if let Some(op) = self.operand_mut(s) {
                if op.ty == OperandType::LocalVariable {
                    op.remove_use(node);
                }
            }
        }
    }

    // ---- SSA / Def-Use mutations ----

    pub fn set_single_dest(&mut self, node: NodeId, dest: OperandId) {
        let old_dests: SmallInlineVec<OperandId, 2> = match self.node_slot(node).map(|s| &s.kind) {
            Some(IrNodeKind::Operation(op)) => op.dests.clone(),
            Some(IrNodeKind::Phi(phi)) => {
                if phi.dest.is_some() {
                    SmallInlineVec::from_one(phi.dest)
                } else {
                    SmallInlineVec::new()
                }
            }
            None => return,
        };
        for old in old_dests {
            if let Some(op) = self.operand_mut(old) {
                if op.ty == OperandType::LocalVariable && op.asg_op == node {
                    op.asg_op = NodeId::NONE;
                }
            }
        }
        match self.node_slot_mut(node).map(|s| &mut s.kind) {
            Some(IrNodeKind::Operation(op)) => {
                op.dests.clear();
                if dest.is_some() {
                    op.dests.push(dest);
                }
            }
            Some(IrNodeKind::Phi(phi)) => {
                phi.dest = dest;
            }
            None => return,
        }
        self.attach_local_dest(dest, node);
    }

    pub fn set_dest(&mut self, node: NodeId, index: usize, dest: OperandId) {
        let old = match self.op(node).and_then(|op| op.dests.get(index).copied()) {
            Some(d) => d,
            None => return,
        };
        if let Some(op) = self.operand_mut(old) {
            if op.ty == OperandType::LocalVariable && op.asg_op == node {
                op.asg_op = NodeId::NONE;
            }
        }
        if let Some(op_data) = self.op_mut(node) {
            if let Some(slot) = op_data.dests.get_mut(index) {
                *slot = dest;
            }
        }
        self.attach_local_dest(dest, node);
    }

    pub fn append_dests(&mut self, node: NodeId, dests: &[OperandId]) {
        if let Some(op_data) = self.op_mut(node) {
            op_data.dests.extend_from_slice(dests);
        } else {
            return;
        }
        for &d in dests {
            self.attach_local_dest(d, node);
        }
    }

    pub fn append_sources(&mut self, node: NodeId, sources: &[OperandId]) {
        if let Some(op_data) = self.op_mut(node) {
            op_data.sources.extend_from_slice(sources);
        } else {
            return;
        }
        for &s in sources {
            self.attach_local_use(s, node);
        }
    }

    pub fn set_source(&mut self, node: NodeId, index: usize, source: OperandId) {
        let old = match self.node_slot(node).map(|s| &s.kind) {
            Some(IrNodeKind::Operation(op)) => op.sources.get(index).copied(),
            Some(IrNodeKind::Phi(phi)) => phi.sources.get(index).map(|s| s.operand),
            None => None,
        };
        let Some(old_src) = old else {
            return;
        };
        if old_src == source {
            return;
        }
        match self.node_slot_mut(node).map(|s| &mut s.kind) {
            Some(IrNodeKind::Operation(op)) => {
                if let Some(slot) = op.sources.get_mut(index) {
                    *slot = source;
                }
            }
            Some(IrNodeKind::Phi(phi)) => {
                if let Some(slot) = phi.sources.get_mut(index) {
                    slot.operand = source;
                }
            }
            None => return,
        }
        self.detach_local_use_if_unused(old_src, node);
        self.attach_local_use(source, node);
    }

    pub fn insert_source(&mut self, node: NodeId, index: usize, source: OperandId) {
        if let Some(op_data) = self.op_mut(node) {
            if index <= op_data.sources.len() {
                op_data.sources.insert(index, source);
            } else {
                return;
            }
        } else {
            return;
        }
        self.attach_local_use(source, node);
    }

    pub fn remove_source(&mut self, node: NodeId, index: usize) -> Option<OperandId> {
        let removed = {
            let op_data = self.op_mut(node)?;
            if index >= op_data.sources.len() {
                return None;
            }
            op_data.sources.remove(index)
        };
        self.detach_local_use_if_unused(removed, node);
        Some(removed)
    }

    /// Add a `(predecessor_block, operand)` source to a phi node if `pred_block` is not yet present.
    pub fn phi_add_source(&mut self, phi_node: NodeId, pred_block: BlockId, operand: OperandId) {
        let inserted = match self.node_slot_mut(phi_node).map(|s| &mut s.kind) {
            Some(IrNodeKind::Phi(phi)) => phi.add_source(pred_block, operand),
            _ => false,
        };
        if inserted {
            self.attach_local_use(operand, phi_node);
        }
    }

    /// Mutate an operation in place to `new_inst(source)`, updating `LocalVariable` use lists
    /// (`Operation.TurnInto`).
    pub fn turn_into(&mut self, node: NodeId, new_inst: Instruction, source: OperandId) {
        let old_sources = match self.op_mut(node) {
            Some(op) => {
                op.inst = new_inst;
                std::mem::replace(&mut op.sources, SmallInlineVec::from_one(source))
            }
            None => return,
        };
        for old in old_sources {
            self.detach_local_use_if_unused(old, node);
        }
        self.attach_local_use(source, node);
    }

    /// Mutate an operation in place into `Instruction::COPY(source)` (`Operation.TurnIntoCopy`).
    pub fn turn_into_copy(&mut self, node: NodeId, source: OperandId) {
        self.turn_into(node, Instruction::COPY, source);
    }

    /// Lower an FP64 operation into its FP32 equivalent (`Operation.TurnDoubleIntoFloat`).
    pub fn turn_double_into_float(&mut self, node: NodeId) {
        if let Some(op) = self.op_mut(node) {
            op.inst = op.inst.turn_double_into_float();
        }
    }

    /// Convert a bindless texture operation into an array access (`TextureOperation.TurnIntoArray`).
    pub fn tex_turn_into_array(
        &mut self,
        node: NodeId,
        tex_pair: SetBindingPair,
        samp_pair: Option<SetBindingPair>,
    ) {
        if let Some(meta) = self.op_mut(node).and_then(|op| op.texture.as_mut()) {
            meta.flags &= !TextureFlags::BINDLESS;
            meta.set = tex_pair.set_index;
            meta.binding = tex_pair.binding;
            if let Some(sp) = samp_pair {
                meta.sampler_set = sp.set_index;
                meta.sampler_binding = sp.binding;
            }
        }
    }

    /// Assign a static binding to a texture operation, dropping source 0 when it was `BINDLESS`
    /// (`TextureOperation.SetBinding`).
    pub fn tex_set_binding(&mut self, node: NodeId, pair: SetBindingPair) {
        let was_bindless = match self.op_mut(node).and_then(|op| op.texture.as_mut()) {
            Some(meta) => {
                let b = meta.flags.intersects(TextureFlags::BINDLESS);
                meta.flags &= !TextureFlags::BINDLESS;
                meta.set = pair.set_index;
                meta.binding = pair.binding;
                b
            }
            None => return,
        };
        if was_bindless {
            let _ = self.remove_source(node, 0);
        }
    }

    /// Set `TextureFlags::LOD_LEVEL` on a texture operation (`TextureOperation.SetLodLevelFlag`).
    pub fn tex_set_lod_level_flag(&mut self, node: NodeId) {
        if let Some(meta) = self.op_mut(node).and_then(|op| op.texture.as_mut()) {
            meta.flags |= TextureFlags::LOD_LEVEL;
        }
    }

    /// Replace every source occurrence of `old` with `new` across all using operations and phis.
    ///
    /// Returns the total number of replaced operand slots.
    pub fn replace_all_uses(&mut self, old: OperandId, new: OperandId) -> usize {
        if old == new || old.is_none() {
            return 0;
        }
        let users = match self.operand(old) {
            Some(op) => op.use_ops.clone(),
            None => return 0,
        };
        let mut replaced = 0usize;
        for user in users {
            let matching_indices: SmallInlineVec<usize, 4> =
                match self.node_slot(user).map(|s| &s.kind) {
                    Some(IrNodeKind::Operation(op)) => op
                        .sources
                        .iter()
                        .enumerate()
                        .filter_map(|(idx, &src)| (src == old).then_some(idx))
                        .collect(),
                    Some(IrNodeKind::Phi(phi)) => phi
                        .sources
                        .iter()
                        .enumerate()
                        .filter_map(|(idx, s)| (s.operand == old).then_some(idx))
                        .collect(),
                    None => SmallInlineVec::new(),
                };
            for idx in matching_indices {
                self.set_source(user, idx, new);
                replaced += 1;
            }
        }
        replaced
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::IoVariable;

    #[test]
    fn intrusive_arena_insert_unlink_safe_iteration_and_clear() {
        let mut arena = IrArena::new();
        let b0 = arena.alloc_block(0);
        let b1 = arena.alloc_block(1);
        arena.set_block_next(b0, b1);
        assert_eq!(arena.block(b0).map(|b| b.next), Some(b1));
        assert_eq!(
            arena.block(b1).map(|b| b.predecessors.clone()),
            Some(vec![b0])
        );
        assert!(arena.block(b0).is_some_and(BasicBlock::reachable));
        assert!(arena.block(b1).is_some_and(BasicBlock::reachable));

        let c1 = arena.const_i32(1);
        let c2 = arena.const_i32(2);
        let v0 = arena.local();
        let v1 = arena.local();
        let v2 = arena.local();

        let n_add = arena.alloc_op(Instruction::ADD, v0, &[c1, c2]);
        let n_mul = arena.alloc_op(Instruction::MULTIPLY, v1, &[v0, c2]);
        let n_ret = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[]);
        let n_sub = arena.alloc_op(Instruction::SUBTRACT, v2, &[v1, c1]);

        arena.push_back(b0, n_add);
        arena.push_back(b0, n_ret);
        // append_before_terminator inserts before Return!
        arena.append_before_terminator(b0, n_mul);
        assert_eq!(arena.block_nodes(b0), vec![n_add, n_mul, n_ret]);

        // insert_after / insert_before / push_front.
        arena.insert_after(n_mul, n_sub);
        assert_eq!(arena.block_nodes(b0), vec![n_add, n_mul, n_sub, n_ret]);

        let n_cmt = arena.alloc_comment("entry");
        arena.push_front(b0, n_cmt);
        assert_eq!(
            arena.block_nodes(b0),
            vec![n_cmt, n_add, n_mul, n_sub, n_ret]
        );

        // Safe iteration while unlinking / removing nodes mid-traversal!
        let mut cur = arena.block_head(b0);
        let mut visited = Vec::new();
        while cur.is_some() {
            let next = arena.next_node(cur);
            visited.push(cur);
            if cur == n_cmt || cur == n_sub {
                arena.remove_node(cur);
            }
            cur = next;
        }
        assert_eq!(visited, vec![n_cmt, n_add, n_mul, n_sub, n_ret]);
        assert_eq!(arena.block_nodes(b0), vec![n_add, n_mul, n_ret]);
        assert_eq!(arena.block(b0).map(|b| b.len), Some(3));
        assert!(arena.operand(v2).is_some_and(|o| o.asg_op.is_none()));
        assert!(arena.operand(v1).is_some_and(|o| o.use_ops.is_empty()));

        // Re-linking a node into another block moves it cleanly.
        arena.push_back(b1, n_mul);
        assert_eq!(arena.block_nodes(b0), vec![n_add, n_ret]);
        assert_eq!(arena.block_nodes(b1), vec![n_mul]);

        // clear() resets all lengths to 0 for thread reuse.
        arena.clear();
        assert_eq!(arena.operands_len(), 0);
        assert_eq!(arena.nodes_len(), 0);
        assert_eq!(arena.blocks_len(), 0);
        assert_eq!(arena.functions_len(), 0);
    }

    #[test]
    fn replace_all_uses_updates_ops_duplicate_sources_and_phis_deterministically() {
        let mut arena = IrArena::new();
        let b0 = arena.alloc_block(0);
        let b1 = arena.alloc_block(1);
        let b2 = arena.alloc_block(2);

        let x = arena.local();
        let y = arena.local();
        let z = arena.local();
        let w = arena.local();
        let phi_dst = arena.local();
        let c5 = arena.const_i32(5);

        let n_def_x = arena.alloc_op(Instruction::COPY, x, &[c5]);
        let n_def_y = arena.alloc_op(Instruction::ADD, y, &[c5, c5]);
        // Duplicate use of `x` in one op (`Add(x, x)`).
        let n_dup = arena.alloc_op(Instruction::ADD, z, &[x, x]);
        let n_other = arena.alloc_op(Instruction::MULTIPLY, w, &[x, c5]);
        let n_phi = arena.alloc_phi(b2, phi_dst);
        arena.phi_add_source(n_phi, b0, x);
        arena.phi_add_source(n_phi, b1, y);
        // Duplicate block source on phi is ignored (matches C# `_blocks.Add(block)`).
        arena.phi_add_source(n_phi, b0, c5);
        assert_eq!(arena.phi(n_phi).map(PhiNodeData::sources_count), Some(2));

        assert_eq!(
            arena.operand(x).map(|o| o.use_ops.to_vec()),
            Some(vec![n_dup, n_other, n_phi])
        );
        assert_eq!(arena.operand(x).map(|o| o.asg_op), Some(n_def_x));
        assert_eq!(arena.operand(y).map(|o| o.asg_op), Some(n_def_y));

        // Replacing only slot 0 of `n_dup` keeps `n_dup` in `x.use_ops` because slot 1 still reads `x`.
        arena.set_source(n_dup, 0, c5);
        assert!(arena.operand(x).is_some_and(|o| o.use_ops.contains(&n_dup)));

        // Restore slot 0 to `x` and replace all uses of `x` with `y`.
        arena.set_source(n_dup, 0, x);
        let replaced = arena.replace_all_uses(x, y);
        assert_eq!(replaced, 4); // 2 in n_dup + 1 in n_other + 1 in n_phi
        assert!(arena.operand(x).is_some_and(|o| o.use_ops.is_empty()));
        assert_eq!(
            arena.operand(y).map(|o| o.use_ops.to_vec()),
            Some(vec![n_phi, n_dup, n_other])
        );
        assert_eq!(
            arena.op(n_dup).map(|o| o.sources.to_vec()),
            Some(vec![y, y])
        );
        assert_eq!(arena.phi(n_phi).and_then(|p| p.get_source(0)), Some(y));
    }

    #[test]
    fn ir_enums_operands_texture_ops_and_nxnative_markers_parity() {
        let mut arena = IrArena::new();

        // Register folding (RZ/URZ -> 0, PT/UPT -> -1).
        let rz = arena.register_parts(255, RegisterType::Gpr);
        let urz = arena.register_parts(63, RegisterType::Uniform);
        let pt = arena.register_parts(7, RegisterType::Predicate);
        let upt = arena.register_parts(7, RegisterType::UniformPredicate);
        assert_eq!(
            arena.operand(rz).map(|o| (o.ty, o.value)),
            Some((OperandType::Constant, 0))
        );
        assert_eq!(
            arena.operand(urz).map(|o| (o.ty, o.value)),
            Some((OperandType::Constant, 0))
        );
        assert_eq!(
            arena.operand(pt).map(|o| (o.ty, o.value)),
            Some((OperandType::Constant, -1))
        );
        assert_eq!(
            arena.operand(upt).map(|o| (o.ty, o.value)),
            Some((OperandType::Constant, -1))
        );

        // Cbuf slot/offset & register packing round-trip.
        let cb = arena.cbuf(25, 0x1234);
        assert_eq!(arena.operand(cb).map(Operand::cbuf_slot), Some(25));
        assert_eq!(arena.operand(cb).map(Operand::cbuf_offset), Some(0x1234));
        let r5 = arena.register_parts(5, RegisterType::Shadow);
        assert_eq!(
            arena.operand(r5).and_then(Operand::register),
            Some(Register::new(5, RegisterType::Shadow))
        );

        // Float constant exact bit pattern (including -0.0).
        let neg_zero = arena.const_f32(-0.0);
        assert_eq!(
            arena.operand(neg_zero).map(|o| o.as_f32().to_bits()),
            Some((-0.0f32).to_bits())
        );

        // nxnative Instruction variants & FP64 -> FP32 lowering.
        assert_eq!(Instruction::MATRIX_MULTIPLY_ADD.bits(), 121);
        assert_eq!(Instruction::SUBGROUP_BARRIER.bits(), 122);
        assert_eq!(Instruction::MATRIX_LOAD.bits(), 123);
        assert_eq!(Instruction::HYPERBOLIC_TANGENT.bits(), 124);
        assert_eq!(
            (Instruction::ADD | Instruction::FP64).turn_double_into_float(),
            Instruction::ADD | Instruction::FP32
        );
        assert_eq!(
            Instruction::CONVERT_FP64_TO_FP32.turn_double_into_float(),
            Instruction::COPY
        );

        // nxnative IoVariable tail order & StorageKind::GlobalMemoryVector.
        assert_eq!(
            IoVariable::ViewportMask as u32 + 1,
            IoVariable::HelperInvocation as u32
        );
        assert_eq!(
            IoVariable::HelperInvocation as u32 + 1,
            IoVariable::BaryCoord as u32
        );
        assert_eq!(
            IoVariable::BaryCoord as u32 + 1,
            IoVariable::BaryCoordNoPersp as u32
        );
        assert_eq!(
            IoVariable::DirectCbeAddressLow as u32 + 2,
            IoVariable::IsbeOutput as u32
        );
        assert_eq!(
            IoVariable::IsbeOutput as u32 + 1,
            IoVariable::UserDefinedPerVertex as u32
        );
        assert_eq!(StorageKind::GlobalMemoryVector as u32, 16);

        // TextureOperation::SetBinding strips bindless source 0 and updates use_ops!
        let handle = arena.local();
        let coord = arena.local();
        let dst = arena.local();
        let tex = arena.alloc_texture_op(
            Instruction::TEXTURE_SAMPLE,
            SamplerType::TEXTURE_2D,
            TextureFormat::Unknown,
            TextureFlags::BINDLESS,
            0,
            0,
            0,
            &[dst],
            &[handle, coord],
        );
        assert_eq!(arena.operand(handle).map(|o| o.use_ops.len()), Some(1));
        arena.tex_set_binding(tex, SetBindingPair::new(0, 12));
        assert!(arena.operand(handle).is_some_and(|o| o.use_ops.is_empty()));
        assert_eq!(arena.op(tex).map(|o| o.sources.to_vec()), Some(vec![coord]));
        assert_eq!(
            arena
                .op(tex)
                .and_then(|o| o.texture.as_deref().map(|t| (t.set, t.binding, t.flags))),
            Some((0, 12, TextureFlags::NONE))
        );

        // Global vector load metadata (`nxnative: Operation.cs`).
        if let Some(op) = arena.op_mut(tex) {
            op.global_vector_count = 4;
            op.global_vector_word = 2;
            op.global_vector_group = 7;
        }
        assert_eq!(
            arena.op(tex).map(|o| (
                o.global_vector_count,
                o.global_vector_word,
                o.global_vector_group
            )),
            Some((4, 2, 7))
        );
    }
}
