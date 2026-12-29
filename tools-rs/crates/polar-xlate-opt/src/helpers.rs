// SPDX-License-Identifier: MIT
//! Built-in helper function generator (`HelperFunctionManager.cs`).
//!
//! Includes all 5 Polar `nxnative:` patches:
//! - `get_function(id)` returning `None` for out-of-range/untranslated shader functions
//! - `dmsh_hmma16816_f16` Ampere tensor HMMA helper (`HMMA_IN_ARGUMENTS = 17`)
//! - `dmsh_tg_fence` workgroup-scope memory fence for `SharedMemoryFence`
//! - `dmsh_shared_store8_{id}` / `dmsh_shared_store16_{id}` Metal-rewrite contract names
//! - CAS retry loop feeding `cas_result` back into `old_value` (PR #1796)
//! - 64-lane subgroup-aware warp shuffle helpers (`subgroup_size > 32`)

use std::collections::BTreeMap;

use polar_xlate_ir::{
    FuncId, Instruction, IoVariable, IrArena, IrFunction, NodeId, OperandId, ShaderStage,
    StorageKind, SupportBufferField, XlateError, XlateResult,
};

use crate::ssa::ControlFlowGraph;

/// Number of input arguments to `dmsh_hmma16816_f16` (`TensorPass.HmmaInArguments`).
pub const HMMA_IN_ARGUMENTS: i32 = 17;

/// Reserved SPIR-V function name for the workgroup shared-memory fence helper (`nxnative`).
pub const SHARED_FENCE_NAME: &str = "dmsh_tg_fence";

/// Built-in helper function identifiers (`HelperFunctionName.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(i32)]
pub enum HelperFunctionName {
    Invalid = 0,
    ConvertDoubleToFloat = 1,
    ConvertFloatToDouble = 2,
    Hmma16816F16 = 3,
    SharedFence = 4,
    SharedAtomicMaxS32 = 5,
    SharedAtomicMinS32 = 6,
    SharedStore8 = 7,
    SharedStore16 = 8,
    Shuffle = 9,
    ShuffleDown = 10,
    ShuffleUp = 11,
    ShuffleXor = 12,
    TexelFetchScale = 13,
    TextureSizeUnscale = 14,
}

/// Manages synthetic helper functions appended to a shader's function table (`HelperFunctionManager.cs`).
#[derive(Debug, Clone)]
pub struct HelperFunctionManager {
    function_list: Vec<FuncId>,
    function_ids: BTreeMap<i32, usize>,
    stage: ShaderStage,
}

impl HelperFunctionManager {
    pub fn new(function_list: Vec<FuncId>, stage: ShaderStage) -> Self {
        Self {
            function_list,
            function_ids: BTreeMap::new(),
            stage,
        }
    }

    #[inline]
    pub fn functions(&self) -> &[FuncId] {
        &self.function_list
    }

    #[inline]
    pub fn set_function(&mut self, index: usize, func_id: FuncId) {
        if let Some(slot) = self.function_list.get_mut(index) {
            *slot = func_id;
        }
    }

    #[inline]
    pub fn into_functions(self) -> Vec<FuncId> {
        self.function_list
    }

    #[inline]
    pub fn add_function(&mut self, func_id: FuncId) -> usize {
        let id = self.function_list.len();
        self.function_list.push(func_id);
        id
    }

    /// Polar `nxnative`: return a function handle by its table index, or `None` if not yet translated.
    #[inline]
    pub fn get_function(&self, function_id: i32) -> Option<FuncId> {
        if function_id < 0 {
            return None;
        }
        self.function_list.get(function_id as usize).copied()
    }

    pub fn get_or_create_function_id(
        &mut self,
        arena: &mut IrArena,
        name: HelperFunctionName,
    ) -> XlateResult<usize> {
        let key = name as i32;
        if let Some(&id) = self.function_ids.get(&key) {
            return Ok(id);
        }

        let func = match name {
            HelperFunctionName::ConvertDoubleToFloat => generate_convert_double_to_float(arena),
            HelperFunctionName::ConvertFloatToDouble => generate_convert_float_to_double(arena),
            HelperFunctionName::TexelFetchScale => generate_texel_fetch_scale(arena, self.stage),
            HelperFunctionName::TextureSizeUnscale => {
                generate_texture_size_unscale(arena, self.stage)
            }
            HelperFunctionName::SharedFence => generate_shared_fence(arena),
            _ => {
                return Err(XlateError::InvalidInput(format!(
                    "invalid helper function name {name:?}"
                )));
            }
        };

        let func_id = arena.alloc_function(func);
        let id = self.add_function(func_id);
        self.function_ids.insert(key, id);
        Ok(id)
    }

    pub fn get_or_create_function_id_with_mem(
        &mut self,
        arena: &mut IrArena,
        name: HelperFunctionName,
        mem_id: i32,
    ) -> XlateResult<usize> {
        let key = (name as i32) | (mem_id << 16);
        if let Some(&id) = self.function_ids.get(&key) {
            return Ok(id);
        }

        let func = match name {
            HelperFunctionName::SharedAtomicMaxS32 => {
                generate_shared_atomic_signed(arena, mem_id, false)
            }
            HelperFunctionName::SharedAtomicMinS32 => {
                generate_shared_atomic_signed(arena, mem_id, true)
            }
            HelperFunctionName::SharedStore8 => generate_shared_store(arena, mem_id, 8),
            HelperFunctionName::SharedStore16 => generate_shared_store(arena, mem_id, 16),
            HelperFunctionName::Hmma16816F16 => generate_hmma16816_f16(arena, mem_id),
            _ => {
                return Err(XlateError::InvalidInput(format!(
                    "invalid indexed helper function name {name:?}"
                )));
            }
        };

        let func_id = arena.alloc_function(func);
        let id = self.add_function(func_id);
        self.function_ids.insert(key, id);
        Ok(id)
    }

