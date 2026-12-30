// SPDX-License-Identifier: MIT
//! Per-function structuring context (`StructuredIr/StructuredProgramContext.cs`).
//!
//! Includes Polar `nxnative:` marker `NX-098` (`NoteUniformRead` in `get_operand_or_cb_load`).

use std::collections::{BTreeMap, BTreeSet};

use polar_xlate_emit::{ResourceManager, ShaderDefinitions};
use polar_xlate_ir::ast::{AstBlockType, GotoStatement, StructuredFunction, StructuredProgramInfo};
use polar_xlate_ir::{
    ir_consts, AggregateType, AstNodeId, AttributeUsage, BlockId, GpuAccessor, Instruction,
    IoDefinition, IoVariable, IrArena, NodeId, OperandId, OperandType, StorageKind, XlateError,
    XlateResult,
};

/// Mutable state maintained while converting IR basic blocks into a structured AST
/// (`StructuredProgramContext.cs`).
pub struct StructuredProgramContext<'a> {
    loop_tails: BTreeSet<BlockId>,
    block_stack: Vec<(AstNodeId, i32, i32)>,
    locals_map: BTreeMap<OperandId, AstNodeId>,
    goto_temp_asgs: BTreeMap<i32, AstNodeId>,
    gotos: Vec<GotoStatement>,
    curr_block: AstNodeId,
    curr_end_index: i32,
    loop_end_index: i32,

    pub current_function: Option<StructuredFunction>,
    pub info: StructuredProgramInfo,
    pub definitions: &'a ShaderDefinitions,
    pub resource_manager: &'a mut ResourceManager,
    pub gpu_accessor: &'a mut dyn GpuAccessor,
    pub debug_mode: bool,
}

impl<'a> StructuredProgramContext<'a> {
    pub fn new(
        attribute_usage: &AttributeUsage,
        definitions: &'a ShaderDefinitions,
        resource_manager: &'a mut ResourceManager,
        gpu_accessor: &'a mut dyn GpuAccessor,
        debug_mode: bool,
    ) -> Self {
        Self::new_with_arena(
            polar_xlate_ir::AstArena::new(),
            attribute_usage,
            definitions,
            resource_manager,
            gpu_accessor,
            debug_mode,
        )
    }

    /// Construct a context reusing a pre-cleared [`polar_xlate_ir::AstArena`].
    pub fn new_with_arena(
        arena: polar_xlate_ir::AstArena,
        attribute_usage: &AttributeUsage,
        definitions: &'a ShaderDefinitions,
        resource_manager: &'a mut ResourceManager,
        gpu_accessor: &'a mut dyn GpuAccessor,
        debug_mode: bool,
    ) -> Self {
        let mut info = StructuredProgramInfo {
            arena,
            ..StructuredProgramInfo::new()
        };

        if definitions.gp_passthrough {
            let mut passthrough = attribute_usage.passthrough_attributes as u32;
            while passthrough != 0 {
                let index = passthrough.trailing_zeros() as i32;
                info.io_definitions.insert(IoDefinition::new(
                    StorageKind::Input,
                    IoVariable::UserDefined,
                    index,
                    0,
                ));
                passthrough &= !(1u32 << (index as u32));
            }

            info.io_definitions.insert(IoDefinition::new(
                StorageKind::Input,
                IoVariable::Position,
                0,
                0,
            ));
            info.io_definitions.insert(IoDefinition::new(
                StorageKind::Input,
                IoVariable::PointSize,
                0,
                0,
            ));
            info.io_definitions.insert(IoDefinition::new(
                StorageKind::Input,
                IoVariable::ClipDistance,
                0,
                0,
            ));
        }

        Self {
            loop_tails: BTreeSet::new(),
            block_stack: Vec::new(),
            locals_map: BTreeMap::new(),
            goto_temp_asgs: BTreeMap::new(),
            gotos: Vec::new(),
            curr_block: AstNodeId::NONE,
            curr_end_index: 0,
            loop_end_index: 0,
            current_function: None,
            info,
            definitions,
            resource_manager,
            gpu_accessor,
            debug_mode,
        }
    }

