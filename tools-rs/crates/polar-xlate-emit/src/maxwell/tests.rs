// SPDX-License-Identifier: MIT
//! Unit tests for WU-7.4.1 Maxwell emitters (`core`, `move_pred`, `bitwise`).

use std::collections::BTreeMap;

use polar_xlate_decoders::inst_decoders::{
    Ccc, FComp, HalfSwizzle, MufuOp, OFmt, PMode, PixMode, SReg,
};
use polar_xlate_decoders::{
    DecodedFunction, DecodedProgram, EmitterKind, InstName, InstOp, MaxwellEmitter,
};
use polar_xlate_ir::{
    ir_consts, register_consts, AttributeUsage, FeatureFlags, GpuAccessor, GpuGraphicsState,
    Instruction, IoVariable, IrArena, OperandId, OperandType, OutputTopology, RegisterType,
    SetBindingPair, ShaderLogger, ShaderStage, StorageKind, TargetApi, TargetLanguage,
    TranslationFlags, TranslationOptions,
};

use crate::definitions::ShaderDefinitions;
use crate::maxwell::bitwise::{emit_prmt_value, lop3_from_truth_table};
use crate::maxwell::core::{
    add_with_carry, f16_bits_to_f32, flush_denormal, flush_denormal_for_compare, fp_min_max,
    get_condition, get_half_packed, get_half_unpacked, imm16_to_sint, imm20_to_float,
    imm20_to_sint, imm24_to_sint, negate_long, set_zn_flags,
};
use crate::maxwell::emit_maxwell;
use crate::maxwell::float_ops::get_fp_comparison;
use crate::resources::ResourceManager;
use crate::{EmitEnv, EmitterContext};

#[derive(Default)]
struct MockGpuAccessor {
    subgroup_size: i32,
    logs: Vec<String>,
    texel_fetch_1d_handles: Vec<i32>,
}

impl MockGpuAccessor {
    fn with_subgroup_size(subgroup_size: i32) -> Self {
        Self {
            subgroup_size,
            logs: Vec::new(),
            texel_fetch_1d_handles: Vec::new(),
        }
    }
}

impl ShaderLogger for MockGpuAccessor {
    fn log(&mut self, message: &str) {
        self.logs.push(message.to_owned());
    }
}

impl GpuAccessor for MockGpuAccessor {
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

    fn query_host_subgroup_size(&self) -> i32 {
        if self.subgroup_size == 0 {
            32
        } else {
            self.subgroup_size
        }
    }

    fn record_texel_fetch_1d(&mut self, handle: i32) {
        self.texel_fetch_1d_handles.push(handle);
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

fn default_options() -> TranslationOptions {
    TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::NONE,
    )
}

fn make_graphics_defs(stage: ShaderStage) -> ShaderDefinitions {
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

fn make_inst_op(emitter: MaxwellEmitter, raw: u64) -> InstOp {
    InstOp {
        address: 0,
        raw_opcode: raw,
        raw_opcode_hi: 0,
        name: InstName::Invalid,
        emitter: EmitterKind::Maxwell(emitter),
        props: polar_xlate_decoders::InstProps::NONE,
        is_ampere: false,
    }
}

fn eval_bitwise_ir(
    arena: &IrArena,
    ops: &[polar_xlate_ir::NodeId],
    init_regs: &[(i32, u32)],
    result: OperandId,
) -> Option<u32> {
    let mut vals: BTreeMap<OperandId, u32> = BTreeMap::new();
    let resolve = |id: OperandId, vals: &BTreeMap<OperandId, u32>| -> Option<u32> {
        if let Some(&v) = vals.get(&id) {
            return Some(v);
        }
        let opnd = arena.operand(id)?;
        match opnd.ty {
            OperandType::Constant => Some(opnd.value as u32),
            OperandType::Register => {
                let reg = opnd.register()?;
                if reg.is_rz() {
                    Some(0)
                } else {
                    init_regs
                        .iter()
                        .find(|(idx, _)| *idx == reg.index)
                        .map(|(_, v)| *v)
                }
            }
            _ => None,
        }
    };

    for &node in ops {
        let op = arena.op(node)?;
        let out = match op.inst {
            Instruction::COPY => resolve(op.get_source(0)?, &vals)?,
            Instruction::BITWISE_NOT => !resolve(op.get_source(0)?, &vals)?,
            Instruction::BITWISE_AND => {
                resolve(op.get_source(0)?, &vals)? & resolve(op.get_source(1)?, &vals)?
            }
            Instruction::BITWISE_OR => {
                resolve(op.get_source(0)?, &vals)? | resolve(op.get_source(1)?, &vals)?
            }
            Instruction::BITWISE_EXCLUSIVE_OR => {
                resolve(op.get_source(0)?, &vals)? ^ resolve(op.get_source(1)?, &vals)?
            }
            Instruction::SHIFT_LEFT => {
                let a = resolve(op.get_source(0)?, &vals)?;
                let b = resolve(op.get_source(1)?, &vals)?;
                a.wrapping_shl(b)
            }
            Instruction::SHIFT_RIGHT_S32 => {
                let a = resolve(op.get_source(0)?, &vals)? as i32;
                let b = resolve(op.get_source(1)?, &vals)?;
                a.wrapping_shr(b) as u32
            }
            Instruction::SHIFT_RIGHT_U32 => {
                let a = resolve(op.get_source(0)?, &vals)?;
                let b = resolve(op.get_source(1)?, &vals)?;
                a.wrapping_shr(b)
            }
            Instruction::ADD => {
                let a = resolve(op.get_source(0)?, &vals)?;
                let b = resolve(op.get_source(1)?, &vals)?;
                a.wrapping_add(b)
            }
            Instruction::SUBTRACT => {
                let a = resolve(op.get_source(0)?, &vals)?;
                let b = resolve(op.get_source(1)?, &vals)?;
                a.wrapping_sub(b)
            }
            Instruction::MAXIMUM_U32 => {
                let a = resolve(op.get_source(0)?, &vals)?;
                let b = resolve(op.get_source(1)?, &vals)?;
                a.max(b)
            }
            Instruction::MINIMUM_U32 => {
                let a = resolve(op.get_source(0)?, &vals)?;
                let b = resolve(op.get_source(1)?, &vals)?;
                a.min(b)
            }
            Instruction::COMPARE_NOT_EQUAL => {
                let a = resolve(op.get_source(0)?, &vals)?;
                let b = resolve(op.get_source(1)?, &vals)?;
                if a != b {
                    u32::MAX
                } else {
                    0
                }
            }
            Instruction::CONDITIONAL_SELECT => {
                let c = resolve(op.get_source(0)?, &vals)?;
                let t = resolve(op.get_source(1)?, &vals)?;
                let f = resolve(op.get_source(2)?, &vals)?;
                if c != 0 {
                    t
                } else {
                    f
                }
            }
            Instruction::BITFIELD_EXTRACT_U32 => {
                let base = resolve(op.get_source(0)?, &vals)?;
                let off = resolve(op.get_source(1)?, &vals)?;
                let bits = resolve(op.get_source(2)?, &vals)?;
                if bits == 0 || off >= 32 {
                    0
                } else if bits >= 32 {
                    base >> off
                } else {
                    (base >> off) & ((1u32 << bits) - 1)
                }
            }
            _ => return None,
        };
        if op.dest().is_some() {
            vals.insert(op.dest(), out);
        }
    }

    resolve(result, &vals)
}

#[test]
fn half_conversion_and_imm_helpers_exact() {
    assert_eq!(f16_bits_to_f32(0x0000).to_bits(), 0x0000_0000);
    assert_eq!(f16_bits_to_f32(0x8000).to_bits(), 0x8000_0000);
    assert_eq!(f16_bits_to_f32(0x3c00).to_bits(), 1.0_f32.to_bits());
    assert_eq!(f16_bits_to_f32(0xbc00).to_bits(), (-1.0_f32).to_bits());
    assert_eq!(f16_bits_to_f32(0x7bff).to_bits(), 65504.0_f32.to_bits());
    assert_eq!(
        f16_bits_to_f32(0x0001).to_bits(),
        2.0_f32.powi(-24).to_bits()
    );
    assert_eq!(
        f16_bits_to_f32(0x0400).to_bits(),
        2.0_f32.powi(-14).to_bits()
    );
    assert!(f16_bits_to_f32(0x7c00).is_infinite() && f16_bits_to_f32(0x7c00).is_sign_positive());
    assert!(f16_bits_to_f32(0xfc00).is_infinite() && f16_bits_to_f32(0xfc00).is_sign_negative());
    assert!(f16_bits_to_f32(0x7e00).is_nan());

    assert_eq!(imm16_to_sint(0xffff), -1);
    assert_eq!(imm20_to_sint(0x80000), -524_288);
    assert_eq!(imm20_to_sint(0x7ffff), 524_287);
    assert_eq!(imm20_to_float(0x3f800), 1.0_f32.to_bits() as i32);
    assert_eq!(imm24_to_sint(0x80_0000), -8_388_608);
}

#[test]
fn half_unpack_and_pack_modes() {
    let mut arena = IrArena::new();
    let mut ctx = EmitterContext::new_standalone(&mut arena);
    let src = ctx.register_parts(1, RegisterType::Gpr);

    let pair = get_half_unpacked(&mut ctx, src, HalfSwizzle::F16).ok();
    assert!(pair.is_some());
    let [lo, hi] = pair.unwrap_or([OperandId::NONE, OperandId::NONE]);
    let packed = get_half_packed(&mut ctx, OFmt::MRG_H0, [lo, hi], 2).ok();
    assert!(packed.is_some());

    let insts: Vec<Instruction> = ctx
        .operations()
        .iter()
        .filter_map(|&n| ctx.arena.op(n).map(|op| op.inst))
        .collect();
    assert_eq!(
        insts,
        vec![
            Instruction::UNPACK_HALF_2X16,
            Instruction::UNPACK_HALF_2X16,
            Instruction::UNPACK_HALF_2X16,
            Instruction::PACK_HALF_2X16,
        ]
    );
}

#[test]
fn nx054_fp_min_max_signed_zero_and_fast_paths() {
    // 1. Same operand folds without emitting IR.
    let mut arena = IrArena::new();
    let mut ctx = EmitterContext::new_standalone(&mut arena);
    let r0 = ctx.register_parts(0, RegisterType::Gpr);
    let p0 = ctx.register_parts(0, RegisterType::Predicate);
    assert_eq!(fp_min_max(&mut ctx, p0, r0, r0), r0);
    assert_eq!(ctx.operations_count(), 0);

    // 2. Opposite-sign operands with constant predicate PT (min) -> -|x|.
    let neg_r0 = ctx.fp_negate(r0);
    let pt = ctx.register_parts(
        register_consts::PREDICATE_TRUE_INDEX,
        RegisterType::Predicate,
    );
    let before = ctx.operations_count();
    let _res = fp_min_max(&mut ctx, pt, r0, neg_r0);
    let emitted: Vec<Instruction> = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n).map(|op| op.inst))
        .collect();
    assert_eq!(
        emitted,
        vec![
            Instruction::FP32 | Instruction::ABSOLUTE,
            Instruction::FP32 | Instruction::NEGATE,
        ]
    );