    pub fn get_or_create_shuffle_function_id(
        &mut self,
        arena: &mut IrArena,
        name: HelperFunctionName,
        subgroup_size: i32,
    ) -> XlateResult<usize> {
        let key = name as i32;
        if let Some(&id) = self.function_ids.get(&key) {
            return Ok(id);
        }

        let func = match name {
            HelperFunctionName::Shuffle => generate_shuffle(arena, subgroup_size),
            HelperFunctionName::ShuffleDown => generate_shuffle_down(arena, subgroup_size),
            HelperFunctionName::ShuffleUp => generate_shuffle_up(arena, subgroup_size),
            HelperFunctionName::ShuffleXor => generate_shuffle_xor(arena, subgroup_size),
            _ => {
                return Err(XlateError::InvalidInput(format!(
                    "invalid shuffle helper function name {name:?}"
                )));
            }
        };

        let func_id = arena.alloc_function(func);
        let id = self.add_function(func_id);
        self.function_ids.insert(key, id);
        Ok(id)
    }
}

/// Lightweight linear IR emitter used by helper function generators.
struct HelperBuilder<'a> {
    arena: &'a mut IrArena,
    ops: Vec<NodeId>,
}

impl<'a> HelperBuilder<'a> {
    fn new(arena: &'a mut IrArena) -> Self {
        Self {
            arena,
            ops: Vec::new(),
        }
    }

    fn finish(
        self,
        name: impl Into<String>,
        returns_value: bool,
        in_args: i32,
        out_args: i32,
    ) -> IrFunction {
        let cfg = ControlFlowGraph::create(self.arena, &self.ops);
        IrFunction::new(cfg.blocks, name, returns_value, in_args, out_args)
    }

    #[inline]
    fn arg(&mut self, index: i32) -> OperandId {
        self.arena.argument(index)
    }

    #[inline]
    fn c(&mut self, value: i32) -> OperandId {
        self.arena.const_i32(value)
    }

    #[inline]
    fn cf(&mut self, value: f32) -> OperandId {
        self.arena.const_f32(value)
    }

    #[inline]
    fn label(&mut self) -> OperandId {
        self.arena.label()
    }

    #[inline]
    fn local(&mut self) -> OperandId {
        self.arena.local()
    }

    fn emit_val(&mut self, inst: Instruction, sources: &[OperandId]) -> OperandId {
        let dst = self.arena.local();
        let node = self.arena.alloc_op(inst, dst, sources);
        self.ops.push(node);
        dst
    }

    fn emit_void(&mut self, inst: Instruction, dest: OperandId, sources: &[OperandId]) {
        let node = self.arena.alloc_op(inst, dest, sources);
        self.ops.push(node);
    }

    fn copy(&mut self, dest: OperandId, src: OperandId) {
        self.emit_void(Instruction::COPY, dest, &[src]);
    }

    fn mark_label(&mut self, label: OperandId) {
        self.emit_void(Instruction::MARK_LABEL, label, &[]);
    }

    fn branch_if_true(&mut self, label: OperandId, cond: OperandId) {
        self.emit_void(Instruction::BRANCH_IF_TRUE, label, &[cond]);
    }

    fn branch_if_false(&mut self, label: OperandId, cond: OperandId) {
        self.emit_void(Instruction::BRANCH_IF_FALSE, label, &[cond]);
    }

    fn ret_void(&mut self) {
        self.emit_void(Instruction::RETURN, OperandId::NONE, &[]);
    }

    fn ret_val(&mut self, value: OperandId) {
        self.emit_void(Instruction::RETURN, OperandId::NONE, &[value]);
    }

    fn group_memory_barrier(&mut self) {
        self.emit_void(Instruction::GROUP_MEMORY_BARRIER, OperandId::NONE, &[]);
    }

    fn subgroup_barrier(&mut self) {
        self.emit_void(Instruction::SUBGROUP_BARRIER, OperandId::NONE, &[]);
    }

    fn load_io(
        &mut self,
        storage_kind: StorageKind,
        io_var: IoVariable,
        extra: &[OperandId],
    ) -> OperandId {
        let mut sources = Vec::with_capacity(1 + extra.len());
        sources.push(self.c(io_var as i32));
        sources.extend_from_slice(extra);
        let dst = self.arena.local();
        let node = self
            .arena
            .alloc_storage_op(Instruction::LOAD, storage_kind, dst, &sources);
        self.ops.push(node);
        dst
    }

    fn load_indexed(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        indices: &[OperandId],
    ) -> OperandId {
        let mut sources = Vec::with_capacity(1 + indices.len());
        sources.push(self.c(binding));
        sources.extend_from_slice(indices);
        let dst = self.arena.local();
        let node = self
            .arena
            .alloc_storage_op(Instruction::LOAD, storage_kind, dst, &sources);
        self.ops.push(node);
        dst
    }

    fn store_indexed(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        index: OperandId,
        value: OperandId,
    ) {
        let bind_op = self.c(binding);
        let node = self.arena.alloc_storage_op(
            Instruction::STORE,
            storage_kind,
            OperandId::NONE,
            &[bind_op, index, value],
        );
        self.ops.push(node);
    }

    fn atomic_cas(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        word_offset: OperandId,
        expected: OperandId,
        desired: OperandId,
    ) -> OperandId {
        let bind_op = self.c(binding);
        let dst = self.arena.local();
        let node = self.arena.alloc_storage_op(
            Instruction::ATOMIC_COMPARE_AND_SWAP,
            storage_kind,
            dst,
            &[bind_op, word_offset, expected, desired],
        );
        self.ops.push(node);
        dst
    }

