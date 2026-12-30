// SPDX-License-Identifier: MIT
//! CFG-to-AST structuring driver (`StructuredIr/StructuredProgram.cs`).
//!
//! Includes Polar `nxnative:` markers:
//! - `NX-095`: `LoopExitCohort::subgroup_functions` prepass across IR functions
//! - `NX-096`: uniform bounds (`ResourceManager::note_uniform_read` on CB `Load`)
//! - `NX-097`: buffer image and buffer texture offsets (`ResourceManager::note_buffer_resource`)

use std::collections::VecDeque;
use std::time::Instant;

use polar_xlate_emit::{ResourceManager, ShaderDefinitions};
use polar_xlate_ir::ast::{
    phi_remove, HelperFunctionsMask, InstructionInfo, OperandInfo, StructuredProgramInfo,
};
use polar_xlate_ir::{
    AggregateType, AstNodeId, AttributeUsage, FuncId, FxHashSet, GpuAccessor, Instruction,
    IoDefinition, IoVariable, IrArena, OperandId, OperandType, SamplerType, StorageKind,
    TargetLanguage, TextureOpMeta, XlateError, XlatePhaseTimes, XlateResult,
};

use super::context::StructuredProgramContext;
use super::{ast_opt, goto_elim, loop_cohort};

// TODO: Eventually allow per-parameter types instead of S32 for all function parameters.
const FUNC_PARAMETER_TYPE: AggregateType = AggregateType::S32;

/// Convert a list of SSA IR functions into a structured AST program
/// (`StructuredProgram.MakeStructuredProgram`).
#[allow(clippy::too_many_arguments)]
pub fn make_structured_program(
    ir_arena: &mut IrArena,
    functions: &[FuncId],
    attribute_usage: &AttributeUsage,
    definitions: &ShaderDefinitions,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    target_language: TargetLanguage,
    debug_mode: bool,
) -> XlateResult<StructuredProgramInfo> {
    make_structured_program_impl(
        ir_arena,
        functions,
        attribute_usage,
        definitions,
        resource_manager,
        gpu_accessor,
        target_language,
        debug_mode,
        None,
        None,
    )
}

/// Same as [`make_structured_program`], recording sub-stage timings into `profile`.
#[allow(clippy::too_many_arguments)]
pub fn make_structured_program_profiled(
    ir_arena: &mut IrArena,
    functions: &[FuncId],
    attribute_usage: &AttributeUsage,
    definitions: &ShaderDefinitions,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    target_language: TargetLanguage,
    debug_mode: bool,
    profile: &mut XlatePhaseTimes,
) -> XlateResult<StructuredProgramInfo> {
    make_structured_program_impl(
        ir_arena,
        functions,
        attribute_usage,
        definitions,
        resource_manager,
        gpu_accessor,
        target_language,
        debug_mode,
        None,
        Some(profile),
    )
}

/// Same as [`make_structured_program`], reusing `ast_arena` (moved in and cleared before return
/// on caller reclaim) and optionally recording sub-stage timings.
#[allow(clippy::too_many_arguments)]
pub fn make_structured_program_with_arena(
    ir_arena: &mut IrArena,
    ast_arena: polar_xlate_ir::AstArena,
    functions: &[FuncId],
    attribute_usage: &AttributeUsage,
    definitions: &ShaderDefinitions,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    target_language: TargetLanguage,
    debug_mode: bool,
    profile: Option<&mut XlatePhaseTimes>,
) -> XlateResult<StructuredProgramInfo> {
    make_structured_program_impl(
        ir_arena,
        functions,
        attribute_usage,
        definitions,
        resource_manager,
        gpu_accessor,
        target_language,
        debug_mode,
        Some(ast_arena),
        profile,
    )
}

