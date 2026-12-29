// SPDX-License-Identifier: MIT
//! Unit tests for `polar-xlate-opt::structuring` (WU-7.7.2).

use polar_xlate_emit::{ResourceManager, ShaderDefinitions};
use polar_xlate_ir::ast::{AstArena, AstBlockType, AstNodeKind, HelperFunctionsMask};
use polar_xlate_ir::{
    ir_consts, AggregateType, AstNodeId, AttributeUsage, GpuAccessor, Instruction, IoDefinition,
    IoVariable, IrArena, IrFunction, OperandId, SamplerType, ShaderLogger, ShaderStage,
    StorageKind, TargetLanguage, TextureFlags, TextureFormat, TranslationFlags,
};

use super::{loop_cohort, make_structured_program};

struct TestAccessor {
    next_cb: i32,
    next_sb: i32,
    next_tex: i32,
    next_img: i32,
}

impl TestAccessor {
    fn new() -> Self {
        Self {
            next_cb: 0,
            next_sb: 0,
            next_tex: 0,
            next_img: 0,
        }
    }
}

impl ShaderLogger for TestAccessor {
    fn log(&mut self, _message: &str) {}
}

impl GpuAccessor for TestAccessor {
    fn get_code_bytes(&self, _address: u64) -> &[u8] {
        &[]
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

    fn create_constant_buffer_binding(&mut self, _index: i32) -> polar_xlate_ir::SetBindingPair {
        let b = self.next_cb;
        self.next_cb += 1;
        polar_xlate_ir::SetBindingPair::new(0, b)
    }

    fn create_storage_buffer_binding(&mut self, _index: i32) -> polar_xlate_ir::SetBindingPair {
        let b = self.next_sb;
        self.next_sb += 1;
        polar_xlate_ir::SetBindingPair::new(1, b)
    }

    fn create_texture_binding(
        &mut self,
        _count: i32,
        _is_buffer: bool,
    ) -> polar_xlate_ir::SetBindingPair {
        let b = self.next_tex;
        self.next_tex += 1;
        polar_xlate_ir::SetBindingPair::new(2, b)
    }

    fn create_image_binding(
        &mut self,
        _count: i32,
        _is_buffer: bool,
    ) -> polar_xlate_ir::SetBindingPair {
        let b = self.next_img;
        self.next_img += 1;
        polar_xlate_ir::SetBindingPair::new(3, b)
    }
}

fn make_compute_rm(
    flags: TranslationFlags,
    _acc: &mut TestAccessor,
) -> (ShaderDefinitions, ResourceManager) {
    let defs = ShaderDefinitions::new_compute(ShaderStage::Compute, 32, 1, 1);
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    rm.uniform_bounds = flags.contains(TranslationFlags::METAL_UNIFORM_BOUNDS);
    rm.buffer_image_bias = flags.contains(TranslationFlags::METAL_BUFFER_IMAGE_BIAS);
    rm.storage_bounds = flags.contains(TranslationFlags::METAL_STORAGE_BOUNDS);
    (defs, rm)
}

#[test]
fn structured_program_if_and_do_while_with_phi() {
    // CFG:
    // B0: cond = CompareEqual(c0, c1); BranchIfFalse -> B2
    // B1 (loop header): acc = phi((B0, 0), (B1, next)); next = Add(acc, 1); BranchIfTrue(cond) -> B1
    // B2: Return
    let mut arena = IrArena::new();
    let b0 = arena.alloc_block(0);
    let b1 = arena.alloc_block(1);
    let b2 = arena.alloc_block(2);
    arena.set_block_next(b0, b1);
    arena.set_block_branch(b0, b2);
    arena.set_block_next(b1, b2);
    arena.set_block_branch(b1, b1);

    let c0 = arena.const_i32(0);
    let c1 = arena.const_i32(1);
    let cond = arena.local();
    let cmp = arena.alloc_op(Instruction::COMPARE_EQUAL, cond, &[c0, c1]);
    arena.push_back(b0, cmp);
    let br0 = arena.alloc_op(Instruction::BRANCH_IF_FALSE, OperandId::NONE, &[cond]);
    arena.push_back(b0, br0);

    let acc = arena.local();
    let next = arena.local();
    let phi = arena.alloc_phi(b1, acc);
    arena.phi_add_source(phi, b0, c0);
    arena.phi_add_source(phi, b1, next);
    arena.push_back(b1, phi);
    let add = arena.alloc_op(Instruction::ADD, next, &[acc, c1]);
    arena.push_back(b1, add);
    let br1 = arena.alloc_op(Instruction::BRANCH_IF_TRUE, OperandId::NONE, &[cond]);
    arena.push_back(b1, br1);

    let ret = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[]);
    arena.push_back(b2, ret);

