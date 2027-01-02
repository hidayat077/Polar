// SPDX-License-Identifier: MIT
//! Ampere tensor (`HMMA.16816` / `LDSM`) optimization & lowering pass (`TensorPass.cs`).
//!
//! `nxnative:` (`NX-184`):
//! - [`prepare`]: runs on optimized IR before any other lowering (`NX-185`). Analyses intra-block
//!   `MatrixMultiplyAdd` accumulator chains (`FLAG_C_SLOT`, `FLAG_D_SLOT`, 8 slots), `FLAG_C_ZERO`,
//!   `FLAG_A_REUSE`, and subgroup uniformity / strided `LDSM` row addresses (`FLAG_A_DIRECT`,
//!   `FLAG_A_TRANS`), appending 7 metadata operands (`flags`, `addr`, 4 offsets, `stride`) to each
//!   `MatrixMultiplyAdd`.
//! - [`run_pass`]: lowers `MatrixLoad` to per-lane `ldsm_lane` emulation and `MatrixMultiplyAdd`
//!   to `Call(dmsh_hmma16816_f16)`.

use std::collections::{BTreeMap, BTreeSet};

use polar_xlate_emit::ampere::tensor::ldsm_lane;
use polar_xlate_emit::EmitterContext;
use polar_xlate_ir::{
    BlockId, FeatureFlags, GpuAccessor, Instruction, IoVariable, IrArena, IrNodeKind, NodeId,
    OperandId, OperandType, ShaderStage, StorageKind, TargetLanguage,
};

use crate::helpers::{HelperFunctionName, HMMA_IN_ARGUMENTS};
use crate::opt::utils;

use super::TransformContext;

pub const FLAG_A_REUSE: i32 = 1;
pub const FLAG_C_SLOT: i32 = 2;
pub const FLAG_D_SLOT: i32 = 4;
pub const FLAG_C_ZERO: i32 = 8;
pub const FLAG_A_DIRECT: i32 = 16;
pub const FLAG_A_TRANS: i32 = 32;
pub const SLOTS: usize = 8;

#[inline]
pub fn is_enabled(
    _gpu_accessor: &dyn GpuAccessor,
    _stage: ShaderStage,
    _target_language: TargetLanguage,
    _used_features: FeatureFlags,
) -> bool {
    true
}

fn trace_enabled() -> bool {
    std::env::var("DMSH_TENSOR_TRACE").is_ok_and(|v| v == "1")
}

fn describe_a(arena: &IrArena, op_node: NodeId) -> String {
    let mut r = String::new();
    let Some(op) = arena.op(op_node) else {
        return r;
    };
    for k in 3..7 {
        let Some(a) = op.get_source(k) else {
            continue;
        };
        if let Some(a_info) = arena.operand(a) {
            if a_info.ty == OperandType::LocalVariable {
                if let Some(def) = arena.op(a_info.asg_op) {
                    r.push_str(&format!("{:?}/{:?} ", def.inst, def.storage_kind));
                    continue;
                }
            }
            r.push_str(&format!("{:?} ", a_info.ty));
        }
    }
    r
}