#[allow(clippy::too_many_arguments)]
fn make_structured_program_impl(
    ir_arena: &mut IrArena,
    functions: &[FuncId],
    attribute_usage: &AttributeUsage,
    definitions: &ShaderDefinitions,
    resource_manager: &mut ResourceManager,
    gpu_accessor: &mut dyn GpuAccessor,
    target_language: TargetLanguage,
    debug_mode: bool,
    ast_arena: Option<polar_xlate_ir::AstArena>,
    mut profile: Option<&mut XlatePhaseTimes>,
) -> XlateResult<StructuredProgramInfo> {
    let t_total = profile.as_ref().map(|_| Instant::now());
    let mut context = StructuredProgramContext::new_with_arena(
        ast_arena.unwrap_or_default(),
        attribute_usage,
        definitions,
        resource_manager,
        gpu_accessor,
        debug_mode,
    );

    // nxnative (NX-095): which functions run subgroup operations (themselves or in a callee),
    // for LoopExitCohort.
    let subgroup_functions = loop_cohort::subgroup_functions(ir_arena, functions);

    for &func_id in functions {
        let t_build = profile.as_ref().map(|_| Instant::now());
        let (blocks, name, returns_value, in_args_count, out_args_count) = ir_arena
            .function(func_id)
            .map(|f| {
                (
                    f.blocks.clone(),
                    f.name.clone(),
                    f.returns_value,
                    f.in_arguments_count as usize,
                    f.out_arguments_count as usize,
                )
            })
            .ok_or_else(|| XlateError::Internal(format!("Invalid function handle {func_id:?}.")))?;

        let return_type = if returns_value {
            FUNC_PARAMETER_TYPE
        } else {
            AggregateType::VOID
        };

        let in_arguments = vec![FUNC_PARAMETER_TYPE; in_args_count];
        let out_arguments = vec![FUNC_PARAMETER_TYPE; out_args_count];

        context.enter_function(blocks.len(), name, return_type, in_arguments, out_arguments);

        phi_remove(ir_arena, &blocks);

        for &block_id in &blocks {
            context.enter_block(ir_arena, block_id)?;

            let mut op_node = ir_arena.block_head(block_id);
            while op_node.is_some() {
                let next_op = ir_arena.next_node(op_node);
                let Some(inst) = ir_arena.op(op_node).map(|op| op.inst) else {
                    op_node = next_op;
                    continue;
                };

                if is_branch_inst(inst) {
                    context.leave_block(ir_arena, block_id, op_node)?;
                } else {
                    add_operation(&mut context, ir_arena, op_node, target_language, functions)?;
                }

                op_node = next_op;
            }
        }
        if let (Some(t), Some(p)) = (t_build, profile.as_deref_mut()) {
            p.structuring_build_ns += t.elapsed().as_nanos() as u64;
        }

        let t_goto = profile.as_ref().map(|_| Instant::now());
        let mut gotos = context.take_gotos();
        goto_elim::eliminate(&mut context.info.arena, &mut gotos)?;
        if let (Some(t), Some(p)) = (t_goto, profile.as_deref_mut()) {
            p.goto_elim_ns += t.elapsed().as_nanos() as u64;
        }

        let t_cohort = profile.as_ref().map(|_| Instant::now());
        let main_block = context
            .current_function
            .as_ref()
            .map_or(AstNodeId::NONE, |f| f.main_block);
        let callee_check = |callee: i32| {
            callee >= 0
                && (callee as usize) < subgroup_functions.len()
                && subgroup_functions[callee as usize]
        };
        loop_cohort::apply(&mut context.info.arena, main_block, &callee_check)?;
        if let (Some(t), Some(p)) = (t_cohort, profile.as_deref_mut()) {
            p.loop_cohort_ns += t.elapsed().as_nanos() as u64;
        }

        let t_ast_opt = profile.as_ref().map(|_| Instant::now());
        ast_opt::optimize(&mut context, target_language)?;
        if let (Some(t), Some(p)) = (t_ast_opt, profile.as_deref_mut()) {
            p.ast_opt_ns += t.elapsed().as_nanos() as u64;
        }

        context.leave_function();
    }

    if let (Some(t), Some(p)) = (t_total, profile) {
        p.structuring_ast_opt_ns += t.elapsed().as_nanos() as u64;
    }

    Ok(context.info)
}

