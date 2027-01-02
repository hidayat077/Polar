// SPDX-License-Identifier: MIT
//! Post-optimization IR transform passes (`TransformContext.cs`, `TransformPasses.cs`)
//! and interprocedural shared-memory fence insertion (`SharedMemoryFence.cs`).
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Translation/Transforms/`:
//! - `TransformContext.cs` (`NX-181`: `ampere` flag)
//! - `TransformPasses.cs` (`NX-185`: `TensorPass::prepare` before lowering)
//! - `DrawParametersReplace.cs`
//! - `ForcePreciseEnable.cs` (`NX-182`: TotK Turnip `NoContraction` on `Position`/`Depth`)
//! - `VectorComponentSelect.cs`
//! - `TexturePass.cs`
//! - `SharedStoreSmallIntCas.cs`
//! - `SharedAtomicSignedCas.cs`
//! - `ShufflePass.cs`
//! - `TensorPass.cs` (`NX-184`: HMMA chain slots & uniform LDSM row analysis)
//! - `VertexToCompute.cs`
//! - `GeometryToCompute.cs`
//! - `SharedMemoryFence.cs` (`NX-183`: warp-synchronous `dmsh_tg_fence` insertion)

pub mod draw_params;
pub mod force_precise;
pub mod geometry_to_compute;
pub mod shared_atomic_cas;
pub mod shared_fence;
pub mod shared_store_cas;
pub mod shuffle_pass;
pub mod tensor_pass;
pub mod texture_pass;
pub mod vector_select;
pub mod vertex_to_compute;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_part2;

use polar_xlate_emit::{ResourceManager, ShaderDefinitions};
use polar_xlate_ir::{
    BlockId, FeatureFlags, GpuAccessor, IrArena, NodeId, ShaderStage, TargetApi, TargetLanguage,
    TranslationFlags,
};

use crate::helpers::HelperFunctionManager;
use crate::translator::LoweringPassContext;

/// Context passed to every IR transform pass (`TransformContext.cs`).
pub struct TransformContext<'a> {
    pub arena: &'a mut IrArena,
    pub hfm: &'a mut HelperFunctionManager,
    pub blocks: &'a mut Vec<BlockId>,
    pub definitions: &'a ShaderDefinitions,
    pub resource_manager: &'a mut ResourceManager,
    pub gpu_accessor: &'a mut dyn GpuAccessor,
    pub target_api: TargetApi,
    pub target_language: TargetLanguage,
    pub stage: ShaderStage,
    /// `nxnative:` (`NX-181`) Code is Ampere (NVN2) machine code (`TranslationFlags::AMPERE`).
    pub ampere: bool,
    pub used_features: &'a mut FeatureFlags,
}

impl<'a> TransformContext<'a> {
    /// Construct a [`TransformContext`] borrowing directly from a [`LoweringPassContext`].
    pub fn from_lowering(ctx: &'a mut LoweringPassContext<'_>) -> Self {
        Self {
            arena: ctx.arena,
            hfm: ctx.hfm,
            blocks: ctx.blocks,
            definitions: ctx.definitions,
            resource_manager: ctx.resource_manager,
            gpu_accessor: ctx.gpu_accessor,
            target_api: ctx.options.target_api,
            target_language: ctx.options.target_language,
            stage: ctx.definitions.stage,
            ampere: ctx.options.flags.contains(TranslationFlags::AMPERE),
            used_features: ctx.used_features,
        }
    }
}

/// Optional hooks for WU-7.6.4b passes (`TensorPass`, `SharedStoreSmallIntCas`,
/// `SharedAtomicSignedCas`, `ShufflePass`, `VertexToCompute`, `GeometryToCompute`).
pub type TransformPrepareHook<'a> = &'a mut dyn FnMut(&mut TransformContext<'_>);
pub type TransformNodePassHook<'a> = &'a mut dyn FnMut(&mut TransformContext<'_>);

#[derive(Default)]
pub struct TransformExtraPasses<'a> {
    /// `nxnative:` (`NX-185`) `TensorPass.Prepare(context)` on optimized IR before any lowering.
    pub tensor_prepare: Option<TransformPrepareHook<'a>>,
    /// Post-`TexturePass` transform passes implemented in WU-7.6.4b.
    pub post_texture_passes: Option<TransformNodePassHook<'a>>,
}

/// Run the full ordered transform pass sequence (`TransformPasses.RunPass`).
pub fn run_pass(ctx: &mut TransformContext<'_>) {
    let mut extra = TransformExtraPasses::default();
    run_pass_with_hooks(ctx, &mut extra);
}

/// Run the full ordered transform pass sequence with optional override hooks.
pub fn run_pass_with_hooks(ctx: &mut TransformContext<'_>, extra: &mut TransformExtraPasses<'_>) {
    // nxnative (NX-185): run TensorPass.Prepare on optimized IR before any lowering.
    if let Some(prepare) = extra.tensor_prepare.as_deref_mut() {
        prepare(ctx);
    } else {
        tensor_pass::prepare(ctx);
    }

    run_node_pass(ctx, draw_params::is_enabled, draw_params::run_pass);
    run_node_pass(ctx, force_precise::is_enabled, force_precise::run_pass);
    run_node_pass(ctx, vector_select::is_enabled, vector_select::run_pass);
    run_node_pass(ctx, texture_pass::is_enabled, texture_pass::run_pass);

    if let Some(post) = extra.post_texture_passes.as_deref_mut() {
        post(ctx);
    } else {
        run_node_pass(
            ctx,
            shared_store_cas::is_enabled,
            shared_store_cas::run_pass,
        );
        run_node_pass(
            ctx,
            shared_atomic_cas::is_enabled,
            shared_atomic_cas::run_pass,
        );
        run_node_pass(ctx, shuffle_pass::is_enabled, shuffle_pass::run_pass);
        run_node_pass(ctx, tensor_pass::is_enabled, tensor_pass::run_pass);
        run_node_pass(
            ctx,
            vertex_to_compute::is_enabled,
            vertex_to_compute::run_pass,
        );
        run_node_pass(
            ctx,
            geometry_to_compute::is_enabled,
            geometry_to_compute::run_pass,
        );
    }
}

/// Execute a single `ITransformPass` across every operation node in `ctx.blocks`.
pub fn run_node_pass(
    ctx: &mut TransformContext<'_>,
    is_enabled: fn(&dyn GpuAccessor, ShaderStage, TargetLanguage, FeatureFlags) -> bool,
    step: fn(&mut TransformContext<'_>, NodeId) -> NodeId,
) {
    if !is_enabled(
        ctx.gpu_accessor,
        ctx.stage,
        ctx.target_language,
        *ctx.used_features,
    ) {
        return;
    }

    let block_count = ctx.blocks.len();
    for blk_index in 0..block_count {
        let block = ctx.blocks[blk_index];
        let mut cur = ctx.arena.block_head(block);
        while cur.is_some() {
            if ctx.arena.op(cur).is_some() {
                cur = step(ctx, cur);
            }
            cur = ctx.arena.next_node(cur);
        }
    }
}