    let f0 = arena.alloc_function(IrFunction::new(vec![b0, b1, b2], "main", false, 0, 0));

    let mut acc_gpu = TestAccessor::new();
    let (defs, mut rm) = make_compute_rm(TranslationFlags::NONE, &mut acc_gpu);
    let attr = AttributeUsage::default();

    let info = make_structured_program(
        &mut arena,
        &[f0],
        &attr,
        &defs,
        &mut rm,
        &mut acc_gpu,
        TargetLanguage::Spirv,
        false,
    );
    assert!(info.is_ok());
    let Ok(info) = info else {
        return;
    };
    assert_eq!(info.functions.len(), 1);

    let main_blk = info.functions[0].main_block;
    let children = info.arena.block_children(main_blk);
    // Expect: cond = cmp; phi temp copy; If { DoWhile { ... } }; Return
    let if_blk = children.iter().copied().find(|&id| {
        info.arena
            .block(id)
            .is_some_and(|b| b.ty == AstBlockType::If)
    });
    assert!(if_blk.is_some());
    if let Some(if_id) = if_blk {
        let loop_blk = info.arena.block_children(if_id).into_iter().find(|&id| {
            info.arena
                .block(id)
                .is_some_and(|b| b.ty == AstBlockType::DoWhile)
        });
        assert!(loop_blk.is_some());
    }
}

