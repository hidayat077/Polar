//! Deterministic parallel orchestration pipeline (`run_split`), bounded byte-budget
//! scheduler, HDD/SSD concurrency auto-detection, `path_list`, and cooperative cancellation
//! (port of `shader_split.py::main`, `pooled`, `split_tables`, `path_list`, `zs_dicts`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use polar_containers::{ue_ondevice, uepak, unityfs};
use polar_core::cancel::CancelToken;
use polar_core::cnmt::format_commas;
use polar_core::env::EnvOverlay;
use polar_core::game::{self, Game};
use polar_core::log::LogSink;
use polar_core::nso;
use polar_core::nso_syms;
use polar_core::nup;
use polar_core::pack_dump;
use polar_core::profile_guess::glsl_sources;
use polar_core::romfs::{Image, ReadAt, RomFile, RomFs};
use polar_core::{PolarError, Result};

use crate::formats::archives::ue_shaders;
use crate::formats::glslc::nvn_dumps;
use crate::formats::nintendo::sarc_members;
use crate::formats::{zstd_decompress, ScanContext};
use crate::jobs::{execute_job, plan_scan_jobs_with_inner, RomFileEntry, ScanJob};
use crate::key::{le_u32, skey, var_pairs, KeySkip, ShaderEntry, ShaderItem, Shaders};
use crate::nro_collect::runtime_nros;
use crate::resume::{remove_any, scan_digest, CachedExtra, CachedResult, ScanCache};
use crate::scanner::{scan_blob, scan_main_image};
use crate::targeted::{
    build_id, keep_set, profile_bdt_inner, profile_differs_for_version, profile_files,
    profile_ue_inner, version_for_main_build,
};
use crate::writer::{build_split_tables, write_outputs, SplitTables};

/// ASCII unit separator for list arguments containing commas in filenames.
pub const LIST_SEP: char = '\x1f';

/// Default in-flight working-set cap for 8 GB RAM safety (160 MiB on Android, 256 MiB elsewhere).
#[cfg(target_os = "android")]
const DEFAULT_BYTE_BUDGET: usize = 160 << 20;
#[cfg(not(target_os = "android"))]
const DEFAULT_BYTE_BUDGET: usize = 256 << 20;

/// Arguments matching `dm/gfx/tools/shader_split.py` CLI invocation.
#[derive(Debug, Clone)]
pub struct SplitArgs {
    pub romfs_list: String,
    pub main_list: String,
    pub pkg_dir: PathBuf,
    pub map_out: PathBuf,
    pub facts_out: PathBuf,
    pub pairs_out: Option<PathBuf>,
    pub pso_out: Option<PathBuf>,
    pub dlc_list: Option<String>,
}

/// Check whether a plain filesystem path, `DMROMFS1` image path, or `.nup:...` virtual path exists.
pub fn path_exists(arg: &str, env: &EnvOverlay) -> bool {
    if let Some((file, rest)) = nup::split_virtual(arg) {
        let Ok(n) = nup::Nup::open_with_env(&file, env) else {
            return false;
        };
        return n.node(&rest).is_ok();
    }
    Path::new(arg).exists()
}

/// Split a list argument (`RomFS`, `main`, `DLC`) into individual paths, matching
/// `shader_split.py::path_list`.
pub fn path_list(arg: &str, env: &EnvOverlay) -> Vec<String> {
    if arg.contains(LIST_SEP) {
        return arg.split(LIST_SEP).map(str::to_owned).collect();
    }
    if path_exists(arg, env) {
        return vec![arg.to_owned()];
    }
    arg.split(',').map(str::to_owned).collect()
}

/// Bounded in-flight byte-budget semaphore so parallel workers cannot exceed RAM headroom.
pub struct ByteBudget {
    limit: usize,
    state: Mutex<usize>,
    cv: Condvar,
}

pub struct BudgetGuard<'a> {
    budget: &'a ByteBudget,
    amount: usize,
}

impl Drop for BudgetGuard<'_> {
    fn drop(&mut self) {
        let mut used = self.budget.state.lock().unwrap_or_else(|p| p.into_inner());
        *used = used.saturating_sub(self.amount);
        self.budget.cv.notify_all();
    }
}

impl ByteBudget {
    pub fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1 << 20),
            state: Mutex::new(0),
            cv: Condvar::new(),
        }
    }

    pub fn acquire(&self, bytes: usize) -> BudgetGuard<'_> {
        let need = bytes.min(self.limit);
        let mut used = self.state.lock().unwrap_or_else(|p| p.into_inner());
        while *used > 0 && (*used).saturating_add(need) > self.limit {
            used = self.cv.wait(used).unwrap_or_else(|p| p.into_inner());
        }
        *used += need;
        BudgetGuard {
            budget: self,
            amount: need,
        }
    }
}

