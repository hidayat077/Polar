//! Engine detectors and engine-wide `MATCH_CUTS` / `MATCH_STUBS` (Phase 5 — WU-5B).

pub mod monolith;
pub mod patches_cuts;
pub mod patches_stubs_gfx;
pub mod patches_stubs_sys;
pub mod re_snowdrop;
pub mod ue;
pub mod unity;

use crate::match_ir::MatchImage;
use crate::patch_nso::emit::StubCtx;
use polar_core::Result;

/// All matched engine-wide stubs found on the pre-cut image of `main`.
#[derive(Default)]
pub struct EngineStubMatches {
    pub unreal_movie: Option<patches_stubs_sys::UnrealMovieEndMarker>,
    pub saber_vis: Option<patches_stubs_gfx::SaberVisBarrier>,
    pub idtech_present: Option<patches_stubs_sys::IdTechAdaptivePresent>,
    pub idtech_tick: Option<patches_stubs_sys::IdTechTickScale>,
    pub gsys_cmd_pool: Option<patches_stubs_sys::GsysModelCmdPool>,
    pub ktgl_batch: Option<patches_stubs_sys::KtglBatchInflate>,
    pub hal_basil: Option<patches_stubs_sys::HalBasilInit>,
    pub unity_cleanup: Option<patches_stubs_gfx::UnityRendererCleanup>,
    pub anvil_cull: Option<patches_stubs_gfx::AnvilCullBarrier>,
    pub redengine_hist_404: Option<patches_stubs_gfx::RedEngineHist404>,
    pub redengine_hist_3x: Option<patches_stubs_gfx::RedEngineHist3x>,
    pub snowdrop_hist: Option<patches_stubs_gfx::SnowdropHistBarrier>,
}

impl EngineStubMatches {
    /// Locate all engine-wide `MATCH_STUBS['main']` rules (non-red on miss, matching `patch_nso.py`).
    pub fn locate_all(module: &mut MatchImage<'_>, name: &str) -> Self {
        if name != "main" {
            return Self::default();
        }
        Self {
            unreal_movie: patches_stubs_sys::locate_unreal_movie_end_marker(module).ok(),
            saber_vis: patches_stubs_gfx::locate_saber_vis_barrier(module).ok(),
            idtech_present: patches_stubs_sys::locate_idtech_adaptive_present(module).ok(),
            idtech_tick: patches_stubs_sys::locate_idtech_tick_scale(module).ok(),
            gsys_cmd_pool: patches_stubs_sys::locate_gsys_model_cmd_pool(module).ok(),
            ktgl_batch: patches_stubs_sys::locate_ktgl_batch_inflate(module).ok(),
            hal_basil: patches_stubs_sys::locate_hal_basil_init(module).ok(),
            unity_cleanup: patches_stubs_gfx::locate_unity_renderer_cleanup(module).ok(),
            anvil_cull: patches_stubs_gfx::locate_anvil_cull_barrier(module).ok(),
            redengine_hist_404: patches_stubs_gfx::locate_redengine_hist_404(module).ok(),
            redengine_hist_3x: patches_stubs_gfx::locate_redengine_hist_3x(module).ok(),
            snowdrop_hist: patches_stubs_gfx::locate_snowdrop_hist_barrier(module).ok(),
        }
    }

    /// Bytes of writable zero-initialized `TIMING_PAGE` scratch required by matched stubs.
    pub fn required_scratch_bytes(&self) -> usize {
        if self.hal_basil.is_some() {
            patches_stubs_sys::HAL_BASIL_SCRATCH_BYTES
        } else {
            0
        }
    }

    /// Emit all matched engine-wide stubs into the patch area.
    pub fn emit_all(&self, ctx: &mut StubCtx<'_, '_>) -> Result<()> {
        if let Some(m) = &self.unreal_movie {
            ctx.emitter.use_area(m.base);
            patches_stubs_sys::emit_unreal_movie_end_marker(ctx, m)?;
        }
        if let Some(m) = &self.saber_vis {
            ctx.emitter.use_area(m.vis);
            patches_stubs_gfx::emit_saber_vis_barrier(ctx, m)?;
        }
        if let Some(m) = &self.idtech_present {
            ctx.emitter.use_area(m.base);
            patches_stubs_sys::emit_idtech_adaptive_present(ctx, m)?;
        }
        if let Some(m) = &self.idtech_tick {
            ctx.emitter.use_area(m.base);
            patches_stubs_sys::emit_idtech_tick_scale(ctx, m)?;
        }
        if let Some(m) = &self.gsys_cmd_pool {
            ctx.emitter.use_area(m.base);
            patches_stubs_sys::emit_gsys_model_cmd_pool(ctx, m)?;
        }
        if let Some(m) = &self.ktgl_batch {
            ctx.emitter.use_area(m.base);
            patches_stubs_sys::emit_ktgl_batch_inflate(ctx, m)?;
        }
        if let Some(m) = &self.hal_basil {
            ctx.emitter.use_area(m.add_fn);
            patches_stubs_sys::emit_hal_basil_init(ctx, m)?;
        }
        if let Some(m) = &self.unity_cleanup {
            ctx.emitter.use_area(m.base);
            patches_stubs_gfx::emit_unity_renderer_cleanup(ctx, m)?;
        }
        if let Some(m) = &self.anvil_cull {
            ctx.emitter.use_area(m.caller_start);
            patches_stubs_gfx::emit_anvil_cull_barrier(ctx, m)?;
        }
        if let Some(m) = &self.redengine_hist_404 {
            ctx.emitter.use_area(m.clear_fn);
            patches_stubs_gfx::emit_redengine_hist_404(ctx, m)?;
        }
        if let Some(m) = &self.redengine_hist_3x {
            ctx.emitter.use_area(m.fn_start);
            patches_stubs_gfx::emit_redengine_hist_3x(ctx, m)?;
        }
        if let Some(m) = &self.snowdrop_hist {
            ctx.emitter.use_area(m.comp_fn);
            patches_stubs_gfx::emit_snowdrop_hist_barrier(ctx, m)?;
        }
        Ok(())
    }
}
