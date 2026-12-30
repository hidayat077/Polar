//! Full Android Vulkan shader library build orchestrator, `--check`, and `--publish-delta`
//! (port of `dm/gfx/tools/vk_android_build.py`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use polar_core::{game, CancelToken, EnvOverlay, LogSink, PolarError, Result, EXIT_ERR, EXIT_OK};
use polar_shader_split::key::KeySkip;
use polar_spv as spv;
use polar_xlate::{XlateBackend, XlateError, ENV_XLATE_BACKEND, ENV_XLATE_FALLBACK};
use rayon::prelude::*;
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::abi::{DmshAbi, VkAbi, KIND_IMG_POOL};
use crate::borrowed::{
    build_keys, hex_lower, job_for_in_memory, load_pairs, locate, tf_json_to_spv_streams, PackFile,
};
use crate::chain;
use crate::delta::{
    abi_digest, check_manifest, coverage, decompress_spirv, entry_hash, find_entry,
    format_manifest, library_hashes, library_hashes_for_keys, not_built_there, pack_header,
    pack_mod, parse_manifest, phone_keys, reuse_candidates, sha256_file, stamp_only, to_translate,
    verify_library_structure, zeroed_entry, Manifest, VkLibrary, ENTRY_POS_OFFSETS, MANIFEST_FILE,
    SELECTED_FILE,
};
use crate::facts;
use crate::ffi::{SpirvValidator, ValidateMode, ValidatorHandle, XlateRunner, ENV_VK_VALIDATE};
use crate::reflect::{
    classify, drv_reads, entry_parts, entry_parts_direct, facts_of, format_fresh_refl_json,
    format_reused_refl_json, format_tf_value_json, format_vk_build_json, inject_kind_num,
    kind_suffix, place, ps_variants, raw_res_json_field, storage_slots, tess_mode_of,
    write_index_json, HmmaVal, TessMode,
};
use crate::results::{
    cleanup_stale_tmps, encode_result_record, next_shard_seq, read_result_at, result_head_at,
    result_path, scan_results, sync_batch_results, sync_results, write_result_with_hash,
    ReadModule, ReadResultError, ResultHead, ResultIndex, ResultLoc, ShardSeq, ShardWriter,
    SHARD_FLUSH_BYTES,
};
use crate::tool_lock;

pub const GATHER_BIAS: u32 = 8;
const BLOB_MAX: u64 = 1u64 << 48;

/// Cumulative per-sub-stage timings (`AtomicU64` nanoseconds) printed once at the end of a build.
#[derive(Default)]
struct StageTimers {
    pkg_ns: AtomicU64,
    xlate_ns: AtomicU64,
    spv_ns: AtomicU64,
    val_ns: AtomicU64,
    zstd_ns: AtomicU64,
    write_r_ns: AtomicU64,
    sync_r_ns: AtomicU64,
    read_r_ns: AtomicU64,
    write_lib_ns: AtomicU64,
    check_lib_ns: AtomicU64,
}

impl StageTimers {
    #[inline]
    fn add(slot: &AtomicU64, start: Instant) {
        slot.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }

    #[inline]
    fn secs(slot: &AtomicU64) -> f64 {
        slot.load(Ordering::Relaxed) as f64 / 1_000_000_000.0
    }

    fn format_line(&self) -> String {
        format!(
            "shaders timing: pkg {:.2}s, xlate {:.2}s, spv {:.2}s, val {:.2}s, zstd {:.2}s, write_r {:.2}s, sync_r {:.2}s (thread sum); read_r {:.2}s, write_lib {:.2}s, check_lib {:.2}s (wall)",
            Self::secs(&self.pkg_ns),
            Self::secs(&self.xlate_ns),
            Self::secs(&self.spv_ns),
            Self::secs(&self.val_ns),
            Self::secs(&self.zstd_ns),
            Self::secs(&self.write_r_ns),
            Self::secs(&self.sync_r_ns),
            Self::secs(&self.read_r_ns),
            Self::secs(&self.write_lib_ns),
            Self::secs(&self.check_lib_ns),
        )
    }
}

/// Cooperative semaphore gating concurrent translator calls (`XLATE_GATE`).
pub struct XlateGate {
    state: Mutex<usize>,
    cvar: Condvar,
}

pub struct XlatePermit<'a> {
    gate: &'a XlateGate,
}

impl XlateGate {
    pub fn new(permits: usize) -> Self {
        Self {
            state: Mutex::new(permits.max(1)),
            cvar: Condvar::new(),
        }
    }

    pub fn acquire(&self, cancel: &CancelToken) -> Result<XlatePermit<'_>> {
        let mut avail = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        loop {
            cancel.check()?;
            if *avail > 0 {
                *avail -= 1;
                return Ok(XlatePermit { gate: self });
            }
            let (guard, _) = match self.cvar.wait_timeout(avail, Duration::from_millis(10)) {
                Ok(r) => r,
                Err(p) => p.into_inner(),
            };
            avail = guard;
        }
    }
}

impl Drop for XlatePermit<'_> {
    fn drop(&mut self) {
        let mut avail = match self.gate.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *avail += 1;
        self.gate.cvar.notify_one();
    }
}

/// Live thermal worker cap polled at most once per second from `DMSH_VK_WORKERS_FILE`
/// (matching `vk_android_build.py::Pool::active_limit`).
pub struct WorkersLimit {
    max_workers: usize,
    file: Option<PathBuf>,
    state: Mutex<(usize, Option<Instant>)>,
}

impl WorkersLimit {
    pub fn new(max_workers: usize, file: Option<PathBuf>) -> Self {
        let max_w = max_workers.max(1);
        Self {
            max_workers: max_w,
            file,
            state: Mutex::new((max_w, None)),
        }
    }

    pub fn active_limit(&self) -> usize {
        let Some(ref path) = self.file else {
            return self.max_workers;
        };
        let mut g = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let now = Instant::now();
        let should_poll = match g.1 {
            None => true,
            Some(prev) => now.duration_since(prev) >= Duration::from_secs(1),
        };
        if should_poll {
            g.1 = Some(now);
            if let Ok(text) = fs::read_to_string(path) {
                if let Ok(v) = text.trim().parse::<usize>() {
                    g.0 = v.clamp(1, self.max_workers);
                }
            }
        }
        g.0
    }
}

struct ProgressTracker {
    done: AtomicU64,
    total: AtomicU64,
    total_keys: u64,
    progress_file: Option<PathBuf>,
    lock: Mutex<Option<Instant>>,
    log: LogSink,
}

impl ProgressTracker {
    fn new(total_keys: usize, progress_file: Option<PathBuf>, log: LogSink) -> Self {
        Self {
            done: AtomicU64::new(0),
            total: AtomicU64::new(total_keys as u64),
            total_keys: total_keys as u64,
            progress_file,
            lock: Mutex::new(None),
            log,
        }
    }