/// Detect whether the block device backing `path` is a rotational HDD on Linux via
/// `/sys/dev/block/<major>:<minor>/queue/rotational` (or parent device).
#[cfg(target_os = "linux")]
pub fn detect_is_rotational(path: &str) -> bool {
    use std::os::linux::fs::MetadataExt;
    let base = match nup::split_virtual(path) {
        Some((file, _)) => file,
        None => path.to_owned(),
    };
    let Ok(meta) = fs::metadata(&base) else {
        return false;
    };
    let dev = meta.st_dev();
    let maj = libc::major(dev);
    let min = libc::minor(dev);
    let sys_link = PathBuf::from(format!("/sys/dev/block/{maj}:{min}"));
    let direct = sys_link.join("queue/rotational");
    if let Ok(s) = fs::read_to_string(&direct) {
        return s.trim() == "1";
    }
    if let Ok(canon) = fs::canonicalize(&sys_link) {
        if let Some(parent) = canon.parent() {
            if let Ok(s) = fs::read_to_string(parent.join("queue/rotational")) {
                return s.trim() == "1";
            }
        }
    }
    false
}

#[cfg(not(target_os = "linux"))]
pub fn detect_is_rotational(_path: &str) -> bool {
    false
}

/// Determine worker concurrency: honors explicit `J`, otherwise auto-caps rotational HDDs to 2
/// and SSDs to `min(available_parallelism, 8)`.
pub fn choose_concurrency(env: &EnvOverlay, sample_path: Option<&str>) -> usize {
    if let Some(raw) = env.get("J") {
        if let Ok(v) = raw.trim().parse::<usize>() {
            return v.max(1);
        }
    }
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    if sample_path.is_some_and(detect_is_rotational) {
        cpus.clamp(1, 2)
    } else {
        cpus.clamp(1, 8)
    }
}

/// Load `Pack/ZsDic.pack.zs` zstd dictionaries from a RomFS root (Tears of the Kingdom).
pub fn zs_dicts(romfs: &RomFs) -> Result<HashMap<u32, Vec<u8>>> {
    if !romfs.exists("Pack/ZsDic.pack.zs") {
        return Ok(HashMap::new());
    }
    let raw = romfs.read_bytes("Pack/ZsDic.pack.zs")?;
    let dec = zstd_decompress(&raw, "/Pack/ZsDic.pack.zs")?;
    let mut out = HashMap::new();
    for (_, m) in sarc_members(&dec, "/Pack/ZsDic.pack.zs")? {
        if m.get(..4) == Some(&[0x37, 0xa4, 0x30, 0xec]) {
            if let Some(id) = le_u32(m, 4) {
                out.insert(id, m.to_vec());
            }
        }
    }
    Ok(out)
}

fn abs_string(p: &str) -> String {
    if nup::split_virtual(p).is_some() {
        return p.to_owned();
    }
    let path = Path::new(p);
    if path.is_absolute() {
        p.to_owned()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path).display().to_string())
            .unwrap_or_else(|_| p.to_owned())
    }
}

fn parent_dir_str(p: &str) -> String {
    let trimmed = p.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(pos) if pos > 0 => trimmed[..pos].to_owned(),
        Some(_) => "/".to_owned(),
        None => ".".to_owned(),
    }
}

fn basename_str(p: &str) -> String {
    let trimmed = p.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or(trimmed).to_owned()
}

fn version_tag(romfs_arg: &str) -> String {
    let abs = abs_string(romfs_arg);
    let parent = parent_dir_str(&abs);
    basename_str(&parent)
}

fn dlc_tag(romfs_arg: &str) -> String {
    let trimmed = romfs_arg.trim_end_matches('/');
    let name = basename_str(trimmed);
    let clean = if Image::is_image(trimmed) {
        name.strip_suffix(".img").unwrap_or(&name).to_owned()
    } else {
        name
    };
    format!("aoc/{clean}")
}

fn load_nso_image(path: &str, env: &EnvOverlay) -> Result<Vec<u8>> {
    let fh = RomFile::open_path(path, env)?;
    let raw = fh.read_all()?;
    let loaded = nso::load_with_env(&raw, path, env)?;
    Ok(loaded.image)
}

fn last_entries(
    items: &[ShaderItem],
    skip: KeySkip,
    keep: Option<&HashSet<String>>,
) -> HashMap<String, ShaderEntry> {
    let mut out = HashMap::new();
    for it in items {
        let k = skey(&it.ctl, &it.code, skip);
        let ent = ShaderEntry::from_raw(
            it.where_label.clone(),
            it.stage,
            it.ctl.clone(),
            it.code.clone(),
            &k,
            skip,
            keep,
        );
        out.insert(k, ent);
    }
    out
}