/// Annotate every `MatrixMultiplyAdd` in `ctx.blocks` with its 7 metadata operands before any
/// lowering pass runs (`TensorPass.Prepare`, `NX-184`, `NX-185`).
pub fn prepare(ctx: &mut TransformContext<'_>) {
    let trace = trace_enabled();
    let mut uniformity: Option<Uniformity> = None;

    let block_count = ctx.blocks.len();
    for blk_index in 0..block_count {
        let block = ctx.blocks[blk_index];
        let mut mmas: Vec<NodeId> = Vec::new();
        let mut epoch_at: BTreeMap<NodeId, i32> = BTreeMap::new();
        let mut epoch = 0i32;

        let mut cur = ctx.arena.block_head(block);
        while cur.is_some() {
            if let Some(op) = ctx.arena.op(cur) {
                if op.inst == Instruction::MATRIX_LOAD {
                    epoch_at.insert(cur, epoch);
                } else if op.inst == Instruction::MATRIX_MULTIPLY_ADD {
                    mmas.push(cur);
                    epoch_at.insert(cur, epoch);
                } else if writes_shared(op.inst, op.storage_kind) {
                    epoch += 1;
                }
            }
            cur = ctx.arena.next_node(cur);
        }

        if mmas.is_empty() {
            continue;
        }

        // Accumulator chains: an HMMA whose C is the D of an earlier HMMA with no other uses.
        let n = mmas.len();
        let mut prev = vec![-1i32; n];
        let mut next = vec![-1i32; n];
        let mut slot = vec![0i32; n];
        let mut index_map: BTreeMap<NodeId, usize> = BTreeMap::new();
        for (i, &mma) in mmas.iter().enumerate() {
            index_map.insert(mma, i);
        }

        for i in 0..n {
            let Some((c0, c1)) = ctx
                .arena
                .op(mmas[i])
                .and_then(|o| Some((o.get_source(9)?, o.get_source(10)?)))
            else {
                continue;
            };
            let from_node = ctx
                .arena
                .operand(c0)
                .filter(|o| o.ty == OperandType::LocalVariable)
                .map(|o| o.asg_op)
                .unwrap_or(NodeId::NONE);
            if let Some(&j) = index_map.get(&from_node) {
                if j < i
                    && ctx
                        .arena
                        .op(from_node)
                        .is_some_and(|f| f.get_dest(0) == Some(c0) && f.get_dest(1) == Some(c1))
                    && only_as_c(ctx.arena, mmas[i], c0, c1)
                {
                    prev[i] = j as i32;
                    next[j] = i as i32;
                }
            }
        }

        let mut busy = [false; SLOTS];

        for i in 0..n {
            let op_node = mmas[i];

            if prev[i] >= 0 {
                slot[i] = slot[prev[i] as usize];
            } else if next[i] >= 0 {
                if let Some(free) = busy.iter().position(|&b| !b) {
                    busy[free] = true;
                    slot[i] = free as i32;
                } else {
                    prev[next[i] as usize] = -1;
                    next[i] = -1;
                }
            }

            if prev[i] >= 0 && next[i] < 0 {
                busy[slot[i] as usize] = false;
            }

            let mut flags = 0i32;
            if prev[i] >= 0 {
                flags |= FLAG_C_SLOT | (slot[i] << 8);
            }
            if next[i] >= 0 {
                flags |= FLAG_D_SLOT | (slot[i] << 8);
            }

            let c_is_zero = ctx.arena.op(op_node).is_some_and(|o| {
                o.get_source(9).is_some_and(|s| is_zero(ctx.arena, s))
                    && o.get_source(10).is_some_and(|s| is_zero(ctx.arena, s))
            });
            if prev[i] < 0 && c_is_zero {
                flags |= FLAG_C_ZERO;
            }

            if i > 0 && same_a(ctx.arena, mmas[i - 1], op_node) {
                flags |= FLAG_A_REUSE;
            }

            let mut addr = ctx.arena.const_i32(0);
            let mut offsets = [0i32; 4];
            let mut stride = 0i32;

            let loads = loads_of_a(ctx.arena, op_node);
            let mma_epoch = epoch_at.get(&op_node).copied();
            let same_epoch = loads.is_some_and(|ls| {
                ls.iter().all(|l| {
                    epoch_at.get(l).copied().is_some() && epoch_at.get(l).copied() == mma_epoch
                })
            });

            if trace && (flags & FLAG_A_REUSE) == 0 && !same_epoch {
                let bidx = ctx.arena.block(block).map_or(0, |b| b.index);
                let msg = match loads {
                    None => format!(
                        "not the matrices of one LDSM: {}",
                        describe_a(ctx.arena, op_node)
                    ),
                    Some(ls) if ls.iter().all(|l| epoch_at.contains_key(l)) => {
                        "read before a shared memory write".to_owned()
                    }
                    Some(_) => "read by an LDSM in another block".to_owned(),
                };
                eprintln!("[tensor] block {bidx} HMMA {i}: A {msg}");
            }

            if same_epoch {
                if let Some(ls) = loads {
                    let u = uniformity.get_or_insert_with(|| {
                        Uniformity::new(
                            ctx.arena,
                            ctx.blocks,
                            ctx.definitions.compute_local_size_x,
                            ctx.definitions.compute_local_size_y,
                            trace,
                        )
                    });

                    let rows = ctx
                        .arena
                        .op(ls[0])
                        .and_then(|o| o.get_source(2))
                        .unwrap_or(OperandId::NONE);
                    let mode = ctx
                        .arena
                        .op(ls[0])
                        .and_then(|o| o.get_source(1))
                        .and_then(|s| ctx.arena.operand(s))
                        .map_or(0, |o| o.value);

                    let mut count = 1usize;
                    let mut matrix_indices = [0usize; 4];
                    for (k, &l) in ls.iter().enumerate() {
                        let m_idx = ctx
                            .arena
                            .op(l)
                            .and_then(|o| o.get_source(3))
                            .and_then(|s| ctx.arena.operand(s))
                            .map_or(0, |o| o.value.max(0) as usize);
                        matrix_indices[k] = m_idx;
                        count = count.max(m_idx + 1);
                    }

                    if let Some((starts, found_stride)) = u.row_starts(ctx.arena, rows, count) {
                        flags |= FLAG_A_DIRECT | if mode == 1 { FLAG_A_TRANS } else { 0 };
                        addr = rows;
                        stride = found_stride;
                        for k in 0..4 {
                            offsets[k] = starts.get(matrix_indices[k]).copied().unwrap_or(0);
                        }
                    } else if trace {
                        let bidx = ctx.arena.block(block).map_or(0, |b| b.index);
                        eprintln!(
                            "[tensor] block {bidx} HMMA {i}: A's LDSM rows are not U + f(lane) with f strided: {}",
                            u.describe(ctx.arena, rows, 0)
                        );
                    }
                }
            }

            let c_flags = ctx.arena.const_i32(flags);
            let c_o0 = ctx.arena.const_i32(offsets[0]);
            let c_o1 = ctx.arena.const_i32(offsets[1]);
            let c_o2 = ctx.arena.const_i32(offsets[2]);
            let c_o3 = ctx.arena.const_i32(offsets[3]);
            let c_stride = ctx.arena.const_i32(stride);
            ctx.arena
                .append_sources(op_node, &[c_flags, addr, c_o0, c_o1, c_o2, c_o3, c_stride]);
        }
    }
}

