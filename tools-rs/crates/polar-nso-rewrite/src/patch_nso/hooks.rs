//! Default Phase 5 WU-5B [`PatchHooks`] implementation wiring `sdk_patches`,
//! `engine_patches` (`MATCH_CUTS` and `MATCH_STUBS`), `ue_*`, `unity_*`,
//! `monolith_*`, `re_engine_region`, `snowdrop_pools`, `fps_target`, and `sead_find`
//! into [`crate::patch_nso::rewrite_file`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use polar_core::{EnvOverlay, LogSink, Result};

use crate::code::{self, OBS_SEAD_RATE};
use crate::engine::ue::{self, UeCvarEntry, UeFixedRate, UeMalloc, UeRegion};
use crate::engine::unity::{self, UnityFps};
use crate::engine::{monolith, patches_cuts, re_snowdrop, EngineStubMatches};
use crate::fps_target;
use crate::game_patches::{procedural, GamePatchRegistry};
use crate::match_ir::{self, MatchImage};
use crate::patch_nso::emit::{ObsEntry, StubCtx};
use crate::patch_nso::scan::{rd32, wr32};
use crate::patch_nso::PatchHooks;
use crate::sdk_patches;

pub const OBS_UE_MALLOC: u32 = 21;
pub const OBS_UE_REGION: u32 = 26;
pub const OBS_SNOWDROP_POOLS: u32 = 47;
pub const OBS_SNOWDROP_PAGES: u32 = 48;
pub const OBS_MONOLITH_REGION: u32 = 49;
pub const OBS_RE_ENGINE_REGION: u32 = 50;

const NOP: u32 = 0xd503_201f;

fn hex_le(w: u32) -> String {
    let b = w.to_le_bytes();
    format!("{:02x}{:02x}{:02x}{:02x}", b[0], b[1], b[2], b[3])
}

fn hex_word_at(img: &[u8], off: usize) -> String {
    format!("{:08x}", rd32(img, off))
}

fn profile_has_sead_decouple(env: &EnvOverlay) -> bool {
    let Some(game_raw) = env.get_non_empty("DM_GAME") else {
        return false;
    };
    let prof_path = Path::new(game_raw);
    let candidates = [
        prof_path.join("game.tsv"),
        Path::new("dm/games")
            .join(prof_path.file_name().unwrap_or_default())
            .join("game.tsv"),
    ];
    for p in &candidates {
        if let Ok(text) = fs::read_to_string(p) {
            return text.lines().any(|line| {
                let mut cols = line.split('\t').map(str::trim);
                matches!(
                    (cols.next(), cols.next()),
                    (Some("fps_decouple"), Some("sead"))
                )
            });
        }
    }
    false
}

/// Standard Phase 5 WU-5B hook bundle matching `dm/tools/patch_nso.py`'s shared
/// SDK and engine scanners, cuts, observation gates, stubs, and fixups metadata.
#[derive(Default)]
pub struct DefaultPatchHooks {
    ue_cvars: BTreeMap<String, UeCvarEntry>,
    ue_malloc: Option<UeMalloc>,
    ue_fixed_rate: Option<UeFixedRate>,
    ue_region: Option<UeRegion>,
    unity_fps: UnityFps,
    snowdrop_sites: Option<re_snowdrop::SnowdropSites>,
    monolith_region: Option<(usize, usize)>,
    re_engine_sites: Option<re_snowdrop::ReEngineSites>,
    sead_rate: Option<(usize, [u32; 3])>,
    fps_target_ptr: Option<(usize, usize)>,
    fps_target_f32: bool,
    fps_target_copies: usize,
    fps_mode_u8: Option<usize>,
    fps_mode_i32: Option<usize>,
    fromsoft_flipper: Option<(usize, usize)>,
    nlg_limit_ms: Option<usize>,
    cryengine_fps: Option<(usize, Option<usize>)>,
    monolith_interval: Option<usize>,
    engine_stubs: EngineStubMatches,
    game_registry: Option<GamePatchRegistry>,
    matched_game_fs: Option<(
        &'static procedural::MatchStubEntry,
        procedural::LocatedPayload,
    )>,
    matched_game_stub: Option<(
        &'static procedural::MatchStubEntry,
        procedural::LocatedPayload,
    )>,
    native_fps_blocked: bool,
    extra_caps: Vec<String>,
}

