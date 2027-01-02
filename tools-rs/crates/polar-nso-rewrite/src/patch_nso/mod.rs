//! Core AArch64 NSO/NRO binary rewriter (`dm/tools/patch_nso.py` core port).
//!
//! Operates directly on flat `&[u8]` buffers without per-instruction object graphs,
//! parallelizes x18 scanning, function analysis, and spin-wait detection via `rayon`
//! with 100% deterministic output ordering, and exposes clean `PatchHooks` for WU-5B
//! engine/SDK scanners and WU-5C per-game patches.

pub mod emit;
pub mod exclusive;
pub mod hooks;
pub mod scan;
pub mod spin;
pub mod x18;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use polar_core::{nso, CancelToken, EnvOverlay, LogSink, PolarError, Result};
use rayon::prelude::*;

use crate::accel;
use crate::capstone::{Arm64Disasm, Arm64Insn};
use crate::code::{self, OBS_SEAD_RATE};
use crate::exefs_patch;
use crate::jump_solver;
use crate::patch_nso::emit::{
    decode_hex_bytes, encode_hex_lower, region_gates, stdalloc_gates, KeyKind, ObsEntry,
    PatchEmitter, SlotCopySrc, StubCtx,
};
use crate::patch_nso::scan::{
    branch_entries, exclusive_order_sites, exclusive_swap_spill_sites, find_x18_words,
    odd_sp_frames, rd32, scan_kinds_and_spin, sp_adjust, trinity_completer_barrier,
    trinity_completer_sites, wr32, SiteKind,
};
use crate::patch_nso::spin::{find_spin_regions, SpinRegion};
use crate::patch_nso::x18::{analyse_fn, casp_pair18, fn_needs_disasm, AnalyseCtx, FnAnalysis};

pub const BIG_FN: usize = 0x4_0000;
pub const PIECE: usize = 0x4_0000;
pub const PIECE_B: u32 = 0x1_0000;

/// Target platform slot-base ABI (`--target apple|android`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewriteTarget {
    Apple,
    Android,
}

/// Configuration for one `patch_nso` run.
#[derive(Debug, Clone)]
pub struct RewriteConfig {
    pub src: PathBuf,
    pub outdir: PathBuf,
    pub name: String,
    pub target: RewriteTarget,
}

/// Extension hooks for WU-5B engine/SDK scanners and WU-5C game `patches.py` registries.
///
/// The default `NoopHooks` implementation runs the full core rewriter (ExeFS patches,
/// `exclusive_ordered`, `exclusive_swap_spill`, `odd_sp_frames`, `trinity_completer`,
/// `x18`/windows/jump-tables/tail-calls, `tpidr`/`svc`/`cntpct`/`cntvct`/`ctr`/`sp_align`,
/// `VammManager`/`StandardAllocator` gates, `sead_find`, and `spin_waits`).
pub trait PatchHooks {
    /// Whether this build/module needs a frame-step state page (`FS_STATE_OFF`) reserved
    /// after the key page before layout finalization.
    fn needs_frame_step_page(&self, _name: &str, _build_id: &str) -> bool {
        false
    }

    /// Whether `pre_rewrite_cuts` matched a `MATCH_FRAME_STEP` requiring `FS_STATE_OFF`.
    fn has_matched_frame_step_page(&self) -> bool {
        false
    }

    /// Bytes of zero-initialized writable scratch required on `TIMING_PAGE`
    /// (for example 128 B for HAL Basil `BaseSystem` init ordering).
    fn required_scratch_bytes(&self) -> usize {
        0
    }

    /// Collect pre-rewrite cuts `(offset, old_hex, new_hex, reason)` before scanning.
    #[allow(clippy::too_many_arguments)]
    fn pre_rewrite_cuts(
        &mut self,
        _img: &mut Vec<u8>,
        _text_end: usize,
        _ro_off: usize,
        _data_off: usize,
        _bss: usize,
        _name: &str,
        _build_id: &str,
        _outdir: &Path,
        _env: &EnvOverlay,
        _log: &LogSink,
    ) -> Result<Vec<(usize, String, String, String)>> {
        Ok(Vec::new())
    }

    /// Collect registered `OBS` rows before `region_gates` and `stdalloc_gates`.
    fn pre_region_obs(&self, _name: &str, _build_id: &str) -> Vec<ObsEntry> {
        Vec::new()
    }

    /// Collect additional post-region `OBS` rows (e.g. `ue_malloc`, `ue_region`, `snowdrop_pools`).
    fn extra_region_obs(&self, _img: &[u8], _name: &str, _build_id: &str) -> Vec<ObsEntry> {
        Vec::new()
    }

    /// Mutable variant of [`Self::extra_region_obs`] allowing in-place instruction adjustments
    /// such as `ue_region`'s `mov x1, xS`.
    fn extra_region_obs_mut(
        &mut self,
        img: &mut [u8],
        name: &str,
        build_id: &str,
    ) -> Vec<ObsEntry> {
        self.extra_region_obs(img, name, build_id)
    }

    /// Emit `FRAME_STEP` / `STUBS` / `MATCH_STUBS` into the patch area.
    fn emit_stubs(&mut self, _ctx: &mut StubCtx<'_, '_>) -> Result<()> {
        Ok(())
    }

    /// Extra `# KEY\tVALUE` metadata lines appended to `<name>.fixups.tsv` before `# BUILD_ID`.
    fn extra_fixup_lines(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    /// Capabilities exposed for `main` in `<name>.fixups.tsv`.
    fn capabilities(&self, _name: &str, _build_id: &str) -> Vec<String> {
        Vec::new()
    }
}

/// Default no-op hooks for core WU-5A rewrites.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopHooks;

impl PatchHooks for NoopHooks {}

/// Summary of one completed `patch_nso` rewrite.
#[derive(Debug, Clone)]
pub struct RewriteResult {
    pub build_id: String,
    pub patch_off: i64,
    pub back_off: i64,
    pub key_page_off: usize,
    pub patch_bytes: usize,
    pub back_bytes: usize,
    pub stats: BTreeMap<String, usize>,
    pub cuts_count: usize,
    pub obs_count: usize,
    pub gates_count: usize,
    pub slot_refs: usize,
}

struct ProgressTracker<'a> {
    log: &'a LogSink,
    last_time: Instant,
    last_val: i64,
}

impl<'a> ProgressTracker<'a> {
    fn new(log: &'a LogSink) -> Self {
        Self {
            log,
            last_time: Instant::now()
                .checked_sub(std::time::Duration::from_secs(10))
                .unwrap_or_else(Instant::now),
            last_val: -1,
        }
    }

    fn report(&mut self, phase: &str, done: usize, total: usize) {
        let (start, width): (u64, u64) = match phase {
            "load" => (0, 30),
            "x18" => (30, 250),
            "scan" => (280, 80),
            "functions" => (360, 125),
            "sites" => (485, 15),
            "spin" => (500, 490),
            "write" => (990, 10),
            _ => (0, 10),
        };
        let v = start + width * (done.min(total) as u64) / (total.max(1) as u64);
        let now = Instant::now();
        if v as i64 == self.last_val
            || (done > 0 && now.duration_since(self.last_time).as_secs_f64() < 1.0)
        {
            return;
        }
        self.last_time = now;
        self.last_val = v as i64;
        let _ = self.log.emit_progress(v, 1000, Some(phase));
    }
}

/// Format an `i64` identically to Python's `f'{v:#x}'` (negative numbers use `-0x...`).
pub fn fmt_hex_i64(v: i64) -> String {
    if v < 0 {
        format!("-0x{:x}", v.unsigned_abs())
    } else {
        format!("0x{v:x}")
    }
}