fn add_operation(
    context: &mut StructuredProgramContext<'_>,
    ir_arena: &IrArena,
    op_node: polar_xlate_ir::NodeId,
    target_language: TargetLanguage,
    functions: &[FuncId],
) -> XlateResult<()> {
    let op = ir_arena
        .op(op_node)
        .ok_or_else(|| XlateError::Internal(format!("Invalid IR operation handle {op_node:?}.")))?;

    let mut inst = op.inst;
    let orig_inst = op.inst;
    let storage_kind = op.storage_kind;
    let force_precise = op.force_precise;
    let op_index = op.index;
    let op_dests = op.dests.clone();
    let op_sources = op.sources.clone();
    let op_texture = op.texture.as_deref().copied();
    let op_comment = op.comment.as_deref().map(str::to_owned);

    if matches!(inst, Instruction::LOAD | Instruction::STORE) {
        if storage_kind.is_input_or_output() {
            let io_raw = op_sources
                .first()
                .and_then(|&id| ir_arena.operand(id))
                .map_or(0, |o| o.value);
            let io_variable = IoVariable::from_i32(io_raw).unwrap_or(IoVariable::Invalid);
            let is_output = storage_kind.is_output();
            let mut location = 0;
            let mut component = 0;

            if context
                .definitions
                .has_per_location_input_or_output(io_variable, is_output)
            {
                location = op_sources
                    .get(1)
                    .and_then(|&id| ir_arena.operand(id))
                    .map_or(0, |o| o.value);

                if let Some(src2) = op_sources.get(2).and_then(|&id| ir_arena.operand(id)) {
                    if src2.ty == OperandType::Constant
                        && context
                            .definitions
                            .has_per_location_input_or_output_component(
                                io_variable,
                                location,
                                src2.value,
                                is_output,
                            )
                    {
                        component = src2.value;
                    }
                }
            }

            context.info.io_definitions.insert(IoDefinition::new(
                storage_kind,
                io_variable,
                location,
                component,
            ));
        } else if storage_kind == StorageKind::ConstantBuffer {
            if let Some(src0) = op_sources.first().and_then(|&id| ir_arena.operand(id)) {
                if src0.ty == OperandType::Constant {
                    let binding = src0.value;
                    context
                        .resource_manager
                        .set_used_constant_buffer_binding(binding);

                    // nxnative (NX-096): uniform bounds
                    if inst == Instruction::LOAD && op_sources.len() == 4 {
                        if let (Some(vec_op), Some(elem_op)) = (
                            ir_arena.operand(op_sources[2]),
                            ir_arena.operand(op_sources[3]),
                        ) {
                            let fixed_offset = vec_op.ty == OperandType::Constant
                                && elem_op.ty == OperandType::Constant;
                            let word = if fixed_offset {
                                vec_op.value * 4 + elem_op.value
                            } else {
                                0
                            };
                            context.resource_manager.note_uniform_read(
                                context.gpu_accessor,
                                binding,
                                fixed_offset,
                                word,
                            );
                        }
                    }
                }
            }
        }
    }

    let vector_dest = is_vector_dest_inst(inst);
    let sources_count = op_sources.len();
    let out_dests_count = if !op_dests.is_empty() && !vector_dest {
        op_dests.len() - 1
    } else {
        0
    };

    let mut sources = vec![AstNodeId::NONE; sources_count + out_dests_count];

    if inst == Instruction::CALL && target_language == TargetLanguage::Spirv {
        // SPIR-V requires all function in-parameters to be copied to local variables before the call.
        let func_index = op_sources
            .first()
            .and_then(|&id| ir_arena.operand(id))
            .map_or(0, |o| o.value);
        sources[0] = context.info.arena.const_operand(func_index);

        let in_args_count = functions
            .get(func_index as usize)
            .and_then(|&fid| ir_arena.function(fid))
            .map_or(0, |f| f.in_arguments_count as usize);

        for (index, &src_id) in op_sources.iter().enumerate().skip(1) {
            let source = context.get_operand_or_cb_load(ir_arena, src_id);
            if index - 1 < in_args_count {
                let arg_temp = context.new_temp(FUNC_PARAMETER_TYPE);
                let copy = context.info.arena.assign(arg_temp, source);
                context.add_node(copy)?;
                sources[index] = arg_temp;
            } else {
                sources[index] = source;
            }
        }
    } else {
        for (index, &src_id) in op_sources.iter().enumerate() {
            sources[index] = context.get_operand_or_cb_load(ir_arena, src_id);
        }
    }

    for index in 0..out_dests_count {
        let dest_id = op_dests[1 + index];
        let oper = context.get_operand(ir_arena, dest_id);
        let ty = InstructionInfo::get_src_var_type(inst, sources_count + index)?;
        if let Some(o) = context.info.arena.operand_mut(oper) {
            o.var_type = ty;
        }
        sources[sources_count + index] = oper;
    }

    let components_count = (op_index as u32).count_ones();
    let first_dest = op_dests.first().copied().unwrap_or(OperandId::NONE);

    if vector_dest && components_count > 1 {
        let mut dest_type = InstructionInfo::get_dest_var_type(inst)?;

        let source = if let Some(tex) = op_texture {
            if orig_inst == Instruction::IMAGE_LOAD {
                dest_type = tex.format.component_type();
            }
            build_ast_texture_op(context, inst, tex, op_index, sources)
        } else {
            context.info.arena.alloc_op(
                inst,
                storage_kind,
                force_precise,
                op_index,
                sources,
                sources_count,
            )
        };

        let dest_elem_type = dest_type;
        match components_count {
            2 => dest_type |= AggregateType::VECTOR2,
            3 => dest_type |= AggregateType::VECTOR3,
            4 => dest_type |= AggregateType::VECTOR4,
            _ => {}
        }

        let dest_vec = context.new_temp(dest_type);
        let vec_asg = context.info.arena.assign(dest_vec, source);
        context.add_node(vec_asg)?;

        for (i, &dest_id) in op_dests.iter().enumerate() {
            let dest = context.get_operand(ir_arena, dest_id);
            let idx_const = context.info.arena.const_operand(i as i32);
            if let Some(o) = context.info.arena.operand_mut(dest) {
                o.var_type = dest_elem_type;
            }
            let extract = context.info.arena.alloc_op(
                Instruction::VECTOR_EXTRACT,
                StorageKind::None,
                false,
                0,
                vec![dest_vec, idx_const],
                2,
            );
            let asg = context.info.arena.assign(dest, extract);
            context.add_node(asg)?;
        }
    } else if first_dest.is_some() {
        let dest = context.get_operand(ir_arena, first_dest);

        // If all sources are bool, prefer short-circuiting logical operations over bitwise int ops.
        if is_bitwise_inst(inst)
            && are_all_source_types_equal(&context.info.arena, &sources, AggregateType::BOOL)
        {
            inst = get_logical_from_bitwise_inst(inst)?;
        }

        let is_cond_sel = inst == Instruction::CONDITIONAL_SELECT;
        let is_copy = inst == Instruction::COPY;

        let mut dest_var_type = if is_cond_sel || is_copy {
            let ty = get_var_type_from_uses(ir_arena, first_dest)?;
            if is_cond_sel && ty == AggregateType::FP32 {
                inst = inst | Instruction::FP32;
            }
            ty
        } else {
            InstructionInfo::get_dest_var_type(inst)?
        };

        let source = if let Some(tex) = op_texture {
            if orig_inst == Instruction::IMAGE_LOAD {
                dest_var_type = tex.format.component_type();
            }
            build_ast_texture_op(context, inst, tex, op_index, sources)
        } else if !is_copy {
            context.info.arena.alloc_op(
                inst,
                storage_kind,
                force_precise,
                op_index,
                sources,
                sources_count,
            )
        } else {
            sources.first().copied().unwrap_or(AstNodeId::NONE)
        };

        if let Some(o) = context.info.arena.operand_mut(dest) {
            o.var_type = dest_var_type;
        }

        let asg = context.info.arena.assign(dest, source);
        context.add_node(asg)?;
    } else if orig_inst == Instruction::COMMENT {
        let text = op_comment.unwrap_or_default();
        let comment_node = context.info.arena.alloc_comment(text);
        context.add_node(comment_node)?;
    } else if let Some(tex) = op_texture {
        let ast_tex = build_ast_texture_op(context, inst, tex, op_index, sources);
        context.add_node(ast_tex)?;
    } else {
        let ast_op = context.info.arena.alloc_op(
            inst,
            storage_kind,
            force_precise,
            op_index,
            sources,
            sources_count,
        );
        context.add_node(ast_op)?;
    }

    match orig_inst {
        Instruction::MULTIPLY_HIGH_S32 => {
            context.info.helper_functions_mask |= HelperFunctionsMask::MULTIPLY_HIGH_S32;
        }
        Instruction::MULTIPLY_HIGH_U32 => {
            context.info.helper_functions_mask |= HelperFunctionsMask::MULTIPLY_HIGH_U32;
        }
        Instruction::SWIZZLE_ADD => {
            context.info.helper_functions_mask |= HelperFunctionsMask::SWIZZLE_ADD;
        }
        Instruction::FSI_BEGIN | Instruction::FSI_END => {
            context.info.helper_functions_mask |= HelperFunctionsMask::FSI;
        }
        _ => {}
    }

    Ok(())
}

