// SPDX-License-Identifier: MIT
//! Unit tests for WU-7.6.1 SSA optimizer passes and `nxnative:` invariants.

use polar_xlate_emit::{ResourceManager, ShaderDefinitions};
use polar_xlate_ir::{
    attribute_consts, ir_consts, BlockId, FeatureFlags, FuncId, GpuAccessor, GpuGraphicsState,
    Instruction, IoVariable, IrArena, NodeId, OperandId, OperandType, OutputTopology,
    SetBindingPair, ShaderLogger, ShaderStage, StorageKind, TargetApi, TargetLanguage,
    TranslationFlags, TranslationOptions,
};

use crate::helpers::{HelperFunctionManager, HelperFunctionName};
use crate::opt::{
    branch, cbe, const_fold, fp64, match_ddx_or_ddy, remove_node, run_optimization_passes,
    run_pass, run_pass_with_hooks, simplify, utils, xmad, OptimizerExtraPasses,
};
use crate::translator::LoweringPassContext;

#[derive(Default)]
struct TestGpuAccessor {
    supports_fp64: bool,
    logs: Vec<String>,
}

impl ShaderLogger for TestGpuAccessor {
    fn log(&mut self, message: &str) {
        self.logs.push(message.to_owned());
    }
}

impl GpuAccessor for TestGpuAccessor {
    fn get_code_bytes(&self, _address: u64) -> &[u8] {
        &[]
    }

    fn create_constant_buffer_binding(&mut self, index: i32) -> SetBindingPair {
        SetBindingPair::new(0, index)
    }

    fn create_storage_buffer_binding(&mut self, index: i32) -> SetBindingPair {
        SetBindingPair::new(1, index)
    }

    fn create_texture_binding(&mut self, index: i32, _is_buffer: bool) -> SetBindingPair {
        SetBindingPair::new(2, index)
    }

    fn create_image_binding(&mut self, index: i32, _is_buffer: bool) -> SetBindingPair {
        SetBindingPair::new(3, index)
    }

    fn query_sampler_array_length_from_pool(&self) -> i32 {
        0
    }

    fn query_texture_array_length_from_buffer(&self, _slot: i32) -> i32 {
        0
    }

    fn query_texture_array_length_from_pool(&self) -> i32 {
        0
    }

    fn query_host_supports_shader_float64(&self) -> bool {
        self.supports_fp64
    }
}

fn make_resource_manager(stage: ShaderStage) -> ResourceManager {
    ResourceManager::new(stage, None)
}

fn make_graphics_defs(stage: ShaderStage) -> ShaderDefinitions {
    ShaderDefinitions::new_graphics(
        stage,
        GpuGraphicsState::default(),
        false,
        1,
        OutputTopology::TriangleStrip,
        3,
        Vec::new(),
        0,
        false,
        false,
        false,
        0,
        None,
    )
}

fn default_options() -> TranslationOptions {
    TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::NONE,
    )
}