impl DefaultPatchHooks {
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct hooks with a preloaded [`GamePatchRegistry`].
    pub fn with_registry(registry: GamePatchRegistry) -> Self {
        Self {
            game_registry: Some(registry),
            ..Self::default()
        }
    }
}

impl PatchHooks for DefaultPatchHooks {
    fn needs_frame_step_page(&self, name: &str, build_id: &str) -> bool {
        if name != "main" {
            return false;
        }
        procedural::frame_step_for(build_id).is_some() || self.matched_game_fs.is_some()
    }

    fn has_matched_frame_step_page(&self) -> bool {
        self.matched_game_fs.is_some()
    }

    fn required_scratch_bytes(&self) -> usize {
        self.engine_stubs.required_scratch_bytes()
    }

    #[allow(clippy::too_many_arguments)]
    fn pre_rewrite_cuts(
        &mut self,
        img: &mut Vec<u8>,
        text_end: usize,
        ro_off: usize,
        data_off: usize,
        bss: usize,
        name: &str,
        build_id: &str,
        outdir: &Path,
        env: &EnvOverlay,
        log: &LogSink,
    ) -> Result<Vec<(usize, String, String, String)>> {
        if self.game_registry.is_none() {
            self.game_registry = Some(GamePatchRegistry::load_default(env, None)?);
        }
        let mut cuts: Vec<(usize, String, String, String)> = Vec::new();
        let mut touched: BTreeSet<usize> = BTreeSet::new();

        // 1. Registered SDK/game CUTS (build-ID gated) vs MATCH_CUTS (unknown builds only).
        let mut has_reg_cuts = false;
        if let Some(reg) = sdk_patches::registered_cuts(build_id) {
            for c in reg {
                let byte_len = c.old_hex.len() / 2;
                for o in c.offset..c.offset + byte_len {
                    touched.insert(o);
                }
                cuts.push((c.offset, c.old_hex, c.new_hex, c.reason));
            }
            has_reg_cuts = true;
        }
        if let Some(ref game_reg) = self.game_registry {
            if let Some(gc) = game_reg.cuts_for(build_id) {
                for c in gc {
                    let off = c.offset as usize;
                    let byte_len = c.old.len() / 2;
                    for o in off..off + byte_len {
                        touched.insert(o);
                    }
                    cuts.push((off, c.old.clone(), c.new.clone(), c.reason.clone()));
                }
                has_reg_cuts = true;
            }
            if let Some(caps) = game_reg.capabilities_for(build_id) {
                for cap in caps {
                    if !self.extra_caps.contains(cap) {
                        self.extra_caps.push(cap.clone());
                    }
                }
            }
            if let Some(variant) = env.get_non_empty("DM_PATCH_VARIANT") {
                if let Some(vc) = game_reg.variant_cuts_for(variant, build_id) {
                    for c in vc {
                        let off = c.offset as usize;
                        let byte_len = c.old.len() / 2;
                        for o in off..off + byte_len {
                            if touched.contains(&o) {
                                return Err(polar_core::PolarError::InvalidInput(format!(
                                    "variant {variant} cuts overlap the build's own CUTS at {o:#x}"
                                )));
                            }
                        }
                        for o in off..off + byte_len {
                            touched.insert(o);
                        }
                        cuts.push((off, c.old.clone(), c.new.clone(), c.reason.clone()));
                    }
                    let _ = log.emit_line(&format!(
                        "{name}: variant {variant}: {} cuts added",
                        vc.len()
                    ));
                }
            }
        }

        // Pre-cut MatchImage for profile/SDK/engine MATCH_CUTS and MATCH_STUBS.
        let mut pre_match = MatchImage::new(img, text_end).ok();
        let profile = env
            .get_non_empty("DM_GAME")
            .and_then(|s| Path::new(s.trim_end_matches('/')).file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if !has_reg_cuts {
            if let Some(ref mut m) = pre_match {
                let mut patch_outcomes: Vec<match_ir::CutOutcome> = Vec::new();
                if !profile.is_empty() {
                    if let Some(ref game_reg) = self.game_registry {
                        let rules = game_reg.match_cuts_for(profile, name)?;
                        if !rules.is_empty() {
                            if let Ok(resolved) = match_ir::resolve(
                                m,
                                &rules,
                                true,
                                &mut |msg| {
                                    let _ = log.emit_line(msg);
                                },
                                Some(&mut patch_outcomes),
                                None,
                                None,
                            ) {
                                for c in resolved {
                                    let byte_len = c.old.len() / 2;
                                    for o in c.offset..c.offset + byte_len {
                                        touched.insert(o);
                                    }
                                    cuts.push((c.offset, c.old, c.new, c.reason));
                                }
                            }
                        }
                    }
                }
                let (sdk_cuts, sdk_outcomes) = sdk_patches::resolve_sdk_match_cuts(m, name);
                for c in sdk_cuts {
                    let byte_len = c.old_hex.len() / 2;
                    for o in c.offset..c.offset + byte_len {
                        touched.insert(o);
                    }
                    cuts.push((c.offset, c.old_hex, c.new_hex, c.reason));
                }
                if (!patch_outcomes.is_empty()) || (name == "sdk" && !sdk_outcomes.is_empty()) {
                    let _ = fs::create_dir_all(outdir);
                    let mut tsv = format!(
                        "# {name} {build_id}: not a registered build. registered: build ID, display version, cuts; patch (the game profile's) or sdk (SDK-wide): name, cut offsets or -, implementation or why not\n"
                    );
                    for o in &patch_outcomes {
                        let offs = match &o.offsets {
                            Some(list) if !list.is_empty() => list
                                .iter()
                                .map(|x| format!("{x:#x}"))
                                .collect::<Vec<_>>()
                                .join(","),
                            _ => "-".to_owned(),
                        };
                        tsv.push_str(&format!("patch\t{}\t{offs}\t{}\n", o.name, o.why));
                    }
                    for o in &sdk_outcomes {
                        let offs = if o.offsets.is_empty() {
                            "-".to_owned()
                        } else {
                            o.offsets
                                .iter()
                                .map(|x| format!("{x:#x}"))
                                .collect::<Vec<_>>()
                                .join(",")
                        };
                        tsv.push_str(&format!("sdk\t{}\t{offs}\t{}\n", o.name, o.detail));
                    }
                    let _ = fs::write(outdir.join(format!("{name}.match.tsv")), tsv);
                }
                let eng_cuts = patches_cuts::resolve_engine_match_cuts(m, name, &touched);
                for c in eng_cuts {
                    let byte_len = c.old_hex.len() / 2;
                    for o in c.offset..c.offset + byte_len {
                        touched.insert(o);
                    }
                    cuts.push((c.offset, c.old_hex, c.new_hex, c.reason));
                }
            }
        }

        // Locate engine-wide MATCH_STUBS and profile-scoped procedural MATCH_FRAME_STEP / MATCH_STUBS before cuts modify image.
        if let Some(ref mut m) = pre_match {
            self.engine_stubs = EngineStubMatches::locate_all(m, name);
            if name == "main"
                && procedural::frame_step_for(build_id).is_none()
                && !profile.is_empty()
            {
                self.matched_game_fs = procedural::locate_match_stub(m, profile, name, true, log);
            }
            if !profile.is_empty() && procedural::stub_for(build_id).is_none() {
                let needs_fps = procedural::has_fps_required_match_stub(profile, name);
                self.matched_game_stub =
                    procedural::locate_match_stub(m, profile, name, false, log);
                if needs_fps && self.matched_game_stub.is_none() {
                    self.native_fps_blocked = true;
                }
            }
        }
        drop(pre_match);

        // Apply registered / matched cuts into `img` temporarily so subsequent scanners
        // see the exact same bytes as `patch_nso.py`'s `IMG_BYTES` snapshot; restore them
        // before returning because `patch_nso::rewrite_file` asserts and applies `cuts`.
        let mut applied_backups: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut apply_cut_temp = |buf: &mut [u8], off: usize, old_hex: &str, new_hex: &str| {
            let Ok(ob) = crate::patch_nso::emit::decode_hex_bytes(old_hex) else {
                return false;
            };
            let Ok(nb) = crate::patch_nso::emit::decode_hex_bytes(new_hex) else {
                return false;
            };
            if ob.len() == nb.len() && buf.get(off..off + ob.len()) == Some(ob.as_slice()) {
                applied_backups.push((off, ob));
                buf[off..off + nb.len()].copy_from_slice(&nb);
                true
            } else {
                false
            }
        };
        for (off, old_hex, new_hex, _) in &cuts {
            apply_cut_temp(img, *off, old_hex, new_hex);
        }

        let data_end = img.len() + bss;

        // 2. Unreal console variables (main only).
        if name == "main" {
            let (cvars, why) = ue::find_cvars_all(img, text_end, ro_off, data_off);
            if !cvars.is_empty() {
                let list = cvars
                    .iter()
                    .map(|(n, &(o, is_ref))| {
                        if is_ref {
                            format!("{n} (ref) at {o:#x}")
                        } else {
                            format!("{n} at {o:#x}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let _ = log.emit_line(&format!(
                    "{name}: Unreal console variables (ue_cvar.py): {list}"
                ));
            }
            for w in why {
                if let Some(rest) = w.strip_prefix("[RED] ") {
                    let _ = log.emit_red(&format!(
                        "{name}: Unreal console variable {rest}: the host cannot write it"
                    ));
                }
            }
            self.ue_cvars = cvars;
        }

        // 3. Target frame rate detectors (main only).
        if name == "main" {
            let (f_ptr, f_why) = fps_target::find_float(img, text_end, data_off, data_end);
            let mut fps_why = f_why;
            self.fps_target_ptr = f_ptr;
            self.fps_target_f32 = f_ptr.is_some();
            self.fps_target_copies = 1;
            if fps_why.is_empty() {
                let (av, av_why) =
                    fps_target::find_anvil_limiter(img, text_end, ro_off, data_off, data_end);
                if !av_why.is_empty() {
                    fps_why = av_why;
                    if let Some((ptr, field, _, copies)) = av {
                        self.fps_target_ptr = Some((ptr, field));
                        self.fps_target_f32 = true;
                        self.fps_target_copies = copies;
                    }
                }
            }
            if fps_why.is_empty() {
                let (i_ptr, i_why) = fps_target::find_int(img, text_end, ro_off, data_off);
                self.fps_target_ptr = i_ptr;
                fps_why = i_why;
            }
            if self.fps_target_ptr.is_some() {
                let _ = log.emit_line(&format!("{name}: {fps_why} (fps_target.py)"));
            } else if let Some(rest) = fps_why.strip_prefix("[RED] ") {
                let _ = log.emit_red(&format!("{name}: {rest}: the host cannot write it"));
            }

            let (u8_m, u8_why) =
                fps_target::find_katana_fps_mode(img, text_end, ro_off, data_off, data_end);
            self.fps_mode_u8 = u8_m;
            if u8_m.is_some() {
                let _ = log.emit_line(&format!("{name}: {u8_why} (fps_target.py)"));
            } else if let Some(rest) = u8_why.strip_prefix("[RED] ") {
                let _ = log.emit_red(&format!("{name}: {rest}: the host cannot write it"));
            }

            if self.fps_mode_u8.is_none() {
                let (i32_m, i32_why) = fps_target::find_katana_fps_table_mode(
                    img, text_end, ro_off, data_off, data_end,
                );
                self.fps_mode_i32 = i32_m;
                if i32_m.is_some() {
                    let _ = log.emit_line(&format!("{name}: {i32_why} (fps_target.py)"));
                } else if let Some(rest) = i32_why.strip_prefix("[RED] ") {
                    let _ = log.emit_red(&format!("{name}: {rest}: the host cannot write it"));
                }
            }

            let (fs_tbl, fs_why) =
                fps_target::fromsoft_flipper_table(img, text_end, ro_off, data_off);
            self.fromsoft_flipper = fs_tbl;
            if fs_tbl.is_some() {
                let _ = log.emit_line(&format!("{name}: {fs_why} (fps_target.py)"));
            } else if let Some(rest) = fs_why.strip_prefix("[RED] ") {
                let _ = log.emit_red(&format!("{name}: {rest}: the host cannot write it"));
            }

            let (nlg, nlg_why) = fps_target::find_nlg_limiter(img, text_end, ro_off, data_off);
            self.nlg_limit_ms = nlg;
            if nlg.is_some() {
                let _ = log.emit_line(&format!("{name}: {nlg_why} (fps_target.py)"));
            } else if let Some(rest) = nlg_why.strip_prefix("[RED] ") {
                let _ = log.emit_red(&format!("{name}: {rest}: the host cannot write it"));
            }

            let (cry, cry_why) =
                fps_target::find_cryengine_fps(img, text_end, ro_off, data_off, data_end);
            self.cryengine_fps = cry;
            if cry.is_some() {
                let _ = log.emit_line(&format!("{name}: {cry_why} (fps_target.py)"));
            } else if let Some(rest) = cry_why.strip_prefix("[RED] ") {
                let _ = log.emit_red(&format!("{name}: {rest}: the host cannot write it"));
            }

            let (mono, mono_why) = monolith::find_fps(img, text_end, ro_off, data_off);
            self.monolith_interval = mono;
            if mono.is_some() {
                let _ = log.emit_line(&format!("{name}: {mono_why} (monolith_fps.py)"));
            } else if let Some(rest) = mono_why.strip_prefix("[RED] ") {
                let _ = log.emit_red(&format!("{name}: {rest}: the host cannot write it"));
            }

            if !self.ue_cvars.is_empty() {
                let (ufr, ufr_why) = ue::find_fixed_rate(img, text_end, ro_off, data_off);
                self.ue_fixed_rate = ufr;
                if self.ue_fixed_rate.is_some() {
                    let _ = log.emit_line(&format!("{name}: {ufr_why} (ue_fixed_rate.py)"));
                } else if let Some(rest) = ufr_why.strip_prefix("[RED] ") {
                    let _ = log.emit_red(&format!("{name}: {rest}: the host cannot write it"));
                }
            }

            let (uf, uf_why) = unity::find_fps(img, text_end, ro_off, data_off);
            self.unity_fps = uf;
            if !self.unity_fps.is_empty() {
                let _ = log.emit_line(&format!("{name}: {uf_why} (unity_fps.py)"));
            }
            if uf_why.contains("[RED] ") {
                let _ = log.emit_red(&format!(
                    "{name}: {uf_why}: the host cannot write what is not read"
                ));
            }
        }

        // 4. Unreal FMallocBinned3 (any module).
        let (um, um_why) = ue::find_malloc(img, text_end, ro_off, data_off);
        if let Some(ref m) = um {
            let nop_hex = hex_le(NOP);
            for &c in &m.calls {
                let old_hex = hex_le(rd32(img, c));
                let reason = format!(
                    "{um_why}: the constructor call \u{2192} nop, gate OBS_UE_MALLOC on it (ue_malloc.py)"
                );
                apply_cut_temp(img, c, &old_hex, &nop_hex);
                cuts.push((c, old_hex, nop_hex.clone(), reason));
            }
            let _ = log.emit_line(&format!("{name}: {um_why}"));
        } else if let Some(rest) = um_why.strip_prefix("[RED] ") {
            let _ = log.emit_red(&format!("{name}: {rest}: Unreal's own allocator runs"));
        }
        self.ue_malloc = um;

        // 5. Unity ALLOC_BUCKET (main only).
        if name == "main" {
            let (ub, ub_why) = unity::find_bucket_cut(img, text_end, ro_off, data_off);
            if let Some((off, old_h, new_h, why)) = ub {
                apply_cut_temp(img, off, &old_h, &new_h);
                cuts.push((off, old_h, new_h, why));
                let _ = log.emit_line(&format!("{name}: {ub_why}"));
            } else if let Some(rest) = ub_why.strip_prefix("[RED] ") {
                let _ = log.emit_red(&format!("{name}: {rest}: its whole reservation stays"));
            }
        }

        // 6. Snowdrop pools, Monolith 60 GB region, RE Engine Switch 2 region, UE region, sead, UE ring (main only).
        if name == "main" {
            let (sd, sd_why) = re_snowdrop::find_snowdrop_pools(img, text_end);
            self.snowdrop_sites = sd;
            if sd.is_some() {
                let _ = log.emit_line(&format!("{name}: {sd_why}"));
            } else if let Some(rest) = sd_why.strip_prefix("[RED] ") {
                let _ = log.emit_red(&format!(
                    "{name}: {rest}: its 12 GB reservation stays and fails on small alias"
                ));
            }

            let (mr, mr_why) = monolith::find_region(img, text_end);
            self.monolith_region = mr;
            if mr.is_some() {
                let _ = log.emit_line(&format!("{name}: {mr_why}"));
            } else if let Some(rest) = mr_why.strip_prefix("[RED] ") {
                let _ = log.emit_red(&format!(
                    "{name}: {rest}: its 60 GB reservation stays and fails on small alias"
                ));
            }

            let (re_s, re_why) = re_snowdrop::find_re_engine(img, text_end);
            self.re_engine_sites = re_s;
            if re_s.is_some() {
                let _ = log.emit_line(&format!("{name}: {re_why}"));
            } else if let Some(rest) = re_why.strip_prefix("[RED] ") {
                let _ = log.emit_red(&format!(
                    "{name}: {rest}: its 32 GB / 16 GB reservations stay and fail on small alias"
                ));
            }

            let (ur, ur_why) = ue::find_region(img, text_end, ro_off, data_off);
            self.ue_region = ur;
            if self.ue_region.is_some() {
                let _ = log.emit_line(&format!("{name}: {ur_why}"));
            } else if let Some(rest) = ur_why.strip_prefix("[RED] ") {
                let _ = log.emit_red(&format!(
                    "{name}: {rest}: the engine asks for its whole default region"
                ));
            }

            let sead_on = profile_has_sead_decouple(env);
            let mut md_sead = crate::capstone::Arm64Disasm::new(true)?;
            let (sead_off, sead_regs, sead_why) = code::sead_find(img, text_end, &mut md_sead);
            if let Some(rest) = sead_why.strip_prefix("[RED] ") {
                if sead_on {
                    let _ = log.emit_red(&format!(
                        "{name}: {rest}: the game's speed keeps following its present interval"
                    ));
                } else {
                    let _ = log.emit_line(&format!("{name}: {rest}"));
                }
            } else if let (Some(off), Some(regs)) = (sead_off, sead_regs) {
                if sead_on {
                    self.sead_rate = Some((off, [regs.0, regs.1, regs.2]));
                    let _ = log.emit_line(&format!("{name}: {sead_why}"));
                } else {
                    let _ = log.emit_line(&format!(
                        "{name}: sead rate site found at main+{off:#x}; not used: the profile has no fps_decouple sead"
                    ));
                }
            }

            let (ring, ring_why) = ue::find_ring(img, text_end, ro_off, data_off);
            if let Some(r) = ring {
                let old_h = hex_le(r.old_word);
                let new_h = hex_le(r.new_word);
                let reason = format!("{} (ue_ring.py)", r.why);
                cuts.push((r.offset, old_h, new_h, reason));
                let _ = log.emit_line(&format!("{name}: {}", r.why));
            } else if let Some(rest) = ring_why.strip_prefix("[RED] ") {
                let _ = log.emit_red(&format!(
                    "{name}: {rest}: its dynamic buffers keep 3 copies"
                ));
            }
        }

        // Restore temporarily applied bytes so `patch_nso::rewrite_file` performs its own
        // exact byte verification and ExeFS conflict checking.
        for (off, orig) in applied_backups.into_iter().rev() {
            img[off..off + orig.len()].copy_from_slice(&orig);
        }

        Ok(cuts)
    }

    fn pre_region_obs(&self, _name: &str, build_id: &str) -> Vec<ObsEntry> {
        let Some(ref game_reg) = self.game_registry else {
            return Vec::new();
        };
        game_reg
            .obs_for(build_id)
            .map(|entries| {
                entries
                    .iter()
                    .map(|o| ObsEntry {
                        offset: o.offset as usize,
                        oid: o.oid,
                        orig_word_hex: o.orig_word.clone(),
                        why: o.why.clone(),
                        replay: o.replay,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn extra_region_obs_mut(
        &mut self,
        img: &mut [u8],
        _name: &str,
        _build_id: &str,
    ) -> Vec<ObsEntry> {
        let mut out = Vec::new();
        if let Some(ref m) = self.ue_malloc {
            for &c in &m.calls {
                out.push(ObsEntry {
                    offset: c,
                    oid: OBS_UE_MALLOC,
                    orig_word_hex: format!("{NOP:08x}"),
                    why: "FMallocBinned3 constructor call (cut): the object in x0; the host puts its allocator's vtable in (hle_uemalloc.c)".to_owned(),
                    replay: true,
                });
            }
        }
        if let Some(ref ur) = self.ue_region {
            out.push(ObsEntry {
                offset: ur.off,
                oid: OBS_UE_REGION | (ur.reg << 8),
                orig_word_hex: hex_word_at(img, ur.off),
                why: format!(
                    "Unreal's engine region: its size in x{}, stored before nninitStartup reserves it; the host gives what the alias region has room for (hle_svc.c)",
                    ur.reg
                ),
                replay: true,
            });
            if let Some(x1_at) = ur.x1_mov {
                wr32(img, x1_at, 0xaa00_03e1 | (ur.reg << 16));
            }
        }
        if let Some((off, regs)) = self.sead_rate {
            let param = code::sead_param((regs[0], regs[1], regs[2]));
            out.push(ObsEntry {
                offset: off,
                oid: OBS_SEAD_RATE | (param << 8),
                orig_word_hex: hex_word_at(img, off),
                why: format!(
                    "sead's frame-rate controller: 60 / interval (w{} / w{}, the controller in x{}); the host makes it the measured rate (hle_fpslock.c sead_rate)",
                    regs[0], regs[1], regs[2]
                ),
                replay: true,
            });
        }
        if let Some(ref sd) = self.snowdrop_sites {
            let sd_param = sd.xs | (sd.xb << 5) | (((sd.field >> 3) as u32) << 10);
            out.push(ObsEntry {
                offset: sd.total,
                oid: OBS_SNOWDROP_POOLS | (sd_param << 8),
                orig_word_hex: hex_word_at(img, sd.total),
                why: format!(
                    "Snowdrop three-pool allocator: x{}+{:#x}, end x{}, size x0 (hle_svc.c)",
                    sd.xs, sd.field, sd.xb
                ),
                replay: false,
            });
            out.push(ObsEntry {
                offset: sd.pages,
                oid: OBS_SNOWDROP_PAGES,
                orig_word_hex: hex_word_at(img, sd.pages),
                why: "Snowdrop three-pool allocator: large-allocator max 64 KB page count in w5 (hle_svc.c)".to_owned(),
                replay: false,
            });
        }
        if let Some((_, count)) = self.monolith_region {
            if let Some((off, _)) = self.monolith_region {
                let plural = if count == 1 { "" } else { "s" };
                out.push(ObsEntry {
                    offset: off,
                    oid: OBS_MONOLITH_REGION | ((count as u32) << 8),
                    orig_word_hex: hex_word_at(img, off),
                    why: format!("Monolith 60 GB allocator wrapper: size x0 ({count} container{plural}, hle_svc.c)"),
                    replay: false,
                });
            }
        }
        if let Some(ref re_s) = self.re_engine_sites {
            for (is_gpu, (off, reg), label) in [
                (
                    0u32,
                    re_s.va,
                    "RE Engine Switch 2 virtual allocator size (32 GiB)",
                ),
                (
                    1u32,
                    re_s.qmi_pre,
                    "RE Engine Switch 2 startup GPU budget cap (16 GiB)",
                ),
                (
                    1u32,
                    re_s.qmi_ret,
                    "RE Engine Switch 2 GPU pool sizer cap (16 GiB)",
                ),
            ] {
                out.push(ObsEntry {
                    offset: off,
                    oid: OBS_RE_ENGINE_REGION | ((reg | (is_gpu << 5)) << 8),
                    orig_word_hex: hex_word_at(img, off),
                    why: format!("{label}: x{reg} (hle_svc.c)"),
                    replay: false,
                });
            }
        }
        out
    }

    fn emit_stubs(&mut self, ctx: &mut StubCtx<'_, '_>) -> Result<()> {
        let bid = &ctx.build_id[..ctx.build_id.len().min(32)].to_owned();
        if let Some(fs) = procedural::frame_step_for(bid) {
            ctx.emitter.use_area(0);
            (fs.emit)(ctx)?;
        } else if let Some((rule, payload)) = &self.matched_game_fs {
            ctx.emitter.use_area(payload.base);
            ctx.base = payload.base;
            ctx.others = payload.others.clone();
            (rule.emit)(ctx, payload)?;
        }
        if let Some(st) = procedural::stub_for(bid) {
            ctx.emitter.use_area(0);
            ctx.others.clear();
            (st.emit)(ctx)?;
        } else if let Some((rule, payload)) = &self.matched_game_stub {
            ctx.emitter.use_area(payload.base);
            ctx.base = payload.base;
            ctx.others = payload.others.clone();
            ctx.fps_ready = false;
            (rule.emit)(ctx, payload)?;
            if rule.fps_required && ctx.fps_ready {
                self.native_fps_blocked = false;
            }
        }
        self.engine_stubs.emit_all(ctx)
    }

    fn extra_fixup_lines(&self) -> Vec<(String, String)> {
        let mut lines = Vec::new();
        if let Some(ref m) = self.ue_malloc {
            lines.push(("UE_MALLOC_VT".to_owned(), format!("{:#x}", m.vtable)));
            lines.push(("UE_MALLOC_SLOT".to_owned(), format!("{:#x}", m.slot)));
        }
        if let Some((ptr, field)) = self.fps_target_ptr {
            lines.push(("FPS_TARGET_PTR".to_owned(), format!("{ptr:#x}")));
            lines.push(("FPS_TARGET_FIELD".to_owned(), format!("{field:#x}")));
        }
        if self.fps_target_f32 {
            lines.push(("FPS_TARGET_F32".to_owned(), "0x1".to_owned()));
        }
        if self.fps_target_copies > 1 {
            lines.push((
                "FPS_TARGET_COPIES".to_owned(),
                format!("{:#x}", self.fps_target_copies),
            ));
        }
        if let Some(m) = self.fps_mode_u8 {
            lines.push(("FPS_MODE_U8".to_owned(), format!("{m:#x}")));
        }
        if let Some(m) = self.fps_mode_i32 {
            lines.push(("FPS_MODE_I32".to_owned(), format!("{m:#x}")));
        }
        if let Some((tbl, cnt)) = self.fromsoft_flipper {
            lines.push(("FROMSOFT_FLIPPER_TABLE".to_owned(), format!("{tbl:#x}")));
            lines.push(("FROMSOFT_FLIPPER_COUNT".to_owned(), format!("{cnt:#x}")));
        }
        if let Some(nlg) = self.nlg_limit_ms {
            lines.push(("NLG_LIMIT_MS".to_owned(), format!("{nlg:#x}")));
        }
        if let Some((maxfps, period)) = self.cryengine_fps {
            lines.push(("CRY_MAXFPS".to_owned(), format!("{maxfps:#x}")));
            if let Some(p) = period {
                lines.push(("CRY_RENDER_PERIOD".to_owned(), format!("{p:#x}")));
            }
        }
        if let Some(mi) = self.monolith_interval {
            lines.push(("MONOLITH_INTERVAL".to_owned(), format!("{mi:#x}")));
        }
        if let Some(ref ufr) = self.ue_fixed_rate {
            lines.push(("UE_FIXED_RATE_PTR".to_owned(), format!("{:#x}", ufr.ptr)));
            lines.push((
                "UE_FIXED_RATE_FIELD".to_owned(),
                format!("{:#x}", ufr.field),
            ));
            lines.push(("UE_FIXED_RATE_FLAG".to_owned(), format!("{:#x}", ufr.flag)));
        }
        if let Some(t) = self.unity_fps.target {
            lines.push(("UNITY_TARGET_FPS".to_owned(), format!("{t:#x}")));
        }
        if let Some((p, idx, arr, sz, vs)) = self.unity_fps.qs {
            lines.push(("UNITY_QS_PTR".to_owned(), format!("{p:#x}")));
            lines.push(("UNITY_QS_IDX".to_owned(), format!("{idx:#x}")));
            lines.push(("UNITY_QS_ARR".to_owned(), format!("{arr:#x}")));
            lines.push(("UNITY_QS_SIZE".to_owned(), format!("{sz:#x}")));
            lines.push(("UNITY_QS_VSYNC".to_owned(), format!("{vs:#x}")));
        }
        if let Some((count, period)) = self.unity_fps.nvn {
            lines.push(("UNITY_NVN_COUNT".to_owned(), format!("{count:#x}")));
            lines.push(("UNITY_NVN_PERIOD".to_owned(), format!("{period:#x}")));
            if self.unity_fps.nvn_single_vblank {
                lines.push(("UNITY_NVN_SINGLE_VBLANK".to_owned(), "0x1".to_owned()));
            }
        }
        if self.native_fps_blocked {
            lines.push(("NATIVE_FPS_BLOCKED".to_owned(), "0x1".to_owned()));
        }
        // Emit UE_CVAR entries in exact `UE_CVAR_NAMES` registration order matching Python.
        for &name in ue::UE_CVAR_NAMES {
            if let Some(&(off, is_ref)) = self.ue_cvars.get(name) {
                if is_ref {
                    lines.push((format!("UE_CVAR_REF:{name}"), format!("{off:#x}")));
                } else {
                    lines.push((format!("UE_CVAR:{name}"), format!("{off:#x}")));
                }
            }
        }
        lines
    }

    fn capabilities(&self, _name: &str, _build_id: &str) -> Vec<String> {
        self.extra_caps.clone()
    }
}