    /// Initialize structuring state for a new function (`StructuredProgramContext.EnterFunction`).
    pub fn enter_function(
        &mut self,
        blocks_count: usize,
        name: impl Into<String>,
        return_type: AggregateType,
        in_arguments: Vec<AggregateType>,
        out_arguments: Vec<AggregateType>,
    ) {
        self.loop_tails.clear();
        self.block_stack.clear();
        self.locals_map.clear();
        self.goto_temp_asgs.clear();
        self.gotos.clear();

        let main_block = self
            .info
            .arena
            .alloc_block(AstBlockType::Main, AstNodeId::NONE);
        self.curr_block = main_block;
        self.curr_end_index = blocks_count as i32;
        self.loop_end_index = blocks_count as i32;

        self.current_function = Some(StructuredFunction::new(
            main_block,
            name,
            return_type,
            in_arguments,
            out_arguments,
        ));
    }

    /// Finalize the current function and push it into `self.info.functions`
    /// (`StructuredProgramContext.LeaveFunction`).
    pub fn leave_function(&mut self) {
        if let Some(func) = self.current_function.take() {
            self.info.functions.push(func);
        }
    }

    /// Close scopes ending at `block`, emit goto-temp resets, and open `DoWhile` loops
    /// (`StructuredProgramContext.EnterBlock`).
    pub fn enter_block(&mut self, ir_arena: &IrArena, block_id: BlockId) -> XlateResult<()> {
        let block_index = ir_arena
            .block(block_id)
            .ok_or_else(|| {
                XlateError::Internal(format!("Invalid basic block handle {block_id:?}."))
            })?
            .index;

        while self.curr_end_index == block_index {
            let Some((prev_blk, prev_end, prev_loop_end)) = self.block_stack.pop() else {
                break;
            };
            self.curr_block = prev_blk;
            self.curr_end_index = prev_end;
            self.loop_end_index = prev_loop_end;
        }

        if let Some(&goto_temp_asg) = self.goto_temp_asgs.get(&block_index) {
            self.add_goto_temp_reset(block_index, goto_temp_asg)?;
        }

        self.look_for_do_while_statements(ir_arena, block_id, block_index)?;
        Ok(())
    }

    /// Handle a block's trailing branch operation (`StructuredProgramContext.LeaveBlock`).
    pub fn leave_block(
        &mut self,
        ir_arena: &IrArena,
        block_id: BlockId,
        branch_op_id: NodeId,
    ) -> XlateResult<()> {
        self.look_for_if_statements(ir_arena, block_id, branch_op_id)
    }

    fn look_for_do_while_statements(
        &mut self,
        ir_arena: &IrArena,
        block_id: BlockId,
        block_index: i32,
    ) -> XlateResult<()> {
        // Check if we have any predecessor whose index is greater than or equal to the
        // current block, indicating a back-edge loop.
        let mut preds: Vec<(i32, BlockId)> = ir_arena
            .block(block_id)
            .map(|b| {
                b.predecessors
                    .iter()
                    .filter_map(|&p| ir_arena.block(p).map(|pb| (pb.index, p)))
                    .collect()
            })
            .unwrap_or_default();

        // Sort descending by predecessor index (deterministic tie-break by BlockId).
        preds.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        let mut done = false;

        for (pred_index, pred_id) in preds {
            // If not a loop back-edge, stop.
            if pred_index < block_index {
                break;
            }

            // Create a do-while loop if the loop tail falls strictly inside the current scope.
            if pred_index < self.curr_end_index && !done {
                let tail_op_id = ir_arena.block_tail(pred_id);
                let cond = self.get_branch_cond(ir_arena, AstBlockType::DoWhile, tail_op_id)?;
                self.new_block(AstBlockType::DoWhile, cond, pred_index + 1)?;
                self.loop_tails.insert(pred_id);
                done = true;
            } else {
                // Failed to create structured loop: reset goto condition variable at loop head.
                let asg = self.get_goto_temp_asg(block_index);
                self.add_goto_temp_reset(block_index, asg)?;
                break;
            }
        }

        Ok(())
    }