#[test]
fn const_fold_integer_float_half_and_cbuf() {
    let mut arena = IrArena::new();
    let mut rm = make_resource_manager(ShaderStage::Fragment);
    let mut gpu = TestGpuAccessor::default();
    let blk = arena.alloc_block(0);

    // Integer ADD, BIT_COUNT, BITFIELD_EXTRACT_S32 / U32, DIVIDE by zero, wrapping NEG.
    let c10 = arena.const_i32(10);
    let c32 = arena.const_i32(32);
    let add_dst = arena.local();
    let add_op = arena.alloc_op(Instruction::ADD, add_dst, &[c10, c32]);
    arena.push_back(blk, add_op);
    const_fold::run_pass(&mut arena, &rm, add_op);
    assert_eq!(arena.op(add_op).map(|o| o.inst), Some(Instruction::COPY));
    let folded_val = arena
        .op(add_op)
        .and_then(|o| o.get_source(0))
        .and_then(|s| arena.operand(s))
        .map(|o| o.value);
    assert_eq!(folded_val, Some(42));

    let pop_src = arena.const_i32(0x0f0f_00ffu32 as i32);
    let pop_dst = arena.local();
    let pop_op = arena.alloc_op(Instruction::BIT_COUNT, pop_dst, &[pop_src]);
    arena.push_back(blk, pop_op);
    const_fold::run_pass(&mut arena, &rm, pop_op);
    assert_eq!(
        arena
            .op(pop_op)
            .and_then(|o| o.get_source(0))
            .and_then(|s| arena.operand(s))
            .map(|o| o.value),
        Some(16)
    );

    // BitfieldExtractS32: extract 4 bits at lsb=4 of 0xf0 -> 0xf -> sign-extended -1.
    let bfe_v = arena.const_i32(0xf0);
    let bfe_lsb = arena.const_i32(4);
    let bfe_len = arena.const_i32(4);
    let bfe_s_dst = arena.local();
    let bfe_s = arena.alloc_op(
        Instruction::BITFIELD_EXTRACT_S32,
        bfe_s_dst,
        &[bfe_v, bfe_lsb, bfe_len],
    );
    const_fold::run_pass(&mut arena, &rm, bfe_s);
    assert_eq!(
        arena
            .op(bfe_s)
            .and_then(|o| o.get_source(0))
            .and_then(|s| arena.operand(s))
            .map(|o| o.value),
        Some(-1)
    );

    let bfe_u_dst = arena.local();
    let bfe_u = arena.alloc_op(
        Instruction::BITFIELD_EXTRACT_U32,
        bfe_u_dst,
        &[bfe_v, bfe_lsb, bfe_len],
    );
    const_fold::run_pass(&mut arena, &rm, bfe_u);
    assert_eq!(
        arena
            .op(bfe_u)
            .and_then(|o| o.get_source(0))
            .and_then(|s| arena.operand(s))
            .map(|o| o.value),
        Some(15)
    );

    // Division by zero folds to 0 without panicking.
    let zero = arena.const_i32(0);
    let div_dst = arena.local();
    let div_op = arena.alloc_op(Instruction::DIVIDE, div_dst, &[c10, zero]);
    const_fold::run_pass(&mut arena, &rm, div_op);
    assert_eq!(
        arena
            .op(div_op)
            .and_then(|o| o.get_source(0))
            .and_then(|s| arena.operand(s))
            .map(|o| o.value),
        Some(0)
    );

    // FP32 Add & IsNan (using exact to_bits()).
    let f1 = arena.const_f32(1.5);
    let f2 = arena.const_f32(2.25);
    let fadd_dst = arena.local();
    let fadd = arena.alloc_op(Instruction::FP32 | Instruction::ADD, fadd_dst, &[f1, f2]);
    const_fold::run_pass(&mut arena, &rm, fadd);
    assert_eq!(
        arena
            .op(fadd)
            .and_then(|o| o.get_source(0))
            .and_then(|s| arena.operand(s))
            .map(|o| o.as_f32()),
        Some(3.75f32)
    );

    let nan_c = arena.const_i32(f32::NAN.to_bits() as i32);
    let isnan_dst = arena.local();
    let isnan = arena.alloc_op(Instruction::IS_NAN, isnan_dst, &[nan_c]);
    const_fold::run_pass(&mut arena, &rm, isnan);
    assert_eq!(
        arena
            .op(isnan)
            .and_then(|o| o.get_source(0))
            .and_then(|s| arena.operand(s))
            .map(|o| o.value),
        Some(ir_consts::TRUE)
    );

    // UnpackHalf2x16: low = 0x3c00 (1.0f16), high = 0xc000 (-2.0f16).
    let packed = arena.const_i32(0xc000_3c00u32 as i32);
    let u0_dst = arena.local();
    let u0 = arena.alloc_indexed_op(Instruction::UNPACK_HALF_2X16, 0, u0_dst, &[packed]);
    const_fold::run_pass(&mut arena, &rm, u0);
    assert_eq!(
        arena
            .op(u0)
            .and_then(|o| o.get_source(0))
            .and_then(|s| arena.operand(s))
            .map(|o| o.as_f32()),
        Some(1.0f32)
    );

    let u1_dst = arena.local();
    let u1 = arena.alloc_indexed_op(Instruction::UNPACK_HALF_2X16, 1, u1_dst, &[packed]);
    const_fold::run_pass(&mut arena, &rm, u1);
    assert_eq!(
        arena
            .op(u1)
            .and_then(|o| o.get_source(0))
            .and_then(|s| arena.operand(s))
            .map(|o| o.as_f32()),
        Some(-2.0f32)
    );

    // IEEE 754 f16 edge cases: -0.0, smallest subnormal (2^-24), +inf, NaN.
    assert_eq!(const_fold::f16_bits_to_f32(0x8000).to_bits(), 0x8000_0000);
    assert_eq!(const_fold::f16_bits_to_f32(0x0001), 2.0f32.powi(-24));
    assert_eq!(const_fold::f16_bits_to_f32(0x7c00), f32::INFINITY);
    assert!(const_fold::f16_bits_to_f32(0x7e01).is_nan());

    // Load(ConstantBuffer) folds to Cbuf(slot, vec*4 + elem).
    let binding = rm.get_constant_buffer_binding(&mut gpu, 3);
    let b_c = arena.const_i32(binding);
    let f_c = arena.const_i32(0);
    let v_c = arena.const_i32(5);
    let e_c = arena.const_i32(2);
    let cb_dst = arena.local();
    let cb_load = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        cb_dst,
        &[b_c, f_c, v_c, e_c],
    );
    const_fold::run_pass(&mut arena, &rm, cb_load);
    let cbuf_op = arena
        .op(cb_load)
        .and_then(|o| o.get_source(0))
        .and_then(|s| arena.operand(s));
    assert_eq!(cbuf_op.map(|o| o.ty), Some(OperandType::ConstantBuffer));
    assert_eq!(
        cbuf_op.map(|o| (o.cbuf_slot(), o.cbuf_offset())),
        Some((3, 22))
    );
}

#[test]
fn simplify_identities_xor_swap_cmp_and_select() {
    let mut arena = IrArena::new();
    let x = arena.argument(0);
    let y = arena.argument(1);
    let c0 = arena.const_i32(0);
    let c1 = arena.const_i32(1);
    let cm1 = arena.const_i32(-1);

    // x & -1 -> copy x; x | -1 -> copy -1; x * 1 -> copy x; x - 0 -> copy x.
    let d1 = arena.local();
    let and_op = arena.alloc_op(Instruction::BITWISE_AND, d1, &[x, cm1]);
    simplify::run_pass(&mut arena, and_op);
    assert_eq!(arena.op(and_op).map(|o| o.inst), Some(Instruction::COPY));
    assert_eq!(arena.op(and_op).and_then(|o| o.get_source(0)), Some(x));

    let d2 = arena.local();
    let or_op = arena.alloc_op(Instruction::BITWISE_OR, d2, &[x, cm1]);
    simplify::run_pass(&mut arena, or_op);
    assert_eq!(
        arena
            .op(or_op)
            .and_then(|o| o.get_source(0))
            .and_then(|s| arena.operand(s))
            .map(|o| o.value),
        Some(-1)
    );

    let d3 = arena.local();
    let mul_op = arena.alloc_op(Instruction::MULTIPLY, d3, &[c1, y]);
    simplify::run_pass(&mut arena, mul_op);
    assert_eq!(arena.op(mul_op).and_then(|o| o.get_source(0)), Some(y));

    // XOR swap:
    //   x2 = x ^ y
    //   y2 = x2 ^ y
    //   x3 = x2 ^ y2
    let x2 = arena.local();
    let y2 = arena.local();
    let x3 = arena.local();
    let n1 = arena.alloc_op(Instruction::BITWISE_EXCLUSIVE_OR, x2, &[x, y]);
    let n2 = arena.alloc_op(Instruction::BITWISE_EXCLUSIVE_OR, y2, &[x2, y]);
    let n3 = arena.alloc_op(Instruction::BITWISE_EXCLUSIVE_OR, x3, &[x2, y2]);
    simplify::run_pass(&mut arena, n3);
    assert_eq!(
        arena.op(n1).map(|o| (o.inst, o.get_source(0))),
        Some((Instruction::COPY, Some(y)))
    );
    assert_eq!(
        arena.op(n2).map(|o| (o.inst, o.get_source(0))),
        Some((Instruction::COPY, Some(x)))
    );
    assert_eq!(
        arena.op(n3).map(|o| (o.inst, o.get_source(0))),
        Some((Instruction::COPY, Some(x2)))
    );

    // (x == y) != 0 -> copy (x == y)
    let cmp_d = arena.local();
    let _cmp = arena.alloc_op(Instruction::COMPARE_EQUAL, cmp_d, &[x, y]);
    let ne_d = arena.local();
    let ne = arena.alloc_op(Instruction::COMPARE_NOT_EQUAL, ne_d, &[c0, cmp_d]);
    simplify::run_pass(&mut arena, ne);
    assert_eq!(
        arena.op(ne).map(|o| (o.inst, o.get_source(0))),
        Some((Instruction::COPY, Some(cmp_d)))
    );

    // ConditionalSelect with constant false selects src2.
    let sel_d = arena.local();
    let sel = arena.alloc_op(Instruction::CONDITIONAL_SELECT, sel_d, &[c0, x, y]);
    simplify::run_pass(&mut arena, sel);
    assert_eq!(
        arena.op(sel).map(|o| (o.inst, o.get_source(0))),
        Some((Instruction::COPY, Some(y)))
    );
}