/// Lower `MatrixLoad` and `MatrixMultiplyAdd` operations (`TensorPass.RunPass`).
pub fn run_pass(ctx: &mut TransformContext<'_>, node: NodeId) -> NodeId {
    let Some(inst) = ctx.arena.op(node).map(|o| o.inst) else {
        return node;
    };

    if inst == Instruction::MATRIX_LOAD {
        return lower_load(ctx, node);
    }

    if inst != Instruction::MATRIX_MULTIPLY_ADD {
        return node;
    }

    let hmma_in = HMMA_IN_ARGUMENTS as usize;
    let Some((mem_id, dests, sources)) = ctx.arena.op(node).and_then(|op| {
        if op.sources.len() != 1 + hmma_in || op.dests.len() < 2 {
            return None;
        }
        let mem = ctx
            .arena
            .operand(op.sources[0])
            .filter(|o| o.ty == OperandType::Constant)?
            .value;
        Some((mem, op.dests.clone(), op.sources.clone()))
    }) else {
        return node;
    };

    let Ok(func_id) = ctx.hfm.get_or_create_function_id_with_mem(
        ctx.arena,
        HelperFunctionName::Hmma16816F16,
        mem_id,
    ) else {
        return node;
    };

    let d0 = dests[0];
    let d1 = dests[1];
    ctx.arena.set_dest(node, 0, OperandId::NONE);
    ctx.arena.set_dest(node, 1, OperandId::NONE);

    let mut call_args = Vec::with_capacity(hmma_in + 2);
    call_args.push(ctx.arena.const_i32(func_id as i32));
    call_args.extend_from_slice(&sources[1..=hmma_in]);
    call_args.push(d1);

    let new_node = ctx
        .arena
        .alloc_indexed_op(Instruction::CALL, 0, d0, &call_args);
    ctx.arena.insert_before(node, new_node);
    utils::delete_node(ctx.arena, node);
    new_node
}

fn lower_load(ctx: &mut TransformContext<'_>, node: NodeId) -> NodeId {
    let Some((dest, mem_id, mode, row_addr, matrix_idx)) = ctx.arena.op(node).and_then(|op| {
        if op.sources.len() < 4 {
            return None;
        }
        let mem_id = ctx.arena.operand(op.sources[0])?.value;
        let mode = ctx.arena.operand(op.sources[1])?.value;
        let row_addr = op.sources[2];
        let matrix_idx = ctx.arena.operand(op.sources[3])?.value;
        Some((op.dest(), mem_id, mode, row_addr, matrix_idx))
    }) else {
        return node;
    };

    let wide_subgroup = ctx.gpu_accessor.query_host_subgroup_size() > 32;
    ctx.arena.set_single_dest(node, OperandId::NONE);

    let ops = {
        let mut emit = EmitterContext::new_standalone(ctx.arena);
        let mut lane = emit.load_io(StorageKind::Input, IoVariable::SubgroupLaneId, None);
        if wide_subgroup {
            let c1f = emit.const_i32(0x1f);
            lane = emit.bitwise_and(lane, c1f);
        }
        let c2 = emit.const_i32(2);
        let g = emit.shift_right_u32(lane, c2);
        let c3 = emit.const_i32(3);
        let t = emit.bitwise_and(lane, c3);

        let val = ldsm_lane(
            &mut emit,
            g,
            t,
            row_addr,
            mem_id,
            matrix_idx,
            mode,
            wide_subgroup,
        );
        emit.copy(dest, val);
        emit.into_operations()
    };

    let mut last = node;
    for op_node in ops {
        ctx.arena.insert_before(node, op_node);
        last = op_node;
    }

    utils::delete_node(ctx.arena, node);
    last
}