    fn look_for_if_statements(
        &mut self,
        ir_arena: &IrArena,
        block_id: BlockId,
        branch_op_id: NodeId,
    ) -> XlateResult<()> {
        let Some(block) = ir_arena.block(block_id) else {
            return Ok(());
        };
        if block.branch.is_none() {
            return Ok(());
        }
        let block_index = block.index;
        let branch_target_index = ir_arena
            .block(block.branch)
            .ok_or_else(|| {
                XlateError::Internal(format!(
                    "Invalid branch target block handle {:?}.",
                    block.branch
                ))
            })?
            .index;

        // We can only enclose the `if` when the branch lands before the end of the current block,
        // or right at the end of a non-loop block.
        let in_range = branch_target_index < self.curr_end_index
            || (branch_target_index == self.curr_end_index
                && branch_target_index < self.loop_end_index);
        let is_loop = branch_target_index <= block_index;

        if in_range && !is_loop {
            let cond = self.get_branch_cond(ir_arena, AstBlockType::If, branch_op_id)?;
            self.new_block(AstBlockType::If, cond, branch_target_index)?;
        } else if !self.loop_tails.contains(&block_id) {
            let goto_temp_asg = self.get_goto_temp_asg(branch_target_index);
            let goto_dest = self
                .info
                .arena
                .assignment(goto_temp_asg)
                .map_or(AstNodeId::NONE, |a| a.destination);

            // Use DoWhile semantics so unconditional branches evaluate to `true` and conditional
            // branches jump when the branch condition is true.
            let cond = self.get_branch_cond(ir_arena, AstBlockType::DoWhile, branch_op_id)?;
            let set_flag = self.info.arena.assign(goto_dest, cond);
            self.add_node(set_flag)?;

            let branch_inst = ir_arena
                .op(branch_op_id)
                .map_or(Instruction::BRANCH, |op| op.inst);
            let branch_node = self.info.arena.alloc_op_simple(branch_inst, Vec::new());
            self.add_node(branch_node)?;

            self.gotos
                .push(GotoStatement::new(branch_node, goto_temp_asg, is_loop));
        }

        Ok(())
    }

    fn get_goto_temp_asg(&mut self, target_block_index: i32) -> AstNodeId {
        if let Some(&existing) = self.goto_temp_asgs.get(&target_block_index) {
            return existing;
        }

        let goto_temp = self.new_temp(AggregateType::BOOL);
        let c_false = self.info.arena.const_operand(ir_consts::FALSE);
        let asg = self.info.arena.assign(goto_temp, c_false);
        self.goto_temp_asgs.insert(target_block_index, asg);
        asg
    }

    fn add_goto_temp_reset(
        &mut self,
        block_index: i32,
        goto_temp_asg: AstNodeId,
    ) -> XlateResult<()> {
        if self.info.arena.parent(goto_temp_asg).is_some() {
            return Ok(());
        }

        self.add_node(goto_temp_asg)?;

        // For block 0, the label itself is already the first executed statement.
        if block_index != 0 {
            let dest = self
                .info
                .arena
                .assignment(goto_temp_asg)
                .map_or(AstNodeId::NONE, |a| a.destination);
            let c_false = self.info.arena.const_operand(ir_consts::FALSE);
            let init_reset = self.info.arena.assign(dest, c_false);
            let main_block = self
                .current_function
                .as_ref()
                .map_or(AstNodeId::NONE, |f| f.main_block);
            self.info.arena.block_add_first(main_block, init_reset)?;
        }

        Ok(())
    }

    fn new_block(&mut self, ty: AstBlockType, cond: AstNodeId, end_index: i32) -> XlateResult<()> {
        let child_block = self.info.arena.alloc_block(ty, cond);
        self.add_node(child_block)?;

        self.block_stack
            .push((self.curr_block, self.curr_end_index, self.loop_end_index));
        self.curr_block = child_block;
        self.curr_end_index = end_index;

        if ty == AstBlockType::DoWhile {
            self.loop_end_index = end_index;
        }
        Ok(())
    }