#[test]
fn loop_exit_cohort_nx087_and_nx095_moves_subgroup_target_into_break_if() {
    // Build CFG with a loop exiting via a conditional forward goto to a block B that calls
    // helper func 1 -> helper func 2 which runs `ShuffleXor`, then returns:
    //
    // B0: enters loop
    // B1 (loop header):
    //     cond = CompareEqual(c0, c1)
    //     BranchIfTrue(cond) -> B4   (exits loop past B3! triggers GotoElimination break + target)
    // B2:
    //     BranchIfTrue(c1) -> B1     (loop back-edge)
    // B3 (code skipped by loop exit, jumps over B4 to B5):
    //     tmp = Add(c0, c1)
    //     Branch -> B5
    // B4 (loop exit target inside `if (false || f)` with transitive subgroup op + Return):
    //     Call(1)
    //     Return
    // B5:
    //     Return
    //
    // Func 1: Call(2); Return
    // Func 2: ShuffleXor(c0, c1); Return
    let mut arena = IrArena::new();

    let b0 = arena.alloc_block(0);
    let b1 = arena.alloc_block(1);
    let b2 = arena.alloc_block(2);
    let b3 = arena.alloc_block(3);
    let b4 = arena.alloc_block(4);
    let b5 = arena.alloc_block(5);
    arena.set_block_next(b0, b1);
    arena.set_block_next(b1, b2);
    arena.set_block_branch(b1, b4);
    arena.set_block_next(b2, b3);
    arena.set_block_branch(b2, b1);
    arena.set_block_next(b3, b4);
    arena.set_block_branch(b3, b5);
    arena.set_block_next(b4, b5);

    let c0 = arena.const_i32(0);
    let c1 = arena.const_i32(1);
    let c_true = arena.const_i32(ir_consts::TRUE);
    let cond = arena.local();
    let cmp = arena.alloc_op(Instruction::COMPARE_EQUAL, cond, &[c0, c1]);
    arena.push_back(b1, cmp);
    let br_exit = arena.alloc_op(Instruction::BRANCH_IF_TRUE, OperandId::NONE, &[cond]);
    arena.push_back(b1, br_exit);

    let br_back = arena.alloc_op(Instruction::BRANCH_IF_TRUE, OperandId::NONE, &[c_true]);
    arena.push_back(b2, br_back);

    let skipped_dst = arena.local();
    let skipped_add = arena.alloc_op(Instruction::ADD, skipped_dst, &[c0, c1]);
    arena.push_back(b3, skipped_add);
    let br3 = arena.alloc_op(Instruction::BRANCH, OperandId::NONE, &[]);
    arena.push_back(b3, br3);

    let callee1 = arena.const_i32(1);
    let call1 = arena.alloc_op(Instruction::CALL, OperandId::NONE, &[callee1]);
    arena.push_back(b4, call1);
    let ret4 = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[]);
    arena.push_back(b4, ret4);

    let ret5 = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[]);
    arena.push_back(b5, ret5);

    let f0 = arena.alloc_function(IrFunction::new(
        vec![b0, b1, b2, b3, b4, b5],
        "main",
        false,
        0,
        0,
    ));

    // Func 1 calls Func 2
    let f1_b0 = arena.alloc_block(0);
    let callee2 = arena.const_i32(2);
    let call2 = arena.alloc_op(Instruction::CALL, OperandId::NONE, &[callee2]);
    arena.push_back(f1_b0, call2);
    let f1_ret = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[]);
    arena.push_back(f1_b0, f1_ret);
    let f1 = arena.alloc_function(IrFunction::new(vec![f1_b0], "f1", false, 0, 0));

    // Func 2 executes ShuffleXor (subgroup op)
    let f2_b0 = arena.alloc_block(0);
    let shfl_dst = arena.local();
    let shfl = arena.alloc_op(Instruction::SHUFFLE_XOR, shfl_dst, &[c0, c1]);
    arena.push_back(f2_b0, shfl);
    let f2_ret = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[]);
    arena.push_back(f2_b0, f2_ret);
    let f2 = arena.alloc_function(IrFunction::new(vec![f2_b0], "f2", false, 0, 0));

    // Verify NX-095 transitive subgroup_functions detection first.
    let sub_fns = loop_cohort::subgroup_functions(&arena, &[f0, f1, f2]);
    assert_eq!(sub_fns, vec![true, true, true]);

    let mut acc_gpu = TestAccessor::new();
    let (defs, mut rm) = make_compute_rm(TranslationFlags::NONE, &mut acc_gpu);
    let attr = AttributeUsage::default();

    let info = make_structured_program(
        &mut arena,
        &[f0, f1, f2],
        &attr,
        &defs,
        &mut rm,
        &mut acc_gpu,
        TargetLanguage::Spirv,
        false,
    );
    assert!(info.is_ok());
    let Ok(info) = info else {
        return;
    };

    let main_blk = info.functions[0].main_block;
    let loop_blk = info.arena.block_children(main_blk).into_iter().find(|&id| {
        info.arena
            .block(id)
            .is_some_and(|b| b.ty == AstBlockType::DoWhile)
    });
    assert!(loop_blk.is_some());
    let Some(loop_blk) = loop_blk else {
        return;
    };

    // Inside the loop, `if (f) { Call(1); Return; }` must now hold the relocated target,
    // and because the target ends with `Return`, the trailing `LoopBreak` was stripped (Sonic Frontiers fix).
    let break_if = info.arena.block_children(loop_blk).into_iter().find(|&id| {
        info.arena
            .block(id)
            .is_some_and(|b| b.ty == AstBlockType::If)
    });
    assert!(break_if.is_some());
    if let Some(break_if) = break_if {
        let stmts = info.arena.block_children(break_if);
        let has_call = stmts.iter().any(|&n| {
            info.arena
                .operation(n)
                .is_some_and(|op| op.inst == Instruction::CALL)
        });
        let has_return = stmts.iter().any(|&n| {
            info.arena
                .operation(n)
                .is_some_and(|op| op.inst == Instruction::RETURN)
        });
        let has_break = stmts.iter().any(|&n| {
            info.arena
                .operation(n)
                .is_some_and(|op| op.inst == Instruction::LOOP_BREAK)
        });
        assert!(
            has_call,
            "Call(1) must be moved into if (f) inside the loop"
        );
        assert!(
            has_return,
            "Return must be moved into if (f) inside the loop"
        );
        assert!(
            !has_break,
            "LoopBreak after Return must be removed (Sonic Frontiers terminator invariant)"
        );
    }

    // Outside the loop, the target `if (f)` block was replaced by the bare reset `f = false`.
    let has_top_call = info.arena.block_children(main_blk).into_iter().any(|id| {
        info.arena.block(id).is_some_and(|b| {
            b.ty == AstBlockType::If
                && info.arena.block_children(id).into_iter().any(|c| {
                    info.arena
                        .operation(c)
                        .is_some_and(|op| op.inst == Instruction::CALL)
                })
        })
    });
    assert!(!has_top_call);
}