fn items_pairs(
    items: &[ShaderItem],
    skip: KeySkip,
) -> std::collections::BTreeSet<crate::key::PairKind> {
    let seen: Vec<(String, &'static str, String)> = items
        .iter()
        .map(|it| {
            (
                it.where_label.clone(),
                it.stage,
                skey(&it.ctl, &it.code, skip),
            )
        })
        .collect();
    var_pairs(&seen, &HashMap::new())
}

fn glslc_module_exists(game: &Game, exefs_dir: &str, env: &EnvOverlay) -> bool {
    let Ok(mods) = game.words("modules", Some("main")) else {
        return false;
    };
    for m in mods {
        if m == "main" {
            continue;
        }
        let p = format!("{}/{}", exefs_dir.trim_end_matches('/'), m);
        if !path_exists(&p, env) {
            continue;
        }
        if let Ok(img) = load_nso_image(&p, env) {
            if let Ok(syms) = nso_syms::dynsyms(&img) {
                if syms.iter().any(|s| s.defined && s.name == "glslcCompile") {
                    return true;
                }
            }
        }
    }
    false
}

/// Run a slice of `ScanJob`s in parallel (or sequentially when `j <= 1`), preserving exact
/// job order while reporting `progress: <done>/<total>` as jobs finish in any order.
#[allow(clippy::too_many_arguments)]
pub fn run_pooled(
    ctx: &ScanContext,
    jobs: &[ScanJob],
    total: usize,
    start: usize,
    j: usize,
    cache: &mut ScanCache,
    budget: &ByteBudget,
    large_lock: &Mutex<()>,
) -> Result<Vec<CachedResult>> {
    let mut results: Vec<Option<CachedResult>> = vec![None; jobs.len()];
    let mut todo_indices: Vec<usize> = Vec::new();
    let mut done_init = start;

    for (local_i, _) in jobs.iter().enumerate() {
        let global_i = start + local_i;
        if let Some(hit) = cache.get(global_i) {
            results[local_i] = Some(hit.clone());
            done_init += 1;
        } else {
            todo_indices.push(local_i);
        }
    }

    let mut shown = Instant::now();
    if done_init > start {
        let _ = ctx.log.emit_line(&format!("progress: {done_init}/{total}"));
    }

    if todo_indices.is_empty() {
        return Ok(results.into_iter().flatten().collect());
    }

    let mut run_err: Option<PolarError> = None;

    if j <= 1 {
        let mut done = done_init;
        for local_i in todo_indices {
            if ctx.cancel.is_cancelled() {
                run_err = Some(PolarError::Interrupted);
                break;
            }
            let job = &jobs[local_i];
            let _bg = budget.acquire(job.estimated_bytes());
            match execute_job(ctx, job, large_lock) {
                Ok(res) => {
                    cache.add_one(start + local_i, res.clone());
                    results[local_i] = Some(res);
                    done += 1;
                    if done == start + jobs.len() || shown.elapsed() >= Duration::from_millis(500) {
                        let _ = ctx.log.emit_line(&format!("progress: {done}/{total}"));
                        shown = Instant::now();
                    }
                }
                Err(e) => {
                    run_err = Some(e);
                    break;
                }
            }
        }
        cache.flush();
    } else {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(j)
            .build()
            .map_err(|e| PolarError::InvalidInput(format!("failed to create thread pool: {e}")))?;
        let (tx, rx) = mpsc::channel::<(usize, Result<CachedResult>)>();
        let next_pos = AtomicUsize::new(0);
        let todo_len = todo_indices.len();
        let mut done = done_init;

        pool.in_place_scope(|s| {
            let workers = j.min(todo_len).max(1);
            for _ in 0..workers {
                let tx_w = tx.clone();
                let todo_ref = &todo_indices;
                let next_ref = &next_pos;
                s.spawn(move |_| loop {
                    if ctx.cancel.is_cancelled() {
                        break;
                    }
                    let pos = next_ref.fetch_add(1, Ordering::Relaxed);
                    if pos >= todo_ref.len() {
                        break;
                    }
                    let local_i = todo_ref[pos];
                    let job = &jobs[local_i];
                    let _bg = budget.acquire(job.estimated_bytes());
                    let r = execute_job(ctx, job, large_lock);
                    if tx_w.send((local_i, r)).is_err() {
                        break;
                    }
                });
            }
            drop(tx);

            let mut received = 0usize;
            while received < todo_len {
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok((local_i, Ok(res))) => {
                        cache.add_one(start + local_i, res.clone());
                        results[local_i] = Some(res);
                        done += 1;
                        received += 1;
                        if received == todo_len || shown.elapsed() >= Duration::from_millis(500) {
                            let _ = ctx.log.emit_line(&format!("progress: {done}/{total}"));
                            shown = Instant::now();
                        }
                    }
                    Ok((_, Err(e))) => {
                        received += 1;
                        if run_err.is_none() {
                            run_err = Some(e);
                        }
                        if ctx.cancel.is_cancelled() {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if ctx.cancel.is_cancelled() {
                            if run_err.is_none() {
                                run_err = Some(PolarError::Interrupted);
                            }
                            break;
                        }
                        let _ = ctx.log.emit_line(&format!("progress: {done}/{total}"));
                        shown = Instant::now();
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        if ctx.cancel.is_cancelled() && run_err.is_none() {
                            run_err = Some(PolarError::Interrupted);
                        }
                        break;
                    }
                }
            }
        });
        cache.flush();
    }

    if let Some(e) = run_err {
        return Err(e);
    }

    Ok(results.into_iter().flatten().collect())
}

enum PassError {
    Fallback(String),
    Fatal(PolarError),
}

impl From<PolarError> for PassError {
    fn from(e: PolarError) -> Self {
        Self::Fatal(e)
    }
}

#[allow(clippy::too_many_arguments)]
fn run_split_pass(
    game: &Game,
    base_ctx: &ScanContext,
    mut results: Vec<CachedResult>,
    big: &[ScanJob],
    loose: &[ScanJob],
    dumps: &[ShaderItem],
    j: usize,
    cache: &mut ScanCache,
    targeted: bool,
) -> std::result::Result<SplitTables, PassError> {
    let total = big.len() + loose.len();
    let budget = ByteBudget::new(DEFAULT_BYTE_BUDGET.min(base_ctx.large_file_bytes.max(64 << 20)));
    let large_lock = Mutex::new(());

    let r_big = run_pooled(base_ctx, big, total, 0, j, cache, &budget, &large_lock)?;
    let r_loose = run_pooled(
        base_ctx,
        loose,
        total,
        big.len(),
        j,
        cache,
        &budget,
        &large_lock,
    )?;
    results.extend(r_big);
    results.extend(r_loose);

    base_ctx
        .log
        .emit_stage("sorting the shaders found")
        .map_err(PassError::Fatal)?;

    let mut trees = unityfs::TypeTreeMap::new();
    let mut defer: Vec<String> = Vec::new();
    for r in &results {
        match &r.extra {
            CachedExtra::DeferUnity => defer.push(r.rel.clone()),
            CachedExtra::Trees(t) => {
                for (k, v) in t {
                    trees.insert(*k, Arc::clone(v));
                }
            }
            CachedExtra::Unreadable(_, _) => {}
        }
    }

    if !defer.is_empty() {
        for (k, v) in unityfs::known_trees() {
            trees.entry(*k).or_insert_with(|| Arc::clone(v));
        }
        let by_rel: HashMap<&str, &ScanJob> = loose.iter().map(|job| (job.rel(), job)).collect();
        let mut ctx2 = ScanContext::new(
            base_ctx.env.clone(),
            base_ctx.log.clone(),
            base_ctx.cancel.clone(),
        )
        .with_key_skip(base_ctx.key_skip)
        .with_keep(base_ctx.keep.clone());
        ctx2.zdicts = base_ctx.zdicts.clone();
        ctx2.unity_common = base_ctx.unity_common.clone();
        ctx2.unity_trees = trees;
        ctx2.large_file_bytes = base_ctx.large_file_bytes;

        let defer_jobs: Vec<ScanJob> = defer
            .iter()
            .filter_map(|r| by_rel.get(r.as_str()).map(|job| (*job).clone()))
            .collect();
        let mut no_cache = ScanCache::disabled(base_ctx.log.clone());
        let again = run_pooled(
            &ctx2,
            &defer_jobs,
            defer_jobs.len(),
            0,
            j,
            &mut no_cache,
            &budget,
            &large_lock,
        )?;
        let still: Vec<&str> = again
            .iter()
            .filter(|r| matches!(r.extra, CachedExtra::DeferUnity))
            .map(|r| r.rel.as_str())
            .collect();
        if !still.is_empty() && targeted {
            return Err(PassError::Fallback(format!(
                "found Unity serialized files without type trees ({}), whose trees may come from files it left out",
                still[0]
            )));
        }
        if let Some(rel) = still.into_iter().next() {
            return Err(PassError::Fatal(PolarError::InvalidInput(format!(
                "{rel}: Unity serialized file without type trees, and no bundle has a Shader type tree of the same hash to borrow"
            ))));
        }
        results.retain(|r| !matches!(r.extra, CachedExtra::DeferUnity));
        results.extend(again);
    }

    if !dumps.is_empty() {
        let have: HashSet<String> = results
            .iter()
            .flat_map(|r| r.uniq.keys().cloned())
            .collect();
        let filtered: Vec<ShaderItem> = dumps
            .iter()
            .filter(|it| !have.contains(&skey(&it.ctl, &it.code, base_ctx.key_skip)))
            .cloned()
            .collect();
        let uniq = last_entries(&filtered, base_ctx.key_skip, base_ctx.keep.as_ref());
        let pr = items_pairs(&filtered, base_ctx.key_skip);
        results.push(CachedResult::from_raw(
            "nvn_shdump".to_owned(),
            uniq,
            pr,
            CachedExtra::Trees(BTreeMap::new()),
        ));
    }

    let scanned_rels: HashSet<String> = big
        .iter()
        .chain(loose.iter())
        .map(|job| job.rel().to_owned())
        .collect();
    let tables = build_split_tables(game, results, &scanned_rels, &base_ctx.log)?;
    Ok(tables)
}

/// Top-level `shader-split` entrypoint matching `dm/gfx/tools/shader_split.py::main()`.
pub fn run_split(
    args: &SplitArgs,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<()> {
    let t_split0 = Instant::now();
    let repo_games = game::default_games_dir();
    let game = game::load(None, env, &repo_games)?;
    let key_skip = KeySkip::parse(&game.get_or("shader_key_skip", "0+0"))?;
    let keep = keep_set(&game, env);

    let romfs_raw = path_list(&args.romfs_list, env);
    let main_v = path_list(&args.main_list, env);
    let mut romfs_v = Vec::with_capacity(romfs_raw.len());
    for r in &romfs_raw {
        romfs_v.push(nup::default_romfs(r, env)?);
    }

    let dlc_raw = match &args.dlc_list {
        Some(s) if !s.is_empty() => path_list(s, env),
        _ => Vec::new(),
    };
    let dump_aoc: Vec<String> = if dlc_raw.is_empty() {
        if let Some(dump) = env.get("DM_SPLIT_DUMP").filter(|s| !s.is_empty()) {
            let scanned = pack_dump::scan(dump, env)
                .map_err(|e| PolarError::InvalidInput(format!("DM_SPLIT_DUMP: {e}")))?;
            let roots = pack_dump::split_addons(scanned.title_id, &scanned.dlc);
            if !roots.is_empty() {
                log.emit_line(&format!(
                    "split: program {:016X} keeps shaders in its application's add-ons: {}",
                    scanned.title_id,
                    roots.join(", ")
                ))?;
            }
            roots
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let mut dlc_v = Vec::with_capacity(dlc_raw.len() + dump_aoc.len());
    for r in &dlc_raw {
        dlc_v.push(nup::default_romfs(r, env)?);
    }
    dlc_v.extend(dump_aoc.iter().cloned());

    if romfs_v.len() != main_v.len() {
        return Err(PolarError::InvalidInput(format!(
            "{} RomFS and {} main: they must pair one to one",
            romfs_v.len(),
            main_v.len()
        )));
    }

    let mut ctx = ScanContext::new(env.clone(), log.clone(), cancel.clone())
        .with_key_skip(key_skip)
        .with_keep(keep.clone());

    let mut files: Vec<RomFileEntry> = Vec::new();
    let mut base_results: Vec<CachedResult> = Vec::new();
    let mut dumps: Vec<ShaderItem> = Vec::new();
    let mut nros: Vec<(String, Vec<u8>)> = Vec::new();
    let mut opened_roots: Vec<Arc<RomFs>> = Vec::new();

    let mut dt_list = 0.0f64;
    let mut dt_prog = 0.0f64;
    let mut dt_ue = 0.0f64;

    for (i, (romfs_path, main_path)) in romfs_v.iter().zip(main_v.iter()).enumerate() {
        cancel.check()?;
        let tag = if i > 0 {
            version_tag(romfs_path)
        } else {
            String::new()
        };

        log.emit_stage("listing the game's files")?;
        let tl = Instant::now();
        let romfs = Arc::new(RomFs::open(romfs_path, env)?);
        let root_idx = opened_roots.len();
        opened_roots.push(Arc::clone(&romfs));
        let mut root_files: Vec<RomFileEntry> = romfs
            .walk_files()?
            .into_iter()
            .map(|wf| {
                let rel = if tag.is_empty() {
                    wf.rel_path.clone()
                } else {
                    format!("{tag}/{}", wf.rel_path)
                };
                let full_path = format!("{}/{}", romfs_path.trim_end_matches('/'), wf.rel_path);
                RomFileEntry {
                    root_idx,
                    romfs: Arc::clone(&romfs),
                    rel_in_romfs: wf.rel_path,
                    rel,
                    size: wf.size,
                    full_path,
                }
            })
            .collect();
        root_files.sort_by(|a, b| a.rel.cmp(&b.rel));
        files.extend(root_files);
        dt_list += tl.elapsed().as_secs_f64();

        log.emit_stage("reading the game's program")?;
        let tp = Instant::now();
        let img = load_nso_image(main_path, env)?;
        log.emit_stage("looking for shaders in the game's program")?;

        if i == 0 {
            ctx.unity_common = unityfs::common_strings(&img).ok().map(Arc::new);
        }

        let main_label = if tag.is_empty() {
            "main".to_owned()
        } else {
            format!("main@{tag}")
        };
        let mut found = scan_main_image(&ctx, &img, &main_label)?;

        if i == 0 {
            nros = runtime_nros(romfs_path, main_path, env)?;
            for (n, body) in &nros {
                let mut sh = Shaders::new_raw(key_skip, None);
                scan_blob(&ctx, body, &format!("main/{n}"), &mut sh, 0, None, None)?;
                found.extend(sh.raw_items.unwrap_or_default());
            }
        }

        // GLSLC capture folder (`DM_GLSLC_CAPTURE` or `<version dir>/glslc_capture`)
        let ver_dir = parent_dir_str(&abs_string(romfs_path));
        let cap_dir = env
            .get("DM_GLSLC_CAPTURE")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&ver_dir).join("glslc_capture"));
        let mut cap_names: Vec<String> = Vec::new();
        if cap_dir.is_dir() {
            if let Ok(rd) = fs::read_dir(&cap_dir) {
                for ent in rd.flatten() {
                    if let Some(nm) = ent.file_name().to_str() {
                        if nm.ends_with(".glslc") && !nm.starts_with("._") {
                            cap_names.push(nm.to_owned());
                        }
                    }
                }
            }
            cap_names.sort();
        }
        if cap_names.is_empty() && glsl_sources(&img) > 0 {
            let imports_glslc = nso_syms::dynsyms(&img)
                .map(|syms| syms.iter().any(|s| !s.defined && s.name == "glslcCompile"))
                .unwrap_or(false);
            let exefs_dir = parent_dir_str(&abs_string(main_path));
            if imports_glslc && glslc_module_exists(&game, &exefs_dir, env) {
                log.emit_red(&format!(
                    "main holds GLSL sources and imports glslcCompile, but there are no captured GLSLC outputs in {}: the shaders the game compiles at run time will have no translation",
                    cap_dir.display()
                ))?;
            }
        }
        for nm in &cap_names {
            let bytes = fs::read(cap_dir.join(nm))
                .map_err(|e| PolarError::io(format!("reading {nm}"), e))?;
            found.extend(crate::formats::glslc::glslc_shaders(
                &bytes,
                &format!("/glslc_capture/{nm}"),
                true,
                &[],
                None,
                None,
            )?);
        }

        // Saved host dumps (`DM_NVN_SHDUMP_DIR` or `<version dir>/nvn_shdump`)
        let dump_dir = env
            .get("DM_NVN_SHDUMP_DIR")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&ver_dir).join("nvn_shdump"));
        dumps.extend(nvn_dumps(&dump_dir, "/nvn_shdump", key_skip, log));
        dt_prog += tp.elapsed().as_secs_f64();

        // Unreal Engine decoded shader archives (`DM_UE_SHADERS` / `DM_UE_DECODE`)
        let tu = Instant::now();
        let mut ued_dir = env
            .get("DM_UE_SHADERS")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&ver_dir).join("ue_shaders"));
        let mut ue_names = list_ushaderbytecode(&ued_dir);
        if ue_names.is_empty() {
            let mut ks = uepak::KeyStore::new(vec![main_path.clone()], env.clone());
            let needs_archives = !uepak::unreal_paks(&romfs, Some(false), &mut ks, true)?
                .is_empty()
                || !uepak::io_shader_tocs(&romfs)?.is_empty();
            if needs_archives {
                if let Some(dec_out) = env.get("DM_UE_DECODE").filter(|s| !s.is_empty()) {
                    if ctx.oodle.has_ooz() || ctx.oodle.has_android_socket() {
                        ued_dir = ue_ondevice::decode(
                            &romfs,
                            main_path,
                            Path::new(dec_out),
                            &ctx.oodle,
                            env,
                            log,
                        )?;
                        ue_names = list_ushaderbytecode(&ued_dir);
                    } else {
                        return Err(PolarError::InvalidInput(
                            "Unreal shader archives need a decoder: set DM_OODLE_OOZ (the ooz worker, dm/third_party/ooz/build.sh), DM_UE_SHADERS (archives decoded on a Mac), or let the phone start its OodleService".to_owned(),
                        ));
                    }
                }
            }
            if needs_archives && ue_names.is_empty() {
                return Err(PolarError::InvalidInput(format!(
                    "the RomFS has Unreal shader archives, but there are no decoded shader code archives in {}: set DM_UE_SHADERS to a folder decoded on a Mac, or DM_UE_DECODE with DM_OODLE_OOZ to decode them here",
                    ued_dir.display()
                )));
            }
        }
        for nm in &ue_names {
            let bytes = fs::read(ued_dir.join(nm))
                .map_err(|e| PolarError::io(format!("reading {nm}"), e))?;
            found.extend(ue_shaders(&bytes, &format!("/ue_shaders/{nm}"))?);
        }
        dt_ue += tu.elapsed().as_secs_f64();

        let uniq = last_entries(&found, key_skip, keep.as_ref());
        let pr = items_pairs(&found, key_skip);
        base_results.push(CachedResult::from_raw(
            "main".to_owned(),
            uniq,
            pr,
            CachedExtra::Trees(BTreeMap::new()),
        ));
    }

    for dlc_path in &dlc_v {
        cancel.check()?;
        let romfs = Arc::new(RomFs::open(dlc_path, env)?);
        let root_idx = opened_roots.len();
        opened_roots.push(Arc::clone(&romfs));
        let tag = dlc_tag(dlc_path);
        let mut dlc_files: Vec<RomFileEntry> = romfs
            .walk_files()?
            .into_iter()
            .map(|wf| RomFileEntry {
                root_idx,
                romfs: Arc::clone(&romfs),
                rel: format!("{tag}/{}", wf.rel_path),
                full_path: format!("{}/{}", dlc_path.trim_end_matches('/'), wf.rel_path),
                rel_in_romfs: wf.rel_path,
                size: wf.size,
            })
            .collect();
        dlc_files.sort_by(|a, b| a.rel.cmp(&b.rel));
        files.extend(dlc_files);
    }

    for r in &opened_roots {
        ctx.zdicts.extend(zs_dicts(r)?);
    }

    let j = choose_concurrency(env, romfs_v.first().map(String::as_str));
    let rd = env
        .get("DM_SPLIT_RESUME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let mut digest_inputs = vec![args.romfs_list.clone(), args.main_list.clone()];
    if let Some(dl) = &args.dlc_list {
        digest_inputs.push(dl.clone());
    }
    digest_inputs.extend(dump_aoc.iter().cloned());

    let main_job_keys: Vec<(String, String, u64)> = main_v
        .iter()
        .map(|m| (m.clone(), "main".to_owned(), 0))
        .collect();

    let targeted = env.get("DM_SPLIT_TARGETED") == Some("1");
    let mut final_tables: Option<SplitTables> = None;
    let ts = Instant::now();

    if targeted {
        let rel_set: HashSet<String> = files.iter().map(|f| f.rel.clone()).collect();
        let (want_opt, mut why_opt) = profile_files(&game, &rel_set, &main_v, env)?;
        if let Some(ref rd_path) = rd {
            fs::create_dir_all(rd_path)
                .map_err(|e| PolarError::io(format!("creating {}", rd_path.display()), e))?;
            if let Ok(entries) = fs::read_dir(rd_path) {
                for ent in entries.flatten() {
                    let nm = ent.file_name();
                    let nm_s = nm.to_str().unwrap_or("");
                    if nm_s != "targeted" && nm_s != "full" && nm_s != "targeted.failed" {
                        let _ = remove_any(&ent.path());
                    }
                }
            }
        }
        if let Some(want) = want_opt {
            let ue_inner = profile_ue_inner(&game, &rel_set);
            let ue_inner_opt = (!ue_inner.is_empty()).then_some(&ue_inner);
            let bdt_inner = profile_bdt_inner(&game, &rel_set);
            let bdt_inner_opt = (!bdt_inner.is_empty()).then_some(&bdt_inner);
            let (big, todo) = plan_scan_jobs_with_inner(
                &files,
                Some(&want),
                ue_inner_opt,
                bdt_inner_opt,
                &main_v,
                &nros,
                &ctx,
            )?;
            let mut jkeys: Vec<(String, String, u64)> = big
                .iter()
                .chain(todo.iter())
                .map(ScanJob::digest_descriptor)
                .collect();
            jkeys.extend(main_job_keys.iter().cloned());
            let dg = scan_digest(&digest_inputs, &jkeys, env, &game, keep.as_ref());
            let failed_marker = rd.as_ref().map(|d| d.join("targeted.failed"));

            if failed_marker.as_ref().is_some_and(|p| {
                fs::read_to_string(p).ok().as_deref().map(str::trim) == Some(dg.as_str())
            }) {
                why_opt = Some(
                    "an earlier run on these inputs found the targeted scan's tables differ from the profile's"
                        .to_owned(),
                );
            } else {
                let bids: Vec<String> = main_v
                    .iter()
                    .map(|m| build_id(m, env).unwrap_or_else(|| "None".to_owned()))
                    .collect();
                if want.is_empty() {
                    log.emit_line(&format!(
                        "targeted split: 0 of {} RomFS files hold the shaders of the profile's shader_map.tsv (main build {}); checking decoded shader archives",
                        format_commas(files.len() as u64),
                        bids.join(", ")
                    ))?;
                    log.emit_stage("checking the shaders found")?;
                } else {
                    log.emit_line(&format!(
                        "targeted split: {} of {} RomFS files hold the shaders of the profile's shader_map.tsv (main build {}); only these are scanned",
                        format_commas(want.len() as u64),
                        format_commas(files.len() as u64),
                        bids.join(", ")
                    ))?;
                    log.emit_stage(&format!(
                        "reading the {} files that hold shaders",
                        format_commas(want.len() as u64)
                    ))?;
                }
                let mut tcache = match &rd {
                    Some(d) => ScanCache::open(Some(&d.join("targeted")), &dg, log.clone()),
                    None => ScanCache::disabled(log.clone()),
                };
                match run_split_pass(
                    &game,
                    &ctx,
                    base_results.clone(),
                    &big,
                    &todo,
                    &dumps,
                    j,
                    &mut tcache,
                    true,
                ) {
                    Ok(tbl) => {
                        log.emit_stage("comparing the shaders found with the app's list")?;
                        let dump_ver = main_v
                            .first()
                            .and_then(|m| build_id(m, env))
                            .and_then(|bid| version_for_main_build(&game, &bid));
                        match profile_differs_for_version(
                            &game,
                            dump_ver.as_deref(),
                            &tbl,
                            args.pairs_out.is_some(),
                            args.pso_out.is_some(),
                            log,
                        ) {
                            None => {
                                log.emit_line(
                                    "targeted split: its tables are the profile's, byte for byte",
                                )?;
                                final_tables = Some(tbl);
                            }
                            Some(diff_why) => {
                                why_opt = Some(format!("the targeted scan {diff_why}"));
                                if let Some(ref fm) = failed_marker {
                                    let _ = fs::write(fm, format!("{dg}\n"));
                                }
                            }
                        }
                    }
                    Err(PassError::Fallback(fb_why)) => {
                        why_opt = Some(format!("the targeted scan {fb_why}"));
                        if let Some(ref fm) = failed_marker {
                            let _ = fs::write(fm, format!("{dg}\n"));
                        }
                    }
                    Err(PassError::Fatal(e)) => return Err(e),
                }
            }
        }
        if final_tables.is_none() {
            let why = why_opt.unwrap_or_else(|| "unknown reason".to_owned());
            log.emit_line(&format!(
                "targeted split: not taken, {why}: every file is scanned"
            ))?;
        }
    }

    let tables = match final_tables {
        Some(t) => t,
        None => {
            log.emit_line(&format!(
                "split: looking for archives among {} RomFS files",
                format_commas(files.len() as u64)
            ))?;
            log.emit_stage(&format!(
                "looking for archives among {} files",
                format_commas(files.len() as u64)
            ))?;
            let (big, todo) =
                plan_scan_jobs_with_inner(&files, None, None, None, &main_v, &nros, &ctx)?;
            log.emit_stage(&format!(
                "reading every file of the game ({})",
                format_commas(files.len() as u64)
            ))?;
            let cd = rd
                .as_ref()
                .map(|d| if targeted { d.join("full") } else { d.clone() });
            let mut jkeys: Vec<(String, String, u64)> = big
                .iter()
                .chain(todo.iter())
                .map(ScanJob::digest_descriptor)
                .collect();
            jkeys.extend(main_job_keys);
            let dg = scan_digest(&digest_inputs, &jkeys, env, &game, keep.as_ref());
            let mut fcache = ScanCache::open(cd.as_deref(), &dg, log.clone());
            match run_split_pass(
                &game,
                &ctx,
                base_results,
                &big,
                &todo,
                &dumps,
                j,
                &mut fcache,
                false,
            ) {
                Ok(t) => t,
                Err(PassError::Fallback(why)) => return Err(PolarError::InvalidInput(why)),
                Err(PassError::Fatal(e)) => return Err(e),
            }
        }
    };
    let dt_scan = ts.elapsed().as_secs_f64();

    log.emit_stage("writing the shaders found")?;
    let tw = Instant::now();
    let files_out = env
        .get("DM_SPLIT_FILES")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    write_outputs(
        &tables,
        &args.pkg_dir,
        &args.map_out,
        &args.facts_out,
        args.pairs_out.as_deref(),
        args.pso_out.as_deref(),
        files_out.as_deref(),
        keep.as_ref(),
        log,
    )?;
    let dt_write = tw.elapsed().as_secs_f64();

    log.emit_line(&format!(
        "split timing: list {dt_list:.1} s, program {dt_prog:.1} s, ue {dt_ue:.1} s, scan {dt_scan:.1} s, write {dt_write:.1} s (total {:.1} s)",
        t_split0.elapsed().as_secs_f64()
    ))?;
    Ok(())
}