    fn get_branch_cond(
        &mut self,
        ir_arena: &IrArena,
        ty: AstBlockType,
        branch_op_id: NodeId,
    ) -> XlateResult<AstNodeId> {
        let op = ir_arena.op(branch_op_id).ok_or_else(|| {
            XlateError::Internal(format!("Invalid branch operation handle {branch_op_id:?}."))
        })?;

        if op.inst == Instruction::BRANCH {
            let val = if ty == AstBlockType::If {
                ir_consts::FALSE
            } else {
                ir_consts::TRUE
            };
            return Ok(self.info.arena.const_operand(val));
        }

        let src0 = op.get_source(0).unwrap_or(OperandId::NONE);
        let mut cond = self.get_operand(ir_arena, src0);

        let inv_inst = if ty == AstBlockType::If {
            Instruction::BRANCH_IF_TRUE
        } else {
            Instruction::BRANCH_IF_FALSE
        };
        if op.inst == inv_inst {
            cond = self
                .info
                .arena
                .alloc_op_simple(Instruction::LOGICAL_NOT, vec![cond]);
        }

        Ok(cond)
    }

    /// Append `node` to the currently active AST block (`StructuredProgramContext.AddNode`).
    #[inline]
    pub fn add_node(&mut self, node: AstNodeId) -> XlateResult<()> {
        self.info.arena.block_add(self.curr_block, node)
    }

    /// Return a mutable copy of the accumulated goto statements (`StructuredProgramContext.GetGotos`).
    #[inline]
    pub fn take_gotos(&mut self) -> Vec<GotoStatement> {
        std::mem::take(&mut self.gotos)
    }

    /// Allocate a fresh local variable AST operand and register it in the current function
    /// (`StructuredProgramContext.NewTemp`).
    pub fn new_temp(&mut self, ty: AggregateType) -> AstNodeId {
        let temp = self.info.arena.local_operand(ty);
        if let Some(func) = self.current_function.as_mut() {
            func.locals.insert(temp);
        }
        temp
    }

    /// Convert an IR operand into an AST operand, materializing `ConstantBuffer` operands into
    /// explicit `Load(StorageKind::ConstantBuffer, ...)` operations and recording uniform bounds
    /// (`StructuredProgramContext.GetOperandOrCbLoad`, `nxnative:` `NX-098`).
    pub fn get_operand_or_cb_load(
        &mut self,
        ir_arena: &IrArena,
        operand_id: OperandId,
    ) -> AstNodeId {
        if let Some(op) = ir_arena.operand(operand_id) {
            if op.ty == OperandType::ConstantBuffer {
                let cbuf_slot = op.cbuf_slot();
                let cbuf_offset = op.cbuf_offset();

                let binding = self
                    .resource_manager
                    .get_constant_buffer_binding(self.gpu_accessor, cbuf_slot);
                let vec_index = cbuf_offset >> 2;
                let elem_index = cbuf_offset & 3;

                self.resource_manager
                    .set_used_constant_buffer_binding(binding);
                // nxnative (NX-098): uniform bounds
                self.resource_manager.note_uniform_read(
                    self.gpu_accessor,
                    binding,
                    true,
                    cbuf_offset,
                );

                let s0 = self.info.arena.const_operand(binding);
                let s1 = self.info.arena.const_operand(0);
                let s2 = self.info.arena.const_operand(vec_index);
                let s3 = self.info.arena.const_operand(elem_index);
                return self.info.arena.alloc_op(
                    Instruction::LOAD,
                    StorageKind::ConstantBuffer,
                    false,
                    0,
                    vec![s0, s1, s2, s3],
                    4,
                );
            }
        }

        self.get_operand(ir_arena, operand_id)
    }

    /// Convert an IR operand into an AST operand, deduplicating `LocalVariable` operands per
    /// function (`StructuredProgramContext.GetOperand`).
    pub fn get_operand(&mut self, ir_arena: &IrArena, operand_id: OperandId) -> AstNodeId {
        if operand_id.is_none() {
            return AstNodeId::NONE;
        }
        let Some(op) = ir_arena.operand(operand_id) else {
            return AstNodeId::NONE;
        };

        if op.ty != OperandType::LocalVariable {
            return self.info.arena.operand_from_ir(op);
        }

        if let Some(&ast_op) = self.locals_map.get(&operand_id) {
            return ast_op;
        }

        let ast_op = self.info.arena.operand_from_ir(op);
        self.locals_map.insert(operand_id, ast_op);
        if let Some(func) = self.current_function.as_mut() {
            func.locals.insert(ast_op);
        }
        ast_op
    }
}
