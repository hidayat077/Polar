// SPDX-License-Identifier: MIT
//! Draw parameters constant-buffer replacement pass (`DrawParametersReplace.cs`).
//!
//! Replaces vertex shader reads of `c[0][0x644 / 4]` (`NVN_BASE_INSTANCE_BYTE_OFFSET`) with
//! `Load(Input, IoVariable::BaseInstance)` when `query_has_constant_buffer_draw_parameters()`
//! is enabled, and marks `FeatureFlags::DRAW_PARAMETERS` when draw-parameter words are referenced.

use polar_xlate_ir::{
    constants, FeatureFlags, GpuAccessor, Instruction, IoVariable, IrArena, NodeId, OperandType,
    ShaderStage, StorageKind, TargetLanguage,
};

use super::TransformContext;

const BASE_VERTEX_WORD: i32 = constants::NVN_BASE_VERTEX_BYTE_OFFSET / 4;
const BASE_INSTANCE_WORD: i32 = constants::NVN_BASE_INSTANCE_BYTE_OFFSET / 4;
const DRAW_INDEX_WORD: i32 = constants::NVN_DRAW_INDEX_BYTE_OFFSET / 4;

#[inline]
pub fn is_enabled(
    _gpu_accessor: &dyn GpuAccessor,
    stage: ShaderStage,
    _target_language: TargetLanguage,
    _used_features: FeatureFlags,
) -> bool {
    stage == ShaderStage::Vertex
}

/// Inspect `node` and replace `c[0][0x644 / 4]` sources with `IoVariable::BaseInstance` loads
/// when the host requests draw-parameter replacement (`DrawParametersReplace.RunPass`).
pub fn run_pass(ctx: &mut TransformContext<'_>, node: NodeId) -> NodeId {
    if ctx.gpu_accessor.query_has_constant_buffer_draw_parameters() {
        if replace_cbuf_with_draw_parameters(ctx.arena, node) {
            *ctx.used_features |= FeatureFlags::DRAW_PARAMETERS;
        }
    } else if has_cbuf_draw_parameters(ctx.arena, node) {
        *ctx.used_features |= FeatureFlags::DRAW_PARAMETERS;
    }
    node
}

fn replace_cbuf_with_draw_parameters(arena: &mut IrArena, node: NodeId) -> bool {
    let sources = match arena.op(node) {
        Some(op) => op.sources.clone(),
        None => return false,
    };

    let mut modified = false;
    for (src_index, src) in sources.into_iter().enumerate() {
        let is_base_instance = arena.operand(src).is_some_and(|o| {
            o.ty == OperandType::ConstantBuffer
                && o.cbuf_slot() == 0
                && o.cbuf_offset() == BASE_INSTANCE_WORD
        });

        if is_base_instance {
            // Banana Native: only replace BaseInstance (c0 + 0x644). Indirect draw records carry
            // baseInstance on GPU; baseVertex and drawIndex stay in c0.
            let value = arena.local();
            let io_var = arena.const_i32(IoVariable::BaseInstance as i32);
            let load =
                arena.alloc_storage_op(Instruction::LOAD, StorageKind::Input, value, &[io_var]);
            arena.insert_before(node, load);
            arena.set_source(node, src_index, value);
            modified = true;
        }
    }

    modified
}

fn has_cbuf_draw_parameters(arena: &IrArena, node: NodeId) -> bool {
    let Some(op) = arena.op(node) else {
        return false;
    };
    op.sources.iter().any(|&src| {
        arena.operand(src).is_some_and(|o| {
            o.ty == OperandType::ConstantBuffer
                && o.cbuf_slot() == 0
                && matches!(
                    o.cbuf_offset(),
                    BASE_VERTEX_WORD | BASE_INSTANCE_WORD | DRAW_INDEX_WORD
                )
        })
    })
}