#[inline]
const fn writes_shared(inst: Instruction, storage_kind: StorageKind) -> bool {
    let base = inst.base();
    if base.0 == Instruction::STORE.0 || base.is_atomic() {
        return matches!(
            storage_kind,
            StorageKind::SharedMemory | StorageKind::SharedMemory8 | StorageKind::SharedMemory16
        );
    }
    matches!(
        base,
        Instruction::BARRIER
            | Instruction::GROUP_MEMORY_BARRIER
            | Instruction::MEMORY_BARRIER
            | Instruction::CALL
    )
}

#[inline]
fn is_zero(arena: &IrArena, x: OperandId) -> bool {
    arena
        .operand(x)
        .is_some_and(|o| o.ty == OperandType::Constant && o.value == 0)
}

fn only_as_c(arena: &IrArena, op_node: NodeId, c0: OperandId, c1: OperandId) -> bool {
    if c0 == c1 {
        return false;
    }
    let u0 = arena.operand(c0).map_or(0, |o| o.use_ops.len());
    let u1 = arena.operand(c1).map_or(0, |o| o.use_ops.len());
    if u0 != 1 || u1 != 1 {
        return false;
    }
    let Some(op) = arena.op(op_node) else {
        return false;
    };
    for (s, &src) in op.sources.iter().enumerate() {
        if s != 9 && s != 10 && (src == c0 || src == c1) {
            return false;
        }
    }
    true
}

fn same_a(arena: &IrArena, a: NodeId, b: NodeId) -> bool {
    let (Some(oa), Some(ob)) = (arena.op(a), arena.op(b)) else {
        return false;
    };
    for k in 3..7 {
        let (Some(x), Some(y)) = (oa.get_source(k), ob.get_source(k)) else {
            return false;
        };
        if x != y {
            let same_const = match (arena.operand(x), arena.operand(y)) {
                (Some(ox), Some(oy)) => {
                    ox.ty == OperandType::Constant
                        && oy.ty == OperandType::Constant
                        && ox.value == oy.value
                }
                _ => false,
            };
            if !same_const {
                return false;
            }
        }
    }
    true
}

fn loads_of_a(arena: &IrArena, op_node: NodeId) -> Option<[NodeId; 4]> {
    let op = arena.op(op_node)?;
    let mut loads = [NodeId::NONE; 4];
    let mut first_row = OperandId::NONE;
    let mut first_mode = 0i32;

    for (k, slot) in loads.iter_mut().enumerate() {
        let a = op.get_source(3 + k)?;
        let a_info = arena.operand(a)?;
        if a_info.ty != OperandType::LocalVariable {
            return None;
        }
        let def_id = a_info.asg_op;
        let def = arena.op(def_id)?;
        if def.inst != Instruction::MATRIX_LOAD || def.sources.len() < 4 {
            return None;
        }
        let row = def.sources[2];
        let mode = arena.operand(def.sources[1])?.value;
        if k == 0 {
            first_row = row;
            first_mode = mode;
        } else if row != first_row || mode != first_mode {
            return None;
        }
        *slot = def_id;
    }

    Some(loads)
}

#[derive(Debug, Clone)]
struct LoopInfo {
    exits: Vec<BlockId>,
    inner: Vec<BlockId>,
}

struct Uniformity {
    divergent: BTreeSet<OperandId>,
    forms: BTreeMap<OperandId, Option<([i32; 32], bool)>>,
    phi_why: Option<BTreeMap<OperandId, String>>,
    size_x: i32,
    size_y: i32,
}

impl Uniformity {
    fn new(arena: &IrArena, blocks: &[BlockId], size_x: i32, size_y: i32, trace: bool) -> Self {
        let mut this = Self {
            divergent: BTreeSet::new(),
            forms: BTreeMap::new(),
            phi_why: trace.then(BTreeMap::new),
            size_x,
            size_y,
        };

        let mut loops: BTreeMap<BlockId, LoopInfo> = BTreeMap::new();
        for &block in blocks {
            if let Some(lp) = loop_of(arena, block) {
                loops.insert(block, lp);
            }
        }

        loop {
            let mut changed = false;
            for &block in blocks {
                let mut cur = arena.block_head(block);
                while cur.is_some() {
                    let dests = node_dests(arena, cur);
                    let fresh = dests.iter().any(|&d| {
                        d.is_some()
                            && arena
                                .operand(d)
                                .is_some_and(|o| o.ty == OperandType::LocalVariable)
                            && !this.divergent.contains(&d)
                    });

                    if fresh && this.diverges(arena, cur, block, &loops) {
                        for d in dests {
                            if d.is_some()
                                && arena
                                    .operand(d)
                                    .is_some_and(|o| o.ty == OperandType::LocalVariable)
                            {
                                this.divergent.insert(d);
                            }
                        }
                        changed = true;
                    }

                    cur = arena.next_node(cur);
                }
            }
            if !changed {
                break;
            }
        }

        this
    }