    // 3. Non-zero constant operand with PT emits direct FPMinimum without signed-zero tie-break.
    let c1 = ctx.const_f32(1.0);
    let before = ctx.operations_count();
    let _res = fp_min_max(&mut ctx, pt, r0, c1);
    let emitted: Vec<Instruction> = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n).map(|op| op.inst))
        .collect();
    assert_eq!(emitted, vec![Instruction::FP32 | Instruction::MINIMUM]);

    // 4. General dynamic operands emit signed-zero tie-break (OR + SHL 1 == 0).
    let r1 = ctx.register_parts(1, RegisterType::Gpr);
    let before = ctx.operations_count();
    let _res = fp_min_max(&mut ctx, p0, r0, r1);
    let emitted: Vec<Instruction> = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n).map(|op| op.inst))
        .collect();
    assert!(emitted.contains(&Instruction::BITWISE_OR));
    assert!(emitted.contains(&Instruction::SHIFT_LEFT));
    assert!(emitted.contains(&Instruction::COMPARE_EQUAL));
    assert!(emitted.contains(&(Instruction::FP32 | Instruction::MINIMUM)));
    assert!(emitted.contains(&(Instruction::FP32 | Instruction::MAXIMUM)));
    assert!(emitted.contains(&Instruction::BITWISE_AND));
}

#[test]
fn flush_denormal_and_alu_flag_helpers() {
    let mut arena = IrArena::new();
    let mut ctx = EmitterContext::new_standalone(&mut arena);

    let subnormal = ctx.const_f32(f32::from_bits(0x0000_0001));
    let flushed = flush_denormal(&mut ctx, subnormal);
    assert_eq!(ctx.arena.operand(flushed).map(|o| o.value), Some(0));

    let r0 = ctx.register_parts(0, RegisterType::Gpr);
    let normal_c = ctx.const_f32(2.0);
    let before = ctx.operations_count();
    let (fa, fb) = flush_denormal_for_compare(&mut ctx, r0, normal_c, true);
    // Normal non-zero constant skips flushing both sides (r0 skipped because b is normal const, b is non-subnormal const).
    assert_eq!(fa, r0);
    assert_eq!(fb, normal_c);
    assert_eq!(ctx.operations_count(), before);

    // Extended ZN flags AND with old ZF.
    let before = ctx.operations_count();
    set_zn_flags(&mut ctx, r0, true, true);
    let emitted: Vec<Instruction> = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n).map(|op| op.inst))
        .collect();
    assert_eq!(
        emitted,
        vec![
            Instruction::COMPARE_EQUAL,
            Instruction::BITWISE_AND,
            Instruction::COPY,
            Instruction::COMPARE_LESS,
            Instruction::COPY,
        ]
    );

    let r1 = ctx.register_parts(1, RegisterType::Gpr);
    let (_sum, carry) = add_with_carry(&mut ctx, r0, r1);
    assert!(carry.is_some());
    let (lo, hi) = negate_long(&mut ctx, r0, r1);
    assert!(lo.is_some() && hi.is_some());
}

#[test]
fn condition_codes_and_unimplemented_stubs() {
    let mut arena = IrArena::new();
    let mut gpu = MockGpuAccessor::default();
    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 1, 1, 1);
    let opts = default_options();
    let attr = AttributeUsage::default();
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let program = empty_program();
    let env = EmitEnv {
        gpu_accessor: &mut gpu,
        definitions: &defs,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &program, false, false);

    let f = get_condition(&mut ctx, Ccc::F, ir_consts::TRUE);
    assert_eq!(
        ctx.arena.operand(f).map(|o| o.value),
        Some(ir_consts::FALSE)
    );
    let t = get_condition(&mut ctx, Ccc::T, ir_consts::FALSE);
    assert_eq!(ctx.arena.operand(t).map(|o| o.value), Some(ir_consts::TRUE));
    let lt = get_condition(&mut ctx, Ccc::Lt, ir_consts::TRUE);
    assert!(lt.is_some());

    // Votevtg is silent; Cs2r logs the exact C# diagnostic.
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Votevtg, 0)).is_ok());
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Cs2r, 0)).is_ok());
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Nop, 0)).is_ok());
    drop(ctx);

    assert_eq!(
        gpu.logs,
        vec!["Shader instruction Cs2r is not implemented.".to_owned()]
    );
}