#[test]
fn branch_elimination_nx133_phi_safety() {
    // Case 1: fallthrough block carries a DIFFERENT phi value -> branch MUST NOT be eliminated.
    let mut arena = IrArena::new();
    let b0 = arena.alloc_block(0);
    let b1 = arena.alloc_block(1);
    let b2 = arena.alloc_block(2);
    arena.set_block_next(b0, b1);
    arena.set_block_branch(b0, b2);
    arena.set_block_branch(b1, b2);
    if let Some(bb) = arena.block_mut(b1) {
        bb.immediate_dominator = b0;
    }
    if let Some(bb) = arena.block_mut(b2) {
        bb.immediate_dominator = b0;
    }

    let lbl = arena.label();
    let cond = arena.argument(0);
    let br0 = arena.alloc_op(Instruction::BRANCH_IF_TRUE, lbl, &[cond]);
    arena.push_back(b0, br0);
    let br1 = arena.alloc_op(Instruction::BRANCH, lbl, &[]);
    arena.push_back(b1, br1);

    let phi_dst = arena.local();
    let c1 = arena.const_i32(1);
    let c2 = arena.const_i32(2);
    let phi = arena.alloc_phi(b2, phi_dst);
    arena.phi_add_source(phi, b0, c1);
    arena.phi_add_source(phi, b1, c2);
    arena.push_back(b2, phi);

    assert!(!branch::run_pass(&mut arena, b0));
    assert_eq!(arena.block(b0).map(|b| b.branch), Some(b2));

    // Case 2: fallthrough block carries the SAME phi value (c1) -> branch IS eliminated.
    let c1_dup = arena.const_i32(1);
    arena.set_source(phi, 1, c1_dup);
    assert!(branch::run_pass(&mut arena, b0));
    assert_eq!(arena.block(b0).map(|b| b.branch), Some(BlockId::NONE));
}

#[test]
fn xmad_optimizer_32x32_and_32x16_patterns() {
    let mut arena = IrArena::new();
    let rm = make_resource_manager(ShaderStage::Compute);
    let blk = arena.alloc_block(0);

    let x = arena.argument(0);
    let y = arena.argument(1);
    let addend = arena.argument(2);
    let mask16 = arena.const_i32(0xffff);
    let c16 = arena.const_i32(16);

    // Build 32x32 XMAD with addend:
    // lowTimesLow = (x & 0xffff) * (y & 0xffff) + addend
    let x_lo1 = arena.local();
    let n = arena.alloc_op(Instruction::BITWISE_AND, x_lo1, &[x, mask16]);
    arena.push_back(blk, n);
    let y_lo = arena.local();
    let n = arena.alloc_op(Instruction::BITWISE_AND, y_lo, &[y, mask16]);
    arena.push_back(blk, n);
    let ll_mul = arena.local();
    let n = arena.alloc_op(Instruction::MULTIPLY, ll_mul, &[x_lo1, y_lo]);
    arena.push_back(blk, n);
    let ll = arena.local();
    let n = arena.alloc_op(Instruction::ADD, ll, &[ll_mul, addend]);
    arena.push_back(blk, n);

    // lowTimesHigh = (((x & 0xffff) * (y >> 16)) & 0xffff) | (y << 16)
    let x_lo2 = arena.local();
    let n = arena.alloc_op(Instruction::BITWISE_AND, x_lo2, &[x, mask16]);
    arena.push_back(blk, n);
    let y_hi = arena.local();
    let n = arena.alloc_op(Instruction::SHIFT_RIGHT_U32, y_hi, &[y, c16]);
    arena.push_back(blk, n);
    let lh_mul = arena.local();
    let n = arena.alloc_op(Instruction::MULTIPLY, lh_mul, &[x_lo2, y_hi]);
    arena.push_back(blk, n);
    let lh_lo = arena.local();
    let n = arena.alloc_op(Instruction::BITWISE_AND, lh_lo, &[lh_mul, mask16]);
    arena.push_back(blk, n);
    let y_shl = arena.local();
    let n = arena.alloc_op(Instruction::SHIFT_LEFT, y_shl, &[y, c16]);
    arena.push_back(blk, n);
    let lh = arena.local();
    let n = arena.alloc_op(Instruction::BITWISE_OR, lh, &[lh_lo, y_shl]);
    arena.push_back(blk, n);

    // add_mid = ll + (lh << 16)
    let lh_shl = arena.local();
    let n = arena.alloc_op(Instruction::SHIFT_LEFT, lh_shl, &[lh, c16]);
    arena.push_back(blk, n);
    let add_mid = arena.local();
    let n = arena.alloc_op(Instruction::ADD, add_mid, &[ll, lh_shl]);
    arena.push_back(blk, n);

    // highTimesHigh = ((x >> 16) * (lh >> 16)) << 16
    let x_hi = arena.local();
    let n = arena.alloc_op(Instruction::SHIFT_RIGHT_U32, x_hi, &[x, c16]);
    arena.push_back(blk, n);
    let lh_hi = arena.local();
    let n = arena.alloc_op(Instruction::SHIFT_RIGHT_U32, lh_hi, &[lh, c16]);
    arena.push_back(blk, n);
    let hh_mul = arena.local();
    let n = arena.alloc_op(Instruction::MULTIPLY, hh_mul, &[x_hi, lh_hi]);
    arena.push_back(blk, n);
    let hh = arena.local();
    let n = arena.alloc_op(Instruction::SHIFT_LEFT, hh, &[hh_mul, c16]);
    arena.push_back(blk, n);

    // res = hh + add_mid
    let res = arena.local();
    let final_add = arena.alloc_op(Instruction::ADD, res, &[hh, add_mid]);
    arena.push_back(blk, final_add);
    let ret = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[res]);
    arena.push_back(blk, ret);

    xmad::run_pass(&mut arena, blk);
    run_optimization_passes(&mut arena, &[blk], &rm);

    let ops: Vec<Instruction> = arena
        .block_nodes(blk)
        .into_iter()
        .filter_map(|nid| arena.op(nid).map(|o| o.inst))
        .collect();
    assert_eq!(
        ops,
        vec![Instruction::MULTIPLY, Instruction::ADD, Instruction::RETURN]
    );
}