    fn divergent_branch(&self, arena: &IrArena, blocks: &[BlockId]) -> Option<BlockId> {
        for &b in blocks {
            let tail = arena.block_tail(b);
            if let Some(op) = arena.op(tail) {
                if matches!(
                    op.inst,
                    Instruction::BRANCH_IF_TRUE | Instruction::BRANCH_IF_FALSE
                ) && op
                    .get_source(0)
                    .is_some_and(|s| self.is_divergent(arena, s))
                {
                    return Some(b);
                }
            }
        }
        None
    }

    fn is_divergent(&self, arena: &IrArena, x: OperandId) -> bool {
        x.is_some()
            && arena
                .operand(x)
                .is_some_and(|o| o.ty == OperandType::LocalVariable)
            && self.divergent.contains(&x)
    }

    fn any_source_divergent(&self, arena: &IrArena, node: NodeId) -> bool {
        match arena.node_slot(node).map(|s| &s.kind) {
            Some(IrNodeKind::Operation(op)) => {
                op.sources.iter().any(|&s| self.is_divergent(arena, s))
            }
            Some(IrNodeKind::Phi(phi)) => phi
                .sources
                .iter()
                .any(|s| self.is_divergent(arena, s.operand)),
            None => false,
        }
    }

    fn diverges(
        &mut self,
        arena: &IrArena,
        node: NodeId,
        block: BlockId,
        loops: &BTreeMap<BlockId, LoopInfo>,
    ) -> bool {
        if let Some(phi) = arena.phi(node) {
            let dest0 = phi.dest;
            let bidx = arena.block(block).map_or(0, |b| b.index);
            let Some(lp) = loops.get(&block) else {
                if let Some(why) = self.phi_why.as_mut() {
                    why.entry(dest0)
                        .or_insert_with(|| format!("paths meet in block {bidx}"));
                }
                return true;
            };

            if let Some(exit) = self.divergent_branch(arena, &lp.exits) {
                if self.phi_why.is_some() {
                    let eidx = arena.block(exit).map_or(0, |b| b.index);
                    let cond = arena
                        .op(arena.block_tail(exit))
                        .and_then(|o| o.get_source(0))
                        .unwrap_or(OperandId::NONE);
                    let desc = self.describe(arena, cond, 0);
                    if let Some(why) = self.phi_why.as_mut() {
                        why.entry(dest0).or_insert_with(|| {
                            format!("loop {bidx} leaves in block {eidx} on {desc}")
                        });
                    }
                }
                return true;
            }

            if let Some(inner) = self.divergent_branch(arena, &lp.inner) {
                if self.phi_why.is_some() {
                    let iidx = arena.block(inner).map_or(0, |b| b.index);
                    let cond = arena
                        .op(arena.block_tail(inner))
                        .and_then(|o| o.get_source(0))
                        .unwrap_or(OperandId::NONE);
                    let desc = self.describe(arena, cond, 0);
                    if let Some(why) = self.phi_why.as_mut() {
                        why.entry(dest0).or_insert_with(|| {
                            format!(
                                "loop {bidx} has several back edges and branches in block {iidx} on {desc}"
                            )
                        });
                    }
                }
                return true;
            }

            if let Some(why) = self.phi_why.as_mut() {
                why.entry(dest0)
                    .or_insert_with(|| format!("a divergent source in loop {bidx}"));
            }
            return self.any_source_divergent(arena, node);
        }

        let Some(op) = arena.op(node) else {
            return true;
        };

        if op.inst == Instruction::LOAD {
            return match op.storage_kind {
                StorageKind::Input => !self.uniform_input(arena, node),
                StorageKind::ConstantBuffer
                | StorageKind::StorageBuffer
                | StorageKind::SharedMemory => self.any_source_divergent(arena, node),
                _ => true,
            };
        }

        !is_pure(op.inst) || self.any_source_divergent(arena, node)
    }

    fn uniform_input(&self, arena: &IrArena, node: NodeId) -> bool {
        let Some(op) = arena.op(node) else {
            return false;
        };
        let Some(var_val) = op
            .get_source(0)
            .and_then(|s| arena.operand(s))
            .map(|o| o.value)
        else {
            return false;
        };

        if var_val == IoVariable::CtaId as i32 {
            return true;
        }

        if var_val == IoVariable::ThreadId as i32 && op.sources.len() == 2 {
            if let Some(comp) = arena
                .operand(op.sources[1])
                .filter(|o| o.ty == OperandType::Constant)
                .map(|o| o.value)
            {
                return match comp {
                    1 => self.size_x % 32 == 0,
                    2 => (self.size_x.wrapping_mul(self.size_y)) % 32 == 0,
                    _ => false,
                };
            }
        }

        false
    }