#[test]
fn nx070_pixld_myindex_and_covmask_fragment_only() {
    let encode_pixld = |dest: u64, src_a: u64, imm8: u64, dest_pred: u64, mode: PixMode| -> u64 {
        (dest & 0xff)
            | ((src_a & 0xff) << 8)
            | ((imm8 & 0xff) << 20)
            | ((u64::from(mode.raw()) & 0x7) << 31)
            | ((dest_pred & 0x7) << 45)
    };

    let mut arena = IrArena::new();
    let mut gpu = MockGpuAccessor::default();
    let defs = make_graphics_defs(ShaderStage::Fragment);
    let opts = default_options();
    let attr = AttributeUsage::default();
    let mut rm = ResourceManager::new(ShaderStage::Fragment, None);
    let program = empty_program();
    let env = EmitEnv {
        gpu_accessor: &mut gpu,
        definitions: &defs,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &program, false, false);
    let before = ctx.operations_count();

    let raw_myindex = encode_pixld(
        3,
        register_consts::REGISTER_ZERO_INDEX as u64,
        0,
        register_consts::PREDICATE_TRUE_INDEX as u64,
        PixMode::MY_INDEX,
    );
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Pixld, raw_myindex)).is_ok());

    let raw_covmask = encode_pixld(
        4,
        register_consts::REGISTER_ZERO_INDEX as u64,
        0,
        register_consts::PREDICATE_TRUE_INDEX as u64,
        PixMode::COVMASK,
    );
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Pixld, raw_covmask)).is_ok());

    let raw_offset = encode_pixld(
        5,
        register_consts::REGISTER_ZERO_INDEX as u64,
        0,
        register_consts::PREDICATE_TRUE_INDEX as u64,
        PixMode::OFFSET,
    );
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Pixld, raw_offset)).is_ok());

    let loaded_vars: Vec<i32> = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n))
        .filter(|op| op.inst == Instruction::LOAD && op.storage_kind == StorageKind::Input)
        .filter_map(|op| op.get_source(0).and_then(|s| ctx.arena.operand(s)))
        .map(|opnd| opnd.value)
        .collect();
    assert_eq!(
        loaded_vars,
        vec![IoVariable::SampleId as i32, IoVariable::SampleMaskIn as i32]
    );
    drop(ctx);

    assert_eq!(
        gpu.logs,
        vec!["Shader instruction Pixld (Offset) is not implemented.".to_owned()]
    );
}

#[test]
fn nx071_s2r_direct_cbe_and_subgroup_masks() {
    let encode_s2r = |dest: u64, sreg: SReg| -> u64 { (dest & 0xff) | ((sreg as u64) << 20) };

    let mut arena = IrArena::new();
    let mut gpu = MockGpuAccessor::with_subgroup_size(64);
    let defs = make_graphics_defs(ShaderStage::TessellationControl);
    let opts = default_options();
    let attr = AttributeUsage::default();
    let mut rm = ResourceManager::new(ShaderStage::TessellationControl, None);
    let program = empty_program();
    let env = EmitEnv {
        gpu_accessor: &mut gpu,
        definitions: &defs,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: true,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &program, false, false);
    let before = ctx.operations_count();

    assert!(emit_maxwell(
        &mut ctx,
        make_inst_op(
            MaxwellEmitter::S2r,
            encode_s2r(0, SReg::DirectCbeWriteAddressLow)
        )
    )
    .is_ok());
    assert!(emit_maxwell(
        &mut ctx,
        make_inst_op(
            MaxwellEmitter::S2r,
            encode_s2r(1, SReg::DirectCbeWriteAddressHigh)
        )
    )
    .is_ok());
    assert!(emit_maxwell(
        &mut ctx,
        make_inst_op(MaxwellEmitter::S2r, encode_s2r(2, SReg::VariableRate))
    )
    .is_ok());
    assert!(emit_maxwell(
        &mut ctx,
        make_inst_op(MaxwellEmitter::S2r, encode_s2r(3, SReg::LaneId))
    )
    .is_ok());
    assert!(emit_maxwell(
        &mut ctx,
        make_inst_op(MaxwellEmitter::S2r, encode_s2r(4, SReg::EqMask))
    )
    .is_ok());

    let loaded_vars: Vec<i32> = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n))
        .filter(|op| op.inst == Instruction::LOAD && op.storage_kind == StorageKind::Input)
        .filter_map(|op| op.get_source(0).and_then(|s| ctx.arena.operand(s)))
        .map(|opnd| opnd.value)
        .collect();
    assert_eq!(
        loaded_vars,
        vec![
            IoVariable::DirectCbeAddressLow as i32,
            IoVariable::DirectCbeAddressHigh as i32,
            IoVariable::SubgroupLaneId as i32,
            IoVariable::SubgroupLaneId as i32,
            IoVariable::SubgroupEqMask as i32,
            IoVariable::SubgroupEqMask as i32,
        ]
    );
}

#[test]
fn lop3_all_256_truth_tables_semantically_exact() {
    // Bit-parallel test vectors covering all 8 (a, b, c) input combinations simultaneously:
    // bit i corresponds to (a = (i>>2)&1, b = (i>>1)&1, c = i&1).
    const A: u32 = 0xf0;
    const B: u32 = 0xcc;
    const C: u32 = 0xaa;

    for imm in 0..=255i32 {
        let mut arena = IrArena::new();
        let mut ctx = EmitterContext::new_standalone(&mut arena);
        let ra = ctx.register_parts(0, RegisterType::Gpr);
        let rb = ctx.register_parts(1, RegisterType::Gpr);
        let rc = ctx.register_parts(2, RegisterType::Gpr);

        let res = lop3_from_truth_table(&mut ctx, ra, rb, rc, imm);
        assert!(res.is_some(), "LOP3 failed for truth table 0x{imm:02x}");
        let res_id = res.unwrap_or(OperandId::NONE);
        let eval = eval_bitwise_ir(
            ctx.arena,
            ctx.operations(),
            &[(0, A), (1, B), (2, C)],
            res_id,
        );
        assert_eq!(
            eval.map(|v| v & 0xff),
            Some(imm as u32),
            "LOP3 truth table mismatch for 0x{imm:02x}"
        );
    }
}

#[test]
fn prmt_all_modes_const_and_dynamic_exact() {
    let low_val = 0x83_42_81_10u32;
    let high_val = 0xf7_66_85_24u32;

    // Mode 0: nibble 0 -> byte 0 (0x10), nibble 1 -> byte 4 (0x24),
    // nibble 2 -> sign-ext byte 1 (0x81 -> 0xff), nibble 3 -> sign-ext byte 2 (0x42 -> 0x00).
    let sel_mode0 = 0x0000_a940i32;
    let expected_mode0 = 0x00_ff_24_10u32;

    let cases: &[(PMode, i32, u32)] = &[
        (PMode(0), sel_mode0, expected_mode0),
        (PMode::F4E, 2, 0x85_24_83_42),
        (PMode::B4E, 1, 0x66_f7_10_81),
        (PMode::RC8, 3, 0x83_83_83_83),
        (PMode::ECL, 2, 0x83_42_42_42),
        (PMode::ECR, 2, 0x42_42_81_10),
        (PMode::RC16, 1, 0x83_42_83_42),
    ];

    for &(mode, sel_imm, expected) in cases {
        // Constant selector path.
        let mut arena = IrArena::new();
        let mut ctx = EmitterContext::new_standalone(&mut arena);
        let lo = ctx.register_parts(0, RegisterType::Gpr);
        let hi = ctx.register_parts(1, RegisterType::Gpr);
        let sel = ctx.const_i32(sel_imm);
        let res = emit_prmt_value(&mut ctx, lo, sel, hi, mode).ok();
        assert!(res.is_some());
        let got = eval_bitwise_ir(
            ctx.arena,
            ctx.operations(),
            &[(0, low_val), (1, high_val)],
            res.unwrap_or(OperandId::NONE),
        );
        assert_eq!(got, Some(expected), "PRMT const failed for mode {mode:?}");

        // Dynamic selector path.
        let mut arena = IrArena::new();
        let mut ctx = EmitterContext::new_standalone(&mut arena);
        let lo = ctx.register_parts(0, RegisterType::Gpr);
        let hi = ctx.register_parts(1, RegisterType::Gpr);
        let sel = ctx.register_parts(2, RegisterType::Gpr);
        let res = emit_prmt_value(&mut ctx, lo, sel, hi, mode).ok();
        assert!(res.is_some());
        let got = eval_bitwise_ir(
            ctx.arena,
            ctx.operations(),
            &[(0, low_val), (1, high_val), (2, sel_imm as u32)],
            res.unwrap_or(OperandId::NONE),
        );
        assert_eq!(got, Some(expected), "PRMT dynamic failed for mode {mode:?}");
    }

    // Mode > 6 returns error via emit_prmt_r.
    let mut arena = IrArena::new();
    let mut ctx = EmitterContext::new_standalone(&mut arena);
    let raw_invalid_mode = 7u64 << 48;
    assert!(emit_maxwell(
        &mut ctx,
        make_inst_op(MaxwellEmitter::PrmtR, raw_invalid_mode)
    )
    .is_err());
}