    fn unpack_half_2x16(&mut self, value: OperandId, index: i32) -> OperandId {
        let dst = self.arena.local();
        let node = self
            .arena
            .alloc_indexed_op(Instruction::UNPACK_HALF_2X16, index, dst, &[value]);
        self.ops.push(node);
        dst
    }

    fn iadd(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::ADD, &[a, b])
    }
    fn isub(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::SUBTRACT, &[a, b])
    }
    fn band(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::BITWISE_AND, &[a, b])
    }
    fn bor(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::BITWISE_OR, &[a, b])
    }
    fn bxor(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::BITWISE_EXCLUSIVE_OR, &[a, b])
    }
    fn bnot(&mut self, a: OperandId) -> OperandId {
        self.emit_val(Instruction::BITWISE_NOT, &[a])
    }
    fn shl(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::SHIFT_LEFT, &[a, b])
    }
    fn shr_u32(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::SHIFT_RIGHT_U32, &[a, b])
    }
    fn shr_s32(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::SHIFT_RIGHT_S32, &[a, b])
    }
    fn csel(&mut self, cond: OperandId, t: OperandId, f: OperandId) -> OperandId {
        self.emit_val(Instruction::CONDITIONAL_SELECT, &[cond, t, f])
    }
    fn icmpeq(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::COMPARE_EQUAL, &[a, b])
    }
    fn icmpne(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::COMPARE_NOT_EQUAL, &[a, b])
    }
    fn icmple_u32(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::COMPARE_LESS_OR_EQUAL_U32, &[a, b])
    }
    fn icmpge(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::COMPARE_GREATER_OR_EQUAL, &[a, b])
    }
    fn imin_s32(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::MINIMUM, &[a, b])
    }
    fn imax_s32(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::MAXIMUM, &[a, b])
    }
    fn find_msb_u32(&mut self, a: OperandId) -> OperandId {
        self.emit_val(Instruction::FIND_MSB_U32, &[a])
    }
    fn bfi(
        &mut self,
        base: OperandId,
        insert: OperandId,
        off: OperandId,
        cnt: OperandId,
    ) -> OperandId {
        self.emit_val(Instruction::BITFIELD_INSERT, &[base, insert, off, cnt])
    }
    fn shuffle(&mut self, value: OperandId, index: OperandId) -> OperandId {
        self.emit_val(Instruction::SHUFFLE, &[value, index])
    }
    fn fp_add(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::ADD | Instruction::FP32, &[a, b])
    }
    fn fp_mul(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::MULTIPLY | Instruction::FP32, &[a, b])
    }
    fn fp_div(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::DIVIDE | Instruction::FP32, &[a, b])
    }
    fn fp_mod(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::MODULO | Instruction::FP32, &[a, b])
    }
    fn fp_abs(&mut self, a: OperandId) -> OperandId {
        self.emit_val(Instruction::ABSOLUTE | Instruction::FP32, &[a])
    }
    fn fp_neg(&mut self, a: OperandId) -> OperandId {
        self.emit_val(Instruction::NEGATE | Instruction::FP32, &[a])
    }
    fn fp_fma(&mut self, a: OperandId, b: OperandId, c: OperandId) -> OperandId {
        self.emit_val(
            Instruction::FUSED_MULTIPLY_ADD | Instruction::FP32,
            &[a, b, c],
        )
    }
    fn fp_cmpeq(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::COMPARE_EQUAL | Instruction::FP32, &[a, b])
    }
    fn fp_cmplt(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::COMPARE_LESS | Instruction::FP32, &[a, b])
    }
    fn s32_to_fp32(&mut self, a: OperandId) -> OperandId {
        self.emit_val(Instruction::CONVERT_S32_TO_FP32, &[a])
    }
    fn fp32_to_s32(&mut self, a: OperandId) -> OperandId {
        self.emit_val(Instruction::CONVERT_FP32_TO_S32, &[a])
    }
    fn pack_half_2x16(&mut self, a: OperandId, b: OperandId) -> OperandId {
        self.emit_val(Instruction::PACK_HALF_2X16, &[a, b])
    }
}

fn generate_convert_double_to_float(arena: &mut IrArena) -> IrFunction {
    let mut b = HelperBuilder::new(arena);
    let value_low = b.arg(0);
    let value_high = b.arg(1);

    let mask22 = b.c((1 << 22) - 1);
    let mantissa_low = b.band(value_low, mask22);
    let c22 = b.c(22);
    let mut mantissa = b.shr_u32(value_low, c22);

    let m20 = b.c(0xf_ffff);
    let hi_low20 = b.band(value_high, m20);
    let c10 = b.c(10);
    let hi_shifted = b.shl(hi_low20, c10);
    mantissa = b.bor(mantissa, hi_shifted);
    let c1 = b.c(1);
    let c0 = b.c(0);
    let sticky = b.csel(mantissa_low, c1, c0);
    mantissa = b.bor(mantissa, sticky);

    let c20 = b.c(20);
    let exp_raw = b.shr_u32(value_high, c20);
    let m11 = b.c(0x7ff);
    let mut exp = b.band(exp_raw, m11);
    let c31 = b.c(31);
    let sign = b.shr_s32(value_high, c31);
    let c31_b = b.c(31);
    let result_sign = b.shl(sign, c31_b);

    let not_zero = b.bor(mantissa, exp);
    let lbl_not_zero = b.label();
    b.branch_if_true(lbl_not_zero, not_zero);
    b.ret_val(result_sign);
    b.mark_label(lbl_not_zero);

    let c7ff = b.c(0x7ff);
    let not_nan_or_inf = b.icmpne(exp, c7ff);

    let c_bit30 = b.c(0x4000_0000);
    mantissa = b.bor(mantissa, c_bit30);
    let c381 = b.c(0x381);
    exp = b.isub(exp, c381);

    let c7f = b.c(0x7f);
    let round_bits = b.band(mantissa, c7f);
    let c40 = b.c(0x40);
    let round_bits_xor64 = b.bxor(round_bits, c40);
    let c40_b = b.c(0x40);
    let mant_plus = b.iadd(mantissa, c40_b);
    let c7 = b.c(7);
    mantissa = b.shr_u32(mant_plus, c7);
    let c_neg1 = b.c(!0);
    let c_neg2 = b.c(!1);
    let tie_mask = b.csel(round_bits_xor64, c_neg1, c_neg2);
    mantissa = b.band(mantissa, tie_mask);

    let c0_b = b.c(0);
    exp = b.csel(mantissa, exp, c0_b);
    let cff = b.c(0xff);
    exp = b.csel(not_nan_or_inf, exp, cff);

    let c23 = b.c(23);
    let exp_shl = b.shl(exp, c23);
    let sum = b.iadd(mantissa, exp_shl);
    let result = b.iadd(sum, result_sign);
    b.ret_val(result);

    b.finish("ConvertDoubleToFloat", true, 2, 0)
}