#[test]
fn structured_program_nx096_nx097_nx098_bounds_and_features() {
    let mut arena = IrArena::new();
    let b0 = arena.alloc_block(0);

    let mut acc_gpu = TestAccessor::new();
    let flags = TranslationFlags::METAL_UNIFORM_BOUNDS | TranslationFlags::METAL_BUFFER_IMAGE_BIAS;
    let (defs, mut rm) = make_compute_rm(flags, &mut acc_gpu);

    // Pre-register CB slot 3 (game uniform slot 0) and a buffer texture/image.
    let cb3_binding = rm.get_constant_buffer_binding(&mut acc_gpu, 3);
    let buf_tex = rm.get_texture_or_image_binding(
        &mut acc_gpu,
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_BUFFER,
        TextureFormat::Unknown,
        TextureFlags::NONE,
        -1,
        0,
        1,
        false,
    );

    // 1. NX-098: ConstantBuffer operand at slot 3, offset 12 (vec 3, elem 0 -> fixed word 13).
    let cb_op = arena.cbuf(3, 12);
    let dst1 = arena.local();
    let copy_cb = arena.alloc_op(Instruction::COPY, dst1, &[cb_op]);
    arena.push_back(b0, copy_cb);

    // 2. NX-096: Explicit CB Load at fixed offset vec=5, elem=2 -> word 22 -> fixed words 23.
    let b_const = arena.const_i32(cb3_binding);
    let z = arena.const_i32(0);
    let v5 = arena.const_i32(5);
    let e2 = arena.const_i32(2);
    let dst2 = arena.local();
    let load_fixed = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        dst2,
        &[b_const, z, v5, e2],
    );
    arena.push_back(b0, load_fixed);

    // 3. NX-096: Dynamic CB Load -> activates uniform_sizes_binding.
    let dst3 = arena.local();
    let load_dyn = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        dst3,
        &[b_const, z, dst1, e2],
    );
    arena.push_back(b0, load_dyn);

    // 4. NX-097: Buffer texture sample with 2-component mask (0b11 -> Vector2 + 2 VectorExtracts).
    let tex_x = arena.local();
    let tex_y = arena.local();
    let tex_sample = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_BUFFER,
        TextureFormat::Unknown,
        TextureFlags::NONE,
        buf_tex.set_index,
        buf_tex.binding,
        0b11,
        &[tex_x, tex_y],
        &[z],
    );
    arena.push_back(b0, tex_sample);

    // 5. BitwiseAnd on two Bool operands upgrades to LogicalAnd; MultiplyHighS32 sets HelperFunctionsMask.
    let b_a = arena.local();
    let b_b = arena.local();
    let b_out = arena.local();
    let cmp_a = arena.alloc_op(Instruction::COMPARE_EQUAL, b_a, &[z, v5]);
    let cmp_b = arena.alloc_op(Instruction::COMPARE_NOT_EQUAL, b_b, &[z, e2]);
    let bit_and = arena.alloc_op(Instruction::BITWISE_AND, b_out, &[b_a, b_b]);
    let mul_hi_dst = arena.local();
    let mul_hi = arena.alloc_op(Instruction::MULTIPLY_HIGH_S32, mul_hi_dst, &[dst1, dst2]);
    let ret = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[]);
    arena.push_back(b0, cmp_a);
    arena.push_back(b0, cmp_b);
    arena.push_back(b0, bit_and);
    arena.push_back(b0, mul_hi);
    arena.push_back(b0, ret);

    let f0 = arena.alloc_function(IrFunction::new(vec![b0], "main", false, 0, 0));
    let attr = AttributeUsage::default();

    let info = make_structured_program(
        &mut arena,
        &[f0],
        &attr,
        &defs,
        &mut rm,
        &mut acc_gpu,
        TargetLanguage::Spirv,
        false,
    );
    assert!(info.is_ok());
    let Ok(info) = info else {
        return;
    };

    // NX-096 & NX-098 checks
    assert_eq!(rm.properties.fixed_uniform_words[0], 23);
    assert!(rm.properties.uniform_sizes_binding >= 0);

    // NX-097 check
    assert!(rm.properties.buffer_texture_biases.contains_key(&buf_tex));
    assert!(rm.properties.buffer_image_bias_binding >= 0);

    // HelperFunctionsMask check
    assert!(info
        .helper_functions_mask
        .contains(HelperFunctionsMask::MULTIPLY_HIGH_S32));

    // Check BitwiseAnd(bool, bool) -> LogicalAnd and TextureSample 2-comp -> 2 VectorExtract ops.
    let children = info.arena.block_children(info.functions[0].main_block);
    let mut logical_and_count = 0;
    let mut vec_extract_count = 0;
    for child in children {
        if let Some(AstNodeKind::Assignment(asg)) = info.arena.kind(child) {
            if let Some(op) = info.arena.operation(asg.source) {
                if op.inst == Instruction::LOGICAL_AND {
                    logical_and_count += 1;
                } else if op.inst == Instruction::VECTOR_EXTRACT {
                    vec_extract_count += 1;
                }
            }
        }
    }
    assert_eq!(logical_and_count, 1);
    assert_eq!(vec_extract_count, 2);
}