#[test]
fn shift_bitfield_and_predicate_emitters_smoke() {
    let mut arena = IrArena::new();
    let mut ctx = EmitterContext::new_standalone(&mut arena);

    // Emit one representative from each group through the central dispatcher.
    let emitters = [
        (MaxwellEmitter::MovR, 0x0000_0000_0000_0102),
        (MaxwellEmitter::MovI, 0x0000_0000_0010_0003),
        (MaxwellEmitter::MovC, 0x0000_0000_0000_0004),
        (MaxwellEmitter::Mov32i, 0x0000_0000_1230_0005),
        (MaxwellEmitter::SelR, 0x0000_0000_0020_0106),
        (MaxwellEmitter::R2pI, 0x0000_0100_00f0_0100),
        (MaxwellEmitter::P2rI, 0x0000_0100_00f0_0107),
        (MaxwellEmitter::Pset, 0x0000_1000_0000_0008),
        (MaxwellEmitter::Psetp, 0x0000_0000_0000_0010),
        (MaxwellEmitter::Cset, 0x0000_1000_0000_0109),
        (MaxwellEmitter::Csetp, 0x0000_0000_0000_0210),
        (MaxwellEmitter::LopR, 0x0000_8000_0020_010a),
        (MaxwellEmitter::Lop3R, 0x0000_8000_ca20_010b),
        (MaxwellEmitter::ShfLR, 0x0004_8060_0020_010c),
        (MaxwellEmitter::ShfRI, 0x0000_0060_0040_010d),
        (MaxwellEmitter::ShlR, 0x0000_0000_0020_010e),
        (MaxwellEmitter::ShrI, 0x0001_0180_0040_010f),
        (MaxwellEmitter::BfeR, 0x0001_0100_0020_0110),
        (MaxwellEmitter::BfiRc, 0x0000_0100_0000_0111),
        (MaxwellEmitter::FloR, 0x0001_0200_0020_0012),
        (MaxwellEmitter::PopcR, 0x0000_0100_0020_0013),
    ];

    for (emitter, raw) in emitters {
        let before = ctx.operations_count();
        assert!(
            emit_maxwell(&mut ctx, make_inst_op(emitter, raw)).is_ok(),
            "emitter {emitter:?} failed"
        );
        assert!(
            ctx.operations_count() > before,
            "emitter {emitter:?} emitted no IR"
        );
    }
}

#[test]
fn nx067_unordered_fp_comparisons_lower_to_single_negated_ordered_compare() {
    let cases = [
        (FComp::LTU, Instruction::COMPARE_GREATER_OR_EQUAL),
        (FComp::LEU, Instruction::COMPARE_GREATER),
        (FComp::GTU, Instruction::COMPARE_LESS_OR_EQUAL),
        (FComp::NEU, Instruction::COMPARE_EQUAL),
        (FComp::GEU, Instruction::COMPARE_LESS),
    ];

    for (cond, expected_ordered) in cases {
        let mut arena = IrArena::new();
        let mut ctx = EmitterContext::new_standalone(&mut arena);
        let a = ctx.register_parts(0, RegisterType::Gpr);
        let b = ctx.register_parts(1, RegisterType::Gpr);

        let res = get_fp_comparison(&mut ctx, cond, a, b, Instruction::FP32);
        assert!(res.is_ok(), "comparison {cond:?} failed");

        let insts: Vec<Instruction> = ctx
            .operations()
            .iter()
            .filter_map(|&n| ctx.arena.op(n).map(|op| op.inst))
            .collect();
        assert_eq!(
            insts,
            vec![
                expected_ordered | Instruction::FP32,
                Instruction::BITWISE_NOT
            ],
            "NX-067 lowering mismatch for {cond:?}"
        );
    }

    // EQU is the sole exception: emits CompareEqual | FP32 + IsNan checks (skipping non-NaN constants).
    let mut arena = IrArena::new();
    let mut ctx = EmitterContext::new_standalone(&mut arena);
    let a = ctx.register_parts(0, RegisterType::Gpr);
    let c = ctx.const_f32(1.0);
    assert!(get_fp_comparison(&mut ctx, FComp::EQU, a, c, Instruction::FP32).is_ok());
    let insts: Vec<Instruction> = ctx
        .operations()
        .iter()
        .filter_map(|&n| ctx.arena.op(n).map(|op| op.inst))
        .collect();
    assert_eq!(
        insts,
        vec![
            Instruction::COMPARE_EQUAL | Instruction::FP32,
            Instruction::IS_NAN | Instruction::FP32,
            Instruction::BITWISE_OR,
        ]
    );
}

