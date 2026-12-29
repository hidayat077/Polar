// SPDX-License-Identifier: MIT
//! Minimal SPIR-V code generator and `res.json` metadata serializer for WU-7.3.4.
//!
//! Emits valid Vulkan 1.3 / SPIR-V 1.3 modules for straight-line shaders (used by the
//! Early Vertical Slice Gate) and constructs the exact `res.json` schema produced by
//! `dm/gfx/tools/dmsh_xlate/Program.cs`.

use std::collections::BTreeMap;

use polar_xlate_ir::{
    Instruction, IoVariable, IrArena, IrNodeKind, OperandId, OperandType, ShaderStage, StorageKind,
    XlateError, XlateJob, XlateResult,
};
use polar_xlate_opt::TranslatedIr;
use serde_json::{json, Map, Value};

use crate::structuring::make_straight_line_program;
use crate::writer::{
    built_in, cap, decoration, exec_mode, exec_model, glsl_std450, model, op, storage_class,
    SpvWriter,
};
use crate::XlateOutput;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValType {
    F32,
    S32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SpvVal {
    id: u32,
    ty: ValType,
}

/// Emit a SPIR-V 1.3 module + matching `res.json` metadata for a straight-line [`TranslatedIr`].
pub fn generate_vertical_slice(
    translated: &TranslatedIr,
    job: &XlateJob,
    notes: Vec<String>,
    shared_spill: Option<(i32, i32)>,
    fetch1d: &[i32],
    geometry_stride: i32,
) -> XlateResult<XlateOutput> {
    let structured = make_straight_line_program(translated)?;
    if structured.functions.len() != 1 {
        return Err(XlateError::UnimplementedStage(format!(
            "multi-function SPIR-V emission ({} functions) requires WU-7.8",
            structured.functions.len()
        )));
    }

    let mut w = SpvWriter::default();
    w.add_capability(cap::SHADER);
    let glsl_ext = w.add_ext_inst_import("GLSL.std.450");
    w.set_memory_model(model::ADDRESSING_LOGICAL, model::MEMORY_GLSL450);

    let stage = translated.definitions.stage;
    let model_id = match stage {
        ShaderStage::Vertex => exec_model::VERTEX,
        ShaderStage::TessellationControl => exec_model::TESSELLATION_CONTROL,
        ShaderStage::TessellationEvaluation => exec_model::TESSELLATION_EVALUATION,
        ShaderStage::Geometry => exec_model::GEOMETRY,
        ShaderStage::Fragment => exec_model::FRAGMENT,
        ShaderStage::Compute => exec_model::GL_COMPUTE,
    };

    let ty_void = w.type_void();
    let ty_f32 = w.type_float(32);
    let ty_s32 = w.type_int(32, 1);
    let ty_vec4_f32 = w.type_vector(ty_f32, 4);
    let ty_ptr_out_f32 = w.type_pointer(storage_class::OUTPUT, ty_f32);
    let ty_ptr_out_vec4 = w.type_pointer(storage_class::OUTPUT, ty_vec4_f32);
    let ty_main_fn = w.type_function(ty_void, &[]);

    let mut interface_vars: Vec<u32> = Vec::new();
    let mut frag_color_vars: BTreeMap<i32, u32> = BTreeMap::new();
    let mut frag_depth_var: Option<u32> = None;
    let mut pos_var: Option<u32> = None;
    let mut point_size_var: Option<u32> = None;

    // Pre-scan output variables referenced by the straight-line block so declarations stay deterministic.
    let main_blocks = &structured.functions[0].blocks;
    for block in main_blocks {
        for &node_id in &block.ops {
            let Some(op_data) = translated.arena.op(node_id) else {
                continue;
            };
            if op_data.inst == Instruction::STORE && op_data.storage_kind == StorageKind::Output {
                let io_var = op_data
                    .sources
                    .first()
                    .and_then(|&s| translated.arena.operand(s))
                    .map(|o| o.value);
                if io_var == Some(IoVariable::FragmentOutputColor as i32) {
                    if let Some(rt) = op_data
                        .sources
                        .get(1)
                        .and_then(|&s| translated.arena.operand(s))
                        .map(|o| o.value)
                    {
                        frag_color_vars.entry(rt).or_insert_with(|| {
                            let v = w.global_variable(ty_ptr_out_vec4, storage_class::OUTPUT);
                            w.add_name(v, &format!("out_color{rt}"));
                            w.add_decorate(v, decoration::LOCATION, &[rt as u32]);
                            interface_vars.push(v);
                            v
                        });
                    }
                } else if io_var == Some(IoVariable::FragmentOutputDepth as i32)
                    && frag_depth_var.is_none()
                {
                    let v = w.global_variable(ty_ptr_out_f32, storage_class::OUTPUT);
                    w.add_name(v, "gl_FragDepth");
                    w.add_decorate(v, decoration::BUILT_IN, &[built_in::FRAG_DEPTH]);
                    interface_vars.push(v);
                    frag_depth_var = Some(v);
                } else if io_var == Some(IoVariable::Position as i32) && pos_var.is_none() {
                    let v = w.global_variable(ty_ptr_out_vec4, storage_class::OUTPUT);
                    w.add_name(v, "gl_Position");
                    w.add_decorate(v, decoration::BUILT_IN, &[built_in::POSITION]);
                    interface_vars.push(v);
                    pos_var = Some(v);
                } else if io_var == Some(IoVariable::PointSize as i32) && point_size_var.is_none() {
                    let v = w.global_variable(ty_ptr_out_f32, storage_class::OUTPUT);
                    w.add_name(v, "gl_PointSize");
                    w.add_decorate(v, decoration::BUILT_IN, &[built_in::POINT_SIZE]);
                    interface_vars.push(v);
                    point_size_var = Some(v);
                }
            }
        }
    }

    let main_fn_id = w.begin_function(ty_void, ty_main_fn);
    w.add_name(main_fn_id, "main");
    w.add_entry_point(model_id, main_fn_id, "main", &interface_vars);

    if stage == ShaderStage::Fragment {
        w.add_execution_mode(main_fn_id, exec_mode::ORIGIN_UPPER_LEFT, &[]);
    } else if stage == ShaderStage::Compute {
        w.add_execution_mode(
            main_fn_id,
            exec_mode::LOCAL_SIZE,
            &[
                translated.definitions.compute_local_size_x.max(1) as u32,
                translated.definitions.compute_local_size_y.max(1) as u32,
                translated.definitions.compute_local_size_z.max(1) as u32,
            ],
        );
    }

    let _entry_label = w.emit_label();

    let mut ssa_values: BTreeMap<OperandId, SpvVal> = BTreeMap::new();
    let mut emitted_return = false;

    for block in main_blocks {
        for &node_id in &block.ops {
            let Some(slot) = translated.arena.node_slot(node_id) else {
                continue;
            };
            let IrNodeKind::Operation(op_data) = &slot.kind else {
                continue;
            };

            let inst = op_data.inst;
            if inst == Instruction::MARK_LABEL || inst == Instruction::COMMENT {
                continue;
            }

            if inst == Instruction::COPY {
                let src = op_data.sources.first().copied().unwrap_or(OperandId::NONE);
                let val =
                    resolve_operand(&translated.arena, &ssa_values, &mut w, src, ValType::F32)?;
                let dest = op_data.dest();
                if dest.is_some() {
                    ssa_values.insert(dest, val);
                }
                continue;
            }

            if inst == (Instruction::FP32 | Instruction::ADD) {
                let a = resolve_operand(
                    &translated.arena,
                    &ssa_values,
                    &mut w,
                    op_data.sources.first().copied().unwrap_or(OperandId::NONE),
                    ValType::F32,
                )?;
                let b = resolve_operand(
                    &translated.arena,
                    &ssa_values,
                    &mut w,
                    op_data.sources.get(1).copied().unwrap_or(OperandId::NONE),
                    ValType::F32,
                )?;
                let a_id = ensure_type(&mut w, a, ValType::F32, ty_f32, ty_s32);
                let b_id = ensure_type(&mut w, b, ValType::F32, ty_f32, ty_s32);
                let res_id = w.alloc_id();
                w.emit_fn_inst(op::F_ADD, &[ty_f32, res_id, a_id, b_id]);
                ssa_values.insert(
                    op_data.dest(),
                    SpvVal {
                        id: res_id,
                        ty: ValType::F32,
                    },
                );
                continue;
            }

            if inst == (Instruction::FP32 | Instruction::ABSOLUTE) {
                let a = resolve_operand(
                    &translated.arena,
                    &ssa_values,
                    &mut w,
                    op_data.sources.first().copied().unwrap_or(OperandId::NONE),
                    ValType::F32,
                )?;
                let a_id = ensure_type(&mut w, a, ValType::F32, ty_f32, ty_s32);
                let res_id = w.alloc_id();
                w.emit_fn_inst(
                    op::EXT_INST,
                    &[ty_f32, res_id, glsl_ext, glsl_std450::F_ABS, a_id],
                );
                ssa_values.insert(
                    op_data.dest(),
                    SpvVal {
                        id: res_id,
                        ty: ValType::F32,
                    },
                );
                continue;
            }

            if inst == (Instruction::FP32 | Instruction::NEGATE) {
                let a = resolve_operand(
                    &translated.arena,
                    &ssa_values,
                    &mut w,
                    op_data.sources.first().copied().unwrap_or(OperandId::NONE),
                    ValType::F32,
                )?;
                let a_id = ensure_type(&mut w, a, ValType::F32, ty_f32, ty_s32);
                let res_id = w.alloc_id();
                w.emit_fn_inst(op::F_NEGATE, &[ty_f32, res_id, a_id]);
                ssa_values.insert(
                    op_data.dest(),
                    SpvVal {
                        id: res_id,
                        ty: ValType::F32,
                    },
                );
                continue;
            }

            if inst == (Instruction::FP32 | Instruction::CLAMP) {
                let a = resolve_operand(
                    &translated.arena,
                    &ssa_values,
                    &mut w,
                    op_data.sources.first().copied().unwrap_or(OperandId::NONE),
                    ValType::F32,
                )?;
                let lo = resolve_operand(
                    &translated.arena,
                    &ssa_values,
                    &mut w,
                    op_data.sources.get(1).copied().unwrap_or(OperandId::NONE),
                    ValType::F32,
                )?;
                let hi = resolve_operand(
                    &translated.arena,
                    &ssa_values,
                    &mut w,
                    op_data.sources.get(2).copied().unwrap_or(OperandId::NONE),
                    ValType::F32,
                )?;
                let a_id = ensure_type(&mut w, a, ValType::F32, ty_f32, ty_s32);
                let lo_id = ensure_type(&mut w, lo, ValType::F32, ty_f32, ty_s32);
                let hi_id = ensure_type(&mut w, hi, ValType::F32, ty_f32, ty_s32);
                let res_id = w.alloc_id();
                w.emit_fn_inst(
                    op::EXT_INST,
                    &[
                        ty_f32,
                        res_id,
                        glsl_ext,
                        glsl_std450::F_CLAMP,
                        a_id,
                        lo_id,
                        hi_id,
                    ],
                );
                ssa_values.insert(
                    op_data.dest(),
                    SpvVal {
                        id: res_id,
                        ty: ValType::F32,
                    },
                );
                continue;
            }

            if inst == Instruction::ADD {
                let a = resolve_operand(
                    &translated.arena,
                    &ssa_values,
                    &mut w,
                    op_data.sources.first().copied().unwrap_or(OperandId::NONE),
                    ValType::S32,
                )?;
                let b = resolve_operand(
                    &translated.arena,
                    &ssa_values,
                    &mut w,
                    op_data.sources.get(1).copied().unwrap_or(OperandId::NONE),
                    ValType::S32,
                )?;
                let a_id = ensure_type(&mut w, a, ValType::S32, ty_f32, ty_s32);
                let b_id = ensure_type(&mut w, b, ValType::S32, ty_f32, ty_s32);
                let res_id = w.alloc_id();
                w.emit_fn_inst(op::I_ADD, &[ty_s32, res_id, a_id, b_id]);
                ssa_values.insert(
                    op_data.dest(),
                    SpvVal {
                        id: res_id,
                        ty: ValType::S32,
                    },
                );
                continue;
            }

            if inst == Instruction::STORE && op_data.storage_kind == StorageKind::Output {
                let io_var = op_data
                    .sources
                    .first()
                    .and_then(|&s| translated.arena.operand(s))
                    .map(|o| o.value);

                if io_var == Some(IoVariable::FragmentOutputColor as i32) {
                    let rt = op_data
                        .sources
                        .get(1)
                        .and_then(|&s| translated.arena.operand(s))
                        .map_or(0, |o| o.value);
                    let comp = op_data
                        .sources
                        .get(2)
                        .and_then(|&s| translated.arena.operand(s))
                        .map_or(0, |o| o.value);
                    let val_op = op_data.sources.get(3).copied().unwrap_or(OperandId::NONE);
                    let val = resolve_operand(
                        &translated.arena,
                        &ssa_values,
                        &mut w,
                        val_op,
                        ValType::F32,
                    )?;
                    let val_id = ensure_type(&mut w, val, ValType::F32, ty_f32, ty_s32);
                    if let Some(&var_id) = frag_color_vars.get(&rt) {
                        let c_comp = w.constant_s32(comp);
                        let elem_ptr = w.alloc_id();
                        w.emit_fn_inst(
                            op::ACCESS_CHAIN,
                            &[ty_ptr_out_f32, elem_ptr, var_id, c_comp],
                        );
                        w.emit_fn_inst(op::STORE, &[elem_ptr, val_id]);
                    }
                    continue;
                } else if io_var == Some(IoVariable::FragmentOutputDepth as i32) {
                    let val_op = op_data.sources.get(1).copied().unwrap_or(OperandId::NONE);
                    let val = resolve_operand(
                        &translated.arena,
                        &ssa_values,
                        &mut w,
                        val_op,
                        ValType::F32,
                    )?;
                    let val_id = ensure_type(&mut w, val, ValType::F32, ty_f32, ty_s32);
                    if let Some(var_id) = frag_depth_var {
                        w.emit_fn_inst(op::STORE, &[var_id, val_id]);
                    }
                    continue;
                } else if io_var == Some(IoVariable::Position as i32) {
                    let comp = op_data
                        .sources
                        .get(1)
                        .and_then(|&s| translated.arena.operand(s))
                        .map_or(0, |o| o.value);
                    let val_op = op_data.sources.get(2).copied().unwrap_or(OperandId::NONE);
                    let val = resolve_operand(
                        &translated.arena,
                        &ssa_values,
                        &mut w,
                        val_op,
                        ValType::F32,
                    )?;
                    let val_id = ensure_type(&mut w, val, ValType::F32, ty_f32, ty_s32);
                    if let Some(var_id) = pos_var {
                        let c_comp = w.constant_s32(comp);
                        let elem_ptr = w.alloc_id();
                        w.emit_fn_inst(
                            op::ACCESS_CHAIN,
                            &[ty_ptr_out_f32, elem_ptr, var_id, c_comp],
                        );
                        w.emit_fn_inst(op::STORE, &[elem_ptr, val_id]);
                    }
                    continue;
                } else if io_var == Some(IoVariable::PointSize as i32) {
                    let val_op = op_data.sources.get(1).copied().unwrap_or(OperandId::NONE);
                    let val = resolve_operand(
                        &translated.arena,
                        &ssa_values,
                        &mut w,
                        val_op,
                        ValType::F32,
                    )?;
                    let val_id = ensure_type(&mut w, val, ValType::F32, ty_f32, ty_s32);
                    if let Some(var_id) = point_size_var {
                        w.emit_fn_inst(op::STORE, &[var_id, val_id]);
                    }
                    continue;
                }
            }

            if inst == Instruction::RETURN {
                w.emit_return();
                emitted_return = true;
                break;
            }

            return Err(XlateError::UnimplementedStage(format!(
                "SPIR-V codegen for {inst:?} ({:?}) requires WU-7.8",
                op_data.storage_kind
            )));
        }
    }

    if !emitted_return {
        w.emit_return();
    }
    w.end_function();

    let spirv_words = w.finish();
    let res_json = build_res_json(
        translated,
        job,
        &notes,
        shared_spill,
        fetch1d,
        geometry_stride,
    );

    Ok(XlateOutput {
        spirv_words,
        reader_spirv_words: None,
        notes,
        res_json,
    })
}

fn resolve_operand(
    arena: &IrArena,
    ssa_values: &BTreeMap<OperandId, SpvVal>,
    w: &mut SpvWriter,
    op_id: OperandId,
    preferred: ValType,
) -> XlateResult<SpvVal> {
    if let Some(&val) = ssa_values.get(&op_id) {
        return Ok(val);
    }

    let operand = arena.operand(op_id).ok_or_else(|| {
        XlateError::Internal("unresolved operand in vertical-slice SPIR-V codegen".to_owned())
    })?;

    match operand.ty {
        OperandType::Constant => {
            let id = match preferred {
                ValType::F32 => w.constant_f32_bits(operand.value as u32),
                ValType::S32 => w.constant_s32(operand.value),
            };
            Ok(SpvVal { id, ty: preferred })
        }
        OperandType::Undefined => {
            let id = match preferred {
                ValType::F32 => w.constant_f32(0.0),
                ValType::S32 => w.constant_s32(0),
            };
            Ok(SpvVal { id, ty: preferred })
        }
        other => Err(XlateError::UnimplementedStage(format!(
            "operand kind {other:?} in vertical-slice SPIR-V codegen requires WU-7.8"
        ))),
    }
}

fn ensure_type(w: &mut SpvWriter, val: SpvVal, want: ValType, ty_f32: u32, ty_s32: u32) -> u32 {
    if val.ty == want {
        return val.id;
    }
    let target_ty = match want {
        ValType::F32 => ty_f32,
        ValType::S32 => ty_s32,
    };
    let cast_id = w.alloc_id();
    w.emit_fn_inst(op::BITCAST, &[target_ty, cast_id, val.id]);
    cast_id
}

/// Build the exact `<key>.res.json` payload emitted by `dm/gfx/tools/dmsh_xlate/Program.cs`.
pub fn build_res_json(
    translated: &TranslatedIr,
    job: &XlateJob,
    notes: &[String],
    shared_spill: Option<(i32, i32)>,
    fetch1d: &[i32],
    geometry_stride: i32,
) -> Value {
    let info = &translated.program_info;
    let mut res = Map::new();
    res.insert("key".to_owned(), Value::String(job.key.clone()));
    res.insert("stage".to_owned(), Value::String(job.stage.clone()));
    res.insert(
        "notes".to_owned(),
        Value::Array(notes.iter().cloned().map(Value::String).collect()),
    );

    let cbufs: Vec<Value> = info
        .cbuffers
        .iter()
        .map(|b| {
            json!({
                "binding": b.binding,
                "slot": b.slot,
                "fixed": b.fixed_size,
            })
        })
        .collect();
    res.insert("cbufs".to_owned(), Value::Array(cbufs));

    let sbufs: Vec<Value> = info
        .sbuffers
        .iter()
        .map(|b| {
            json!({
                "binding": b.binding,
                "slot": b.slot,
                "cb_slot": b.sb_cb_slot,
                "cb_offset": b.sb_cb_offset,
                "flags": b.flags.bits(),
            })
        })
        .collect();
    res.insert("sbufs".to_owned(), Value::Array(sbufs));

    let encode_tex = |list: &[polar_xlate_ir::TextureDescriptor]| -> Value {
        Value::Array(
            list.iter()
                .map(|t| {
                    let mut o = Map::new();
                    o.insert("binding".to_owned(), json!(t.binding));
                    o.insert("type".to_owned(), json!(t.ty.bits()));
                    o.insert("format".to_owned(), json!(format!("{:?}", t.format)));
                    o.insert("cbuf_slot".to_owned(), json!(t.cbuf_slot));
                    o.insert("handle".to_owned(), json!(t.handle_index));
                    o.insert("array".to_owned(), json!(t.array_length));
                    o.insert("separate".to_owned(), json!(t.separate));
                    o.insert("flags".to_owned(), json!(t.flags.bits()));
                    if t.buffer_bias >= 0 {
                        o.insert("tbx".to_owned(), json!(t.buffer_bias));
                    }
                    Value::Object(o)
                })
                .collect(),
        )
    };

    res.insert("textures".to_owned(), encode_tex(&info.textures));
    res.insert("images".to_owned(), encode_tex(&info.images));
    res.insert("geometry_stride".to_owned(), json!(geometry_stride));
    res.insert("uses_frag_coord".to_owned(), json!(info.uses_frag_coord));
    res.insert("frag_out_map".to_owned(), json!(info.fragment_output_map));

    if job.stage == "ms" {
        if let Some(mesh) = translated.resource_manager.properties.mesh.as_ref() {
            res.insert(
                "mesh".to_owned(),
                json!({
                    "max_vertices": mesh.max_vertices,
                    "max_primitives": mesh.max_primitives,
                    "vertex_locations": mesh.vertex_locations(),
                    "primitive_locations": mesh.primitive_locations(),
                }),
            );
        }
    }

    if let Some((slice_bytes, wg_bytes)) = shared_spill {
        res.insert(
            "shared_spill".to_owned(),
            json!({
                "bytes": slice_bytes,
                "workgroup": wg_bytes,
            }),
        );
    }

    if !fetch1d.is_empty() {
        res.insert("fetch1d".to_owned(), json!(fetch1d));
    }

    Value::Object(res)
}