/// Parse `DM_REWRITE_J` from `env` (strictly positive integer, defaulting to available parallelism).
pub fn parse_workers(env: &EnvOverlay) -> Result<usize> {
    match env.get("DM_REWRITE_J") {
        None | Some("") => Ok(std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1)
            .max(1)),
        Some(raw) => {
            let v: i64 = raw.parse().map_err(|_| {
                PolarError::InvalidInput("DM_REWRITE_J must be a positive integer".to_owned())
            })?;
            if v < 1 {
                return Err(PolarError::InvalidInput(
                    "DM_REWRITE_J must be a positive integer".to_owned(),
                ));
            }
            Ok(v as usize)
        }
    }
}

fn parse_py_hex_or_dec_usize(s: &str) -> Result<usize> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        usize::from_str_radix(h, 16)
            .map_err(|_| PolarError::InvalidInput(format!("invalid integer {s}")))
    } else {
        s.parse::<usize>()
            .map_err(|_| PolarError::InvalidInput(format!("invalid integer {s}")))
    }
}

fn parse_eh_starts(img: &[u8], text_end: usize) -> Result<Vec<usize>> {
    let m0 = rd32(img, 4) as usize;
    if img.get(m0..m0 + 4) != Some(b"MOD0") {
        return Err(PolarError::InvalidInput("no MOD0".to_owned()));
    }
    let eh_start_rel = rd32(img, m0 + 16) as i32;
    let eh_end_rel = rd32(img, m0 + 20) as i32;
    if eh_start_rel == eh_end_rel {
        return Ok(Vec::new());
    }
    let ehs = (m0 as i64 + i64::from(eh_start_rel)) as usize;
    let rd_enc = |o: usize, enc: u8| -> Result<(usize, usize)> {
        let fmt = enc & 0xF;
        let app = enc & 0x70;
        let (mut v, sz): (i64, usize) = match fmt {
            0x3 => (i64::from(rd32(img, o)), 4),
            0xB => (i64::from(rd32(img, o) as i32), 4),
            0x4 => {
                let b: [u8; 8] = img
                    .get(o..o + 8)
                    .ok_or_else(|| PolarError::InvalidInput("eh_frame_hdr u64 oob".to_owned()))?
                    .try_into()
                    .map_err(|_| PolarError::InvalidInput("eh_frame_hdr u64 oob".to_owned()))?;
                (u64::from_le_bytes(b) as i64, 8)
            }
            _ => {
                return Err(PolarError::InvalidInput(format!(
                    "unsupported eh_frame_hdr enc {enc:#x}"
                )));
            }
        };
        if app == 0x10 {
            v += o as i64;
        }
        if app == 0x30 {
            v += ehs as i64;
        }
        Ok((v as usize, sz))
    };
    if ehs + 4 > img.len() {
        return Ok(Vec::new());
    }
    let (penc, cenc, tenc) = (img[ehs + 1], img[ehs + 2], img[ehs + 3]);
    let mut o = ehs + 4;
    let (_, s) = rd_enc(o, penc)?;
    o += s;
    let (nfde, s) = rd_enc(o, cenc)?;
    o += s;
    let mut starts = BTreeSet::new();
    for _ in 0..nfde {
        let (a, sa) = rd_enc(o, tenc)?;
        o += sa;
        let (_, sf) = rd_enc(o, tenc)?;
        o += sf;
        if a < text_end {
            starts.insert(a);
        }
    }
    Ok(starts.into_iter().collect())
}

fn check_exefs_conflict(
    exefs_written: &BTreeSet<usize>,
    name: &str,
    off: usize,
    length: usize,
    what: &str,
) -> Result<()> {
    if !exefs_written.is_empty() && (off..off + length).any(|o| exefs_written.contains(&o)) {
        return Err(PolarError::InvalidInput(format!(
            "{name}: ExeFS code patch conflicts with {what} at {off:#x}"
        )));
    }
    Ok(())
}