fn build_ast_texture_op(
    context: &mut StructuredProgramContext<'_>,
    inst: Instruction,
    tex: TextureOpMeta,
    index: i32,
    sources: Vec<AstNodeId>,
) -> AstNodeId {
    if (tex.ty & SamplerType::MASK) == SamplerType::TEXTURE_BUFFER {
        // nxnative (NX-097): buffer image and buffer texture offsets
        context.resource_manager.note_buffer_resource(
            context.gpu_accessor,
            inst.is_image(),
            tex.set,
            tex.binding,
        );
    }

    context.info.arena.alloc_texture_op(
        inst,
        tex.ty,
        tex.format,
        tex.flags,
        tex.set,
        tex.binding,
        tex.sampler_set,
        tex.sampler_binding,
        index,
        sources,
    )
}

fn get_var_type_from_uses(ir_arena: &IrArena, dest: OperandId) -> XlateResult<AggregateType> {
    let mut visited = FxHashSet::default();
    let mut pending = VecDeque::new();

    if visited.insert(dest) {
        pending.push_back(dest);
    }

    while let Some(operand_id) = pending.pop_front() {
        let Some(operand) = ir_arena.operand(operand_id) else {
            continue;
        };

        for &use_node in &operand.use_ops {
            let Some(op) = ir_arena.op(use_node) else {
                continue;
            };

            if op.inst == Instruction::COPY {
                let copy_dest_id = op.dest();
                if let Some(copy_dest) = ir_arena.operand(copy_dest_id) {
                    if copy_dest.ty == OperandType::LocalVariable {
                        if visited.insert(copy_dest_id) {
                            pending.push_back(copy_dest_id);
                            break;
                        }
                    } else {
                        return OperandInfo::get_operand_type_var_type(copy_dest.ty);
                    }
                }
            } else {
                for (index, &src_id) in op.sources.iter().enumerate() {
                    if src_id == operand_id {
                        return InstructionInfo::get_src_var_type(op.inst, index);
                    }
                }
            }
        }
    }

    Ok(AggregateType::S32)
}