#[test]
fn utils_find_last_operation_nx154_nx155_nx156() {
    // Diamond CFG:
    //   b0: cmp = (arg0 == 0); branch_if_true(cmp) -> b_true, fallthrough -> b_false
    //   b_true -> b_merge; b_false -> b_merge
    //   b_merge: cmp2 = (arg0 != 0); branch_if_false(cmp2) -> b_use_true (matches b_true!)
    let mut arena = IrArena::new();
    let b0 = arena.alloc_block(0);
    let b_true = arena.alloc_block(1);
    let b_false = arena.alloc_block(2);
    let b_merge = arena.alloc_block(3);
    let b_use_true = arena.alloc_block(4);
    let b_use_false = arena.alloc_block(5);

    arena.set_block_next(b0, b_false);
    arena.set_block_branch(b0, b_true);
    arena.set_block_next(b_true, b_merge);
    arena.set_block_next(b_false, b_merge);
    arena.set_block_next(b_merge, b_use_false);
    arena.set_block_branch(b_merge, b_use_true);

    if let Some(b) = arena.block_mut(b_true) {
        b.immediate_dominator = b0;
    }
    if let Some(b) = arena.block_mut(b_false) {
        b.immediate_dominator = b0;
    }
    if let Some(b) = arena.block_mut(b_merge) {
        b.immediate_dominator = b0;
    }
    if let Some(b) = arena.block_mut(b_use_true) {
        b.immediate_dominator = b_merge;
    }
    if let Some(b) = arena.block_mut(b_use_false) {
        b.immediate_dominator = b_merge;
    }

    let arg0 = arena.argument(0);
    let zero = arena.const_i32(0);
    let cmp1 = arena.local();
    let n_cmp1 = arena.alloc_op(Instruction::COMPARE_EQUAL, cmp1, &[arg0, zero]);
    arena.push_back(b0, n_cmp1);
    let lbl1 = arena.label();
    let br0 = arena.alloc_op(Instruction::BRANCH_IF_TRUE, lbl1, &[cmp1]);
    arena.push_back(b0, br0);

    // Complementary condition in b_merge (`arg0 != 0`, branch if false -> b_use_true): tests NX-154.
    let cmp2 = arena.local();
    let n_cmp2 = arena.alloc_op(Instruction::COMPARE_NOT_EQUAL, cmp2, &[arg0, zero]);
    arena.push_back(b_merge, n_cmp2);
    let lbl2 = arena.label();
    let br_m = arena.alloc_op(Instruction::BRANCH_IF_FALSE, lbl2, &[cmp2]);
    arena.push_back(b_merge, br_m);

    // Chained guarded phis (NX-155): phi1 picks v_true on b_true; phi2 picks phi1 on b_true.
    let v_true = arena.const_i32(0x1111);
    let v_false = arena.const_i32(0x2222);
    let phi1_dst = arena.local();
    let phi1 = arena.alloc_phi(b_merge, phi1_dst);
    arena.phi_add_source(phi1, b_false, v_false);
    arena.phi_add_source(phi1, b_true, v_true);
    arena.push_front(b_merge, phi1);

    let phi2_dst = arena.local();
    let phi2 = arena.alloc_phi(b_merge, phi2_dst);
    arena.phi_add_source(phi2, b_false, v_false);
    arena.phi_add_source(phi2, b_true, phi1_dst);
    arena.push_front(b_merge, phi2);

    assert_eq!(
        utils::find_last_operation(&arena, phi2_dst, b_use_true, true),
        v_true
    );

    // NX-156: outer phi merges inner phi(undef, tex_word) with (tex_word | samp_word).
    // Calling find_last_operation on outer phi in b_merge (unguarded) MUST NOT collapse into tex_word!
    let tex_word = arena.cbuf(2, 0x20);
    let combined = arena.local();
    let undef = arena.undef();

    let inner_dst = arena.local();
    let inner_phi = arena.alloc_phi(b_merge, inner_dst);
    arena.phi_add_source(inner_phi, b_false, undef);
    arena.phi_add_source(inner_phi, b_true, tex_word);

    let outer_dst = arena.local();
    let outer_phi = arena.alloc_phi(b_merge, outer_dst);
    arena.phi_add_source(outer_phi, b_false, inner_dst);
    arena.phi_add_source(outer_phi, b_true, combined);

    // In b_merge (no matching guard), inner phi's undef fallback must NOT fire (`recurse == false`),
    // so outer_phi stays unresolved rather than falsely returning tex_word.
    assert_eq!(
        utils::find_last_operation(&arena, outer_dst, b_merge, true),
        outer_dst
    );
    // Directly on inner_phi with `recurse == true`, the single non-undef source IS returned.
    assert_eq!(
        utils::find_last_operation(&arena, inner_dst, b_merge, true),
        tex_word
    );
}

