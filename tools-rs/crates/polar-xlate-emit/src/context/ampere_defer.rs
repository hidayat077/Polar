// SPDX-License-Identifier: MIT
//! Ampere SM86 scoreboard write-deferral model (`Translator.EmitOpsAmpere` / `DeferAmpereWrites`).
//!
//! Variable-latency Ampere instructions can target a write barrier `0..6` so their destination
//! registers are not architecturally updated until a later instruction waits on that barrier
//! (or a branch/barrier/end-of-block commits all pending writes).
//!
//! Each deferred register write is rewritten in-place onto a `RegisterType::Shadow` register
//! (with an optional snapshot guard word `0x3f80_0000` / `0` when the issuing instruction was
//! predicated, avoiding denormal flushing of `1`).

use polar_xlate_ir::{Instruction, OperandId, OperandType, Register, RegisterType};

use super::EmitterContext;

/// Non-zero float bit pattern (`1.0f32`) stored in a shadow guard register so `ConditionalSelect`
/// cannot flush a small integer denormal to zero (`Translator.cs:565`).
pub const AMPERE_GUARD_TRUE_BITS: i32 = 0x3f80_0000;

/// Number of scoreboard barrier buckets (`0..6` active barriers + slot `6` unused/spare,
/// matching C# `new List<...>[7]`).
pub const AMPERE_BARRIER_BUCKETS: usize = 7;

/// Single deferred register write waiting on an Ampere scoreboard barrier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeferredWrite {
    pub reg: Register,
    pub value: OperandId,
    pub guard: Option<OperandId>,
}

/// Per-block Ampere scoreboard write-deferral state (`Translator.EmitOpsAmpere`).
#[derive(Debug, Default)]
pub struct AmpereWriteDeferrer {
    pending: [Vec<DeferredWrite>; AMPERE_BARRIER_BUCKETS],
    shadows: i32,
    free_shadows: Vec<i32>,
}