fn generate_convert_float_to_double(arena: &mut IrArena) -> IrFunction {
    let mut b = HelperBuilder::new(arena);
    let value = b.arg(0);

    let m23 = b.c(0x7f_ffff);
    let mut mantissa = b.band(value, m23);
    let c23 = b.c(23);
    let exp_shr = b.shr_u32(value, c23);
    let m8 = b.c(0xff);
    let mut exp = b.band(exp_shr, m8);
    let c31 = b.c(31);
    let sign = b.shr_s32(value, c31);

    let cff = b.c(0xff);
    let not_nan_or_inf = b.icmpne(exp, cff);
    let c0 = b.c(0);
    let exp_not_zero = b.icmpne(exp, c0);
    let c0_b = b.c(0);
    let mant_zero = b.icmpeq(mantissa, c0_b);
    let not_denorm = b.bor(exp_not_zero, mant_zero);

    let c380 = b.c(0x380);
    exp = b.iadd(exp, c380);

    let c32 = b.c(32);
    let msb = b.find_msb_u32(mantissa);
    let shift_dist = b.isub(c32, msb);
    let c1 = b.c(1);
    let t1 = b.isub(c1, shift_dist);
    let c1_b = b.c(1);
    let norm_exp = b.isub(t1, c1_b);
    let norm_mant = b.shl(mantissa, shift_dist);

    let c7ff = b.c(0x7ff);
    exp = b.csel(not_nan_or_inf, exp, c7ff);
    exp = b.csel(not_denorm, exp, norm_exp);
    mantissa = b.csel(exp_not_zero, mantissa, norm_mant);

    let c29 = b.c(29);
    let result_low = b.shl(mantissa, c29);
    let c3 = b.c(3);
    let mut result_high = b.shr_u32(mantissa, c3);

    let c20 = b.c(20);
    let exp_shl = b.shl(exp, c20);
    result_high = b.iadd(result_high, exp_shl);
    let c31_b = b.c(31);
    let sign_shl = b.shl(sign, c31_b);
    result_high = b.iadd(result_high, sign_shl);

    let out_lo = b.arg(1);
    let out_hi = b.arg(2);
    b.copy(out_lo, result_low);
    b.copy(out_hi, result_high);
    b.ret_void();

    b.finish("ConvertFloatToDouble", false, 1, 2)
}

fn generate_shared_atomic_signed(arena: &mut IrArena, id: i32, is_min: bool) -> IrFunction {
    let mut b = HelperBuilder::new(arena);
    let word_offset = b.arg(0);
    let value = b.arg(1);

    let result = generate_shared_atomic_cas_loop(&mut b, word_offset, id, |b, mem_val| {
        if is_min {
            b.imin_s32(mem_val, value)
        } else {
            b.imax_s32(mem_val, value)
        }
    });
    b.ret_val(result);

    let name = format!("SharedAtomic{}_{id}", if is_min { "Min" } else { "Max" });
    b.finish(name, true, 2, 0)
}

