// SPDX-License-Identifier: MIT
//! Unit tests for WU-7.5.1 Ampere SM86 core and ALU instruction emitters.
//!
//! Includes ported encodings and behavioral checks from:
//! - `dm/gfx/tests/test_dmsh_ampere_alu.py` (`Brev`, `HalfImmediate`, `Vote`)
//! - `dm/gfx/tests/test_dmsh_ampere_mem.py::Pokopia` (`F2FP.MERGE_C`, `F2I.F16`, `HADD2`/`HMUL2` imm, `ERRBAR`)
//! - `NX-055` (`AGuardCull` `0x80d`), `APixelCovered` (`0x925`), `F2IP`, `I2F`/`F2F` directed rounding,
//!   `F2I64`/`I2F64`, `MUFU`, `IADD3`/`IMAD`/`LEA`/`SHF`/`LOP3`/`PRMT`/`SGXT`/`BMSK`/`I2I`,
//!   `UP2UR`/`PLOP3`/`PLOP3.SIGN`/`SHFL`, `AMapC0`/`ABindlessConstant`, and control flow.

use polar_xlate_decoders::{AmpereTable, DecodedFunction, DecodedProgram, InstOp};
use polar_xlate_ir::{
    ir_consts, register_consts, AttributeUsage, FeatureFlags, GpuAccessor, GpuGraphicsState,
    Instruction, IoVariable, IrArena, OperandType, OutputTopology, RegisterType, SetBindingPair,
    ShaderLogger, ShaderStage, StorageKind, TargetApi, TargetLanguage, TranslationFlags,
    TranslationOptions, XlateError,
};

use super::{a_map_c0, emit_ampere};
use crate::{EmitEnv, EmitterContext, ResourceManager, ShaderDefinitions};

#[derive(Default)]
struct MockAmpereAccessor {
    stage_bank: i32,
    c0_layout: Option<Vec<i32>>,
    stage_memory: Option<Vec<i32>>,
    subgroup_size: i32,
    texel_fetch_1d_handles: Vec<i32>,
    logs: Vec<String>,
}

impl ShaderLogger for MockAmpereAccessor {
    fn log(&mut self, message: &str) {
        self.logs.push(message.to_owned());
    }
}

impl GpuAccessor for MockAmpereAccessor {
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

    fn query_ampere_stage_bank(&self) -> i32 {
        self.stage_bank
    }

    fn query_ampere_compute_c0_layout(&self) -> Option<&[i32]> {
        self.c0_layout.as_deref()
    }

    fn query_ampere_stage_memory(&self) -> Option<&[i32]> {
        self.stage_memory.as_deref()
    }

    fn record_texel_fetch_1d(&mut self, handle: i32) {
        self.texel_fetch_1d_handles.push(handle);
    }

    fn query_host_subgroup_size(&self) -> i32 {
        if self.subgroup_size == 0 {
            32
        } else {
            self.subgroup_size
        }
    }
}

fn empty_program() -> DecodedProgram {
    let main_fn = DecodedFunction::new(0);
    match DecodedProgram::new(
        0,
        vec![main_fn],
        AttributeUsage::default(),
        FeatureFlags::NONE,
        0,
        0,
    ) {
        Ok(p) => p,
        Err(e) => panic!("failed to build empty program: {e}"),
    }
}

fn make_defs(stage: ShaderStage) -> ShaderDefinitions {
    if stage == ShaderStage::Compute {
        ShaderDefinitions::new_compute(stage, 32, 1, 1)
    } else {
        ShaderDefinitions::new_graphics(
            stage,
            GpuGraphicsState::default(),
            false,
            0,
            OutputTopology::TriangleStrip,
            0,
            Vec::new(),
            0,
            false,
            false,
            false,
            0,
            None,
        )
    }
}

/// Encode a 128-bit Ampere instruction from Python `(hi, lo)` tuple order into an [`InstOp`].
fn decode_hi_lo(addr: u64, hi: u64, lo: u64) -> InstOp {
    AmpereTable::get_op(addr, lo, hi)
}

/// Build an Ampere 128-bit `(lo, hi)` pair from individual bitfields for synthetic tests.
fn set_field(lo: &mut u64, hi: &mut u64, bit_lo: u32, bit_hi: u32, val: u64) {
    let width = bit_hi - bit_lo;
    let mask: u128 = if width >= 64 {
        u64::MAX as u128
    } else {
        (1u128 << width) - 1
    };
    let mut v: u128 = ((*hi as u128) << 64) | (*lo as u128);
    v &= !(mask << bit_lo);
    v |= ((val as u128) & mask) << bit_lo;
    *lo = v as u64;
    *hi = (v >> 64) as u64;
}

/// Construct a generic Ampere instruction with PT guard (`bits 12..15 = 7`).
fn make_ampere_op(opcode: i32, rd: i32, ra: i32, rb: i32, rc: i32) -> (u64, u64) {
    let mut lo = 0u64;
    let mut hi = 0u64;
    set_field(&mut lo, &mut hi, 0, 12, opcode as u64);
    set_field(
        &mut lo,
        &mut hi,
        12,
        15,
        register_consts::PREDICATE_TRUE_INDEX as u64,
    );
    set_field(&mut lo, &mut hi, 16, 24, rd as u64);
    set_field(&mut lo, &mut hi, 24, 32, ra as u64);
    set_field(&mut lo, &mut hi, 32, 40, rb as u64);
    set_field(&mut lo, &mut hi, 64, 72, rc as u64);
    (lo, hi)
}

fn emit_standalone_op(op: InstOp) -> Result<(IrArena, Vec<polar_xlate_ir::NodeId>), XlateError> {
    let mut arena = IrArena::new();
    let mut ctx = EmitterContext::new_standalone(&mut arena);
    emit_ampere(&mut ctx, op)?;
    let ops = ctx.into_operations();
    Ok((arena, ops))
}

fn has_inst(arena: &IrArena, ops: &[polar_xlate_ir::NodeId], inst: Instruction) -> bool {
    ops.iter()
        .any(|&nid| arena.op(nid).is_some_and(|op| op.inst == inst))
}

fn has_indexed_inst(
    arena: &IrArena,
    ops: &[polar_xlate_ir::NodeId],
    inst: Instruction,
    index: i32,
) -> bool {
    ops.iter().any(|&nid| {
        arena
            .op(nid)
            .is_some_and(|op| op.inst == inst && op.index == index)
    })
}

fn count_inst(arena: &IrArena, ops: &[polar_xlate_ir::NodeId], inst: Instruction) -> usize {
    ops.iter()
        .filter(|&&nid| arena.op(nid).is_some_and(|op| op.inst == inst))
        .count()
}

fn has_copy_to_reg(
    arena: &IrArena,
    ops: &[polar_xlate_ir::NodeId],
    index: i32,
    ty: RegisterType,
) -> bool {
    ops.iter().any(|&nid| {
        let Some(op) = arena.op(nid) else {
            return false;
        };
        if op.inst != Instruction::COPY {
            return false;
        }
        let Some(dest) = arena.operand(op.dest()) else {
            return false;
        };
        dest.ty == OperandType::Register
            && dest
                .register()
                .is_some_and(|r| r.index == index && r.ty == ty)
    })
}

fn has_const_i32(arena: &IrArena, ops: &[polar_xlate_ir::NodeId], expected: i32) -> bool {
    ops.iter().any(|&nid| {
        let Some(op) = arena.op(nid) else {
            return false;
        };
        op.sources.iter().any(|&sid| {
            arena
                .operand(sid)
                .is_some_and(|o| o.ty == OperandType::Constant && o.value == expected)
        })
    })
}

fn has_cbuf_source(
    arena: &IrArena,
    ops: &[polar_xlate_ir::NodeId],
    slot: i32,
    word_offset: i32,
) -> bool {
    ops.iter().any(|&nid| {
        let Some(op) = arena.op(nid) else {
            return false;
        };
        op.sources.iter().any(|&sid| {
            arena.operand(sid).is_some_and(|o| {
                o.ty == OperandType::ConstantBuffer
                    && o.cbuf_slot() == slot
                    && o.cbuf_offset() == word_offset
            })
        })
    })
}

fn run_with_stage(
    stage: ShaderStage,
    op: InstOp,
    stage_bank: i32,
    c0_layout: Option<Vec<i32>>,
) -> Result<(IrArena, Vec<polar_xlate_ir::NodeId>), XlateError> {
    let mut accessor = MockAmpereAccessor {
        stage_bank,
        c0_layout,
        stage_memory: None,
        subgroup_size: 32,
        texel_fetch_1d_handles: Vec::new(),
        logs: Vec::new(),
    };
    let defs = make_defs(stage);
    let mut rm = ResourceManager::new(stage, None);
    let attr = AttributeUsage::default();
    let prog = empty_program();
    let options = TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::AMPERE,
    );

    let mut arena = IrArena::new();
    let env = EmitEnv {
        gpu_accessor: &mut accessor,
        definitions: &defs,
        options: &options,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &prog, false, false);
    let start = ctx.operations_count();
    emit_ampere(&mut ctx, op)?;
    let ops = ctx.into_operations().split_off(start);
    Ok((arena, ops))
}

