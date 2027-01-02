// SPDX-FileCopyrightText: Copyright 2026 Eden Emulator Project (Eglantine's lower_to_maxwell.h)
// SPDX-FileCopyrightText: Copyright 2026 azmasm (switch2mac's 0x923 / 0x927 lowering)
// SPDX-FileCopyrightText: Copyright 2026 seedds (Ryujinx InstEmitAmpereMesh.cs port)
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Ampere (NVN2, Switch 2) task / mesh stage memory: opcodes 0x923 (load from stage memory) and
// 0x927 (store into the stage's output memory), ported 1:1 from
// `Ryujinx.Graphics.Shader/Instructions/InstEmitAmpereMesh.cs`.
//
// The decoding of these two opcodes (which instruction word selects which memory, the operand
// fields, the access widths, and the refused forms) derives from switch2mac (azmasm) and
// Eglantine (djihads80/eglantine), both GPL-3.0-or-later; this crate is therefore isolated
// under GPL-3.0-or-later and opt-in via the `ampere-mesh-gpl` Cargo feature on `polar-xlate`.
//
// This program is free software: you can redistribute it and/or modify it under the terms of
// the GNU General Public License as published by the Free Software Foundation, either version 3
// of the License, or (at your option) any later version. This program is distributed in the
// hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for
// more details.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

use polar_xlate_decoders::{AmpereOp, InstOp, ShaderArchitecture};
use polar_xlate_emit::ampere::{a_fail, a_set, mem::emit_isberd};
use polar_xlate_emit::{AmpereMeshDispatch, EmitterContext};
use polar_xlate_ir::{
    register_consts, IoVariable, RegisterType, ShaderStage, StorageKind, XlateResult,
};

/// NVN2 Ampere stage memory load opcode (`ISBERD` outside task/mesh programs).
pub const A_STAGE_LOAD: u16 = 0x923;
/// NVN2 Ampere stage output memory store opcode.
pub const A_STAGE_STORE: u16 = 0x927;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AStageWindow {
    None,
    Header,
    TaskMemoryRead,
    TaskMemoryReadBack,
    TaskMemoryWrite,
    VertexPlanes,
    PrimitiveIndices,
    PrimitiveHeader,
}

/// GPL-3.0-or-later dispatcher for NVN2 Ampere task/mesh stage-memory instructions
/// (`0x923` / `0x927`, ported 1:1 from `InstEmitAmpereMesh.cs`).
#[derive(Debug, Default, Clone, Copy)]
pub struct AmpereMeshEmitter;

impl AmpereMeshEmitter {
    /// Target architecture handled by this crate.
    pub const ARCHITECTURE: ShaderArchitecture = ShaderArchitecture::AmpereSm86;

    /// Construct a new dispatcher instance.
    #[inline]
    pub const fn new() -> Self {
        Self
    }
}

impl AmpereMeshDispatch for AmpereMeshEmitter {
    #[inline]
    fn handles_opcode(&self, opcode: u16) -> bool {
        matches!(opcode, A_STAGE_LOAD | A_STAGE_STORE)
    }

    fn emit_stage_memory(&self, context: &mut EmitterContext<'_>, op: InstOp) -> XlateResult<()> {
        context.curr_op = Some(op);
        emit_stage_memory_inner(context)
    }
}