fn list_ushaderbytecode(dir: &Path) -> Vec<String> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for ent in rd.flatten() {
            if let Some(nm) = ent.file_name().to_str() {
                if nm.ends_with(".ushaderbytecode") && !nm.starts_with("._") {
                    out.push(nm.to_owned());
                }
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn path_list_handles_commas_and_unit_separator() {
        let tmp = TempDir::new().unwrap();
        let a = tmp.path().join("one, two");
        let b = tmp.path().join("three");
        let env = EnvOverlay::empty();

        // Neither exists: split at comma.
        assert_eq!(
            path_list(&format!("{},{}", a.display(), b.display()), &env),
            vec![
                format!("{}/one", tmp.path().display()),
                " two".to_owned(),
                b.display().to_string()
            ]
        );

        // Exists whole: kept intact even with comma.
        fs::create_dir(&a).unwrap();
        assert_eq!(
            path_list(&a.display().to_string(), &env),
            vec![a.display().to_string()]
        );

        // Explicit LIST_SEP parts a list while preserving commas inside each path.
        assert_eq!(
            path_list(&format!("{}{LIST_SEP}{}", a.display(), b.display()), &env),
            vec![a.display().to_string(), b.display().to_string()]
        );
    }

    #[test]
    fn byte_budget_caps_without_deadlock_on_oversized_job() {
        let b = ByteBudget::new(4 << 20);
        let g1 = b.acquire(2 << 20);
        let g2 = b.acquire(2 << 20);
        drop(g1);
        drop(g2);
        // Oversized request (> limit) clamps to limit and succeeds when idle.
        let g3 = b.acquire(100 << 20);
        drop(g3);
    }

    #[test]
    fn choose_concurrency_respects_explicit_j() {
        let mut env = EnvOverlay::empty();
        env.set("J", "3");
        assert_eq!(choose_concurrency(&env, None), 3);
        env.set("J", "0");
        assert_eq!(choose_concurrency(&env, None), 1);
    }
}
