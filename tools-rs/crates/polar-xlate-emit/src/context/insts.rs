// SPDX-License-Identifier: MIT
//! IR instruction builder methods on [`EmitterContext`] (`EmitterContextInsts.cs`).
//!
//! Includes Polar `nxnative:` builders:
//! - `NX-101`: [`EmitterContext::subgroup_barrier`] (`Instruction::SUBGROUP_BARRIER`)
//! - `NX-102`: [`EmitterContext::fp_hyperbolic_tangent`] (`Instruction::FP32 | Instruction::HYPERBOLIC_TANGENT`)

use polar_xlate_ir::{
    Instruction, IoVariable, NodeId, OperandId, OperandType, SamplerType, SetBindingPair,
    StorageKind, TextureFlags, TextureFormat,
};

use super::EmitterContext;

impl EmitterContext<'_> {
    // ---- Atomics (raw operand form) ----

    pub fn atomic_add_raw(
        &mut self,
        storage_kind: StorageKind,
        a: OperandId,
        b: OperandId,
        c: OperandId,
    ) -> OperandId {
        let dest = self.local();
        self.add_storage(Instruction::ATOMIC_ADD, storage_kind, dest, &[a, b, c])
    }

    pub fn atomic_and_raw(
        &mut self,
        storage_kind: StorageKind,
        a: OperandId,
        b: OperandId,
        c: OperandId,
    ) -> OperandId {
        let dest = self.local();
        self.add_storage(Instruction::ATOMIC_AND, storage_kind, dest, &[a, b, c])
    }

    pub fn atomic_compare_and_swap_raw(
        &mut self,
        storage_kind: StorageKind,
        a: OperandId,
        b: OperandId,
        c: OperandId,
        d: OperandId,
    ) -> OperandId {
        let dest = self.local();
        self.add_storage(
            Instruction::ATOMIC_COMPARE_AND_SWAP,
            storage_kind,
            dest,
            &[a, b, c, d],
        )
    }

    pub fn atomic_max_s32_raw(
        &mut self,
        storage_kind: StorageKind,
        a: OperandId,
        b: OperandId,
        c: OperandId,
    ) -> OperandId {
        let dest = self.local();
        self.add_storage(Instruction::ATOMIC_MAX_S32, storage_kind, dest, &[a, b, c])
    }

    pub fn atomic_max_u32_raw(
        &mut self,
        storage_kind: StorageKind,
        a: OperandId,
        b: OperandId,
        c: OperandId,
    ) -> OperandId {
        let dest = self.local();
        self.add_storage(Instruction::ATOMIC_MAX_U32, storage_kind, dest, &[a, b, c])
    }

    pub fn atomic_min_s32_raw(
        &mut self,
        storage_kind: StorageKind,
        a: OperandId,
        b: OperandId,
        c: OperandId,
    ) -> OperandId {
        let dest = self.local();
        self.add_storage(Instruction::ATOMIC_MIN_S32, storage_kind, dest, &[a, b, c])
    }

    pub fn atomic_min_u32_raw(
        &mut self,
        storage_kind: StorageKind,
        a: OperandId,
        b: OperandId,
        c: OperandId,
    ) -> OperandId {
        let dest = self.local();
        self.add_storage(Instruction::ATOMIC_MIN_U32, storage_kind, dest, &[a, b, c])
    }

    pub fn atomic_or_raw(
        &mut self,
        storage_kind: StorageKind,
        a: OperandId,
        b: OperandId,
        c: OperandId,
    ) -> OperandId {
        let dest = self.local();
        self.add_storage(Instruction::ATOMIC_OR, storage_kind, dest, &[a, b, c])
    }

    pub fn atomic_swap_raw(
        &mut self,
        storage_kind: StorageKind,
        a: OperandId,
        b: OperandId,
        c: OperandId,
    ) -> OperandId {
        let dest = self.local();
        self.add_storage(Instruction::ATOMIC_SWAP, storage_kind, dest, &[a, b, c])
    }

    pub fn atomic_xor_raw(
        &mut self,
        storage_kind: StorageKind,
        a: OperandId,
        b: OperandId,
        c: OperandId,
    ) -> OperandId {
        let dest = self.local();
        self.add_storage(Instruction::ATOMIC_XOR, storage_kind, dest, &[a, b, c])
    }

    // ---- Atomics (binding form) ----

    pub fn atomic_add(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        e1: OperandId,
        value: OperandId,
    ) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(
            Instruction::ATOMIC_ADD,
            storage_kind,
            dest,
            &[cb, e0, e1, value],
        )
    }

    pub fn atomic_and(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        e1: OperandId,
        value: OperandId,
    ) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(
            Instruction::ATOMIC_AND,
            storage_kind,
            dest,
            &[cb, e0, e1, value],
        )
    }

    pub fn atomic_compare_and_swap_1(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        compare: OperandId,
        value: OperandId,
    ) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(
            Instruction::ATOMIC_COMPARE_AND_SWAP,
            storage_kind,
            dest,
            &[cb, e0, compare, value],
        )
    }

    pub fn atomic_compare_and_swap(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        e1: OperandId,
        compare: OperandId,
        value: OperandId,
    ) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(
            Instruction::ATOMIC_COMPARE_AND_SWAP,
            storage_kind,
            dest,
            &[cb, e0, e1, compare, value],
        )
    }

    pub fn atomic_max_s32(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        e1: OperandId,
        value: OperandId,
    ) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(
            Instruction::ATOMIC_MAX_S32,
            storage_kind,
            dest,
            &[cb, e0, e1, value],
        )
    }

    pub fn atomic_max_u32(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        e1: OperandId,
        value: OperandId,
    ) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(
            Instruction::ATOMIC_MAX_U32,
            storage_kind,
            dest,
            &[cb, e0, e1, value],
        )
    }

    pub fn atomic_min_s32(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        e1: OperandId,
        value: OperandId,
    ) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(
            Instruction::ATOMIC_MIN_S32,
            storage_kind,
            dest,
            &[cb, e0, e1, value],
        )
    }

    pub fn atomic_min_u32(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        e1: OperandId,
        value: OperandId,
    ) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(
            Instruction::ATOMIC_MIN_U32,
            storage_kind,
            dest,
            &[cb, e0, e1, value],
        )
    }

    pub fn atomic_or(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        e1: OperandId,
        value: OperandId,
    ) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(
            Instruction::ATOMIC_OR,
            storage_kind,
            dest,
            &[cb, e0, e1, value],
        )
    }

    pub fn atomic_swap(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        e1: OperandId,
        value: OperandId,
    ) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(
            Instruction::ATOMIC_SWAP,
            storage_kind,
            dest,
            &[cb, e0, e1, value],
        )
    }

    pub fn atomic_xor(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        e1: OperandId,
        value: OperandId,
    ) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(
            Instruction::ATOMIC_XOR,
            storage_kind,
            dest,
            &[cb, e0, e1, value],
        )
    }

    // ---- Ballot, Barriers & Bitwise ----

    pub fn ballot(&mut self, a: OperandId, index: i32) -> OperandId {
        let dest = self.local();
        self.add_indexed(Instruction::BALLOT, index, dest, &[a])
    }

    pub fn barrier(&mut self) -> NodeId {
        self.add_void(Instruction::BARRIER, &[])
    }

    /// Subgroup-scope control barrier (`NX-101`: SPIR-V `OpControlBarrier` with Subgroup scope).
    pub fn subgroup_barrier(&mut self) -> NodeId {
        self.add_void(Instruction::SUBGROUP_BARRIER, &[])
    }

    pub fn bit_count(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::BIT_COUNT, dest, &[a])
    }

    pub fn bitfield_extract_s32(&mut self, a: OperandId, b: OperandId, c: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::BITFIELD_EXTRACT_S32, dest, &[a, b, c])
    }

    pub fn bitfield_extract_u32(&mut self, a: OperandId, b: OperandId, c: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::BITFIELD_EXTRACT_U32, dest, &[a, b, c])
    }

    pub fn bitfield_insert(
        &mut self,
        a: OperandId,
        b: OperandId,
        c: OperandId,
        d: OperandId,
    ) -> OperandId {
        let dest = self.local();
        self.add(Instruction::BITFIELD_INSERT, dest, &[a, b, c, d])
    }

    pub fn bitfield_reverse(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::BITFIELD_REVERSE, dest, &[a])
    }

    pub fn bitwise_and(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::BITWISE_AND, dest, &[a, b])
    }

    pub fn bitwise_xor(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::BITWISE_EXCLUSIVE_OR, dest, &[a, b])
    }

    pub fn bitwise_not_cond(&mut self, a: OperandId, invert: bool) -> OperandId {
        if invert {
            self.bitwise_not(a)
        } else {
            a
        }
    }

    pub fn bitwise_not(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::BITWISE_NOT, dest, &[a])
    }

    pub fn bitwise_or(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::BITWISE_OR, dest, &[a, b])
    }

    // ---- Branches, Calls, Select, Copy, Discard, Geometry Emit ----

    pub fn branch(&mut self, label: OperandId) -> OperandId {
        self.add(Instruction::BRANCH, label, &[])
    }

    pub fn branch_if_false(&mut self, label: OperandId, cond: OperandId) -> OperandId {
        self.add(Instruction::BRANCH_IF_FALSE, label, &[cond])
    }

    pub fn branch_if_true(&mut self, label: OperandId, cond: OperandId) -> OperandId {
        self.add(Instruction::BRANCH_IF_TRUE, label, &[cond])
    }

    pub fn call(&mut self, func_id: i32, returns: bool, args: &[OperandId]) -> OperandId {
        let mut sources = Vec::with_capacity(args.len() + 1);
        sources.push(self.const_i32(func_id));
        sources.extend_from_slice(args);
        let dest = if returns {
            self.local()
        } else {
            OperandId::NONE
        };
        self.add(Instruction::CALL, dest, &sources)
    }

    pub fn conditional_select(
        &mut self,
        cond: OperandId,
        true_val: OperandId,
        false_val: OperandId,
    ) -> OperandId {
        let dest = self.local();
        self.add(
            Instruction::CONDITIONAL_SELECT,
            dest,
            &[cond, true_val, false_val],
        )
    }

    pub fn copy_to_local(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::COPY, dest, &[a])
    }

    /// Emit `Copy(dest, src)`, silently dropping writes to constant operands (`RZ`/`URZ`/`PT`/`UPT`).
    pub fn copy(&mut self, dest: OperandId, src: OperandId) {
        if self
            .arena
            .operand(dest)
            .is_none_or(|op| op.ty == OperandType::Constant)
        {
            return;
        }
        self.add(Instruction::COPY, dest, &[src]);
    }

    pub fn discard(&mut self) -> NodeId {
        self.add_void(Instruction::DISCARD, &[])
    }

    pub fn emit_vertex(&mut self) {
        if self.vertex_as_compute {
            let vac_info = self.resource_manager.as_deref().and_then(|rm| {
                let res = rm.reservations.as_ref()?;
                if !res.geometry_input_fixed {
                    return None;
                }
                let max_out = self.env.as_ref()?.definitions.max_output_vertices;
                Some((
                    rm.local_geometry_output_vertex_count_memory_id,
                    rm.local_geometry_primitive_open_memory_id,
                    max_out,
                ))
            });
            if let Some((out_vtx_cnt_id, prim_open_id, max_output_vertices)) = vac_info {
                let end = self.label();
                let count = self.load_binding(StorageKind::LocalMemory, out_vtx_cnt_id);
                let c_max = self.const_i32(max_output_vertices);
                let oob = self.icompare_greater_or_equal_unsigned(count, c_max);
                self.branch_if_true(end, oob);
                let c1 = self.const_i32(1);
                self.store_binding(StorageKind::LocalMemory, prim_open_id, c1);
                self.add_void(Instruction::EMIT_VERTEX, &[]);
                self.mark_label(end);
                return;
            }
        }
        self.add_void(Instruction::EMIT_VERTEX, &[]);
    }

    pub fn end_primitive(&mut self) {
        if self.vertex_as_compute {
            let prim_open_id = self.resource_manager.as_deref().and_then(|rm| {
                let res = rm.reservations.as_ref()?;
                res.geometry_input_fixed
                    .then_some(rm.local_geometry_primitive_open_memory_id)
            });
            if let Some(prim_open_id) = prim_open_id {
                let end = self.label();
                let open = self.load_binding(StorageKind::LocalMemory, prim_open_id);
                let c0 = self.const_i32(0);
                let is_closed = self.icompare_equal(open, c0);
                self.branch_if_true(end, is_closed);
                let c0 = self.const_i32(0);
                self.store_binding(StorageKind::LocalMemory, prim_open_id, c0);
                self.add_void(Instruction::END_PRIMITIVE, &[]);
                self.mark_label(end);
                return;
            }
        }
        self.add_void(Instruction::END_PRIMITIVE, &[]);
    }

    // ---- Bit Search ----

    pub fn find_lsb(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::FIND_LSB, dest, &[a])
    }

    pub fn find_msb_s32(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::FIND_MSB_S32, dest, &[a])
    }

    pub fn find_msb_u32(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::FIND_MSB_U32, dest, &[a])
    }

    // ---- Floating-Point Conversions & Arithmetic ----

    pub fn fp32_convert_to_fp64(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::CONVERT_FP32_TO_FP64, dest, &[a])
    }

    pub fn fp64_convert_to_fp32(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::CONVERT_FP64_TO_FP32, dest, &[a])
    }

    pub fn fp32_convert_to_s32(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::CONVERT_FP32_TO_S32, dest, &[a])
    }

    pub fn fp32_convert_to_u32(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::CONVERT_FP32_TO_U32, dest, &[a])
    }

    pub fn fp64_convert_to_s32(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::CONVERT_FP64_TO_S32, dest, &[a])
    }

    pub fn fp64_convert_to_u32(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::CONVERT_FP64_TO_U32, dest, &[a])
    }

    pub fn fp_abs_neg_t(
        &mut self,
        a: OperandId,
        abs: bool,
        neg: bool,
        fp_type: Instruction,
    ) -> OperandId {
        let v = self.fp_absolute_cond_t(a, abs, fp_type);
        self.fp_negate_cond_t(v, neg, fp_type)
    }

    pub fn fp_abs_neg(&mut self, a: OperandId, abs: bool, neg: bool) -> OperandId {
        self.fp_abs_neg_t(a, abs, neg, Instruction::FP32)
    }

    pub fn fp_absolute_cond_t(
        &mut self,
        a: OperandId,
        abs: bool,
        fp_type: Instruction,
    ) -> OperandId {
        if abs {
            self.fp_absolute_t(a, fp_type)
        } else {
            a
        }
    }

    pub fn fp_absolute_t(&mut self, a: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::ABSOLUTE, dest, &[a])
    }

    pub fn fp_absolute(&mut self, a: OperandId) -> OperandId {
        self.fp_absolute_t(a, Instruction::FP32)
    }

    pub fn fp_add_t(&mut self, a: OperandId, b: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::ADD, dest, &[a, b])
    }

    pub fn fp_add(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.fp_add_t(a, b, Instruction::FP32)
    }

    pub fn fp_ceiling_t(&mut self, a: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::CEILING, dest, &[a])
    }

    pub fn fp_ceiling(&mut self, a: OperandId) -> OperandId {
        self.fp_ceiling_t(a, Instruction::FP32)
    }

    pub fn fp_compare_equal_t(
        &mut self,
        a: OperandId,
        b: OperandId,
        fp_type: Instruction,
    ) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::COMPARE_EQUAL, dest, &[a, b])
    }

    pub fn fp_compare_equal(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.fp_compare_equal_t(a, b, Instruction::FP32)
    }

    pub fn fp_compare_less_t(
        &mut self,
        a: OperandId,
        b: OperandId,
        fp_type: Instruction,
    ) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::COMPARE_LESS, dest, &[a, b])
    }

    pub fn fp_compare_less(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.fp_compare_less_t(a, b, Instruction::FP32)
    }

    pub fn fp_cosine(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::FP32 | Instruction::COSINE, dest, &[a])
    }

    pub fn fp_divide_t(&mut self, a: OperandId, b: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::DIVIDE, dest, &[a, b])
    }

    pub fn fp_divide(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.fp_divide_t(a, b, Instruction::FP32)
    }

    pub fn fp_exponent_b2(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::FP32 | Instruction::EXPONENT_B2, dest, &[a])
    }

    pub fn fp_floor_t(&mut self, a: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::FLOOR, dest, &[a])
    }

    pub fn fp_floor(&mut self, a: OperandId) -> OperandId {
        self.fp_floor_t(a, Instruction::FP32)
    }

    pub fn fp_fused_multiply_add_t(
        &mut self,
        a: OperandId,
        b: OperandId,
        c: OperandId,
        fp_type: Instruction,
    ) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::FUSED_MULTIPLY_ADD, dest, &[a, b, c])
    }

    pub fn fp_fused_multiply_add(&mut self, a: OperandId, b: OperandId, c: OperandId) -> OperandId {
        self.fp_fused_multiply_add_t(a, b, c, Instruction::FP32)
    }

    pub fn fp_logarithm_b2(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::FP32 | Instruction::LOGARITHM_B2, dest, &[a])
    }

    pub fn fp_maximum_t(&mut self, a: OperandId, b: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::MAXIMUM, dest, &[a, b])
    }

    pub fn fp_maximum(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.fp_maximum_t(a, b, Instruction::FP32)
    }

    pub fn fp_minimum_t(&mut self, a: OperandId, b: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::MINIMUM, dest, &[a, b])
    }

    pub fn fp_minimum(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.fp_minimum_t(a, b, Instruction::FP32)
    }

    pub fn fp_modulo_t(&mut self, a: OperandId, b: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::MODULO, dest, &[a, b])
    }

    pub fn fp_modulo(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.fp_modulo_t(a, b, Instruction::FP32)
    }

    pub fn fp_multiply_t(&mut self, a: OperandId, b: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::MULTIPLY, dest, &[a, b])
    }

    pub fn fp_multiply(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.fp_multiply_t(a, b, Instruction::FP32)
    }

    pub fn fp_negate_cond_t(&mut self, a: OperandId, neg: bool, fp_type: Instruction) -> OperandId {
        if neg {
            self.fp_negate_t(a, fp_type)
        } else {
            a
        }
    }

    pub fn fp_negate_t(&mut self, a: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::NEGATE, dest, &[a])
    }

    pub fn fp_negate(&mut self, a: OperandId) -> OperandId {
        self.fp_negate_t(a, Instruction::FP32)
    }

    pub fn fp_reciprocal_t(&mut self, a: OperandId, fp_type: Instruction) -> OperandId {
        let one = if fp_type == Instruction::FP64 {
            self.pack_double_2x32_const(1.0)
        } else {
            self.const_f32(1.0)
        };
        self.fp_divide_t(one, a, fp_type)
    }

    pub fn fp_reciprocal(&mut self, a: OperandId) -> OperandId {
        self.fp_reciprocal_t(a, Instruction::FP32)
    }

    pub fn fp_reciprocal_square_root_t(&mut self, a: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::RECIPROCAL_SQUARE_ROOT, dest, &[a])
    }

    pub fn fp_reciprocal_square_root(&mut self, a: OperandId) -> OperandId {
        self.fp_reciprocal_square_root_t(a, Instruction::FP32)
    }

    pub fn fp_round_t(&mut self, a: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::ROUND, dest, &[a])
    }

    pub fn fp_round(&mut self, a: OperandId) -> OperandId {
        self.fp_round_t(a, Instruction::FP32)
    }

    pub fn fp_saturate_cond_t(
        &mut self,
        a: OperandId,
        sat: bool,
        fp_type: Instruction,
    ) -> OperandId {
        if sat {
            self.fp_saturate_t(a, fp_type)
        } else {
            a
        }
    }

    pub fn fp_saturate_t(&mut self, a: OperandId, fp_type: Instruction) -> OperandId {
        if fp_type == Instruction::FP64 {
            let zero = self.pack_double_2x32_const(0.0);
            let one = self.pack_double_2x32_const(1.0);
            let dest = self.local();
            self.add(fp_type | Instruction::CLAMP, dest, &[a, zero, one])
        } else {
            let zero = self.const_f32(0.0);
            let one = self.const_f32(1.0);
            let dest = self.local();
            self.add(fp_type | Instruction::CLAMP, dest, &[a, zero, one])
        }
    }

    pub fn fp_saturate(&mut self, a: OperandId) -> OperandId {
        self.fp_saturate_t(a, Instruction::FP32)
    }

    pub fn fp_sine(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::FP32 | Instruction::SINE, dest, &[a])
    }

    /// Hyperbolic tangent (`NX-102`: Ampere `MUFU.TANH`).
    pub fn fp_hyperbolic_tangent(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(
            Instruction::FP32 | Instruction::HYPERBOLIC_TANGENT,
            dest,
            &[a],
        )
    }

    pub fn fp_square_root(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::FP32 | Instruction::SQUARE_ROOT, dest, &[a])
    }

    pub fn fp_subtract_t(&mut self, a: OperandId, b: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::SUBTRACT, dest, &[a, b])
    }

    pub fn fp_subtract(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.fp_subtract_t(a, b, Instruction::FP32)
    }

    pub fn fp_truncate_t(&mut self, a: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::TRUNCATE, dest, &[a])
    }

    pub fn fp_truncate(&mut self, a: OperandId) -> OperandId {
        self.fp_truncate_t(a, Instruction::FP32)
    }

    pub fn fp_swizzle_add(&mut self, a: OperandId, b: OperandId, mask: i32) -> OperandId {
        let dest = self.local();
        let c_mask = self.const_i32(mask);
        self.add(Instruction::SWIZZLE_ADD, dest, &[a, b, c_mask])
    }

    // ---- FSI & Memory Barriers ----

    pub fn fsi_begin(&mut self) -> NodeId {
        self.add_void(Instruction::FSI_BEGIN, &[])
    }

    pub fn fsi_end(&mut self) -> NodeId {
        self.add_void(Instruction::FSI_END, &[])
    }

    pub fn group_memory_barrier(&mut self) -> NodeId {
        self.add_void(Instruction::GROUP_MEMORY_BARRIER, &[])
    }

    pub fn memory_barrier(&mut self) -> NodeId {
        self.add_void(Instruction::MEMORY_BARRIER, &[])
    }

    // ---- Integer Arithmetic, Comparisons & Conversions ----

    pub fn iabs_neg(&mut self, a: OperandId, abs: bool, neg: bool) -> OperandId {
        let v = self.iabsolute_cond(a, abs);
        self.inegate_cond(v, neg)
    }

    pub fn iabsolute_cond(&mut self, a: OperandId, abs: bool) -> OperandId {
        if abs {
            self.iabsolute(a)
        } else {
            a
        }
    }

    pub fn iabsolute(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::ABSOLUTE, dest, &[a])
    }

    pub fn iadd(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::ADD, dest, &[a, b])
    }

    pub fn iclamp_s32(&mut self, a: OperandId, b: OperandId, c: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::CLAMP, dest, &[a, b, c])
    }

    pub fn iclamp_u32(&mut self, a: OperandId, b: OperandId, c: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::CLAMP_U32, dest, &[a, b, c])
    }

    pub fn icompare_equal(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::COMPARE_EQUAL, dest, &[a, b])
    }

    pub fn icompare_greater(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::COMPARE_GREATER, dest, &[a, b])
    }

    pub fn icompare_greater_or_equal(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::COMPARE_GREATER_OR_EQUAL, dest, &[a, b])
    }

    pub fn icompare_greater_or_equal_unsigned(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::COMPARE_GREATER_OR_EQUAL_U32, dest, &[a, b])
    }

    pub fn icompare_greater_unsigned(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::COMPARE_GREATER_U32, dest, &[a, b])
    }

    pub fn icompare_less(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::COMPARE_LESS, dest, &[a, b])
    }

    pub fn icompare_less_or_equal(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::COMPARE_LESS_OR_EQUAL, dest, &[a, b])
    }

    pub fn icompare_less_or_equal_unsigned(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::COMPARE_LESS_OR_EQUAL_U32, dest, &[a, b])
    }

    pub fn icompare_less_unsigned(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::COMPARE_LESS_U32, dest, &[a, b])
    }

    pub fn icompare_not_equal(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::COMPARE_NOT_EQUAL, dest, &[a, b])
    }

    pub fn iconvert_s32_to_fp32(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::CONVERT_S32_TO_FP32, dest, &[a])
    }

    pub fn iconvert_s32_to_fp64(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::CONVERT_S32_TO_FP64, dest, &[a])
    }

    pub fn iconvert_u32_to_fp32(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::CONVERT_U32_TO_FP32, dest, &[a])
    }

    pub fn iconvert_u32_to_fp64(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::CONVERT_U32_TO_FP64, dest, &[a])
    }

    pub fn imaximum_s32(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::MAXIMUM, dest, &[a, b])
    }

    pub fn imaximum_u32(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::MAXIMUM_U32, dest, &[a, b])
    }

    pub fn iminimum_s32(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::MINIMUM, dest, &[a, b])
    }

    pub fn iminimum_u32(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::MINIMUM_U32, dest, &[a, b])
    }

    pub fn imultiply(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::MULTIPLY, dest, &[a, b])
    }

    pub fn inegate_cond(&mut self, a: OperandId, neg: bool) -> OperandId {
        if neg {
            self.inegate(a)
        } else {
            a
        }
    }

    pub fn inegate(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::NEGATE, dest, &[a])
    }

    pub fn isubtract(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::SUBTRACT, dest, &[a, b])
    }

    pub fn multiply_high_s32(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::MULTIPLY_HIGH_S32, dest, &[a, b])
    }

    pub fn multiply_high_u32(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::MULTIPLY_HIGH_U32, dest, &[a, b])
    }

    // ---- Images, NaN, Loads, Lod ----

    pub fn image_atomic(
        &mut self,
        ty: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        sources: &[OperandId],
    ) -> OperandId {
        let dest = self.local();
        self.add_texture(
            Instruction::IMAGE_ATOMIC,
            ty,
            format,
            flags,
            set_and_binding,
            0,
            &[dest],
            sources,
        );
        dest
    }

    #[allow(clippy::too_many_arguments)]
    pub fn image_load(
        &mut self,
        ty: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        comp_mask: i32,
        dests: &[OperandId],
        sources: &[OperandId],
    ) -> NodeId {
        self.add_texture(
            Instruction::IMAGE_LOAD,
            ty,
            format,
            flags,
            set_and_binding,
            comp_mask,
            dests,
            sources,
        )
    }

    pub fn image_store(
        &mut self,
        ty: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        sources: &[OperandId],
    ) -> NodeId {
        self.add_texture(
            Instruction::IMAGE_STORE,
            ty,
            format,
            flags,
            set_and_binding,
            0,
            &[],
            sources,
        )
    }

    pub fn is_nan_t(&mut self, a: OperandId, fp_type: Instruction) -> OperandId {
        let dest = self.local();
        self.add(fp_type | Instruction::IS_NAN, dest, &[a])
    }

    pub fn is_nan(&mut self, a: OperandId) -> OperandId {
        self.is_nan_t(a, Instruction::FP32)
    }

    pub fn load_raw(
        &mut self,
        storage_kind: StorageKind,
        e0: OperandId,
        e1: OperandId,
    ) -> OperandId {
        let dest = self.local();
        self.add_storage(Instruction::LOAD, storage_kind, dest, &[e0, e1])
    }

    pub fn load_binding(&mut self, storage_kind: StorageKind, binding: i32) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(Instruction::LOAD, storage_kind, dest, &[cb])
    }

    pub fn load_binding_1(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
    ) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(Instruction::LOAD, storage_kind, dest, &[cb, e0])
    }

    pub fn load_binding_2(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        e1: OperandId,
    ) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(Instruction::LOAD, storage_kind, dest, &[cb, e0, e1])
    }

    pub fn load_binding_3(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        e1: OperandId,
        e2: OperandId,
    ) -> OperandId {
        let dest = self.local();
        let cb = self.const_i32(binding);
        self.add_storage(Instruction::LOAD, storage_kind, dest, &[cb, e0, e1, e2])
    }

    pub fn load_io(
        &mut self,
        storage_kind: StorageKind,
        io_variable: IoVariable,
        prim_vertex: Option<OperandId>,
    ) -> OperandId {
        match prim_vertex {
            Some(pv) => self.load_binding_1(storage_kind, io_variable as i32, pv),
            None => self.load_binding(storage_kind, io_variable as i32),
        }
    }

    pub fn load_io_elem(
        &mut self,
        storage_kind: StorageKind,
        io_variable: IoVariable,
        prim_vertex: Option<OperandId>,
        elem_index: OperandId,
    ) -> OperandId {
        match prim_vertex {
            Some(pv) => self.load_binding_2(storage_kind, io_variable as i32, pv, elem_index),
            None => self.load_binding_1(storage_kind, io_variable as i32, elem_index),
        }
    }

    pub fn load_io_array(
        &mut self,
        storage_kind: StorageKind,
        io_variable: IoVariable,
        prim_vertex: Option<OperandId>,
        array_index: OperandId,
        elem_index: OperandId,
    ) -> OperandId {
        match prim_vertex {
            Some(pv) => self.load_binding_3(
                storage_kind,
                io_variable as i32,
                pv,
                array_index,
                elem_index,
            ),
            None => self.load_binding_2(storage_kind, io_variable as i32, array_index, elem_index),
        }
    }

    pub fn lod(
        &mut self,
        ty: SamplerType,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        comp_index: i32,
        sources: &[OperandId],
    ) -> OperandId {
        let dest = self.local();
        self.add_texture(
            Instruction::LOD,
            ty,
            TextureFormat::Unknown,
            flags,
            set_and_binding,
            comp_index,
            &[dest],
            sources,
        );
        dest
    }

    // ---- Pack / Unpack ----

    pub fn pack_double_2x32_const(&mut self, value: f64) -> OperandId {
        let bits = value.to_bits();
        let lo = self.const_i32(bits as i32);
        let hi = self.const_i32((bits >> 32) as i32);
        let dest = self.local();
        self.add(Instruction::PACK_DOUBLE_2X32, dest, &[lo, hi])
    }

    pub fn pack_double_2x32(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::PACK_DOUBLE_2X32, dest, &[a, b])
    }

    pub fn pack_half_2x16(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::PACK_HALF_2X16, dest, &[a, b])
    }

    pub fn unpack_double_2x32_high(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add_indexed(Instruction::UNPACK_DOUBLE_2X32, 1, dest, &[a])
    }

    pub fn unpack_double_2x32_low(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add_indexed(Instruction::UNPACK_DOUBLE_2X32, 0, dest, &[a])
    }

    pub fn unpack_half_2x16_high(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add_indexed(Instruction::UNPACK_HALF_2X16, 1, dest, &[a])
    }

    pub fn unpack_half_2x16_low(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add_indexed(Instruction::UNPACK_HALF_2X16, 0, dest, &[a])
    }

    // ---- Return, Shifts, Shuffles ----

    pub fn return_void(&mut self) -> NodeId {
        self.add_void(Instruction::RETURN, &[])
    }

    pub fn return_value(&mut self, value: OperandId) -> NodeId {
        self.add_void(Instruction::RETURN, &[value])
    }

    pub fn shift_left(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::SHIFT_LEFT, dest, &[a, b])
    }

    pub fn shift_right_s32(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::SHIFT_RIGHT_S32, dest, &[a, b])
    }

    pub fn shift_right_u32(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::SHIFT_RIGHT_U32, dest, &[a, b])
    }

    pub fn shuffle(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::SHUFFLE, dest, &[a, b])
    }

    pub fn shuffle_pair(
        &mut self,
        a: OperandId,
        b: OperandId,
        c: OperandId,
    ) -> (OperandId, OperandId) {
        let d0 = self.local();
        let d1 = self.local();
        self.add_pair(Instruction::SHUFFLE, (d0, d1), &[a, b, c])
    }

    pub fn shuffle_down(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::SHUFFLE_DOWN, dest, &[a, b])
    }

    pub fn shuffle_down_pair(
        &mut self,
        a: OperandId,
        b: OperandId,
        c: OperandId,
    ) -> (OperandId, OperandId) {
        let d0 = self.local();
        let d1 = self.local();
        self.add_pair(Instruction::SHUFFLE_DOWN, (d0, d1), &[a, b, c])
    }

    pub fn shuffle_up(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::SHUFFLE_UP, dest, &[a, b])
    }

    pub fn shuffle_up_pair(
        &mut self,
        a: OperandId,
        b: OperandId,
        c: OperandId,
    ) -> (OperandId, OperandId) {
        let d0 = self.local();
        let d1 = self.local();
        self.add_pair(Instruction::SHUFFLE_UP, (d0, d1), &[a, b, c])
    }

    pub fn shuffle_xor(&mut self, a: OperandId, b: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::SHUFFLE_XOR, dest, &[a, b])
    }

    pub fn shuffle_xor_pair(
        &mut self,
        a: OperandId,
        b: OperandId,
        c: OperandId,
    ) -> (OperandId, OperandId) {
        let d0 = self.local();
        let d1 = self.local();
        self.add_pair(Instruction::SHUFFLE_XOR, (d0, d1), &[a, b, c])
    }

    // ---- Stores ----

    pub fn store_raw(
        &mut self,
        storage_kind: StorageKind,
        e0: OperandId,
        e1: OperandId,
        value: OperandId,
    ) {
        self.add_storage(
            Instruction::STORE,
            storage_kind,
            OperandId::NONE,
            &[e0, e1, value],
        );
    }

    pub fn store_binding(&mut self, storage_kind: StorageKind, binding: i32, value: OperandId) {
        let cb = self.const_i32(binding);
        self.add_storage(
            Instruction::STORE,
            storage_kind,
            OperandId::NONE,
            &[cb, value],
        );
    }

    pub fn store_binding_1(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        value: OperandId,
    ) {
        let cb = self.const_i32(binding);
        self.add_storage(
            Instruction::STORE,
            storage_kind,
            OperandId::NONE,
            &[cb, e0, value],
        );
    }

    pub fn store_binding_2(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: OperandId,
        e1: OperandId,
        value: OperandId,
    ) {
        let cb = self.const_i32(binding);
        self.add_storage(
            Instruction::STORE,
            storage_kind,
            OperandId::NONE,
            &[cb, e0, e1, value],
        );
    }

    pub fn store_io(
        &mut self,
        storage_kind: StorageKind,
        io_variable: IoVariable,
        invocation_id: Option<OperandId>,
        value: OperandId,
    ) {
        let c_var = self.const_i32(io_variable as i32);
        match invocation_id {
            Some(inv) => {
                self.add_storage(
                    Instruction::STORE,
                    storage_kind,
                    OperandId::NONE,
                    &[c_var, inv, value],
                );
            }
            None => {
                self.add_storage(
                    Instruction::STORE,
                    storage_kind,
                    OperandId::NONE,
                    &[c_var, value],
                );
            }
        }
    }

    pub fn store_io_elem(
        &mut self,
        storage_kind: StorageKind,
        io_variable: IoVariable,
        invocation_id: Option<OperandId>,
        elem_index: OperandId,
        value: OperandId,
    ) {
        let c_var = self.const_i32(io_variable as i32);
        match invocation_id {
            Some(inv) => {
                self.add_storage(
                    Instruction::STORE,
                    storage_kind,
                    OperandId::NONE,
                    &[c_var, inv, elem_index, value],
                );
            }
            None => {
                self.add_storage(
                    Instruction::STORE,
                    storage_kind,
                    OperandId::NONE,
                    &[c_var, elem_index, value],
                );
            }
        }
    }

    pub fn store_io_array(
        &mut self,
        storage_kind: StorageKind,
        io_variable: IoVariable,
        invocation_id: Option<OperandId>,
        array_index: OperandId,
        elem_index: OperandId,
        value: OperandId,
    ) {
        let c_var = self.const_i32(io_variable as i32);
        match invocation_id {
            Some(inv) => {
                self.add_storage(
                    Instruction::STORE,
                    storage_kind,
                    OperandId::NONE,
                    &[c_var, inv, array_index, elem_index, value],
                );
            }
            None => {
                self.add_storage(
                    Instruction::STORE,
                    storage_kind,
                    OperandId::NONE,
                    &[c_var, array_index, elem_index, value],
                );
            }
        }
    }

    // ---- Texture Sampling & Queries ----

    pub fn texture_sample(
        &mut self,
        ty: SamplerType,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        comp_mask: i32,
        dests: &[OperandId],
        sources: &[OperandId],
    ) -> NodeId {
        self.add_texture(
            Instruction::TEXTURE_SAMPLE,
            ty,
            TextureFormat::Unknown,
            flags,
            set_and_binding,
            comp_mask,
            dests,
            sources,
        )
    }

    pub fn texture_query_samples(
        &mut self,
        ty: SamplerType,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        sources: &[OperandId],
    ) -> OperandId {
        let dest = self.local();
        self.add_texture(
            Instruction::TEXTURE_QUERY_SAMPLES,
            ty,
            TextureFormat::Unknown,
            flags,
            set_and_binding,
            0,
            &[dest],
            sources,
        );
        dest
    }

    pub fn texture_query_size(
        &mut self,
        ty: SamplerType,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        comp_index: i32,
        sources: &[OperandId],
    ) -> OperandId {
        let dest = self.local();
        self.add_texture(
            Instruction::TEXTURE_QUERY_SIZE,
            ty,
            TextureFormat::Unknown,
            flags,
            set_and_binding,
            comp_index,
            &[dest],
            sources,
        );
        dest
    }

    // ---- Warp Votes ----

    pub fn vote_all(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::VOTE_ALL, dest, &[a])
    }

    pub fn vote_all_equal(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::VOTE_ALL_EQUAL, dest, &[a])
    }

    pub fn vote_any(&mut self, a: OperandId) -> OperandId {
        let dest = self.local();
        self.add(Instruction::VOTE_ANY, dest, &[a])
    }
}