#[test]
fn float_arithmetic_fmz_scale_mufu_and_min_max() {
    let mut arena = IrArena::new();
    let mut gpu = MockGpuAccessor::default();
    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 1, 1, 1);
    let opts = default_options();
    let attr = AttributeUsage::default();
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let program = empty_program();
    let env = EmitEnv {
        gpu_accessor: &mut gpu,
        definitions: &defs,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &program, false, false);

    // MUFU: test all 9 valid ops + 1 invalid op (15) logging diagnostic.
    let valid_mufu = [
        (MufuOp::COS, Instruction::FP32 | Instruction::COSINE),
        (MufuOp::SIN, Instruction::FP32 | Instruction::SINE),
        (MufuOp::EX2, Instruction::FP32 | Instruction::EXPONENT_B2),
        (MufuOp::LG2, Instruction::FP32 | Instruction::LOGARITHM_B2),
        (MufuOp::RCP, Instruction::FP32 | Instruction::DIVIDE),
        (
            MufuOp::RSQ,
            Instruction::FP32 | Instruction::RECIPROCAL_SQUARE_ROOT,
        ),
        (MufuOp::RCP64H, Instruction::FP64 | Instruction::DIVIDE),
        (
            MufuOp::RSQ64H,
            Instruction::FP64 | Instruction::RECIPROCAL_SQUARE_ROOT,
        ),
        (MufuOp::SQRT, Instruction::FP32 | Instruction::SQUARE_ROOT),
    ];
    for (op_kind, expected_inst) in valid_mufu {
        let before = ctx.operations_count();
        let raw = 1u64 | (2u64 << 8) | (u64::from(op_kind.raw()) << 20);
        assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Mufu, raw)).is_ok());
        let emitted: Vec<Instruction> = ctx.operations()[before..]
            .iter()
            .filter_map(|&n| ctx.arena.op(n).map(|op| op.inst))
            .collect();
        assert!(
            emitted.contains(&expected_inst),
            "MUFU {op_kind:?} missing expected IR op {expected_inst:?}: {emitted:?}"
        );
    }

    // Invalid MUFU op (15) logs error and still copies without panicking.
    let raw_bad_mufu = 1u64 | (2u64 << 8) | (15u64 << 20);
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Mufu, raw_bad_mufu)).is_ok());

    // FMUL.R with FMZ (bits 44..45 = 2) and scale M2 (bits 41..43 = 6).
    let before = ctx.operations_count();
    let raw_fmul_fmz = 3u64 | (1u64 << 8) | (2u64 << 20) | (6u64 << 41) | (2u64 << 44);
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::FmulR, raw_fmul_fmz)).is_ok());
    let emitted: Vec<Instruction> = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n).map(|op| op.inst))
        .collect();
    assert!(emitted.contains(&(Instruction::FP32 | Instruction::COMPARE_EQUAL)));
    assert!(emitted.contains(&Instruction::CONDITIONAL_SELECT));
    assert_eq!(
        emitted
            .iter()
            .filter(|&&i| i == (Instruction::FP32 | Instruction::MULTIPLY))
            .count(),
        2
    );

    // Representative smoke pass across FP64, FP32, FP16x2 arithmetic, comparison, min/max, RRO.
    let float_emitters = [
        (MaxwellEmitter::DaddR, 0x0000_0000_0020_0104),
        (MaxwellEmitter::DfmaRc, 0x0000_0100_0000_0106),
        (MaxwellEmitter::DmulI, 0x0000_0000_3f80_0108),
        (MaxwellEmitter::FaddC, 0x0000_0000_0000_010a),
        (MaxwellEmitter::Ffma32i, 0x0000_0000_3f80_010b),
        (MaxwellEmitter::Fmul32i, 0x0000_0000_3f80_010c),
        (MaxwellEmitter::Hadd2R, 0x0000_0000_0020_010d),
        (MaxwellEmitter::Hadd2I, 0x0000_0000_0000_010e),
        (MaxwellEmitter::Hadd232i, 0x0000_0000_3c00_010f),
        (MaxwellEmitter::Hfma2R, 0x0000_0180_0020_0110),
        (MaxwellEmitter::Hfma232i, 0x0000_0000_3c00_0111),
        (MaxwellEmitter::Hmul2C, 0x0000_0000_0000_0112),
        (MaxwellEmitter::DsetR, 0x0000_0000_0020_0113),
        (MaxwellEmitter::DsetpI, 0x0000_0000_0000_0110),
        (MaxwellEmitter::FcmpR, 0x0000_0180_0020_0114),
        (MaxwellEmitter::FsetR, 0x0000_0000_0020_0115),
        (MaxwellEmitter::FsetpC, 0x0000_0000_0000_0118),
        (MaxwellEmitter::Hset2R, 0x0000_0000_0020_0116),
        (MaxwellEmitter::Hsetp2I, 0x0000_0000_0000_0120),
        (MaxwellEmitter::DmnmxR, 0x0000_0000_0020_0118),
        (MaxwellEmitter::FmnmxI, 0x0000_0000_0000_011a),
        (MaxwellEmitter::RroR, 0x0000_0000_0020_001b),
    ];

    for (emitter, raw) in float_emitters {
        let before = ctx.operations_count();
        assert!(
            emit_maxwell(&mut ctx, make_inst_op(emitter, raw)).is_ok(),
            "float emitter {emitter:?} failed"
        );
        assert!(
            ctx.operations_count() > before,
            "float emitter {emitter:?} emitted no IR"
        );
    }
    drop(ctx);

    assert_eq!(gpu.logs, vec!["Invalid MUFU operation \"15\".".to_owned()]);
}

#[test]
fn int_arithmetic_comparison_conversion_and_video_emitters() {
    let mut arena = IrArena::new();
    let mut gpu = MockGpuAccessor::default();
    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 1, 1, 1);
    let opts = default_options();
    let attr = AttributeUsage::default();
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let program = empty_program();
    let env = EmitEnv {
        gpu_accessor: &mut gpu,
        definitions: &defs,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &program, false, false);

    // Encode valid F2F (F32->F64: src_fmt=2 at bits 10..11, dst_fmt=3 at bits 8..9, round_mode=4 at bits 39..41)
    let raw_f2f_f32_to_f64 = (3u64 << 8) | (2u64 << 10) | (2u64 << 20) | (4u64 << 39);
    // Encode valid F2I (F32->U16: src_fmt=2 at bits 10..11, i_dst_fmt=1 at bits 8..9 + sign bit 12=0)
    let raw_f2i_f32_to_u16 = 4u64 | (1u64 << 8) | (2u64 << 10) | (2u64 << 20);
    // Encode valid I2F (S16->F32: dst_fmt=2 at bits 8..9, i_src_fmt=5 at bits 10..11=1, bit 13=1)
    let raw_i2f_s16_to_f32 = 5u64 | (2u64 << 8) | (1u64 << 10) | (1u64 << 13) | (2u64 << 20);
    // Encode valid I2I (S8->U16 with sat: i_dst_fmt=1 at 8..9, i_src_fmt=4 at 13)
    let raw_i2i_s8_to_u16_sat = 6u64 | (1u64 << 8) | (1u64 << 13) | (2u64 << 20) | (1u64 << 50);

    // Encode XMAD.R with CFULL, write_cc, merge, psl.
    let raw_xmad_r = 7u64
        | (1u64 << 8)
        | (2u64 << 20)
        | (3u64 << 39)
        | (1u64 << 36)
        | (1u64 << 37)
        | (1u64 << 47);
    // Encode IADD.R with X (extended) + write_cc.
    let raw_iadd_x_cc = 8u64 | (1u64 << 8) | (2u64 << 20) | (1u64 << 43) | (1u64 << 47);
    // Encode ISET.R with X (extended) + LT (1 at 49..51) + signed (bit 48).
    let raw_iset_x = 9u64 | (1u64 << 8) | (2u64 << 20) | (1u64 << 43) | (1u64 << 48) | (1u64 << 49);

    let int_and_video_emitters = [
        (MaxwellEmitter::IaddR, raw_iadd_x_cc),
        (MaxwellEmitter::IaddI, 0x0000_0000_0040_010a),
        (MaxwellEmitter::Iadd32i, 0x0000_0000_0100_010b),
        (MaxwellEmitter::Iadd3R, 0x0000_0180_0020_010c),
        (MaxwellEmitter::ImadR, 0x0000_0180_0020_010d),
        (MaxwellEmitter::Imad32i, 0x0000_0000_0040_010e),
        (MaxwellEmitter::ImulR, 0x0000_0000_0020_010f),
        (MaxwellEmitter::IscaddR, 0x0000_0100_0020_0110),
        (MaxwellEmitter::LeaR, 0x0000_0100_0020_0111),
        (MaxwellEmitter::LeaHiR, 0x0000_0180_0020_0112),
        (MaxwellEmitter::XmadR, raw_xmad_r),
        (MaxwellEmitter::XmadC, 0x0000_0180_0000_0113),
        (MaxwellEmitter::XmadRc, 0x0000_0180_0000_0114),
        (MaxwellEmitter::IcmpR, 0x0002_0180_0020_0115),
        (MaxwellEmitter::IsetR, raw_iset_x),
        (MaxwellEmitter::IsetpI, 0x0002_0000_0040_0110),
        (MaxwellEmitter::ImnmxR, 0x0000_0000_0020_0116),
        (MaxwellEmitter::F2fR, raw_f2f_f32_to_f64),
        (MaxwellEmitter::F2iR, raw_f2i_f32_to_u16),
        (MaxwellEmitter::I2fR, raw_i2f_s16_to_f32),
        (MaxwellEmitter::I2iR, raw_i2i_s8_to_u16_sat),
        (MaxwellEmitter::Vmad, 0x0080_0180_0020_0117),
        (MaxwellEmitter::Vmnmx, 0x00a0_0180_0020_0118),
        (MaxwellEmitter::Vsetp, 0x0000_0800_0020_0110),
    ];

    for (emitter, raw) in int_and_video_emitters {
        let before = ctx.operations_count();
        assert!(
            emit_maxwell(&mut ctx, make_inst_op(emitter, raw)).is_ok(),
            "int/conv/video emitter {emitter:?} failed"
        );
        assert!(
            ctx.operations_count() > before,
            "int/conv/video emitter {emitter:?} emitted no IR"
        );
    }

    // F2I to U64 logs the unimplemented diagnostic without failing.
    let raw_f2i_u64 = 10u64 | (3u64 << 8) | (2u64 << 10) | (2u64 << 20);
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::F2iR, raw_f2i_u64)).is_ok());

    // Invalid I2I encoding (src=U64: bits 10..11 = 3) logs diagnostic and returns Ok.
    let raw_i2i_bad = 11u64 | (2u64 << 8) | (3u64 << 10) | (2u64 << 20);
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::I2iR, raw_i2i_bad)).is_ok());
    drop(ctx);

    assert_eq!(
        gpu.logs,
        vec![
            "Unimplemented 64-bits F2I.".to_owned(),
            "Invalid I2I encoding.".to_owned(),
        ]
    );
}