impl AmpereWriteDeferrer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return whether all barrier queues are currently empty.
    pub fn is_empty(&self) -> bool {
        self.pending.iter().all(Vec::is_empty)
    }

    /// Highest shadow register index allocated so far (exclusive).
    #[inline]
    pub const fn shadows_allocated(&self) -> i32 {
        self.shadows
    }

    /// Pending writes queued on `barrier`.
    #[inline]
    pub fn pending_for(&self, barrier: usize) -> &[DeferredWrite] {
        self.pending.get(barrier).map(Vec::as_slice).unwrap_or(&[])
    }

    fn alloc_shadow(&mut self, context: &mut EmitterContext<'_>) -> OperandId {
        let index = match self.free_shadows.pop() {
            Some(reused) => reused,
            None => {
                let next = self.shadows;
                self.shadows += 1;
                next
            }
        };
        context.register_parts(index, RegisterType::Shadow)
    }

    /// Commit all deferred writes queued on `barrier` into their architectural registers.
    pub fn commit(&mut self, context: &mut EmitterContext<'_>, barrier: usize) {
        let Some(bucket) = self.pending.get_mut(barrier) else {
            return;
        };
        if bucket.is_empty() {
            return;
        }
        let entries = std::mem::take(bucket);
        for entry in entries {
            let dst = context.register(entry.reg);
            if let Some(guard) = entry.guard {
                let skip = context.label();
                let zero = context.const_i32(0);
                let is_active = context.icompare_not_equal(guard, zero);
                context.branch_if_false(skip, is_active);
                context.copy(dst, entry.value);
                context.mark_label(skip);
                if let Some(g_reg) = context.arena.operand(guard).and_then(|o| o.register()) {
                    self.free_shadows.push(g_reg.index);
                }
            } else {
                context.copy(dst, entry.value);
            }

            if let Some(v_reg) = context
                .arena
                .operand(entry.value)
                .and_then(|o| o.register())
            {
                self.free_shadows.push(v_reg.index);
            }
        }
    }

    /// Commit all deferred writes across every barrier in ascending barrier order `0..7`.
    pub fn commit_all(&mut self, context: &mut EmitterContext<'_>) {
        for barrier in 0..AMPERE_BARRIER_BUCKETS {
            self.commit(context, barrier);
        }
    }

    /// Rewrite all register writes emitted in `op_start..context.operations_count()` onto shadow
    /// registers and queue them for deferred commit on `barrier` (`Translator.DeferAmpereWrites`).
    ///
    /// Preserves exact first-write insertion order (matching C# `Dictionary<Register, Operand>`).
    pub fn defer_writes(
        &mut self,
        context: &mut EmitterContext<'_>,
        op_start: usize,
        barrier: usize,
        guard_pred: Option<OperandId>,
        guard_inv: bool,
    ) {
        if barrier >= AMPERE_BARRIER_BUCKETS {
            return;
        }

        let end = context.operations_count();
        // Insertion-ordered map matching C# Dictionary<Register, Operand> iteration order.
        let mut locals: Vec<(Register, OperandId)> = Vec::new();

        for i in op_start..end {
            let Some(node_id) = context.get_operation(i) else {
                continue;
            };
            let dests: Vec<OperandId> = match context.arena.op(node_id) {
                Some(op) => op.dests.clone(),
                None => continue,
            };
            for dest in dests {
                if let Some(operand) = context.arena.operand(dest) {
                    if operand.ty == OperandType::Register {
                        if let Some(reg) = operand.register() {
                            if !locals.iter().any(|(r, _)| *r == reg) {
                                let shadow = self.alloc_shadow(context);
                                locals.push((reg, shadow));
                            }
                        }
                    }
                }
            }
        }

        if locals.is_empty() {
            return;
        }

        for i in op_start..end {
            let Some(node_id) = context.get_operation(i) else {
                continue;
            };
            let (dests, sources) = match context.arena.op(node_id) {
                Some(op) => (op.dests.clone(), op.sources.clone()),
                None => continue,
            };

            for (d, dest) in dests.into_iter().enumerate() {
                if let Some(reg) = context
                    .arena
                    .operand(dest)
                    .filter(|o| o.ty == OperandType::Register)
                    .and_then(|o| o.register())
                {
                    if let Some(&(_, local)) = locals.iter().find(|(r, _)| *r == reg) {
                        context.arena.set_dest(node_id, d, local);
                    }
                }
            }

            for (s, src) in sources.into_iter().enumerate() {
                if let Some(reg) = context
                    .arena
                    .operand(src)
                    .filter(|o| o.ty == OperandType::Register)
                    .and_then(|o| o.register())
                {
                    if let Some(&(_, local)) = locals.iter().find(|(r, _)| *r == reg) {
                        context.arena.set_source(node_id, s, local);
                    }
                }
            }
        }

        let mut at = op_start;

        for (reg, local) in locals {
            let reg_op = context.register(reg);
            let init_copy = context.arena.alloc_op(Instruction::COPY, local, &[reg_op]);
            context.insert_operation(at, init_copy);
            at += 1;

            let guard = if let Some(pred) = guard_pred {
                let guard_shadow = self.alloc_shadow(context);
                let true_val =
                    context.const_i32(if guard_inv { 0 } else { AMPERE_GUARD_TRUE_BITS });
                let false_val =
                    context.const_i32(if guard_inv { AMPERE_GUARD_TRUE_BITS } else { 0 });
                let guard_node = context.arena.alloc_op(
                    Instruction::CONDITIONAL_SELECT,
                    guard_shadow,
                    &[pred, true_val, false_val],
                );
                context.insert_operation(at, guard_node);
                at += 1;
                Some(guard_shadow)
            } else {
                // An unguarded later write supersedes any earlier deferred write to the same
                // register across all barriers, freeing its value/guard shadow indices.
                for list in &mut self.pending {
                    let mut idx = 0;
                    while idx < list.len() {
                        if list[idx].reg == reg {
                            let removed = list.remove(idx);
                            if let Some(v_reg) = context
                                .arena
                                .operand(removed.value)
                                .and_then(|o| o.register())
                            {
                                self.free_shadows.push(v_reg.index);
                            }
                            if let Some(g_op) = removed.guard {
                                if let Some(g_reg) =
                                    context.arena.operand(g_op).and_then(|o| o.register())
                                {
                                    self.free_shadows.push(g_reg.index);
                                }
                            }
                        } else {
                            idx += 1;
                        }
                    }
                }
                None
            };

            self.pending[barrier].push(DeferredWrite {
                reg,
                value: local,
                guard,
            });
        }
    }
}