#[test]
fn direct_cbe_writes_nx134_nx152_lifts_hull_stores() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut blocks = vec![blk];

    let mut defs = make_graphics_defs(ShaderStage::TessellationControl);
    defs.output_words = vec![attribute_consts::POSITION_X, attribute_consts::POSITION_Y];
    defs.per_patch_attribute_count = 4;

    let mut rm = make_resource_manager(ShaderStage::TessellationControl);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::TessellationControl);
    let mut gpu = TestGpuAccessor {
        supports_fp64: true,
        logs: Vec::new(),
    };
    let options = default_options();
    let mut features = FeatureFlags::DIRECT_CBE;

    // Header reads: ISBERD(0x7e) = N, ISBERD(0x7f) = S.
    let isbe_var = arena.const_i32(IoVariable::IsbeOutput as i32);
    let w7e = arena.const_i32(0x7e);
    let w7f = arena.const_i32(0x7f);
    let n_op_dst = arena.local();
    let n_op = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::Input,
        n_op_dst,
        &[isbe_var, w7e],
    );
    arena.push_back(blk, n_op);
    let s_op_dst = arena.local();
    let s_op = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::Input,
        s_op_dst,
        &[isbe_var, w7f],
    );
    arena.push_back(blk, s_op);

    // Base low/high + lane * 4.
    let base_lo_var = arena.const_i32(IoVariable::DirectCbeAddressLow as i32);
    let base_hi_var = arena.const_i32(IoVariable::DirectCbeAddressHigh as i32);
    let lane_var = arena.const_i32(IoVariable::SubgroupLaneId as i32);
    let base_lo = arena.local();
    let base_hi = arena.local();
    let lane = arena.local();
    let n = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::Input,
        base_lo,
        &[base_lo_var],
    );
    arena.push_back(blk, n);
    let n = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::Input,
        base_hi,
        &[base_hi_var],
    );
    arena.push_back(blk, n);
    let n = arena.alloc_storage_op(Instruction::LOAD, StorageKind::Input, lane, &[lane_var]);
    arena.push_back(blk, n);

    let c2 = arena.const_i32(2);
    let c4 = arena.const_i32(4);
    let lane4 = arena.local();
    let n = arena.alloc_op(Instruction::SHIFT_LEFT, lane4, &[lane, c2]);
    arena.push_back(blk, n);

    // Address for k = 1: base_lo + lane4 + (4 * S * 1 + 0x100)
    let stride_bytes = arena.local();
    let n = arena.alloc_op(Instruction::MULTIPLY, stride_bytes, &[s_op_dst, c4]);
    arena.push_back(blk, n);
    let c100 = arena.const_i32(0x100);
    let off = arena.local();
    let n = arena.alloc_op(Instruction::ADD, off, &[stride_bytes, c100]);
    arena.push_back(blk, n);
    let addr1 = arena.local();
    let n = arena.alloc_op(Instruction::ADD, addr1, &[base_lo, lane4]);
    arena.push_back(blk, n);
    let addr_k1 = arena.local();
    let n = arena.alloc_op(Instruction::ADD, addr_k1, &[addr1, off]);
    arena.push_back(blk, n);

    // Store 1 (control point output word k=1 -> POSITION_Y):
    let val = arena.const_f32(3.5);
    let st1 = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::GlobalMemory,
        OperandId::NONE,
        &[addr_k1, base_hi, val],
    );
    arena.push_back(blk, st1);

    // Store 2 (copy of an ISBERD output value -> must be dropped):
    let w0 = arena.const_i32(0);
    let isbe_val = arena.local();
    let n = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::Input,
        isbe_val,
        &[isbe_var, w0],
    );
    arena.push_back(blk, n);
    let st2 = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::GlobalMemory,
        OperandId::NONE,
        &[addr_k1, base_hi, isbe_val],
    );
    arena.push_back(blk, st2);

    // Keep n_op_dst referenced? Not needed; answer_header folds it and optimizer DCEs it.
    let mut pass_ctx = LoweringPassContext {
        arena: &mut arena,
        blocks: &mut blocks,
        hfm: &mut hfm,
        definitions: &defs,
        resource_manager: &mut rm,
        gpu_accessor: &mut gpu,
        options: &options,
        used_features: &mut features,
    };
    assert!(run_pass(&mut pass_ctx).is_ok());

    let remaining_nodes = arena.block_nodes(blk);
    // Should contain exactly Load(InvocationId) + Store(Output, Position, inv, 1, 3.5).
    assert_eq!(remaining_nodes.len(), 2);
    assert!(utils::is_input_load(&arena, remaining_nodes[0]));
    let store_op = arena.op(remaining_nodes[1]);
    assert_eq!(
        store_op.map(|o| (o.inst, o.storage_kind)),
        Some((Instruction::STORE, StorageKind::Output))
    );
    assert!(gpu
        .logs
        .iter()
        .any(|l| l.contains("1 stores became outputs")
            && l.contains("1 copies of its outputs dropped")));
    let _ = cbe::STRIDE_WORDS;
}

#[test]
fn double_to_float_lowers_pack_unpack_and_fp64_ops() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Compute);

    let lo = arena.argument(0);
    let hi = arena.argument(1);
    let d1 = arena.local();
    let pack = arena.alloc_op(Instruction::PACK_DOUBLE_2X32, d1, &[lo, hi]);
    arena.push_back(blk, pack);

    let d2 = arena.local();
    let dadd = arena.alloc_op(Instruction::FP64 | Instruction::ADD, d2, &[d1, d1]);
    arena.push_back(blk, dadd);

    let out_hi = arena.local();
    let unpack = arena.alloc_indexed_op(Instruction::UNPACK_DOUBLE_2X32, 1, out_hi, &[d2]);
    arena.push_back(blk, unpack);

    fp64::run_pass(&mut arena, &mut hfm, blk);

    let nodes = arena.block_nodes(blk);
    assert_eq!(nodes.len(), 3);
    assert_eq!(arena.op(nodes[0]).map(|o| o.inst), Some(Instruction::CALL));
    assert_eq!(
        arena.op(nodes[1]).map(|o| o.inst),
        Some(Instruction::FP32 | Instruction::ADD)
    );
    assert_eq!(arena.op(nodes[2]).map(|o| o.inst), Some(Instruction::CALL));
    assert_eq!(arena.op(nodes[2]).map(|o| o.dest()), Some(OperandId::NONE));
    assert_eq!(
        arena.op(nodes[2]).and_then(|o| o.get_source(3)),
        Some(out_hi)
    );

    // Verify helper functions were registered.
    let expected_d2f = hfm
        .get_or_create_function_id(&mut arena, HelperFunctionName::ConvertDoubleToFloat)
        .ok()
        .map(|id| id as i32);
    let expected_f2d = hfm
        .get_or_create_function_id(&mut arena, HelperFunctionName::ConvertFloatToDouble)
        .ok()
        .map(|id| id as i32);
    assert_eq!(
        arena
            .op(nodes[0])
            .and_then(|o| o.get_source(0))
            .and_then(|s| arena.operand(s))
            .map(|o| o.value),
        expected_d2f
    );
    assert_eq!(
        arena
            .op(nodes[2])
            .and_then(|o| o.get_source(0))
            .and_then(|s| arena.operand(s))
            .map(|o| o.value),
        expected_f2d
    );
}