/// Polar `nxnative`: Ampere HMMA.16816 FP16 helper `dmsh_hmma16816_f16`.
fn generate_hmma16816_f16(arena: &mut IrArena, id: i32) -> IrFunction {
    let mut b = HelperBuilder::new(arena);

    let lane = b.arg(0);
    let bse = b.arg(1);
    let c2 = b.c(2);
    let g = b.shr_u32(lane, c2);
    let c3 = b.c(3);
    let t = b.band(lane, c3);
    let c8 = b.c(8);
    let g8 = b.iadd(g, c8);

    let at = |b: &mut HelperBuilder<'_>, row: OperandId, word: i32| -> OperandId {
        let s3 = b.c(3);
        let row_s = b.shl(row, s3);
        let w = b.c(word);
        let tw = b.iadd(t, w);
        let inner = b.iadd(row_s, tw);
        b.iadd(bse, inner)
    };

    let idx_a0 = at(&mut b, g, 0);
    let arg2 = b.arg(2);
    b.store_indexed(StorageKind::SharedMemory, id, idx_a0, arg2);
    let idx_a1 = at(&mut b, g8, 0);
    let arg3 = b.arg(3);
    b.store_indexed(StorageKind::SharedMemory, id, idx_a1, arg3);
    let idx_a2 = at(&mut b, g, 4);
    let arg4 = b.arg(4);
    b.store_indexed(StorageKind::SharedMemory, id, idx_a2, arg4);
    let idx_a3 = at(&mut b, g8, 4);
    let arg5 = b.arg(5);
    b.store_indexed(StorageKind::SharedMemory, id, idx_a3, arg5);

    let c128_a = b.c(128);
    let b0_raw = at(&mut b, g, 0);
    let idx_b0 = b.iadd(c128_a, b0_raw);
    let arg6 = b.arg(6);
    b.store_indexed(StorageKind::SharedMemory, id, idx_b0, arg6);
    let c128_b = b.c(128);
    let b1_raw = at(&mut b, g, 4);
    let idx_b1 = b.iadd(c128_b, b1_raw);
    let arg7 = b.arg(7);
    b.store_indexed(StorageKind::SharedMemory, id, idx_b1, arg7);

    let ct = |b: &mut HelperBuilder<'_>, row: OperandId| -> OperandId {
        let s2 = b.c(2);
        let row_s = b.shl(row, s2);
        let rt = b.iadd(row_s, t);
        let c192 = b.c(192);
        let inner = b.iadd(c192, rt);
        b.iadd(bse, inner)
    };

    let idx_c0 = ct(&mut b, g);
    let arg8 = b.arg(8);
    b.store_indexed(StorageKind::SharedMemory, id, idx_c0, arg8);
    let idx_c1 = ct(&mut b, g8);
    let arg9 = b.arg(9);
    b.store_indexed(StorageKind::SharedMemory, id, idx_c1, arg9);

    b.subgroup_barrier();

    let mut d = [OperandId::NONE; 2];
    for (q, d_slot) in d.iter_mut().enumerate() {
        let row = if q == 0 { g } else { g8 };
        let cw = b.arg(8 + (q as i32));
        let mut acc = [b.unpack_half_2x16(cw, 0), b.unpack_half_2x16(cw, 1)];
        let s3 = b.c(3);
        let row_shl = b.shl(row, s3);
        let row_base = b.iadd(bse, row_shl);

        for (j, acc_j) in acc.iter_mut().enumerate() {
            let s1 = b.c(1);
            let t2 = b.shl(t, s1);
            let cj = b.c(j as i32);
            let col = b.iadd(t2, cj);
            let s3_c = b.c(3);
            let col_shl = b.shl(col, s3_c);
            let c128 = b.c(128);
            let col_off = b.iadd(c128, col_shl);
            let col_base = b.iadd(bse, col_off);

            for kw in 0..8 {
                let ckw_a = b.c(kw);
                let a_addr = b.iadd(row_base, ckw_a);
                let aw = b.load_indexed(StorageKind::SharedMemory, id, &[a_addr]);

                let ckw_b = b.c(kw);
                let b_addr = b.iadd(col_base, ckw_b);
                let bw = b.load_indexed(StorageKind::SharedMemory, id, &[b_addr]);

                let a_lo = b.unpack_half_2x16(aw, 0);
                let b_lo = b.unpack_half_2x16(bw, 0);
                *acc_j = b.fp_fma(a_lo, b_lo, *acc_j);

                let a_hi = b.unpack_half_2x16(aw, 1);
                let b_hi = b.unpack_half_2x16(bw, 1);
                *acc_j = b.fp_fma(a_hi, b_hi, *acc_j);
            }
        }

        *d_slot = b.pack_half_2x16(acc[0], acc[1]);
    }

    b.subgroup_barrier();

    let out_arg = b.arg(HMMA_IN_ARGUMENTS);
    b.copy(out_arg, d[1]);
    b.ret_val(d[0]);

    b.finish("dmsh_hmma16816_f16", true, HMMA_IN_ARGUMENTS, 1)
}

/// Polar `nxnative`: workgroup-scope memory fence `dmsh_tg_fence`.
fn generate_shared_fence(arena: &mut IrArena) -> IrFunction {
    let mut b = HelperBuilder::new(arena);
    b.group_memory_barrier();
    b.ret_void();
    b.finish(SHARED_FENCE_NAME, false, 0, 0)
}

/// Polar `nxnative`: byte/halfword shared store helper `dmsh_shared_store{8|16}_{id}`.
fn generate_shared_store(arena: &mut IrArena, id: i32, bit_size: i32) -> IrFunction {
    let mut b = HelperBuilder::new(arena);
    let offset = b.arg(0);
    let value = b.arg(1);

    let c2 = b.c(2);
    let word_offset = b.shr_u32(offset, c2);
    let bit_offset = get_bit_offset(&mut b, offset);

    generate_shared_atomic_cas_loop(&mut b, word_offset, id, |b, mem_val| {
        let bits = b.c(bit_size);
        b.bfi(mem_val, value, bit_offset, bits)
    });

    b.ret_void();
    b.finish(format!("dmsh_shared_store{bit_size}_{id}"), false, 2, 0)
}

fn generate_shuffle(arena: &mut IrArena, subgroup_size: i32) -> IrFunction {
    let mut b = HelperBuilder::new(arena);
    let value = b.arg(0);
    let index = b.arg(1);
    let mask = b.arg(2);

    let c1f = b.c(0x1f);
    let clamp = b.band(mask, c1f);
    let c8 = b.c(8);
    let mask_shr = b.shr_u32(mask, c8);
    let c1f_b = b.c(0x1f);
    let seg_mask = b.band(mask_shr, c1f_b);
    let lane_id = emit_load_subgroup_lane_id(&mut b, subgroup_size);
    let min_thread_id = b.band(lane_id, seg_mask);
    let not_seg = b.bnot(seg_mask);
    let clamp_masked = b.band(clamp, not_seg);
    let max_thread_id = b.bor(clamp_masked, min_thread_id);
    let not_seg2 = b.bnot(seg_mask);
    let idx_masked = b.band(index, not_seg2);
    let src_thread_id = b.bor(idx_masked, min_thread_id);
    let valid = b.icmple_u32(src_thread_id, max_thread_id);

    let out_valid = b.arg(3);
    b.copy(out_valid, valid);

    let shfl_idx = emit_subgroup_shuffle_index(&mut b, src_thread_id, subgroup_size);
    let result = b.shuffle(value, shfl_idx);
    let selected = b.csel(valid, result, value);
    b.ret_val(selected);

    b.finish("Shuffle", true, 3, 1)
}