fn are_all_source_types_equal(
    arena: &polar_xlate_ir::ast::AstArena,
    sources: &[AstNodeId],
    ty: AggregateType,
) -> bool {
    sources
        .iter()
        .all(|&node| arena.operand(node).is_some_and(|op| op.var_type == ty))
}

#[inline]
const fn is_vector_dest_inst(inst: Instruction) -> bool {
    matches!(inst, Instruction::IMAGE_LOAD | Instruction::TEXTURE_SAMPLE)
}

#[inline]
const fn is_branch_inst(inst: Instruction) -> bool {
    matches!(
        inst,
        Instruction::BRANCH | Instruction::BRANCH_IF_FALSE | Instruction::BRANCH_IF_TRUE
    )
}

#[inline]
const fn is_bitwise_inst(inst: Instruction) -> bool {
    matches!(
        inst,
        Instruction::BITWISE_AND
            | Instruction::BITWISE_EXCLUSIVE_OR
            | Instruction::BITWISE_NOT
            | Instruction::BITWISE_OR
    )
}

fn get_logical_from_bitwise_inst(inst: Instruction) -> XlateResult<Instruction> {
    match inst {
        Instruction::BITWISE_AND => Ok(Instruction::LOGICAL_AND),
        Instruction::BITWISE_EXCLUSIVE_OR => Ok(Instruction::LOGICAL_EXCLUSIVE_OR),
        Instruction::BITWISE_NOT => Ok(Instruction::LOGICAL_NOT),
        Instruction::BITWISE_OR => Ok(Instruction::LOGICAL_OR),
        _ => Err(XlateError::Internal(format!(
            "Unexpected bitwise instruction \"{inst:?}\"."
        ))),
    }
}
