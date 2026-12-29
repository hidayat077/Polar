// SPDX-License-Identifier: MIT
//! Inter-procedural register liveness analysis, entry/exit context load/store insertion,
//! and call-site argument/return register fixup.
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Translation/RegisterUsage.cs`.

use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, Not};

use polar_xlate_ir::{
    BlockId, Instruction, IrArena, NodeId, OperandId, OperandType, Register, RegisterType,
};

use crate::ssa::cfg::ControlFlowGraph;

const GPR_MASKS: usize = 4;
const PRED_MASKS: usize = 1;
const FLAG_MASKS: usize = 1;
/// Uniform registers and uniform predicates (Ampere SM86).
const UNIFORM_MASKS: usize = 2;
const TOTAL_MASKS: usize = GPR_MASKS + PRED_MASKS + FLAG_MASKS + UNIFORM_MASKS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct RegisterMask {
    gpr: [u64; GPR_MASKS],
    pred: u64,
    flag: u64,
    uniform: u64,
    uniform_pred: u64,
}

impl RegisterMask {
    /// Initial value for `allCmnOutputs` in `RegisterUsage.cs`: GPR/Pred/Flag bits all set,
    /// Uniform/UniformPred bits cleared (`new RegisterMask(-1L, -1L, -1L, -1L, -1L, -1L)`).
    const ALL_NON_UNIFORM: Self = Self {
        gpr: [u64::MAX; GPR_MASKS],
        pred: u64::MAX,
        flag: u64::MAX,
        uniform: 0,
        uniform_pred: 0,
    };

    #[inline]
    const fn get_mask(self, index: usize) -> u64 {
        match index {
            0 => self.gpr[0],
            1 => self.gpr[1],
            2 => self.gpr[2],
            3 => self.gpr[3],
            4 => self.pred,
            5 => self.flag,
            6 => self.uniform,
            7 => self.uniform_pred,
            _ => 0,
        }
    }

    #[inline]
    fn from_register(reg: Register) -> Self {
        let mut mask = Self::default();
        if reg.index < 0 {
            return mask;
        }
        let idx = reg.index as usize;
        match reg.ty {
            RegisterType::Gpr => {
                let word = idx >> 6;
                if word < GPR_MASKS {
                    mask.gpr[word] = 1u64 << (idx & 0x3f);
                }
            }
            RegisterType::Predicate => {
                mask.pred = 1u64.wrapping_shl(idx as u32);
            }
            RegisterType::Flag => {
                mask.flag = 1u64.wrapping_shl(idx as u32);
            }
            RegisterType::Uniform => {
                mask.uniform = 1u64.wrapping_shl(idx as u32);
            }
            RegisterType::UniformPredicate => {
                mask.uniform_pred = 1u64.wrapping_shl(idx as u32);
            }
            RegisterType::Shadow => {}
        }
        mask
    }
}

impl BitAnd for RegisterMask {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self::Output {
        Self {
            gpr: [
                self.gpr[0] & rhs.gpr[0],
                self.gpr[1] & rhs.gpr[1],
                self.gpr[2] & rhs.gpr[2],
                self.gpr[3] & rhs.gpr[3],
            ],
            pred: self.pred & rhs.pred,
            flag: self.flag & rhs.flag,
            uniform: self.uniform & rhs.uniform,
            uniform_pred: self.uniform_pred & rhs.uniform_pred,
        }
    }
}

impl BitAndAssign for RegisterMask {
    #[inline]
    fn bitand_assign(&mut self, rhs: Self) {
        *self = *self & rhs;
    }
}

impl BitOr for RegisterMask {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self::Output {
        Self {
            gpr: [
                self.gpr[0] | rhs.gpr[0],
                self.gpr[1] | rhs.gpr[1],
                self.gpr[2] | rhs.gpr[2],
                self.gpr[3] | rhs.gpr[3],
            ],
            pred: self.pred | rhs.pred,
            flag: self.flag | rhs.flag,
            uniform: self.uniform | rhs.uniform,
            uniform_pred: self.uniform_pred | rhs.uniform_pred,
        }
    }
}

impl BitOrAssign for RegisterMask {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        *self = *self | rhs;
    }
}

impl Not for RegisterMask {
    type Output = Self;
    #[inline]
    fn not(self) -> Self::Output {
        Self {
            gpr: [!self.gpr[0], !self.gpr[1], !self.gpr[2], !self.gpr[3]],
            pred: !self.pred,
            flag: !self.flag,
            uniform: !self.uniform,
            uniform_pred: !self.uniform_pred,
        }
    }
}

/// Live-in and live-out guest registers for a single callee function (`FunctionRegisterUsage`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FunctionRegisterUsage {
    pub in_arguments: Vec<Register>,
    pub out_arguments: Vec<Register>,
}

impl FunctionRegisterUsage {
    pub fn new(in_arguments: Vec<Register>, out_arguments: Vec<Register>) -> Self {
        Self {
            in_arguments,
            out_arguments,
        }
    }
}

/// Run register liveness analysis on `cfg`, inserting argument `Copy` loads at entry blocks
/// and `Copy` stores before `Return` instructions (`RegisterUsage.RunPass`).
pub fn run_pass(arena: &mut IrArena, cfg: &ControlFlowGraph) -> FunctionRegisterUsage {
    let block_count = cfg.blocks.len();
    if block_count == 0 {
        return FunctionRegisterUsage::default();
    }

    let mut in_arguments: Vec<Register> = Vec::new();
    let mut out_arguments: Vec<Register> = Vec::new();

    // Compute local register inputs and outputs used inside each block.
    let mut local_inputs = vec![RegisterMask::default(); block_count];
    let mut local_outputs = vec![RegisterMask::default(); block_count];

    for &block_id in &cfg.blocks {
        let Some(blk_index) = arena.block(block_id).map(|b| b.index as usize) else {
            continue;
        };
        let mut node = arena.block_head(block_id);
        while node.is_some() {
            let next = arena.next_node(node);
            if let Some(op) = arena.op(node) {
                for &src_id in &op.sources {
                    if let Some(reg) = arena.operand(src_id).and_then(|s| s.register()) {
                        let reg_mask = RegisterMask::from_register(reg);
                        local_inputs[blk_index] |= reg_mask & !local_outputs[blk_index];
                    }
                }
                for &dst_id in &op.dests {
                    if let Some(reg) = arena.operand(dst_id).and_then(|d| d.register()) {
                        local_outputs[blk_index] |= RegisterMask::from_register(reg);
                    }
                }
            }
            node = next;
        }
    }

    // Compute global register inputs and outputs across blocks via fixed-point iteration.
    let mut global_cmn_outputs = vec![RegisterMask::default(); block_count];
    let mut global_inputs = vec![RegisterMask::default(); block_count];
    let mut global_outputs = vec![RegisterMask::default(); block_count];

    let mut all_outputs = RegisterMask::default();
    let mut all_cmn_outputs = RegisterMask::ALL_NON_UNIFORM;

    let mut first_pass = true;
    loop {
        let mut modified = false;

        // Forward dataflow (reverse post-order): compute register outputs & common outputs.
        for &block_id in cfg.post_order_blocks.iter().rev() {
            let Some((blk_index, preds)) = arena
                .block(block_id)
                .map(|b| (b.index as usize, b.predecessors.clone()))
            else {
                continue;
            };

            if !preds.is_empty() {
                let first_pred_idx = arena.block(preds[0]).map_or(0, |b| b.index as usize);
                let mut cmn_outputs =
                    local_outputs[first_pred_idx] | global_cmn_outputs[first_pred_idx];
                let mut outputs = global_outputs[first_pred_idx];

                for &pred_id in &preds[1..] {
                    let pred_idx = arena.block(pred_id).map_or(0, |b| b.index as usize);
                    cmn_outputs &= local_outputs[pred_idx] | global_cmn_outputs[pred_idx];
                    outputs |= global_outputs[pred_idx];
                }

                global_inputs[blk_index] |= outputs & !cmn_outputs;

                if !first_pass {
                    cmn_outputs &= global_cmn_outputs[blk_index];
                }

                if ends_with_return(arena, block_id) {
                    all_cmn_outputs &= cmn_outputs | local_outputs[blk_index];
                }

                if exchange(&mut global_cmn_outputs, blk_index, cmn_outputs) {
                    modified = true;
                }

                outputs |= local_outputs[blk_index];

                let merged = global_outputs[blk_index] | outputs;
                if exchange(&mut global_outputs, blk_index, merged) {
                    all_outputs |= outputs;
                    modified = true;
                }
            } else if exchange(&mut global_outputs, blk_index, local_outputs[blk_index]) {
                all_outputs |= local_outputs[blk_index];
                modified = true;
            }
        }

        // Backward dataflow (post-order): compute live-in register inputs.
        for &block_id in &cfg.post_order_blocks {
            let Some((blk_index, next_id, branch_id)) = arena
                .block(block_id)
                .map(|b| (b.index as usize, b.next, b.branch))
            else {
                continue;
            };

            let mut inputs = local_inputs[blk_index];

            if next_id.is_some() {
                if let Some(next_idx) = arena.block(next_id).map(|b| b.index as usize) {
                    inputs |= global_inputs[next_idx];
                }
            }

            if branch_id.is_some() {
                if let Some(branch_idx) = arena.block(branch_id).map(|b| b.index as usize) {
                    inputs |= global_inputs[branch_idx];
                }
            }

            inputs &= !global_cmn_outputs[blk_index];

            let merged = global_inputs[blk_index] | inputs;
            if exchange(&mut global_inputs, blk_index, merged) {
                modified = true;
            }
        }

        first_pass = false;
        if !modified {
            break;
        }
    }

    // Insert entry argument loads and return argument stores.
    for &block_id in &cfg.blocks {
        let Some((blk_index, no_preds)) = arena
            .block(block_id)
            .map(|b| (b.index as usize, b.predecessors.is_empty()))
        else {
            continue;
        };

        if no_preds {
            let inputs = global_inputs[blk_index] | (all_outputs & !all_cmn_outputs);
            load_locals(arena, block_id, inputs, &mut in_arguments);
        }

        if ends_with_return(arena, block_id) {
            store_locals(
                arena,
                block_id,
                all_outputs,
                in_arguments.len(),
                &mut out_arguments,
            );
        }
    }

    FunctionRegisterUsage::new(in_arguments, out_arguments)
}

/// Append callee in-argument and out-argument registers to every `Instruction::Call`
/// across `blocks` (`RegisterUsage.FixupCalls`).
pub fn fixup_calls(arena: &mut IrArena, blocks: &[BlockId], frus: &[FunctionRegisterUsage]) {
    for &block_id in blocks {
        let mut node = arena.block_head(block_id);
        while node.is_some() {
            let next = arena.next_node(node);
            let call_func_id = arena.op(node).and_then(|op| {
                if op.inst == Instruction::CALL {
                    op.sources.first().copied().and_then(|src_id| {
                        arena.operand(src_id).and_then(|src| {
                            (src.ty == OperandType::Constant && src.value >= 0)
                                .then_some(src.value as usize)
                        })
                    })
                } else {
                    None
                }
            });

            if let Some(func_id) = call_func_id {
                if let Some(fru) = frus.get(func_id) {
                    let in_regs: Vec<OperandId> = fru
                        .in_arguments
                        .iter()
                        .map(|&reg| arena.register(reg))
                        .collect();
                    arena.append_sources(node, &in_regs);

                    let mut out_regs: Vec<OperandId> =
                        Vec::with_capacity(1 + fru.out_arguments.len());
                    out_regs.push(OperandId::NONE);
                    for &reg in &fru.out_arguments {
                        out_regs.push(arena.register(reg));
                    }
                    arena.append_dests(node, &out_regs);
                }
            }

            node = next;
        }
    }
}

#[inline]
fn exchange(masks: &mut [RegisterMask], blk_index: usize, value: RegisterMask) -> bool {
    let old = masks[blk_index];
    masks[blk_index] = value;
    old != value
}

fn load_locals(
    arena: &mut IrArena,
    block_id: BlockId,
    masks: RegisterMask,
    in_arguments: &mut Vec<Register>,
) {
    let fill_args_list = in_arguments.is_empty();
    let mut prev_node = NodeId::NONE;
    let mut arg_index = 0i32;

    for i in 0..TOTAL_MASKS {
        let (reg_type, base_reg_index) = get_reg_type_and_base_index(i);
        let mut mask = masks.get_mask(i);

        while mask != 0 {
            let bit = mask.trailing_zeros() as i32;
            mask &= !(1u64 << (bit as u32));

            let register = Register::new(base_reg_index + bit, reg_type);
            if fill_args_list {
                in_arguments.push(register);
            }

            let dst = arena.register(register);
            let src = arena.argument(arg_index);
            arg_index += 1;
            let copy_op = arena.alloc_op(Instruction::COPY, dst, &[src]);

            if prev_node.is_none() {
                arena.push_front(block_id, copy_op);
            } else {
                arena.insert_after(prev_node, copy_op);
            }
            prev_node = copy_op;
        }
    }
}

fn store_locals(
    arena: &mut IrArena,
    block_id: BlockId,
    masks: RegisterMask,
    in_arguments_count: usize,
    out_arguments: &mut Vec<Register>,
) {
    let tail = arena.block_tail(block_id);
    if tail.is_none() {
        return;
    }

    let fill_args_list = out_arguments.is_empty();
    let mut prev_node = NodeId::NONE;
    let mut arg_index = in_arguments_count as i32;

    for i in 0..TOTAL_MASKS {
        let (reg_type, base_reg_index) = get_reg_type_and_base_index(i);
        let mut mask = masks.get_mask(i);

        while mask != 0 {
            let bit = mask.trailing_zeros() as i32;
            mask &= !(1u64 << (bit as u32));

            let register = Register::new(base_reg_index + bit, reg_type);
            if fill_args_list {
                out_arguments.push(register);
            }

            let dst = arena.argument(arg_index);
            arg_index += 1;
            let src = arena.register(register);
            let copy_op = arena.alloc_op(Instruction::COPY, dst, &[src]);

            if prev_node.is_none() {
                arena.insert_before(tail, copy_op);
            } else {
                arena.insert_after(prev_node, copy_op);
            }
            prev_node = copy_op;
        }
    }
}

#[inline]
const fn get_reg_type_and_base_index(i: usize) -> (RegisterType, i32) {
    if i < GPR_MASKS {
        (RegisterType::Gpr, (i as i32) * 64)
    } else if i == GPR_MASKS {
        (RegisterType::Predicate, 0)
    } else if i == GPR_MASKS + PRED_MASKS {
        (RegisterType::Flag, 0)
    } else if i == GPR_MASKS + PRED_MASKS + FLAG_MASKS {
        (RegisterType::Uniform, 0)
    } else {
        (RegisterType::UniformPredicate, 0)
    }
}

#[inline]
fn ends_with_return(arena: &IrArena, block_id: BlockId) -> bool {
    let tail = arena.block_tail(block_id);
    arena
        .op(tail)
        .is_some_and(|op| op.inst == Instruction::RETURN)
}