/// Emit IR for an Ampere NVN2 task/mesh stage memory load (`0x923`) or store (`0x927`)
/// (`AStageMemory` in `InstEmitAmpereMesh.cs`).
pub fn emit_stage_memory_inner(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let x = AmpereOp::new(context.raw_opcode(), context.raw_opcode_hi());
    let load = x.opcode() == i32::from(A_STAGE_LOAD);

    let is_compute = context
        .env()
        .is_some_and(|e| e.stage() == ShaderStage::Compute);
    let mesh_snapshot = if is_compute {
        context
            .resource_manager()
            .and_then(|rm| rm.properties.mesh.as_ref())
            .map(|m| {
                (
                    m.is_task,
                    m.payload_words,
                    m.primitive_words,
                    m.payload_memory_id,
                    m.plane_memory_id,
                    m.primitive_memory_id,
                )
            })
    } else {
        None
    };

    let Some((
        is_task,
        payload_words,
        primitive_words,
        payload_memory_id,
        plane_memory_id,
        primitive_memory_id,
    )) = mesh_snapshot
    else {
        if load {
            return emit_isberd(context);
        }

        return Err(a_fail(
            context,
            "stage memory store outside a task / mesh program (job stage ts / ms)",
        ));
    };

    let mode = x.bits(64, 96);
    let offset = x.bits(40, 64);

    let window = if load {
        match mode {
            0x7800 => AStageWindow::Header,
            0x3800 => AStageWindow::TaskMemoryRead,
            0xb800 => AStageWindow::TaskMemoryReadBack,
            _ => AStageWindow::None,
        }
    } else {
        match mode {
            0xb800 => AStageWindow::TaskMemoryWrite,
            0xf800 => AStageWindow::VertexPlanes,
            0x8000 => AStageWindow::PrimitiveIndices,
            0x8800 => AStageWindow::PrimitiveHeader,
            _ => AStageWindow::None,
        }
    };

    if window == AStageWindow::None {
        return Err(a_fail(
            context,
            &format!("stage memory mode 0x{:x}", mode as u32),
        ));
    }

    if offset >= 0x10_0000 || x.bits(96, 105) != 0 || if load { x.rb() != 0 } else { x.rd() != 0 } {
        return Err(a_fail(context, "stage memory form"));
    }

    let task_window = matches!(
        window,
        AStageWindow::TaskMemoryWrite | AStageWindow::TaskMemoryReadBack
    );
    let mesh_window = matches!(
        window,
        AStageWindow::TaskMemoryRead
            | AStageWindow::VertexPlanes
            | AStageWindow::PrimitiveIndices
            | AStageWindow::PrimitiveHeader
    );

    if (task_window && !is_task) || (mesh_window && is_task) {
        return Err(a_fail(
            context,
            &format!(
                "stage memory mode 0x{:x} in a {} program",
                mode as u32,
                if is_task { "task" } else { "mesh" }
            ),
        ));
    }

    let address = if x.ra() == register_consts::REGISTER_ZERO_INDEX {
        context.const_i32(offset)
    } else {
        let ra = context.register_parts(x.ra(), RegisterType::Gpr);
        let c_off = context.const_i32(offset);
        context.iadd(ra, c_off)
    };

    match window {
        AStageWindow::Header => {
            if x.ra() != register_consts::REGISTER_ZERO_INDEX || offset != 0 {
                return Err(a_fail(context, "stage header word other than [RZ + 0]"));
            }

            if x.rd() != register_consts::REGISTER_ZERO_INDEX {
                let c0 = context.const_i32(0);
                let cta_x = context.load_io_elem(StorageKind::Input, IoVariable::CtaId, None, c0);
                a_set(context, x, cta_x, false);
            }
            return Ok(());
        }
        AStageWindow::TaskMemoryRead => {
            if x.rd() != register_consts::REGISTER_ZERO_INDEX {
                let c0 = context.const_i32(0);
                let index = context.load_io_elem(StorageKind::Input, IoVariable::CtaId, None, c0);

                if x.ra() == register_consts::REGISTER_ZERO_INDEX && offset < 4 {
                    a_set(context, x, index, false);
                    return Ok(());
                }

                // Lazily declare the task payload shared memory only when a mesh program reads it.
                let mem_id = if let Some(rm) = context.resource_manager_mut() {
                    if let Some(mut mesh) = rm.properties.mesh.take() {
                        mesh.declare_payload(&mut rm.properties);
                        let id = mesh.payload_memory_id;
                        rm.properties.mesh = Some(mesh);
                        id
                    } else {
                        payload_memory_id
                    }
                } else {
                    payload_memory_id
                };

                let cmask = context.const_i32(payload_words * 4 - 1);
                let masked = context.bitwise_and(address, cmask);
                let c2 = context.const_i32(2);
                let word = context.shift_right_u32(masked, c2);
                let loaded = context.load_binding_1(StorageKind::SharedMemory, mem_id, word);
                let result = if x.ra() == register_consts::REGISTER_ZERO_INDEX {
                    loaded
                } else {
                    let cz = context.const_i32(0);
                    let is_word0 = context.icompare_equal(word, cz);
                    context.conditional_select(is_word0, index, loaded)
                };
                a_set(context, x, result, false);
            }
            return Ok(());
        }
        AStageWindow::TaskMemoryReadBack => {
            if x.rd() != register_consts::REGISTER_ZERO_INDEX {
                let cmask = context.const_i32(payload_words * 4 - 1);
                let masked = context.bitwise_and(address, cmask);
                let c2 = context.const_i32(2);
                let word = context.shift_right_u32(masked, c2);
                let loaded =
                    context.load_binding_1(StorageKind::SharedMemory, payload_memory_id, word);
                a_set(context, x, loaded, false);
            }
            return Ok(());
        }
        _ => {}
    }

    let value = if x.rb() == register_consts::REGISTER_ZERO_INDEX {
        context.const_i32(0)
    } else {
        context.register_parts(x.rb(), RegisterType::Gpr)
    };

    match window {
        AStageWindow::TaskMemoryWrite => {
            let cmask = context.const_i32(payload_words * 4 - 1);
            let masked = context.bitwise_and(address, cmask);
            let c2 = context.const_i32(2);
            let word = context.shift_right_u32(masked, c2);
            context.store_binding_1(StorageKind::SharedMemory, payload_memory_id, word, value);
        }
        AStageWindow::VertexPlanes => {
            let c2 = context.const_i32(2);
            let word = context.shift_right_u32(address, c2);
            context.store_binding_1(StorageKind::SharedMemory, plane_memory_id, word, value);
        }
        AStageWindow::PrimitiveIndices | AStageWindow::PrimitiveHeader => {
            let cmask = context.const_i32(primitive_words - 1);
            let idx = context.bitwise_and(address, cmask);
            let cff = context.const_i32(0xff);
            let byte = context.bitwise_and(value, cff);
            context.store_binding_1(StorageKind::SharedMemory, primitive_memory_id, idx, byte);
        }
        AStageWindow::None
        | AStageWindow::Header
        | AStageWindow::TaskMemoryRead
        | AStageWindow::TaskMemoryReadBack => {}
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use polar_xlate_decoders::{AmpereTable, DecodedFunction, DecodedProgram};
    use polar_xlate_emit::{emit_ampere_with_mesh, EmitEnv, ResourceManager, ShaderDefinitions};
    use polar_xlate_ir::{
        AttributeUsage, FeatureFlags, GpuAccessor, GpuGraphicsState, Instruction, IrArena,
        MeshShaderInfo, OperandType, OutputTopology, SetBindingPair, ShaderLogger, TargetApi,
        TargetLanguage, TranslationFlags, TranslationOptions, XlateError,
    };

    const RZ: u64 = 255;
    const CTL: u64 = (1u64 << 41) | (7u64 << 46) | (7u64 << 49);
    const HEADER: u64 = 0x7800;
    const TASK_READ: u64 = 0x3800;
    const TASK_WRITE: u64 = 0xb800;
    const PLANES: u64 = 0xf800;
    const INDICES: u64 = 0x8000;
    const COUNTS: u64 = 0x8800;

    /// Build a 128-bit Ampere stage-memory instruction matching `test_dmsh_ampere_mesh.py::stage`.
    fn stage_op(op: u16, mode: u64, rd: u64, ra: u64, rb: u64, imm: u64) -> InstOp {
        let lo = u64::from(op) | 0x7000 | (rd << 16) | (ra << 24) | (rb << 32) | (imm << 40);
        let hi = mode | CTL;
        AmpereTable::get_op(0, lo, hi)
    }

    #[derive(Default)]
    struct MockGpu;

    impl ShaderLogger for MockGpu {
        fn log(&mut self, _message: &str) {}
    }

    impl GpuAccessor for MockGpu {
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
            Err(e) => panic!("failed to create program: {e}"),
        }
    }

    fn run_stage_ops(
        stage: ShaderStage,
        mesh_cfg: Option<(bool, &[i32], i32)>,
        insts: &[InstOp],
    ) -> Result<(IrArena, Vec<polar_xlate_ir::NodeId>, ResourceManager), XlateError> {
        let mut gpu = MockGpu;
        let defs = if stage == ShaderStage::Compute {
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
        };
        let mut rm = ResourceManager::new(stage, None);
        if let Some((is_task, layout, prim_verts)) = mesh_cfg {
            let mut info = MeshShaderInfo::new(is_task, layout, prim_verts)?;
            info.declare(&mut rm.properties);
            rm.properties.mesh = Some(info);
        }
        let attr = AttributeUsage::default();
        let prog = empty_program();
        let options = TranslationOptions::new(
            TargetLanguage::Spirv,
            TargetApi::Vulkan,
            TranslationFlags::AMPERE | TranslationFlags::COMPUTE,
        );
        let mut arena = IrArena::new();
        let env = EmitEnv {
            gpu_accessor: &mut gpu,
            definitions: &defs,
            options: &options,
            attribute_usage: &attr,
            uses_direct_cbe: false,
            uses_viewport_mask: false,
        };
        let emitter = AmpereMeshEmitter::new();
        let mut ctx = EmitterContext::new(&mut arena, env, &mut rm, &prog, false, false);
        let start = ctx.operations_count();
        for &op in insts {
            emit_ampere_with_mesh(&mut ctx, op, Some(&emitter))?;
        }
        let ops = ctx.into_operations().split_off(start);
        Ok((arena, ops, rm))
    }

    #[test]
    fn mesh_emitter_handles_0x923_and_0x927_only() {
        let emitter = AmpereMeshEmitter::new();
        assert_eq!(
            AmpereMeshEmitter::ARCHITECTURE,
            ShaderArchitecture::AmpereSm86
        );
        assert!(emitter.handles_opcode(0x923));
        assert!(emitter.handles_opcode(0x927));
        assert!(!emitter.handles_opcode(0x94d));
        assert!(!emitter.handles_opcode(0x000));
    }

    #[test]
    fn test_dmsh_ampere_mesh_task_header_write_and_readback() {
        let ops_in = [
            stage_op(A_STAGE_LOAD, HEADER, 0, RZ, 0, 0),
            stage_op(A_STAGE_STORE, TASK_WRITE, 0, RZ, 0, 0x10),
            stage_op(A_STAGE_STORE, TASK_WRITE, 0, RZ, 0, 4),
            stage_op(A_STAGE_LOAD, TASK_WRITE, 1, RZ, 0, 0x10), // TaskMemoryReadBack
        ];
        let (arena, ops, rm) =
            match run_stage_ops(ShaderStage::Compute, Some((true, &[0, 0, 64], 3)), &ops_in) {
                Ok(r) => r,
                Err(e) => panic!("task program failed: {e}"),
            };

        let Some(mesh) = rm.properties.mesh.as_ref() else {
            panic!("expected MeshShaderInfo");
        };
        assert!(mesh.payload_memory_id >= 0);

        let cta_loads = ops
            .iter()
            .filter(|&&n| {
                arena.op(n).is_some_and(|op| {
                    op.inst == Instruction::LOAD
                        && op.storage_kind == StorageKind::Input
                        && op
                            .sources
                            .first()
                            .and_then(|&s| arena.operand(s))
                            .is_some_and(|o| {
                                o.ty == OperandType::Constant && o.value == IoVariable::CtaId as i32
                            })
                })
            })
            .count();
        assert_eq!(cta_loads, 1);

        let payload_stores = ops
            .iter()
            .filter(|&&n| {
                arena.op(n).is_some_and(|op| {
                    op.inst == Instruction::STORE && op.storage_kind == StorageKind::SharedMemory
                })
            })
            .count();
        assert_eq!(payload_stores, 2);

        let payload_reads = ops
            .iter()
            .filter(|&&n| {
                arena.op(n).is_some_and(|op| {
                    op.inst == Instruction::LOAD && op.storage_kind == StorageKind::SharedMemory
                })
            })
            .count();
        assert_eq!(payload_reads, 1);
    }

    #[test]
    fn test_dmsh_ampere_mesh_lazy_payload_and_planes_indices_counts() {
        let layout = [64, 32, 64, 0, 1, 2, 3, 4, 5, -1, 8, -3, 9, -2, 3];

        // 1) Mesh WITHOUT payload read (reads only HEADER, writes PLANES & COUNTS): payload NOT declared!
        let no_payload_ops = [
            stage_op(A_STAGE_LOAD, HEADER, 1, RZ, 0, 0),
            stage_op(A_STAGE_STORE, PLANES, 0, RZ, 1, 0),
            stage_op(A_STAGE_STORE, COUNTS, 0, RZ, RZ, 3),
        ];
        let (_arena, _ops, rm_no) = match run_stage_ops(
            ShaderStage::Compute,
            Some((false, &layout, 3)),
            &no_payload_ops,
        ) {
            Ok(r) => r,
            Err(e) => panic!("mesh without payload failed: {e}"),
        };
        assert_eq!(
            rm_no.properties.mesh.as_ref().map(|m| m.payload_memory_id),
            Some(-1)
        );

        // 2) Mesh WITH payload read (`TASK_READ` at [R1 + 0x10]): lazily declares payload!
        let with_payload_ops = [
            stage_op(A_STAGE_LOAD, TASK_READ, 1, RZ, 0, 0),
            stage_op(A_STAGE_LOAD, TASK_READ, 2, 1, 0, 0x10),
            stage_op(A_STAGE_STORE, PLANES, 0, RZ, 2, 0),
            stage_op(A_STAGE_STORE, INDICES, 0, RZ, RZ, 4),
            stage_op(A_STAGE_STORE, COUNTS, 0, RZ, 1, 3),
        ];
        let (arena, ops, rm_yes) = match run_stage_ops(
            ShaderStage::Compute,
            Some((false, &layout, 3)),
            &with_payload_ops,
        ) {
            Ok(r) => r,
            Err(e) => panic!("mesh with payload failed: {e}"),
        };
        assert!(rm_yes
            .properties
            .mesh
            .as_ref()
            .is_some_and(|m| m.payload_memory_id >= 0));
        // Indexed TASK_READ emits ConditionalSelect(word == 0, CtaId.x, loaded).
        assert!(ops.iter().any(|&n| {
            arena
                .op(n)
                .is_some_and(|op| op.inst == Instruction::CONDITIONAL_SELECT)
        }));
    }

    #[test]
    fn test_dmsh_ampere_mesh_refused_modes_stages_and_headers() {
        let mesh_layout = [32, 16, 128, 0, 1, 2, 3];
        let task_layout = [0, 0, 64];

        // Unknown mode 0x9800 refused
        let err = run_stage_ops(
            ShaderStage::Compute,
            Some((false, &mesh_layout, 3)),
            &[stage_op(A_STAGE_STORE, 0x9800, 0, RZ, 0, 0)],
        );
        assert!(
            matches!(err, Err(XlateError::UnsupportedOpcode(ref m)) if m.contains("stage memory mode 0x9800"))
        );

        // Task window in mesh program refused
        let err = run_stage_ops(
            ShaderStage::Compute,
            Some((false, &mesh_layout, 3)),
            &[stage_op(A_STAGE_STORE, TASK_WRITE, 0, RZ, 0, 4)],
        );
        assert!(
            matches!(err, Err(XlateError::UnsupportedOpcode(ref m)) if m.contains("in a mesh program"))
        );

        // Mesh window in task program refused
        let err = run_stage_ops(
            ShaderStage::Compute,
            Some((true, &task_layout, 3)),
            &[stage_op(A_STAGE_STORE, PLANES, 0, RZ, 0, 0)],
        );
        assert!(
            matches!(err, Err(XlateError::UnsupportedOpcode(ref m)) if m.contains("in a task program"))
        );

        // Stage store outside task/mesh refused; stage load (0x923) falls back to MIT ISBERD passthrough
        let err = run_stage_ops(
            ShaderStage::Vertex,
            None,
            &[stage_op(A_STAGE_STORE, PLANES, 0, RZ, 0, 0)],
        );
        assert!(
            matches!(err, Err(XlateError::UnsupportedOpcode(ref m)) if m.contains("outside a task / mesh program"))
        );

        let ok_isberd = run_stage_ops(
            ShaderStage::Geometry,
            None,
            &[stage_op(A_STAGE_LOAD, HEADER, 2, 5, 0, 0)],
        );
        assert!(ok_isberd.is_ok());

        // Header word other than [RZ + 0] refused
        let err = run_stage_ops(
            ShaderStage::Compute,
            Some((true, &task_layout, 3)),
            &[stage_op(A_STAGE_LOAD, HEADER, 1, RZ, 0, 4)],
        );
        assert!(
            matches!(err, Err(XlateError::UnsupportedOpcode(ref m)) if m.contains("other than [RZ + 0]"))
        );
    }
}