fn generate_shuffle_down(arena: &mut IrArena, subgroup_size: i32) -> IrFunction {
    let mut b = HelperBuilder::new(arena);
    let value = b.arg(0);
    let index = b.arg(1);
    let mask = b.arg(2);

    let c1f = b.c(0x1f);
    let clamp = b.band(mask, c1f);
    let c8 = b.c(8);
    let mask_shr = b.shr_u32(mask, c8);
    let c1f_b = b.c(0x1f);
    let seg_mask = b.band(mask_shr, c1f_b);
    let lane_id = emit_load_subgroup_lane_id(&mut b, subgroup_size);
    let min_thread_id = b.band(lane_id, seg_mask);
    let not_seg = b.bnot(seg_mask);
    let clamp_masked = b.band(clamp, not_seg);
    let max_thread_id = b.bor(clamp_masked, min_thread_id);
    let src_thread_id = b.iadd(lane_id, index);
    let valid = b.icmple_u32(src_thread_id, max_thread_id);

    let out_valid = b.arg(3);
    b.copy(out_valid, valid);

    let shfl_idx = emit_subgroup_shuffle_index(&mut b, src_thread_id, subgroup_size);
    let result = b.shuffle(value, shfl_idx);
    let selected = b.csel(valid, result, value);
    b.ret_val(selected);

    b.finish("ShuffleDown", true, 3, 1)
}

fn generate_shuffle_up(arena: &mut IrArena, subgroup_size: i32) -> IrFunction {
    let mut b = HelperBuilder::new(arena);
    let value = b.arg(0);
    let index = b.arg(1);
    let mask = b.arg(2);

    let c8 = b.c(8);
    let mask_shr = b.shr_u32(mask, c8);
    let c1f = b.c(0x1f);
    let seg_mask = b.band(mask_shr, c1f);
    let lane_id = emit_load_subgroup_lane_id(&mut b, subgroup_size);
    let min_thread_id = b.band(lane_id, seg_mask);
    let src_thread_id = b.isub(lane_id, index);
    let valid = b.icmpge(src_thread_id, min_thread_id);

    let out_valid = b.arg(3);
    b.copy(out_valid, valid);

    let shfl_idx = emit_subgroup_shuffle_index(&mut b, src_thread_id, subgroup_size);
    let result = b.shuffle(value, shfl_idx);
    let selected = b.csel(valid, result, value);
    b.ret_val(selected);

    b.finish("ShuffleUp", true, 3, 1)
}

fn generate_shuffle_xor(arena: &mut IrArena, subgroup_size: i32) -> IrFunction {
    let mut b = HelperBuilder::new(arena);
    let value = b.arg(0);
    let index = b.arg(1);
    let mask = b.arg(2);

    let c1f = b.c(0x1f);
    let clamp = b.band(mask, c1f);
    let c8 = b.c(8);
    let mask_shr = b.shr_u32(mask, c8);
    let c1f_b = b.c(0x1f);
    let seg_mask = b.band(mask_shr, c1f_b);
    let lane_id = emit_load_subgroup_lane_id(&mut b, subgroup_size);
    let min_thread_id = b.band(lane_id, seg_mask);
    let not_seg = b.bnot(seg_mask);
    let clamp_masked = b.band(clamp, not_seg);
    let max_thread_id = b.bor(clamp_masked, min_thread_id);
    let src_thread_id = b.bxor(lane_id, index);
    let valid = b.icmple_u32(src_thread_id, max_thread_id);

    let out_valid = b.arg(3);
    b.copy(out_valid, valid);

    let shfl_idx = emit_subgroup_shuffle_index(&mut b, src_thread_id, subgroup_size);
    let result = b.shuffle(value, shfl_idx);
    let selected = b.csel(valid, result, value);
    b.ret_val(selected);

    b.finish("ShuffleXor", true, 3, 1)
}

fn emit_load_subgroup_lane_id(b: &mut HelperBuilder<'_>, subgroup_size: i32) -> OperandId {
    let raw = b.load_io(StorageKind::Input, IoVariable::SubgroupLaneId, &[]);
    if subgroup_size <= 32 {
        return raw;
    }
    let c1f = b.c(0x1f);
    b.band(raw, c1f)
}

fn emit_subgroup_shuffle_index(
    b: &mut HelperBuilder<'_>,
    src_thread_id: OperandId,
    subgroup_size: i32,
) -> OperandId {
    if subgroup_size <= 32 {
        return src_thread_id;
    }
    let raw = b.load_io(StorageKind::Input, IoVariable::SubgroupLaneId, &[]);
    let c60 = b.c(0x60);
    let warp_base = b.band(raw, c60);
    b.bor(warp_base, src_thread_id)
}