#[test]
fn wu743_nxnative_attribute_map_ipa_and_isberd() {
    use crate::maxwell::attr::{
        create_output_store, emit_ipa_inner, generate_attribute_load, get_io_variable,
        is_interpolated_float,
    };
    use polar_xlate_decoders::inst_decoders::IpaOp;
    use polar_xlate_ir::attribute_consts;

    // NX-066: is_interpolated_float includes Position..ViewportMask and BaryCoord ranges,
    // excludes PrimitiveId/Layer/ViewportIndex/ViewportMask/FrontFacing.
    assert!(!is_interpolated_float(attribute_consts::PRIMITIVE_ID));
    assert!(!is_interpolated_float(attribute_consts::LAYER));
    assert!(!is_interpolated_float(attribute_consts::VIEWPORT_INDEX));
    assert!(is_interpolated_float(attribute_consts::POSITION_X));
    assert!(is_interpolated_float(attribute_consts::USER_ATTRIBUTE_BASE));
    assert!(!is_interpolated_float(attribute_consts::VIEWPORT_MASK));
    assert!(is_interpolated_float(0x3a8)); // BaryCoordNoPersp.x
    assert!(is_interpolated_float(attribute_consts::BARY_COORD_X + 8)); // BaryCoord.z
    assert!(!is_interpolated_float(attribute_consts::FRONT_FACING));

    // Fragment stage: test NX-052 (BaryCoordNoPersp & BaryCoord), NX-062/063/064 (IPA * w + offset DDX/DDY).
    let mut arena = IrArena::new();
    let mut gpu = MockGpuAccessor::default();
    let defs = make_graphics_defs(ShaderStage::Fragment);
    let opts = default_options();
    let attr = AttributeUsage::default();
    let mut rm = ResourceManager::new(ShaderStage::Fragment, None);
    let program = empty_program();
    let env = EmitEnv {
        gpu_accessor: &mut gpu,
        definitions: &defs,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &program, false, false);

    // NX-052: 0x3a8 loads BaryCoordNoPersp, 0x3b4 loads BaryCoord.
    let before = ctx.operations_count();
    let _no_persp = generate_attribute_load(&mut ctx, None, 0x3a8, false, false);
    let _persp =
        generate_attribute_load(&mut ctx, None, attribute_consts::BARY_COORD_X, false, false);
    let loaded_vars: Vec<i32> = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n))
        .filter(|op| op.inst == Instruction::LOAD && op.storage_kind == StorageKind::Input)
        .filter_map(|op| op.get_source(0).and_then(|s| ctx.arena.operand(s)))
        .map(|opnd| opnd.value)
        .collect();
    assert_eq!(
        loaded_vars,
        vec![
            IoVariable::BaryCoordNoPersp as i32,
            IoVariable::BaryCoord as i32,
        ]
    );

    // NX-062 + NX-063 + NX-064: IPA on BaryCoordX with offset operand `at` multiplies by
    // FragmentCoord.w and emits DDX/DDY linear offset adjustment.
    let at_reg = ctx.register_parts(5, RegisterType::Gpr);
    let before = ctx.operations_count();
    emit_ipa_inner(
        &mut ctx,
        None,
        attribute_consts::BARY_COORD_X + 4,
        IpaOp::PASS,
        255,
        false,
        2,
        Some(at_reg),
    );
    let insts: Vec<Instruction> = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n).map(|op| op.inst))
        .collect();
    assert!(insts.contains(&(Instruction::FP32 | Instruction::MULTIPLY)));
    assert!(insts.contains(&Instruction::DDX));
    assert!(insts.contains(&Instruction::DDY));
    assert!(insts.contains(&(Instruction::FP32 | Instruction::ADD)));
    drop(ctx);

    // NX-053 + NX-065: Hull shader (TessellationControl) DirectCbe: create_output_store and ISBERD.O.
    let tcs_defs = make_graphics_defs(ShaderStage::TessellationControl);
    let (io_var, loc) = get_io_variable(&tcs_defs, attribute_consts::USER_ATTRIBUTE_BASE + 16);
    assert_eq!(io_var, IoVariable::UserDefined);
    assert_eq!(loc, 1);

    let inv_id = arena.local();
    let val = arena.register_parts(3, RegisterType::Gpr);
    let store_node = create_output_store(
        &mut arena,
        &tcs_defs,
        &gpu,
        attribute_consts::POSITION_X,
        Some(inv_id),
        val,
    );
    assert!(store_node.is_ok());
    if let Ok(nid) = store_node {
        let op = arena.op(nid);
        assert_eq!(op.map(|o| o.inst), Some(Instruction::STORE));
        assert_eq!(op.map(|o| o.storage_kind), Some(StorageKind::Output));
    }
    // Invalid offset returns Err with reason.
    assert!(create_output_store(&mut arena, &tcs_defs, &gpu, 0x3e0, Some(inv_id), val).is_err());

    let mut rm_tcs = ResourceManager::new(ShaderStage::TessellationControl, None);
    let env_tcs = EmitEnv {
        gpu_accessor: &mut gpu,
        definitions: &tcs_defs,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: true,
        uses_viewport_mask: false,
    };
    let mut ctx_tcs = EmitterContext::new(&mut arena, env_tcs, &mut rm_tcs, &program, false, false);
    let before = ctx_tcs.operations_count();
    // ISBERD with O=1 (bit 32), dest=R4, src_a=R1.
    let raw_isberd_o = 4u64 | (1u64 << 8) | (1u64 << 32);
    assert!(emit_maxwell(
        &mut ctx_tcs,
        make_inst_op(MaxwellEmitter::Isberd, raw_isberd_o)
    )
    .is_ok());
    let loaded_isbe = ctx_tcs.operations()[before..]
        .iter()
        .filter_map(|&n| ctx_tcs.arena.op(n))
        .any(|op| {
            op.inst == Instruction::LOAD
                && op.storage_kind == StorageKind::Input
                && op
                    .get_source(0)
                    .and_then(|s| ctx_tcs.arena.operand(s))
                    .is_some_and(|o| o.value == IoVariable::IsbeOutput as i32)
        });
    assert!(
        loaded_isbe,
        "NX-065 ISBERD.O must load IoVariable::IsbeOutput"
    );
}