    fn row_starts(
        &mut self,
        arena: &IrArena,
        x: OperandId,
        count: usize,
    ) -> Option<(Vec<i32>, i32)> {
        let (lanes, _) = self.form(arena, x, 0)?;
        let stride = lanes[1].wrapping_sub(lanes[0]);
        if stride <= 0 || stride % 16 != 0 {
            return None;
        }

        let mut starts = vec![0i32; count];
        for (m, start_slot) in starts.iter_mut().enumerate() {
            if 8 * m + 7 >= 32 {
                return None;
            }
            let st = lanes[8 * m].wrapping_sub(lanes[0]);
            if st % 16 != 0 {
                return None;
            }
            for r in 1..8 {
                if lanes[8 * m + r] != lanes[8 * m].wrapping_add((r as i32).wrapping_mul(stride)) {
                    return None;
                }
            }
            *start_slot = st;
        }

        Some((starts, stride))
    }

    fn describe(&self, arena: &IrArena, x: OperandId, depth: usize) -> String {
        let Some(op_info) = arena.operand(x) else {
            return "?".to_owned();
        };
        if op_info.ty == OperandType::Constant {
            return op_info.value.to_string();
        }
        if op_info.ty != OperandType::LocalVariable {
            return format!("{:?}", op_info.ty);
        }
        if !self.divergent.contains(&x) {
            return "U".to_owned();
        }
        if depth > 8 {
            return "...".to_owned();
        }
        match arena.node_slot(op_info.asg_op).map(|s| &s.kind) {
            Some(IrNodeKind::Phi(phi)) => {
                let why = self
                    .phi_why
                    .as_ref()
                    .and_then(|m| m.get(&x))
                    .map(String::as_str)
                    .unwrap_or("");
                let parts: Vec<String> = phi
                    .sources
                    .iter()
                    .map(|s| self.describe(arena, s.operand, depth + 1))
                    .collect();
                format!("phi[{why}]({})", parts.join(", "))
            }
            Some(IrNodeKind::Operation(op)) => {
                let parts: Vec<String> = op
                    .sources
                    .iter()
                    .map(|&s| self.describe(arena, s, depth + 1))
                    .collect();
                if op.inst == Instruction::LOAD {
                    format!("{:?}/{:?}({})", op.inst, op.storage_kind, parts.join(", "))
                } else {
                    format!("{:?}({})", op.inst, parts.join(", "))
                }
            }
            None => "?".to_owned(),
        }
    }

    fn form(&mut self, arena: &IrArena, x: OperandId, depth: usize) -> Option<([i32; 32], bool)> {
        let op_info = arena.operand(x)?;
        if op_info.ty == OperandType::Constant {
            return Some(([op_info.value; 32], true));
        }
        if op_info.ty != OperandType::LocalVariable || depth > 32 {
            return None;
        }
        if !self.divergent.contains(&x) {
            return Some(([0; 32], false));
        }
        if let Some(&cached) = self.forms.get(&x) {
            return cached;
        }
        let computed = self.compute(arena, x, depth);
        self.forms.insert(x, computed);
        computed
    }