fn generate_texel_fetch_scale(arena: &mut IrArena, stage: ShaderStage) -> IrFunction {
    let mut b = HelperBuilder::new(arena);
    let input = b.arg(0);
    let sampler_index = b.arg(1);
    let index = emit_scale_index(&mut b, stage, sampler_index);

    let field = b.c(SupportBufferField::RenderScale as i32);
    let scale = b.load_indexed(StorageKind::ConstantBuffer, 0, &[field, index]);

    let one_f = b.cf(1.0);
    let scale_is_one = b.fp_cmpeq(scale, one_f);
    let lbl_not_one = b.label();
    b.branch_if_false(lbl_not_one, scale_is_one);
    b.ret_val(input);
    b.mark_label(lbl_not_one);

    let in_args = if stage == ShaderStage::Fragment {
        let zero_f = b.cf(0.0);
        let scale_lt_zero = b.fp_cmplt(scale, zero_f);
        let lbl_ge_zero = b.label();
        b.branch_if_false(lbl_ge_zero, scale_lt_zero);

        let neg_scale = b.fp_neg(scale);
        let input_f = b.s32_to_fp32(input);
        let input_scaled = b.fp_mul(input_f, neg_scale);
        let c0 = b.c(0);
        let frag_x = b.load_io(StorageKind::Input, IoVariable::FragmentCoord, &[c0]);
        let c1 = b.c(1);
        let frag_y = b.load_io(StorageKind::Input, IoVariable::FragmentCoord, &[c1]);
        let arg2 = b.arg(2);
        let frag_coord = b.csel(arg2, frag_y, frag_x);
        let input_bias = b.fp_mod(frag_coord, neg_scale);
        let with_bias = b.fp_add(input_scaled, input_bias);
        let res_int = b.fp32_to_s32(with_bias);
        b.ret_val(res_int);
        b.mark_label(lbl_ge_zero);
        3
    } else {
        2
    };

    let input_f2 = b.s32_to_fp32(input);
    let scaled2 = b.fp_mul(input_f2, scale);
    let res2 = b.fp32_to_s32(scaled2);
    b.ret_val(res2);

    b.finish("TexelFetchScale", true, in_args, 0)
}

fn generate_texture_size_unscale(arena: &mut IrArena, stage: ShaderStage) -> IrFunction {
    let mut b = HelperBuilder::new(arena);
    let input = b.arg(0);
    let sampler_index = b.arg(1);
    let index = emit_scale_index(&mut b, stage, sampler_index);

    let field = b.c(SupportBufferField::RenderScale as i32);
    let raw_scale = b.load_indexed(StorageKind::ConstantBuffer, 0, &[field, index]);
    let scale = b.fp_abs(raw_scale);

    let one_f = b.cf(1.0);
    let scale_is_one = b.fp_cmpeq(scale, one_f);
    let lbl_not_one = b.label();
    b.branch_if_false(lbl_not_one, scale_is_one);
    b.ret_val(input);
    b.mark_label(lbl_not_one);

    let input_f = b.s32_to_fp32(input);
    let unscaled = b.fp_div(input_f, scale);
    let res = b.fp32_to_s32(unscaled);
    b.ret_val(res);

    b.finish("TextureSizeUnscale", true, 2, 0)
}

fn emit_scale_index(b: &mut HelperBuilder<'_>, stage: ShaderStage, index: OperandId) -> OperandId {
    if stage == ShaderStage::Vertex {
        let field = b.c(SupportBufferField::FragmentRenderScaleCount as i32);
        let frag_count = b.load_indexed(StorageKind::ConstantBuffer, 0, &[field]);
        let sum = b.iadd(index, frag_count);
        let c1 = b.c(1);
        b.iadd(c1, sum)
    } else {
        let c1 = b.c(1);
        b.iadd(c1, index)
    }
}

#[inline]
fn get_bit_offset(b: &mut HelperBuilder<'_>, offset: OperandId) -> OperandId {
    let c3 = b.c(3);
    let masked = b.band(offset, c3);
    let c3_b = b.c(3);
    b.shl(masked, c3_b)
}