/// Rewrite an NSO/NRO file at `cfg.src` into `cfg.outdir` using `hooks`.
pub fn rewrite_file(
    cfg: &RewriteConfig,
    hooks: &mut dyn PatchHooks,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<RewriteResult> {
    let workers = parse_workers(env)?;
    cancel.check()?;
    let front_env = match env.get("DM_PATCH_FRONT") {
        Some(v) if !v.is_empty() => Some(parse_py_hex_or_dec_usize(v)?),
        _ => None,
    };
    rewrite_file_with_front(cfg, hooks, env, log, cancel, workers, front_env)
}

#[allow(clippy::too_many_arguments)]
fn rewrite_file_with_front(
    cfg: &RewriteConfig,
    hooks: &mut dyn PatchHooks,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
    workers: usize,
    front_override: Option<usize>,
) -> Result<RewriteResult> {
    let t0 = Instant::now();
    let mut times: BTreeMap<&'static str, f64> = BTreeMap::new();
    let mut last_lap = ("load", t0);
    let mut lap = |next: &'static str| {
        let now = Instant::now();
        *times.entry(last_lap.0).or_insert(0.0) += now.duration_since(last_lap.1).as_secs_f64();
        last_lap = (next, now);
    };

    let mut prog = ProgressTracker::new(log);
    prog.report("load", 0, 1);
    cancel.check()?;

    let mut module = nso::read_file(&cfg.src, env)?;
    let build_id_full = module.build_id_hex32();
    let build_id = module.build_id_hex16();
    let bss = module.bss;
    let text_end = module.text_end();
    let ro_off = module.segments[1].0;
    let data_off = module.segments[2].0;

    // ---- Code patches of mods (DM_EXEFS_PATCHES) ----
    let mut exefs_baked = Vec::new();
    let mut exefs_written = BTreeSet::new();
    let mut exefs_data_ranges = Vec::new();
    if let Some(spec) = env.get("DM_EXEFS_PATCHES") {
        if !spec.is_empty() {
            let dirs = exefs_patch::split_dirs(Some(spec));
            let ex_files = exefs_patch::files_for(&dirs, &build_id_full)
                .map_err(|e| PolarError::InvalidInput(format!("{}: {e}", cfg.name)))?;
            if !ex_files.is_empty() {
                let ex_before = module.image.clone();
                let img_len = module.image.len();
                exefs_written = exefs_patch::apply(&mut module.image, img_len, &ex_files)
                    .map_err(|e| PolarError::InvalidInput(format!("{}: {e}", cfg.name)))?;
                let mut md_ex = Arm64Disasm::new(false)?;
                let (ex_code, ex_data) = exefs_patch::code_words(
                    &module.image,
                    &ex_before,
                    &exefs_written,
                    text_end,
                    &mut md_ex,
                );
                exefs_data_ranges = exefs_patch::data_ranges(&ex_data);
                exefs_baked = ex_files;
                let _ = log.emit_line(&format!(
                    "{}: ExeFS code patches baked in: {} file(s), {} bytes; in text {} code words, {} data words left intact",
                    cfg.name,
                    exefs_baked.len(),
                    exefs_written.len(),
                    ex_code.len(),
                    ex_data.len()
                ));
            }
        }
    }

    // ---- Patch area layout (NEAR / FAR / BIG_TEXT / TWO / GAP) ----
    let raw_img_len = module.image.len();
    let near_patch_off = (((raw_img_len + bss + 0x3FFF) & !0x3FFF) + 0x4000 + 0xFFFF) & !0xFFFF;
    let far = near_patch_off > 0x700_0000;
    let mut front: usize = 0x200_0000;
    let big_text = far && text_end + front > 0x800_0000 - 0x1_0000;
    let two = big_text && text_end > 0x800_0000 - 0x1_0000;
    let mut back_min: usize = 0;
    let mut gap = false;
    if two {
        back_min = ((((raw_img_len + bss + 0x3FFF) & !0x3FFF) + 0x8000 + 0xFFFF) & !0xFFFF)
            - 0x800_0000
            + 0x10_0000;
        gap = back_min >= 0x800_0000 - 0x20_0000;
        front = front_override.unwrap_or_else(|| {
            if gap {
                0x100_0000
            } else {
                0x100_0000usize.min((0x800_0000 - 0x10_0000 - back_min) & !0xFFFF)
            }
        });
    } else if big_text {
        front = front_override.unwrap_or_else(|| (0x800_0000 - 0x1_0000 - text_end) & !0xFFFF);
    }
    let split = if two {
        Some(if gap {
            0x800_0000 - front - 0x10_0000
        } else {
            (0x800_0000 - front - 0x10_0000).max(back_min)
        })
    } else {
        None
    };

    let mut img = module.image;
    let orig_text = img[..text_end].to_vec();
    if !far {
        img.resize(img.len() + bss, 0);
    }
    let file_image_len;
    let key_page_off;
    let mut image_size: usize;
    let mut patch_off: i64;
    let back_off: usize;
    if far {
        file_image_len = (img.len() + 0x3FFF) & !0x3FFF;
        key_page_off = (img.len() + bss + 0x3FFF) & !0x3FFF;
        image_size = key_page_off + 0x4000;
        patch_off = -(front as i64);
        back_off = if two {
            (key_page_off + 0x8000 + 0xFFFF) & !0xFFFF
        } else {
            0
        };
    } else {
        file_image_len = 0;
        key_page_off = (img.len() + 0x3FFF) & !0x3FFF;
        img.resize(img.len() + 0x4000, 0);
        patch_off = ((img.len() + 0xFFFF) & !0xFFFF) as i64;
        image_size = 0;
        back_off = 0;
    }

    let needs_fs = cfg.name == "main" && hooks.needs_frame_step_page(&cfg.name, &build_id);
    if needs_fs && !far && (patch_off as usize) < key_page_off + 0x4000 + 0x1000 {
        patch_off += 0x1_0000;
    }

    // ---- Pre-rewrite cuts (hooks) ----
    let mut cuts = hooks.pre_rewrite_cuts(
        &mut img,
        text_end,
        ro_off,
        data_off,
        bss,
        &cfg.name,
        &build_id,
        &cfg.outdir,
        env,
        log,
    )?;
    let scratch_bytes = if cfg.name == "main" {
        hooks.required_scratch_bytes()
    } else {
        0
    };
    let needs_fs_final = needs_fs || (cfg.name == "main" && hooks.has_matched_frame_step_page());
    let needs_state_page = needs_fs_final || scratch_bytes > 0;
    if needs_state_page
        && !needs_fs
        && !far
        && (patch_off as usize) < key_page_off + 0x4000 + 0x1000
    {
        patch_off += 0x1_0000;
    }
    for (off, ob_hex, nb_hex, why) in &cuts {
        let ob = decode_hex_bytes(ob_hex)?;
        let nb = decode_hex_bytes(nb_hex)?;
        check_exefs_conflict(
            &exefs_written,
            &cfg.name,
            *off,
            ob.len(),
            &format!("rewriter cut ({why})"),
        )?;
        if ob.len() != nb.len() || img.get(*off..*off + ob.len()) != Some(ob.as_slice()) {
            let got = img
                .get(*off..*off + ob.len())
                .map(encode_hex_lower)
                .unwrap_or_default();
            return Err(PolarError::InvalidInput(format!(
                "cut original bytes mismatch {off:#x}: {got}"
            )));
        }
        img[*off..*off + nb.len()].copy_from_slice(&nb);
    }

    // ---- Unwind starts & text data blocks ----
    let mut md = Arm64Disasm::new(true)?;
    let starts = parse_eh_starts(&img, text_end)?;
    let mut data_blocks = code::data_blocks(&img, text_end, &mut md)?;
    if !exefs_data_ranges.is_empty() {
        let merged: BTreeSet<(usize, usize)> =
            data_blocks.into_iter().chain(exefs_data_ranges).collect();
        data_blocks = merged.into_iter().collect();
    }
    let mut code_ranges = Vec::with_capacity(data_blocks.len() + 1);
    let mut prev_e = 0usize;
    for &(ds, de) in &data_blocks {
        code_ranges.push((prev_e, ds));
        prev_e = de;
    }
    code_ranges.push((prev_e, text_end));

    let mut emitter = PatchEmitter::new(
        cfg.target,
        patch_off,
        back_off as i64,
        key_page_off as i64,
        two,
        split,
        &orig_text,
        &starts,
        &data_blocks,
    );

    // ---- In-place text upgrades before x18/function analysis ----
    let ordered: BTreeSet<usize> = exclusive_order_sites(&img, &code_ranges)
        .into_iter()
        .collect();
    for &o in &ordered {
        let upgraded = rd32(&img, o) | 0x8000;
        wr32(&mut img, o, upgraded);
    }
    if !ordered.is_empty() {
        emitter
            .stats
            .insert("exclusive_ordered".to_owned(), ordered.len());
    }

    for (o, swpal, st, clr) in exclusive_swap_spill_sites(&img, &code_ranges) {
        wr32(&mut img, o, swpal);
        wr32(&mut img, o + 4, st);
        wr32(&mut img, o + 8, clr);
        wr32(&mut img, o + 12, 0xD503_201F);
        emitter.stat("exclusive_swap_spill");
    }

    for (s, a, size) in odd_sp_frames(&img, &code_ranges, &mut md) {
        let r = (size + 15) & !15;
        wr32(&mut img, s, sp_adjust(0xD100_03FF, r)?);
        wr32(&mut img, a, sp_adjust(0x9100_03FF, r)?);
        emitter.stat("sp_frame");
    }

    let trinity = trinity_completer_sites(&img, &code_ranges);
    if trinity.len() > 1 {
        let list = trinity
            .iter()
            .map(|o| format!("{o:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = log.emit_red(&format!(
            "{}: {} functions have the shape of Trinity's rendezvous completer, so none gets its barrier: {list}",
            cfg.name,
            trinity.len()
        ));
    } else if let Some(&f) = trinity.first() {
        trinity_completer_barrier(&mut img, f);
        emitter.stat("trinity_completer");
    }

    // ---- Phase: x18 ----
    lap("x18");
    prog.report("x18", 0, 1);
    cancel.check()?;
    let x18 = find_x18_words(&img, &code_ranges, workers, cancel, |d, t| {
        prog.report("x18", d, t);
    })?;

    // ---- Phase: scan ----
    lap("scan");
    prog.report("scan", 0, 1);
    cancel.check()?;
    let (kinds, spin_cand) = scan_kinds_and_spin(&img, &code_ranges, &x18)?;

    // ---- Phase: functions ----
    lap("functions");
    prog.report("functions", 0, 1);
    cancel.check()?;

    let func_of = |a: usize| -> (usize, usize) {
        let i = starts.partition_point(|&s| s <= a);
        if i > 0 {
            let start = starts[i - 1];
            let end = if i < starts.len() {
                starts[i]
            } else {
                text_end
            };
            (start, end)
        } else if !starts.is_empty() {
            let lo = data_blocks
                .iter()
                .filter_map(|&(_, e)| if e <= a { Some(e) } else { None })
                .max()
                .unwrap_or(0);
            (lo, starts[0])
        } else {
            (a, a + 4)
        }
    };

    let mut funcs: Vec<(usize, usize)> = kinds
        .iter()
        .filter_map(|(&a, k)| {
            if *k == SiteKind::X18 {
                Some(func_of(a))
            } else {
                None
            }
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let mut far_into: Vec<(u64, u64)> = Vec::new();
    if funcs.iter().any(|&(fa, fb)| fb - fa > BIG_FN) {
        let sites18: Vec<usize> = kinds
            .iter()
            .filter_map(|(&a, k)| if *k == SiteKind::X18 { Some(a) } else { None })
            .collect();
        let mut split_funcs = Vec::new();
        for (fa, fb) in funcs {
            if fb - fa <= BIG_FN {
                split_funcs.push((fa, fb));
                continue;
            }
            let (cuts_idx, far_edges) = accel::pieces(&img, fa, fb, PIECE as u32, PIECE_B)
                .ok_or_else(|| {
                    PolarError::InvalidInput(format!("pieces failed {fa:#x}..{fb:#x}"))
                })?;
            let n = (fb - fa) / 4;
            let mut bounds = Vec::with_capacity(cuts_idx.len() + 2);
            bounds.push(0usize);
            for c in cuts_idx {
                bounds.push(c as usize);
            }
            bounds.push(n);
            let ps: Vec<(usize, usize)> = bounds
                .windows(2)
                .map(|w| (fa + 4 * w[0], fa + 4 * w[1]))
                .collect();
            far_into.extend(far_edges);
            for &(p, q) in &ps {
                if sites18.partition_point(|&x| x < p) < sites18.partition_point(|&x| x < q) {
                    split_funcs.push((p, q));
                }
            }
            let _ = log.emit_line(&format!(
                "function {fa:#x}..{fb:#x} ({:.2} MB, no unwind entries) analysed in {} pieces",
                (fb - fa) as f64 / (1024.0 * 1024.0),
                ps.len()
            ));
        }
        funcs = split_funcs;
    }

    let function_ends: HashMap<usize, usize> = code::fde_ranges(&img)?.into_iter().collect();
    let x18_sorted: Vec<usize> = x18.iter().copied().collect();
    let mut cand_funcs = Vec::new();
    let mut any_br18 = false;
    for &(fa, fb) in &funcs {
        let (need, has_br18) =
            fn_needs_disasm(&img, fa, fb, function_ends.contains_key(&fa), &x18_sorted);
        if need {
            cand_funcs.push((fa, fb));
            if has_br18 {
                any_br18 = true;
            }
        }
    }

    let fde_starts: BTreeSet<usize> = starts.iter().copied().collect();
    let (entries_in, pads_at) = if any_br18 {
        (
            branch_entries(&img, &code_ranges, &funcs),
            code::landing_pads(&img),
        )
    } else {
        (BTreeMap::new(), BTreeMap::new())
    };

    let ctx = AnalyseCtx {
        img: &img,
        function_ends: &function_ends,
        fde_starts: &fde_starts,
        entries_in: &entries_in,
        pads_at: &pads_at,
        func_of: &func_of,
    };

    let fn_results: Vec<FnAnalysis> = if cand_funcs.is_empty() {
        Vec::new()
    } else if workers < 2 || cand_funcs.len() < 2 {
        let total = cand_funcs.len();
        let mut out = Vec::with_capacity(total);
        for (i, &(fa, fb)) in cand_funcs.iter().enumerate() {
            cancel.check()?;
            out.push(analyse_fn(fa, fb, &ctx, &mut md)?);
            prog.report("functions", i + 1, total);
        }
        out
    } else {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(workers.min(cand_funcs.len()))
            .build()
            .map_err(|e| PolarError::InvalidInput(format!("rayon pool: {e}")))?;
        let res: Result<Vec<FnAnalysis>> = pool.install(|| {
            cand_funcs
                .par_iter()
                .map_init(
                    || Arm64Disasm::new(true),
                    |md_res, &(fa, fb)| {
                        cancel.check()?;
                        let md_w = match md_res {
                            Ok(m) => m,
                            Err(e) => return Err(PolarError::InvalidInput(e.to_string())),
                        };
                        analyse_fn(fa, fb, &ctx, md_w)
                    },
                )
                .collect()
        });
        // `par_iter().collect()` preserves input index order (deterministic ascending address order).
        res?
    };

    let reconstruct = |addrs: &[u64], md_r: &mut Arm64Disasm| -> Result<Vec<Arm64Insn>> {
        let mut out = Vec::with_capacity(addrs.len());
        for &a in addrs {
            let w = rd32(&img, a as usize);
            let ins = md_r.disasm_word(w, a).ok_or_else(|| {
                PolarError::InvalidInput(format!("reconstruct disasm fail {a:#x}"))
            })?;
            out.push(ins);
        }
        Ok(out)
    };

    let mut done: BTreeSet<usize> = BTreeSet::new();
    let mut windows: Vec<Vec<Arm64Insn>> = Vec::new();
    let mut split_windows: Vec<(Vec<Arm64Insn>, Vec<Arm64Insn>)> = Vec::new();
    let mut split_mid: BTreeSet<u64> = BTreeSet::new();
    let mut newly_accepted: BTreeSet<u64> = BTreeSet::new();
    let mut selects: BTreeMap<usize, (x18::SelectX18Args, u32)> = BTreeMap::new();
    let mut jumps: BTreeMap<usize, (u64, usize)> = BTreeMap::new();
    let mut tabjumps: BTreeMap<usize, Vec<u64>> = BTreeMap::new();
    let mut tailcalls: BTreeSet<usize> = BTreeSet::new();
    let mut retries: Vec<Vec<(Vec<Arm64Insn>, Option<u64>)>> = Vec::new();
    let mut rmid_all: BTreeSet<u64> = BTreeSet::new();
    let mut solved: BTreeMap<(usize, usize), jump_solver::SolveResult> = BTreeMap::new();

    for res in fn_results {
        for waddrs in &res.windows {
            windows.push(reconstruct(waddrs, &mut md)?);
        }
        for (a1, a2) in &res.splits {
            split_windows.push((reconstruct(a1, &mut md)?, reconstruct(a2, &mut md)?));
        }
        split_mid.extend(res.split_mid);
        done.extend(res.done.into_iter().map(|a| a as usize));
        newly_accepted.extend(res.newly_accepted);
        for (a, v) in res.selects {
            selects.insert(a as usize, v);
        }
        for (a, v) in res.jumps {
            jumps.insert(a as usize, v);
        }
        for (a, v) in res.tabjumps {
            tabjumps.insert(a as usize, v);
        }
        tailcalls.extend(res.tailcalls.into_iter().map(|a| a as usize));
        for (rb0, next0, rb1, next1) in &res.retries {
            retries.push(vec![
                (reconstruct(rb0, &mut md)?, *next0),
                (reconstruct(rb1, &mut md)?, Some(*next1)),
            ]);
        }
        rmid_all.extend(res.rmid);
        if let Some(s) = res.solved {
            solved.insert(res.range, s);
        }
    }

    if !far_into.is_empty() {
        let mut win_mid: BTreeSet<u64> = windows
            .iter()
            .flat_map(|w| w.iter().skip(1).map(|x| x.address))
            .collect();
        win_mid.extend(split_mid.iter().copied());
        for &(at, to) in &far_into {
            if win_mid.contains(&to) || rmid_all.contains(&to) {
                return Err(PolarError::InvalidInput(format!(
                    "far branch into a window or retry block {at:x}"
                )));
            }
        }
        for (&at, tgt) in &tabjumps {
            if tgt
                .iter()
                .any(|t| win_mid.contains(t) || rmid_all.contains(t))
            {
                return Err(PolarError::InvalidInput(format!(
                    "jump table target into a window or retry block {at:x}"
                )));
            }
        }
    } else if !split_mid.is_empty() {
        for (&at, tgt) in &tabjumps {
            if tgt.iter().any(|t| split_mid.contains(t)) {
                return Err(PolarError::InvalidInput(format!(
                    "jump table target into window {at:x}"
                )));
            }
        }
    }

    for w in &windows {
        if newly_accepted.contains(&w[0].address)
            && !w.windows(2).all(|p| p[1].address == p[0].address + 4)
        {
            return Err(PolarError::InvalidInput(format!(
                "noncontiguous window {:x}",
                w[0].address
            )));
        }
    }
    let mut new_mid: BTreeSet<u64> = windows
        .iter()
        .filter(|w| newly_accepted.contains(&w[0].address))
        .flat_map(|w| w.iter().skip(1).map(|x| x.address))
        .collect();
    new_mid.extend(split_mid.iter().copied());

    // Re-prove functions targeted from jump tables in other functions.
    let range_of = |a: usize| -> Option<(usize, usize)> {
        let i = funcs.partition_point(|&(fa, _)| fa <= a);
        if i > 0 && a < funcs[i - 1].1 {
            Some(funcs[i - 1])
        } else {
            None
        }
    };
    let mut outside: BTreeMap<(usize, usize), BTreeSet<u64>> = BTreeMap::new();
    for (&at, tgt) in &tabjumps {
        let r_at = range_of(at);
        for &t in tgt {
            if let Some(r) = range_of(t as usize) {
                if Some(r) != r_at {
                    outside.entry(r).or_default().insert(t);
                }
            }
        }
    }
    for (&at, &(b, width)) in &jumps {
        let Some(r0) = range_of(at) else { continue };
        for i in 0..width {
            let t = b + 4 * (i as u64);
            if let Some(r) = range_of(t as usize) {
                if r != r0 {
                    outside.entry(r).or_default().insert(t);
                }
            }
        }
    }
    for ((fa, fb), ts) in outside {
        let Some((before, _)) = solved.get(&(fa, fb)) else {
            continue;
        };
        let insl = md.disasm_range_skip_invalid(&img[fa..fb], fa as u64);
        let entries: Vec<u64> = entries_in
            .get(&(fa, fb))
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        let out_vec: Vec<u64> = ts.into_iter().collect();
        let landing: BTreeMap<usize, Vec<(usize, usize)>> = pads_at
            .range(fa..fb)
            .map(|(&a, r)| (a, r.clone()))
            .collect();
        let unwound = func_of(fa) == (fa, fb) && fde_starts.contains(&fa);
        let (found, _) =
            jump_solver::solve(&insl, &img, &md, &entries, &out_vec, &landing, unwound);
        for &at in before.keys() {
            if let Some(prev_tgt) = tabjumps.get(&(at as usize)) {
                let prev_set: BTreeSet<u64> = prev_tgt.iter().copied().collect();
                let new_set: BTreeSet<u64> = found
                    .get(&at)
                    .map(|v| v.iter().copied().collect())
                    .unwrap_or_default();
                if new_set != prev_set {
                    return Err(PolarError::InvalidInput(format!(
                        "jump table {at:x}: an entry from another function is not proved"
                    )));
                }
            }
        }
    }

    if !new_mid.is_empty() {
        for &(start, end) in &code_ranges {
            let end = end.min(img.len());
            let mut at = start;
            while at + 4 <= end {
                let w = rd32(&img, at);
                let t = w >> 24;
                let d_opt: Option<i64> = if (t == 0x54 && (w & 0x10) == 0) || (t & 0x7E) == 0x34 {
                    let mut d = i64::from((w >> 5) & 0x7FFFF);
                    d -= (d & 0x40000) << 1;
                    Some(d)
                } else if (t & 0x7E) == 0x36 {
                    let mut d = i64::from((w >> 5) & 0x3FFF);
                    d -= (d & 0x2000) << 1;
                    Some(d)
                } else if (t & 0x7C) == 0x14 {
                    let mut d = i64::from(w & 0x03FF_FFFF);
                    d -= (d & 0x0200_0000) << 1;
                    Some(d)
                } else {
                    None
                };
                if let Some(d) = d_opt {
                    let dest_i = at as i64 + 4 * d;
                    if dest_i >= 0
                        && new_mid.contains(&(dest_i as u64))
                        && func_of(at) != func_of(dest_i as usize)
                    {
                        return Err(PolarError::InvalidInput(format!(
                            "branch into window from another function {at:x}"
                        )));
                    }
                }
                at += 4;
            }
        }
    }

    // ---- Emit windows & retries ----
    for wseg in &windows {
        emitter.use_area(wseg[0].address as usize);
        let (st, lo, _hi) = emitter.site_window(wseg, &mut md, &mut img)?;
        emitter.stat("window");
        emitter.put_branch(lo as usize, st, &mut img)?;
    }
    for parts in &retries {
        let head = parts[0].0[0].address as usize;
        emitter.use_area(head);
        let st = emitter.site_retry_window(parts, &mut md, &mut img)?;
        emitter.stat("retry_window");
        emitter.put_branch(head, st, &mut img)?;
    }

    // ---- Phase: sites ----
    lap("sites");
    prog.report("sites", 0, 1);
    cancel.check()?;
    let total_kinds = kinds.len();
    for (n_site, (&a, &kind)) in kinds.iter().enumerate() {
        if (n_site & 0x3FFF) == 0 {
            cancel.check()?;
            prog.report("sites", n_site, total_kinds);
        }
        if done.contains(&a) {
            continue;
        }
        emitter.use_area(a);
        let ins = md
            .disasm_word(rd32(&img, a), a as u64)
            .ok_or_else(|| PolarError::InvalidInput(format!("disasm fail at site {a:#x}")))?;
        let st = match kind {
            SiteKind::X18 => {
                let m = ins.mnemonic.as_str();
                if m == "br" && tailcalls.contains(&a) {
                    let s = emitter.site_br_call()?;
                    emitter.stat("br_call");
                    s
                } else if m == "br" {
                    let s = if let Some(tgt) = tabjumps.get(&a) {
                        emitter.site_br_tab(tgt, &mut img)?
                    } else if let Some(&(b, c)) = jumps.get(&a) {
                        emitter.site_br(b, c, &mut img)?
                    } else {
                        return Err(PolarError::InvalidInput(format!("jump table {a:x}")));
                    };
                    emitter.stat("br");
                    s
                } else if matches!(m, "cbz" | "cbnz" | "tbz" | "tbnz") {
                    let s = emitter.site_cond(&ins, &mut md, &mut img)?;
                    emitter.stat("cond");
                    s
                } else if matches!(m, "adr" | "adrp") {
                    let s = emitter.site_pcrel(&ins, &mut img)?;
                    emitter.stat("pcrel");
                    s
                } else if m == "blr" {
                    let s = emitter.site_blr(&ins)?;
                    emitter.stat("blr");
                    s
                } else if ins.op_str.starts_with("sp,") || ins.op_str.starts_with("wsp,") {
                    let s = emitter.site_sp(&ins, &mut md, &mut img)?;
                    emitter.stat("sp");
                    s
                } else if casp_pair18(&ins) {
                    let s = emitter.site_casp(&ins, &mut md, &mut img)?;
                    emitter.stat("casp");
                    s
                } else if let Some(&(args, temp)) = selects.get(&a) {
                    let s = emitter.site_select(&ins, args, temp, &mut img)?;
                    emitter.stat("select");
                    s
                } else if matches!(m, "ret" | "b" | "bl")
                    || (m == "ldr" && !ins.op_str.contains('['))
                {
                    return Err(PolarError::InvalidInput(format!(
                        "{a:x} {m} {}",
                        ins.op_str
                    )));
                } else {
                    let s = emitter.site_plain(&ins, &mut md, &mut img)?;
                    emitter.stat("plain");
                    s
                }
            }
            SiteKind::TpidrR => {
                let s = emitter.site_sysreg_read(&ins, KeyKind::Ktls, &mut img)?;
                emitter.stat("tpidr_r");
                s
            }
            SiteKind::TpidrroR => {
                let s = emitter.site_sysreg_read(&ins, KeyKind::Ktlr, &mut img)?;
                emitter.stat("tpidrro_r");
                s
            }
            SiteKind::TpidrW => {
                let s = emitter.site_tpidr_write(&ins, &mut img)?;
                emitter.stat("tpidr_w");
                s
            }
            SiteKind::Svc(arg) => {
                let s = emitter.site_gate(&ins, "svc", arg, &mut img)?;
                emitter.stat("svc");
                s
            }
            SiteKind::Cntpct(arg) => {
                let s = emitter.site_gate(&ins, "cntpct", arg, &mut img)?;
                emitter.stat("cntpct");
                s
            }
            SiteKind::Cntvct(arg) => {
                let s = emitter.site_gate(&ins, "cntvct", arg, &mut img)?;
                emitter.stat("cntvct");
                s
            }
            SiteKind::SpAlign(arg) => {
                let s = emitter.site_sp_align(&ins, arg, &mut img)?;
                emitter.stat("sp_align");
                s
            }
            SiteKind::Ctr(arg) => {
                if arg == 18 {
                    let s = emitter.site_slot_copy(
                        &ins,
                        SlotCopySrc::Word(0xD2A0_0080 | 15),
                        KeyKind::K18,
                        &mut img,
                    )?;
                    emitter.stat("ctr");
                    s
                } else {
                    wr32(&mut img, a, 0xD2A0_0080 | arg);
                    emitter.stat("ctr");
                    continue;
                }
            }
        };
        emitter.put_branch(a, st, &mut img)?;
    }

    // ---- Observation gates (registered + region_gates + stdalloc_gates + hooks) ----
    let mut obs = hooks.pre_region_obs(&cfg.name, &build_id);
    for entry in &obs {
        let w = rd32(&img, entry.offset);
        if format!("{w:08x}") != entry.orig_word_hex {
            return Err(PolarError::InvalidInput(format!(
                "observation gate original instruction mismatch {:#x}: {w:08x}",
                entry.offset
            )));
        }
        if entry.offset >= text_end
            || kinds.contains_key(&entry.offset)
            || windows.iter().any(|wseg| {
                let lo = wseg[0].address as usize;
                let hi = wseg.last().map_or(lo, |x| x.address as usize + 4);
                lo <= entry.offset && entry.offset < hi
            })
        {
            return Err(PolarError::InvalidInput(format!(
                "observation gate conflicts with a rewrite site {:#x}",
                entry.offset
            )));
        }
        emitter.use_area(entry.offset);
        let st = emitter.site_obs(entry.offset, entry.oid, w, entry.replay, &mut md, &mut img)?;
        emitter.put_branch(entry.offset, st, &mut img)?;
        emitter.stat("obs");
    }

    let (mut region_obs, why_not) = region_gates(&img, text_end, &kinds, &windows, &mut md);
    if let Some(why) = why_not {
        let _ = log.emit_line(&format!("{}: no address region gates: {why}", cfg.name));
    }
    region_obs.extend(stdalloc_gates(
        &img,
        text_end,
        &kinds,
        &windows,
        &cfg.name,
        &mut |msg| {
            let _ = log.emit_line(msg);
        },
    ));
    region_obs.extend(hooks.extra_region_obs_mut(&mut img, &cfg.name, &build_id));

    // Optional sead check (only activates if DM_GAME profile has `fps_decouple sead`).
    if cfg.name == "main" {
        let _ = OBS_SEAD_RATE;
    }

    for entry in &region_obs {
        let w = u32::from_str_radix(&entry.orig_word_hex, 16).unwrap_or(0);
        emitter.use_area(entry.offset);
        let st = emitter.site_obs(entry.offset, entry.oid, w, entry.replay, &mut md, &mut img)?;
        emitter.put_branch(entry.offset, st, &mut img)?;
        emitter.stat("obs");
    }
    obs.extend(region_obs);

    // ---- Frame step & stubs hooks ----
    let fs_state_off = if needs_state_page {
        let off = key_page_off + 0x4000;
        if far {
            image_size = off + 0x4000;
        }
        off
    } else {
        0
    };
    let scratch_slot = if scratch_bytes > 0 {
        if 0x100 + scratch_bytes > 0x4000 {
            return Err(PolarError::InvalidInput(format!(
                "requested TIMING_PAGE scratch ({scratch_bytes:#x} bytes) exceeds 16 KiB page"
            )));
        }
        fs_state_off + 0x100
    } else {
        0
    };
    let (
        render_scale,
        step_max,
        fs_capabilities,
        oot_patches,
        la_patches,
        eow_patches,
        tr1_patches,
        tr2_patches,
        totk_patches,
    ) = {
        let mut sctx = StubCtx {
            emitter: &mut emitter,
            img: &mut img,
            orig_text: &orig_text,
            kinds: &kinds,
            windows: &windows,
            cuts: &mut cuts,
            state_off: fs_state_off,
            scratch: scratch_slot,
            render_scale: 0,
            step_max: 0,
            base: 0,
            others: BTreeMap::new(),
            capabilities: BTreeSet::new(),
            build_id: build_id_full.clone(),
            oot_patches: 0,
            la_patches: 0,
            eow_patches: 0,
            tr1_patches: 0,
            tr2_patches: 0,
            totk_patches: 0,
            fps_ready: false,
        };
        hooks.emit_stubs(&mut sctx)?;
        (
            sctx.render_scale,
            sctx.step_max,
            sctx.capabilities,
            sctx.oot_patches,
            sctx.la_patches,
            sctx.eow_patches,
            sctx.tr1_patches,
            sctx.tr2_patches,
            sctx.totk_patches,
        )
    };

    // ---- Phase: spin ----
    lap("spin");
    prog.report("spin", 0, 1);
    cancel.check()?;
    let mut spin_touched: BTreeSet<usize> = BTreeSet::new();
    spin_touched.extend(kinds.keys().copied());
    spin_touched.extend(done.iter().copied());
    for entry in &obs {
        spin_touched.insert(entry.offset);
    }
    for (off, ob, _, _) in &cuts {
        let byte_len = ob.len() / 2;
        let mut o = *off;
        while o < off + byte_len {
            spin_touched.insert(o);
            o += 4;
        }
    }

    let spin_regions: Vec<SpinRegion> = find_spin_regions(
        &img,
        text_end,
        &spin_cand,
        &data_blocks,
        &spin_touched,
        workers,
        cancel,
        |d, t| prog.report("spin", d, t),
    )?;
    let spin_sites: Vec<(usize, Vec<usize>, usize)> = spin_regions
        .iter()
        .map(|g| {
            let bes: Vec<usize> = g.valid.iter().copied().collect();
            let ins_count: usize = g.region.iter().map(|a| g.nodes[a].ins.len()).sum();
            (g.head_t, bes, ins_count)
        })
        .collect();
    for g in &spin_regions {
        emitter.spin_emit(g, &md, &mut img)?;
    }
    if env.get("DM_SPIN_LIST").is_some_and(|s| !s.is_empty()) {
        for (t, bes, n) in &spin_sites {
            let bes_s = bes
                .iter()
                .map(|b| format!("{b:#x}"))
                .collect::<Vec<_>>()
                .join(" ");
            let _ = log.emit_line(&format!(
                "{} spin wait {t:#x} ({n} instructions), back-edges {bes_s}",
                cfg.name
            ));
        }
    }

    // ---- Phase: write ----
    lap("write");
    prog.report("write", 0, 1);
    cancel.check()?;

    let back_len = (emitter.patch_back.len() + 0x3FFF) & !0x3FFF;
    if far {
        if big_text && emitter.patch_front.len() > front - 0x4000 && front_override.is_none() {
            let need = (emitter.patch_front.len() + 0x4000 + 0xFFFF) & !0xFFFF;
            let _ = log.emit_line(&format!(
                "{}: patch area of {:#x} bytes does not fit in {front:#x} before the base; rewriting again with {need:#x}",
                cfg.name,
                emitter.patch_front.len()
            ));
            return rewrite_file_with_front(cfg, hooks, env, log, cancel, workers, Some(need));
        }
        if emitter.patch_front.len() > front - 0x4000 {
            return Err(PolarError::InvalidInput(format!(
                "patch area of {:#x} bytes does not fit in the {front:#x} before the base",
                emitter.patch_front.len()
            )));
        }
        if two {
            if image_size > back_off {
                return Err(PolarError::InvalidInput(
                    "back patch area overlaps the key page or the frame step page".to_owned(),
                ));
            }
            image_size = back_off + back_len;
        }
    }

    fs::create_dir_all(&cfg.outdir)
        .map_err(|e| PolarError::io(cfg.outdir.display().to_string(), e))?;
    let p = |ext: &str| cfg.outdir.join(format!("{}.{ext}", cfg.name));

    // Write <name>.patched.bin via streaming BufWriter (avoids duplicating 100+ MB image in RAM).
    let patch_bytes = emitter.patch_front.len() + emitter.patch_back.len();
    let back_bytes = emitter.patch_back.len();
    {
        use std::io::{BufWriter, Write as _};
        let patched_path = p("patched.bin");
        let file = fs::File::create(&patched_path)
            .map_err(|e| PolarError::io(patched_path.display().to_string(), e))?;
        let mut w = BufWriter::with_capacity(256 * 1024, file);
        let write_zeros = |w: &mut BufWriter<fs::File>, mut n: usize| -> Result<()> {
            static ZERO_BUF: [u8; 64 * 1024] = [0u8; 64 * 1024];
            while n > 0 {
                let chunk = n.min(ZERO_BUF.len());
                w.write_all(&ZERO_BUF[..chunk])
                    .map_err(|e| PolarError::io(patched_path.display().to_string(), e))?;
                n -= chunk;
            }
            Ok(())
        };
        w.write_all(&img)
            .map_err(|e| PolarError::io(patched_path.display().to_string(), e))?;
        if far {
            write_zeros(&mut w, file_image_len.saturating_sub(img.len()))?;
            w.write_all(&emitter.patch_front)
                .map_err(|e| PolarError::io(patched_path.display().to_string(), e))?;
            if two {
                let pad_front = emitter.patch_front.len().wrapping_neg() & 0x3FFF;
                write_zeros(&mut w, pad_front)?;
                w.write_all(&emitter.patch_back)
                    .map_err(|e| PolarError::io(patched_path.display().to_string(), e))?;
                write_zeros(&mut w, back_len.saturating_sub(emitter.patch_back.len()))?;
            }
        } else {
            let patch_off_u = patch_off as usize;
            write_zeros(&mut w, patch_off_u.saturating_sub(img.len()))?;
            w.write_all(&emitter.patch_front)
                .map_err(|e| PolarError::io(patched_path.display().to_string(), e))?;
        }
        w.flush()
            .map_err(|e| PolarError::io(patched_path.display().to_string(), e))?;
    }

    // Write <name>.exefs.tsv (or remove stale)
    let exefs_path = p("exefs.tsv");
    if !exefs_baked.is_empty() {
        let ex_dirs = exefs_patch::split_dirs(env.get("DM_EXEFS_PATCHES"));
        let mut s = format!(
            "# {} {}: ExeFS code patches baked in by patch_nso.py (exefs_patch.py): fnv64 of the file, its name, its path\n",
            cfg.name, build_id
        );
        for f in &exefs_baked {
            let disp = exefs_patch::display_name(&f.path, &ex_dirs);
            s.push_str(&format!("{}\t{disp}\t{}\n", f.fnv64, f.path));
        }
        fs::write(&exefs_path, s)
            .map_err(|e| PolarError::io(exefs_path.display().to_string(), e))?;
    } else if exefs_path.exists() {
        let _ = fs::remove_file(&exefs_path);
    }

    // Write <name>.fixups.tsv
    {
        let mut s = String::new();
        s.push_str(&format!("# PATCH_OFF\t{}\n", fmt_hex_i64(patch_off)));
        s.push_str(&format!("# KEY_PAGE_OFF\t{key_page_off:#x}\n"));
        s.push_str("# KEY_PAGE_SIZE\t0x4000\n");
        s.push_str(&format!("# TEXT_END\t{text_end:#x}\n"));
        s.push_str(&format!("# RO_OFF\t{ro_off:#x}\n"));
        s.push_str(&format!("# DATA_OFF\t{data_off:#x}\n"));
        if far {
            s.push_str(&format!("# IMAGE_SIZE\t{image_size:#x}\n"));
            s.push_str(&format!("# FILE_IMAGE_LEN\t{file_image_len:#x}\n"));
        }
        if two {
            s.push_str(&format!("# BACK_OFF\t{back_off:#x}\n"));
            s.push_str(&format!("# BACK_LEN\t{back_len:#x}\n"));
        }
        s.push_str("# KEY_K18_IDX\t0\n");
        s.push_str("# KEY_KTLS_IDX\t1\n");
        s.push_str("# KEY_KTLR_IDX\t2\n");
        s.push_str("# KEY_KGATE_IDX\t3\n");
        if cfg.target == RewriteTarget::Android {
            s.push_str("# TARGET_ANDROID\t1\n");
        }
        if fs_state_off != 0 {
            s.push_str(&format!("# FPS_STATE_OFF\t{fs_state_off:#x}\n"));
        }
        if oot_patches != 0 {
            s.push_str("# OOT_PATCHES\t1\n");
        }
        if la_patches != 0 {
            s.push_str("# LA_PATCHES\t1\n");
        }
        if eow_patches != 0 {
            s.push_str("# EOW_PATCHES\t1\n");
        }
        if tr1_patches != 0 {
            s.push_str("# TR1_PATCHES\t1\n");
        }
        if tr2_patches != 0 {
            s.push_str("# TR2_PATCHES\t1\n");
        }
        if totk_patches != 0 {
            s.push_str("# TOTK_PATCHES\t1\n");
        }
        for (k, v) in hooks.extra_fixup_lines() {
            s.push_str(&format!("# {k}\t{v}\n"));
        }
        if render_scale != 0 {
            if !(1..=9).contains(&render_scale) {
                return Err(PolarError::InvalidInput(format!(
                    "render scale stub: ctx.render_scale must be 1..=9: {render_scale}"
                )));
            }
            s.push_str(&format!("# RENDER_SCALE\t{render_scale}\n"));
        }
        if step_max != 0 {
            if !(1..=3).contains(&step_max) {
                return Err(PolarError::InvalidInput(format!(
                    "frame step stub: ctx.step_max must be 1..=3: {step_max}"
                )));
            }
            s.push_str(&format!("# STEP_MAX\t{step_max}\n"));
        }
        if cfg.name == "main" {
            let mut all_caps = fs_capabilities;
            all_caps.extend(hooks.capabilities(&cfg.name, &build_id));
            for cap in all_caps {
                s.push_str(&format!("# {cap}\t1\n"));
            }
        }
        s.push_str(&format!("# BUILD_ID\t{build_id}\n"));
        fs::write(p("fixups.tsv"), s)
            .map_err(|e| PolarError::io(p("fixups.tsv").display().to_string(), e))?;
    }

    // Write <name>.gates.tsv
    {
        let mut s = String::new();
        for g in &emitter.gates {
            s.push_str(&format!(
                "{}\t{}\t{}\t{:#x}\n",
                fmt_hex_i64(g.ret),
                g.kind,
                g.arg,
                g.orig
            ));
        }
        fs::write(p("gates.tsv"), s)
            .map_err(|e| PolarError::io(p("gates.tsv").display().to_string(), e))?;
    }

    // Write <name>.sites.tsv
    {
        let mut s = String::new();
        for (&a, &k) in &kinds {
            if !done.contains(&a) {
                s.push_str(&format!("{a:#x}\t{}\n", k.name()));
            }
        }
        for wseg in &windows {
            let lo = wseg[0].address;
            let hi = wseg.last().map_or(lo, |x| x.address + 4);
            s.push_str(&format!("{lo:#x}\tW\t{hi:#x}\n"));
        }
        for (seg1, seg2) in &split_windows {
            let lo1 = seg1[0].address;
            let hi1 = seg1.last().map_or(lo1, |x| x.address + 4);
            let lo2 = seg2[0].address;
            let hi2 = seg2.last().map_or(lo2, |x| x.address + 4);
            s.push_str(&format!("{lo1:#x}\tW\t{hi1:#x}\t{lo2:#x}\t{hi2:#x}\n"));
        }
        for (&a, &(b, c)) in &jumps {
            s.push_str(&format!("{a:#x}\tJ\t{b:#x}\t{c}\n"));
        }
        for (&a, tgt) in &tabjumps {
            let ts = tgt
                .iter()
                .map(|t| format!("{t:#x}"))
                .collect::<Vec<_>>()
                .join(" ");
            s.push_str(&format!("{a:#x}\tT\t{ts}\n"));
        }
        for (t, bes, _) in &spin_sites {
            let bs = bes
                .iter()
                .map(|b| format!("{b:#x}"))
                .collect::<Vec<_>>()
                .join(" ");
            s.push_str(&format!("{t:#x}\tS\t{bs}\n"));
        }
        fs::write(p("sites.tsv"), s)
            .map_err(|e| PolarError::io(p("sites.tsv").display().to_string(), e))?;
    }

    // Write <name>.cuts.tsv
    {
        let mut s = format!("# BUILD_ID\t{build_id}\n");
        for (off, ob, nb, why) in &cuts {
            s.push_str(&format!("{off:#x}\t{ob}\t{nb}\t{why}\n"));
        }
        fs::write(p("cuts.tsv"), s)
            .map_err(|e| PolarError::io(p("cuts.tsv").display().to_string(), e))?;
    }

    // Write <name>.changed.tsv
    {
        let runs = changed_runs(
            &img,
            &orig_text,
            text_end,
            &ordered,
            &windows,
            &split_windows,
            &spin_regions,
        );
        let mut s = format!("# BUILD_ID\t{build_id}\n");
        for (off, n) in runs {
            s.push_str(&format!("{off:#x}\t{n:#x}\n"));
        }
        fs::write(p("changed.tsv"), s)
            .map_err(|e| PolarError::io(p("changed.tsv").display().to_string(), e))?;
    }

    // Write <name>.obs.tsv
    {
        let mut s = format!("# BUILD_ID\t{build_id}\n");
        for entry in &obs {
            s.push_str(&format!(
                "{:#x}\t{}\t{}\t{}\n",
                entry.offset, entry.oid, entry.orig_word_hex, entry.why
            ));
        }
        fs::write(p("obs.tsv"), s)
            .map_err(|e| PolarError::io(p("obs.tsv").display().to_string(), e))?;
    }

    lap("done");
    let order = ["load", "x18", "scan", "functions", "sites", "spin", "write"];
    let timing_s = order
        .iter()
        .map(|k| format!("{k} {:.1}s", times.get(k).copied().unwrap_or(0.0)))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = log.emit_line(&format!(
        "{} timing (rust): {timing_s} (total {:.1}s)",
        cfg.name,
        t0.elapsed().as_secs_f64()
    ));
    let _ = log.emit_line(&format!(
        "{} {:?} cuts {} obs {} patch {} PATCH_OFF {} slot_refs {} gates {}",
        cfg.name,
        emitter.stats,
        cuts.len(),
        obs.len(),
        patch_bytes,
        fmt_hex_i64(patch_off),
        emitter.fix_count,
        emitter.gates.len()
    ));
    if !data_blocks.is_empty() {
        let dbs = data_blocks
            .iter()
            .map(|(s, e)| format!("{s:#x}..{e:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = log.emit_line(&format!("{} data blocks left alone: {dbs}", cfg.name));
    }

    Ok(RewriteResult {
        build_id,
        patch_off,
        back_off: back_off as i64,
        key_page_off,
        patch_bytes,
        back_bytes,
        stats: emitter.stats,
        cuts_count: cuts.len(),
        obs_count: obs.len(),
        gates_count: emitter.gates.len(),
        slot_refs: emitter.fix_count,
    })
}

/// Compute contiguous `(offset, length)` runs of text words modified by rewriting
/// (excluding ordering-only `exclusive_ordered` upgrades; including window & spin copies).
pub fn changed_runs(
    img: &[u8],
    orig_text: &[u8],
    text_end: usize,
    ordered: &BTreeSet<usize>,
    windows: &[Vec<Arm64Insn>],
    split_windows: &[(Vec<Arm64Insn>, Vec<Arm64Insn>)],
    spin_regions: &[SpinRegion],
) -> Vec<(usize, usize)> {
    let mut words = BTreeSet::new();
    let mut o = 0usize;
    while o < text_end {
        let end = (o + 0x1000).min(text_end);
        if img[o..end] != orig_text[o..end] {
            let mut w = o;
            while w + 4 <= end {
                if img[w..w + 4] != orig_text[w..w + 4] {
                    let is_order_only =
                        ordered.contains(&w) && rd32(img, w) == (rd32(orig_text, w) | 0x8000);
                    if !is_order_only {
                        words.insert(w);
                    }
                }
                w += 4;
            }
        }
        o = end;
    }
    for wseg in windows {
        let lo = wseg[0].address as usize;
        let hi = wseg.last().map_or(lo, |x| x.address as usize + 4);
        let mut a = lo;
        while a < hi {
            words.insert(a);
            a += 4;
        }
    }
    for (seg1, seg2) in split_windows {
        for seg in [seg1, seg2] {
            let lo = seg[0].address as usize;
            let hi = seg.last().map_or(lo, |x| x.address as usize + 4);
            let mut a = lo;
            while a < hi {
                words.insert(a);
                a += 4;
            }
        }
    }
    for g in spin_regions {
        for &a in &g.region {
            let n = &g.nodes[&a];
            for i in 0..n.ins.len() {
                let off = (a as isize + 4 * (i as isize - n.pre as isize)) as usize;
                words.insert(off);
            }
        }
    }
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for w in words {
        if let Some(last) = runs.last_mut() {
            if last.0 + last.1 == w {
                last.1 += 4;
                continue;
            }
        }
        runs.push((w, 4));
    }
    runs
}
