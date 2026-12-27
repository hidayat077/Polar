//! Pre-warm / starter-list shader layer seeding (port of `dm/gfx/tools/shader_seed.py`).
//!
//! Writes `<root>/req/<key>.code` and `<root>/req/<key>.ctl` (cut to 0xd8 bytes, mtime
//! ordered in the past past `GRACE_S` so `shader_layer` picks them in list order) and
//! appends matching pairs from `shader_pairs.tsv` into `<root>/req/pairs.tsv`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use polar_containers::unityfs;
use polar_core::game::{self, Game};
use polar_core::{nso, nup, romfs::RomFs, CancelToken, EnvOverlay, LogSink, PolarError, Result};
use polar_shader_split::formats::ScanContext;
use polar_shader_split::jobs::{execute_job, plan_scan_jobs, RomFileEntry};
use polar_shader_split::key::{glslc_stage, skey, KeySkip, ShaderEntry};
use polar_shader_split::nro_collect::runtime_nros;
use polar_shader_split::pipeline::{path_list, zs_dicts};
use rayon::prelude::*;

/// Control section length written by the host (`PROG_CTL_LEN_HOST`, `vka_shader.c`).
pub const CTL_LEN: usize = 0xd8;

/// Age of the newest seed in seconds (past `layer::GRACE_S` = 60s).
pub const AGE_S: f64 = 300.0;

/// Step in seconds between consecutive seeds' mtimes to preserve list order.
pub const STEP_S: f64 = 0.001;

/// Non-RomFS source prefixes in `shader_map.tsv`.
pub const NOT_ROMFS: &[&str] = &["/glslc_capture/", "/ue_shaders/", "/nvn_shdump"];

/// Result counts returned by [`seed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeedStats {
    pub seeded: usize,
    pub missing: usize,
    pub already: usize,
    pub pairs: usize,
}

fn bad_arg(msg: impl Into<String>) -> PolarError {
    PolarError::Exit {
        code: 2,
        message: Some(msg.into()),
    }
}