    fn compute(
        &mut self,
        arena: &IrArena,
        x: OperandId,
        depth: usize,
    ) -> Option<([i32; 32], bool)> {
        let asg = arena.operand(x)?.asg_op;
        let op = arena.op(asg)?;
        if (op.inst.bits() & !Instruction::MASK.bits()) != 0 {
            return None;
        }
        let inst = op.inst;
        let storage_kind = op.storage_kind;
        let sources = op.sources.clone();

        if inst == Instruction::LOAD {
            return if storage_kind == StorageKind::Input {
                self.input_form(arena, asg)
            } else {
                None
            };
        }

        if inst == Instruction::COPY {
            return self.form(arena, *sources.first()?, depth + 1);
        }

        if sources.is_empty() || sources.len() > 2 {
            return None;
        }

        let (a, pa) = self.form(arena, sources[0], depth + 1)?;
        let (b, pb) = if sources.len() == 2 {
            self.form(arena, sources[1], depth + 1)?
        } else {
            ([0; 32], true)
        };

        let const_a = arena
            .operand(sources[0])
            .is_some_and(|o| o.ty == OperandType::Constant);
        let const_b = sources.len() == 2
            && arena
                .operand(sources[1])
                .is_some_and(|o| o.ty == OperandType::Constant);

        match inst {
            Instruction::ADD => return Some((map_lanes(a, b, i32::wrapping_add), pa && pb)),
            Instruction::SUBTRACT => return Some((map_lanes(a, b, i32::wrapping_sub), pa && pb)),
            Instruction::MULTIPLY if const_a || const_b => {
                return Some((
                    map_lanes(a, b, i32::wrapping_mul),
                    if const_a { pb } else { pa },
                ));
            }
            Instruction::SHIFT_LEFT if const_b => {
                return Some((map_lanes(a, b, |u, v| u.wrapping_shl((v & 31) as u32)), pa));
            }
            _ => {}
        }

        if !pa || !pb {
            return None;
        }

        let mapped = match inst {
            Instruction::MULTIPLY => map_lanes(a, b, i32::wrapping_mul),
            Instruction::SHIFT_LEFT => map_lanes(a, b, |u, v| u.wrapping_shl((v & 31) as u32)),
            Instruction::SHIFT_RIGHT_U32 => {
                map_lanes(a, b, |u, v| (u as u32).wrapping_shr((v & 31) as u32) as i32)
            }
            Instruction::SHIFT_RIGHT_S32 => map_lanes(a, b, |u, v| u.wrapping_shr((v & 31) as u32)),
            Instruction::BITWISE_AND => map_lanes(a, b, |u, v| u & v),
            Instruction::BITWISE_OR => map_lanes(a, b, |u, v| u | v),
            Instruction::BITWISE_EXCLUSIVE_OR => map_lanes(a, b, |u, v| u ^ v),
            Instruction::BITWISE_NOT => map_lanes(a, b, |u, _| !u),
            Instruction::MINIMUM => map_lanes(a, b, i32::min),
            Instruction::MAXIMUM => map_lanes(a, b, i32::max),
            Instruction::MINIMUM_U32 => map_lanes(a, b, |u, v| (u as u32).min(v as u32) as i32),
            Instruction::MAXIMUM_U32 => map_lanes(a, b, |u, v| (u as u32).max(v as u32) as i32),
            _ => return None,
        };

        Some((mapped, true))
    }

    fn input_form(&self, arena: &IrArena, node: NodeId) -> Option<([i32; 32], bool)> {
        let op = arena.op(node)?;
        let var_val = arena.operand(*op.sources.first()?)?.value;
        let mut lanes = [0i32; 32];

        if var_val == IoVariable::SubgroupLaneId as i32 && op.sources.len() == 1 {
            for (l, slot) in lanes.iter_mut().enumerate() {
                *slot = l as i32;
            }
            return Some((lanes, true));
        }

        if var_val != IoVariable::ThreadId as i32 || op.sources.len() != 2 {
            return None;
        }
        let comp = arena
            .operand(op.sources[1])
            .filter(|o| o.ty == OperandType::Constant)?
            .value;

        if comp == 0 && self.size_x % 32 == 0 {
            for (l, slot) in lanes.iter_mut().enumerate() {
                *slot = l as i32;
            }
            return Some((lanes, false));
        }

        if self.size_x > 0
            && self.size_x < 32
            && 32 % self.size_x == 0
            && (self.size_x * self.size_y) % 32 == 0
            && (0..2).contains(&comp)
        {
            for (l, slot) in lanes.iter_mut().enumerate() {
                let li = l as i32;
                *slot = if comp == 0 {
                    li % self.size_x
                } else {
                    li / self.size_x
                };
            }
            return Some((lanes, comp == 0));
        }

        None
    }
}

fn loop_of(arena: &IrArena, header: BlockId) -> Option<LoopInfo> {
    let mut body: BTreeSet<BlockId> = BTreeSet::new();
    body.insert(header);
    let mut work: Vec<BlockId> = Vec::new();
    let mut latches = 0usize;

    let preds = arena
        .block(header)
        .map(|b| b.predecessors.clone())
        .unwrap_or_default();
    for pred in preds {
        if dominates(arena, header, pred) {
            latches += 1;
            if body.insert(pred) {
                work.push(pred);
            }
        }
    }

    if latches == 0 {
        return None;
    }

    while let Some(cur) = work.pop() {
        let cur_preds = arena
            .block(cur)
            .map(|b| b.predecessors.clone())
            .unwrap_or_default();
        for pred in cur_preds {
            if body.insert(pred) {
                work.push(pred);
            }
        }
    }

    let mut exits = Vec::new();
    let mut inner = Vec::new();
    for &b in &body {
        let (nb, bb) = arena
            .block(b)
            .map_or((BlockId::NONE, BlockId::NONE), |blk| (blk.next, blk.branch));
        let leaves = (nb.is_some() && !body.contains(&nb)) || (bb.is_some() && !body.contains(&bb));
        if leaves {
            exits.push(b);
        } else if latches > 1 {
            inner.push(b);
        }
    }

    Some(LoopInfo { exits, inner })
}