    fn set_counts(&self, done: u64, total: u64) {
        self.done.store(done, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }

    fn sub_total(&self, n: u64) {
        self.total.fetch_sub(n, Ordering::Relaxed);
    }

    fn stage(&self, text: &str, every_secs: f64) {
        let mut last = match self.lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let now = Instant::now();
        if every_secs > 0.0 {
            if let Some(prev) = *last {
                if now.duration_since(prev).as_secs_f64() < every_secs {
                    return;
                }
            }
        }
        *last = Some(now);
        let _ = self.log.emit_stage(text);
    }

    fn progress(&self, stage_tok: &str, add: u64) {
        let _guard = match self.lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let done = self.done.fetch_add(add, Ordering::Relaxed) + add;
        let total = self.total.load(Ordering::Relaxed);
        let _ = self.log.emit_progress(done, total, Some(stage_tok));
        if let Some(ref p) = self.progress_file {
            let tmp = PathBuf::from(format!("{}.tmp", p.display()));
            let reused = self.total_keys.saturating_sub(total);
            let body = format!(
                "{{\"done\": {done}, \"total\": {total}, \"stage\": \"{}\", \"reused\": {reused}}}",
                stage_tok
            );
            if fs::write(&tmp, body).is_ok() {
                let _ = fs::rename(&tmp, p);
            }
        }
    }
}

/// Format an integer with comma thousands separators (`1,234,567`), matching Python `{n:,}`.
fn fmt_commas(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

fn expand_args(args: &[String]) -> Result<Vec<String>> {
    let mut out = Vec::with_capacity(args.len());
    for a in args {
        if let Some(path) = a.strip_prefix('@') {
            if !path.is_empty() {
                let text = fs::read_to_string(path)
                    .map_err(|e| PolarError::io(format!("reading key list {path}"), e))?;
                for l in text.lines() {
                    let t = l.trim();
                    if !t.is_empty() {
                        out.push(t.to_owned());
                    }
                }
                continue;
            }
        }
        out.push(a.clone());
    }
    Ok(out)
}

fn zstd_level(env: &EnvOverlay) -> i32 {
    match env.get_non_empty("DMSH_VK_ZSTD_LEVEL") {
        None => 19,
        Some(v) => v.trim().parse::<i32>().map_or(19, |n| n.clamp(1, 19)),
    }
}

fn pack_module(data: &[u8], raw_mode: bool, level: i32, vk: &VkAbi) -> (Vec<u8>, u8) {
    if raw_mode {
        return (data.to_vec(), vk.codec_raw);
    }
    match zstd::bulk::compress(data, level) {
        Ok(c) if c.len() < data.len() => (c, vk.codec_zstd),
        _ => (data.to_vec(), vk.codec_raw),
    }
}

/// Validate a `dmsh_vk.lib` back as the replay does (`vk_android_build.py::check_library`).
pub fn check_library(
    path: &Path,
    validator: &SpirvValidator,
    nj: usize,
    vk: &VkAbi,
    log: &LogSink,
) -> Result<Vec<String>> {
    let lib = match VkLibrary::open(path, vk) {
        Ok(l) => l,
        Err(e) => return Ok(vec![e.to_string()]),
    };
    let mut bad = Vec::new();
    if lib.blob_off + lib.blob_size != lib.size {
        bad.push("blob does not end the file".to_owned());
    }

    // Check sorted unique keys & enumerate all modules.
    let mut prev_key: Option<u64> = None;
    let mut sorted_ok = true;
    let mut jobs: Vec<(String, usize, u8)> = Vec::new();
    let mut var_counts: BTreeMap<u8, usize> = BTreeMap::new();

    for i in 0..lib.ne {
        let ent = match lib.entry(i) {
            Ok(e) => e,
            Err(e) => {
                bad.push(e.to_string());
                continue;
            }
        };
        let key_u = u64::from_le_bytes([
            ent.entry[0],
            ent.entry[1],
            ent.entry[2],
            ent.entry[3],
            ent.entry[4],
            ent.entry[5],
            ent.entry[6],
            ent.entry[7],
        ]);
        if let Some(pk) = prev_key {
            if key_u <= pk {
                sorted_ok = false;
            }
        }
        prev_key = Some(key_u);
        let stage = ent.entry[16];
        if stage > vk.stage_ms {
            bad.push(format!("{}: entry out of range", ent.key));
            continue;
        }
        let vs: Vec<u8> = ent.mods.iter().map(|m| m.variant).collect();
        let unique_vs: BTreeSet<u8> = vs.iter().copied().collect();
        if vs.is_empty() || vs[0] != vk.mod_base || unique_vs.len() != vs.len() {
            bad.push(format!(
                "{}: modules {vs:?}: the base module first, each variant once",
                ent.key
            ));
        }
        for m in &ent.mods {
            *var_counts.entry(m.variant).or_insert(0) += 1;
            jobs.push((format!("{}_{}", ent.key, m.variant), i, m.variant));
        }
    }
    if !sorted_ok {
        bad.push("entries not sorted by key, or a key twice".to_owned());
    }

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(nj.max(1))
        .build()
        .map_err(|e| PolarError::InvalidInput(format!("creating check thread pool: {e}")))?;
    let val_errs: Vec<String> = pool.install(|| {
        (0..lib.ne)
            .into_par_iter()
            .map_init(
                || validator.handle().ok(),
                |vh_opt, i| {
                    let mut errs = Vec::new();
                    let Ok(ent) = lib.entry(i) else {
                        return errs;
                    };
                    let Some(vh) = vh_opt.as_mut() else {
                        errs.push(format!("{}: failed to create validator session", ent.key));
                        return errs;
                    };
                    for m in &ent.mods {
                        let tag = format!("{}_{}", ent.key, m.variant);
                        let raw = match decompress_spirv(&m.stored, m.codec, vk) {
                            Ok(b) => b,
                            Err(e) => {
                                errs.push(format!("{tag}: {e}"));
                                continue;
                            }
                        };
                        if raw.len() != m.size as usize
                            || raw.get(..4) != Some(&spv::MAGIC.to_le_bytes())
                        {
                            errs.push(format!("{tag}: not SPIR-V of {} bytes", m.size));
                            continue;
                        }
                        if let Some(err) = vh.validate(&raw) {
                            let cut: String = err.chars().take(160).collect();
                            errs.push(format!("{tag}: {cut}"));
                        }
                    }
                    errs
                },
            )
            .flatten()
            .collect()
    });
    bad.extend(val_errs);

    let sg_str = if lib.sg != 0 {
        lib.sg.to_string()
    } else {
        "32".to_owned()
    };
    let sa_str = if lib.sa != 0 {
        lib.sa.to_string()
    } else {
        "exact".to_owned()
    };
    let variants_s = var_counts
        .iter()
        .map(|(v, n)| format!("{v} {n}"))
        .collect::<Vec<_>>()
        .join(", ");
    let status_s = if bad.is_empty() {
        "every module decompresses and passes spirv-val --target-env vulkan1.3".to_owned()
    } else {
        format!("{} problems", bad.len())
    };
    let _ = log.emit_line(&format!(
        "{}: {} shaders, {} modules, game {}, chain {}, vk chain {}, subgroup size {}, storage buffer alignment {}, modules by variant {}: {}",
        path.display(),
        lib.ne,
        jobs.len(),
        lib.game,
        lib.chain,
        lib.version,
        sg_str,
        sa_str,
        variants_s,
        status_s
    ));
    Ok(bad)
}

/// Entrypoint for `polar-tool vk-build` (compatible with `vk_android_build.py` CLI + env).
pub fn run_cli(
    raw_args: &[String],
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<i32> {
    let args = expand_args(raw_args)?;
    let repo_root = chain::default_repo_root();
    let gfx_dir = repo_root.join("dm/gfx");
    let tools_dir = gfx_dir.join("tools");
    let nvn_dir = gfx_dir.join("nvn");
    let abi_h = nvn_dir.join("dmsh_abi.h");
    let abi_vk_h = nvn_dir.join("dmsh_abi_vk.h");
    let header_vk_h = nvn_dir.join("dmsh_chain_vk.h");
    let header_chain_h = nvn_dir.join("dmsh_chain.h");

    let abi = DmshAbi::load(&abi_h)?;
    let vk = VkAbi::load(&abi_vk_h)?;

    if args.len() == 2 && args[0] == "--check" {
        let val = SpirvValidator::resolve(env)?;
        let nj = env.get_usize("J", 8)?;
        let bad = check_library(Path::new(&args[1]), &val, nj, &vk, log)?;
        for b in bad.iter().take(20) {
            log.emit_red(b)?;
        }
        return Ok(if bad.is_empty() { EXIT_OK } else { EXIT_ERR });
    }
    if args.len() == 1 && args[0] == "--version" {
        log.emit_line(&chain::vk_version(&gfx_dir, env)?)?;
        return Ok(EXIT_OK);
    }
    if args.len() == 1 && args[0] == "--digest" {
        log.emit_line(&chain::tools_digest(&gfx_dir, env)?)?;
        return Ok(EXIT_OK);
    }
    if args.len() == 1 && args[0] == "--abi" {
        log.emit_line(&abi_digest(&[&abi_vk_h, &abi_h])?)?;
        return Ok(EXIT_OK);
    }
    if args.len() == 1 && args[0] == "--header" {
        let v = chain::vk_version(&gfx_dir, env)?;
        let a = abi_digest(&[&abi_vk_h, &abi_h])?;
        fs::write(&header_vk_h, chain::vk_header_text(&v, &a))
            .map_err(|e| PolarError::io(format!("writing {}", header_vk_h.display()), e))?;
        log.emit_line(&v)?;
        return Ok(EXIT_OK);
    }
    if args.first().map(String::as_str) == Some("--publish-delta") && args.len() >= 2 {
        return run_publish_delta(&args[1], &args[2..], &repo_root, &gfx_dir, &vk, env, log);
    }
    if args.len() < 4 || args[0] != "--target" || !matches!(args[1].as_str(), "vulkan" | "android")
    {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool vk-build --target vulkan <package dir> <output cache dir> [key...] | --header | --version | --digest | --abi | --check <dmsh_vk.lib> | --publish-delta <dir> [older...]"
                .to_owned(),
        ));
    }

    let dm_dir = PathBuf::from(&args[2]);
    let cache_root = PathBuf::from(&args[3]);
    let want: BTreeSet<String> = args[4..].iter().cloned().collect();

    run_build(
        &repo_root,
        &gfx_dir,
        &tools_dir,
        &header_chain_h,
        &header_vk_h,
        &abi_h,
        &abi_vk_h,
        &abi,
        &vk,
        &dm_dir,
        &cache_root,
        &want,
        env,
        log,
        cancel,
    )
}

fn run_publish_delta(
    v_dir_str: &str,
    olds: &[String],
    repo_root: &Path,
    gfx_dir: &Path,
    vk: &VkAbi,
    env: &EnvOverlay,
    log: &LogSink,
) -> Result<i32> {
    let v_dir = Path::new(v_dir_str);
    let repo_games = repo_root.join("dm/games");
    let g = game::load(None, env, &repo_games)?;
    let man_path = v_dir.join(MANIFEST_FILE);
    let man_text = fs::read_to_string(&man_path).map_err(|e| {
        PolarError::InvalidInput(format!("{v_dir_str}: no manifest a full build wrote: {e}"))
    })?;
    let m = parse_manifest(&man_text).map_err(|e| {
        PolarError::InvalidInput(format!("{v_dir_str}: no manifest a full build wrote: {e}"))
    })?;

    let map_path = g.table("shader_map.tsv");
    let map_text = fs::read_to_string(&map_path)
        .map_err(|e| PolarError::io(format!("reading {}", map_path.display()), e))?;
    let mut mapk = BTreeSet::new();
    for l in map_text.lines() {
        let c: Vec<&str> = l.split('\t').collect();
        if c.len() > 4 && c[0].ends_with(".bin") {
            mapk.insert(c[3].to_owned());
        }
    }
    let seen_path = g.table(SELECTED_FILE);
    let seen_text = if seen_path.exists() {
        Some(
            fs::read_to_string(&seen_path)
                .map_err(|e| PolarError::io(format!("reading {}", seen_path.display()), e))?,
        )
    } else {
        None
    };
    let pairs = load_pairs(&g, &map_path)?;
    let keys = phone_keys(&mapk, seen_text.as_deref(), &pairs)?;
    let what = if seen_path.exists() {
        format!(
            "the {} keys of the profile's {SELECTED_FILE} with their paired pixel shaders",
            keys.len()
        )
    } else {
        "the keys of the profile's shader_map.tsv".to_owned()
    };

    let vkv = chain::vk_version(gfx_dir, env)?;
    let g_inputs = chain::game_inputs(&g)?;
    let m_keys: BTreeSet<String> = m.hashes.keys().cloned().collect();
    let mut why = Vec::new();
    if m.version != vkv {
        why.push(format!("version {}, this tree makes {vkv}", m.version));
    }
    if m.game != g.id {
        why.push(format!("game {}", m.game));
    }
    if m.inputs != g_inputs {
        why.push(format!("inputs {}, the profile's are {g_inputs}", m.inputs));
    }
    if m_keys != keys {
        let missing = keys.difference(&m_keys).count();
        let others = m_keys.difference(&keys).count();
        why.push(format!("not {what} ({missing} missing, {others} others)"));
    }
    if !why.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "{v_dir_str}/{MANIFEST_FILE} is not this profile's full build of this tree: {}",
            why.join("; ")
        )));
    }

    let mut froms: BTreeMap<String, usize> = BTreeMap::new();
    let mut stamps: BTreeMap<String, (String, String)> = BTreeMap::new();
    let new_lib = v_dir.join(&vk.lib_file);
    let prof_path = g.table(MANIFEST_FILE);
    let prev: Option<Manifest> = match fs::read_to_string(&prof_path) {
        Ok(t) => Some(
            parse_manifest(&t)
                .map_err(|e| PolarError::InvalidInput(format!("{}: {e}", prof_path.display())))?,
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(PolarError::io(
                format!("reading {}", prof_path.display()),
                e,
            ))
        }
    };
    if let Some(ref p) = prev {
        if p.game == g.id && p.version != m.version {
            froms.insert(p.version.clone(), to_translate(&p.hashes, &m.hashes).len());
        }
        if p.version == m.version {
            froms.extend(p.from.clone());
            stamps.extend(p.stamp.clone());
        }
    }

    let nj = env.get_usize("J", 8)?;
    for o in olds {
        let op = if o.ends_with(".lib") {
            PathBuf::from(o)
        } else {
            Path::new(o).join(&vk.lib_file)
        };
        let (olib, ohs) = library_hashes(&op, vk, nj)?;
        if olib.game != g.id {
            return Err(PolarError::InvalidInput(format!(
                "{o}: a library of game {}",
                olib.game
            )));
        }
        if olib.version != m.version {
            froms.insert(olib.version.clone(), to_translate(&ohs, &m.hashes).len());
            if new_lib.is_file() && stamp_only(&op, &new_lib)? {
                stamps.insert(
                    olib.version.clone(),
                    (sha256_file(&op)?, sha256_file(&new_lib)?),
                );
            }
        }
    }

    let from_vec: Vec<(String, usize)> = froms.iter().map(|(k, &v)| (k.clone(), v)).collect();
    let stamp_vec: Vec<(String, String, String)> = stamps
        .iter()
        .map(|(k, (a, b))| (k.clone(), a.clone(), b.clone()))
        .collect();
    let text = format_manifest(
        &m.version, &g.id, &m.inputs, &m.hashes, &from_vec, &stamp_vec,
    )?;
    let tmp = PathBuf::from(format!("{}.tmp", prof_path.display()));
    fs::write(&tmp, &text).map_err(|e| PolarError::io(format!("writing {}", tmp.display()), e))?;
    fs::rename(&tmp, &prof_path)
        .map_err(|e| PolarError::io(format!("renaming {}", prof_path.display()), e))?;

    let not_built = m.hashes.values().filter(|h| h.as_str() == "-").count();
    let from_desc = if froms.is_empty() {
        "no older version measured".to_owned()
    } else {
        froms
            .iter()
            .map(|(v, n)| format!("from v-{v}: {n} to translate"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let stamp_desc: String = stamps
        .keys()
        .map(|v| format!("; v-{v} restamps to this version"))
        .collect();
    log.emit_line(&format!(
        "{}: version {}, {} shaders ({not_built} not built), {} bytes; {from_desc}{stamp_desc}",
        prof_path.display(),
        m.version,
        m.hashes.len(),
        text.len()
    ))?;
    Ok(EXIT_OK)
}

#[allow(clippy::too_many_arguments)]
fn run_build(
    repo_root: &Path,
    gfx_dir: &Path,
    tools_dir: &Path,
    header_chain_h: &Path,
    header_vk_h: &Path,
    abi_h: &Path,
    abi_vk_h: &Path,
    abi: &DmshAbi,
    vk: &VkAbi,
    dm_dir: &Path,
    cache_root: &Path,
    want: &BTreeSet<String>,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<i32> {
    cancel.check()?;
    let chain_ver = chain::dmsh_chain_version(gfx_dir, env)?;
    let vkv = chain::vk_version(gfx_dir, env)?;
    let tools_dig = chain::tools_digest(gfx_dir, env)?;
    let abi_dig = abi_digest(&[abi_vk_h, abi_h])?;

    let chain_hdr_text = fs::read_to_string(header_chain_h)
        .map_err(|e| PolarError::io(format!("reading {}", header_chain_h.display()), e))?;
    if !chain_hdr_text.contains(&format!("\"{chain_ver}\"")) {
        return Err(PolarError::InvalidInput(format!(
            "{} does not hold the current chain version {chain_ver}: run dmsh_chain.py --header first",
            header_chain_h.display()
        )));
    }
    if chain::committed_version(header_vk_h, "DMSH_VK_CHAIN").as_deref() != Some(vkv.as_str())
        || chain::committed_version(header_vk_h, "DMSH_VK_ABI").as_deref() != Some(abi_dig.as_str())
    {
        return Err(PolarError::InvalidInput(format!(
            "{} does not hold the current Vulkan library version {vkv} and ABI {abi_dig}: run vk_android_build.py --header and commit it",
            header_vk_h.display()
        )));
    }

    let backend = XlateBackend::from_env_value(env.get(ENV_XLATE_BACKEND))
        .map_err(|e| PolarError::InvalidInput(e.to_string()))?;
    let fallback_enabled = polar_xlate::parse_fallback_env(env.get(ENV_XLATE_FALLBACK));

    let requested_val_mode = ValidateMode::from_env_value(env.get(ENV_VK_VALIDATE))?;
    let val_mode = if backend == XlateBackend::Shadow && requested_val_mode != ValidateMode::Full {
        let _ = log.emit_line(
            "note: shadow backend requires full spirv-val; overriding DMSH_VK_VALIDATE to full",
        );
        ValidateMode::Full
    } else {
        requested_val_mode
    };
    let validator = SpirvValidator::resolve_for_mode(env, val_mode)?;
    let val_id = validator.version().to_owned();
    match val_mode {
        ValidateMode::Full => {}
        ValidateMode::Fast => {
            let _ = log.emit_line(
                "validation: fast (DMSH_VK_VALIDATE=fast; polar-spv structural verifier, skipping libSPIRV-Tools-shared.so)",
            );
        }
        ValidateMode::Off => {
            let _ =
                log.emit_line("validation: off (DMSH_VK_VALIDATE=off; SPIR-V validation skipped)");
        }
    }

    let open_csharp_xlate = || -> Result<XlateRunner> {
        let default_xlate = tools_dir.join("dmsh_xlate_bin/dmsh_xlate");
        let xlate_str = env
            .get_non_empty("XLATE")
            .map(str::to_owned)
            .unwrap_or_else(|| default_xlate.to_string_lossy().into_owned());
        let runner = XlateRunner::open(&xlate_str, env)?;
        let bad_xlate =
            tool_lock::check_translator(repo_root, runner.as_lib(), Path::new(&xlate_str), env)?;
        if !bad_xlate.is_empty() {
            let joined = bad_xlate
                .iter()
                .map(|b| format!("translator does not match the lock file: {b}"))
                .collect::<Vec<_>>()
                .join("\n");
            return Err(PolarError::InvalidInput(joined));
        }
        Ok(runner)
    };

    let (xlate, csharp_fallback) = match backend {
        XlateBackend::Rust => {
            // Pure-Rust in-memory path: skip loading `libdmsh_xlate.so` and `tool_lock::check_translator()`
            // unless `DMSH_VK_XLATE_FALLBACK=1` explicitly requests a C# safety net.
            let fb = if fallback_enabled {
                Some(open_csharp_xlate()?)
            } else {
                None
            };
            (XlateRunner::in_process_rust(), fb)
        }
        XlateBackend::CSharp | XlateBackend::Shadow => (open_csharp_xlate()?, None),
    };

    let repo_games = repo_root.join("dm/games");
    let game_prof = game::load(None, env, &repo_games)?;
    let inputs_dig = chain::game_inputs(&game_prof)?;
    let facts_map = facts::load(game_prof.table("shader_facts.tsv"))?;

    let out_dir = cache_root.join(format!("{}{vkv}", vk.dir_prefix));
    fs::create_dir_all(&out_dir)
        .map_err(|e| PolarError::io(format!("creating {}", out_dir.display()), e))?;
    if let Some(existing_game) = chain::read_stamp(&out_dir).get("game") {
        if existing_game != &game_prof.id {
            return Err(PolarError::InvalidInput(format!(
                "{} holds the shader library of game {existing_game}, not {}: give each game its own output directory",
                out_dir.display(),
                game_prof.id
            )));
        }
    }

    // Load shader_map.tsv
    let map_path = game_prof.table("shader_map.tsv");
    let map_text = fs::read_to_string(&map_path)
        .map_err(|e| PolarError::io(format!("reading {}", map_path.display()), e))?;
    let mut pc_of: HashMap<String, String> = HashMap::new();
    let mut loc: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for ln in map_text.lines() {
        let c: Vec<&str> = ln.split('\t').collect();
        if c.len() > 4 && c[0].ends_with(".bin") {
            let k = c[3].to_owned();
            pc_of.entry(k.clone()).or_insert_with(|| c[4].to_owned());
            if let Ok(idx) = c[1].parse::<usize>() {
                loc.entry(k).or_insert_with(|| (c[0].to_owned(), idx));
            }
        }
    }

    let pairs = load_pairs(&game_prof, dm_dir)?;
    let dual_want = load_dual_want(&game_prof)?;
    let mut vs_of: HashMap<String, BTreeSet<String>> = HashMap::new();
    for (v, ps_set) in &pairs {
        for p in ps_set {
            vs_of.entry(p.clone()).or_default().insert(v.clone());
        }
    }
    let mesh_prim = compute_mesh_prim(&facts_map, &vs_of, log);

    let all_loc_keys: BTreeSet<String> = loc.keys().cloned().collect();
    let keys = build_keys(want, &all_loc_keys, &pairs);
    let nj = env.get_usize("J", 8)?.max(1);
    let procs = env.get_usize("DMSH_VK_PROCS", 1)?.max(1);
    // In Rust there is no Python GIL, so a single multi-threaded pool scales across all
    // requested workers (`max(J, DMSH_VK_PROCS)`).
    let max_workers = nj.max(procs);
    let batch_size = env.get_usize("DMSH_VK_BATCH", 64)?.max(1);
    let xlate_j_default = if xlate.is_lib() { 1 } else { nj };
    let xlate_j = env
        .get_non_empty("DMSH_VK_XLATE_J")
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(xlate_j_default)
        .max(1);
    let raw_mode = env.get("DMSH_VK_RAW") == Some("1");
    let zlevel = zstd_level(env);
    let loose = env.get("DMSH_VK_LOOSE") == Some("1");
    let use_shards = env
        .get("DMSH_VK_RESULT_SHARDS")
        .is_some_and(|v| v.trim() == "1");
    let require_all_env = env.get("DMSH_VK_REQUIRE_ALL");
    let keep_results = env.get("DMSH_VK_KEEP") != Some("0");
    let workers_file = env.get_non_empty("DMSH_VK_WORKERS_FILE").map(PathBuf::from);
    let progress_file = env.get_non_empty("DMSH_VK_PROGRESS").map(PathBuf::from);

    let mut stage_of: HashMap<String, String> = HashMap::with_capacity(keys.len());
    for k in &keys {
        if let Some((fname, _)) = loc.get(k) {
            let st = fname.get(..2).unwrap_or("").to_owned();
            stage_of.insert(k.clone(), st);
        }
    }
    let mut order: Vec<String> = keys
        .iter()
        .filter(|k| stage_of.get(*k).map(String::as_str) != Some("vs"))
        .cloned()
        .collect();
    order.extend(
        keys.iter()
            .filter(|k| stage_of.get(*k).map(String::as_str) == Some("vs"))
            .cloned(),
    );

    let res_dir = env
        .get_non_empty("DMSH_VK_RESULTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| out_dir.join("results"));
    fs::create_dir_all(&res_dir)
        .map_err(|e| PolarError::io(format!("creating {}", res_dir.display()), e))?;
    cleanup_stale_tmps(&res_dir, !want.is_empty());

    let scanned = scan_results(&res_dir, &keys, &tools_dig, &inputs_dig, raw_mode, &val_id);
    let mut heads = scanned.heads;
    let result_index = Arc::new(Mutex::new(scanned.index));
    let cut_keys = scanned.cut_keys;
    let shard_seq = Arc::new(ShardSeq::starting_at(next_shard_seq(
        &res_dir,
        std::process::id(),
    )));
    if scanned.corrupt_shards > 0 {
        let _ = log.emit_red(&format!(
            "{} result shards are cut short or corrupt: removed so their shaders are translated again",
            scanned.corrupt_shards
        ));
    }
    if !cut_keys.is_empty() {
        let _ = log.emit_red(&format!(
            "{} result files are cut short (from {}, a stop that storage did not keep whole): translated again",
            cut_keys.len(),
            cut_keys[0]
        ));
    }

    let tracker = Arc::new(ProgressTracker::new(keys.len(), progress_file, log.clone()));

    // Delta manifest + older libraries reuse
    let (manifest_opt, man_why) = if raw_mode {
        (None, "DMSH_VK_RAW".to_owned())
    } else {
        load_manifest(&game_prof, &vkv, &inputs_dig)
    };
    let mut reused: BTreeSet<String> = heads
        .iter()
        .filter(|(_, h)| h.reused.is_some())
        .map(|(k, _)| k.clone())
        .collect();

    let (in_m, out_m) = coverage(manifest_opt.as_ref(), &keys);
    if let Some(ref man) = manifest_opt {
        if !out_m.is_empty() {
            let _ = log.emit_line(&format!(
                "delta: {} of the {} shaders of this build are not in the manifest (another selection): translated, not checked, from {}",
                out_m.len(),
                keys.len(),
                out_m[0]
            ));
        }
        if !want.is_empty() && in_m.len() < man.hashes.len() {
            let _ = log.emit_line(&format!(
                "delta: the manifest has {} shaders this key list does not build",
                man.hashes.len() - in_m.len()
            ));
        }
        let done_set: BTreeSet<String> = heads.keys().cloned().collect();
        let cand = reuse_candidates(Some(man), &keys, &done_set);
        if !cand.is_empty() {
            tracker.stage("looking for shaders the older library already has", 0.0);
        }
        let libs = if !cand.is_empty() {
            older_libraries(env, cache_root, &out_dir, &game_prof.id, vk, log)
        } else {
            Vec::new()
        };
        let kc: Vec<String> = cand
            .into_iter()
            .filter(|k| libs.iter().any(|l| l.index.contains_key(k)))
            .collect();
        let mut from_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut tmps: Vec<(PathBuf, String)> = Vec::new();
        if !kc.is_empty() {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(nj)
                .build()
                .map_err(|e| PolarError::InvalidInput(format!("creating delta pool: {e}")))?;
            struct ReuseOutcome {
                key: String,
                version: Option<String>,
                err: Option<String>,
                tmp: Option<PathBuf>,
                record: Option<Vec<u8>>,
            }
            let total_kc = kc.len();
            let mut shown = Instant::now();
            let mut n_done = 0usize;
            if use_shards {
                let mut shard_writer =
                    ShardWriter::new(&res_dir, &shard_seq, batch_size, SHARD_FLUSH_BYTES);
                let mut committed: Vec<(String, ResultLoc)> = Vec::new();
                for chunk in kc.chunks(batch_size) {
                    if cancel.is_cancelled() {
                        return Err(PolarError::Interrupted);
                    }
                    let chunk_items: Vec<ReuseOutcome> = pool.install(|| {
                        chunk
                            .par_iter()
                            .map(|k| {
                                if cancel.is_cancelled() {
                                    return ReuseOutcome {
                                        key: k.clone(),
                                        version: None,
                                        err: None,
                                        tmp: None,
                                        record: None,
                                    };
                                }
                                let (lib_opt, ent_opt, errs) = find_entry(man, k, &libs, vk);
                                let err_str = if errs.is_empty() {
                                    None
                                } else {
                                    Some(errs.join("; "))
                                };
                                let (Some(lib), Some(ent)) = (lib_opt, ent_opt) else {
                                    return ReuseOutcome {
                                        key: k.clone(),
                                        version: None,
                                        err: err_str,
                                        tmp: None,
                                        record: None,
                                    };
                                };
                                let st = stage_of.get(k).map(String::as_str).unwrap_or("");
                                let z_entry = zeroed_entry(&ent.entry);
                                let refl_json = format_reused_refl_json(
                                    st,
                                    &lib.version,
                                    &hex_lower(&z_entry),
                                    &hex_lower(&ent.binds),
                                    &hex_lower(&ent.c1),
                                );
                                let mod_refs: Vec<(u8, u32, &[u8], u8)> = ent
                                    .mods
                                    .iter()
                                    .map(|m| (m.variant, m.size, m.stored.as_slice(), m.codec))
                                    .collect();
                                let reused_hash = man.hashes.get(k).map(String::as_str);
                                match encode_result_record(
                                    &tools_dig,
                                    &inputs_dig,
                                    raw_mode,
                                    &val_id,
                                    k,
                                    st,
                                    "ok",
                                    "",
                                    Some(&refl_json),
                                    Some(&lib.version),
                                    &mod_refs,
                                    None,
                                    reused_hash,
                                ) {
                                    Ok(rec) => ReuseOutcome {
                                        key: k.clone(),
                                        version: Some(lib.version.clone()),
                                        err: None,
                                        tmp: None,
                                        record: Some(rec),
                                    },
                                    Err(e) => ReuseOutcome {
                                        key: k.clone(),
                                        version: None,
                                        err: Some(e.to_string()),
                                        tmp: None,
                                        record: None,
                                    },
                                }
                            })
                            .collect()
                    });
                    for item in chunk_items {
                        n_done += 1;
                        if shown.elapsed() >= Duration::from_millis(500) || n_done == total_kc {
                            let _ = log.emit_progress(n_done as u64, total_kc as u64, Some("keep"));
                            shown = Instant::now();
                        }
                        if let Some(err) = item.err {
                            let _ = log.emit_red(&format!(
                                "delta: {}: the older library's entry cannot be read ({err}): translated",
                                item.key
                            ));
                        }
                        if let (Some(v), Some(rec)) = (item.version, item.record) {
                            committed.extend(shard_writer.push(item.key.clone(), &rec)?);
                            *from_counts.entry(v.clone()).or_insert(0) += 1;
                            reused.insert(item.key.clone());
                            heads.insert(
                                item.key.clone(),
                                ResultHead {
                                    vk: tools_dig.clone(),
                                    inputs: inputs_dig.clone(),
                                    raw: raw_mode,
                                    val: val_id.clone(),
                                    key: item.key.clone(),
                                    stage: stage_of.get(&item.key).cloned().unwrap_or_default(),
                                    st: "ok".to_owned(),
                                    err: String::new(),
                                    ps_inputs: None,
                                    reused: Some(v),
                                    refl: None,
                                    modules: Vec::new(),
                                    entry_hash: man.hashes.get(&item.key).cloned(),
                                },
                            );
                        }
                    }
                }
                if cancel.is_cancelled() {
                    return Err(PolarError::Interrupted);
                }
                committed.extend(shard_writer.flush()?);
                if !committed.is_empty() {
                    let mut idx = match result_index.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    for (k, loc) in committed {
                        idx.insert(k, loc);
                    }
                }
            } else {
                let found_items: Vec<ReuseOutcome> = pool.install(|| {
                    kc.par_iter()
                        .map(|k| {
                            if cancel.is_cancelled() {
                                return ReuseOutcome {
                                    key: k.clone(),
                                    version: None,
                                    err: None,
                                    tmp: None,
                                    record: None,
                                };
                            }
                            let (lib_opt, ent_opt, errs) = find_entry(man, k, &libs, vk);
                            let err_str = if errs.is_empty() {
                                None
                            } else {
                                Some(errs.join("; "))
                            };
                            let (Some(lib), Some(ent)) = (lib_opt, ent_opt) else {
                                return ReuseOutcome {
                                    key: k.clone(),
                                    version: None,
                                    err: err_str,
                                    tmp: None,
                                    record: None,
                                };
                            };
                            let st = stage_of.get(k).map(String::as_str).unwrap_or("");
                            let z_entry = zeroed_entry(&ent.entry);
                            let refl_json = format_reused_refl_json(
                                st,
                                &lib.version,
                                &hex_lower(&z_entry),
                                &hex_lower(&ent.binds),
                                &hex_lower(&ent.c1),
                            );
                            let mod_refs: Vec<(u8, u32, &[u8], u8)> = ent
                                .mods
                                .iter()
                                .map(|m| (m.variant, m.size, m.stored.as_slice(), m.codec))
                                .collect();
                            // `find_entry` already verified `lib.hash_of(i, vk) == man.hashes[k]`.
                            let reused_hash = man.hashes.get(k).map(String::as_str);
                            match write_result_with_hash(
                                &res_dir,
                                &tools_dig,
                                &inputs_dig,
                                raw_mode,
                                &val_id,
                                k,
                                st,
                                "ok",
                                "",
                                Some(&refl_json),
                                Some(&lib.version),
                                &mod_refs,
                                None,
                                reused_hash,
                                false,
                            ) {
                                Ok(tmp_opt) => ReuseOutcome {
                                    key: k.clone(),
                                    version: Some(lib.version.clone()),
                                    err: None,
                                    tmp: tmp_opt,
                                    record: None,
                                },
                                Err(e) => ReuseOutcome {
                                    key: k.clone(),
                                    version: None,
                                    err: Some(e.to_string()),
                                    tmp: None,
                                    record: None,
                                },
                            }
                        })
                        .collect()
                });
                for item in found_items {
                    let ReuseOutcome {
                        key: k,
                        version: v_opt,
                        err: err_opt,
                        tmp: tmp_opt,
                        record: _,
                    } = item;
                    n_done += 1;
                    if shown.elapsed() >= Duration::from_millis(500) || n_done == total_kc {
                        let _ = log.emit_progress(n_done as u64, total_kc as u64, Some("keep"));
                        shown = Instant::now();
                    }
                    if let Some(err) = err_opt {
                        let _ = log.emit_red(&format!(
                            "delta: {k}: the older library's entry cannot be read ({err}): translated"
                        ));
                    }
                    if let (Some(v), Some(tmp)) = (v_opt, tmp_opt) {
                        *from_counts.entry(v.clone()).or_insert(0) += 1;
                        reused.insert(k.clone());
                        tmps.push((tmp, k.clone()));
                        heads.insert(
                            k.clone(),
                            ResultHead {
                                vk: tools_dig.clone(),
                                inputs: inputs_dig.clone(),
                                raw: raw_mode,
                                val: val_id.clone(),
                                key: k.clone(),
                                stage: stage_of.get(&k).cloned().unwrap_or_default(),
                                st: "ok".to_owned(),
                                err: String::new(),
                                ps_inputs: None,
                                reused: Some(v),
                                refl: None,
                                modules: Vec::new(),
                                entry_hash: man.hashes.get(&k).cloned(),
                            },
                        );
                    }
                }
                if cancel.is_cancelled() {
                    for (tmp, _) in &tmps {
                        let _ = fs::remove_file(tmp);
                    }
                    return Err(PolarError::Interrupted);
                }
                if !tmps.is_empty() {
                    tracker.stage(
                        &format!(
                            "saving the {} kept shaders to storage",
                            fmt_commas(tmps.len() as u64)
                        ),
                        0.0,
                    );
                    sync_results(&res_dir, &tmps)?;
                    let mut idx = match result_index.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    for (_, k) in &tmps {
                        idx.insert_single(k.clone(), result_path(&res_dir, k));
                    }
                }
            }
        }
        if libs.is_empty() && reused.is_empty() {
            let _ = log.emit_line("delta: no older library of this game: a full build");
        } else {
            let mut from_list: Vec<(&String, &usize)> = from_counts.iter().collect();
            from_list.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
            let from_desc = if from_list.is_empty() {
                "by an earlier run of this build".to_owned()
            } else {
                from_list
                    .iter()
                    .map(|(v, n)| format!("from v-{v}: {n}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let left = keys.iter().filter(|k| !heads.contains_key(*k)).count();
            let _ = log.emit_line(&format!(
                "delta: {} of {} shaders kept ({from_desc}); {} to translate, {left} of them left",
                reused.len(),
                keys.len(),
                keys.len() - reused.len()
            ));
        }
    } else {
        let _ = log.emit_line(&format!("delta: none ({man_why}): a full build"));
    }

    let todo: Vec<String> = order
        .iter()
        .filter(|k| !heads.contains_key(*k))
        .cloned()
        .collect();
    let total_to_translate = (keys.len() - reused.len()) as u64;
    let done_initial = total_to_translate.saturating_sub(todo.len() as u64);
    tracker.set_counts(done_initial, total_to_translate);
    let _ = log.emit_line(&format!(
        "translating {} shaders of {} ({} already in {}{}; {} at a time, {} a translator call)",
        todo.len(),
        keys.len(),
        keys.len() - todo.len(),
        res_dir.display(),
        if reused.is_empty() {
            String::new()
        } else {
            format!(", {} of them kept from an older library", reused.len())
        },
        max_workers,
        batch_size
    ));
    tracker.progress("translate", 0);

    // Work dir for batch temp files
    let work_dir = if let Some(wk) = env.get_non_empty("WORK") {
        let tmp = tempfile::Builder::new()
            .prefix("dmshvk_")
            .tempdir_in(wk)
            .map_err(|e| PolarError::io(format!("creating temp work dir in {wk}"), e))?;
        tmp.keep()
    } else {
        let w = res_dir.join(".work");
        let _ = fs::remove_dir_all(&w);
        fs::create_dir_all(&w)
            .map_err(|e| PolarError::io(format!("creating {}", w.display()), e))?;
        w
    };

    let key_skip = KeySkip::parse(&game_prof.get_or("shader_key_skip", "0+0"))?;
    let mut packs: BTreeMap<String, PackFile> = BTreeMap::new();
    let mut missing: BTreeSet<String> = BTreeSet::new();
    let ps_inputs_map: Arc<Mutex<HashMap<String, BTreeSet<u32>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let xlate_gate = Arc::new(XlateGate::new(xlate_j));
    let workers_limit = Arc::new(WorkersLimit::new(max_workers, workers_file));
    let timers = StageTimers::default();
    let backend_stats = XlateBackendStats::default();

    let ctx = BuildCtx {
        abi,
        vk,
        env,
        log,
        cancel,
        backend,
        xlate: &xlate,
        csharp_fallback: csharp_fallback.as_ref(),
        backend_stats: &backend_stats,
        validator: &validator,
        xlate_gate: &xlate_gate,
        workers_limit: &workers_limit,
        tracker: &tracker,
        timers: &timers,
        facts: &facts_map,
        pc_of: &pc_of,
        pairs: &pairs,
        dual_want: &dual_want,
        mesh_prim: &mesh_prim,
        stage_of: &stage_of,
        ps_inputs: &ps_inputs_map,
        work_dir: &work_dir,
        res_dir: &res_dir,
        result_index: &result_index,
        shard_seq: &shard_seq,
        tools_dig: &tools_dig,
        inputs_dig: &inputs_dig,
        val_id: &val_id,
        raw_mode,
        use_shards,
        zlevel,
        batch_size,
        max_workers,
    };

    let build_res: Result<(Vec<CompactResult>, SummaryAcc)> = (|| {
        if !todo.is_empty() {
            let found_todo = open_packs(
                &todo,
                dm_dir,
                &mut packs,
                &mut loc,
                &mut order,
                &mut missing,
                &tracker,
                key_skip,
                require_all_env,
                log,
            )?;
            translate_keys(
                &ctx,
                &found_todo,
                &keys,
                &mut packs,
                &mut loc,
                &mut order,
                &mut missing,
                key_skip,
                require_all_env,
                true,
            )?;
        }
        let idx_snap = match result_index.lock() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        };
        let t_read_r = Instant::now();
        let mut results = read_all(&order, &res_dir, &idx_snap, loose, abi, vk, nj, &tracker)?;
        StageTimers::add(&timers.read_r_ns, t_read_r);
        if !results.1.is_empty() {
            let cut = results.1;
            let _ = log.emit_red(&format!(
                "{} result files are cut short (from {}): translated again",
                cut.len(),
                cut[0]
            ));
            let mut reschedule: BTreeSet<String> = BTreeSet::new();
            {
                let mut idx = match result_index.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                for k in &cut {
                    if reschedule.contains(k) {
                        continue;
                    }
                    let bad_path = match idx.get(k) {
                        Some(rloc) => rloc.path().to_path_buf(),
                        None => res_dir.join(format!("{k}.r")),
                    };
                    let _ = fs::remove_file(&bad_path);
                    reschedule.insert(k.clone());
                    for other in idx.remove_by_path(&bad_path) {
                        reschedule.insert(other);
                    }
                    idx.remove(k);
                }
            }
            let cut_list: Vec<String> = reschedule.into_iter().collect();
            let found_cut = open_packs(
                &cut_list,
                dm_dir,
                &mut packs,
                &mut loc,
                &mut order,
                &mut missing,
                &tracker,
                key_skip,
                require_all_env,
                log,
            )?;
            translate_keys(
                &ctx,
                &found_cut,
                &keys,
                &mut packs,
                &mut loc,
                &mut order,
                &mut missing,
                key_skip,
                require_all_env,
                false,
            )?;
            let idx_snap2 = match result_index.lock() {
                Ok(g) => g.clone(),
                Err(p) => p.into_inner().clone(),
            };
            let t_read_r2 = Instant::now();
            results = read_all(&order, &res_dir, &idx_snap2, loose, abi, vk, nj, &tracker)?;
            StageTimers::add(&timers.read_r_ns, t_read_r2);
            if !results.1.is_empty() {
                let first_loc = idx_snap2.loc_or_single(&res_dir, &results.1[0]);
                return Err(PolarError::InvalidInput(format!(
                    "{} result files are still cut short after translating them again (from {}): the storage does not keep whole files",
                    results.1.len(),
                    first_loc.path().display()
                )));
            }
        }
        Ok((results.0, results.2))
    })();

    // Always clean up work dir and pack descriptors.
    packs.clear();
    let _ = fs::remove_dir_all(&work_dir);
    let (mut results, summary) = build_res?;

    cancel.check()?;
    tracker.progress("library", 0);

    // DMSH_VK_REQUIRE_ALL=1 check
    let mut bad_res: Vec<&CompactResult> = results.iter().filter(|r| r.st != "ok").collect();
    if !bad_res.is_empty() && require_all_env == Some("1") {
        let excuse_man = match manifest_opt.as_ref() {
            Some(m) => Some(m.clone()),
            None => load_manifest(&game_prof, &vkv, &inputs_dig).0,
        };
        let bad_keys: Vec<String> = bad_res.iter().map(|r| r.key.clone()).collect();
        let there = not_built_there(excuse_man.as_ref(), &bad_keys);
        if !there.is_empty() {
            let sample: Vec<&str> = there.iter().take(5).map(String::as_str).collect();
            let _ = log.emit_line(&format!(
                "{} shaders did not build, as in the Mac's build of this version (the profile's {MANIFEST_FILE} has them as \"-\"): {}",
                there.len(),
                sample.join(", ")
            ));
        }
        bad_res.retain(|r| !there.contains(&r.key));
        let mut by_lvl: BTreeMap<&str, (usize, &CompactResult)> = BTreeMap::new();
        for r in &bad_res {
            by_lvl
                .entry(r.st.as_str())
                .and_modify(|e| e.0 += 1)
                .or_insert((1, *r));
        }
        for (lvl, (cnt, first)) in by_lvl {
            let _ = log.emit_red(&format!(
                "{lvl}: {cnt} shaders, e.g. {}: {}",
                first.key, first.err
            ));
        }
        if !bad_res.is_empty() {
            return Err(PolarError::InvalidInput(format!(
                "{} of {} shaders did not build: no library written (DMSH_VK_REQUIRE_ALL)",
                bad_res.len(),
                results.len()
            )));
        }
    }

    if want.is_empty() {
        let spv_dir = out_dir.join("spv");
        if spv_dir.exists() {
            let _ = fs::remove_dir_all(&spv_dir);
        }
    }

    let t_wlib = Instant::now();
    let (lib_path, lib_size) = write_library(
        &mut results,
        &out_dir,
        &chain_ver,
        &vkv,
        &game_prof.id,
        &inputs_dig,
        &abi_dig,
        vk,
        &tracker,
        cancel,
    )?;
    StageTimers::add(&timers.write_lib_ns, t_wlib);

    if loose {
        let spv_dir = out_dir.join("spv");
        fs::create_dir_all(&spv_dir)
            .map_err(|e| PolarError::io(format!("creating {}", spv_dir.display()), e))?;
        for r in &results {
            if r.st == "ok" {
                for m in &r.modules {
                    if let Some(ref spv_bytes) = m.loose_spv {
                        let fname = if m.variant != 0 {
                            format!("{}_{}.spv", r.key, m.variant)
                        } else {
                            format!("{}.spv", r.key)
                        };
                        let p = spv_dir.join(fname);
                        fs::write(&p, spv_bytes)
                            .map_err(|e| PolarError::io(format!("writing {}", p.display()), e))?;
                    }
                }
            }
        }
    }

    tracker.stage("writing the shader library's index", 0.0);
    {
        let idx_path = out_dir.join("index.json");
        let idx_file = File::create(&idx_path)
            .map_err(|e| PolarError::io(format!("creating {}", idx_path.display()), e))?;
        let mut idx_w = BufWriter::with_capacity(4 << 20, idx_file);
        write_index_json(
            &mut idx_w,
            &chain_ver,
            &vkv,
            &game_prof.id,
            &inputs_dig,
            |ew| {
                for r in &mut results {
                    if r.st == "ok" {
                        let raw_refl = r.refl_raw.take().unwrap_or_else(|| "{}".to_owned());
                        let with_kn = inject_kind_num(&raw_refl, abi, vk)?;
                        ew.write_entry(&r.key, &with_kn)?;
                    }
                }
                Ok(())
            },
        )?;
        idx_w
            .flush()
            .map_err(|e| PolarError::io(format!("flushing {}", idx_path.display()), e))?;
    }

    let build_rows: Vec<(String, String, String)> = results
        .iter()
        .map(|r| (r.key.clone(), r.st.clone(), r.err.clone()))
        .collect();
    fs::write(
        out_dir.join("_vk_build.json"),
        format_vk_build_json(&build_rows),
    )
    .map_err(|e| PolarError::io("writing _vk_build.json", e))?;

    // Check library structure & assemble hashes for vk_delta.tsv.
    // Precomputed `entry_hash` values (hashed from uncompressed SPIR-V before zstd in
    // `finish_one` or verified in `find_entry`) avoid re-reading and decompressing the
    // multi-GB SPIR-V blob on SD card; any legacy `.r` lacking `entry_hash` falls back
    // seamlessly to `library_hashes_for_keys`.
    tracker.progress("check", 0);
    tracker.stage(
        &format!(
            "checking the shader library ({} shaders)",
            fmt_commas(results.len() as u64)
        ),
        0.0,
    );
    let t_chk = Instant::now();
    let lib = verify_library_structure(&lib_path, vk)?;
    let ok_count = results.iter().filter(|r| r.st == "ok").count();
    if lib.ne != ok_count {
        return Err(PolarError::InvalidInput(format!(
            "{}: entry count {} does not match {} ok shaders",
            lib_path.display(),
            lib.ne,
            ok_count
        )));
    }
    let mut hashes: BTreeMap<String, String> = BTreeMap::new();
    let mut missing_hash_keys: Vec<String> = Vec::new();
    for r in &results {
        if r.st == "ok" {
            match &r.entry_hash {
                Some(h) => {
                    hashes.insert(r.key.clone(), h.clone());
                }
                None => missing_hash_keys.push(r.key.clone()),
            }
        }
    }
    if !missing_hash_keys.is_empty() {
        let extra = library_hashes_for_keys(&lib, &missing_hash_keys, vk, nj)?;
        hashes.extend(extra);
    }
    drop(lib);
    StageTimers::add(&timers.check_lib_ns, t_chk);
    let status_map: HashMap<&str, (&str, &str)> = results
        .iter()
        .map(|r| (r.key.as_str(), (r.st.as_str(), r.err.as_str())))
        .collect();
    let mut man_hashes: BTreeMap<String, String> = BTreeMap::new();
    for k in &keys {
        man_hashes.insert(
            k.clone(),
            hashes.get(k).cloned().unwrap_or_else(|| "-".to_owned()),
        );
    }
    let man_text = format_manifest(&vkv, &game_prof.id, &inputs_dig, &man_hashes, &[], &[])?;
    let man_tmp = out_dir.join(format!("{MANIFEST_FILE}.tmp"));
    let man_dst = out_dir.join(MANIFEST_FILE);
    fs::write(&man_tmp, man_text)
        .map_err(|e| PolarError::io(format!("writing {}", man_tmp.display()), e))?;
    fs::rename(&man_tmp, &man_dst)
        .map_err(|e| PolarError::io(format!("renaming {}", man_dst.display()), e))?;

    if let Some(ref man) = manifest_opt {
        let (chk_in, chk_out, diff) = check_manifest(Some(man), &keys, &hashes);
        for (k, want_h, got_h) in &diff {
            if missing.contains(k) {
                continue;
            }
            let how = if reused.contains(k) {
                "kept from an older library"
            } else {
                "translated here"
            };
            match got_h {
                None => {
                    let (st, err) = status_map.get(k.as_str()).copied().unwrap_or(("?", ""));
                    let cut_err: String = err.chars().take(100).collect();
                    let _ = log.emit_red(&format!(
                        "delta check: {k}: not in the library ({st}: {cut_err}), the manifest has {want_h}"
                    ));
                }
                Some(_) if want_h == "-" => {
                    let _ = log.emit_red(&format!(
                        "delta check: {k}: in the library ({how}), the manifest has it as not built"
                    ));
                }
                Some(gh) => {
                    let _ = log.emit_red(&format!(
                        "delta check: {k}: library entry {gh} ({how}), the manifest has {want_h}"
                    ));
                }
            }
        }
        let gone_cnt = diff.iter().filter(|d| missing.contains(&d.0)).count();
        let diff_s = if diff.is_empty() {
            String::new()
        } else {
            format!(", {} differ", diff.len())
        };
        let gone_s = if gone_cnt > 0 {
            format!(" ({gone_cnt} of them not in the package)")
        } else {
            String::new()
        };
        let out_s = if chk_out.is_empty() {
            String::new()
        } else {
            format!("; {} not in the manifest, not checked", chk_out.len())
        };
        let _ = log.emit_line(&format!(
            "delta check: {} of {} shaders as the manifest has them ({} kept, {} translated){diff_s}{gone_s}{out_s}",
            chk_in.len() - diff.len(),
            chk_in.len(),
            reused.len(),
            keys.len() - reused.len()
        ));
    }

    if want.is_empty() {
        chain::write_stamp(&out_dir, &game_prof.id, &inputs_dig)?;
    }
    if !keep_results {
        let _ = fs::remove_dir_all(&res_dir);
    }
    tracker.progress("done", 0);

    emit_summary(
        &results,
        &summary,
        &reused,
        &stage_of,
        &lib_path,
        lib_size,
        &game_prof.id,
        &inputs_dig,
        &chain_ver,
        &vkv,
        &tools_dig,
        val_mode,
        abi,
        vk,
        log,
    );
    if let Some(line) = backend_stats.format_line(backend) {
        let _ = log.emit_line(&line);
    }
    let _ = log.emit_line(&timers.format_line());
    Ok(EXIT_OK)
}

#[derive(Default)]
struct XlateBackendStats {
    rust_ok: AtomicUsize,
    rust_err: AtomicUsize,
    fallback_used: AtomicUsize,
    shadow_match: AtomicUsize,
    shadow_mismatch: AtomicUsize,
    shadow_rust_err: AtomicUsize,
}

impl XlateBackendStats {
    fn format_line(&self, backend: XlateBackend) -> Option<String> {
        match backend {
            XlateBackend::CSharp => None,
            XlateBackend::Rust => {
                let ok = self.rust_ok.load(Ordering::Relaxed);
                let err = self.rust_err.load(Ordering::Relaxed);
                let fb = self.fallback_used.load(Ordering::Relaxed);
                Some(format!(
                    "xlate backend=rust: {ok} ok, {err} err, {fb} fallback"
                ))
            }
            XlateBackend::Shadow => {
                let m = self.shadow_match.load(Ordering::Relaxed);
                let mm = self.shadow_mismatch.load(Ordering::Relaxed);
                let re = self.shadow_rust_err.load(Ordering::Relaxed);
                Some(format!(
                    "xlate backend=shadow: {m} match, {mm} mismatch, {re} rust-err"
                ))
            }
        }
    }
}

struct BuildCtx<'a> {
    abi: &'a DmshAbi,
    vk: &'a VkAbi,
    env: &'a EnvOverlay,
    log: &'a LogSink,
    cancel: &'a CancelToken,
    backend: XlateBackend,
    xlate: &'a XlateRunner,
    csharp_fallback: Option<&'a XlateRunner>,
    backend_stats: &'a XlateBackendStats,
    validator: &'a SpirvValidator,
    xlate_gate: &'a Arc<XlateGate>,
    workers_limit: &'a Arc<WorkersLimit>,
    tracker: &'a Arc<ProgressTracker>,
    timers: &'a StageTimers,
    facts: &'a BTreeMap<String, Value>,
    pc_of: &'a HashMap<String, String>,
    pairs: &'a BTreeMap<String, BTreeSet<String>>,
    dual_want: &'a HashSet<String>,
    mesh_prim: &'a HashMap<String, BTreeSet<u32>>,
    stage_of: &'a HashMap<String, String>,
    ps_inputs: &'a Arc<Mutex<HashMap<String, BTreeSet<u32>>>>,
    work_dir: &'a Path,
    res_dir: &'a Path,
    result_index: &'a Arc<Mutex<ResultIndex>>,
    shard_seq: &'a Arc<ShardSeq>,
    tools_dig: &'a str,
    inputs_dig: &'a str,
    val_id: &'a str,
    raw_mode: bool,
    use_shards: bool,
    zlevel: i32,
    batch_size: usize,
    max_workers: usize,
}

#[allow(clippy::too_many_arguments)]
fn open_packs(
    ks: &[String],
    dm_dir: &Path,
    packs: &mut BTreeMap<String, PackFile>,
    loc: &mut BTreeMap<String, (String, usize)>,
    order: &mut Vec<String>,
    missing: &mut BTreeSet<String>,
    tracker: &ProgressTracker,
    key_skip: KeySkip,
    require_all_env: Option<&str>,
    log: &LogSink,
) -> Result<Vec<String>> {
    if packs.is_empty() {
        let mut bins: Vec<String> = fs::read_dir(dm_dir)
            .map_err(|e| PolarError::io(format!("shader package {}", dm_dir.display()), e))?
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.ends_with(".bin").then_some(n)
            })
            .collect();
        bins.sort();
        for name in bins {
            packs.insert(name.clone(), PackFile::open(dm_dir.join(&name))?);
        }
    }
    let file_counts: BTreeMap<String, usize> = packs
        .iter()
        .map(|(n, pf)| (n.clone(), pf.record_count()))
        .collect();
    let (found, bad) = locate(
        ks,
        loc,
        &file_counts,
        |name, j| {
            let pf = packs.get(name).ok_or_else(|| {
                PolarError::InvalidInput(format!("package file {name} not opened"))
            })?;
            pf.read_record(j)
        },
        key_skip,
    )?;

    if !bad.is_empty() && require_all_env != Some("0") {
        return Err(PolarError::InvalidInput(format!(
            "{} of the {} shaders to build are not in the package {}: it is not a split of the game version the profile's shader_map.tsv was made from (split the dump again: pack_android.py does it when the package is missing). {}",
            bad.len(),
            ks.len(),
            dm_dir.display(),
            bad.iter().take(5).cloned().collect::<Vec<_>>().join("; ")
        )));
    }
    if !bad.is_empty() {
        let gone: BTreeSet<String> = ks
            .iter()
            .filter(|k| !found.contains_key(*k))
            .cloned()
            .collect();
        let gone_n = gone.len();
        missing.extend(gone);
        order.retain(|k| !missing.contains(k));
        tracker.sub_total(gone_n as u64);
        let _ = log.emit_red(&format!(
            "{gone_n} of the {} shaders to build are not in the package {} (a game version the profile's shader_map.tsv was not made from): the library is written without them (DMSH_VK_REQUIRE_ALL=0). {}",
            ks.len(),
            dm_dir.display(),
            bad.iter().take(5).cloned().collect::<Vec<_>>().join("; ")
        ));
    }
    let moved = found
        .iter()
        .filter(|(k, v)| loc.get(*k) != Some(*v))
        .count();
    if moved > 0 {
        let _ = log.emit_line(&format!(
            "{moved} of the {} shaders are at other places in this package than in the profile's shader_map.tsv (another split of the game): each is read from where its key is",
            ks.len()
        ));
    }
    for (k, v) in &found {
        loc.insert(k.clone(), v.clone());
    }
    Ok(ks
        .iter()
        .filter(|k| found.contains_key(*k))
        .cloned()
        .collect())
}

#[allow(clippy::too_many_arguments)]
fn translate_keys(
    ctx: &BuildCtx<'_>,
    ks: &[String],
    all_keys: &[String],
    packs: &mut BTreeMap<String, PackFile>,
    loc: &mut BTreeMap<String, (String, usize)>,
    order: &mut Vec<String>,
    missing: &mut BTreeSet<String>,
    key_skip: KeySkip,
    require_all_env: Option<&str>,
    count: bool,
) -> Result<()> {
    let phase_non_vs: Vec<String> = ks
        .iter()
        .filter(|k| ctx.stage_of.get(*k).map(String::as_str) != Some("vs"))
        .cloned()
        .collect();
    let phase_vs: Vec<String> = ks
        .iter()
        .filter(|k| ctx.stage_of.get(*k).map(String::as_str) == Some("vs"))
        .cloned()
        .collect();

    for phase in [&phase_non_vs, &phase_vs] {
        ctx.cancel.check()?;
        if phase.is_empty() {
            continue;
        }
        if ctx.stage_of.get(&phase[0]).map(String::as_str) == Some("vs") {
            ctx.tracker.stage(
                "reading what the pixel shaders take from the vertex shaders",
                0.0,
            );
            let mut need_ps: BTreeSet<String> = BTreeSet::new();
            for k in phase {
                if let Some(ps_set) = ctx.pairs.get(k) {
                    need_ps.extend(ps_set.iter().cloned());
                }
            }
            for k in all_keys {
                ctx.cancel.check()?;
                if ctx.stage_of.get(k).map(String::as_str) == Some("vs") {
                    continue;
                }
                let already = {
                    let g = match ctx.ps_inputs.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    g.contains_key(k)
                };
                if already {
                    continue;
                }
                let rloc = match ctx.result_index.lock() {
                    Ok(g) => g.loc_or_single(ctx.res_dir, k),
                    Err(p) => p.into_inner().loc_or_single(ctx.res_dir, k),
                };
                let (h_opt, _) = result_head_at(
                    &rloc,
                    ctx.tools_dig,
                    ctx.inputs_dig,
                    ctx.raw_mode,
                    ctx.val_id,
                );
                if let Some(h) = h_opt {
                    if let Some(ins) = h.ps_inputs {
                        let mut g = match ctx.ps_inputs.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        g.insert(k.clone(), ins.into_iter().collect());
                    } else if h.reused.is_some() && need_ps.contains(k) {
                        match read_result_at(&rloc, k, false, ctx.vk) {
                            Ok(r) => {
                                if let Some(base_mod) =
                                    r.modules.iter().find(|m| m.variant == ctx.vk.mod_base)
                                {
                                    let stored = base_mod.stored.read_bytes()?;
                                    let raw_spv =
                                        decompress_spirv(&stored, base_mod.codec, ctx.vk)?;
                                    let m = spv::SpvModule::from_bytes(&raw_spv).map_err(|e| {
                                        PolarError::InvalidInput(format!("reused PS {k}: {e}"))
                                    })?;
                                    let ins: BTreeSet<u32> =
                                        spv::io(&m, spv::SC_INPUT).keys().copied().collect();
                                    let mut g = match ctx.ps_inputs.lock() {
                                        Ok(g) => g,
                                        Err(p) => p.into_inner(),
                                    };
                                    g.insert(k.clone(), ins);
                                }
                            }
                            Err(ReadResultError::Cut(bad_path)) => {
                                let _ = ctx.log.emit_red(&format!(
                                    "{} is cut short: translated again",
                                    bad_path.display()
                                ));
                                let _ = fs::remove_file(&bad_path);
                                {
                                    let mut idx = match ctx.result_index.lock() {
                                        Ok(g) => g,
                                        Err(p) => p.into_inner(),
                                    };
                                    idx.remove_by_path(&bad_path);
                                    idx.remove(k);
                                }
                                let dm_dir = packs
                                    .values()
                                    .next()
                                    .and_then(|pf| pf.path.parent().map(Path::to_path_buf))
                                    .unwrap_or_default();
                                let found_one = open_packs(
                                    std::slice::from_ref(k),
                                    &dm_dir,
                                    packs,
                                    loc,
                                    order,
                                    missing,
                                    ctx.tracker,
                                    key_skip,
                                    require_all_env,
                                    ctx.log,
                                )?;
                                if !found_one.is_empty() {
                                    let mut scratch = spv::SpvScratch::new();
                                    let mut xlate_scratch = polar_xlate::XlateScratch::new();
                                    let mut vh = ctx.validator.handle()?;
                                    run_batch(
                                        ctx,
                                        &found_one,
                                        packs,
                                        loc,
                                        &mut scratch,
                                        &mut xlate_scratch,
                                        &mut vh,
                                        false,
                                    )?;
                                }
                            }
                            Err(ReadResultError::Other(e)) => return Err(e),
                        }
                    }
                }
            }
        }

        let batches: Vec<&[String]> = phase.chunks(ctx.batch_size).collect();
        if batches.is_empty() {
            continue;
        }
        run_batches_parallel(ctx, &batches, packs, loc, count)?;
    }
    Ok(())
}

/// Dispatch batches across `max_workers` threads while respecting live `DMSH_VK_WORKERS_FILE`
/// throttling (`<= 1x/sec`), cooperative `CancelToken`, and per-thread `SpvScratch` +
/// RAII `ValidatorHandle` cleanup.
fn run_batches_parallel(
    ctx: &BuildCtx<'_>,
    batches: &[&[String]],
    packs: &BTreeMap<String, PackFile>,
    loc: &BTreeMap<String, (String, usize)>,
    count: bool,
) -> Result<()> {
    let n_threads = ctx.max_workers.min(batches.len()).max(1);
    if n_threads == 1 {
        let mut scratch = spv::SpvScratch::new();
        let mut xlate_scratch = polar_xlate::XlateScratch::new();
        let mut vh = ctx.validator.handle()?;
        for batch in batches {
            ctx.cancel.check()?;
            run_batch(
                ctx,
                batch,
                packs,
                loc,
                &mut scratch,
                &mut xlate_scratch,
                &mut vh,
                count,
            )?;
        }
        return Ok(());
    }

    struct Sched {
        next: usize,
        in_flight: usize,
        first_err: Option<PolarError>,
    }

    let sched = Mutex::new(Sched {
        next: 0,
        in_flight: 0,
        first_err: None,
    });
    let cvar = Condvar::new();
    let failed = AtomicBool::new(false);

    std::thread::scope(|s| {
        for _ in 0..n_threads {
            s.spawn(|| {
                let mut scratch = spv::SpvScratch::new();
                let mut xlate_scratch = polar_xlate::XlateScratch::new();
                let mut vh = match ctx.validator.handle() {
                    Ok(v) => v,
                    Err(e) => {
                        failed.store(true, Ordering::Release);
                        let mut g = match sched.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        if g.first_err.is_none() {
                            g.first_err = Some(e);
                        }
                        cvar.notify_all();
                        return;
                    }
                };

                loop {
                    let batch_idx = {
                        let mut g = match sched.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        loop {
                            if failed.load(Ordering::Acquire) || ctx.cancel.is_cancelled() {
                                return;
                            }
                            if g.next >= batches.len() {
                                return;
                            }
                            let cap = ctx.workers_limit.active_limit();
                            if g.in_flight < cap || g.in_flight == 0 {
                                let idx = g.next;
                                g.next += 1;
                                g.in_flight += 1;
                                break idx;
                            }
                            let (ng, _) = match cvar.wait_timeout(g, Duration::from_millis(50)) {
                                Ok(r) => r,
                                Err(p) => p.into_inner(),
                            };
                            g = ng;
                        }
                    };

                    let res = run_batch(
                        ctx,
                        batches[batch_idx],
                        packs,
                        loc,
                        &mut scratch,
                        &mut xlate_scratch,
                        &mut vh,
                        count,
                    );

                    let mut g = match sched.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    g.in_flight = g.in_flight.saturating_sub(1);
                    if let Err(e) = res {
                        failed.store(true, Ordering::Release);
                        if g.first_err.is_none() {
                            g.first_err = Some(e);
                        }
                    }
                    cvar.notify_all();
                }
            });
        }
    });

    let g = match sched.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if let Some(ref e) = g.first_err {
        return Err(if e.is_interrupted() {
            PolarError::Interrupted
        } else {
            PolarError::InvalidInput(e.to_string())
        });
    }
    ctx.cancel.check()?;
    Ok(())
}

fn translate_jobs(
    ctx: &BuildCtx<'_>,
    runner: &XlateRunner,
    jobs_list: &[Map<String, Value>],
    bd: &Path,
    tag: &str,
) -> Result<crate::ffi::XlateDone> {
    let jp = bd.join(format!("job_{tag}.json"));
    let arr: Vec<Value> = jobs_list.iter().cloned().map(Value::Object).collect();
    let json_bytes = serde_json::to_vec(&arr)
        .map_err(|e| PolarError::InvalidInput(format!("serializing job_{tag}.json: {e}")))?;
    fs::write(&jp, json_bytes)
        .map_err(|e| PolarError::io(format!("writing {}", jp.display()), e))?;
    let _permit = ctx.xlate_gate.acquire(ctx.cancel)?;
    runner.translate(&jp, bd, &bd.join(format!("log_{tag}.txt")))
}

fn translate_one_in_memory(
    ctx: &BuildCtx<'_>,
    key: &str,
    code: &[u8],
    job: &Map<String, Value>,
    xlate_scratch: &mut polar_xlate::XlateScratch,
) -> Result<std::result::Result<(Vec<u8>, Value), String>> {
    ctx.cancel.check()?;
    let res = {
        let _permit = ctx.xlate_gate.acquire(ctx.cancel)?;
        XlateRunner::translate_in_memory_with_scratch(code, job, xlate_scratch)
    };
    match res {
        Ok(out) => {
            ctx.backend_stats.rust_ok.fetch_add(1, Ordering::Relaxed);
            let mut raw = Vec::with_capacity(out.spirv_words.len() * 4);
            for w in out.spirv_words {
                raw.extend_from_slice(&w.to_le_bytes());
            }
            Ok(Ok((raw, out.res_json)))
        }
        Err(err) => {
            let allow_fb = matches!(
                err,
                XlateError::UnsupportedOpcode(_) | XlateError::UnimplementedStage(_)
            );
            if allow_fb {
                if let Some(fb) = ctx.csharp_fallback {
                    ctx.backend_stats
                        .fallback_used
                        .fetch_add(1, Ordering::Relaxed);
                    let fb_tmp = tempfile::Builder::new()
                        .prefix("fb_")
                        .tempdir_in(ctx.work_dir)
                        .map_err(|e| PolarError::io("creating fallback temp dir", e))?;
                    let fb_dir = fb_tmp.path();
                    let cp = fb_dir.join(format!("{key}.bin"));
                    fs::write(&cp, code)
                        .map_err(|e| PolarError::io(format!("writing {}", cp.display()), e))?;
                    let mut fb_job = job.clone();
                    fb_job.insert("code".to_owned(), Value::String(cp.display().to_string()));
                    let done = translate_jobs(
                        ctx,
                        fb,
                        std::slice::from_ref(&fb_job),
                        fb_dir,
                        &format!("fb_{key}"),
                    )?;
                    let sp_path = fb_dir.join(format!("{key}.spv"));
                    let res_path = fb_dir.join(format!("{key}.res.json"));
                    if done.returncode == 0 && sp_path.exists() && res_path.exists() {
                        let raw = fs::read(&sp_path).map_err(|e| {
                            PolarError::io(format!("reading {}", sp_path.display()), e)
                        })?;
                        let res_bytes = fs::read(&res_path).map_err(|e| {
                            PolarError::io(format!("reading {}", res_path.display()), e)
                        })?;
                        let res_val: Value = serde_json::from_slice(&res_bytes)
                            .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
                        return Ok(Ok((raw, res_val)));
                    }
                    let msg: String = done
                        .stderr
                        .lines()
                        .find_map(|ln| ln.strip_prefix("[RED] "))
                        .unwrap_or(done.stderr.trim())
                        .chars()
                        .take(160)
                        .collect();
                    return Ok(Err(if msg.is_empty() {
                        "fallback translation failed".to_owned()
                    } else {
                        msg
                    }));
                }
            }
            ctx.backend_stats.rust_err.fetch_add(1, Ordering::Relaxed);
            let msg: String = err
                .to_string()
                .lines()
                .next()
                .unwrap_or("translation failed")
                .chars()
                .take(160)
                .collect();
            Ok(Err(msg))
        }
    }
}

fn shadow_compare_one(
    ctx: &BuildCtx<'_>,
    key: &str,
    code: &[u8],
    job: &Map<String, Value>,
    bd: &Path,
    csharp_err: Option<&str>,
    vh: &mut ValidatorHandle,
) -> Result<()> {
    ctx.cancel.check()?;
    let rust_res = XlateRunner::translate_in_memory(code, job);
    match (csharp_err, rust_res) {
        (Some(_), Err(_)) => {
            ctx.backend_stats
                .shadow_match
                .fetch_add(1, Ordering::Relaxed);
        }
        (Some(ce), Ok(_)) => {
            ctx.backend_stats
                .shadow_mismatch
                .fetch_add(1, Ordering::Relaxed);
            let _ = ctx.log.emit_red(&format!(
                "shadow {key}: csharp failed ({ce}), rust succeeded"
            ));
        }
        (None, Err(re)) => {
            ctx.backend_stats
                .shadow_rust_err
                .fetch_add(1, Ordering::Relaxed);
            let first = re.to_string();
            let msg = first.lines().next().unwrap_or("rust error");
            let _ = ctx
                .log
                .emit_red(&format!("shadow {key}: rust error ({msg}) while csharp ok"));
        }
        (None, Ok(out)) => {
            let mut rust_spv = Vec::with_capacity(out.spirv_words.len() * 4);
            for w in out.spirv_words {
                rust_spv.extend_from_slice(&w.to_le_bytes());
            }
            if let Some(val_err) = vh.validate(&rust_spv) {
                // Pre-`polar-spv` modules (e.g. formatless storage images before
                // `formatless_storage_caps`) can fail raw `spirv-val` identically on both C# and
                // Rust. Only report a shadow mismatch when C#'s raw module passes while Rust fails.
                let cs_spv_path = bd.join(format!("{key}.spv"));
                let csharp_also_invalid = fs::read(&cs_spv_path)
                    .ok()
                    .and_then(|b| vh.validate(&b))
                    .is_some();
                if !csharp_also_invalid {
                    ctx.backend_stats
                        .shadow_mismatch
                        .fetch_add(1, Ordering::Relaxed);
                    let _ = ctx
                        .log
                        .emit_red(&format!("shadow {key}: rust spirv-val failed: {val_err}"));
                    return Ok(());
                }
            }
            let res_path = bd.join(format!("{key}.res.json"));
            let csharp_res: Option<Value> = fs::read(&res_path)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok());
            if csharp_res.as_ref() != Some(&out.res_json) {
                ctx.backend_stats
                    .shadow_mismatch
                    .fetch_add(1, Ordering::Relaxed);
                let diff_keys = match (&csharp_res, &out.res_json) {
                    (Some(Value::Object(a)), Value::Object(b)) => {
                        let mut ks: BTreeSet<&str> = BTreeSet::new();
                        for k in a.keys().chain(b.keys()) {
                            if a.get(k) != b.get(k) {
                                ks.insert(k.as_str());
                            }
                        }
                        ks.into_iter().collect::<Vec<_>>().join(",")
                    }
                    _ => "root".to_owned(),
                };
                let _ = ctx.log.emit_red(&format!(
                    "shadow {key}: res.json differs between csharp and rust ({diff_keys})"
                ));
            } else {
                ctx.backend_stats
                    .shadow_match
                    .fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    Ok(())
}

enum TranslatedPayload {
    InMemory {
        raw_spv: Vec<u8>,
        res_val: Value,
        code: Vec<u8>,
    },
    OnDisk {
        bd: PathBuf,
        shadow_code: Option<Vec<u8>>,
    },
    Failed(String),
}

fn populate_vk_job_fields(ctx: &BuildCtx<'_>, stage: &str, job: &mut Map<String, Value>) {
    job.insert("subgroup_size".to_owned(), json!(ctx.vk.subgroup_size));
    job.insert("ssbo_align".to_owned(), json!(ctx.vk.ssbo_align));
    job.insert("gs_passthrough".to_owned(), Value::Bool(false));
    job.insert("shared_max".to_owned(), json!(ctx.vk.shared_max));
    job.insert("gather_bias".to_owned(), json!(GATHER_BIAS));
    if stage == "ms" {
        job.insert("gl_depth_spec".to_owned(), json!(ctx.vk.spec_gl_depth));
    }
}

#[allow(clippy::too_many_arguments)]
fn run_batch(
    ctx: &BuildCtx<'_>,
    batch: &[String],
    packs: &BTreeMap<String, PackFile>,
    loc: &BTreeMap<String, (String, usize)>,
    scratch: &mut spv::SpvScratch,
    xlate_scratch: &mut polar_xlate::XlateScratch,
    vh: &mut ValidatorHandle,
    count: bool,
) -> Result<()> {
    ctx.cancel.check()?;
    let in_memory_rust = ctx.xlate.is_rust();
    let bd_tmp = if in_memory_rust {
        None
    } else {
        Some(
            tempfile::Builder::new()
                .prefix("b_")
                .tempdir_in(ctx.work_dir)
                .map_err(|e| PolarError::io("creating batch work dir", e))?,
        )
    };
    let bd_opt: Option<&Path> = bd_tmp.as_ref().map(|d| d.path());

    let mut jobs: Vec<Map<String, Value>> = Vec::with_capacity(batch.len());
    let mut codes: Vec<Vec<u8>> = Vec::with_capacity(batch.len());
    let mut c1s: Vec<Vec<u8>> = Vec::with_capacity(batch.len());
    let mut tmodes: Vec<Option<TessMode>> = Vec::with_capacity(batch.len());

    let t_pkg = Instant::now();
    for key in batch {
        ctx.cancel.check()?;
        let (name, rec_idx) = loc
            .get(key)
            .ok_or_else(|| PolarError::InvalidInput(format!("{key}: missing location in map")))?;
        let pf = packs
            .get(name)
            .ok_or_else(|| PolarError::InvalidInput(format!("{key}: package {name} not open")))?;
        let rec = pf.read_record(*rec_idx)?;
        let mut prep =
            job_for_in_memory(key, name, &rec, bd_opt, ctx.facts, ctx.env, Some(ctx.log))?;
        let stage = ctx.stage_of.get(key).map(String::as_str).unwrap_or("");
        let tm = tess_mode_of(stage, &rec, Some(ctx.log));
        populate_vk_job_fields(ctx, stage, &mut prep.job);
        jobs.push(prep.job);
        codes.push(prep.code);
        c1s.push(prep.c1);
        tmodes.push(tm);
    }
    StageTimers::add(&ctx.timers.pkg_ns, t_pkg);

    let mut xerr: HashMap<String, String> = HashMap::new();
    let mut payloads: Vec<TranslatedPayload> = Vec::with_capacity(batch.len());

    let t_xlate = Instant::now();
    if in_memory_rust {
        for i in 0..batch.len() {
            let key = &batch[i];
            let code = std::mem::take(&mut codes[i]);
            match translate_one_in_memory(ctx, key, &code, &jobs[i], xlate_scratch)? {
                Ok((raw_spv, res_val)) => {
                    payloads.push(TranslatedPayload::InMemory {
                        raw_spv,
                        res_val,
                        code,
                    });
                }
                Err(err) => {
                    xerr.insert(key.clone(), err.clone());
                    payloads.push(TranslatedPayload::Failed(err));
                }
            }
        }
    } else if let Some(bd) = bd_opt {
        let r = translate_jobs(ctx, ctx.xlate, &jobs, bd, &batch[0])?;
        for ln in r.stderr.lines() {
            if let Some(rest) = ln.strip_prefix("[RED] ") {
                if let Some((k, msg)) = rest.split_once(": ") {
                    if !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                        let cut: String = msg.chars().take(160).collect();
                        xerr.insert(k.to_owned(), cut);
                    }
                }
            }
        }
        if r.returncode != 0 && r.returncode != 1 {
            let last_line = r
                .stderr
                .trim()
                .lines()
                .last()
                .unwrap_or("")
                .chars()
                .take(200)
                .collect::<String>();
            return Err(PolarError::InvalidInput(format!(
                "translator exit code {} on {} shaders from {}: {last_line}",
                r.returncode,
                batch.len(),
                batch[0]
            )));
        }
        for i in 0..batch.len() {
            let shadow_code = if ctx.backend == XlateBackend::Shadow {
                let code = std::mem::take(&mut codes[i]);
                shadow_compare_one(
                    ctx,
                    &batch[i],
                    &code,
                    &jobs[i],
                    bd,
                    xerr.get(&batch[i]).map(String::as_str),
                    vh,
                )?;
                Some(code)
            } else {
                None
            };
            payloads.push(TranslatedPayload::OnDisk {
                bd: bd.to_path_buf(),
                shadow_code,
            });
        }
    }
    StageTimers::add(&ctx.timers.xlate_ns, t_xlate);

    let mut tmps: Vec<(PathBuf, String)> = Vec::with_capacity(batch.len());
    let mut shard_writer = ctx.use_shards.then(|| {
        ShardWriter::new(
            ctx.res_dir,
            ctx.shard_seq,
            ctx.batch_size,
            SHARD_FLUSH_BYTES,
        )
    });
    let mut committed_shards: Vec<(String, ResultLoc)> = Vec::new();
    for (i, payload) in payloads.into_iter().enumerate() {
        if ctx.cancel.is_cancelled() {
            for (tmp, _) in &tmps {
                let _ = fs::remove_file(tmp);
            }
            return Err(PolarError::Interrupted);
        }
        let key = &batch[i];
        let stage = ctx.stage_of.get(key).map(String::as_str).unwrap_or("");
        let (name, rec_idx) = &loc[key];
        let fin_res = finish_one(
            ctx,
            key,
            stage,
            name,
            *rec_idx,
            payload,
            &jobs[i],
            &c1s[i],
            &xerr,
            tmodes[i].as_ref(),
            scratch,
            xlate_scratch,
            vh,
        );

        let out = match fin_res {
            Ok(v) => v,
            Err(e) if e.is_interrupted() => {
                for (tmp, _) in &tmps {
                    let _ = fs::remove_file(tmp);
                }
                return Err(PolarError::Interrupted);
            }
            Err(e) => {
                let cut: String = e.to_string().chars().take(160).collect();
                FinishOutcome::failed("reflection failed", cut)
            }
        };

        if out.st == "translation failed" && !xerr.contains_key(key) {
            continue;
        }
        let ps_in_vec: Option<Vec<u32>> = if stage != "vs" {
            let g = match ctx.ps_inputs.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            g.get(key).map(|s| s.iter().copied().collect())
        } else {
            None
        };
        let mod_refs: Vec<(u8, u32, &[u8], u8)> = out
            .mods
            .iter()
            .map(|(v, sz, stored, codec)| (*v, *sz, stored.as_slice(), *codec))
            .collect();
        let t_wr = Instant::now();
        if let (true, Some(sw)) = (out.st == "ok", shard_writer.as_mut()) {
            let rec = encode_result_record(
                ctx.tools_dig,
                ctx.inputs_dig,
                ctx.raw_mode,
                ctx.val_id,
                key,
                stage,
                &out.st,
                &out.err,
                out.refl_json.as_deref(),
                None,
                &mod_refs,
                ps_in_vec.as_deref(),
                out.entry_hash.as_deref(),
            )?;
            committed_shards.extend(sw.push(key.clone(), &rec)?);
        } else if let Some(tmp) = write_result_with_hash(
            ctx.res_dir,
            ctx.tools_dig,
            ctx.inputs_dig,
            ctx.raw_mode,
            ctx.val_id,
            key,
            stage,
            &out.st,
            &out.err,
            out.refl_json.as_deref(),
            None,
            &mod_refs,
            ps_in_vec.as_deref(),
            out.entry_hash.as_deref(),
            false,
        )? {
            tmps.push((tmp, key.clone()));
        }
        StageTimers::add(&ctx.timers.write_r_ns, t_wr);
    }

    let t_sync = Instant::now();
    if let Some(mut sw) = shard_writer {
        committed_shards.extend(sw.flush()?);
    }
    sync_batch_results(ctx.res_dir, &tmps)?;
    StageTimers::add(&ctx.timers.sync_r_ns, t_sync);
    if !committed_shards.is_empty() || !tmps.is_empty() {
        let mut idx = match ctx.result_index.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        for (k, loc) in committed_shards {
            idx.insert(k, loc);
        }
        for (_, k) in &tmps {
            idx.insert_single(k.clone(), result_path(ctx.res_dir, k));
        }
    }
    drop(bd_tmp);
    if count {
        ctx.tracker.progress("translate", batch.len() as u64);
    }
    Ok(())
}

struct FinishOutcome {
    st: String,
    err: String,
    refl_json: Option<String>,
    entry_hash: Option<String>,
    mods: Vec<(u8, u32, Vec<u8>, u8)>,
}

impl FinishOutcome {
    fn failed(st: &str, err: String) -> Self {
        Self {
            st: st.to_owned(),
            err,
            refl_json: None,
            entry_hash: None,
            mods: Vec::new(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_one(
    ctx: &BuildCtx<'_>,
    key: &str,
    stage: &str,
    pkg_name: &str,
    rec_idx: usize,
    payload: TranslatedPayload,
    job_in: &Map<String, Value>,
    c1: &[u8],
    xerr: &HashMap<String, String>,
    tess_mode: Option<&TessMode>,
    scratch: &mut spv::SpvScratch,
    xlate_scratch: &mut polar_xlate::XlateScratch,
    vh: &mut ValidatorHandle,
) -> Result<FinishOutcome> {
    let t_spv = Instant::now();
    let (mut raw, mut res_val, mut res_bytes, disk_ctx, in_mem_code) = match payload {
        TranslatedPayload::Failed(err) => {
            return Ok(FinishOutcome::failed("translation failed", err));
        }
        TranslatedPayload::InMemory {
            raw_spv,
            res_val,
            code,
        } => {
            let res_bytes = if stage == "ms" {
                serde_json::to_vec(&res_val)
                    .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?
            } else {
                Vec::new()
            };
            (raw_spv, res_val, res_bytes, None, Some(code))
        }
        TranslatedPayload::OnDisk { bd, shadow_code } => {
            let sp_path = bd.join(format!("{key}.spv"));
            if let Some(err) = xerr.get(key) {
                return Ok(FinishOutcome::failed("translation failed", err.clone()));
            }
            if !sp_path.exists() {
                return Ok(FinishOutcome::failed(
                    "translation failed",
                    "no spv".to_owned(),
                ));
            }
            let res_path = bd.join(format!("{key}.res.json"));
            let res_bytes = fs::read(&res_path)
                .map_err(|e| PolarError::io(format!("reading {}", res_path.display()), e))?;
            let res_val: Value = serde_json::from_slice(&res_bytes)
                .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
            let raw = fs::read(&sp_path)
                .map_err(|e| PolarError::io(format!("reading {}", sp_path.display()), e))?;
            (raw, res_val, res_bytes, Some((bd, shadow_code)), None)
        }
    };

    let mut job = job_in.clone();
    if stage == "vs" {
        let ii_locs: Vec<u32> = match spv::integer_only_inputs_bytes(&raw, scratch) {
            Some(v) => v,
            None => {
                let m0 = spv::SpvModule::from_bytes(&raw)
                    .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
                spv::integer_only_inputs(&m0)
            }
        };
        let existing_attr = job
            .get("attr")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let extra: Vec<u32> = ii_locs
            .into_iter()
            .filter(|l| !existing_attr.contains_key(&l.to_string()))
            .collect();
        if !extra.is_empty() {
            let mut new_attr = existing_attr;
            for l in extra {
                new_attr.insert(l.to_string(), Value::String("uint".to_owned()));
            }
            job.insert("attr".to_owned(), Value::Object(new_attr));
            let tx = Instant::now();
            if let Some(code) = in_mem_code {
                let re_res = translate_one_in_memory(ctx, key, &code, &job, xlate_scratch)?;
                StageTimers::add(&ctx.timers.xlate_ns, tx);
                match re_res {
                    Ok((new_raw, new_res_val)) => {
                        raw = new_raw;
                        res_val = new_res_val;
                    }
                    Err(e) => {
                        let err_msg: String = format!("integer-input retranslation: {e}")
                            .chars()
                            .take(160)
                            .collect();
                        return Ok(FinishOutcome::failed("translation failed", err_msg));
                    }
                }
            } else if let Some((bd, shadow_code)) = disk_ctx {
                let sp_path = bd.join(format!("{key}.spv"));
                let res_path = bd.join(format!("{key}.res.json"));
                let rx = translate_jobs(
                    ctx,
                    ctx.xlate,
                    std::slice::from_ref(&job),
                    &bd,
                    &format!("int_{key}"),
                )?;
                StageTimers::add(&ctx.timers.xlate_ns, tx);
                if rx.returncode != 0 || !sp_path.exists() {
                    let err_msg: String =
                        format!("integer-input retranslation: {}", rx.stderr.trim())
                            .chars()
                            .take(160)
                            .collect();
                    return Ok(FinishOutcome::failed("translation failed", err_msg));
                }
                if let Some(code) = shadow_code {
                    shadow_compare_one(ctx, key, &code, &job, &bd, None, vh)?;
                }
                res_bytes = fs::read(&res_path)
                    .map_err(|e| PolarError::io(format!("reading {}", res_path.display()), e))?;
                res_val = serde_json::from_slice(&res_bytes)
                    .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
                raw = fs::read(&sp_path)
                    .map_err(|e| PolarError::io(format!("reading {}", sp_path.display()), e))?;
            }
        }
    }

    let res = res_val
        .as_object()
        .ok_or_else(|| PolarError::InvalidInput("ValueError: res.json not an object".to_owned()))?;

    let pre = if stage != "gs" {
        spv::prepass_words(&raw, true, scratch)
    } else {
        None
    };

    let (mut m, vcull, dropped, added, n_precise, hmma_val) = if let Some(p) = pre {
        let mut m = spv::SpvModule::from_words_owned(p.words)
            .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
        m.needs = Some(p.needs);
        let added = spv::formatless_storage_caps(&mut m);
        let hmma_n = if stage == "cs" {
            spv::hmma_lds(&mut m, None, scratch)
                .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?
        } else {
            0
        };
        if hmma_n == 0
            && (p.needs & spv::SPV_NEED_PROMOTED_IN_C) == 0
            && (p.needs
                & (spv::SPV_NEED_LOWER_IMG_OFF
                    | spv::SPV_NEED_SIMPLIFY_HELPER
                    | spv::SPV_NEED_PROMOTE))
                != 0
        {
            spv::promote_locals(&mut m, scratch)
                .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
        }
        let hv = if stage == "cs" {
            HmmaVal::Count(hmma_n)
        } else {
            HmmaVal::False
        };
        (m, false, p.dropped_caps, added, p.n_precise as usize, hv)
    } else {
        let mut m = spv::SpvModule::from_bytes(&raw)
            .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
        let vcull = if stage == "gs" {
            let v = spv::private_viewport_mask(&mut m)
                .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
            let _ = spv::private_viewport_index(&mut m)
                .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
            v
        } else {
            false
        };
        let dropped = spv::strip_unused_caps(&mut m);
        let added = spv::formatless_storage_caps(&mut m);
        let n_precise = spv::precise_minmax(&mut m);
        let _ = spv::safe_inversesqrt(&mut m);
        let _ = spv::txq_extra_components(&mut m);
        let hmma_n = if stage == "cs" {
            spv::hmma_lds(&mut m, None, scratch)
                .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?
        } else {
            0
        };
        if hmma_n == 0 {
            spv::promote_locals(&mut m, scratch)
                .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
        }
        let hv = if stage == "cs" {
            HmmaVal::Count(hmma_n)
        } else {
            HmmaVal::False
        };
        (m, vcull, dropped, added, n_precise, hv)
    };

    let hmma_active = matches!(hmma_val, HmmaVal::Count(n) if n > 0);
    let _ = spv::scale_identity(&mut m)
        .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
    if !hmma_active {
        let _ = spv::loop_pool_search(&mut m)
            .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
    }
    let _ = spv::buffer_textures_split(&mut m);
    let _ = spv::query_image_loads(&mut m);
    let _ = spv::nonuniform_arrays(&mut m);

    let resources =
        spv::resources(&m).map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
    let mut binds: Vec<_> = resources
        .iter()
        .map(|r| classify(r, res, ctx.abi, ctx.vk))
        .collect();
    storage_slots(stage, &mut binds, res, ctx.abi, ctx.vk);
    let pool32: Vec<u32> = binds
        .iter()
        .filter(|e| e.kind == KIND_IMG_POOL && e.count == 32)
        .map(|e| e.id)
        .collect();
    if let Err(e) = place(stage, &mut binds, &mut m, ctx.abi, ctx.vk) {
        let cut: String = e.to_string().chars().take(160).collect();
        return Ok(FinishOutcome::failed("reflection failed", cut));
    }
    if !pool32.is_empty() {
        let _ = spv::promote_pool_storage(&mut m, &pool32);
    }
    if !hmma_active {
        let gmem_ids: HashSet<u32> = binds
            .iter()
            .filter(|e| e.kind == ctx.abi.kind_gmem_map)
            .map(|e| e.id)
            .collect();
        let _ = spv::cache_raw_loads(&mut m, &gmem_ids)
            .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
    }

    let mut pad: Vec<u32> = Vec::new();
    if stage == "vs" {
        let mut want_in: BTreeSet<u32> = BTreeSet::new();
        if let Some(ps_set) = ctx.pairs.get(key) {
            let g = match ctx.ps_inputs.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            for p in ps_set {
                if let Some(ins) = g.get(p) {
                    want_in.extend(ins.iter().copied());
                }
            }
        }
        let want_vec: Vec<u32> = want_in.into_iter().collect();
        pad = spv::init_outputs(&mut m, &want_vec)
            .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
    } else if stage == "ps" {
        let ins: BTreeSet<u32> = spv::io(&m, spv::SC_INPUT).keys().copied().collect();
        let mut g = match ctx.ps_inputs.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        g.insert(key.to_owned(), ins);
    }

    let prim: Vec<u32> = if stage == "ps" {
        if let Some(locs) = ctx.mesh_prim.get(key) {
            let lv: Vec<u32> = locs.iter().copied().collect();
            spv::per_primitive_inputs(&mut m, &lv)
                .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let gl = if matches!(stage, "vs" | "ds" | "gs") {
        spv::gl_depth(&mut m, ctx.vk.spec_gl_depth)
            .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?
    } else if stage == "ms" {
        m.decos
            .values()
            .any(|d| d.get(&spv::DEC_SPEC_ID).map(Vec::as_slice) == Some(&[ctx.vk.spec_gl_depth]))
    } else {
        false
    };

    let alpha = if stage == "ps" {
        spv::alpha_test(&mut m, ctx.vk.spec_alpha_func)
            .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?
    } else {
        false
    };

    if stage == "ds" {
        if let Some(tm) = tess_mode {
            let _ = spv::tess_mode(&mut m, tm.prim, tm.spacing, tm.cw, tm.point)
                .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?;
        }
    }

    let mut mods: Vec<(u8, Vec<u8>)> = vec![(ctx.vk.mod_base, m.to_bytes())];
    let mut uint_mask: u8 = 0;
    let mut iout_opt: Option<BTreeSet<u32>> = None;

    if stage == "ps" {
        let (extra_mods, um, iout) = ps_variants(key, &m, ctx.dual_want, ctx.vk)?;
        mods.extend(extra_mods);
        uint_mask = um;
        iout_opt = Some(iout);
    }
    if stage == "cs" && spv::has_shuffle_lds_candidate(&m, ctx.vk.shared_max as usize) {
        let mut x = m.clone();
        if spv::shuffle_lds(&mut x, ctx.vk.shared_max as usize)
            .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?
            > 0
        {
            mods.push((ctx.vk.mod_shuffle_lds, x.to_bytes()));
        }
    }
    if stage == "vs" {
        if let Some(tf_val) = job.get("tf") {
            let streams = tf_json_to_spv_streams(tf_val);
            if !streams.is_empty() {
                let mut x = m.clone();
                if spv::tf_capture(&mut x, &streams)
                    .map_err(|e| PolarError::InvalidInput(format!("ValueError: {e}")))?
                {
                    mods.push((ctx.vk.mod_tf, x.to_bytes()));
                }
            }
        }
    }

    StageTimers::add(&ctx.timers.spv_ns, t_spv);
    let t_val = Instant::now();
    for (_, data) in &mods {
        if let Some(err) = vh.validate(data) {
            StageTimers::add(&ctx.timers.val_ns, t_val);
            let cut: String = err.chars().take(200).collect();
            return Ok(FinishOutcome::failed("spirv-val failed", cut));
        }
    }
    StageTimers::add(&ctx.timers.val_ns, t_val);
    let t_spv2 = Instant::now();

    let mut fa = facts_of(stage, &m, &job, res, iout_opt.as_ref(), ctx.vk);
    if hmma_active {
        fa.flags |= ctx.vk.f_hmma;
        fa.hmma_fns = vec![spv::HMMA_NAME.to_owned()];
    }
    if gl {
        fa.flags |= ctx.vk.f_gl_depth;
    }
    if alpha {
        fa.flags |= ctx.vk.f_alpha_test;
    }
    if vcull {
        fa.flags |= ctx.vk.f_viewport_cull;
    }
    let ms_prim = stage == "ms"
        && res
            .get("mesh")
            .and_then(Value::as_object)
            .and_then(|mo| mo.get("primitive_locations"))
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
    if !prim.is_empty() || ms_prim {
        fa.flags |= ctx.vk.f_mesh_prim;
    }
    fa.uint_mask = uint_mask;
    fa.variants = mods.iter().map(|(v, _)| *v).collect();

    let mut shared = job.get("shared").and_then(Value::as_u64).unwrap_or(0);
    let sp_obj = res.get("shared_spill").and_then(Value::as_object);
    for e in &mut binds {
        if e.kind == ctx.abi.kind_shared_spill {
            match sp_obj {
                None => e.kind = ctx.abi.kind_unknown.clone(),
                Some(sp) => {
                    e.bytes = Some(sp.get("bytes").and_then(Value::as_u64).unwrap_or(0) as u32);
                    shared = sp.get("workgroup").and_then(Value::as_u64).unwrap_or(0);
                }
            }
        }
    }

    let local: Vec<u64> = job
        .get("local")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .map(|a| a.iter().map(|v| v.as_u64().unwrap_or(1)).collect())
        .unwrap_or_else(|| vec![1, 1, 1]);
    let notes: Vec<String> = res
        .get("notes")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let mesh_raw = raw_res_json_field(&res_bytes, "mesh");
    let tf_raw = format_tf_value_json(job.get("tf"));
    let drv = drv_reads(&binds, &m, ctx.abi);
    let pc_paired = ctx.pc_of.get(key).map(String::as_str).unwrap_or("");
    let source = format!("{pkg_name}#{rec_idx}");

    let refl_json = format_fresh_refl_json(
        key,
        stage,
        &source,
        pc_paired,
        &hex_lower(c1),
        &local,
        shared,
        &notes,
        &pad,
        mesh_raw.as_deref(),
        &prim,
        &dropped,
        &added,
        n_precise,
        hmma_val,
        &drv,
        tf_raw.as_deref(),
        tess_mode,
        &fa,
        &binds,
    );

    // Precompute the exact `vk_android_delta::entry_hash` directly from in-memory structs while
    // uncompressed SPIR-V is hot in RAM, avoiding JSON round-trips and read-back during `check_lib`.
    let (ent_bytes, bb_bytes, c1_bytes) = entry_parts_direct(
        key,
        stage,
        &binds,
        &fa,
        c1,
        &local,
        shared,
        job.get("tf"),
        mods.len() as u8,
        ctx.abi,
        ctx.vk,
    )?;
    let spv_slices: Vec<(u8, &[u8])> = mods.iter().map(|(v, b)| (*v, b.as_slice())).collect();
    let precomputed_hash = entry_hash(&ent_bytes, &bb_bytes, &c1_bytes, &spv_slices);

    StageTimers::add(&ctx.timers.spv_ns, t_spv2);
    let t_zstd = Instant::now();
    let packed_mods: Vec<(u8, u32, Vec<u8>, u8)> = mods
        .into_iter()
        .map(|(variant, data)| {
            let sz = data.len() as u32;
            let (stored, codec) = pack_module(&data, ctx.raw_mode, ctx.zlevel, ctx.vk);
            (variant, sz, stored, codec)
        })
        .collect();
    StageTimers::add(&ctx.timers.zstd_ns, t_zstd);

    Ok(FinishOutcome {
        st: "ok".to_owned(),
        err: String::new(),
        refl_json: Some(refl_json),
        entry_hash: Some(precomputed_hash),
        mods: packed_mods,
    })
}

struct PackedEntry {
    entry: [u8; 64],
    binds: Vec<u8>,
    c1: Vec<u8>,
}

/// Compact per-shader result kept across `read_all -> write_library -> index.json -> check_lib`.
///
/// Drops the bulky parsed `serde_json::Value` tree immediately on each worker thread after
/// pre-packing `entry_parts` and folding reflection summary counters into [`SummaryAcc`].
struct CompactResult {
    key: String,
    st: String,
    err: String,
    refl_raw: Option<String>,
    packed: Option<PackedEntry>,
    modules: Vec<ReadModule>,
    entry_hash: Option<String>,
}

/// Incremental reflection summary accumulator (replaces retaining 65k+ `serde_json::Value` trees).
#[derive(Default)]
struct SummaryAcc {
    fresh_ok_cnt: usize,
    gl_depth_cnt: usize,
    fl_counts: BTreeMap<String, usize>,
    v_counts: BTreeMap<u64, usize>,
    cap_counts: BTreeMap<String, usize>,
    ext_counts: BTreeMap<String, usize>,
    kind_counts: BTreeMap<String, usize>,
    mx_set0: BTreeMap<String, usize>,
    noreg_cnt: usize,
    unk_cnt: usize,
    precise_sum: u64,
    precise_sh: usize,
    dr_counts: BTreeMap<String, usize>,
    vs_base_inst: usize,
    c0_dyn: usize,
    f64_left: usize,
    sf64_cnt: usize,
    vs_pad_cnt: usize,
    int_in_cnt: usize,
    hmma_counts: BTreeMap<String, usize>,
    hmma_lds_sum: u64,
    hmma_lds_sh: usize,
    shuf_lds_cnt: usize,
}

impl SummaryAcc {
    fn observe(&mut self, x: &Value, abi: &DmshAbi, vk: &VkAbi) {
        self.fresh_ok_cnt += 1;
        let flags = x.get("flags").and_then(Value::as_u64).unwrap_or(0);
        if (flags & u64::from(vk.f_gl_depth)) != 0 {
            self.gl_depth_cnt += 1;
        }
        if (flags & u64::from(vk.f_softfloat64)) != 0 {
            self.sf64_cnt += 1;
        }
        for (name, val) in &vk.values {
            if let (Some(rest), Some(bit)) = (name.strip_prefix("F_"), val.as_u64()) {
                if (flags & bit) != 0 {
                    *self.fl_counts.entry(rest.to_ascii_lowercase()).or_insert(0) += 1;
                }
            }
        }
        if let Some(vs) = x.get("variants").and_then(Value::as_array) {
            let mut has_shuf_lds = false;
            for v in vs {
                if let Some(n) = v.as_u64() {
                    *self.v_counts.entry(n).or_insert(0) += 1;
                    if n == u64::from(vk.mod_shuffle_lds) {
                        has_shuf_lds = true;
                    }
                }
            }
            if has_shuf_lds {
                self.shuf_lds_cnt += 1;
            }
        }
        if let Some(cs) = x.get("caps").and_then(Value::as_array) {
            for c in cs {
                if let Some(s) = c.as_str() {
                    *self.cap_counts.entry(s.to_owned()).or_insert(0) += 1;
                    if s == "Float64" {
                        self.f64_left += 1;
                    }
                }
            }
        }
        if let Some(es) = x.get("exts").and_then(Value::as_array) {
            for e in es {
                if let Some(s) = e.as_str() {
                    *self.ext_counts.entry(s.to_owned()).or_insert(0) += 1;
                }
            }
        }
        let st_s = x.get("stage").and_then(Value::as_str).unwrap_or("");
        let mut set0_n = 0usize;
        let mut has_noreg = false;
        let mut has_unk = false;
        if let Some(bs) = x.get("bindings").and_then(Value::as_array) {
            for b in bs {
                let ks = b.get("kind").and_then(Value::as_str).unwrap_or("?");
                let kn = kind_suffix(ks, abi).unwrap_or("UNKNOWN");
                let label = match b.get("skind").and_then(Value::as_str) {
                    Some(sk) if !sk.is_empty() => {
                        let skn = kind_suffix(sk, abi).unwrap_or("UNKNOWN");
                        format!("{kn}+{skn}").to_ascii_lowercase()
                    }
                    _ => kn.to_ascii_lowercase(),
                };
                *self.kind_counts.entry(label).or_insert(0) += 1;
                if b.get("set").and_then(Value::as_u64) == Some(u64::from(vk.set_draw)) {
                    set0_n += 1;
                }
                let bf = b.get("flags").and_then(Value::as_u64).unwrap_or(0);
                if (bf & u64::from(vk.bf_noslot)) != 0 {
                    has_noreg = true;
                }
                if ks == abi.kind_unknown
                    || b.get("skind").and_then(Value::as_str) == Some(abi.kind_unknown.as_str())
                {
                    has_unk = true;
                }
            }
        }
        let entry_mx = self.mx_set0.entry(st_s.to_owned()).or_insert(0);
        if set0_n > *entry_mx {
            *entry_mx = set0_n;
        }
        if has_noreg {
            self.noreg_cnt += 1;
        }
        if has_unk {
            self.unk_cnt += 1;
        }
        let pr = x.get("precise").and_then(Value::as_u64).unwrap_or(0);
        if pr > 0 {
            self.precise_sum += pr;
            self.precise_sh += 1;
        }
        if let Some(dr) = x.get("drv_reads").and_then(Value::as_object) {
            for (bank, info) in dr {
                *self.dr_counts.entry(bank.clone()).or_insert(0) += 1;
                if bank == "0" {
                    if info
                        .get("dynamic")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        self.c0_dyn += 1;
                    }
                    if st_s == "vs"
                        && info
                            .get("offsets")
                            .and_then(Value::as_array)
                            .is_some_and(|offs| {
                                offs.iter()
                                    .any(|o| o.as_u64() == Some(u64::from(abi.c0_base_instance)))
                            })
                    {
                        self.vs_base_inst += 1;
                    }
                }
            }
        }
        if x.get("vs_pad")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
        {
            self.vs_pad_cnt += 1;
        }
        if let Some(vin) = x.get("vin").and_then(Value::as_object) {
            self.int_in_cnt += vin
                .values()
                .filter(|v| v.as_u64().unwrap_or(0) != 0)
                .count();
        }
        if let Some(hf) = x.get("hmma_fns").and_then(Value::as_array) {
            for h in hf {
                if let Some(s) = h.as_str() {
                    *self.hmma_counts.entry(s.to_owned()).or_insert(0) += 1;
                }
            }
        }
        if let Some(hl) = x.get("hmma_lds").and_then(Value::as_u64) {
            if hl > 0 {
                self.hmma_lds_sum += hl;
                self.hmma_lds_sh += 1;
            }
        }
    }

    fn merge(&mut self, other: Self) {
        self.fresh_ok_cnt += other.fresh_ok_cnt;
        self.gl_depth_cnt += other.gl_depth_cnt;
        for (k, v) in other.fl_counts {
            *self.fl_counts.entry(k).or_insert(0) += v;
        }
        for (k, v) in other.v_counts {
            *self.v_counts.entry(k).or_insert(0) += v;
        }
        for (k, v) in other.cap_counts {
            *self.cap_counts.entry(k).or_insert(0) += v;
        }
        for (k, v) in other.ext_counts {
            *self.ext_counts.entry(k).or_insert(0) += v;
        }
        for (k, v) in other.kind_counts {
            *self.kind_counts.entry(k).or_insert(0) += v;
        }
        for (k, v) in other.mx_set0 {
            let e = self.mx_set0.entry(k).or_insert(0);
            if v > *e {
                *e = v;
            }
        }
        self.noreg_cnt += other.noreg_cnt;
        self.unk_cnt += other.unk_cnt;
        self.precise_sum += other.precise_sum;
        self.precise_sh += other.precise_sh;
        for (k, v) in other.dr_counts {
            *self.dr_counts.entry(k).or_insert(0) += v;
        }
        self.vs_base_inst += other.vs_base_inst;
        self.c0_dyn += other.c0_dyn;
        self.f64_left += other.f64_left;
        self.sf64_cnt += other.sf64_cnt;
        self.vs_pad_cnt += other.vs_pad_cnt;
        self.int_in_cnt += other.int_in_cnt;
        for (k, v) in other.hmma_counts {
            *self.hmma_counts.entry(k).or_insert(0) += v;
        }
        self.hmma_lds_sum += other.hmma_lds_sum;
        self.hmma_lds_sh += other.hmma_lds_sh;
        self.shuf_lds_cnt += other.shuf_lds_cnt;
    }
}

#[allow(clippy::too_many_arguments)]
fn read_all(
    order: &[String],
    res_dir: &Path,
    index: &ResultIndex,
    loose: bool,
    abi: &DmshAbi,
    vk: &VkAbi,
    nj: usize,
    tracker: &ProgressTracker,
) -> Result<(Vec<CompactResult>, Vec<String>, SummaryAcc)> {
    let total_s = fmt_commas(order.len() as u64);
    tracker.stage(
        &format!("reading the translated shaders: 0 of {total_s}"),
        0.0,
    );
    type ReadItem = std::result::Result<CompactResult, (String, ReadResultError)>;
    let done = AtomicUsize::new(0);
    let read_chunk = |chunk: &[String]| -> (Vec<ReadItem>, SummaryAcc) {
        let mut local_sum = SummaryAcc::default();
        let mut out = Vec::with_capacity(chunk.len());
        for k in chunk {
            let loc = index.loc_or_single(res_dir, k);
            let item = match read_result_at(&loc, k, loose, vk) {
                Ok(mut r) => {
                    if r.st == "ok" {
                        let Some(refl) = r.refl.take() else {
                            out.push(Err((
                                k.clone(),
                                ReadResultError::Other(PolarError::InvalidInput(format!(
                                    "{}: ok result missing reflection",
                                    r.key
                                ))),
                            )));
                            continue;
                        };
                        match entry_parts(&r.key, &refl, r.modules.len() as u8, abi, vk) {
                            Ok((entry, binds, c1)) => {
                                if refl.get("reused").is_none_or(Value::is_null) {
                                    local_sum.observe(&refl, abi, vk);
                                }
                                let refl_raw =
                                    r.refl_raw.or_else(|| serde_json::to_string(&refl).ok());
                                Ok(CompactResult {
                                    key: r.key,
                                    st: r.st,
                                    err: r.err,
                                    refl_raw,
                                    packed: Some(PackedEntry { entry, binds, c1 }),
                                    modules: r.modules,
                                    entry_hash: r.entry_hash,
                                })
                            }
                            Err(e) => Err((k.clone(), ReadResultError::Other(e))),
                        }
                    } else {
                        Ok(CompactResult {
                            key: r.key,
                            st: r.st,
                            err: r.err,
                            refl_raw: None,
                            packed: None,
                            modules: r.modules,
                            entry_hash: r.entry_hash,
                        })
                    }
                }
                Err(e) => Err((k.clone(), e)),
            };
            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
            if (n & 255) == 0 || n == order.len() {
                tracker.stage(
                    &format!(
                        "reading the translated shaders: {} of {total_s}",
                        fmt_commas(n as u64)
                    ),
                    0.5,
                );
            }
            out.push(item);
        }
        (out, local_sum)
    };

    let n_threads = nj.clamp(1, 8);
    let chunks: Vec<(Vec<ReadItem>, SummaryAcc)> = if n_threads <= 1 || order.len() < 64 {
        vec![read_chunk(order)]
    } else {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(n_threads)
            .build()
            .map_err(|e| PolarError::InvalidInput(format!("building read_all thread pool: {e}")))?;
        pool.install(|| order.par_chunks(256).map(read_chunk).collect())
    };

    let mut missing: Vec<String> = Vec::new();
    let mut rs = Vec::with_capacity(order.len());
    let mut cut = Vec::new();
    let mut summary = SummaryAcc::default();
    for (items, local_sum) in chunks {
        summary.merge(local_sum);
        for item in items {
            match item {
                Ok(r) => rs.push(r),
                Err((k, ReadResultError::Cut(_))) => cut.push(k),
                Err((k, ReadResultError::Other(PolarError::Io { source, .. })))
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    missing.push(k);
                }
                Err((_, ReadResultError::Other(e))) => return Err(e),
            }
        }
    }
    if !missing.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "{} shaders have no result (the translator wrote neither a module nor a reason for them, from {}): run again",
            missing.len(),
            missing[0]
        )));
    }
    Ok((rs, cut, summary))
}

enum BlobPiece<'a> {
    Inline(Vec<u8>),
    Payload(&'a crate::results::StoredPayload),
}

impl BlobPiece<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Inline(v) => v.len(),
            Self::Payload(p) => p.len(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn write_library(
    results: &mut [CompactResult],
    out_dir: &Path,
    chain_ver: &str,
    vkv: &str,
    game_id: &str,
    inputs_dig: &str,
    abi_dig: &str,
    vk: &VkAbi,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<(PathBuf, u64)> {
    let mut ok: Vec<(u64, usize)> = Vec::new();
    for (idx, r) in results.iter().enumerate() {
        if r.st == "ok" {
            let ku = u64::from_str_radix(&r.key, 16)
                .map_err(|_| PolarError::InvalidInput(format!("invalid key {}", r.key)))?;
            ok.push((ku, idx));
        }
    }
    ok.sort_by_key(|(ku, _)| *ku);

    let mut entries: Vec<u8> = Vec::with_capacity(ok.len() * vk.entry_size);
    let mut binds: Vec<u8> = Vec::new();
    let mut mods: Vec<u8> = Vec::new();
    let mut pieces: Vec<(u64, BlobPiece<'_>)> = Vec::new();
    let mut blen: u64 = 0;
    let mut nb: u32 = 0;
    let mut nm: u32 = 0;

    fn push_piece<'a>(
        blen: &mut u64,
        pieces: &mut Vec<(u64, BlobPiece<'a>)>,
        piece: BlobPiece<'a>,
    ) -> Result<u64> {
        let pad = (16 - (*blen % 16)) % 16;
        *blen += pad;
        let off = *blen;
        let plen = piece.len() as u64;
        pieces.push((off, piece));
        *blen += plen;
        if *blen > BLOB_MAX {
            return Err(PolarError::InvalidInput(format!(
                "the library blob passes {} TiB, the most a module record addresses",
                BLOB_MAX >> 40
            )));
        }
        Ok(off)
    }

    // Consume `packed` before borrowing `results` immutably for `BlobPiece::Payload(&m.stored)`.
    let mut packed_in_order: Vec<PackedEntry> = Vec::with_capacity(ok.len());
    for &(_, idx) in &ok {
        let packed = results[idx].packed.take().ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "{}: ok result missing packed entry",
                results[idx].key
            ))
        })?;
        packed_in_order.push(packed);
    }

    for (
        (_, idx),
        PackedEntry {
            mut entry,
            binds: bb,
            c1,
        },
    ) in ok.iter().zip(packed_in_order)
    {
        let r = &results[*idx];
        let c1_off = if !c1.is_empty() {
            push_piece(&mut blen, &mut pieces, BlobPiece::Inline(c1))?
        } else {
            0
        };
        let b0 = nb;
        let m0 = nm;
        for m in &r.modules {
            let off = push_piece(&mut blen, &mut pieces, BlobPiece::Payload(&m.stored))?;
            mods.extend_from_slice(&pack_mod(
                (off & 0xFFFF_FFFF) as u32,
                m.size,
                m.stored.len() as u32,
                m.variant,
                m.codec,
                (off >> 32) as u16,
            ));
            nm += 1;
        }
        nb += (bb.len() / vk.bind_size) as u32;
        binds.extend_from_slice(&bb);

        let pos_vals = [m0, b0, (c1_off & 0xFFFF_FFFF) as u32, (c1_off >> 32) as u32];
        for (o, v) in ENTRY_POS_OFFSETS.iter().zip(pos_vals.iter()) {
            entry[*o..*o + 4].copy_from_slice(&v.to_le_bytes());
        }
        entries.extend_from_slice(&entry);
    }

    let hs = vk.header_size as u32;
    let eo = hs;
    let bo = eo + entries.len() as u32;
    let mo = bo + binds.len() as u32;
    let raw_end = u64::from(mo) + mods.len() as u64;
    let blob_off = raw_end.div_ceil(16) * 16;

    let head = pack_header(
        vk.lib_magic,
        vk.lib_version,
        chain_ver,
        vkv,
        game_id,
        inputs_dig,
        ok.len() as u32,
        eo,
        nb,
        bo,
        nm,
        mo,
        blob_off,
        blen,
        vk.subgroup_size,
        vk.ssbo_align,
        abi_dig,
    );

    let path = out_dir.join(&vk.lib_file);
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    let write_res: Result<()> = (|| {
        let f = File::create(&tmp)
            .map_err(|e| PolarError::io(format!("creating {}", tmp.display()), e))?;
        let mut w = BufWriter::with_capacity(4 << 20, f);
        w.write_all(&head)
            .and_then(|()| w.write_all(&entries))
            .and_then(|()| w.write_all(&binds))
            .and_then(|()| w.write_all(&mods))
            .map_err(|e| PolarError::io(format!("writing tables of {}", tmp.display()), e))?;
        let hdr_pad = (blob_off - raw_end) as usize;
        if hdr_pad > 0 {
            w.write_all(&[0u8; 16][..hdr_pad])
                .map_err(|e| PolarError::io(format!("padding {}", tmp.display()), e))?;
        }

        let total_mb = fmt_commas(blen >> 20);
        tracker.stage(
            &format!("writing the shader library: 0 of {total_mb} MB"),
            0.0,
        );
        let mut pos: u64 = 0;
        let zeros = [0u8; 16];
        const FD_CACHE_CAP: usize = 32;
        struct FdCache {
            cap: usize,
            entries: Vec<(PathBuf, File)>,
        }
        impl FdCache {
            fn read_payload(&mut self, payload: &crate::results::StoredPayload) -> Result<Vec<u8>> {
                let crate::results::StoredPayload::FileSlice { path, .. } = payload else {
                    return payload.read_bytes();
                };
                if let Some(pos) = self.entries.iter().position(|(p, _)| p == path) {
                    let last = self.entries.len() - 1;
                    if pos != last {
                        self.entries.swap(pos, last);
                    }
                    return payload.read_bytes_from(&mut self.entries[last].1);
                }
                let mut file = File::open(path)
                    .map_err(|e| PolarError::io(format!("opening {}", path.display()), e))?;
                let bytes = payload.read_bytes_from(&mut file)?;
                if self.entries.len() >= self.cap {
                    self.entries.remove(0);
                }
                self.entries.push((path.clone(), file));
                Ok(bytes)
            }
        }
        let mut fd_cache = FdCache {
            cap: FD_CACHE_CAP,
            entries: Vec::with_capacity(FD_CACHE_CAP),
        };
        for (off, piece) in pieces {
            cancel.check()?;
            let pad = (off - pos) as usize;
            if pad > 0 {
                w.write_all(&zeros[..pad])
                    .map_err(|e| PolarError::io(format!("padding blob {}", tmp.display()), e))?;
            }
            match piece {
                BlobPiece::Inline(bytes) => {
                    w.write_all(&bytes)
                        .map_err(|e| PolarError::io(format!("writing c1 {}", tmp.display()), e))?;
                    pos = off + bytes.len() as u64;
                }
                BlobPiece::Payload(payload) => {
                    let bytes = fd_cache.read_payload(payload)?;
                    w.write_all(&bytes)
                        .map_err(|e| PolarError::io(format!("writing mod {}", tmp.display()), e))?;
                    pos = off + bytes.len() as u64;
                }
            }
            tracker.stage(
                &format!(
                    "writing the shader library: {} of {total_mb} MB",
                    fmt_commas(pos >> 20)
                ),
                0.5,
            );
        }
        tracker.stage("saving the shader library to storage", 0.0);
        w.flush()
            .map_err(|e| PolarError::io(format!("flushing {}", tmp.display()), e))?;
        let inner = w
            .into_inner()
            .map_err(|e| PolarError::io(format!("flushing {}", tmp.display()), e.into_error()))?;
        inner
            .sync_all()
            .map_err(|e| PolarError::io(format!("fsync {}", tmp.display()), e))?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, &path)
        .map_err(|e| PolarError::io(format!("renaming {}", path.display()), e))?;
    Ok((path, blob_off + blen))
}

fn load_dual_want(g: &game::Game) -> Result<HashSet<String>> {
    let p = g.table("dual_want.tsv");
    if !p.exists() {
        return Ok(HashSet::new());
    }
    let text = fs::read_to_string(&p)
        .map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
    let mut out = HashSet::new();
    for l in text.lines() {
        let t = l.trim();
        if !t.is_empty() && !t.starts_with('#') {
            if let Some(first) = t.split_whitespace().next() {
                out.insert(first.to_owned());
            }
        }
    }
    Ok(out)
}

fn compute_mesh_prim(
    facts_map: &BTreeMap<String, Value>,
    vs_of: &HashMap<String, BTreeSet<String>>,
    log: &LogSink,
) -> HashMap<String, BTreeSet<u32>> {
    let mut mesh_prim: HashMap<String, BTreeSet<u32>> = HashMap::new();
    let mut prim_of: BTreeMap<String, BTreeMap<String, BTreeSet<u32>>> = BTreeMap::new();

    for (k, f) in facts_map {
        let Some(mesh_arr) = f.get("mesh").and_then(Value::as_array) else {
            continue;
        };
        if mesh_arr.is_empty() || mesh_arr[0].as_i64().unwrap_or(0) == 0 {
            continue;
        }
        let ints: Vec<i64> = mesh_arr.iter().filter_map(Value::as_i64).collect();
        let mut s = BTreeSet::new();
        if let Some(neg1_rel) = ints
            .get(3..)
            .and_then(|sl| sl.iter().position(|&v| v == -1))
        {
            let neg1 = 3 + neg1_rel;
            let end = ints
                .get(neg1..)
                .and_then(|sl| sl.iter().position(|&v| v == -2))
                .map_or(ints.len(), |r| neg1 + r);
            for &c in &ints[neg1 + 1..end] {
                if c >= 4 {
                    s.insert(((c - 4) / 4) as u32);
                }
            }
        }
        if let Some(pair_arr) = f.get("pair").and_then(Value::as_array) {
            for p_val in pair_arr {
                if let Some(p) = p_val.as_str() {
                    mesh_prim.entry(p.to_owned()).or_default().extend(&s);
                    prim_of
                        .entry(p.to_owned())
                        .or_default()
                        .insert(k.clone(), s.clone());
                }
            }
        }
    }

    for (p, m) in &prim_of {
        let uniq: BTreeSet<&BTreeSet<u32>> = m.values().collect();
        if uniq.len() > 1 {
            let desc = m
                .iter()
                .map(|(k, s)| {
                    let v: Vec<u32> = s.iter().copied().collect();
                    format!("{k} {v:?}")
                })
                .collect::<Vec<_>>()
                .join(", ");
            let _ = log.emit_red(&format!(
                "pixel shader {p}: its mesh programs write different inputs per primitive {desc}"
            ));
        }
    }

    mesh_prim.retain(|_, s| !s.is_empty());
    let conflict_ps: Vec<String> = mesh_prim
        .keys()
        .filter(|p| vs_of.get(*p).is_some_and(|s| !s.is_empty()))
        .cloned()
        .collect();
    for p in conflict_ps {
        let prims: Vec<u32> = mesh_prim
            .get(&p)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        let vs_sample: Vec<String> = vs_of
            .get(&p)
            .map(|s| s.iter().take(3).cloned().collect())
            .unwrap_or_default();
        let _ = log.emit_red(&format!(
            "pixel shader {p} is drawn with mesh programs (per-primitive inputs {prims:?}) and with vertex shaders {vs_sample:?}: its inputs are left per vertex"
        ));
        mesh_prim.remove(&p);
    }
    mesh_prim
}

fn load_manifest(g: &game::Game, vkv: &str, inputs: &str) -> (Option<Manifest>, String) {
    let p = g.table(MANIFEST_FILE);
    let text = match fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (None, format!("no {}", p.display()));
        }
        Err(e) => return (None, format!("{}: {e}", p.display())),
    };
    let m = match parse_manifest(&text) {
        Ok(m) => m,
        Err(e) => return (None, format!("{}: {e}", p.display())),
    };
    if m.version != vkv || m.game != g.id || m.inputs != inputs {
        return (
            None,
            format!(
                "{} is of version {}, game {}, inputs {}; this build is {vkv}, {}, {inputs}",
                p.display(),
                m.version,
                m.game,
                m.inputs,
                g.id
            ),
        );
    }
    (Some(m), String::new())
}

fn older_libraries(
    env: &EnvOverlay,
    cache_root: &Path,
    out_dir: &Path,
    game_id: &str,
    vk: &VkAbi,
    log: &LogSink,
) -> Vec<VkLibrary> {
    let roots: Vec<PathBuf> = match env.get_non_empty("DMSH_VK_DELTA_FROM") {
        Some(raw) => std::env::split_paths(raw)
            .filter(|p| !p.as_os_str().is_empty())
            .collect(),
        None => vec![cache_root.to_path_buf()],
    };
    let mut files: Vec<PathBuf> = Vec::new();
    for r in roots {
        if r.is_file() {
            files.push(r);
            continue;
        }
        let direct = r.join(&vk.lib_file);
        if direct.is_file() {
            files.push(direct);
            continue;
        }
        if let Ok(entries) = fs::read_dir(&r) {
            for ent in entries.flatten() {
                let name = ent.file_name();
                let name_s = name.to_string_lossy();
                if name_s.starts_with(&vk.dir_prefix) {
                    let cand = ent.path().join(&vk.lib_file);
                    if cand.is_file() {
                        files.push(cand);
                    }
                }
            }
        }
    }
    let out_real = fs::canonicalize(out_dir).unwrap_or_else(|_| out_dir.to_path_buf());
    let mut uniq: BTreeSet<PathBuf> = BTreeSet::new();
    for f in files {
        uniq.insert(fs::canonicalize(&f).unwrap_or(f));
    }
    let mut libs: Vec<(SystemTime, VkLibrary)> = Vec::new();
    for f in uniq {
        if f.parent() == Some(out_real.as_path()) {
            continue;
        }
        match VkLibrary::open(&f, vk) {
            Ok(l) => {
                if l.game == game_id {
                    let mtime = fs::metadata(&f)
                        .and_then(|m| m.modified())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    libs.push((mtime, l));
                }
            }
            Err(e) => {
                let _ = log.emit_line(&format!("delta: {} skipped: {e}", f.display()));
            }
        }
    }
    libs.sort_by_key(|a| std::cmp::Reverse(a.0));
    libs.into_iter().map(|(_, l)| l).collect()
}

#[allow(clippy::too_many_arguments)]
fn emit_summary(
    results: &[CompactResult],
    summary: &SummaryAcc,
    reused: &BTreeSet<String>,
    stage_of: &HashMap<String, String>,
    lib_path: &Path,
    lib_size: u64,
    game_id: &str,
    inputs_dig: &str,
    chain_ver: &str,
    vkv: &str,
    tools_dig: &str,
    val_mode: ValidateMode,
    abi: &DmshAbi,
    vk: &VkAbi,
    log: &LogSink,
) {
    let mut st_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for r in results {
        *st_counts.entry(r.st.as_str()).or_insert(0) += 1;
    }
    if !reused.is_empty() {
        let _ = log.emit_line(&format!(
            "kept from older libraries: {} shaders (the counts below are of the {} translated here)",
            reused.len(),
            summary.fresh_ok_cnt
        ));
    }
    let ok_cnt = st_counts.get("ok").copied().unwrap_or(0);
    let other_st = st_counts
        .iter()
        .filter(|&(k, _)| *k != "ok")
        .map(|(k, v)| format!("{k} {v}"))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = log.emit_line(&format!(
        "shaders {}: ok {ok_cnt}, {other_st}",
        results.len()
    ));

    let mut stage_tot: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for r in results {
        let s = stage_of.get(&r.key).map(String::as_str).unwrap_or("");
        let e = stage_tot.entry(s).or_insert((0, 0));
        e.1 += 1;
        if r.st == "ok" {
            e.0 += 1;
        }
    }
    let by_stage = stage_tot
        .iter()
        .map(|(s, (ok_n, tot))| format!("{s} {ok_n}/{tot}"))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = log.emit_line(&format!("  by stage: {by_stage}"));

    if let Ok(norm_re) = Regex::new(r"\b[0-9a-f]{16}\b|%\d+|\d+") {
        for (&lvl, _) in st_counts.iter().filter(|&(k, _)| *k != "ok") {
            let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
            for r in results.iter().filter(|r| r.st == lvl) {
                let norm = norm_re.replace_all(&r.err, "#").into_owned();
                *reasons.entry(norm).or_insert(0) += 1;
            }
            let mut top: Vec<(String, usize)> = reasons.into_iter().collect();
            top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            for (e, n) in top.into_iter().take(10) {
                let _ = log.emit_line(&format!("  [{lvl}] {n:5}  {e}"));
            }
        }
    }

    let mods_cnt: usize = results
        .iter()
        .filter(|r| r.st == "ok")
        .map(|r| r.modules.len())
        .sum();
    let raw_bytes: u64 = results
        .iter()
        .filter(|r| r.st == "ok")
        .flat_map(|r| r.modules.iter())
        .map(|m| u64::from(m.size))
        .sum();
    let val_summary = match val_mode {
        ValidateMode::Full => "every one valid for spirv-val --target-env vulkan1.3",
        ValidateMode::Fast => "structurally verified (DMSH_VK_VALIDATE=fast)",
        ValidateMode::Off => "validation skipped (DMSH_VK_VALIDATE=off)",
    };
    let _ = log.emit_line(&format!(
        "modules {mods_cnt}, {val_summary} ({} with the GL depth constant); library {}: {:.1} MB ({:.1} MB of SPIR-V before compression)",
        summary.gl_depth_cnt,
        lib_path.display(),
        lib_size as f64 / 1e6,
        raw_bytes as f64 / 1e6
    ));

    let flags_s = summary
        .fl_counts
        .iter()
        .map(|(k, v)| format!("{k} {v}"))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = log.emit_line(&format!("flags: {flags_s}"));

    let mut mod_names: BTreeMap<u64, String> = BTreeMap::new();
    for (name, val) in &vk.values {
        if let (Some(rest), Some(v)) = (name.strip_prefix("MOD_"), val.as_u64()) {
            mod_names.insert(v, rest.to_ascii_lowercase());
        }
    }
    let var_s = summary
        .v_counts
        .iter()
        .map(|(v, n)| {
            let name = mod_names.get(v).cloned().unwrap_or_else(|| v.to_string());
            format!("{name} {n}")
        })
        .collect::<Vec<_>>()
        .join(", ");
    let _ = log.emit_line(&format!(
        "modules by variant: {var_s}; translator answers: subgroup size {}, storage buffer alignment {}, geometry passthrough by the shader, gather bias {GATHER_BIAS} bits",
        vk.subgroup_size, vk.ssbo_align
    ));

    let mut caps_sorted: Vec<(&String, &usize)> = summary.cap_counts.iter().collect();
    caps_sorted.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    let _ = log.emit_line(&format!(
        "capabilities: {}",
        caps_sorted
            .iter()
            .map(|(c, n)| format!("{c} {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    let mut exts_sorted: Vec<(&String, &usize)> = summary.ext_counts.iter().collect();
    exts_sorted.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    let exts_s = if exts_sorted.is_empty() {
        "none".to_owned()
    } else {
        exts_sorted
            .iter()
            .map(|(c, n)| format!("{c} {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = log.emit_line(&format!("extensions: {exts_s}"));

    let mut kinds_sorted: Vec<(&String, &usize)> = summary.kind_counts.iter().collect();
    kinds_sorted.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    let _ = log.emit_line(&format!(
        "binding kinds: {}",
        kinds_sorted
            .iter()
            .map(|(k, n)| format!("{k} {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    let _ = log.emit_line(&format!(
        "most set-0 bindings in one shader: {} (range {} a stage)",
        summary
            .mx_set0
            .iter()
            .map(|(s, n)| format!("{s} {n}"))
            .collect::<Vec<_>>()
            .join(", "),
        vk.stage_bindings
    ));
    let _ = log.emit_line(&format!(
        "shaders with a binding whose slot was not decoded {}, with an unrecognized binding kind {}",
        summary.noreg_cnt, summary.unk_cnt
    ));
    let _ = log.emit_line(&format!(
        "min / max / clamp made NaN-exact (NMin / NMax / NClamp): {} in {} shaders",
        summary.precise_sum, summary.precise_sh
    ));
    let dr_s = if summary.dr_counts.is_empty() {
        "none".to_owned()
    } else {
        summary
            .dr_counts
            .iter()
            .map(|(b, n)| format!("c{b} in {n} shaders"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = log.emit_line(&format!(
        "driver segment reads: {dr_s}; vertex shaders reading the base instance word c0 + {:#x}: {}; c0 read at a computed index: {}",
        abi.c0_base_instance, summary.vs_base_inst, summary.c0_dyn
    ));
    let _ = log.emit_line(&format!(
        "64-bit float types left: {} shaders; FP64 lowered to FP32 by the translator: {}",
        summary.f64_left, summary.sf64_cnt
    ));
    let _ = log.emit_line(&format!(
        "vertex shaders padded for their pixel shaders: {}; integer-only inputs retyped: {} inputs",
        summary.vs_pad_cnt, summary.int_in_cnt
    ));
    if !summary.hmma_counts.is_empty() {
        let hm_s = summary
            .hmma_counts
            .iter()
            .map(|(n, c)| format!("{n} in {c} shaders"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = log.emit_line(&format!(
            "matrix helpers (cooperative matrix candidates): {hm_s}"
        ));
        let _ = log.emit_line(&format!(
            "HMMA helper calls lowered at their sites (hmma_lds): {} in {} shaders",
            summary.hmma_lds_sum, summary.hmma_lds_sh
        ));
    }
    let _ = log.emit_line(&format!(
        "compute modules with their shuffles through workgroup memory (MOD_SHUFFLE_LDS): {}",
        summary.shuf_lds_cnt
    ));
    let same_note = if tools_dig != vkv {
        format!(" (tools {tools_dig}, vk_android_same.tsv)")
    } else {
        String::new()
    };
    let _ = log.emit_line(&format!(
        "library: game {game_id}, inputs {inputs_dig}, chain {chain_ver}, vk chain {vkv}{same_note}"
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use polar_core::EXIT_INTERRUPTED;

    #[test]
    fn xlate_gate_cancels_immediately_with_exit_130() {
        let cancel = CancelToken::new();
        let gate = XlateGate::new(1);
        let _held = gate
            .acquire(&cancel)
            .unwrap_or_else(|e| panic!("first acquire: {e}"));
        cancel.cancel();
        let t0 = Instant::now();
        let err = match gate.acquire(&cancel) {
            Ok(_) => panic!("expected cancellation error"),
            Err(e) => e,
        };
        assert!(t0.elapsed() < Duration::from_secs(1));
        assert!(err.is_interrupted());
        assert_eq!(err.exit_code(), EXIT_INTERRUPTED);
    }

    #[test]
    fn workers_limit_reads_and_clamps_dmsh_vk_workers_file() {
        let tmp = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let wf = tmp.path().join("workers.txt");
        fs::write(&wf, "2\n").unwrap_or_else(|e| panic!("write workers: {e}"));
        let lim = WorkersLimit::new(6, Some(wf.clone()));
        assert_eq!(lim.active_limit(), 2);

        // Clamped to 1..=max_workers.
        fs::write(&wf, "99\n").unwrap_or_else(|e| panic!("write workers: {e}"));
        let lim2 = WorkersLimit::new(4, Some(wf.clone()));
        assert_eq!(lim2.active_limit(), 4);

        fs::write(&wf, "0\n").unwrap_or_else(|e| panic!("write workers: {e}"));
        let lim3 = WorkersLimit::new(4, Some(wf));
        assert_eq!(lim3.active_limit(), 1);
    }

    #[test]
    fn xlate_backend_stats_formats_rust_and_shadow_summaries() {
        let stats = XlateBackendStats::default();
        stats.rust_ok.store(42, Ordering::Relaxed);
        stats.rust_err.store(1, Ordering::Relaxed);
        stats.fallback_used.store(2, Ordering::Relaxed);
        stats.shadow_match.store(100, Ordering::Relaxed);
        stats.shadow_mismatch.store(0, Ordering::Relaxed);
        stats.shadow_rust_err.store(0, Ordering::Relaxed);

        assert!(stats.format_line(XlateBackend::CSharp).is_none());
        assert_eq!(
            stats.format_line(XlateBackend::Rust).as_deref(),
            Some("xlate backend=rust: 42 ok, 1 err, 2 fallback")
        );
        assert_eq!(
            stats.format_line(XlateBackend::Shadow).as_deref(),
            Some("xlate backend=shadow: 100 match, 0 mismatch, 0 rust-err")
        );
    }

    #[test]
    fn precomputed_entry_hash_and_structure_verifier_match_library_hashes() {
        let repo = chain::default_repo_root();
        let abi = DmshAbi::load(repo.join("dm/gfx/nvn/dmsh_abi.h")).expect("abi");
        let vk = VkAbi::load(repo.join("dm/gfx/nvn/dmsh_abi_vk.h")).expect("vk abi");
        let tmp = tempfile::tempdir().expect("tempdir");
        let res_dir = tmp.path().join("res");
        let out_dir = tmp.path().join("out");
        fs::create_dir_all(&res_dir).expect("mkdir res");
        fs::create_dir_all(&out_dir).expect("mkdir out");

        // Two shaders: one zstd-compressed multi-variant PS with c1, one raw VS.
        let key_ps = "0000000000000022";
        let key_vs = "0000000000000011";
        let refl_ps =
            r#"{"stage":"ps","flags":1,"c1":"deadbeef01020304","bindings":[],"variants":[0,1]}"#;
        let refl_vs = r#"{"stage":"vs","flags":2,"c1":"","bindings":[],"variants":[0]}"#;
        let spv_ps0 = [0x03u8, 0x02, 0x23, 0x07].repeat(32);
        let spv_ps1 = [0x03u8, 0x02, 0x23, 0x07].repeat(16);
        let spv_vs0 = [0x03u8, 0x02, 0x23, 0x07].repeat(20);

        let rv_ps: Value = serde_json::from_str(refl_ps).expect("ps json");
        let (ent_ps, bb_ps, c1_ps) = entry_parts(key_ps, &rv_ps, 2, &abi, &vk).expect("ps parts");
        let h_ps = entry_hash(&ent_ps, &bb_ps, &c1_ps, &[(0, &spv_ps0), (1, &spv_ps1)]);

        let rv_vs: Value = serde_json::from_str(refl_vs).expect("vs json");
        let (ent_vs, bb_vs, c1_vs) = entry_parts(key_vs, &rv_vs, 1, &abi, &vk).expect("vs parts");
        let h_vs = entry_hash(&ent_vs, &bb_vs, &c1_vs, &[(0, &spv_vs0)]);

        let (z_ps0, c_ps0) = pack_module(&spv_ps0, false, 1, &vk);
        let (z_ps1, c_ps1) = pack_module(&spv_ps1, false, 1, &vk);
        let (z_vs0, c_vs0) = pack_module(&spv_vs0, true, 1, &vk);

        // PS carries precomputed entry_hash; VS simulates legacy `.r` without entry_hash.
        write_result_with_hash(
            &res_dir,
            "vk0",
            "in0",
            false,
            "fast-spv-v1",
            key_ps,
            "ps",
            "ok",
            "",
            Some(refl_ps),
            None,
            &[
                (0, spv_ps0.len() as u32, &z_ps0, c_ps0),
                (1, spv_ps1.len() as u32, &z_ps1, c_ps1),
            ],
            Some(&[0, 1]),
            Some(&h_ps),
            true,
        )
        .expect("write ps");
        write_result_with_hash(
            &res_dir,
            "vk0",
            "in0",
            false,
            "fast-spv-v1",
            key_vs,
            "vs",
            "ok",
            "",
            Some(refl_vs),
            None,
            &[(0, spv_vs0.len() as u32, &z_vs0, c_vs0)],
            None,
            None,
            true,
        )
        .expect("write vs");

        let log = LogSink::in_memory();
        let tracker = ProgressTracker::new(2, None, log);
        let cancel = CancelToken::new();
        let order = vec![key_ps.to_owned(), key_vs.to_owned()];
        let empty_idx = ResultIndex::new();
        let (mut compact, cut, summary) =
            read_all(&order, &res_dir, &empty_idx, false, &abi, &vk, 2, &tracker)
                .expect("read_all");
        assert!(cut.is_empty());
        assert_eq!(summary.fresh_ok_cnt, 2);
        assert_eq!(compact[0].entry_hash.as_deref(), Some(h_ps.as_str()));
        assert_eq!(compact[1].entry_hash, None);

        let (lib_path, _sz) = write_library(
            &mut compact,
            &out_dir,
            "chain0000000",
            "vk0000000000",
            "0100000000000000",
            "inputs000000",
            "abi000000000",
            &vk,
            &tracker,
            &cancel,
        )
        .expect("write_library");

        let lib = verify_library_structure(&lib_path, &vk).expect("structure valid");
        assert_eq!(lib.ne, 2);

        // Full read-back hashes must match precomputed (PS) and selective fallback (VS) verbatim.
        let (_lib2, full_hashes) = library_hashes(&lib_path, &vk, 2).expect("library_hashes");
        assert_eq!(
            full_hashes.get(key_ps).map(String::as_str),
            Some(h_ps.as_str())
        );
        assert_eq!(
            full_hashes.get(key_vs).map(String::as_str),
            Some(h_vs.as_str())
        );

        let fallback =
            library_hashes_for_keys(&lib, &[key_vs.to_owned()], &vk, 2).expect("fallback hash");
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback.get(key_vs), full_hashes.get(key_vs));

        // Corrupt a module codec and verify `verify_library_structure` rejects it.
        let mut bytes = fs::read(&lib_path).expect("read lib");
        let mo = u32::from_le_bytes(bytes[92..96].try_into().unwrap()) as usize;
        let orig_codec = bytes[mo + 13];
        bytes[mo + 13] = 99;
        let bad_codec_path = out_dir.join("bad_codec.lib");
        fs::write(&bad_codec_path, &bytes).expect("write bad codec");
        assert!(verify_library_structure(&bad_codec_path, &vk).is_err());
        bytes[mo + 13] = orig_codec;

        // Corrupt entry table sort order (swap keys of entry 0 and entry 1).
        let eo = u32::from_le_bytes(bytes[76..80].try_into().unwrap()) as usize;
        let mut swapped = bytes.clone();
        let k0 = bytes[eo..eo + 8].to_vec();
        let k1 = bytes[eo + 64..eo + 72].to_vec();
        swapped[eo..eo + 8].copy_from_slice(&k1);
        swapped[eo + 64..eo + 72].copy_from_slice(&k0);
        let bad_order_path = out_dir.join("bad_order.lib");
        fs::write(&bad_order_path, &swapped).expect("write bad order");
        assert!(verify_library_structure(&bad_order_path, &vk).is_err());

        // Corrupt module blob extent (`stored_len` past `blob_size`).
        let mut bad_extent = bytes;
        bad_extent[mo + 8..mo + 12].copy_from_slice(&u32::MAX.to_le_bytes());
        let bad_extent_path = out_dir.join("bad_extent.lib");
        fs::write(&bad_extent_path, &bad_extent).expect("write bad extent");
        assert!(verify_library_structure(&bad_extent_path, &vk).is_err());
    }

    #[test]
    fn sharded_vs_single_library_and_index_are_byte_identical() {
        let dir = tempfile::tempdir().expect("tempdir");
        let res_single = dir.path().join("single");
        let res_shard = dir.path().join("shard");
        let out_single = dir.path().join("out_single");
        let out_shard = dir.path().join("out_shard");
        fs::create_dir_all(&res_single).unwrap();
        fs::create_dir_all(&res_shard).unwrap();
        fs::create_dir_all(&out_single).unwrap();
        fs::create_dir_all(&out_shard).unwrap();

        let repo = chain::default_repo_root();
        let abi = DmshAbi::load(repo.join("dm/gfx/nvn/dmsh_abi.h")).expect("abi");
        let vk = VkAbi::load(repo.join("dm/gfx/nvn/dmsh_abi_vk.h")).expect("vk abi");

        let seq = ShardSeq::new();
        let mut sw = ShardWriter::new(&res_shard, &seq, 256, SHARD_FLUSH_BYTES);
        let mut order = Vec::new();
        let mut idx_shard = ResultIndex::new();
        let refl_ps = r#"{"stage":"ps","flags":0,"c1":"","bindings":[],"variants":[0]}"#;
        let refl_vs = r#"{"stage":"vs","flags":2,"c1":"","bindings":[],"variants":[0]}"#;

        for i in 0..40u32 {
            let key = format!("{:016x}", 0x100 + i);
            let is_ps = i % 2 == 0;
            let stage = if is_ps { "ps" } else { "vs" };
            let refl = if is_ps { refl_ps } else { refl_vs };
            let spv = [0x03u8, 0x02, 0x23, 0x07].repeat(16 + (i as usize % 5));
            let (stored, codec) = pack_module(&spv, false, 1, &vk);
            let ps_in = is_ps.then_some([0u32, 1u32]);
            let ps_in_ref = ps_in.as_ref().map(|a| a.as_slice());

            write_result_with_hash(
                &res_single,
                "vk0",
                "in0",
                false,
                "fast-spv-v1",
                &key,
                stage,
                "ok",
                "",
                Some(refl),
                None,
                &[(0, spv.len() as u32, &stored, codec)],
                ps_in_ref,
                None,
                true,
            )
            .unwrap();
            let rec = encode_result_record(
                "vk0",
                "in0",
                false,
                "fast-spv-v1",
                &key,
                stage,
                "ok",
                "",
                Some(refl),
                None,
                &[(0, spv.len() as u32, &stored, codec)],
                ps_in_ref,
                None,
            )
            .unwrap();
            for (k, loc) in sw.push(key.clone(), &rec).unwrap() {
                idx_shard.insert(k, loc);
            }
            order.push(key);
        }
        for (k, loc) in sw.flush().unwrap() {
            idx_shard.insert(k, loc);
        }

        let log = LogSink::in_memory();
        let tracker = ProgressTracker::new(order.len(), None, log);
        let cancel = CancelToken::new();
        let idx_single = ResultIndex::new();

        let (mut c_single, cut0, sum0) = read_all(
            &order,
            &res_single,
            &idx_single,
            false,
            &abi,
            &vk,
            2,
            &tracker,
        )
        .unwrap();
        let (mut c_shard, cut1, sum1) = read_all(
            &order, &res_shard, &idx_shard, false, &abi, &vk, 2, &tracker,
        )
        .unwrap();
        assert!(cut0.is_empty() && cut1.is_empty());
        assert_eq!(sum0.fresh_ok_cnt, sum1.fresh_ok_cnt);

        let (lib0, sz0) = write_library(
            &mut c_single,
            &out_single,
            "chain0000000",
            "vk0000000000",
            "0100000000000000",
            "inputs000000",
            "abi000000000",
            &vk,
            &tracker,
            &cancel,
        )
        .unwrap();
        let (lib1, sz1) = write_library(
            &mut c_shard,
            &out_shard,
            "chain0000000",
            "vk0000000000",
            "0100000000000000",
            "inputs000000",
            "abi000000000",
            &vk,
            &tracker,
            &cancel,
        )
        .unwrap();
        assert_eq!(sz0, sz1);
        assert_eq!(fs::read(&lib0).unwrap(), fs::read(&lib1).unwrap());

        let rows0: Vec<(String, String)> = c_single
            .iter()
            .filter_map(|r| r.refl_raw.as_ref().map(|s| (r.key.clone(), s.clone())))
            .collect();
        let rows1: Vec<(String, String)> = c_shard
            .iter()
            .filter_map(|r| r.refl_raw.as_ref().map(|s| (r.key.clone(), s.clone())))
            .collect();
        let mut idx0_bytes = Vec::new();
        let mut idx1_bytes = Vec::new();
        write_index_json(
            &mut idx0_bytes,
            "chain0000000",
            "vk0000000000",
            "0100000000000000",
            "inputs000000",
            |jw| {
                for (k, raw) in &rows0 {
                    jw.write_entry(k, raw)?;
                }
                Ok(())
            },
        )
        .unwrap();
        write_index_json(
            &mut idx1_bytes,
            "chain0000000",
            "vk0000000000",
            "0100000000000000",
            "inputs000000",
            |jw| {
                for (k, raw) in &rows1 {
                    jw.write_entry(k, raw)?;
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(idx0_bytes, idx1_bytes);
    }
}