/// Polar `nxnative` (PR #1796): retry feeds `cas_result` back into `old_value` instead of re-loading.
fn generate_shared_atomic_cas_loop(
    b: &mut HelperBuilder<'_>,
    word_offset: OperandId,
    id: i32,
    op_cb: impl FnOnce(&mut HelperBuilder<'_>, OperandId) -> OperandId,
) -> OperandId {
    let lbl_loop_head = b.label();
    let old_value = b.local();
    let initial = b.load_indexed(StorageKind::SharedMemory, id, &[word_offset]);
    b.copy(old_value, initial);

    b.mark_label(lbl_loop_head);

    let new_value = op_cb(b, old_value);
    let cas_result = b.atomic_cas(
        StorageKind::SharedMemory,
        id,
        word_offset,
        old_value,
        new_value,
    );
    let cas_fail = b.icmpne(cas_result, old_value);
    b.copy(old_value, cas_result);
    b.branch_if_true(lbl_loop_head, cas_fail);

    old_value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_manager_shuffle_64_lane_and_32_lane_variants() {
        let mut arena = IrArena::new();
        let mut hfm64 = HelperFunctionManager::new(Vec::new(), ShaderStage::Compute);
        let id_shfl = hfm64
            .get_or_create_shuffle_function_id(&mut arena, HelperFunctionName::Shuffle, 64)
            .unwrap_or_else(|e| panic!("unexpected error: {e}"));
        // Caching returns the same ID.
        assert_eq!(
            hfm64
                .get_or_create_shuffle_function_id(&mut arena, HelperFunctionName::Shuffle, 64)
                .ok(),
            Some(id_shfl)
        );
        let func_id = hfm64
            .get_function(id_shfl as i32)
            .unwrap_or_else(|| unreachable!());
        let func = arena.function(func_id).unwrap_or_else(|| unreachable!());
        assert_eq!(func.name, "Shuffle");
        assert!(func.returns_value);
        assert_eq!(func.in_arguments_count, 3);
        assert_eq!(func.out_arguments_count, 1);

        // 64-lane subgroup must emit a `0x60` warp-base mask before `Shuffle`.
        let mut saw_0x60 = false;
        for &blk in &func.blocks {
            for nid in arena.block_nodes(blk) {
                if let Some(op) = arena.op(nid) {
                    if op.inst == Instruction::BITWISE_AND
                        && op
                            .sources
                            .iter()
                            .any(|&s| arena.operand(s).is_some_and(|o| o.value == 0x60))
                    {
                        saw_0x60 = true;
                    }
                }
            }
        }
        assert!(
            saw_0x60,
            "64-lane shuffle must mask SubgroupLaneId with 0x60"
        );

        // 32-lane subgroup does NOT emit `0x60`.
        let mut hfm32 = HelperFunctionManager::new(Vec::new(), ShaderStage::Compute);
        let id32 = hfm32
            .get_or_create_shuffle_function_id(&mut arena, HelperFunctionName::ShuffleXor, 32)
            .unwrap_or_else(|e| panic!("unexpected error: {e}"));
        let f32_id = hfm32
            .get_function(id32 as i32)
            .unwrap_or_else(|| unreachable!());
        let f32 = arena.function(f32_id).unwrap_or_else(|| unreachable!());
        assert_eq!(f32.name, "ShuffleXor");
        for &blk in &f32.blocks {
            for nid in arena.block_nodes(blk) {
                if let Some(op) = arena.op(nid) {
                    assert!(!op
                        .sources
                        .iter()
                        .any(|&s| arena.operand(s).is_some_and(|o| o.value == 0x60)));
                }
            }
        }
    }

    #[test]
    fn helper_manager_nxnative_hmma_fence_shared_store_and_cas_retry() {
        let mut arena = IrArena::new();
        let mut hfm = HelperFunctionManager::new(Vec::new(), ShaderStage::Compute);

        // Out-of-bounds GetFunction returns None (nxnative).
        assert_eq!(hfm.get_function(-1), None);
        assert_eq!(hfm.get_function(0), None);

        // SharedFence -> dmsh_tg_fence with GroupMemoryBarrier + Return.
        let fence_idx = hfm
            .get_or_create_function_id(&mut arena, HelperFunctionName::SharedFence)
            .unwrap_or_else(|e| panic!("fence error: {e}"));
        let fence_fn = arena
            .function(
                hfm.get_function(fence_idx as i32)
                    .unwrap_or_else(|| unreachable!()),
            )
            .unwrap_or_else(|| unreachable!());
        assert_eq!(fence_fn.name, SHARED_FENCE_NAME);
        assert!(!fence_fn.returns_value);
        assert_eq!(fence_fn.in_arguments_count, 0);

        // Hmma16816F16 -> dmsh_hmma16816_f16 with 17 in args, 1 out arg, returns value.
        let hmma_idx = hfm
            .get_or_create_function_id_with_mem(&mut arena, HelperFunctionName::Hmma16816F16, 2)
            .unwrap_or_else(|e| panic!("hmma error: {e}"));
        let hmma_fn = arena
            .function(
                hfm.get_function(hmma_idx as i32)
                    .unwrap_or_else(|| unreachable!()),
            )
            .unwrap_or_else(|| unreachable!());
        assert_eq!(hmma_fn.name, "dmsh_hmma16816_f16");
        assert!(hmma_fn.returns_value);
        assert_eq!(hmma_fn.in_arguments_count, HMMA_IN_ARGUMENTS);
        assert_eq!(hmma_fn.out_arguments_count, 1);

        // SharedStore8 -> dmsh_shared_store8_1 with CAS retry updating old_value from cas_result.
        let store8_idx = hfm
            .get_or_create_function_id_with_mem(&mut arena, HelperFunctionName::SharedStore8, 1)
            .unwrap_or_else(|e| panic!("store8 error: {e}"));
        let store8_fn = arena
            .function(
                hfm.get_function(store8_idx as i32)
                    .unwrap_or_else(|| unreachable!()),
            )
            .unwrap_or_else(|| unreachable!());
        assert_eq!(store8_fn.name, "dmsh_shared_store8_1");
        assert_eq!(store8_fn.in_arguments_count, 2);
        // Loop body block (block 1) must have AtomicCompareAndSwap followed by Copy(old, cas_result) (no second Load!).
        let loop_nodes = arena.block_nodes(store8_fn.blocks[1]);
        let loads_in_loop = loop_nodes
            .iter()
            .filter(|&&n| arena.op(n).is_some_and(|o| o.inst == Instruction::LOAD))
            .count();
        assert_eq!(
            loads_in_loop, 0,
            "CAS retry loop must not reload shared memory"
        );
        assert!(loop_nodes.iter().any(|&n| {
            arena
                .op(n)
                .is_some_and(|o| o.inst == Instruction::ATOMIC_COMPARE_AND_SWAP)
        }));

        // ConvertDoubleToFloat, ConvertFloatToDouble, TexelFetchScale (Fragment -> 3 in args), TextureSizeUnscale.
        let d2f = hfm
            .get_or_create_function_id(&mut arena, HelperFunctionName::ConvertDoubleToFloat)
            .unwrap_or_else(|e| panic!("d2f: {e}"));
        let f2d = hfm
            .get_or_create_function_id(&mut arena, HelperFunctionName::ConvertFloatToDouble)
            .unwrap_or_else(|e| panic!("f2d: {e}"));
        assert_ne!(d2f, f2d);

        let mut hfm_frag = HelperFunctionManager::new(Vec::new(), ShaderStage::Fragment);
        let tfs = hfm_frag
            .get_or_create_function_id(&mut arena, HelperFunctionName::TexelFetchScale)
            .unwrap_or_else(|e| panic!("tfs: {e}"));
        let tfs_fn = arena
            .function(
                hfm_frag
                    .get_function(tfs as i32)
                    .unwrap_or_else(|| unreachable!()),
            )
            .unwrap_or_else(|| unreachable!());
        assert_eq!(tfs_fn.in_arguments_count, 3);
    }
}