#[test]
fn optimizer_remove_node_preserves_side_effects_and_multi_dest_producers() {
    // MacNativeGames patch 0002 regression test:
    // 1. An atomic whose result is unused MUST keep its address producer live.
    // 2. A multi-dest op whose dest0 is dead and dest1 is live MUST keep its source live.
    let mut arena = IrArena::new();
    let rm = make_resource_manager(ShaderStage::Compute);
    let blk = arena.alloc_block(0);

    let arg = arena.argument(0);
    let c1 = arena.const_i32(1);

    // Chain feeding an unused atomic.
    let addr = arena.local();
    let addr_op = arena.alloc_op(Instruction::ADD, addr, &[arg, c1]);
    arena.push_back(blk, addr_op);

    let atomic_res = arena.local();
    let atomic_op = arena.alloc_op(Instruction::ATOMIC_ADD, atomic_res, &[addr, c1]);
    arena.push_back(blk, atomic_op);

    // Dead consumer of atomic_res.
    let dead_use_dst = arena.local();
    let dead_use = arena.alloc_op(Instruction::ADD, dead_use_dst, &[atomic_res, c1]);
    arena.push_back(blk, dead_use);

    // Multi-dest op whose dest0 is dead and dest1 is returned.
    let coord = arena.local();
    let coord_op = arena.alloc_op(Instruction::ADD, coord, &[arg, c1]);
    arena.push_back(blk, coord_op);

    let d0 = arena.local();
    let d1 = arena.local();
    let multi_op = arena.alloc_multi_op(Instruction::IMAGE_LOAD, 0, &[d0, d1], &[coord]);
    arena.push_back(blk, multi_op);

    let dead_d0_use_dst = arena.local();
    let dead_d0_use = arena.alloc_op(Instruction::ADD, dead_d0_use_dst, &[d0, c1]);
    arena.push_back(blk, dead_d0_use);

    let ret = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[d1]);
    arena.push_back(blk, ret);

    run_optimization_passes(&mut arena, &[blk], &rm);

    let kept: Vec<NodeId> = arena.block_nodes(blk);
    assert!(
        kept.contains(&addr_op),
        "atomic address producer must survive DCE"
    );
    assert!(
        kept.contains(&atomic_op),
        "side-effecting atomic must survive DCE"
    );
    assert!(
        !kept.contains(&dead_use),
        "dead consumer of atomic must be removed"
    );
    assert!(
        kept.contains(&coord_op),
        "multi-dest coordinate producer must survive DCE"
    );
    assert!(
        kept.contains(&multi_op),
        "partially live multi-dest op must survive DCE"
    );
    assert!(
        !kept.contains(&dead_d0_use),
        "dead consumer of d0 must be removed"
    );
    assert!(kept.contains(&ret));

    let _ = remove_node;
}

#[test]
fn optimizer_second_sweep_nx153_and_fragcoord_w_and_ddx() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut blocks = vec![blk];

    let defs = make_graphics_defs(ShaderStage::Fragment);
    let mut rm = make_resource_manager(ShaderStage::Fragment);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Fragment);
    let mut gpu = TestGpuAccessor {
        supports_fp64: true,
        logs: Vec::new(),
    };
    let options = default_options();
    let mut features = FeatureFlags::NONE;

    // FragmentCoord.w cancellation: (attr * frag_w) * (1.0 / frag_w) -> attr
    let attr_var = arena.const_i32(IoVariable::UserDefined as i32);
    let zero = arena.const_i32(0);
    let attr = arena.local();
    let n_attr = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::Input,
        attr,
        &[attr_var, zero],
    );
    arena.push_back(blk, n_attr);

    let fc_var = arena.const_i32(IoVariable::FragmentCoord as i32);
    let c3 = arena.const_i32(3);
    let fc_w = arena.local();
    let n_fc = arena.alloc_storage_op(Instruction::LOAD, StorageKind::Input, fc_w, &[fc_var, c3]);
    arena.push_back(blk, n_fc);

    let mul1 = arena.local();
    let n = arena.alloc_op(
        Instruction::FP32 | Instruction::MULTIPLY,
        mul1,
        &[attr, fc_w],
    );
    arena.push_back(blk, n);

    let f1 = arena.const_f32(1.0);
    let recip = arena.local();
    let n = arena.alloc_op(Instruction::FP32 | Instruction::DIVIDE, recip, &[f1, fc_w]);
    arena.push_back(blk, n);

    let mul2 = arena.local();
    let n = arena.alloc_op(
        Instruction::FP32 | Instruction::MULTIPLY,
        mul2,
        &[mul1, recip],
    );
    arena.push_back(blk, n);

    // ShuffleXor + SwizzleAdd -> Ddx
    let c1 = arena.const_i32(1);
    let c_clamp = arena.const_i32(0x1c03);
    let shfl = arena.local();
    let shfl_op = arena.alloc_op(Instruction::SHUFFLE_XOR, shfl, &[mul2, c1, c_clamp]);
    arena.push_back(blk, shfl_op);

    let ddx_mask = arena.const_i32(0b1001_1001);
    let ddx_res = arena.local();
    let swz_op = arena.alloc_op(Instruction::SWIZZLE_ADD, ddx_res, &[shfl, mul2, ddx_mask]);
    arena.push_back(blk, swz_op);

    let ret = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[ddx_res]);
    arena.push_back(blk, ret);

    // Track BindlessElimination defer_several sweep order (NX-153).
    let mut sweeps: Vec<bool> = Vec::new();
    let mut be_hook = |_ctx: &mut LoweringPassContext<'_>, _blk: BlockId, defer_several: bool| {
        sweeps.push(defer_several);
        Ok(())
    };
    let mut extra = OptimizerExtraPasses {
        global_to_storage: None,
        bindless_to_array: None,
        bindless_elimination: Some(&mut be_hook),
    };

    let mut pass_ctx = LoweringPassContext {
        arena: &mut arena,
        blocks: &mut blocks,
        hfm: &mut hfm,
        definitions: &defs,
        resource_manager: &mut rm,
        gpu_accessor: &mut gpu,
        options: &options,
        used_features: &mut features,
    };
    assert!(run_pass_with_hooks(&mut pass_ctx, &mut extra).is_ok());

    // Second sweep verified (first defer_several=true, then defer_several=false).
    assert_eq!(sweeps, vec![true, false]);

    // Final ops should be: Load(UserDefined), Ddx(attr), Return(ddx_res).
    let insts: Vec<Instruction> = arena
        .block_nodes(blk)
        .into_iter()
        .filter_map(|nid| arena.op(nid).map(|o| o.inst))
        .collect();
    assert_eq!(
        insts,
        vec![Instruction::LOAD, Instruction::DDX, Instruction::RETURN]
    );
    assert_eq!(
        arena
            .block_nodes(blk)
            .get(1)
            .and_then(|&nid| arena.op(nid))
            .and_then(|o| o.get_source(0)),
        Some(attr)
    );

    let _ = match_ddx_or_ddy;
}