#[test]
fn goto_elim_has_goto_into_avoids_else_when_earlier_goto_targets_following_code() {
    // Construct an AST directly matching the Splatoon Raiders switch-chain pattern:
    // Main:
    //   f1 = false
    //   f2 = false
    //   If (cond) {
    //     f1 = true; goto1 (Branch)
    //     f2 = true; goto2 (Branch)   <-- unconditional goto at end of If
    //   }
    //   f1 = false                    <-- label1 (immediately after If)
    //   stmt_after
    //   f2 = false                    <-- label2
    //
    // Because goto1 (inside If, not yet eliminated) targets label1 inside [label1..label2),
    // MoveOutward for goto2 MUST NOT wrap [label1..label2) in an Else block.
    let mut arena = AstArena::new();
    let main = arena.alloc_block(AstBlockType::Main, AstNodeId::NONE);

    let f1 = arena.local_operand(AggregateType::BOOL);
    let f2 = arena.local_operand(AggregateType::BOOL);
    let cond = arena.local_operand(AggregateType::BOOL);
    let c_false = arena.const_operand(ir_consts::FALSE);
    let c_true = arena.const_operand(ir_consts::TRUE);

    let init1 = arena.assign(f1, c_false);
    let init2 = arena.assign(f2, c_false);
    let if_blk = arena.alloc_block(AstBlockType::If, cond);
    let set1 = arena.assign(f1, c_true);
    let goto1_op = arena.alloc_op_simple(Instruction::BRANCH, Vec::new());
    let set2 = arena.assign(f2, c_true);
    let goto2_op = arena.alloc_op_simple(Instruction::BRANCH, Vec::new());
    let label1 = arena.assign(f1, c_false);
    let stmt_after = arena.alloc_comment("after");
    let label2 = arena.assign(f2, c_false);

    assert!(arena.block_add(main, init1).is_ok());
    assert!(arena.block_add(main, init2).is_ok());
    assert!(arena.block_add(main, if_blk).is_ok());
    assert!(arena.block_add(if_blk, set1).is_ok());
    assert!(arena.block_add(if_blk, goto1_op).is_ok());
    assert!(arena.block_add(if_blk, set2).is_ok());
    assert!(arena.block_add(if_blk, goto2_op).is_ok());
    assert!(arena.block_add(main, label1).is_ok());
    assert!(arena.block_add(main, stmt_after).is_ok());
    assert!(arena.block_add(main, label2).is_ok());

    let mut gotos = vec![
        polar_xlate_ir::ast::GotoStatement::new(goto1_op, label1, false),
        polar_xlate_ir::ast::GotoStatement::new(goto2_op, label2, false),
    ];

    assert!(super::goto_elim::eliminate(&mut arena, &mut gotos).is_ok());

    // Verify no spurious DoWhile loop was created in `main`.
    let has_loop = arena.block_children(main).into_iter().any(|id| {
        arena
            .block(id)
            .is_some_and(|b| b.ty == AstBlockType::DoWhile)
    });
    assert!(
        !has_loop,
        "HasGotoInto must prevent Else insertion that would introduce a spurious DoWhile loop"
    );
}

#[test]
fn gp_passthrough_populates_io_definitions() {
    let mut arena = IrArena::new();
    let b0 = arena.alloc_block(0);
    let ret = arena.alloc_op(Instruction::RETURN, OperandId::NONE, &[]);
    arena.push_back(b0, ret);
    let f0 = arena.alloc_function(IrFunction::new(vec![b0], "main", false, 0, 0));

    let mut acc_gpu = TestAccessor::new();
    let (mut defs, mut rm) = make_compute_rm(TranslationFlags::NONE, &mut acc_gpu);
    defs.gp_passthrough = true;
    let mut attr = AttributeUsage::default();
    attr.passthrough_attributes = (1 << 1) | (1 << 4);

    let info = make_structured_program(
        &mut arena,
        &[f0],
        &attr,
        &defs,
        &mut rm,
        &mut acc_gpu,
        TargetLanguage::Spirv,
        false,
    );
    assert!(info.is_ok());
    let Ok(info) = info else {
        return;
    };
    assert!(info.io_definitions.contains(&IoDefinition::new(
        StorageKind::Input,
        IoVariable::UserDefined,
        1,
        0
    )));
    assert!(info.io_definitions.contains(&IoDefinition::new(
        StorageKind::Input,
        IoVariable::UserDefined,
        4,
        0
    )));
    assert!(info.io_definitions.contains(&IoDefinition::new(
        StorageKind::Input,
        IoVariable::Position,
        0,
        0
    )));
}