#[test]
fn wu743_flow_warp_barrier_and_attribute_emitters() {
    let mut arena = IrArena::new();
    let mut gpu = MockGpuAccessor::with_subgroup_size(64);
    let defs = make_graphics_defs(ShaderStage::Vertex);
    let opts = default_options();
    let mut attr = AttributeUsage::default();
    attr.used_output_attributes = -1;
    let mut rm = ResourceManager::new(ShaderStage::Vertex, None);
    let program = empty_program();
    let env = EmitEnv {
        gpu_accessor: &mut gpu,
        definitions: &defs,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &program, false, false);

    // Warp + Barrier + FlowControl + Attribute smoke tests.
    // EXIT with Ccc::T (15 at bits 0..4)
    let raw_exit_t = 15u64;
    // EXIT with Ccc::F (0) -> no-op
    let raw_exit_f = 0u64;
    // SHFL.IDX (mode 0 at 30..31), dest=R1, dest_pred=P0, src_a=R2, b_fix/c_fix=1
    let raw_shfl = 1u64 | (2u64 << 8) | (1u64 << 28) | (1u64 << 29);
    // VOTE.ALL (mode 0 at 48..49, vp_dest 0 at 45..47) on 64-lane subgroup -> ballot emulation
    let raw_vote_all = 3u64;
    // BAR.SYNC (bar_op=0 at 32..34), MEMBAR.CTA (0 at 8..9), MEMBAR.GL (1 at 8..9)
    let raw_bar_sync = 0u64;
    let raw_membar_cta = 0u64;
    let raw_membar_gl = 1u64 << 8;
    // ALD VertexId (0x2fc at bits 20..30), src_b=RZ (255 at 39..46), dest=R4 -> VertexIndex on Vulkan
    let raw_ald_vid = 4u64 | (0x2fcu64 << 20) | (255u64 << 39);
    // AST Position.x (0x70 at bits 20..30), src_b=R4 (bits 0..7)
    let raw_ast_pos = 4u64 | (0x70u64 << 20);
    // OUT emit+cut (3 at 39..40)
    let raw_out_emit_cut = 3u64 << 39;

    let before_exit_f = ctx.operations_count();
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Exit, raw_exit_f)).is_ok());
    assert_eq!(ctx.operations_count(), before_exit_f);

    for (emitter, raw) in [
        (MaxwellEmitter::Exit, raw_exit_t),
        (MaxwellEmitter::Kil, 0),
        (MaxwellEmitter::Fswzadd, 0x0000_0000_0020_0105),
        (MaxwellEmitter::Shfl, raw_shfl),
        (MaxwellEmitter::Vote, raw_vote_all),
        (MaxwellEmitter::Bar, raw_bar_sync),
        (MaxwellEmitter::Membar, raw_membar_cta),
        (MaxwellEmitter::Membar, raw_membar_gl),
        (MaxwellEmitter::Al2p, 0x0000_0000_0040_0106),
        (MaxwellEmitter::Ald, raw_ald_vid),
        (MaxwellEmitter::Ast, raw_ast_pos),
        (MaxwellEmitter::OutR, raw_out_emit_cut),
    ] {
        let before = ctx.operations_count();
        assert!(
            emit_maxwell(&mut ctx, make_inst_op(emitter, raw)).is_ok(),
            "WU-7.4.3 emitter {emitter:?} failed"
        );
        assert!(
            ctx.operations_count() > before,
            "WU-7.4.3 emitter {emitter:?} emitted no IR"
        );
    }

    // DEPBAR is a no-op; RET in main logs diagnostic.
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Depbar, 0)).is_ok());
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Ret, 0)).is_ok());
    drop(ctx);

    assert_eq!(
        gpu.logs,
        vec!["Invalid return on main function.".to_owned()]
    );
}

#[test]
fn wu744_memory_nx068_fp32_atomic_add_and_nx069_ldg_vector_groups() {
    let mut arena = IrArena::new();
    let mut gpu = MockGpuAccessor::default();
    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 1, 1, 1);
    let opts = default_options();
    let attr = AttributeUsage::default();
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let program = empty_program();
    let env = EmitEnv {
        gpu_accessor: &mut gpu,
        definitions: &defs,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &program, false, false);

    // NX-068: ATOM.ADD.F32.FTZ.RN (op=0 at 52..55, size=3 at 49..51, dest=R1, src_a=R2, src_b=R3)
    let raw_atom_f32 = 1u64 | (2u64 << 8) | (3u64 << 20) | (3u64 << 49);
    let before = ctx.operations_count();
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Atom, raw_atom_f32)).is_ok());
    let insts: Vec<Instruction> = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n).map(|op| op.inst))
        .collect();
    assert!(insts.contains(&Instruction::MARK_LABEL));
    assert!(insts.contains(&Instruction::LOAD));
    assert!(insts.contains(&(Instruction::FP32 | Instruction::ADD)));
    assert!(insts.contains(&Instruction::ATOMIC_COMPARE_AND_SWAP));
    assert!(insts.contains(&Instruction::BRANCH_IF_TRUE));

    // NX-069: LDG.128 (ls_size=6 at 48..50, dest=R4, src_a=R2, e=1 at bit 45) marks all 4 loads.
    let raw_ldg_128 = 4u64 | (2u64 << 8) | (1u64 << 45) | (6u64 << 48);
    let before = ctx.operations_count();
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Ldg, raw_ldg_128)).is_ok());
    let vec_loads: Vec<(i32, i32, i32)> = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n))
        .filter(|op| op.inst == Instruction::LOAD && op.storage_kind == StorageKind::GlobalMemory)
        .map(|op| {
            (
                op.global_vector_count,
                op.global_vector_word,
                op.global_vector_group,
            )
        })
        .collect();
    assert_eq!(vec_loads, vec![(4, 0, 1), (4, 1, 1), (4, 2, 1), (4, 3, 1)]);

    // Representative smoke pass across ATOMS, LDC, LDL, LDS, RED, STG, STL, STS.
    let mem_emitters = [
        (MaxwellEmitter::Atoms, 1u64 | (2u64 << 8) | (3u64 << 20)),
        (MaxwellEmitter::Ldc, 2u64 | (1u64 << 8) | (4u64 << 48)),
        (MaxwellEmitter::Ldl, 3u64 | (1u64 << 8) | (4u64 << 48)),
        (MaxwellEmitter::Lds, 4u64 | (1u64 << 8)),
        (MaxwellEmitter::Red, 1u64 | (2u64 << 8)),
        (MaxwellEmitter::Stg, 5u64 | (2u64 << 8) | (5u64 << 48)),
        (MaxwellEmitter::Stl, 6u64 | (2u64 << 8) | (2u64 << 48)),
        (MaxwellEmitter::Sts, 7u64 | (2u64 << 8)),
    ];
    for (emitter, raw) in mem_emitters {
        let before = ctx.operations_count();
        assert!(
            emit_maxwell(&mut ctx, make_inst_op(emitter, raw)).is_ok(),
            "memory emitter {emitter:?} failed"
        );
        assert!(
            ctx.operations_count() > before,
            "memory emitter {emitter:?} emitted no IR"
        );
    }
}

#[test]
fn wu744_surface_nx072_metal_u64_and_nx073_nx074_cbuf_bank() {
    use crate::maxwell::surface::{emit_suatom_inner, emit_sured_inner};
    use polar_xlate_decoders::inst_decoders::{Clamp, RedOp, SuDim, SuatomOp, SuatomSize};

    let mut arena = IrArena::new();
    let mut gpu = MockGpuAccessor::default();
    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 1, 1, 1);
    let opts = TranslationOptions::new(
        TargetLanguage::Spirv,
        TargetApi::Vulkan,
        TranslationFlags::METAL_IMAGE_ATOMICS,
    );
    let attr = AttributeUsage::default();
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let program = empty_program();
    let env = EmitEnv {
        gpu_accessor: &mut gpu,
        definitions: &defs,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &program, false, false);

    // NX-072 + NX-073: Metal 64-bit U64 MAX with discarded result (RZ) on 2D image in non-c2 bank 3 succeeds.
    let before = ctx.operations_count();
    let ok_u64 = emit_suatom_inner(
        &mut ctx,
        SuDim::_2D,
        Clamp::IGN,
        SuatomOp::MAX,
        SuatomSize::U64,
        0x10,
        2,
        4,
        0,
        register_consts::REGISTER_ZERO_INDEX,
        false,
        false,
        false,
        false,
        3,
    );
    assert!(ok_u64.is_ok());
    let has_atomic = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n))
        .any(|op| op.inst == Instruction::IMAGE_ATOMIC && op.sources_count() == 4);
    assert!(
        has_atomic,
        "NX-072 U64 2D atomic must pass (x, y, val_lo, val_hi)"
    );

    // NX-072: Metal 64-bit U64 ADD or non-RZ dest must be rejected.
    let bad_u64 = emit_suatom_inner(
        &mut ctx,
        SuDim::_2D,
        Clamp::IGN,
        SuatomOp::ADD,
        SuatomSize::U64,
        0x10,
        2,
        4,
        0,
        register_consts::REGISTER_ZERO_INDEX,
        false,
        false,
        false,
        false,
        3,
    );
    assert!(bad_u64.is_err());

    // NX-074: SURED with non-c2 bank 3 propagates bank to ResourceManager binding.
    let ok_sured = emit_sured_inner(
        &mut ctx,
        SuDim::_2D,
        Clamp::IGN,
        RedOp::ADD,
        SuatomSize::U32,
        0x14,
        2,
        4,
        0,
        false,
        false,
        3,
    );
    assert!(ok_sured.is_ok());

    // Verify SULD / SUST / SUATOM / SURED dispatchers smoke cleanly.
    // 2D dim = 3 at bits 33..35; SULD.D.2D.U32 (size=4 at 20..22, dest=R1, src_a=R2)
    let raw_suld_d = 1u64 | (2u64 << 8) | (4u64 << 20) | (3u64 << 33);
    let raw_sust_d = 1u64 | (2u64 << 8) | (4u64 << 20) | (3u64 << 33);
    let raw_suld_b = 1u64 | (2u64 << 8) | (0xfu64 << 20) | (3u64 << 33) | (5u64 << 39);
    let raw_sust_b = 1u64 | (2u64 << 8) | (0xfu64 << 20) | (3u64 << 33) | (5u64 << 39);
    for (emitter, raw) in [
        (MaxwellEmitter::SuldD, raw_suld_d),
        (MaxwellEmitter::SuldB, raw_suld_b),
        (MaxwellEmitter::SustD, raw_sust_d),
        (MaxwellEmitter::SustB, raw_sust_b),
    ] {
        let before = ctx.operations_count();
        assert!(
            emit_maxwell(&mut ctx, make_inst_op(emitter, raw)).is_ok(),
            "surface emitter {emitter:?} failed"
        );
        assert!(ctx.operations_count() > before);
    }
}

