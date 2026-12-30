// SPDX-License-Identifier: MIT
//! Top-level SPIR-V module generator (`CodeGen/Spirv/SpirvGenerator.cs`).
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/CodeGen/Spirv/SpirvGenerator.cs`, including
//! `nxnative:` markers `NX-037`..`NX-041`.

use std::time::Instant;

use polar_xlate_ir::ast::{
    AstBlockEvent, AstBlockType, AstBlockVisitor, AstNodeKind, HelperFunctionsMask,
    StructuredProgramInfo,
};
use polar_xlate_ir::{
    AggregateType, AstNodeId, InputTopology, Instruction, IoDefinition, IoVariable, OperandType,
    OutputTopology, ShaderStage, StorageKind, TargetApi, TessPatchType, TessSpacing, XlateError,
    XlatePhaseTimes, XlateResult,
};

use crate::ctx::{CodeGenContext, CodeGenParameters};
use crate::writer::{
    AddressingModel, Capability, ExecutionMode, FunctionControlMask, LoopControlMask, MemoryModel,
    SelectionControlMask, SpvOperand, StorageClass,
};
use crate::{decl, inst, io_map};

const NEEDS_INVOCATION_ID_MASK: HelperFunctionsMask = HelperFunctionsMask::SWIZZLE_ADD;

/// Generate a complete SPIR-V binary as 32-bit words (`SpirvGenerator.Generate`).
pub fn generate_words<'a>(
    info: &'a mut StructuredProgramInfo,
    params: CodeGenParameters<'a>,
) -> XlateResult<Vec<u32>> {
    generate_words_impl(info, params, None, None)
}

/// Same as [`generate_words`], recording declaration, function emission, and serialization timings.
pub fn generate_words_profiled<'a>(
    info: &'a mut StructuredProgramInfo,
    params: CodeGenParameters<'a>,
    profile: &mut XlatePhaseTimes,
) -> XlateResult<Vec<u32>> {
    generate_words_impl(info, params, None, Some(profile))
}

/// Same as [`generate_words`], reusing `module`'s backing buffers (reset to the target SPIR-V
/// version before use and reclaimed back into `module` before returning).
pub fn generate_words_with_module<'a>(
    info: &'a mut StructuredProgramInfo,
    params: CodeGenParameters<'a>,
    module: &mut crate::writer::ModuleBuilder,
    max_insts: usize,
    profile: Option<&mut XlatePhaseTimes>,
) -> XlateResult<Vec<u32>> {
    let version = if params.properties.mesh.is_some() {
        crate::writer::SPV_VERSION_1_4
    } else {
        crate::writer::SPV_VERSION_1_3
    };
    module.reset_capped(version, max_insts);
    let owned = std::mem::replace(module, crate::writer::ModuleBuilder::new(version));
    let mut returned = Some(owned);
    let res = generate_words_impl(info, params, Some(&mut returned), profile);
    if let Some(m) = returned {
        *module = m;
    }
    res
}

fn generate_words_impl<'a>(
    info: &'a mut StructuredProgramInfo,
    params: CodeGenParameters<'a>,
    mut reuse_module: Option<&mut Option<crate::writer::ModuleBuilder>>,
    mut profile: Option<&mut XlatePhaseTimes>,
) -> XlateResult<Vec<u32>> {
    let t_total = profile.as_ref().map(|_| Instant::now());
    let t_decl = profile.as_ref().map(|_| Instant::now());
    if info
        .helper_functions_mask
        .intersects(NEEDS_INVOCATION_ID_MASK)
    {
        info.io_definitions.insert(IoDefinition::new(
            StorageKind::Input,
            IoVariable::SubgroupLaneId,
            0,
            0,
        ));
    }

    let mut context = if let Some(slot) = reuse_module.as_deref_mut().and_then(Option::take) {
        CodeGenContext::new_with_module(slot, info, params)
    } else {
        CodeGenContext::new(info, params)
    };

    let result: XlateResult<Vec<u32>> = (|| {
        emit_capabilities_and_memory_model(&mut context);

        decl::declare_all(&mut context)?;

        // Forward-declare all functions (preserving exact C# declaration order).
        let func_count = context.info.functions.len();
        for func_index in 0..func_count {
            let (ret_ty, arg_types, func_name) = {
                let func = &context.info.functions[func_index];
                let mut args =
                    Vec::with_capacity(func.in_arguments.len() + func.out_arguments.len());
                args.extend_from_slice(&func.in_arguments);
                args.extend_from_slice(&func.out_arguments);
                (func.return_type, args, func.name.clone())
            };

            let spv_ret_type = context.get_type(ret_ty, 1)?;
            let mut spv_func_args = Vec::with_capacity(arg_types.len());
            for arg_ty in arg_types {
                let spv_arg_type = context.get_type(arg_ty, 1)?;
                let arg_ptr_type = context
                    .module
                    .type_pointer(StorageClass::Function, spv_arg_type);
                spv_func_args.push(arg_ptr_type);
            }

            let func_type = context.module.type_function(spv_ret_type, &spv_func_args);
            let spv_func =
                context
                    .module
                    .function(spv_ret_type, FunctionControlMask::MASK_NONE, func_type);

            // Polar nxnative (NX-040): helpers whose body the shader build replaces in the Metal
            // source keep their name (`dmsh_hmma16816_f16`).
            if func_name.starts_with("dmsh_") {
                context.module.name(spv_func, &func_name);
            }

            context.declare_function(func_index as i32, func_index, spv_func);
        }
        if let (Some(t), Some(p)) = (t_decl, profile.as_deref_mut()) {
            p.spv_decl_ns += t.elapsed().as_nanos() as u64;
        }

        let t_funcs = profile.as_ref().map(|_| Instant::now());
        for func_index in 0..func_count {
            generate_function(&mut context, func_index)?;
        }

        // Polar nxnative (NX-041): a Switch 2 task / mesh program's entry point wraps function 0
        // (`SpirvMeshEntry.cs`).
        if let Some(mesh) = context.properties.mesh.clone() {
            crate::mesh_entry::generate(&mut context, &mesh)?;
        }
        if let (Some(t), Some(p)) = (t_funcs, profile.as_deref_mut()) {
            p.spv_funcs_ns += t.elapsed().as_nanos() as u64;
        }

        let t_ser = profile.as_ref().map(|_| Instant::now());
        let words = context.module.generate_words()?;
        if let (Some(t), Some(p)) = (t_ser, profile.as_deref_mut()) {
            p.spv_serialize_ns += t.elapsed().as_nanos() as u64;
        }
        if let (Some(t), Some(p)) = (t_total, profile) {
            p.spv_codegen_ns += t.elapsed().as_nanos() as u64;
        }
        Ok(words)
    })();

    if let Some(slot) = reuse_module {
        *slot = Some(context.module);
    }
    result
}

/// Generate a complete SPIR-V binary as little-endian bytes (`SpirvGenerator.Generate`).
pub fn generate_bytes<'a>(
    info: &'a mut StructuredProgramInfo,
    params: CodeGenParameters<'a>,
) -> XlateResult<Vec<u8>> {
    let words = generate_words(info, params)?;
    let mut bytes = Vec::with_capacity(words.len() * 4);
    for w in words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    Ok(bytes)
}

fn emit_capabilities_and_memory_model(context: &mut CodeGenContext<'_>) {
    context.module.add_capability(Capability::Shader);

    // Polar nxnative (NX-037): raw global memory goes through physical storage buffer pointers
    // (`ShaderProperties.UsesPhysicalPointers`), which take 64-bit physical addressing.
    if context.properties.uses_physical_pointers {
        context
            .module
            .add_capability(Capability::PhysicalStorageBufferAddresses);
        context.module.add_capability(Capability::Int64);
        context
            .module
            .add_extension("SPV_KHR_physical_storage_buffer");
        context.module.set_memory_model(
            AddressingModel::PhysicalStorageBuffer64,
            MemoryModel::Glsl450,
        );
    } else {
        context
            .module
            .set_memory_model(AddressingModel::Logical, MemoryModel::Glsl450);
    }

    context
        .module
        .add_capability(Capability::GroupNonUniformBallot);
    context
        .module
        .add_capability(Capability::GroupNonUniformShuffle);
    context
        .module
        .add_capability(Capability::GroupNonUniformVote);
    context.module.add_capability(Capability::ImageBuffer);
    context
        .module
        .add_capability(Capability::ImageGatherExtended);
    context.module.add_capability(Capability::ImageQuery);
    context.module.add_capability(Capability::SampledBuffer);

    if context.host_capabilities.supports_shader_float64 {
        context.module.add_capability(Capability::Float64);
    }

    if context.definitions.transform_feedback_enabled && context.definitions.last_in_vertex_pipeline
    {
        context.module.add_capability(Capability::TransformFeedback);
    }

    let stage = context.definitions.stage;
    let io_defs = &context.info.io_definitions;

    match stage {
        ShaderStage::Fragment => {
            if io_defs.contains(&IoDefinition::new(
                StorageKind::Input,
                IoVariable::Layer,
                0,
                0,
            )) || io_defs.contains(&IoDefinition::new(
                StorageKind::Input,
                IoVariable::PrimitiveId,
                0,
                0,
            )) {
                context.module.add_capability(Capability::Geometry);
            }

            // Polar nxnative (NX-038): the sample index (`PIXLD.MYINDEX`) is a SampleRateShading input.
            if io_defs.contains(&IoDefinition::new(
                StorageKind::Input,
                IoVariable::SampleId,
                0,
                0,
            )) {
                context.module.add_capability(Capability::SampleRateShading);
            }

            // Polar nxnative (NX-039): the barycentric coordinates (`a[0x3a8]`, `a[0x3b4]`) are
            // `SPV_KHR_fragment_shader_barycentric` built-ins.
            if io_defs.contains(&IoDefinition::new(
                StorageKind::Input,
                IoVariable::BaryCoord,
                0,
                0,
            )) || io_defs.contains(&IoDefinition::new(
                StorageKind::Input,
                IoVariable::BaryCoordNoPersp,
                0,
                0,
            )) {
                context
                    .module
                    .add_extension("SPV_KHR_fragment_shader_barycentric");
                context
                    .module
                    .add_capability(Capability::FragmentBarycentricKHR);
            }

            if context.host_capabilities.supports_fragment_shader_interlock {
                context
                    .module
                    .add_capability(Capability::FragmentShaderPixelInterlockEXT);
                context
                    .module
                    .add_extension("SPV_EXT_fragment_shader_interlock");
            }
        }
        ShaderStage::Geometry => {
            context.module.add_capability(Capability::Geometry);

            if context.definitions.gp_passthrough
                && context
                    .host_capabilities
                    .supports_geometry_shader_passthrough
            {
                context
                    .module
                    .add_extension("SPV_NV_geometry_shader_passthrough");
                context
                    .module
                    .add_capability(Capability::GeometryShaderPassthroughNV);
            }
        }
        ShaderStage::TessellationControl | ShaderStage::TessellationEvaluation => {
            context.module.add_capability(Capability::Tessellation);
        }
        ShaderStage::Vertex => {
            context.module.add_capability(Capability::DrawParameters);
        }
        ShaderStage::Compute => {}
    }

    if !matches!(
        stage,
        ShaderStage::Fragment | ShaderStage::Geometry | ShaderStage::Compute
    ) && (io_defs.contains(&IoDefinition::new(
        StorageKind::Output,
        IoVariable::Layer,
        0,
        0,
    )) || io_defs.contains(&IoDefinition::new(
        StorageKind::Output,
        IoVariable::ViewportIndex,
        0,
        0,
    ))) {
        context
            .module
            .add_extension("SPV_EXT_shader_viewport_index_layer");
        context
            .module
            .add_capability(Capability::ShaderViewportIndexLayerEXT);
    }

    if io_defs.contains(&IoDefinition::new(
        StorageKind::Output,
        IoVariable::ViewportMask,
        0,
        0,
    )) {
        context.module.add_extension("SPV_NV_viewport_array2");
        context
            .module
            .add_capability(Capability::ShaderViewportMaskNV);
    }
}

fn generate_function(context: &mut CodeGenContext<'_>, func_index: usize) -> XlateResult<()> {
    let (info_idx, spv_func) = context.get_function(func_index as i32)?;
    let function = context
        .info
        .functions
        .get(info_idx)
        .cloned()
        .ok_or_else(|| XlateError::Internal(format!("Invalid function index {info_idx}.")))?;

    context.current_function_index = Some(info_idx);
    context.module.add_function(spv_func)?;
    context.start_function(func_index == 0);

    decl::declare_parameters(context, &function)?;

    context.enter_block(function.main_block)?;

    decl::declare_locals(context, &function)?;

    if func_index == 0 {
        if let Some(spill) = context.properties.shared_spill {
            decl::generate_shared_spill_base(context, spill)?;
        }
    }

    generate_block(context, function.main_block)?;

    // Functions must always end with a return (unless already terminated by Return or Discard).
    let last_node = context.info.arena.block_last(function.main_block);
    let ends_with_return_or_discard = context
        .info
        .arena
        .operation(last_node)
        .is_some_and(|op| op.inst == Instruction::RETURN || op.inst == Instruction::DISCARD);
    if !ends_with_return_or_discard {
        context.module.ret();
    }

    context.module.function_end();

    // A task / mesh program's entry point is emitted by `SpirvMeshEntry`.
    if func_index == 0 && context.properties.mesh.is_none() {
        emit_entry_point_and_execution_modes(context, spv_func);
    }

    Ok(())
}

fn emit_entry_point_and_execution_modes(
    context: &mut CodeGenContext<'_>,
    spv_func: crate::writer::InstHandle,
) {
    let interface = context.get_main_interface();
    let stage = context.definitions.stage;
    context.module.add_entry_point(
        io_map::stage_to_execution_model(stage),
        spv_func,
        "main",
        &interface,
    );

    match stage {
        ShaderStage::TessellationControl => {
            context.module.add_execution_mode(
                spv_func,
                ExecutionMode::OutputVertices,
                &[SpvOperand::U32(
                    context.definitions.threads_per_input_primitive as u32,
                )],
            );
        }
        ShaderStage::TessellationEvaluation => {
            let patch_mode = match context.definitions.tess_patch_type() {
                TessPatchType::Isolines => ExecutionMode::Isolines,
                TessPatchType::Triangles => ExecutionMode::Triangles,
                TessPatchType::Quads => ExecutionMode::Quads,
            };
            context.module.add_execution_mode(spv_func, patch_mode, &[]);

            let spacing_mode = match context.definitions.tess_spacing() {
                TessSpacing::EqualSpacing => ExecutionMode::SpacingEqual,
                TessSpacing::FractionalEvenSpacing => ExecutionMode::SpacingFractionalEven,
                TessSpacing::FractionalOddSpacing => ExecutionMode::SpacingFractionalOdd,
            };
            context
                .module
                .add_execution_mode(spv_func, spacing_mode, &[]);

            let mut tess_cw = context.definitions.tess_cw();
            if context.target_api == TargetApi::Vulkan {
                // We invert the front face on the Vulkan backend, so invert winding here as well.
                tess_cw = !tess_cw;
            }
            let order_mode = if tess_cw {
                ExecutionMode::VertexOrderCw
            } else {
                ExecutionMode::VertexOrderCcw
            };
            context.module.add_execution_mode(spv_func, order_mode, &[]);
        }
        ShaderStage::Geometry => {
            let input_mode = match context.definitions.input_topology() {
                InputTopology::Points => ExecutionMode::InputPoints,
                InputTopology::Lines => ExecutionMode::InputLines,
                InputTopology::LinesAdjacency => ExecutionMode::InputLinesAdjacency,
                InputTopology::Triangles => ExecutionMode::Triangles,
                InputTopology::TrianglesAdjacency => ExecutionMode::InputTrianglesAdjacency,
            };
            context.module.add_execution_mode(spv_func, input_mode, &[]);

            context.module.add_execution_mode(
                spv_func,
                ExecutionMode::Invocations,
                &[SpvOperand::U32(
                    context.definitions.threads_per_input_primitive as u32,
                )],
            );

            let output_mode = match context.definitions.output_topology {
                OutputTopology::PointList => ExecutionMode::OutputPoints,
                OutputTopology::LineStrip => ExecutionMode::OutputLineStrip,
                OutputTopology::TriangleStrip => ExecutionMode::OutputTriangleStrip,
            };
            context
                .module
                .add_execution_mode(spv_func, output_mode, &[]);

            context.module.add_execution_mode(
                spv_func,
                ExecutionMode::OutputVertices,
                &[SpvOperand::U32(
                    context.definitions.max_output_vertices as u32,
                )],
            );
        }
        ShaderStage::Fragment => {
            let origin_mode = if context.definitions.origin_upper_left() {
                ExecutionMode::OriginUpperLeft
            } else {
                ExecutionMode::OriginLowerLeft
            };
            context
                .module
                .add_execution_mode(spv_func, origin_mode, &[]);

            if context.info.io_definitions.contains(&IoDefinition::new(
                StorageKind::Output,
                IoVariable::FragmentOutputDepth,
                0,
                0,
            )) {
                context
                    .module
                    .add_execution_mode(spv_func, ExecutionMode::DepthReplacing, &[]);
            }

            if context.definitions.early_z_force() {
                context
                    .module
                    .add_execution_mode(spv_func, ExecutionMode::EarlyFragmentTests, &[]);
            }

            if context
                .info
                .helper_functions_mask
                .intersects(HelperFunctionsMask::FSI)
                && context.host_capabilities.supports_fragment_shader_interlock
            {
                context.module.add_execution_mode(
                    spv_func,
                    ExecutionMode::PixelInterlockOrderedEXT,
                    &[],
                );
            }
        }
        ShaderStage::Compute => {
            context.module.add_execution_mode(
                spv_func,
                ExecutionMode::LocalSize,
                &[
                    SpvOperand::U32(context.definitions.compute_local_size_x as u32),
                    SpvOperand::U32(context.definitions.compute_local_size_y as u32),
                    SpvOperand::U32(context.definitions.compute_local_size_z as u32),
                ],
            );
        }
        ShaderStage::Vertex => {}
    }

    if context.definitions.transform_feedback_enabled && context.definitions.last_in_vertex_pipeline
    {
        context
            .module
            .add_execution_mode(spv_func, ExecutionMode::Xfb, &[]);
    }
}

fn generate_block(context: &mut CodeGenContext<'_>, main_block: AstNodeId) -> XlateResult<()> {
    context.loop_targets.clear();

    let mut visitor = AstBlockVisitor::new(&context.info.arena, main_block);

    while let Some(event) = visitor.next_event(&context.info.arena) {
        match event {
            AstBlockEvent::BlockEntered(block_id) => {
                let merge_block = context.info.arena.parent(block_id);
                let (block_ty, block_cond) = context
                    .info
                    .arena
                    .block(block_id)
                    .map(|b| (b.ty, b.condition))
                    .ok_or_else(|| {
                        XlateError::Internal(format!("Expected AST block at {block_id:?}."))
                    })?;

                if block_ty == AstBlockType::If {
                    let next_node = context.info.arena.next(block_id);
                    let if_false_block = if context
                        .info
                        .arena
                        .block(next_node)
                        .is_some_and(|b| b.ty == AstBlockType::Else)
                    {
                        next_node
                    } else {
                        merge_block
                    };

                    let condition = context.get(AggregateType::BOOL, block_cond)?;
                    let merge_label = context.get_next_label(merge_block);
                    context
                        .module
                        .selection_merge(merge_label, SelectionControlMask::MASK_NONE);
                    let true_label = context.get_next_label(block_id);
                    let false_label = context.get_next_label(if_false_block);
                    context
                        .module
                        .branch_conditional(condition, true_label, false_label);
                } else if block_ty == AstBlockType::DoWhile {
                    let continue_target = context.module.new_label();
                    let loop_header = context.new_block()?;
                    context
                        .loop_targets
                        .insert(block_id, (loop_header, continue_target));

                    let merge_label = context.get_next_label(merge_block);
                    context.module.loop_merge(
                        merge_label,
                        continue_target,
                        LoopControlMask::MASK_NONE,
                    );
                    let first_label = context.get_first_label(block_id);
                    context.module.branch(first_label);
                }

                context.enter_block(block_id)?;
            }
            AstBlockEvent::BlockLeft(block_id) => {
                let parent = context.info.arena.parent(block_id);
                if parent.is_some() {
                    let (block_ty, block_cond) = context
                        .info
                        .arena
                        .block(block_id)
                        .map(|b| (b.ty, b.condition))
                        .ok_or_else(|| {
                            XlateError::Internal(format!("Expected AST block at {block_id:?}."))
                        })?;

                    if block_ty == AstBlockType::DoWhile {
                        // Loop latch: jump to continue target, evaluate condition, branch back
                        // to the loop header if true or exit to the parent's merge label.
                        let &(loop_target, continue_target) =
                            context.loop_targets.get(&block_id).ok_or_else(|| {
                                XlateError::Internal(format!(
                                    "Missing loop targets for DoWhile block {block_id:?}."
                                ))
                            })?;

                        context.module.branch(continue_target);
                        context.module.add_label(continue_target)?;

                        let condition = context.get(AggregateType::BOOL, block_cond)?;
                        let merge_label = context.get_next_label(parent);
                        context
                            .module
                            .branch_conditional(condition, loop_target, merge_label);
                    } else {
                        // Only branch to the merge block if the last instruction did not already
                        // terminate or transfer control elsewhere.
                        let last_node = context.info.arena.block_last(block_id);
                        let last_is_cf =
                            context.info.arena.operation(last_node).is_some_and(|op| {
                                matches!(
                                    op.inst,
                                    Instruction::DISCARD
                                        | Instruction::LOOP_BREAK
                                        | Instruction::LOOP_CONTINUE
                                        | Instruction::RETURN
                                )
                            });

                        if !last_is_cf {
                            let merge_label = context.get_next_label(parent);
                            context.module.branch(merge_label);
                        }
                    }

                    let next_node = context.info.arena.next(block_id);
                    let has_else =
                        context.info.arena.block(next_node).is_some_and(|b| {
                            matches!(b.ty, AstBlockType::Else | AstBlockType::ElseIf)
                        });

                    // Re-enter the parent block unless an Else / ElseIf sibling immediately follows.
                    if !has_else {
                        context.enter_block(parent)?;
                    }
                }
            }
            AstBlockEvent::Node { node, .. } => match context.info.arena.kind(node) {
                Some(AstNodeKind::Assignment(assign)) => {
                    let dest_id = assign.destination;
                    let src_id = assign.source;
                    let dest_op =
                        context
                            .info
                            .arena
                            .operand(dest_id)
                            .cloned()
                            .ok_or_else(|| {
                                XlateError::Internal(format!(
                                    "Assignment destination {dest_id:?} is not an operand."
                                ))
                            })?;

                    match dest_op.ty {
                        OperandType::LocalVariable => {
                            let source = context.get(dest_op.var_type, src_id)?;
                            let ptr = context.get_local_pointer(dest_id)?;
                            context.module.store(ptr, source, None, &[]);
                        }
                        OperandType::Argument => {
                            let source = context.get(dest_op.var_type, src_id)?;
                            let ptr = context.get_argument_pointer(dest_op.value)?;
                            context.module.store(ptr, source, None, &[]);
                        }
                        other => {
                            return Err(XlateError::Internal(format!(
                                "Unsupported assignment destination operand type \"{other:?}\"."
                            )));
                        }
                    }
                }
                Some(AstNodeKind::Operation(_)) => {
                    inst::generate(context, node)?;
                }
                _ => {}
            },
        }
    }

    Ok(())
}

#[cfg(test)]
#[path = "gen_tests.rs"]
mod tests;