#[test]
fn xmad_optimizer_32x16_constant_and_rejects_large_const() {
    // 32x16 pattern: ((x >> 16) * (y & 0xffff)) << 16 + (x & 0xffff) * (y & 0xffff)
    let build = |y_val: i32| -> Vec<Instruction> {
        let mut arena = IrArena::new();
        let rm = make_resource_manager(ShaderStage::Compute);
        let blk = arena.alloc_block(0);
        let x = arena.argument(0);
        let y = arena.const_i32(y_val);
        let mask16 = arena.const_i32(0xffff);
        let c16 = arena.const_i32(16);

        let x_lo = arena.local();
        let n = arena.alloc_op(Instruction::BITWISE_AND, x_lo, &[x, mask16]);
        arena.push_back(blk, n);
        let y_lo1 = arena.local();
        let n = arena.alloc_op(Instruction::BITWISE_AND, y_lo1, &[y, mask16]);
        arena.push_back(blk, n);
        let ll = arena.local();
        let n = arena.alloc_op(Instruction::MULTIPLY, ll, &[x_lo, y_lo1]);
        arena.push_back(blk, n);

        let x_hi = arena.local();
        let n = arena.alloc_op(Instruction::SHIFT_RIGHT_U32, x_hi, &[x, c16]);
        arena.push_back(blk, n);
        let y_lo2 = arena.local();
        let n = arena.alloc_op(Instruction::BITWISE_AND, y_lo2, &[y, mask16]);
        arena.push_back(blk, n);
        let hl_mul = arena.local();
        let n = arena.alloc_op(Instruction::MULTIPLY, hl_mul, &[x_hi, y_lo2]);
        arena.push_back(blk, n);
        let hl = arena.local();
        let n = arena.alloc_op(Instruction::SHIFT_LEFT, hl, &[hl_mul, c16]);
        arena.push_back(blk, n);

        let res = arena.local();
        let n = arena.alloc_op(Instruction::ADD, res, &[hl, ll]);
        arena.push_back(blk, n);
        let ret = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[res]);
        arena.push_back(blk, ret);

        xmad::run_pass(&mut arena, blk);
        run_optimization_passes(&mut arena, &[blk], &rm);

        arena
            .block_nodes(blk)
            .into_iter()
            .filter_map(|nid| arena.op(nid).map(|o| o.inst))
            .collect()
    };

    // Valid 16-bit constant collapses to Multiply + Return.
    assert_eq!(
        build(0x1234),
        vec![Instruction::MULTIPLY, Instruction::RETURN]
    );
    // Constant > 0xffff must NOT collapse into single 32-bit Multiply.
    assert_ne!(
        build(0x1_0001),
        vec![Instruction::MULTIPLY, Instruction::RETURN]
    );
}

#[test]
fn optimizer_propagate_pack_and_phi_collapse() {
    let mut arena = IrArena::new();
    let rm = make_resource_manager(ShaderStage::Fragment);
    let b0 = arena.alloc_block(0);
    let b1 = arena.alloc_block(1);
    let b2 = arena.alloc_block(2);

    let a = arena.argument(0);
    let b = arena.argument(1);

    let packed = arena.local();
    let n_pack = arena.alloc_op(Instruction::PACK_HALF_2X16, packed, &[a, b]);
    arena.push_back(b0, n_pack);

    let lo = arena.local();
    let n_lo = arena.alloc_indexed_op(Instruction::UNPACK_HALF_2X16, 0, lo, &[packed]);
    arena.push_back(b0, n_lo);

    let hi = arena.local();
    let n_hi = arena.alloc_indexed_op(Instruction::UNPACK_HALF_2X16, 1, hi, &[packed]);
    arena.push_back(b0, n_hi);

    // Phi whose two sources are identical constants collapses away.
    let c7a = arena.const_i32(7);
    let c7b = arena.const_i32(7);
    let phi_dst = arena.local();
    let phi = arena.alloc_phi(b2, phi_dst);
    arena.phi_add_source(phi, b0, c7a);
    arena.phi_add_source(phi, b1, c7b);
    arena.push_back(b2, phi);

    let sum = arena.local();
    let n_add = arena.alloc_op(Instruction::ADD, sum, &[lo, hi]);
    arena.push_back(b2, n_add);
    let out = arena.local();
    let n_add2 = arena.alloc_op(Instruction::ADD, out, &[sum, phi_dst]);
    arena.push_back(b2, n_add2);
    let ret = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[out]);
    arena.push_back(b2, ret);

    run_optimization_passes(&mut arena, &[b0, b1, b2], &rm);

    assert!(
        arena.block_nodes(b0).is_empty(),
        "pack & unpack should be propagated and DCEd"
    );
    let b2_nodes = arena.block_nodes(b2);
    // Only ADD(a, b), ADD(sum, 7), RETURN(out) remain (phi removed).
    assert_eq!(b2_nodes.len(), 3);
    assert_eq!(arena.op(b2_nodes[0]).and_then(|o| o.get_source(0)), Some(a));
    assert_eq!(arena.op(b2_nodes[0]).and_then(|o| o.get_source(1)), Some(b));
    assert_eq!(
        arena
            .op(b2_nodes[1])
            .and_then(|o| o.get_source(1))
            .and_then(|s| arena.operand(s))
            .map(|o| o.value),
        Some(7)
    );
}