// ============================================================================
// Ported tests from dm/gfx/tests/test_dmsh_ampere_alu.py
// ============================================================================

#[test]
fn test_dmsh_ampere_alu_brev_reverses_bits() {
    // BREV R6, R19 (Pokemon Pokopia 6e8db04c25a53d8c)
    let op = decode_hi_lo(0, 0x001e_2400_0000_0000, 0x0000_0013_0006_7301);
    let (arena, ops) = match emit_standalone_op(op) {
        Ok(r) => r,
        Err(e) => panic!("BREV failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::BITFIELD_REVERSE));
    assert!(has_copy_to_reg(&arena, &ops, 6, RegisterType::Gpr));
}

#[test]
fn test_dmsh_ampere_alu_half_immediate_hadd2_and_hmul2() {
    // HADD2 R6, R6, (2.0h, 2.0h) (form 2, field 64 = R0; must use imm 0x40004000, NOT R0!)
    let hadd2 = decode_hi_lo(0, 0x000f_e200_0000_0800, 0x4000_4000_0606_7430);
    let (arena, ops) = match emit_standalone_op(hadd2) {
        Ok(r) => r,
        Err(e) => panic!("HADD2 imm failed: {e}"),
    };
    assert_eq!(
        count_inst(&arena, &ops, Instruction::FP32 | Instruction::ADD),
        2
    );
    assert!(has_inst(&arena, &ops, Instruction::PACK_HALF_2X16));
    assert!(has_const_i32(&arena, &ops, 0x4000_4000_u32 as i32));
    assert!(has_copy_to_reg(&arena, &ops, 6, RegisterType::Gpr));

    // HMUL2 R6, R6, (2.0h, 2.0h)
    let hmul2 = decode_hi_lo(
        0,
        0x000f_e200_0000_0800,
        (0x4000_4000_0606_7430 & !0xfff) | 0x432,
    );
    let (arena, ops) = match emit_standalone_op(hmul2) {
        Ok(r) => r,
        Err(e) => panic!("HMUL2 imm failed: {e}"),
    };
    assert_eq!(
        count_inst(&arena, &ops, Instruction::FP32 | Instruction::MULTIPLY),
        2
    );
    assert!(has_const_i32(&arena, &ops, 0x4000_4000_u32 as i32));
}

#[test]
fn test_dmsh_ampere_alu_voteu_writes_uniform_pred_and_leaves_lane_pred() {
    // VOTEU.ANY UP0, P0 (0x886, Yoshi and the Mysterious Book)
    let voteu = decode_hi_lo(0, 0x000f_e200_0000_0100, 0x0000_0000_003f_7886);
    let (arena, ops) = match emit_standalone_op(voteu) {
        Ok(r) => r,
        Err(e) => panic!("VOTEU failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::VOTE_ANY));
    assert!(has_copy_to_reg(
        &arena,
        &ops,
        0,
        RegisterType::UniformPredicate
    ));
    assert!(!has_copy_to_reg(&arena, &ops, 0, RegisterType::Predicate));

    // VOTE.ANY P0, P0 (0x806)
    let vote = decode_hi_lo(0, 0x000f_e200_0000_0100, 0x0000_0000_00ff_7806);
    let (arena, ops) = match emit_standalone_op(vote) {
        Ok(r) => r,
        Err(e) => panic!("VOTE failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::VOTE_ANY));
    assert!(has_copy_to_reg(&arena, &ops, 0, RegisterType::Predicate));
    assert!(!has_copy_to_reg(
        &arena,
        &ops,
        0,
        RegisterType::UniformPredicate
    ));
}

// ============================================================================
// Ported ALU tests from dm/gfx/tests/test_dmsh_ampere_mem.py::Pokopia
// ============================================================================

#[test]
fn test_pokopia_f2fp_merge_c_and_f2i_half_and_neg_imm() {
    // F2FP.MERGE_C R12, RZ, c[3][word 6], RZ
    let merge_first = decode_hi_lo(0, 0x000f_e200_0000_40ff, 0x00c0_0600_ff0c_7a3e);
    let (arena, ops) = match emit_standalone_op(merge_first) {
        Ok(r) => r,
        Err(e) => panic!("F2FP.MERGE_C first failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::PACK_HALF_2X16));
    assert!(has_inst(&arena, &ops, Instruction::SHIFT_LEFT));
    assert!(has_cbuf_source(&arena, &ops, 3, 6));
    assert!(has_copy_to_reg(&arena, &ops, 12, RegisterType::Gpr));

    // F2I.S32.F16.TRUNC R12, R12.H0 and .H1
    let f2i_low = decode_hi_lo(0, 0x000f_e200_0010_f100, 0x0000_000c_000c_7305);
    let (arena, ops) = match emit_standalone_op(f2i_low) {
        Ok(r) => r,
        Err(e) => panic!("F2I.H0 failed: {e}"),
    };
    assert!(has_indexed_inst(
        &arena,
        &ops,
        Instruction::UNPACK_HALF_2X16,
        0
    ));
    assert!(has_inst(
        &arena,
        &ops,
        Instruction::FP32 | Instruction::TRUNCATE
    ));
    assert!(has_inst(&arena, &ops, Instruction::CONVERT_FP32_TO_S32));

    let f2i_high = decode_hi_lo(0, 0x000f_e200_0010_f100, 0x1000_000c_000c_7305);
    let (arena, ops) = match emit_standalone_op(f2i_high) {
        Ok(r) => r,
        Err(e) => panic!("F2I.H1 failed: {e}"),
    };
    assert!(has_indexed_inst(
        &arena,
        &ops,
        Instruction::UNPACK_HALF_2X16,
        1
    ));

    // HADD2 R12, -RZ, (1.5, 1.5) vs HADD2 R12, -RZ, (-0.5, -0.5):
    // Both have bit 72 set (negate Ra = RZ -> 2 FP32 NEGATE ops). Bits 63/62 of 0xb800b800 belong
    // to the immediate (-0.5h) and MUST NOT emit extra NEGATE/ABSOLUTE ops on slot32.
    let hadd2_pos = decode_hi_lo(0, 0x000f_e200_0000_0900, 0x3e00_3e00_ff0c_7430);
    let (arena_p, ops_p) = match emit_standalone_op(hadd2_pos) {
        Ok(r) => r,
        Err(e) => panic!("HADD2 pos imm failed: {e}"),
    };
    let hadd2_neg = decode_hi_lo(0, 0x000f_e200_0000_0900, 0xb800_b800_ff0c_7430);
    let (arena, ops) = match emit_standalone_op(hadd2_neg) {
        Ok(r) => r,
        Err(e) => panic!("HADD2 neg imm failed: {e}"),
    };
    assert_eq!(
        count_inst(&arena_p, &ops_p, Instruction::FP32 | Instruction::NEGATE),
        2
    );
    assert_eq!(
        count_inst(&arena, &ops, Instruction::FP32 | Instruction::NEGATE),
        2
    );
    assert!(!has_inst(
        &arena,
        &ops,
        Instruction::FP32 | Instruction::ABSOLUTE
    ));
    assert!(has_const_i32(&arena, &ops, 0xb800_b800_u32 as i32));

    // ERRBAR (0x9ab) -> ANop (no ops emitted)
    let errbar = decode_hi_lo(0, 0x000f_c000_0000_0000, 0x0000_0000_0000_79ab);
    let (_arena, ops) = match emit_standalone_op(errbar) {
        Ok(r) => r,
        Err(e) => panic!("ERRBAR failed: {e}"),
    };
    assert!(ops.is_empty());
}

// ============================================================================
// NX-055: AGuardCull (0x80d) & APixelCovered (0x925)
// ============================================================================

#[test]
fn test_nx055_guard_cull_0x80d_vertex_and_rejection() {
    // 1) No predicate result (Pd = PT, Pd2 = PT, Ps = PT): always accepted as no-op (PRAGMATA / Kirby).
    let mut lo = 0u64;
    let mut hi = 0u64;
    set_field(&mut lo, &mut hi, 0, 12, 0x80d);
    set_field(&mut lo, &mut hi, 12, 15, 7);
    set_field(&mut lo, &mut hi, 32, 64, 0x8000_0007);
    set_field(&mut lo, &mut hi, 81, 84, 7);
    set_field(&mut lo, &mut hi, 84, 87, 7);
    set_field(&mut lo, &mut hi, 87, 90, 7);
    let op_nop = AmpereTable::get_op(0, lo, hi);
    let (_arena, ops) = match run_with_stage(ShaderStage::Fragment, op_nop, -1, None) {
        Ok(r) => r,
        Err(e) => panic!("0x80d no-pred should be no-op: {e}"),
    };
    assert!(ops.is_empty());

    // 2) Vertex guard-band cull: imm = 0x80000000, cmp = 6, Pd = P0 -> P0 = FALSE.
    set_field(&mut lo, &mut hi, 32, 64, 0x8000_0000);
    set_field(&mut lo, &mut hi, 76, 79, 6);
    set_field(&mut lo, &mut hi, 81, 84, 0);
    let op_cull = AmpereTable::get_op(0, lo, hi);
    let (arena, ops) = match run_with_stage(ShaderStage::Vertex, op_cull, -1, None) {
        Ok(r) => r,
        Err(e) => panic!("0x80d vertex guard cull failed: {e}"),
    };
    assert!(has_copy_to_reg(&arena, &ops, 0, RegisterType::Predicate));
    assert!(has_const_i32(&arena, &ops, ir_consts::FALSE));

    // 3) Same encoding in Fragment stage must be rejected.
    let err = run_with_stage(ShaderStage::Fragment, op_cull, -1, None);
    assert!(matches!(err, Err(XlateError::UnsupportedOpcode(_))));

    // 4) Wrong immediate in Vertex stage must be rejected.
    set_field(&mut lo, &mut hi, 32, 64, 0xc432_1111);
    let op_bad = AmpereTable::get_op(0, lo, hi);
    assert!(matches!(
        run_with_stage(ShaderStage::Vertex, op_bad, -1, None),
        Err(XlateError::UnsupportedOpcode(_))
    ));
}

#[test]
fn test_pixel_covered_0x925_forms_1_and_3_and_rejection() {
    let mut lo = 0u64;
    let mut hi = 0u64;
    set_field(&mut lo, &mut hi, 0, 12, 0x925);
    set_field(&mut lo, &mut hi, 12, 15, 7);
    set_field(&mut lo, &mut hi, 16, 24, 5); // Rd = R5
    set_field(&mut lo, &mut hi, 78, 81, 1); // form 1: covered pixel
    set_field(&mut lo, &mut hi, 81, 84, 7); // Pd = PT

    let op1 = AmpereTable::get_op(0, lo, hi);
    let (arena, ops) = match run_with_stage(ShaderStage::Fragment, op1, -1, None) {
        Ok(r) => r,
        Err(e) => panic!("0x925 form 1 failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::LOAD));
    assert!(has_inst(&arena, &ops, Instruction::CONDITIONAL_SELECT));
    assert!(has_const_i32(
        &arena,
        &ops,
        IoVariable::HelperInvocation as i32
    ));
    assert!(has_copy_to_reg(&arena, &ops, 5, RegisterType::Gpr));

    // Form 3: SampleId
    set_field(&mut lo, &mut hi, 78, 81, 3);
    let op3 = AmpereTable::get_op(0, lo, hi);
    let (arena, ops) = match run_with_stage(ShaderStage::Fragment, op3, -1, None) {
        Ok(r) => r,
        Err(e) => panic!("0x925 form 3 failed: {e}"),
    };
    assert!(has_const_i32(&arena, &ops, IoVariable::SampleId as i32));

    // Form 1 in Vertex stage fails; unsupported form 2 fails.
    assert!(matches!(
        run_with_stage(ShaderStage::Vertex, op1, -1, None),
        Err(XlateError::UnsupportedOpcode(_))
    ));
    set_field(&mut lo, &mut hi, 78, 81, 2);
    let op2 = AmpereTable::get_op(0, lo, hi);
    assert!(matches!(
        run_with_stage(ShaderStage::Fragment, op2, -1, None),
        Err(XlateError::UnsupportedOpcode(_))
    ));
}

// ============================================================================
// F2IP, I2F/F2F directed rounding, MUFU, F2I64, I2F64, FP64
// ============================================================================

#[test]
fn test_f2ip_pack_two_and_single_and_reject_invalid() {
    // F2IP.U8.F32.NTZ R4, R2, R3, RZ (form 1 = 0x243, bit 74 set)
    let (mut lo, mut hi) = make_ampere_op(0x243, 4, 2, 3, register_consts::REGISTER_ZERO_INDEX);
    set_field(&mut lo, &mut hi, 74, 75, 1); // NTZ
    set_field(&mut lo, &mut hi, 78, 80, 0); // RN
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("F2IP failed: {e}"),
    };
    assert_eq!(
        count_inst(&arena, &ops, Instruction::CONVERT_FP32_TO_U32),
        2
    );
    assert!(has_inst(&arena, &ops, Instruction::SHIFT_LEFT));
    assert!(has_inst(&arena, &ops, Instruction::BITWISE_OR));
    assert!(has_copy_to_reg(&arena, &ops, 4, RegisterType::Gpr));

    // Single-channel form (Ra = RZ, TRUNC = 3)
    set_field(
        &mut lo,
        &mut hi,
        24,
        32,
        register_consts::REGISTER_ZERO_INDEX as u64,
    );
    set_field(&mut lo, &mut hi, 78, 80, 3);
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("F2IP single failed: {e}"),
    };
    assert_eq!(
        count_inst(&arena, &ops, Instruction::CONVERT_FP32_TO_U32),
        1
    );
    assert!(has_inst(
        &arena,
        &ops,
        Instruction::FP32 | Instruction::TRUNCATE
    ));

    // Non-RZ Rc rejected
    set_field(&mut lo, &mut hi, 64, 72, 1);
    assert!(matches!(
        emit_standalone_op(AmpereTable::get_op(0, lo, hi)),
        Err(XlateError::UnsupportedOpcode(_))
    ));
}

#[test]
fn test_i2f_and_f2f_directed_rounding() {
    // I2F.F32.U32.RP R3, R1 (form 1 = 0x306, srcSize=2, dstSize=2, rnd=2 (.RP))
    let (mut lo, mut hi) = make_ampere_op(0x306, 3, 0, 1, 0);
    set_field(&mut lo, &mut hi, 75, 77, 2); // dst F32
    set_field(&mut lo, &mut hi, 78, 80, 2); // .RP
    set_field(&mut lo, &mut hi, 84, 86, 2); // src 32-bit
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("I2F.RP failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::CONVERT_U32_TO_FP32));
    assert!(has_inst(&arena, &ops, Instruction::CONVERT_FP32_TO_U32));
    assert!(has_inst(&arena, &ops, Instruction::ADD));

    // F2F.F16.F32.RZ R4, R2 (form 1 = 0x304, srcSize=2, dstSize=1, rnd=3 (.RZ))
    let (mut lo, mut hi) = make_ampere_op(0x304, 4, 0, 2, 0);
    set_field(&mut lo, &mut hi, 75, 77, 1); // dst F16
    set_field(&mut lo, &mut hi, 78, 80, 3); // .RZ
    set_field(&mut lo, &mut hi, 84, 86, 2); // src F32
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("F2F.F16.RZ failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::PACK_HALF_2X16));
    assert!(has_indexed_inst(
        &arena,
        &ops,
        Instruction::UNPACK_HALF_2X16,
        0
    ));
    assert!(has_const_i32(&arena, &ops, 0xffff));
}

#[test]
fn test_mufu_turns_to_radians_and_f16_and_double() {
    // MUFU.SIN R1, R2 (form 1 = 0x308, op=1)
    let (mut lo, mut hi) = make_ampere_op(0x308, 1, 0, 2, 0);
    set_field(&mut lo, &mut hi, 74, 80, 1); // SIN
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("MUFU.SIN failed: {e}"),
    };
    assert!(has_inst(
        &arena,
        &ops,
        Instruction::FP32 | Instruction::ROUND
    ));
    assert!(has_inst(
        &arena,
        &ops,
        Instruction::FP32 | Instruction::SUBTRACT
    ));
    assert!(has_inst(
        &arena,
        &ops,
        Instruction::FP32 | Instruction::SINE
    ));

    // MUFU.F16.EX2 R1, R2.H1 (bit 73 = half, bits 60..62 = 1 -> H1, op = 2 -> EX2)
    set_field(&mut lo, &mut hi, 60, 62, 1);
    set_field(&mut lo, &mut hi, 73, 74, 1);
    set_field(&mut lo, &mut hi, 74, 80, 2);
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("MUFU.F16.EX2 failed: {e}"),
    };
    assert!(has_indexed_inst(
        &arena,
        &ops,
        Instruction::UNPACK_HALF_2X16,
        1
    ));
    assert!(has_inst(
        &arena,
        &ops,
        Instruction::FP32 | Instruction::EXPONENT_B2
    ));
    assert!(has_inst(&arena, &ops, Instruction::PACK_HALF_2X16));

    // MUFU.F16.RCP64H rejected
    set_field(&mut lo, &mut hi, 74, 80, 6);
    assert!(matches!(
        emit_standalone_op(AmpereTable::get_op(0, lo, hi)),
        Err(XlateError::UnsupportedOpcode(_))
    ));
}

#[test]
fn test_f2i64_and_i2f64_and_fp64_alu() {
    // F2I.S64.F32.RN R2, R4 (form 1 = 0x311, signed=1, dstSize=3, srcSize=2)
    let (mut lo, mut hi) = make_ampere_op(0x311, 2, 0, 4, 0);
    set_field(&mut lo, &mut hi, 72, 73, 1); // signed
    set_field(&mut lo, &mut hi, 75, 77, 3); // 64-bit dst
    set_field(&mut lo, &mut hi, 84, 86, 2); // F32 src
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("F2I64 failed: {e}"),
    };
    assert!(has_copy_to_reg(&arena, &ops, 2, RegisterType::Gpr));
    assert!(has_copy_to_reg(&arena, &ops, 3, RegisterType::Gpr));

    // I2F.F32.S64.RN R6, R4 (form 1 = 0x312, signed=1, dstSize=2, srcSize=3)
    let (mut lo, mut hi) = make_ampere_op(0x312, 6, 0, 4, 0);
    set_field(&mut lo, &mut hi, 74, 75, 1); // signed
    set_field(&mut lo, &mut hi, 75, 77, 2); // F32 dst
    set_field(&mut lo, &mut hi, 84, 86, 3); // 64-bit src
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("I2F64 failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::FIND_MSB_U32));
    assert!(has_copy_to_reg(&arena, &ops, 6, RegisterType::Gpr));

    // DADD R0, R2, R4 (form 1 = 0x229, second addend in Rc = R4)
    let (lo, hi) = make_ampere_op(0x229, 0, 2, 0, 4);
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("DADD failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::FP64 | Instruction::ADD));
    assert!(has_copy_to_reg(&arena, &ops, 0, RegisterType::Gpr));
    assert!(has_copy_to_reg(&arena, &ops, 1, RegisterType::Gpr));
}

// ============================================================================
// Integer ALU, bitwise, predicate, uniform datapath, and c[0]/bindless mapping
// ============================================================================

#[test]
fn test_iadd3_imad_lea_shf_lop3_bmsk_sgxt_i2i() {
    // IADD3.X R4, P0, P1, R1, R2, R3, P2, !PT (form 1 = 0x210, bit 74 = .X)
    let (mut lo, mut hi) = make_ampere_op(0x210, 4, 1, 2, 3);
    set_field(&mut lo, &mut hi, 74, 75, 1); // .X
    set_field(&mut lo, &mut hi, 81, 84, 0); // P0
    set_field(&mut lo, &mut hi, 84, 87, 1); // P1
    set_field(&mut lo, &mut hi, 87, 90, 2); // P2
    set_field(&mut lo, &mut hi, 77, 80, 7); // PT
    set_field(&mut lo, &mut hi, 80, 81, 1); // !PT
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("IADD3.X failed: {e}"),
    };
    assert!(has_copy_to_reg(&arena, &ops, 4, RegisterType::Gpr));
    assert!(has_copy_to_reg(&arena, &ops, 0, RegisterType::Predicate));
    assert!(has_copy_to_reg(&arena, &ops, 1, RegisterType::Predicate));

    // IMAD.WIDE.U32 R6, P0, R1, R2, R8 (form 1 = 0x225)
    let (mut lo, mut hi) = make_ampere_op(0x225, 6, 1, 2, 8);
    set_field(&mut lo, &mut hi, 81, 84, 0); // P0 carry out
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("IMAD.WIDE failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::MULTIPLY));
    assert!(has_inst(&arena, &ops, Instruction::MULTIPLY_HIGH_U32));
    assert!(has_copy_to_reg(&arena, &ops, 6, RegisterType::Gpr));
    assert!(has_copy_to_reg(&arena, &ops, 7, RegisterType::Gpr));
    assert!(has_copy_to_reg(&arena, &ops, 0, RegisterType::Predicate));

    // LEA.HI.X.SX32 R5, P0, R1, R2, RZ, 3 (form 1 = 0x211)
    let (mut lo, mut hi) = make_ampere_op(0x211, 5, 1, 2, register_consts::REGISTER_ZERO_INDEX);
    set_field(&mut lo, &mut hi, 73, 74, 1); // .SX32
    set_field(&mut lo, &mut hi, 74, 75, 1); // .X
    set_field(&mut lo, &mut hi, 75, 80, 3); // shift = 3
    set_field(&mut lo, &mut hi, 80, 81, 1); // .HI
    set_field(&mut lo, &mut hi, 81, 84, 0); // P0
    set_field(&mut lo, &mut hi, 87, 90, 1); // P1 carry in
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("LEA.HI.X.SX32 failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::SHIFT_RIGHT_S32));
    assert!(has_copy_to_reg(&arena, &ops, 5, RegisterType::Gpr));
    assert!(has_copy_to_reg(&arena, &ops, 0, RegisterType::Predicate));

    // ULOP3.LUT UR2, UP0, UR1, UR3, UR4, 0x96, UP1 (form 1 = 0x292, uniform)
    let (mut lo, mut hi) = make_ampere_op(0x292, 2, 1, 3, 4);
    set_field(&mut lo, &mut hi, 72, 80, 0x96); // A ^ B ^ C
    set_field(&mut lo, &mut hi, 80, 81, 1); // .PAND
    set_field(&mut lo, &mut hi, 81, 84, 0); // UP0
    set_field(&mut lo, &mut hi, 87, 90, 1); // UP1
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("ULOP3 failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::BITWISE_EXCLUSIVE_OR));
    assert!(has_copy_to_reg(&arena, &ops, 2, RegisterType::Uniform));
    assert!(has_copy_to_reg(
        &arena,
        &ops,
        0,
        RegisterType::UniformPredicate
    ));

    // BMSK R5, R4, R5 (form 1 = 0x21b)
    let (lo, hi) = make_ampere_op(0x21b, 5, 4, 5, 0);
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("BMSK failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::BITWISE_AND));
    assert!(has_copy_to_reg(&arena, &ops, 5, RegisterType::Gpr));

    // I2I.U8.S32.SAT R3, R2 (form 1 = 0x238, dst=0 U8)
    let (lo, hi) = make_ampere_op(0x238, 3, 0, 2, 0);
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("I2I failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::CLAMP));
    assert!(has_const_i32(&arena, &ops, 255));
}

#[test]
fn test_up2ur_and_plop3_sign() {
    // UP2UR UR4, URZ, 0x40 (0x883)
    let mut lo = 0u64;
    let mut hi = 0u64;
    set_field(&mut lo, &mut hi, 0, 12, 0x883);
    set_field(&mut lo, &mut hi, 12, 15, 7);
    set_field(&mut lo, &mut hi, 16, 22, 4); // UR4
    set_field(
        &mut lo,
        &mut hi,
        24,
        30,
        register_consts::UNIFORM_ZERO_INDEX as u64,
    );
    set_field(&mut lo, &mut hi, 32, 64, 0x40);
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("UP2UR failed: {e}"),
    };
    assert!(has_copy_to_reg(&arena, &ops, 4, RegisterType::Uniform));
    assert!(has_const_i32(&arena, &ops, 0x40));

    // PLOP3.SIGN P1, PT, R2.SIGN, R3.SIGN, R4.SIGN, 0x80 (0x21f)
    let (mut lo, mut hi) = make_ampere_op(0x21f, 0, 2, 3, 4);
    set_field(&mut lo, &mut hi, 72, 80, 0x80); // a & b & c
    set_field(&mut lo, &mut hi, 81, 84, 1); // P1
    set_field(&mut lo, &mut hi, 84, 87, 7); // PT
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("PLOP3.SIGN failed: {e}"),
    };
    assert_eq!(count_inst(&arena, &ops, Instruction::COMPARE_LESS), 3);
    assert!(has_copy_to_reg(&arena, &ops, 1, RegisterType::Predicate));
}

#[test]
fn test_map_c0_compute_layout_and_stage_bank_and_bindless() {
    // Compute layout: [ubos=2, ssbos=1, textures=2, size=0x90, push=0x10, sepTex=1, sepSamp=1, push1=0x10]
    let layout = vec![2, 1, 2, 0x90, 0x10, 1, 1, 0x10];
    let mut accessor = MockAmpereAccessor {
        stage_bank: 26,
        c0_layout: Some(layout),
        stage_memory: None,
        subgroup_size: 32,
        texel_fetch_1d_handles: Vec::new(),
        logs: Vec::new(),
    };
    let defs = make_defs(ShaderStage::Compute);
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let attr = AttributeUsage::default();
    let prog = empty_program();
    let options = TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::AMPERE | TranslationFlags::COMPUTE,
    );
    let mut arena = IrArena::new();
    let env = EmitEnv {
        gpu_accessor: &mut accessor,
        definitions: &defs,
        options: &options,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let ctx = EmitterContext::new(&mut arena, env, &mut rm, &prog, false, false);

    // Push block 0: 0x10..0x20 -> c[24] + 0x00
    assert_eq!(a_map_c0(&ctx, 0, 0x14).ok(), Some((24, 0x04)));
    // Push block 1: 0x20..0x30 -> c[24] + 0x100
    assert_eq!(a_map_c0(&ctx, 0, 0x28).ok(), Some((24, 0x108)));
    // UBOs: 0x30..0x50 -> c[0] + 0x210
    assert_eq!(a_map_c0(&ctx, 0, 0x40).ok(), Some((0, 0x220)));
    // SSBOs: 0x50..0x60 -> c[0] + 0x310
    assert_eq!(a_map_c0(&ctx, 0, 0x58).ok(), Some((0, 0x318)));
    // Textures: 0x60..0x70 -> c[2] + 0x20
    assert_eq!(a_map_c0(&ctx, 0, 0x68).ok(), Some((2, 0x28)));
    // Separate textures: 0x70..0x78 -> c[2] + 0x168
    assert_eq!(a_map_c0(&ctx, 0, 0x70).ok(), Some((2, 0x168)));
    // Separate samplers: 0x78..0x80 -> c[2] + 0x568
    assert_eq!(a_map_c0(&ctx, 0, 0x78).ok(), Some((2, 0x568)));
    // Images: 0x80..0x90 -> c[2] + 0x120
    assert_eq!(a_map_c0(&ctx, 0, 0x80).ok(), Some((2, 0x120)));
    // Stage push bank c[26] -> c[24] + 0x200
    assert_eq!(a_map_c0(&ctx, 26, 0x10).ok(), Some((24, 0x210)));
    // Wrong stage bank c[25] rejected
    assert!(matches!(
        a_map_c0(&ctx, 25, 0x10),
        Err(XlateError::UnsupportedOpcode(_))
    ));

    // LDC bindless (0x582): Rd = R4, URa = UR2, Rb = R3, offset = 8, size = 4 (32-bit), bit 91 = 1
    let mut lo = 0u64;
    let mut hi = 0u64;
    set_field(&mut lo, &mut hi, 0, 12, 0x582);
    set_field(&mut lo, &mut hi, 12, 15, 7);
    set_field(&mut lo, &mut hi, 16, 24, 4); // Rd = R4
    set_field(&mut lo, &mut hi, 24, 30, 2); // URa = UR2
    set_field(&mut lo, &mut hi, 38, 54, 8); // offset = 8
    set_field(&mut lo, &mut hi, 64, 72, 3); // Rb = R3
    set_field(&mut lo, &mut hi, 73, 76, 4); // size = 32-bit
    set_field(&mut lo, &mut hi, 91, 92, 1); // bindless
    let (arena_b, ops_b) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("LDC bindless failed: {e}"),
    };
    let has_gmem_load = ops_b.iter().any(|&nid| {
        arena_b.op(nid).is_some_and(|op| {
            op.inst == Instruction::LOAD && op.storage_kind == StorageKind::GlobalMemory
        })
    });
    assert!(has_gmem_load);
    assert!(has_copy_to_reg(&arena_b, &ops_b, 4, RegisterType::Gpr));
}

#[test]
fn test_control_flow_bra_kill_exit_ret() {
    // BRA +0x20 (next = 0x10, target = 0x30 -> word offset = 0x20 / 4 = 8)
    let mut lo = 0u64;
    let mut hi = 0u64;
    set_field(&mut lo, &mut hi, 0, 12, 0x947);
    set_field(&mut lo, &mut hi, 12, 15, 7); // PT guard
    set_field(&mut lo, &mut hi, 34, 82, 8); // +32 bytes
    set_field(&mut lo, &mut hi, 87, 90, 0); // P0 condition
    set_field(&mut lo, &mut hi, 91, 92, 1); // uniform UP0 condition
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("BRA failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::BRANCH_IF_TRUE));

    // KILL with PT condition
    let mut lo = 0u64;
    let mut hi = 0u64;
    set_field(&mut lo, &mut hi, 0, 12, 0x95b);
    set_field(&mut lo, &mut hi, 12, 15, 7);
    set_field(&mut lo, &mut hi, 87, 90, 7);
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("KILL failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::DISCARD));

    // RET in main fails; RET in non-main succeeds
    let mut lo = 0u64;
    let mut hi = 0u64;
    set_field(&mut lo, &mut hi, 0, 12, 0x950);
    set_field(&mut lo, &mut hi, 12, 15, 7);
    let ret_op = AmpereTable::get_op(0, lo, hi);
    assert!(matches!(
        emit_standalone_op(ret_op),
        Err(XlateError::UnsupportedOpcode(_))
    ));

    let mut arena = IrArena::new();
    let mut ctx = EmitterContext::new_standalone(&mut arena);
    ctx.is_non_main = true;
    assert!(emit_ampere(&mut ctx, ret_op).is_ok());
    let ops = ctx.into_operations();
    assert!(has_inst(&arena, &ops, Instruction::RETURN));
}

// ============================================================================
// WU-7.5.2: Ported tests from dm/gfx/tests/test_dmsh_ampere_mem.py
// ============================================================================

#[test]
fn test_dmsh_ampere_mem_ldg_reads_address_before_false_guard_zeroing() {
    // LDG.!P0 R5, [R5 + UR4] (Unreal Engine 5.4 bounds-checked scene data read)
    let ldg = decode_hi_lo(0, 0x000e_a200_081e_890f, 0x0000_0004_0505_7981);
    let (arena, ops) = match emit_standalone_op(ldg) {
        Ok(r) => r,
        Err(e) => panic!("LDG.!P0 failed: {e}"),
    };

    // Locate first IADD (address computation UR4 + R5), first COPY to R5 with Const(0), and LOAD.
    let iadd_pos = ops
        .iter()
        .position(|&n| arena.op(n).is_some_and(|op| op.inst == Instruction::ADD));
    let zero_r5_pos = ops.iter().position(|&n| {
        let Some(op) = arena.op(n) else {
            return false;
        };
        if op.inst != Instruction::COPY {
            return false;
        }
        let dst_r5 = arena
            .operand(op.dest())
            .and_then(|o| o.register())
            .is_some_and(|r| r.index == 5 && r.ty == RegisterType::Gpr);
        let src_zero = op
            .get_source(0)
            .and_then(|s| arena.operand(s))
            .is_some_and(|o| o.ty == OperandType::Constant && o.value == 0);
        dst_r5 && src_zero
    });
    let branch_pos = ops.iter().position(|&n| {
        arena
            .op(n)
            .is_some_and(|op| op.inst == Instruction::BRANCH_IF_FALSE)
    });
    let load_pos = ops.iter().position(|&n| {
        arena.op(n).is_some_and(|op| {
            op.inst == Instruction::LOAD && op.storage_kind == StorageKind::GlobalMemory
        })
    });

    assert!(iadd_pos.is_some(), "expected address IADD");
    assert!(zero_r5_pos.is_some(), "expected R5 = 0 before branch");
    assert!(branch_pos.is_some(), "expected predicated BranchIfFalse");
    assert!(load_pos.is_some(), "expected GlobalMemory LOAD");
    assert!(
        iadd_pos < zero_r5_pos && zero_r5_pos < branch_pos && branch_pos < load_pos,
        "address must be computed and snapshotted BEFORE R5 is zeroed"
    );
}

#[test]
fn test_dmsh_ampere_mem_ldg128_tags_global_vector_group() {
    // LDG.E.128 R4, [R8.64] (0x381, size=6 B128, bit 72 = raPair)
    let (mut lo, mut hi) = make_ampere_op(0x381, 4, 8, 0, 0);
    set_field(&mut lo, &mut hi, 72, 73, 1); // 64-bit Ra pair
    set_field(&mut lo, &mut hi, 73, 76, 6); // LsSize::B128
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("LDG.128 failed: {e}"),
    };

    let loads: Vec<(i32, i32, i32)> = ops
        .iter()
        .filter_map(|&n| arena.op(n))
        .filter(|op| op.inst == Instruction::LOAD && op.storage_kind == StorageKind::GlobalMemory)
        .map(|op| {
            (
                op.global_vector_count,
                op.global_vector_word,
                op.global_vector_group,
            )
        })
        .collect();
    assert_eq!(loads, vec![(4, 0, 1), (4, 1, 1), (4, 2, 1), (4, 3, 1)]);
}

#[test]
fn test_dmsh_ampere_mem_atomg_cas_0x3a9_and_rejects_64bit() {
    // ATOMG.CAS R30, [R38.64], R30, R31 (0x3a9, Zelda OoT foliage compute)
    let cas = decode_hi_lo(0, 0x000e_a400_001e_e11f, 0x0000_001e_261e_73a9);
    let (arena, ops) = match emit_standalone_op(cas) {
        Ok(r) => r,
        Err(e) => panic!("ATOMG.CAS failed: {e}"),
    };
    assert!(ops.iter().any(|&n| {
        arena.op(n).is_some_and(|op| {
            op.inst == Instruction::ATOMIC_COMPARE_AND_SWAP
                && op.storage_kind == StorageKind::GlobalMemory
        })
    }));
    assert!(has_copy_to_reg(&arena, &ops, 30, RegisterType::Gpr));

    // 64-bit ATOMG.CAS (hi | (1 << 9) sets size bits 73..76 != 0) must be rejected.
    let cas64 = decode_hi_lo(
        0,
        0x000e_a400_001e_e11f | (1u64 << 9),
        0x0000_001e_261e_73a9,
    );
    assert!(matches!(
        emit_standalone_op(cas64),
        Err(XlateError::UnsupportedOpcode(_))
    ));
}

#[test]
fn test_dmsh_ampere_mem_suatom_and_sured_and_c0_image_mapping() {
    // SUATOM.ADD.U32 R12, [R3], R12 on c[0] word 12 (Donkey Kong Bananza)
    let suatom = decode_hi_lo(0, 0x002e_a200_001e_e000, 0x0000_0c0c_030c_7593);
    // Layout [0, 0, 3, 0x40, 0] and [0, 0, 1, 0x40, 0, 1, 1] both map word 12 -> image slot 1.
    for layout in [vec![0, 0, 3, 0x40, 0], vec![0, 0, 1, 0x40, 0, 1, 1]] {
        let (arena, ops) = match run_with_stage(ShaderStage::Compute, suatom, -1, Some(layout)) {
            Ok(r) => r,
            Err(e) => panic!("SUATOM failed: {e}"),
        };
        assert!(ops.iter().any(|&n| {
            arena
                .op(n)
                .is_some_and(|op| op.inst == Instruction::IMAGE_ATOMIC)
        }));
        assert!(has_copy_to_reg(&arena, &ops, 12, RegisterType::Gpr));
    }

    // SURED.ADD.U32 [R4], R0 on 2D image (Mario Kart World 1.8.0)
    let sured = decode_hi_lo(0, 0x000f_e200_0010_e000, 0x6000_0c00_0400_759f);
    let (arena, ops) = match run_with_stage(
        ShaderStage::Compute,
        sured,
        -1,
        Some(vec![0, 0, 3, 0x40, 0]),
    ) {
        Ok(r) => r,
        Err(e) => panic!("SURED failed: {e}"),
    };
    assert!(ops.iter().any(|&n| {
        arena
            .op(n)
            .is_some_and(|op| op.inst == Instruction::IMAGE_ATOMIC)
    }));
}

#[test]
fn test_dmsh_ampere_mem_shared_stride_atoms_cas_hist_inc_and_membar() {
    // STS.U32 [R2 * 4], R3 (stride=1 -> << 2, plus 1 SHIFT_LEFT in emit_store's get_bit_offset)
    let sts4 = decode_hi_lo(0, 0x000f_e800_0000_4800, 0x0000_0003_0202_7388);
    let (arena, ops) = match emit_standalone_op(sts4) {
        Ok(r) => r,
        Err(e) => panic!("STS scaled 4 failed: {e}"),
    };
    assert_eq!(count_inst(&arena, &ops, Instruction::SHIFT_LEFT), 2);
    assert!(has_const_i32(&arena, &ops, 2));

    // STS.U64 [R2 * 8], R3:R4 (stride=2 -> << 3)
    let sts8 = decode_hi_lo(0, 0x000f_e800_0000_8a00, 0x0000_0003_0202_7388);
    let (arena, ops) = match emit_standalone_op(sts8) {
        Ok(r) => r,
        Err(e) => panic!("STS scaled 8 failed: {e}"),
    };
    assert_eq!(count_inst(&arena, &ops, Instruction::SHIFT_LEFT), 3);
    assert!(has_const_i32(&arena, &ops, 3));

    // STS.U32 [R2 * 16], R3 (stride=3 -> << 4, Pokemon Pokopia)
    let sts16 = decode_hi_lo(0, 0x0001_e400_0000_c800, 0x0000_0003_0202_7388);
    let (arena, ops) = match emit_standalone_op(sts16) {
        Ok(r) => r,
        Err(e) => panic!("STS scaled 16 failed: {e}"),
    };
    assert_eq!(count_inst(&arena, &ops, Instruction::SHIFT_LEFT), 2);
    assert!(has_const_i32(&arena, &ops, 4));

    // STS.U32 [R2], R3 (stride=0 -> no stride SHIFT_LEFT, only emit_store's get_bit_offset)
    let sts_bytes = decode_hi_lo(0, 0x000f_e800_0000_0800, 0x0000_0003_0202_7388);
    let (arena, ops) = match emit_standalone_op(sts_bytes) {
        Ok(r) => r,
        Err(e) => panic!("STS bytes failed: {e}"),
    };
    assert_eq!(count_inst(&arena, &ops, Instruction::SHIFT_LEFT), 1);

    // ATOMS.CAS R1, [RZ + 4], R0, R1 (Fire Emblem Fortune's Weave)
    let atoms_cas = decode_hi_lo(0, 0x000e_6400_0180_0001, 0x0000_0400_ff01_738d);
    let (arena, ops) = match emit_standalone_op(atoms_cas) {
        Ok(r) => r,
        Err(e) => panic!("ATOMS.CAS failed: {e}"),
    };
    assert!(ops.iter().any(|&n| {
        arena.op(n).is_some_and(|op| {
            op.inst == Instruction::ATOMIC_COMPARE_AND_SWAP
                && op.storage_kind == StorageKind::SharedMemory
        })
    }));

    // ATOMS.POPC.INC (0xf8c, Pokemon Pokopia luminance histogram hist[R3]++)
    let hist_inc = decode_hi_lo(0, 0x0011_e400_0d00_403f, 0x0000_0000_03ff_7f8c);
    let (arena, ops) = match emit_standalone_op(hist_inc) {
        Ok(r) => r,
        Err(e) => panic!("ATOMS.POPC.INC failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::ATOMIC_ADD));
    assert!(has_const_i32(&arena, &ops, 1));
    assert!(has_inst(&arena, &ops, Instruction::SHIFT_LEFT));

    // MEMBAR (0x992) -> MEMORY_BARRIER
    let membar = decode_hi_lo(0, 0x000f_ec00_0000_5000, 0x0000_0000_0000_7992);
    let (arena, ops) = match emit_standalone_op(membar) {
        Ok(r) => r,
        Err(e) => panic!("MEMBAR failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::MEMORY_BARRIER));
}

#[test]
fn test_nx056_pokopia_tld_1d_row_wrap_and_txd_uniform_handle() {
    // TLD.1D.LZ R12, R12, texture slot 0 (c0 word 4 -> c2 word 8 via AMapC0)
    let tld_1d = decode_hi_lo(0, 0x000f_e200_009e_01ff, 0x1000_04ff_0c0c_7b66);
    let mut accessor = MockAmpereAccessor {
        stage_bank: -1,
        c0_layout: Some(vec![0, 0, 3, 0x40, 0]),
        stage_memory: None,
        subgroup_size: 32,
        texel_fetch_1d_handles: Vec::new(),
        logs: Vec::new(),
    };
    let defs = make_defs(ShaderStage::Compute);
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let attr = AttributeUsage::default();
    let prog = empty_program();
    let options = TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::AMPERE | TranslationFlags::COMPUTE,
    );
    let mut arena = IrArena::new();
    let env = EmitEnv {
        gpu_accessor: &mut accessor,
        definitions: &defs,
        options: &options,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &prog, false, false);
    let start = ctx.operations_count();
    assert!(emit_ampere(&mut ctx, tld_1d).is_ok());
    let ops = ctx.into_operations().split_off(start);

    assert!(has_inst(&arena, &ops, Instruction::BITWISE_AND));
    assert!(has_const_i32(&arena, &ops, 0x3fff));
    assert!(has_inst(&arena, &ops, Instruction::SHIFT_RIGHT_U32));
    assert!(has_const_i32(&arena, &ops, 14));
    assert!(ops.iter().any(|&n| {
        arena.op(n).is_some_and(|op| {
            op.inst == Instruction::TEXTURE_SAMPLE
                && op
                    .texture
                    .as_deref()
                    .is_some_and(|m| m.ty == polar_xlate_ir::SamplerType::TEXTURE_2D)
        })
    }));
    assert_eq!(accessor.texel_fetch_1d_handles, vec![8]);

    // TXD through uniform register UR4 (0xf6c) keeps bindless handle in source 0
    let txd = decode_hi_lo(0, 0x0001_4200_0c1e_03ff, 0x2000_0404_0016_7f6c);
    let (arena_t, ops_t) = match emit_standalone_op(txd) {
        Ok(r) => r,
        Err(e) => panic!("TXD bindless UR4 failed: {e}"),
    };
    let tex_node = ops_t
        .iter()
        .find_map(|&n| arena_t.op(n).filter(|op| op.texture.is_some()));
    let Some(tex_op) = tex_node else {
        panic!("expected TextureOperation for TXD");
    };
    assert_eq!(tex_op.inst, Instruction::TEXTURE_SAMPLE);
    let Some(meta) = tex_op.texture.as_deref() else {
        panic!("expected TextureOpMeta");
    };
    assert!(meta.flags.contains(polar_xlate_ir::TextureFlags::BINDLESS));
    assert!(meta
        .flags
        .contains(polar_xlate_ir::TextureFlags::DERIVATIVES));
}

#[test]
fn test_ldtram_per_vertex_attributes_and_rejection() {
    // LDTRAM.AB R4, a[0x84] -> attr 0 (location 0, component 1), loads vertices 0 and 1 into R4, R5
    let mut lo = 0u64;
    let mut hi = 0u64;
    set_field(&mut lo, &mut hi, 0, 12, 0x3ad);
    set_field(&mut lo, &mut hi, 12, 15, 7);
    set_field(&mut lo, &mut hi, 16, 24, 4); // Rd = R4
    set_field(&mut lo, &mut hi, 64, 72, 0x84 >> 2); // word addr
    set_field(&mut lo, &mut hi, 72, 73, 0); // .AB
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("LDTRAM.AB failed: {e}"),
    };
    assert_eq!(count_inst(&arena, &ops, Instruction::LOAD), 2);
    assert!(has_const_i32(
        &arena,
        &ops,
        IoVariable::UserDefinedPerVertex as i32
    ));
    assert!(has_copy_to_reg(&arena, &ops, 4, RegisterType::Gpr));
    assert!(has_copy_to_reg(&arena, &ops, 5, RegisterType::Gpr));

    // LDTRAM.C R6, a[0x84] -> loads vertex 2 only into R6
    set_field(&mut lo, &mut hi, 16, 24, 6);
    set_field(&mut lo, &mut hi, 72, 73, 1); // .C
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("LDTRAM.C failed: {e}"),
    };
    assert_eq!(count_inst(&arena, &ops, Instruction::LOAD), 1);
    assert!(has_copy_to_reg(&arena, &ops, 6, RegisterType::Gpr));

    // Non-user attribute (e.g. a[0x70] Position) rejected
    set_field(&mut lo, &mut hi, 64, 72, 0x70 >> 2);
    assert!(matches!(
        emit_standalone_op(AmpereTable::get_op(0, lo, hi)),
        Err(XlateError::UnsupportedOpcode(_))
    ));
}

// ============================================================================
// WU-7.5.3: Tensor/Matrix (HMMA / IMMA / LDSM / MOVM), REDUX, MATCH, HSET2/HSETP2/HMNMX2
// ============================================================================

#[test]
fn test_nx057_warp_shuffle_masks_32_lane_segment_on_64_lane_subgroup() {
    // Compare warp_shuffle on 32-lane vs 64-lane host subgroup (Adreno 650).
    let mut arena32 = IrArena::new();
    let mut ctx32 = EmitterContext::new_standalone(&mut arena32);
    let val32 = ctx32.register_parts(1, RegisterType::Gpr);
    let idx32 = ctx32.const_i32(5);
    let _ = super::tensor::warp_shuffle(&mut ctx32, val32, idx32, false);
    let ops32 = ctx32.into_operations();
    assert!(has_inst(&arena32, &ops32, Instruction::SHUFFLE));
    assert!(!has_const_i32(&arena32, &ops32, !31));

    let mut arena64 = IrArena::new();
    let mut ctx64 = EmitterContext::new_standalone(&mut arena64);
    let val64 = ctx64.register_parts(1, RegisterType::Gpr);
    let idx64 = ctx64.const_i32(5);
    let _ = super::tensor::warp_shuffle(&mut ctx64, val64, idx64, true);
    let ops64 = ctx64.into_operations();
    assert!(has_inst(&arena64, &ops64, Instruction::SHUFFLE));
    assert!(has_const_i32(&arena64, &ops64, !31));
    assert!(has_const_i32(
        &arena64,
        &ops64,
        IoVariable::SubgroupLaneId as i32
    ));
}

#[test]
fn test_nx058_hmma_compute_matrix_multiply_add_and_per_lane_fallback() {
    // HMMA.16816.F16 R4, R8, R12, R16 (opcode 0x23c, size=1 via bit 75=1, f32=0 bit 76=0)
    let (mut lo, mut hi) = make_ampere_op(0x23c, 4, 8, 12, 16);
    set_field(&mut lo, &mut hi, 75, 76, 1); // m16n8k16
    let hmma_f16 = AmpereTable::get_op(0, lo, hi);

    // Compute shader: lowers to MATRIX_MULTIPLY_ADD + allocates hmma_scratch (256 * 1 words for 32 threads)
    let mut accessor = MockAmpereAccessor::default();
    let defs = make_defs(ShaderStage::Compute);
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let attr = AttributeUsage::default();
    let prog = empty_program();
    let options = TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::AMPERE | TranslationFlags::COMPUTE,
    );
    let mut arena = IrArena::new();
    let env = EmitEnv {
        gpu_accessor: &mut accessor,
        definitions: &defs,
        options: &options,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &prog, false, false);
    let start = ctx.operations_count();
    assert!(emit_ampere(&mut ctx, hmma_f16).is_ok());
    let ops = ctx.into_operations().split_off(start);

    assert_eq!(
        count_inst(&arena, &ops, Instruction::MATRIX_MULTIPLY_ADD),
        1
    );
    let mma = ops.iter().find_map(|&n| {
        arena
            .op(n)
            .filter(|o| o.inst == Instruction::MATRIX_MULTIPLY_ADD)
    });
    assert_eq!(mma.map(|o| (o.dests.len(), o.sources.len())), Some((2, 11)));
    assert!(has_copy_to_reg(&arena, &ops, 4, RegisterType::Gpr));
    assert!(has_copy_to_reg(&arena, &ops, 5, RegisterType::Gpr));
    assert!(rm.hmma_scratch_memory_id >= 0);

    // Non-compute (Fragment) or F32-accumulator HMMA.16816: lowers per-lane with 64 FP32 FMAs
    set_field(&mut lo, &mut hi, 76, 77, 1); // F32 accumulator
    let hmma_f32 = AmpereTable::get_op(0, lo, hi);
    let (arena_f, ops_f) = match run_with_stage(ShaderStage::Compute, hmma_f32, -1, None) {
        Ok(r) => r,
        Err(e) => panic!("HMMA.16816.F32 failed: {e}"),
    };
    assert_eq!(
        count_inst(
            &arena_f,
            &ops_f,
            Instruction::FP32 | Instruction::FUSED_MULTIPLY_ADD
        ),
        64
    );
    for reg in 4..8 {
        assert!(has_copy_to_reg(&arena_f, &ops_f, reg, RegisterType::Gpr));
    }
}

#[test]
fn test_nx059_imma_16832_sat_and_fail_closed_validation() {
    // IMMA.16832.S8.S8.SAT R4, R8.ROW, R12.COL, R16 (0x237)
    // size=5: bit 75=1, bits 85..87=2; B.COL bit 74=1; aSigned bit 76=1; bSigned bit 78=1; SAT bit 82=1
    let (mut lo, mut hi) = make_ampere_op(0x237, 4, 8, 12, 16);
    set_field(&mut lo, &mut hi, 74, 75, 1); // B.COL
    set_field(&mut lo, &mut hi, 75, 76, 1); // size bit 0
    set_field(&mut lo, &mut hi, 76, 77, 1); // A signed
    set_field(&mut lo, &mut hi, 78, 79, 1); // B signed
    set_field(&mut lo, &mut hi, 82, 83, 1); // .SAT
    set_field(&mut lo, &mut hi, 85, 87, 2); // size bits 1..2 -> 5 (m16n8k32)

    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("IMMA.16832.S8.S8.SAT failed: {e}"),
    };
    assert!(has_inst(&arena, &ops, Instruction::BITFIELD_EXTRACT_S32));
    assert!(has_inst(&arena, &ops, Instruction::MULTIPLY));
    assert!(has_const_i32(&arena, &ops, i32::MIN));
    assert!(has_const_i32(&arena, &ops, i32::MAX));
    for reg in 4..8 {
        assert!(has_copy_to_reg(&arena, &ops, reg, RegisterType::Gpr));
    }

    // Fail-closed: sparse bit 72 rejected
    let (lo_sp, mut hi_sp) = (lo, hi);
    set_field(&mut { lo_sp }, &mut hi_sp, 72, 73, 1);
    assert!(matches!(
        emit_standalone_op(AmpereTable::get_op(0, lo_sp, hi_sp)),
        Err(XlateError::UnsupportedOpcode(_))
    ));

    // Fail-closed: 4-bit source (bit 83) rejected
    let (mut lo_4, mut hi_4) = (lo, hi);
    set_field(&mut lo_4, &mut hi_4, 83, 84, 1);
    assert!(matches!(
        emit_standalone_op(AmpereTable::get_op(0, lo_4, hi_4)),
        Err(XlateError::UnsupportedOpcode(_))
    ));
}

#[test]
fn test_nx060_nx061_ldsm_mt88_barriers_matrix_load_and_wide_subgroup() {
    // LDSM.16.MT88.4 R20, [R3] (Donkey Kong Bananza upscaler 7629d857a0a93833 +0x1ce0)
    let ldsm = decode_hi_lo(0, 0x000f_e200_0000_4200, 0x0000_0000_0314_783b);

    // 1) Compute shader: SubgroupBarrier, 4x MatrixLoad (mode=1, m=0..3), SubgroupBarrier; NO stride shift on R3!
    let (arena_c, ops_c) = match run_with_stage(ShaderStage::Compute, ldsm, -1, None) {
        Ok(r) => r,
        Err(e) => panic!("LDSM compute failed: {e}"),
    };
    assert_eq!(
        count_inst(&arena_c, &ops_c, Instruction::SUBGROUP_BARRIER),
        2
    );
    assert_eq!(count_inst(&arena_c, &ops_c, Instruction::MATRIX_LOAD), 4);
    assert!(!has_inst(&arena_c, &ops_c, Instruction::SHIFT_LEFT));
    let bar_positions: Vec<usize> = ops_c
        .iter()
        .enumerate()
        .filter_map(|(idx, &n)| {
            arena_c
                .op(n)
                .filter(|o| o.inst == Instruction::SUBGROUP_BARRIER)
                .map(|_| idx)
        })
        .collect();
    let load_positions: Vec<usize> = ops_c
        .iter()
        .enumerate()
        .filter_map(|(idx, &n)| {
            arena_c
                .op(n)
                .filter(|o| o.inst == Instruction::MATRIX_LOAD)
                .map(|_| idx)
        })
        .collect();
    assert!(bar_positions[0] < load_positions[0] && load_positions[3] < bar_positions[1]);

    // 2) Non-compute with 64-lane subgroup: lowers directly via ldsm_lane with !31 warp-segment masking.
    let mut accessor = MockAmpereAccessor {
        stage_bank: -1,
        c0_layout: None,
        stage_memory: None,
        subgroup_size: 64,
        texel_fetch_1d_handles: Vec::new(),
        logs: Vec::new(),
    };
    let defs = make_defs(ShaderStage::Fragment);
    let mut rm = ResourceManager::new(ShaderStage::Fragment, None);
    let attr = AttributeUsage::default();
    let prog = empty_program();
    let options = TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::AMPERE,
    );
    let mut arena_f = IrArena::new();
    let env = EmitEnv {
        gpu_accessor: &mut accessor,
        definitions: &defs,
        options: &options,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena_f, env, &mut rm, &prog, false, false);
    let start = ctx.operations_count();
    assert!(emit_ampere(&mut ctx, ldsm).is_ok());
    let ops_f = ctx.into_operations().split_off(start);
    assert_eq!(
        count_inst(&arena_f, &ops_f, Instruction::SUBGROUP_BARRIER),
        2
    );
    assert_eq!(count_inst(&arena_f, &ops_f, Instruction::MATRIX_LOAD), 0);
    assert!(has_inst(&arena_f, &ops_f, Instruction::SHUFFLE));
    assert!(has_const_i32(&arena_f, &ops_f, !31));
}

#[test]
fn test_movm_redux_match_and_half_compares_bf16_hmnmx2() {
    // MOVM.16.MT88 R6, R7 (0x23a, mode=0)
    let (lo, hi) = make_ampere_op(0x23a, 6, 7, 0, 0);
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("MOVM failed: {e}"),
    };
    assert_eq!(count_inst(&arena, &ops, Instruction::SHUFFLE), 2);
    assert!(has_copy_to_reg(&arena, &ops, 6, RegisterType::Gpr));

    // REDUX.SUM UR4, R5 (0x3c4, op=3 at bits 78..81)
    let (mut lo, mut hi) = make_ampere_op(0x3c4, 4, 5, 0, 0);
    set_field(&mut lo, &mut hi, 78, 81, 3); // SUM
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("REDUX.SUM failed: {e}"),
    };
    assert_eq!(count_inst(&arena, &ops, Instruction::SHUFFLE), 32);
    assert!(has_copy_to_reg(&arena, &ops, 4, RegisterType::Uniform));

    // MATCH.ALL R8, P1, R9 (0x3a1, any=0 bit 79=0, Pd=P1 at bits 81..84)
    let (mut lo, mut hi) = make_ampere_op(0x3a1, 8, 9, 0, 0);
    set_field(&mut lo, &mut hi, 81, 84, 1); // P1
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("MATCH.ALL failed: {e}"),
    };
    assert_eq!(count_inst(&arena, &ops, Instruction::SHUFFLE), 32);
    assert!(has_copy_to_reg(&arena, &ops, 8, RegisterType::Gpr));
    assert!(has_copy_to_reg(&arena, &ops, 1, RegisterType::Predicate));

    // HSETP2.LT.AND.H_AND.FTZ P0, P1, R2, R3, PT (form 1 = 0x234)
    let (mut lo, mut hi) = make_ampere_op(0x234, 0, 2, 3, 0);
    set_field(&mut lo, &mut hi, 69, 71, 0); // BoolOp::AND
    set_field(&mut lo, &mut hi, 71, 72, 1); // .H_AND
    set_field(&mut lo, &mut hi, 76, 80, 1); // FComp::LT
    set_field(&mut lo, &mut hi, 80, 81, 1); // .FTZ
    set_field(&mut lo, &mut hi, 81, 84, 0); // P0
    set_field(&mut lo, &mut hi, 84, 87, 1); // P1
    set_field(&mut lo, &mut hi, 87, 90, 7); // PT
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("HSETP2 failed: {e}"),
    };
    assert!(has_copy_to_reg(&arena, &ops, 0, RegisterType::Predicate));
    assert!(has_copy_to_reg(&arena, &ops, 1, RegisterType::Predicate));

    // HSET2.BF.GT.AND R5, R2, R3, PT (form 1 = 0x233, bit 71=.BF -> 0x3c00)
    let (mut lo, mut hi) = make_ampere_op(0x233, 5, 2, 3, 0);
    set_field(&mut lo, &mut hi, 71, 72, 1); // .BF
    set_field(&mut lo, &mut hi, 76, 80, 4); // FComp::GT
    set_field(&mut lo, &mut hi, 87, 90, 7); // PT
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("HSET2 failed: {e}"),
    };
    assert!(has_const_i32(&arena, &ops, 0x3c00));
    assert!(has_copy_to_reg(&arena, &ops, 5, RegisterType::Gpr));

    // HMNMX2.BF16_V2.NAN R6, R2, R3, P0 (form 1 = 0x240, bit 81=.NAN, bit 85=.BF16_V2)
    let (mut lo, mut hi) = make_ampere_op(0x240, 6, 2, 3, 0);
    set_field(&mut lo, &mut hi, 81, 82, 1); // .NAN
    set_field(&mut lo, &mut hi, 85, 86, 1); // .BF16_V2
    set_field(&mut lo, &mut hi, 87, 90, 0); // P0
    let (arena, ops) = match emit_standalone_op(AmpereTable::get_op(0, lo, hi)) {
        Ok(r) => r,
        Err(e) => panic!("HMNMX2.BF16_V2.NAN failed: {e}"),
    };
    assert!(has_const_i32(&arena, &ops, 0x7fff_0000));
    assert!(has_copy_to_reg(&arena, &ops, 6, RegisterType::Gpr));
}