fn dominates(arena: &IrArena, a: BlockId, b: BlockId) -> bool {
    let mut x = b;
    while x.is_some() {
        if x == a {
            return true;
        }
        let next = arena
            .block(x)
            .map_or(BlockId::NONE, |blk| blk.immediate_dominator);
        if next == x {
            break;
        }
        x = next;
    }
    false
}

fn node_dests(arena: &IrArena, node: NodeId) -> polar_xlate_ir::SmallInlineVec<OperandId, 2> {
    match arena.node_slot(node).map(|s| &s.kind) {
        Some(IrNodeKind::Operation(op)) => op.dests.clone(),
        Some(IrNodeKind::Phi(phi)) => {
            if phi.dest.is_some() {
                polar_xlate_ir::SmallInlineVec::from_one(phi.dest)
            } else {
                polar_xlate_ir::SmallInlineVec::new()
            }
        }
        None => polar_xlate_ir::SmallInlineVec::new(),
    }
}

#[inline]
fn map_lanes(a: [i32; 32], b: [i32; 32], f: impl Fn(i32, i32) -> i32) -> [i32; 32] {
    let mut r = [0i32; 32];
    for i in 0..32 {
        r[i] = f(a[i], b[i]);
    }
    r
}

fn is_pure(inst: Instruction) -> bool {
    matches!(
        inst.base(),
        Instruction::ADD
            | Instruction::SUBTRACT
            | Instruction::MULTIPLY
            | Instruction::MULTIPLY_HIGH_S32
            | Instruction::MULTIPLY_HIGH_U32
            | Instruction::DIVIDE
            | Instruction::MODULO
            | Instruction::NEGATE
            | Instruction::MINIMUM
            | Instruction::MINIMUM_U32
            | Instruction::MAXIMUM
            | Instruction::MAXIMUM_U32
            | Instruction::CLAMP
            | Instruction::CLAMP_U32
            | Instruction::SHIFT_LEFT
            | Instruction::SHIFT_RIGHT_S32
            | Instruction::SHIFT_RIGHT_U32
            | Instruction::BITWISE_AND
            | Instruction::BITWISE_OR
            | Instruction::BITWISE_EXCLUSIVE_OR
            | Instruction::BITWISE_NOT
            | Instruction::BITFIELD_EXTRACT_S32
            | Instruction::BITFIELD_EXTRACT_U32
            | Instruction::BITFIELD_INSERT
            | Instruction::BIT_COUNT
            | Instruction::FIND_LSB
            | Instruction::FIND_MSB_S32
            | Instruction::FIND_MSB_U32
            | Instruction::CONDITIONAL_SELECT
            | Instruction::COMPARE_EQUAL
            | Instruction::COMPARE_NOT_EQUAL
            | Instruction::COMPARE_LESS
            | Instruction::COMPARE_LESS_U32
            | Instruction::COMPARE_LESS_OR_EQUAL
            | Instruction::COMPARE_LESS_OR_EQUAL_U32
            | Instruction::COMPARE_GREATER
            | Instruction::COMPARE_GREATER_U32
            | Instruction::COMPARE_GREATER_OR_EQUAL
            | Instruction::COMPARE_GREATER_OR_EQUAL_U32
            | Instruction::LOGICAL_AND
            | Instruction::LOGICAL_OR
            | Instruction::LOGICAL_NOT
            | Instruction::LOGICAL_EXCLUSIVE_OR
            | Instruction::CONVERT_FP32_TO_S32
            | Instruction::CONVERT_FP32_TO_U32
            | Instruction::CONVERT_S32_TO_FP32
            | Instruction::CONVERT_U32_TO_FP32
            | Instruction::CONVERT_FP32_TO_FP64
            | Instruction::CONVERT_FP64_TO_FP32
            | Instruction::CONVERT_FP64_TO_S32
            | Instruction::CONVERT_FP64_TO_U32
            | Instruction::CONVERT_S32_TO_FP64
            | Instruction::CONVERT_U32_TO_FP64
            | Instruction::ABSOLUTE
            | Instruction::CEILING
            | Instruction::FLOOR
            | Instruction::ROUND
            | Instruction::TRUNCATE
            | Instruction::FUSED_MULTIPLY_ADD
            | Instruction::SQUARE_ROOT
            | Instruction::RECIPROCAL_SQUARE_ROOT
            | Instruction::EXPONENT_B2
            | Instruction::LOGARITHM_B2
            | Instruction::SINE
            | Instruction::HYPERBOLIC_TANGENT
            | Instruction::COSINE
            | Instruction::IS_NAN
            | Instruction::PACK_HALF_2X16
            | Instruction::UNPACK_HALF_2X16
            | Instruction::PACK_DOUBLE_2X32
            | Instruction::UNPACK_DOUBLE_2X32
            | Instruction::COPY
    )
}