#[test]
fn utils_find_last_operation_blocks_loop_backedge_override() {
    // b0 branches to b_true (guard: arg0 == 0) and b_false; both flow into loop header b_loop.
    // b_loop has a back-edge from b_body (dominated by b_loop) carrying a different value!
    let mut arena = IrArena::new();
    let b0 = arena.alloc_block(0);
    let b_true = arena.alloc_block(1);
    let b_false = arena.alloc_block(2);
    let b_loop = arena.alloc_block(3);
    let b_body = arena.alloc_block(4);
    let b_use = arena.alloc_block(5);

    arena.set_block_next(b0, b_false);
    arena.set_block_branch(b0, b_true);
    arena.set_block_next(b_true, b_loop);
    arena.set_block_next(b_false, b_loop);
    arena.set_block_next(b_loop, b_body);
    arena.set_block_branch(b_body, b_loop);
    arena.set_block_branch(b_loop, b_use);

    if let Some(b) = arena.block_mut(b_true) {
        b.immediate_dominator = b0;
    }
    if let Some(b) = arena.block_mut(b_false) {
        b.immediate_dominator = b0;
    }
    if let Some(b) = arena.block_mut(b_loop) {
        b.immediate_dominator = b0;
    }
    if let Some(b) = arena.block_mut(b_body) {
        b.immediate_dominator = b_loop;
    }
    if let Some(b) = arena.block_mut(b_use) {
        b.immediate_dominator = b_loop;
    }

    let arg0 = arena.argument(0);
    let zero = arena.const_i32(0);
    let cmp = arena.local();
    let n_cmp = arena.alloc_op(Instruction::COMPARE_EQUAL, cmp, &[arg0, zero]);
    arena.push_back(b0, n_cmp);
    let lbl = arena.label();
    let br0 = arena.alloc_op(Instruction::BRANCH_IF_TRUE, lbl, &[cmp]);
    arena.push_back(b0, br0);

    // Same guard on b_loop -> b_use.
    let lbl2 = arena.label();
    let br_loop = arena.alloc_op(Instruction::BRANCH_IF_TRUE, lbl2, &[cmp]);
    arena.push_back(b_loop, br_loop);

    let v_true = arena.const_i32(10);
    let v_false = arena.const_i32(20);
    let v_back = arena.const_i32(30);
    let phi_dst = arena.local();
    let phi = arena.alloc_phi(b_loop, phi_dst);
    arena.phi_add_source(phi, b_false, v_false);
    arena.phi_add_source(phi, b_true, v_true);
    arena.phi_add_source(phi, b_body, v_back);
    arena.push_front(b_loop, phi);

    // Loop back-edge from b_body (dominated by b_loop) prevents assuming phi == v_true in b_use.
    assert_eq!(
        utils::find_last_operation(&arena, phi_dst, b_use, true),
        phi_dst
    );
}

#[test]
fn direct_cbe_writes_rejects_oob_and_missing_lane_and_clears_markers() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut defs = make_graphics_defs(ShaderStage::TessellationControl);
    defs.output_words = vec![attribute_consts::POSITION_X];
    let mut gpu = TestGpuAccessor::default();

    let base_lo_var = arena.const_i32(IoVariable::DirectCbeAddressLow as i32);
    let base_hi_var = arena.const_i32(IoVariable::DirectCbeAddressHigh as i32);
    let lane_var = arena.const_i32(IoVariable::SubgroupLaneId as i32);
    let base_lo = arena.local();
    let base_hi = arena.local();
    let lane = arena.local();
    let n_lo = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::Input,
        base_lo,
        &[base_lo_var],
    );
    arena.push_back(blk, n_lo);
    let n_hi = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::Input,
        base_hi,
        &[base_hi_var],
    );
    arena.push_back(blk, n_hi);
    let n_lane = arena.alloc_storage_op(Instruction::LOAD, StorageKind::Input, lane, &[lane_var]);
    arena.push_back(blk, n_lane);

    // Store A: missing lane term -> refused.
    let val = arena.const_i32(1);
    let st_no_lane = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::GlobalMemory,
        OperandId::NONE,
        &[base_lo, base_hi, val],
    );
    arena.push_back(blk, st_no_lane);

    // Store B: has base + masked lane*4, but offset >> 15 == 2 >= output_words.len() (1) -> refused.
    let c1f = arena.const_i32(0x1f);
    let masked_lane = arena.local();
    let n = arena.alloc_op(Instruction::BITWISE_AND, masked_lane, &[lane, c1f]);
    arena.push_back(blk, n);
    let c4 = arena.const_i32(4);
    let lane4 = arena.local();
    let n = arena.alloc_op(Instruction::MULTIPLY, lane4, &[masked_lane, c4]);
    arena.push_back(blk, n);
    let c_oob = arena.const_i32(2 << 15);
    let a1 = arena.local();
    let n = arena.alloc_op(Instruction::ADD, a1, &[base_lo, lane4]);
    arena.push_back(blk, n);
    let a2 = arena.local();
    let n = arena.alloc_op(Instruction::ADD, a2, &[a1, c_oob]);
    arena.push_back(blk, n);
    let st_oob = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::GlobalMemory,
        OperandId::NONE,
        &[a2, base_hi, val],
    );
    arena.push_back(blk, st_oob);

    cbe::run_pass(&mut arena, &[blk], &defs, &mut gpu);

    // Both stores dropped, base_lo and base_hi turned into Copy(0).
    let nodes = arena.block_nodes(blk);
    assert!(!nodes.contains(&st_no_lane));
    assert!(!nodes.contains(&st_oob));
    assert_eq!(arena.op(n_lo).map(|o| o.inst), Some(Instruction::COPY));
    assert_eq!(arena.op(n_hi).map(|o| o.inst), Some(Instruction::COPY));
    assert!(gpu.logs.iter().any(|l| l.contains("2 stores not decoded")));
}