fn is_hex16(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Read `[(key, stage)]` from a starter list (`shader_first.tsv`), deduplicated in order.
pub fn read_first(path: &Path, limit: Option<usize>) -> Result<Vec<(String, String)>> {
    let text = fs::read_to_string(path)
        .map_err(|e| bad_arg(format!("--first {}: {e}", path.display())))?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for ln in text.lines() {
        if ln.trim().is_empty() || ln.starts_with('#') {
            continue;
        }
        let mut parts = ln.split('\t');
        let k = parts.next().unwrap_or("");
        if !is_hex16(k) {
            let preview: String = ln.chars().take(40).collect();
            return Err(bad_arg(format!(
                "--first {}: \"{preview}\" is no row key<TAB>stage",
                path.display()
            )));
        }
        if seen.insert(k.to_owned()) {
            let st = parts.next().unwrap_or("").to_owned();
            out.push((k.to_owned(), st));
        }
    }
    if let Some(lim) = limit {
        out.truncate(lim);
    }
    Ok(out)
}

/// Read `{key: source}` from `shader_map.tsv` (column 4 = key, column 5 = first source).
pub fn read_sources(map_path: &Path, keys: &HashSet<String>) -> Result<HashMap<String, String>> {
    let text = fs::read_to_string(map_path)
        .map_err(|e| PolarError::io(format!("reading {}", map_path.display()), e))?;
    let mut out = HashMap::new();
    for ln in text.lines() {
        let cols: Vec<&str> = ln.split('\t').collect();
        if cols.len() > 4 && keys.contains(cols[3]) && !out.contains_key(cols[3]) {
            out.insert(cols[3].to_owned(), cols[4].to_owned());
        }
    }
    Ok(out)
}

/// Return true if `source` starts with any non-RomFS prefix.
pub fn is_not_romfs(source: &str) -> bool {
    NOT_ROMFS.iter().any(|p| source.starts_with(p))
}

/// Resolve the RomFS relative file path for a `shader_map.tsv` source string, matching
/// `shader_seed.py::rel_of`.
pub fn rel_of(source: &str, rels: &HashSet<String>) -> Option<String> {
    if !source.starts_with('/') || is_not_romfs(source) {
        return None;
    }
    let s = &source[1..];
    for (i, ch) in s.char_indices() {
        if ch == '/' || ch == '#' {
            let pref = &s[..i];
            if rels.contains(pref) {
                return Some(pref.to_owned());
            }
        }
    }
    if rels.contains(s) {
        return Some(s.to_owned());
    }
    None
}

fn parent_folder_tag(romfs: &str) -> String {
    if let Some((_file, rest)) = nup::split_virtual(romfs) {
        let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
        if parts.len() >= 2 {
            return parts[parts.len() - 2].to_owned();
        }
        return String::new();
    }
    let p = Path::new(romfs);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|c| c.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    };
    abs.parent()
        .and_then(|q| q.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_owned()
}

/// Listed RomFS files paired with loaded zstd dictionaries.
pub type ListedRomFiles = (Vec<RomFileEntry>, HashMap<u32, Vec<u8>>);

/// List all files across the comma-separated RomFS roots and load any zstd dictionaries.
pub fn list_files(romfs_list: &str, env: &EnvOverlay) -> Result<ListedRomFiles> {
    let raw_roots = path_list(romfs_list, env);
    let mut files = Vec::new();
    let mut zdicts = HashMap::new();
    for (root_idx, raw) in raw_roots.iter().enumerate() {
        let resolved = nup::default_romfs(raw, env)?;
        let rfs = Arc::new(RomFs::open(&resolved, env)?);
        let tag = if root_idx > 0 {
            parent_folder_tag(&resolved)
        } else {
            String::new()
        };
        let mut root_files = Vec::new();
        for wf in rfs.walk_files()? {
            let rel_in_romfs = wf.rel_path.trim_start_matches('/').to_owned();
            let size = wf.size;
            let rel = if tag.is_empty() {
                rel_in_romfs.clone()
            } else {
                format!("{tag}/{rel_in_romfs}")
            };
            let full_path = if nup::split_virtual(&resolved).is_some() {
                format!("{resolved}/{rel_in_romfs}")
            } else {
                Path::new(&resolved)
                    .join(&rel_in_romfs)
                    .display()
                    .to_string()
            };
            root_files.push(RomFileEntry {
                root_idx,
                romfs: Arc::clone(&rfs),
                rel_in_romfs,
                rel,
                size,
                full_path,
            });
        }
        root_files.sort_by(|a, b| a.rel.cmp(&b.rel));
        files.extend(root_files);
        for (k, v) in zs_dicts(&rfs)? {
            zdicts.insert(k, v);
        }
    }
    Ok((files, zdicts))
}

/// Scan only the wanted RomFS files using `polar-shader-split` job planners and return
/// `(rel, uniq_map)` results.
#[allow(clippy::too_many_arguments)]
pub fn scan_files(
    files: &[RomFileEntry],
    zdicts: HashMap<u32, Vec<u8>>,
    want: &HashSet<String>,
    romfs_list: &str,
    main_list: Option<&str>,
    jobs: usize,
    key_skip: KeySkip,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<Vec<(String, HashMap<String, ShaderEntry>)>> {
    let mains: Vec<String> = main_list
        .map(|m| {
            path_list(m, env)
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let mut ctx = ScanContext::new(env.clone(), log.clone(), cancel.clone())
        .with_key_skip(key_skip)
        .with_keep(None);
    ctx.zdicts = zdicts;

    let mut nros: Vec<(String, Vec<u8>)> = Vec::new();
    if let Some(first_main) = mains.first() {
        if let Ok(m) = nso::read_file(first_main, env) {
            if let Ok(common) = unityfs::common_strings(&m.image) {
                ctx.unity_common = Some(Arc::new(common));
            }
        }
        if let Some(first_rom) = path_list(romfs_list, env).first() {
            if let Ok(resolved) = nup::default_romfs(first_rom, env) {
                if let Ok(list) = runtime_nros(&resolved, first_main, env) {
                    nros = list;
                }
            }
        }
    }

    let (big, todo) = plan_scan_jobs(files, Some(want), &mains, &nros, &ctx)?;
    let mut all_jobs = Vec::with_capacity(big.len() + todo.len());
    all_jobs.extend(big);
    all_jobs.extend(todo);

    if all_jobs.is_empty() {
        return Ok(Vec::new());
    }

    let print_lock = Mutex::new(());
    if jobs <= 1 {
        let mut out = Vec::with_capacity(all_jobs.len());
        for j in &all_jobs {
            cancel.check()?;
            let res = execute_job(&ctx, j, &print_lock)?;
            out.push((res.rel, res.uniq));
        }
        return Ok(out);
    }

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs)
        .build()
        .map_err(|e| PolarError::InvalidInput(format!("creating seed worker pool: {e}")))?;
    let results: Result<Vec<(String, HashMap<String, ShaderEntry>)>> = pool.install(|| {
        all_jobs
            .par_iter()
            .map(|j| {
                cancel.check()?;
                let res = execute_job(&ctx, j, &print_lock)?;
                Ok((res.rel, res.uniq))
            })
            .collect()
    });
    results
}

/// Validate and cut a shader entry's control section to [`CTL_LEN`] as the host writes it.
pub fn record(key: &str, ctl: &[u8], code: &[u8], skip: KeySkip) -> Option<(Vec<u8>, Vec<u8>)> {
    let cut = &ctl[..ctl.len().min(CTL_LEN)];
    if skey(cut, code, skip) != key {
        return None;
    }
    glslc_stage(cut, code)?;
    Some((cut.to_vec(), code.to_vec()))
}

fn set_mtime(path: &Path, secs: f64) -> Result<()> {
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|e| PolarError::InvalidInput(format!("invalid path {}: {e}", path.display())))?;
    let whole = secs.floor() as libc::time_t;
    let nanos = ((secs - secs.floor()) * 1_000_000_000.0).clamp(0.0, 999_999_999.0) as libc::c_long;
    let ts = [
        libc::timespec {
            tv_sec: whole,
            tv_nsec: nanos,
        },
        libc::timespec {
            tv_sec: whole,
            tv_nsec: nanos,
        },
    ];
    // SAFETY: `c_path` is a valid NUL-terminated C string and `ts` points to two initialized `timespec`s.
    let rc = unsafe { libc::utimensat(libc::AT_FDCWD, c_path.as_ptr(), ts.as_ptr(), 0) };
    if rc != 0 {
        return Err(PolarError::io(
            format!("setting mtime on {}", path.display()),
            std::io::Error::last_os_error(),
        ));
    }
    Ok(())
}

/// Write `req/<key>.code` and atomically rename `req/<key>.ctl` with `when_secs` mtime.
pub fn write_request(
    req_dir: &Path,
    key: &str,
    ctl: &[u8],
    code: &[u8],
    when_secs: f64,
) -> Result<()> {
    let tmp_c = req_dir.join(format!("{key}.code.tmp"));
    let tmp_l = req_dir.join(format!("{key}.ctl.tmp"));
    let res = (|| -> Result<()> {
        fs::write(&tmp_c, code)
            .map_err(|e| PolarError::io(format!("writing {}", tmp_c.display()), e))?;
        fs::rename(&tmp_c, req_dir.join(format!("{key}.code")))
            .map_err(|e| PolarError::io(format!("renaming {}.code", key), e))?;
        fs::write(&tmp_l, ctl)
            .map_err(|e| PolarError::io(format!("writing {}", tmp_l.display()), e))?;
        set_mtime(&tmp_l, when_secs)?;
        fs::rename(&tmp_l, req_dir.join(format!("{key}.ctl")))
            .map_err(|e| PolarError::io(format!("renaming {}.ctl", key), e))?;
        Ok(())
    })();
    let _ = fs::remove_file(&tmp_c);
    let _ = fs::remove_file(&tmp_l);
    res
}

/// Append unseen `(vertex, pixel)` pairs from `pairs_path` whose both keys are in `keys`
/// into `<req_dir>/pairs.tsv`.
pub fn append_pairs(
    req_dir: &Path,
    pairs_path: &Path,
    keys: &HashSet<String>,
    dry: bool,
) -> Result<usize> {
    let p = req_dir.join("pairs.tsv");
    let mut have: HashSet<(String, String)> = HashSet::new();
    let text = if p.is_file() {
        let bytes =
            fs::read(&p).map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        String::new()
    };
    for ln in text.lines() {
        let mut parts = ln.split('\t');
        if let (Some(a), Some(b), None) = (parts.next(), parts.next(), parts.next()) {
            have.insert((a.to_owned(), b.to_owned()));
        }
    }
    let mut new_pairs: Vec<(String, String)> = Vec::new();
    if pairs_path.is_file() {
        let ptext = fs::read_to_string(pairs_path)
            .map_err(|e| PolarError::io(format!("reading {}", pairs_path.display()), e))?;
        for ln in ptext.lines() {
            if ln.starts_with('#') {
                continue;
            }
            let mut parts = ln.split('\t');
            if let (Some(a), Some(b), None) = (parts.next(), parts.next(), parts.next()) {
                if keys.contains(a) && keys.contains(b) && have.insert((a.to_owned(), b.to_owned()))
                {
                    new_pairs.push((a.to_owned(), b.to_owned()));
                }
            }
        }
    }
    if !new_pairs.is_empty() && !dry {
        fs::create_dir_all(req_dir)
            .map_err(|e| PolarError::io(format!("creating {}", req_dir.display()), e))?;
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .map_err(|e| PolarError::io(format!("opening {}", p.display()), e))?;
        if !text.is_empty() && !text.ends_with('\n') {
            f.write_all(b"\n")
                .map_err(|e| PolarError::io(format!("writing {}", p.display()), e))?;
        }
        let mut buf = String::new();
        for (v, x) in &new_pairs {
            buf.push_str(v);
            buf.push('\t');
            buf.push_str(x);
            buf.push('\n');
        }
        f.write_all(buf.as_bytes())
            .map_err(|e| PolarError::io(format!("writing {}", p.display()), e))?;
    }
    Ok(new_pairs.len())
}

/// Seed `<root>/req/` from a starter list (`shader_first.tsv`), matching `shader_seed.py::seed`.
#[allow(clippy::too_many_arguments)]
pub fn seed(
    game: &Game,
    root: &Path,
    first: &Path,
    rom: &str,
    main: Option<&str>,
    limit: Option<usize>,
    dry: bool,
    jobs: usize,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<SeedStats> {
    let rows = read_first(first, limit)?;
    let req = root.join("req");
    let skip = KeySkip::parse(&game.get_or("shader_key_skip", "0+0"))?;
    let mut order: BTreeMap<String, usize> = BTreeMap::new();
    let mut ordered_keys: Vec<String> = Vec::with_capacity(rows.len());
    for (i, (k, _)) in rows.into_iter().enumerate() {
        order.insert(k.clone(), i);
        ordered_keys.push(k);
    }

    let mut already: HashSet<String> = HashSet::new();
    let mut todo: Vec<String> = Vec::new();
    for k in &ordered_keys {
        if req.join(format!("{k}.ctl")).is_file() {
            already.insert(k.clone());
        } else {
            todo.push(k.clone());
        }
    }

    let mut keyset: HashSet<String> = already.clone();
    let mut seeded = 0usize;
    let mut missing = 0usize;

    if !todo.is_empty() {
        let todo_set: HashSet<String> = todo.iter().cloned().collect();
        let src = read_sources(&game.table("shader_map.tsv"), &todo_set)?;
        let (files, zdicts) = list_files(rom, env)?;
        let rels: HashSet<String> = files.iter().map(|f| f.rel.clone()).collect();
        let mut by_rel: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut lost: Vec<String> = Vec::new();
        for k in &todo {
            let r = src.get(k).and_then(|s| rel_of(s, &rels));
            match r {
                None => lost.push(k.clone()),
                Some(rel) => by_rel.entry(rel).or_default().push(k.clone()),
            }
        }
        missing = lost.len();
        if !lost.is_empty() {
            let not_in_map = lost.iter().filter(|k| !src.contains_key(*k)).count();
            log.emit_line(&format!(
                "seed: {} keys have no RomFS file to read ({not_in_map} not in the profile's map, the others in main or a captured shader or not in this dump)",
                lost.len()
            ))?;
        }

        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let base = now_secs - AGE_S - (order.len() as f64) * STEP_S;
        if !dry {
            fs::create_dir_all(&req)
                .map_err(|e| PolarError::io(format!("creating {}", req.display()), e))?;
        }
        let total = todo.len() - missing;
        let mut n = 0usize;
        let mut left: BTreeSet<String> = by_rel.values().flatten().cloned().collect();
        log.emit_line(&format!("seed 0 {total}"))?;

        if !by_rel.is_empty() {
            let want_rels: HashSet<String> = by_rel.keys().cloned().collect();
            let scan_res = scan_files(
                &files, zdicts, &want_rels, rom, main, jobs, skip, env, log, cancel,
            );
            match scan_res {
                Ok(scanned) => {
                    for (rel, uniq) in scanned {
                        if cancel.is_cancelled() {
                            log.emit_line(&format!(
                                "seed: stopped after {seeded} requests (each written whole)"
                            ))?;
                            let _ =
                                append_pairs(&req, &game.table("shader_pairs.tsv"), &keyset, dry);
                            return Err(PolarError::Interrupted);
                        }
                        if let Some(ks) = by_rel.get(&rel) {
                            for k in ks {
                                if !left.contains(k) {
                                    continue;
                                }
                                let rec =
                                    uniq.get(k).and_then(|e| record(k, &e.ctl, &e.code, skip));
                                let Some((ctl, code)) = rec else {
                                    continue;
                                };
                                if !dry {
                                    let idx = order.get(k).copied().unwrap_or(0);
                                    write_request(
                                        &req,
                                        k,
                                        &ctl,
                                        &code,
                                        base + (idx as f64) * STEP_S,
                                    )?;
                                }
                                left.remove(k);
                                keyset.insert(k.clone());
                                n += 1;
                                seeded += 1;
                                log.emit_line(&format!("seed {n} {total}"))?;
                            }
                        }
                        if left.is_empty() {
                            break;
                        }
                    }
                }
                Err(e) if e.is_interrupted() => {
                    log.emit_line(&format!(
                        "seed: stopped after {seeded} requests (each written whole)"
                    ))?;
                    let _ = append_pairs(&req, &game.table("shader_pairs.tsv"), &keyset, dry);
                    return Err(PolarError::Interrupted);
                }
                Err(e) => return Err(e),
            }
        }
        missing += left.len();
        if !left.is_empty() {
            log.emit_line(&format!(
                "seed: {} keys not found in {} files",
                left.len(),
                by_rel.len()
            ))?;
        }
    }

    let pairs = append_pairs(&req, &game.table("shader_pairs.tsv"), &keyset, dry)?;
    let dry_suffix = if dry {
        " (dry run: nothing written)"
    } else {
        ""
    };
    log.emit_line(&format!(
        "seeded {seeded} requests ({missing} keys not found, {} already requested), {pairs} pairs{dry_suffix}",
        already.len()
    ))?;
    Ok(SeedStats {
        seeded,
        missing,
        already: already.len(),
        pairs,
    })
}

/// CLI entrypoint compatible with `dm/gfx/tools/shader_seed.py`.
pub fn run_cli(
    args: &[String],
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<i32> {
    let mut game_id: Option<String> = None;
    let mut root: Option<PathBuf> = None;
    let mut first: Option<PathBuf> = None;
    let mut romfs: Option<String> = None;
    let mut main_spec: Option<String> = None;
    let mut limit: Option<i64> = None;
    let mut dry_run = false;
    let mut jobs: i64 = env
        .get("J")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(2);

    let mut i = 0usize;
    while i < args.len() {
        let flag = args[i].as_str();
        let next_val = |idx: &mut usize, name: &str| -> Result<String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| bad_arg(format!("shader_seed: missing value for {name}")))
        };
        match flag {
            "--game" => game_id = Some(next_val(&mut i, "--game")?),
            "--root" => root = Some(PathBuf::from(next_val(&mut i, "--root")?)),
            "--first" => first = Some(PathBuf::from(next_val(&mut i, "--first")?)),
            "--romfs" => romfs = Some(next_val(&mut i, "--romfs")?),
            "--main" => main_spec = Some(next_val(&mut i, "--main")?),
            "--limit" => {
                let raw = next_val(&mut i, "--limit")?;
                limit = Some(
                    raw.parse::<i64>()
                        .map_err(|_| bad_arg(format!("shader_seed: invalid --limit {raw:?}")))?,
                );
            }
            "--dry-run" => dry_run = true,
            "--jobs" => {
                let raw = next_val(&mut i, "--jobs")?;
                jobs = raw
                    .parse::<i64>()
                    .map_err(|_| bad_arg(format!("shader_seed: invalid --jobs {raw:?}")))?;
            }
            other => {
                return Err(bad_arg(format!("shader_seed: unknown argument {other:?}")));
            }
        }
        i += 1;
    }

    let (Some(gid), Some(root_p), Some(first_p), Some(rom_s)) = (game_id, root, first, romfs)
    else {
        return Err(bad_arg(
            "shader_seed: --game, --root, --first, and --romfs are required",
        ));
    };

    if let Some(lim) = limit {
        if lim < 1 {
            return Err(bad_arg("shader_seed: --limit must be at least 1"));
        }
    }
    if jobs < 1 {
        return Err(bad_arg("shader_seed: --jobs must be at least 1"));
    }
    if !first_p.is_file() {
        return Err(bad_arg(format!(
            "shader_seed: --first {}: no such file",
            first_p.display()
        )));
    }

    let mut run_env = env.clone();
    if run_env.get("DM_GAME").is_none() {
        run_env.set("DM_GAME", &gid);
    }
    run_env.set("DM_SPLIT_SELECTED", "0");

    let repo_games = game::default_games_dir();
    let g = game::load(Some(&gid), &run_env, &repo_games)
        .map_err(|e| bad_arg(format!("shader_seed: --game {gid}: {e}")))?;
    if !g.table("shader_map.tsv").is_file() {
        return Err(bad_arg(format!(
            "shader_seed: the profile of {gid} has no shader_map.tsv"
        )));
    }
    let lim_u = limit.map(|v| v as usize);
    let _ = read_first(&first_p, lim_u)?;

    match seed(
        &g,
        &root_p,
        &first_p,
        &rom_s,
        main_spec.as_deref(),
        lim_u,
        dry_run,
        jobs as usize,
        &run_env,
        log,
        cancel,
    ) {
        Ok(_) => Ok(0),
        Err(e) if e.is_interrupted() => Ok(polar_core::EXIT_INTERRUPTED),
        Err(PolarError::Exit { code: 2, message }) => {
            if let Some(m) = message {
                let _ = log.emit_line(&format!("shader_seed: {m}"));
            }
            Ok(2)
        }
        Err(e) => Err(e),
    }
}