#[test]
fn wu745_texture_nx075_nx076_1d_row_wrap_and_tmml_lod_clamp() {
    let mut arena = IrArena::new();
    let mut gpu = MockGpuAccessor::default();
    let defs = make_graphics_defs(ShaderStage::Fragment);
    let opts = default_options();
    let attr = AttributeUsage::default();
    let mut rm = ResourceManager::new(ShaderStage::Fragment, None);
    let program = empty_program();
    let env = EmitEnv {
        gpu_accessor: &mut gpu,
        definitions: &defs,
        options: &opts,
        attribute_usage: &attr,
        uses_direct_cbe: false,
        uses_viewport_mask: false,
    };
    let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &program, false, false);

    // NX-075: TLD 1D (dim=0 at bits 28..30, w_mask=0xf at 31..34, tid_b=0x20 at 36..48, dest=R0, src_a=R2)
    // With default query_sampler_type != TextureBuffer, wraps x into (x & 0x3FFF, x >> 14) and records handle 0x20.
    let raw_tld_1d = (2u64 << 8) | (0xfu64 << 31) | (0x20u64 << 36);
    let before = ctx.operations_count();
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Tld, raw_tld_1d)).is_ok());
    let insts: Vec<Instruction> = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n).map(|op| op.inst))
        .collect();
    assert!(insts.contains(&Instruction::BITWISE_AND));
    assert!(insts.contains(&Instruction::SHIFT_RIGHT_U32));
    assert!(insts.contains(&Instruction::TEXTURE_SAMPLE));

    // NX-076: TLDS Texture1DLodZero (target=0 at 53..57, tid_b=0x24 at 36..48, dest=R4, dest2=RZ, src_a=R2)
    let raw_tlds_1d = 4u64 | (2u64 << 8) | (255u64 << 28) | (0x24u64 << 36);
    let before = ctx.operations_count();
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Tlds, raw_tlds_1d)).is_ok());
    let insts: Vec<Instruction> = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n).map(|op| op.inst))
        .collect();
    assert!(insts.contains(&Instruction::BITWISE_AND));
    assert!(insts.contains(&Instruction::SHIFT_RIGHT_U32));
    assert!(insts.contains(&Instruction::TEXTURE_SAMPLE));

    // Banana Native TMML: clamps negative LOD to 0.0 (FPMaximum), multiplies by 256.0, converts to U32,
    // and emits CommentNode for component z/w (w_mask = 0x5 -> x and z).
    // InstTmml: dest=R8, src_a=R2, dim=2D (2 at 28..30), w_mask=5 (at 31..34), tid_b=0x28 (at 36..48).
    let raw_tmml = 8u64 | (2u64 << 8) | (2u64 << 28) | (5u64 << 31) | (0x28u64 << 36);
    let before = ctx.operations_count();
    assert!(emit_maxwell(&mut ctx, make_inst_op(MaxwellEmitter::Tmml, raw_tmml)).is_ok());
    let insts: Vec<Instruction> = ctx.operations()[before..]
        .iter()
        .filter_map(|&n| ctx.arena.op(n).map(|op| op.inst))
        .collect();
    assert!(insts.contains(&Instruction::LOD));
    assert!(insts.contains(&(Instruction::FP32 | Instruction::MAXIMUM)));
    assert!(insts.contains(&(Instruction::FP32 | Instruction::MULTIPLY)));
    assert!(insts.contains(&Instruction::CONVERT_FP32_TO_U32));
    assert!(insts.contains(&Instruction::COMMENT));

    // Smoke test remaining texture instruction families (TEX/TEX.B/TEXS/TEXS.F16/TLD.B/TLDS.F16/
    // TLD4/TLD4.B/TLD4S/TLD4S.F16/TMML.B/TXD/TXD.B/TXQ/TXQ.B).
    let raw_tex_2d =
        10u64 | (2u64 << 8) | (4u64 << 20) | (2u64 << 28) | (0xfu64 << 31) | (1u64 << 37);
    let raw_texs_2d = 10u64 | (2u64 << 8) | (4u64 << 20) | (12u64 << 28) | (1u64 << 53);
    let raw_tld4_ptp =
        10u64 | (2u64 << 8) | (4u64 << 20) | (2u64 << 28) | (0xfu64 << 31) | (2u64 << 50);
    let raw_txd_2d =
        10u64 | (2u64 << 8) | (4u64 << 20) | (2u64 << 28) | (0xfu64 << 31) | (1u64 << 35);
    let raw_txq_dim = 10u64 | (2u64 << 8) | (1u64 << 22) | (0x7u64 << 31);
    let raw_txq_samples = 10u64 | (2u64 << 8) | (2u64 << 22) | (0x7u64 << 31);

    for (emitter, raw) in [
        (MaxwellEmitter::Tex, raw_tex_2d),
        (MaxwellEmitter::TexB, raw_tex_2d),
        (MaxwellEmitter::Texs, raw_texs_2d),
        (MaxwellEmitter::TexsF16, raw_texs_2d),
        (MaxwellEmitter::TldB, raw_tld_1d),
        (MaxwellEmitter::TldsF16, raw_tlds_1d),
        (MaxwellEmitter::Tld4, raw_tld4_ptp),
        (MaxwellEmitter::Tld4B, raw_tld4_ptp),
        (MaxwellEmitter::Tld4s, raw_texs_2d),
        (MaxwellEmitter::Tld4sF16, raw_texs_2d),
        (MaxwellEmitter::TmmlB, raw_tmml),
        (MaxwellEmitter::Txd, raw_txd_2d),
        (MaxwellEmitter::TxdB, raw_txd_2d),
        (MaxwellEmitter::Txq, raw_txq_dim),
        (MaxwellEmitter::TxqB, raw_txq_samples),
    ] {
        let before = ctx.operations_count();
        assert!(
            emit_maxwell(&mut ctx, make_inst_op(emitter, raw)).is_ok(),
            "texture emitter {emitter:?} failed"
        );
        assert!(
            ctx.operations_count() > before,
            "texture emitter {emitter:?} emitted no IR"
        );
    }
    drop(ctx);

    assert_eq!(gpu.texel_fetch_1d_handles, vec![0x20, 0x24, 0x24]);
}
