//! Run-time shader layer builder (port of `dm/gfx/tools/shader_layer.py`).
//!
//! Reads `<root>/req/<key>.{ctl,code}` + `pairs.tsv`, builds a temporary package and
//! game profile overlay, carries forward unchanged `.r` results across changing request
//! tables, runs `vk_android_build` in-process, updates `lib/v-<V>/built.tsv`, and
//! optionally records verification counts against a kept library.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use polar_core::game::{self, Game};
use polar_core::{CancelToken, EnvOverlay, LogSink, PolarError, Result};
use polar_shader_split::key::{glslc_stage, package_record, skey, KeySkip};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::abi::VkAbi;
use crate::chain;
use crate::delta::VkLibrary;

pub const STATE: &str = "layer_state.json";
pub const BUILT: &str = "built.tsv";
pub const GRACE_S: f64 = 60.0;
pub const VERIFY_BATCH: usize = 32;
pub const BATCH_MIN: usize = 64;

pub const OWN: &[&str] = &[
    "shader_map.tsv",
    "shader_pairs.tsv",
    "shader_seen.tsv",
    "vk_delta.tsv",
];

pub fn long_stage(st: &str) -> Option<&'static str> {
    match st {
        "vs" => Some("vertex"),
        "hs" => Some("hull"),
        "ds" => Some("domain"),
        "gs" => Some("geometry"),
        "ps" => Some("pixel"),
        "cs" => Some("compute"),
        "ts" => Some("task"),
        "ms" => Some("mesh"),
        _ => None,
    }
}

/// One validated request entry from `<root>/req/`.
#[derive(Debug, Clone)]
pub struct LayerRequest {
    pub key: String,
    pub ctl: Vec<u8>,
    pub code: Vec<u8>,
    pub stage: &'static str,
}

/// Saved `lib/v-<V>/layer_state.json` schema.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LayerState {
    pub game: String,
    pub layer: String,
    pub vs: BTreeMap<String, Vec<String>>,
}

/// Read `DMSH_VK_CHAIN` from `dm/gfx/nvn/dmsh_chain_vk.h`.
pub fn chain_version(gfx_dir: &Path) -> Option<String> {
    chain::committed_version(&gfx_dir.join("nvn/dmsh_chain_vk.h"), "DMSH_VK_CHAIN")
}

/// Read and validate requests in `<req>` ordered by `(mtime, key)`.
#[allow(clippy::type_complexity)]
pub fn read_requests(
    req_dir: &Path,
    game: &Game,
    now_secs: Option<f64>,
    grace_secs: f64,
) -> Result<(Vec<LayerRequest>, Vec<String>, Vec<(String, String)>)> {
    let skip = KeySkip::parse(&game.get_or("shader_key_skip", "0+0"))?;
    let now = now_secs.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0)
    });

    let mut found: Vec<(f64, String, PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir(req_dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()) != Some("ctl") {
                continue;
            }
            let Ok(meta) = ent.metadata() else {
                continue;
            };
            let mt = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_owned();
            found.push((mt, stem, p));
        }
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut out: Vec<LayerRequest> = Vec::new();
    let mut out_keys: HashSet<String> = HashSet::new();
    let mut bad: Vec<String> = Vec::new();

    for (mt, key, ctl_path) in found {
        let code_path = ctl_path.with_extension("code");
        let why: Option<String> = if !code_path.is_file() {
            Some("no .code".to_owned())
        } else {
            match (fs::read(&ctl_path), fs::read(&code_path)) {
                (Ok(ctl), Ok(code)) => {
                    let actual = skey(&ctl, &code, skip);
                    if actual != key {
                        Some(format!("its bytes hash to {actual}"))
                    } else if let Some(st) = glslc_stage(&ctl, &code) {
                        out_keys.insert(key.clone());
                        out.push(LayerRequest {
                            key: key.clone(),
                            ctl,
                            code,
                            stage: st,
                        });
                        None
                    } else {
                        Some("no stage".to_owned())
                    }
                }
                (Err(e), _) | (_, Err(e)) => Some(format!("OSError: {e}")),
            }
        };

        if let Some(mut msg) = why {
            if now - mt >= grace_secs {
                let _ = fs::remove_file(&ctl_path);
                let _ = fs::remove_file(&code_path);
                msg.push_str(": removed, the game asks for it again");
            } else {
                msg.push_str(": left for the next run (it may be being written)");
            }
            bad.push(format!("{key}: {msg}"));
        }
    }

    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut have: HashSet<(String, String)> = HashSet::new();
    let pairs_file = req_dir.join("pairs.tsv");
    if pairs_file.is_file() {
        if let Ok(bytes) = fs::read(&pairs_file) {
            let text = String::from_utf8_lossy(&bytes);
            for ln in text.lines() {
                let mut parts = ln.split('\t');
                if let (Some(a), Some(b), None) = (parts.next(), parts.next(), parts.next()) {
                    if out_keys.contains(a)
                        && out_keys.contains(b)
                        && have.insert((a.to_owned(), b.to_owned()))
                    {
                        pairs.push((a.to_owned(), b.to_owned()));
                    }
                }
            }
        }
    }

    Ok((out, bad, pairs))
}

/// `lib/v-<version>/built.tsv`.
pub fn built_path(root: &Path, version: &str) -> PathBuf {
    root.join("lib").join(format!("v-{version}")).join(BUILT)
}

/// Read `{key: (status, version)}` from `lib/v-<version>/built.tsv` or fallback `<root>/built.tsv`.
pub fn read_built(root: &Path, version: Option<&str>) -> BTreeMap<String, (String, String)> {
    let mut out = BTreeMap::new();
    let own = version.is_some_and(|v| built_path(root, v).is_file());
    let path = if own {
        built_path(root, version.unwrap_or(""))
    } else {
        root.join(BUILT)
    };
    let Ok(text) = fs::read_to_string(path) else {
        return out;
    };
    for ln in text.lines() {
        let cols: Vec<&str> = ln.split('\t').collect();
        if cols.len() >= 2 && cols[0].len() == 16 {
            let v = cols.get(2).copied().unwrap_or("");
            if version.is_none() || own || Some(v) == version {
                out.insert(cols[0].to_owned(), (cols[1].to_owned(), v.to_owned()));
            }
        }
    }
    out
}

/// Whether a `built.tsv` row settles its request for `version`.
pub fn settled(row: Option<&(String, String)>, version: &str) -> bool {
    match row {
        Some((st, v)) => st == "ok" || v == version,
        None => false,
    }
}

/// Pick the keys for this run in request order: all already-built keys + up to `batch` new
/// keys (with their paired mates so programs stay whole).
pub fn pick(
    reqs_order: &[String],
    pairs: &[(String, String)],
    built: &BTreeMap<String, (String, String)>,
    version: &str,
    batch: Option<usize>,
) -> Vec<String> {
    let done: Vec<String> = reqs_order
        .iter()
        .filter(|k| built.get(*k).is_some_and(|(st, _)| st == "ok"))
        .cloned()
        .collect();
    let new_keys: Vec<String> = reqs_order
        .iter()
        .filter(|k| !settled(built.get(*k), version))
        .cloned()
        .collect();
    let limit = batch.unwrap_or_else(|| BATCH_MIN.max(done.len() / 2));

    let mut mate: HashMap<&str, Vec<&str>> = HashMap::new();
    for (v, p) in pairs {
        mate.entry(v.as_str()).or_default().push(p.as_str());
        mate.entry(p.as_str()).or_default().push(v.as_str());
    }

    let mut chosen: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = done.iter().cloned().collect();
    for k in &new_keys {
        if chosen.len() >= limit {
            break;
        }
        let mut group: Vec<&str> = vec![k.as_str()];
        if let Some(ms) = mate.get(k.as_str()) {
            group.extend(ms.iter().copied());
        }
        for x in group {
            if !seen.contains(x) && !settled(built.get(x), version) {
                seen.insert(x.to_owned());
                chosen.push(x.to_owned());
            }
        }
    }

    let mut result = done;
    result.extend(chosen);
    result
}

/// Read the key set of a kept `dmsh_vk.lib`, or an empty set if unreadable.
pub fn kept_keys(lib_path: &Path) -> BTreeSet<String> {
    let repo = chain::default_repo_root();
    let Ok(vk) = VkAbi::load(repo.join("dm/gfx/nvn/dmsh_abi_vk.h")) else {
        return BTreeSet::new();
    };
    let Ok(lib) = VkLibrary::open(lib_path, &vk) else {
        return BTreeSet::new();
    };
    lib.index.keys().cloned().collect()
}

/// Split requests into `(ordinary_keys, verify_keys)` when a kept library plays.
pub fn split_requests(
    reqs_keys: &BTreeSet<String>,
    pairs: &[(String, String)],
    kept: &BTreeSet<String>,
    built: &BTreeMap<String, (String, String)>,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut mate: HashMap<&str, Vec<&str>> = HashMap::new();
    for (v, p) in pairs {
        mate.entry(v.as_str()).or_default().push(p.as_str());
        mate.entry(p.as_str()).or_default().push(v.as_str());
    }
    let missing: HashSet<&str> = reqs_keys
        .iter()
        .filter(|k| !kept.contains(*k))
        .map(String::as_str)
        .collect();
    let mut verify = BTreeSet::new();
    for k in reqs_keys {
        if kept.contains(k)
            && built.get(k).is_none_or(|(st, _)| st != "ok")
            && !mate
                .get(k.as_str())
                .is_some_and(|ms| ms.iter().any(|m| missing.contains(m)))
        {
            verify.insert(k.clone());
        }
    }
    let normal: BTreeSet<String> = reqs_keys.difference(&verify).cloned().collect();
    (normal, verify)
}

/// Materialize `<work>/pkg/<st>_req.bin` and `<work>/profile/<game.id>/`.
pub fn make_inputs(
    game: &Game,
    reqs: &[LayerRequest],
    pairs: &[(String, String)],
    work: &Path,
) -> Result<(PathBuf, PathBuf)> {
    if work.exists() {
        fs::remove_dir_all(work)
            .map_err(|e| PolarError::io(format!("clearing {}", work.display()), e))?;
    }
    let pkg = work.join("pkg");
    let prof_root = work.join("profile");
    let prof = prof_root.join(&game.id);
    fs::create_dir_all(&pkg)
        .map_err(|e| PolarError::io(format!("creating {}", pkg.display()), e))?;
    fs::create_dir_all(&prof)
        .map_err(|e| PolarError::io(format!("creating {}", prof.display()), e))?;

    let mut sorted_reqs: Vec<&LayerRequest> = reqs.iter().collect();
    sorted_reqs.sort_by(|a, b| a.key.cmp(&b.key));

    let mut by_stage: BTreeMap<&'static str, Vec<(&str, Vec<u8>)>> = BTreeMap::new();
    for r in sorted_reqs {
        let rec = package_record(&r.ctl, &r.code);
        by_stage.entry(r.stage).or_default().push((&r.key, rec));
    }

    let mut rows: Vec<String> = Vec::new();
    for (st, recs) in by_stage {
        let name = format!("{st}_req.bin");
        let total_bytes: usize = recs.iter().map(|(_, r)| r.len()).sum();
        let mut blob = Vec::with_capacity(total_bytes);
        let stage_long = long_stage(st).unwrap_or(st);
        for (i, (k, rec)) in recs.iter().enumerate() {
            blob.extend_from_slice(rec);
            rows.push(format!(
                "{name}\t{i}\t{stage_long}\t{k}\trequested at run time"
            ));
        }
        fs::write(pkg.join(&name), &blob)
            .map_err(|e| PolarError::io(format!("writing {}", pkg.join(&name).display()), e))?;
    }

    for ent in fs::read_dir(&game.dir)
        .map_err(|e| PolarError::io(format!("reading {}", game.dir.display()), e))?
    {
        let ent =
            ent.map_err(|e| PolarError::io(format!("iterating {}", game.dir.display()), e))?;
        let fname = ent.file_name();
        let fname_str = fname.to_string_lossy();
        if !OWN.contains(&fname_str.as_ref()) {
            symlink(ent.path(), prof.join(&fname)).map_err(|e| {
                PolarError::io(
                    format!(
                        "symlinking {} -> {}",
                        prof.join(&fname).display(),
                        ent.path().display()
                    ),
                    e,
                )
            })?;
        }
    }

    let mut map_text = String::from("package\tindex\tstage\tdm_ctl_sha16\tsource\n");
    for r in &rows {
        map_text.push_str(r);
        map_text.push('\n');
    }
    fs::write(prof.join("shader_map.tsv"), map_text)
        .map_err(|e| PolarError::io("writing layer shader_map.tsv", e))?;

    let mut keep_pairs: Vec<String> = Vec::new();
    let old_pairs = game.table("shader_pairs.tsv");
    if old_pairs.is_file() {
        let text = fs::read_to_string(&old_pairs)
            .map_err(|e| PolarError::io(format!("reading {}", old_pairs.display()), e))?;
        for ln in text.lines() {
            if !ln.trim().is_empty() && !ln.starts_with('#') {
                keep_pairs.push(ln.to_owned());
            }
        }
    }
    for (v, p) in pairs {
        keep_pairs.push(format!("{v}\t{p}"));
    }
    let mut pairs_text =
        String::from("# the game's pairs and the requested programs' (shader_layer.py)\n");
    pairs_text.push_str(&keep_pairs.join("\n"));
    pairs_text.push('\n');
    fs::write(prof.join("shader_pairs.tsv"), pairs_text)
        .map_err(|e| PolarError::io("writing layer shader_pairs.tsv", e))?;

    Ok((pkg, prof_root))
}

/// `{vertex_key: sorted_pixel_keys}` read from `<prof>/{shader_pairs.tsv,pso_pairs.tsv}`.
pub fn vs_partners(prof: &Path, keys: &HashSet<String>) -> BTreeMap<String, Vec<String>> {
    let mut sets: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for t in ["shader_pairs.tsv", "pso_pairs.tsv"] {
        let f = prof.join(t);
        let Ok(text) = fs::read_to_string(&f) else {
            continue;
        };
        for ln in text.lines() {
            if ln.starts_with('#') {
                continue;
            }
            let mut it = ln.split_whitespace();
            if let (Some(a), Some(b)) = (it.next(), it.next()) {
                if keys.contains(a) && keys.contains(b) {
                    sets.entry(a.to_owned()).or_default().insert(b.to_owned());
                }
            }
        }
    }
    sets.into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect()
}

/// Rewrite in-place the 12-hex `"inputs":"..."` field of cached `.r` files carried from
/// the last run, removing vertex shaders whose paired pixel shaders changed.
pub fn carry_results(
    res_dir: &Path,
    state: Option<&LayerState>,
    game_in: &str,
    layer_in: &str,
    partners: &BTreeMap<String, Vec<String>>,
) -> (usize, usize) {
    let Some(st) = state else {
        return (0, 0);
    };
    let old = st.layer.as_str();
    if old.is_empty() || st.game != game_in || old == layer_in || !res_dir.is_dir() {
        return (0, 0);
    }
    let pat_old = format!("\"inputs\":\"{old}\"").into_bytes();
    let pat_new = format!("\"inputs\":\"{layer_in}\"").into_bytes();
    if pat_old.len() != pat_new.len() {
        return (0, 0);
    }
    let mut carried = 0usize;
    let mut removed = 0usize;
    let Ok(rd) = fs::read_dir(res_dir) else {
        return (0, 0);
    };
    for ent in rd.flatten() {
        let p = ent.path();
        let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(k) = fname.strip_suffix(".r") else {
            continue;
        };
        if (partners.contains_key(k) || st.vs.contains_key(k)) && partners.get(k) != st.vs.get(k) {
            let _ = fs::remove_file(&p);
            removed += 1;
            continue;
        }
        let Ok(mut f) = OpenOptions::new().read(true).write(true).open(&p) else {
            continue;
        };
        let mut hdr = [0u8; 12];
        if f.read_exact(&mut hdr).is_err() || &hdr[..8] != b"DMVKRES1" {
            continue;
        }
        let hlen = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;
        if hlen > 16 * 1024 * 1024 {
            continue;
        }
        let mut head = vec![0u8; hlen];
        if f.read_exact(&mut head).is_err() {
            continue;
        }
        if let Some(pos) = memchr::memmem::find(&head, &pat_old) {
            if f.seek(SeekFrom::Start(12 + pos as u64)).is_ok() && f.write_all(&pat_new).is_ok() {
                carried += 1;
            }
        }
    }
    (carried, removed)
}

/// Atomically write `lib/v-<V>/layer_state.json`.
pub fn save_state(
    vdir: &Path,
    game_in: &str,
    layer_in: &str,
    partners: &BTreeMap<String, Vec<String>>,
) -> Result<()> {
    fs::create_dir_all(vdir)
        .map_err(|e| PolarError::io(format!("creating {}", vdir.display()), e))?;
    let st = LayerState {
        game: game_in.to_owned(),
        layer: layer_in.to_owned(),
        vs: partners.clone(),
    };
    let text = serde_json::to_string(&st)
        .map_err(|e| PolarError::InvalidInput(format!("serializing layer_state.json: {e}")))?;
    let tmp = vdir.join(format!("{STATE}.tmp"));
    fs::write(&tmp, text).map_err(|e| PolarError::io(format!("writing {}", tmp.display()), e))?;
    fs::rename(&tmp, vdir.join(STATE))
        .map_err(|e| PolarError::io(format!("renaming {}", vdir.join(STATE).display()), e))?;
    Ok(())
}

/// Sum bytes under `root` belonging to `version` (excluding other `lib/v-*` directories).
pub fn layer_bytes(root: &Path, version: Option<&str>) -> u64 {
    let mut other: HashSet<PathBuf> = HashSet::new();
    if let Some(v) = version {
        let want_name = format!("v-{v}");
        if let Ok(rd) = fs::read_dir(root.join("lib")) {
            for ent in rd.flatten() {
                let name = ent.file_name();
                let s = name.to_string_lossy();
                if s.starts_with("v-") && s != want_name {
                    other.insert(ent.path());
                }
            }
        }
    }
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            let p = ent.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_dir() {
                if !other.contains(&p) {
                    stack.push(p);
                }
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Atomically write `lib/v-<version>/built.tsv` from `_vk_build.json`.
pub fn write_built(root: &Path, keys: &[String], version: &str) -> Result<()> {
    let mut status: HashMap<String, String> = HashMap::new();
    let summary_path = root
        .join("lib")
        .join(format!("v-{version}"))
        .join("_vk_build.json");
    if let Ok(text) = fs::read_to_string(&summary_path) {
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&text) {
            for item in arr {
                if let (Some(k), Some(st)) = (
                    item.get("key").and_then(Value::as_str),
                    item.get("st").and_then(Value::as_str),
                ) {
                    status.insert(k.to_owned(), st.to_owned());
                }
            }
        }
    }

    let mut rows: BTreeMap<String, (String, String)> = read_built(root, Some(version))
        .into_iter()
        .filter(|(k, _)| root.join("req").join(format!("{k}.ctl")).is_file())
        .collect();
    for k in keys {
        let st = if status.get(k).map(String::as_str) == Some("ok") {
            "ok"
        } else {
            "fail"
        };
        rows.insert(k.clone(), (st.to_owned(), version.to_owned()));
    }

    let out = built_path(root, version);
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| PolarError::io(format!("creating {}", parent.display()), e))?;
    }
    let tmp = out.with_file_name(format!("{BUILT}.tmp"));
    let mut body = String::new();
    for (k, (st, v)) in &rows {
        body.push_str(k);
        body.push('\t');
        body.push_str(st);
        body.push('\t');
        body.push_str(v);
        body.push('\n');
    }
    fs::write(&tmp, body).map_err(|e| PolarError::io(format!("writing {}", tmp.display()), e))?;
    fs::rename(&tmp, &out).map_err(|e| PolarError::io(format!("renaming {}", out.display()), e))?;
    Ok(())
}

/// Current process + children CPU time `(user_s, sys_s)`.
pub fn process_cpu_times() -> (f64, f64) {
    let mut tms = libc::tms {
        tms_utime: 0,
        tms_stime: 0,
        tms_cutime: 0,
        tms_cstime: 0,
    };
    // SAFETY: `tms` is a valid mutable pointer to `libc::tms`, `sysconf` takes a constant.
    unsafe {
        libc::times(&mut tms);
    }
    let clk = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let hz = if clk > 0 { clk as f64 } else { 100.0 };
    (
        (tms.tms_utime + tms.tms_cutime) as f64 / hz,
        (tms.tms_stime + tms.tms_cstime) as f64 / hz,
    )
}

/// Peak RSS in MB via `getrusage(RUSAGE_SELF)`.
pub fn peak_mb() -> Option<u64> {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `ru` is a valid mutable pointer to `libc::rusage`.
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    if rc == 0 && ru.ru_maxrss >= 0 {
        Some((ru.ru_maxrss as u64) >> 10)
    } else {
        None
    }
}

/// Per-run timing tracker matching `shader_layer.py::PhaseClock`.
pub struct PhaseClock {
    pub t0: f64,
    pub c0: (f64, f64),
    pub at: HashMap<String, (f64, f64, f64)>,
    pub marks: Vec<(String, f64, f64, f64)>,
    buf: String,
    re: Option<Regex>,
}

impl PhaseClock {
    pub const PHASES: [&'static str; 4] = ["translate", "library", "check", "done"];

    pub fn new(t0: f64, c0: (f64, f64)) -> Self {
        Self {
            t0,
            c0,
            at: HashMap::new(),
            marks: Vec::new(),
            buf: String::new(),
            re: Regex::new(r"^progress \d+ \d+ (\w+)").ok(),
        }
    }

    pub fn now_wall() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0)
    }

    pub fn mark(&mut self, name: &str, now: f64, cpu: (f64, f64)) {
        self.marks.push((name.to_owned(), now, cpu.0, cpu.1));
    }

    pub fn feed(&mut self, text: &str, now: f64, cpu: (f64, f64)) {
        self.buf.push_str(text);
        let mut rest = String::new();
        let mut lines: Vec<String> = Vec::new();
        let mut start = 0usize;
        for (idx, ch) in self.buf.char_indices() {
            if ch == '\n' {
                lines.push(self.buf[start..idx].to_owned());
                start = idx + 1;
            }
        }
        rest.push_str(&self.buf[start..]);
        self.buf = rest;

        for l in lines {
            if let Some(ref re) = self.re {
                if let Some(cap) = re.captures(&l) {
                    if let Some(m) = cap.get(1) {
                        let phase = m.as_str();
                        if Self::PHASES.contains(&phase) && !self.at.contains_key(phase) {
                            self.at.insert(phase.to_owned(), (now, cpu.0, cpu.1));
                        }
                    }
                }
            }
        }
    }

    /// Read `(MemAvailable_MB, SwapUsed_MB)` from `/proc/meminfo`.
    pub fn meminfo() -> Option<(u64, u64)> {
        let text = fs::read_to_string("/proc/meminfo").ok()?;
        let mut avail: Option<u64> = None;
        let mut swap_total: u64 = 0;
        let mut swap_free: u64 = 0;
        for l in text.lines() {
            let Some((k, rest)) = l.split_once(':') else {
                continue;
            };
            let val = rest.split_whitespace().next()?.parse::<u64>().ok()?;
            match k {
                "MemAvailable" => avail = Some(val),
                "SwapTotal" => swap_total = val,
                "SwapFree" => swap_free = val,
                _ => {}
            }
        }
        Some((avail? >> 10, swap_total.saturating_sub(swap_free) >> 10))
    }

    pub fn line(
        &self,
        shaders: usize,
        t1: f64,
        c1: (f64, f64),
        mem0: Option<(u64, u64)>,
        mem1: Option<(u64, u64)>,
        peak_mb_val: Option<u64>,
    ) -> String {
        let pts: Vec<(&str, (f64, f64, f64))> = Self::PHASES
            .iter()
            .filter_map(|&p| self.at.get(p).map(|&v| (p, v)))
            .collect();
        let mut parts: Vec<String> = Vec::new();
        let first = pts.first().map(|(_, v)| v.0).unwrap_or(t1);
        parts.push(format!("setup {:.1} s", first - self.t0));
        for (i, &(name, v)) in pts.iter().enumerate() {
            if name == "done" {
                break;
            }
            let end = pts
                .get(i + 1)
                .map(|(_, ev)| *ev)
                .unwrap_or((t1, c1.0, c1.1));
            let w = end.0 - v.0;
            let c = (end.1 - v.1) + (end.2 - v.2);
            if name == "translate" {
                parts.push(format!("{name} {w:.1} s (cpu {c:.1})"));
            } else {
                parts.push(format!("{name} {w:.1} s"));
            }
        }
        if let Some(done) = self.at.get("done") {
            parts.push(format!("after {:.1} s", t1 - done.0));
        } else {
            let last_t = pts.last().map(|(_, v)| v.0).unwrap_or(self.t0);
            parts.push(format!("tail {:.1} s", t1 - last_t));
        }
        for (name, w, _, _) in &self.marks {
            parts.push(format!("{name} at {:.1} s", w - self.t0));
        }
        let n_str = if shaders == 1 {
            "1 shader".to_owned()
        } else {
            format!("{shaders} shaders")
        };
        let rate = if shaders > 0 && t1 > self.t0 {
            format!(", {:.2}/s", (shaders as f64) / (t1 - self.t0))
        } else {
            String::new()
        };
        let mut out = format!(
            "shader_layer timing: {n_str} in {:.1} s{rate} (cpu {:.1}+{:.1} s): {}",
            t1 - self.t0,
            c1.0 - self.c0.0,
            c1.1 - self.c0.1,
            parts.join(", ")
        );
        if let Some(pm) = peak_mb_val {
            out.push_str(&format!("; peak {pm} MB"));
        }
        if let (Some(m0), Some(m1)) = (mem0, mem1) {
            out.push_str(&format!(
                "; free {} to {} MB, swap {} to {} MB",
                m0.0, m1.0, m0.1, m1.1
            ));
        }
        out
    }
}

/// CLI entrypoint compatible with `dm/gfx/tools/shader_layer.py`.
pub fn run_cli(
    args: &[String],
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<i32> {
    let t0 = PhaseClock::now_wall();
    let c0 = process_cpu_times();

    let mut game_id: Option<String> = None;
    let mut root: Option<PathBuf> = None;
    let mut work_arg: Option<PathBuf> = None;
    let mut build = false;
    let mut batch: Option<usize> = None;
    let mut kept: Option<PathBuf> = None;
    let mut verify = false;
    let mut verify_batch: usize = VERIFY_BATCH;
    let mut max_bytes: u64 = 0;

    let mut i = 0usize;
    while i < args.len() {
        let flag = args[i].as_str();
        let next_val = |idx: &mut usize, name: &str| -> Result<String> {
            *idx += 1;
            args.get(*idx).cloned().ok_or_else(|| PolarError::Exit {
                code: 2,
                message: Some(format!("shader_layer: missing value for {name}")),
            })
        };
        match flag {
            "--game" => game_id = Some(next_val(&mut i, "--game")?),
            "--root" => root = Some(PathBuf::from(next_val(&mut i, "--root")?)),
            "--work" => work_arg = Some(PathBuf::from(next_val(&mut i, "--work")?)),
            "--build" => build = true,
            "--batch" => {
                let raw = next_val(&mut i, "--batch")?;
                batch = Some(raw.parse::<usize>().map_err(|_| PolarError::Exit {
                    code: 2,
                    message: Some(format!("shader_layer: invalid --batch {raw:?}")),
                })?);
            }
            "--kept" => kept = Some(PathBuf::from(next_val(&mut i, "--kept")?)),
            "--verify" => verify = true,
            "--verify-batch" => {
                let raw = next_val(&mut i, "--verify-batch")?;
                verify_batch = raw.parse::<usize>().map_err(|_| PolarError::Exit {
                    code: 2,
                    message: Some(format!("shader_layer: invalid --verify-batch {raw:?}")),
                })?;
            }
            "--max-bytes" => {
                let raw = next_val(&mut i, "--max-bytes")?;
                max_bytes = raw.parse::<u64>().map_err(|_| PolarError::Exit {
                    code: 2,
                    message: Some(format!("shader_layer: invalid --max-bytes {raw:?}")),
                })?;
            }
            other => {
                return Err(PolarError::Exit {
                    code: 2,
                    message: Some(format!("shader_layer: unknown argument {other:?}")),
                });
            }
        }
        i += 1;
    }

    let (Some(gid), Some(root_p)) = (game_id, root) else {
        return Err(PolarError::Exit {
            code: 2,
            message: Some("shader_layer: --game and --root are required".to_owned()),
        });
    };

    let mut base_env = env.clone();
    if base_env.get("DM_GAME").is_none() {
        base_env.set("DM_GAME", &gid);
    }
    let repo_games = game::default_games_dir();
    let g = game::load(Some(&gid), &base_env, &repo_games)?;
    let gfx_dir = chain::default_gfx_dir();
    let version = chain_version(&gfx_dir).unwrap_or_default();

    if max_bytes > 0 {
        let used = layer_bytes(&root_p, Some(&version));
        if used > max_bytes {
            log.emit_red(&format!(
                "shader_layer: the layer folder holds {} MB, past its quota of {} MB: nothing is built",
                used >> 20,
                max_bytes >> 20
            ))?;
            return Ok(3);
        }
    }

    let (mut reqs, bad, mut pairs) = read_requests(&root_p.join("req"), &g, None, GRACE_S)?;
    for b in &bad {
        eprintln!("[RED] shader_layer: {b}");
    }
    if reqs.is_empty() {
        log.emit_line("shader_layer: no requests")?;
        return Ok(if !bad.is_empty() { 2 } else { 0 });
    }

    let built = read_built(&root_p, Some(&version));
    let mut kept_lib: Option<PathBuf> = None;
    if let Some(ref kept_dir) = kept {
        let kl = kept_dir.join("dmsh_vk.lib");
        let covered = kept_keys(&kl);
        let reqs_set: BTreeSet<String> = reqs.iter().map(|r| r.key.clone()).collect();
        let (misses, verify_set) = split_requests(&reqs_set, &pairs, &covered, &built);
        if verify {
            if verify_set.is_empty() {
                log.emit_line("shader_layer: nothing to verify")?;
                return Ok(0);
            }
            reqs.retain(|r| {
                verify_set.contains(&r.key) || built.get(&r.key).is_some_and(|(st, _)| st == "ok")
            });
            batch = Some(verify_batch);
        } else {
            reqs.retain(|r| misses.contains(&r.key));
        }
        let kept_set: HashSet<&str> = reqs.iter().map(|r| r.key.as_str()).collect();
        pairs.retain(|(v, p)| kept_set.contains(v.as_str()) && kept_set.contains(p.as_str()));
        if reqs.is_empty() {
            log.emit_line("shader_layer: no requests")?;
            return Ok(0);
        }
        kept_lib = Some(kl);
    }

    let reqs_order: Vec<String> = reqs.iter().map(|r| r.key.clone()).collect();
    let keys = pick(&reqs_order, &pairs, &built, &version, batch);
    let todo_count = keys
        .iter()
        .filter(|k| built.get(*k).is_none_or(|(st, _)| st != "ok"))
        .count();
    if todo_count == 0 {
        log.emit_line(&format!(
            "shader_layer: {} requests, every one settled",
            reqs.len()
        ))?;
        return Ok(0);
    }

    let run_key_set: HashSet<String> = keys.iter().cloned().collect();
    let run_reqs: Vec<LayerRequest> = reqs
        .iter()
        .filter(|r| run_key_set.contains(&r.key))
        .cloned()
        .collect();
    let run_pairs: Vec<(String, String)> = pairs
        .iter()
        .filter(|(v, p)| run_key_set.contains(v) && run_key_set.contains(p))
        .cloned()
        .collect();

    let work =
        work_arg.unwrap_or_else(|| std::env::temp_dir().join(format!("shader_layer_{}", g.id)));
    let (pkg, profs) = make_inputs(&g, &run_reqs, &run_pairs, &work)?;
    let not_built_yet = reqs
        .len()
        .saturating_sub(run_reqs.len().saturating_sub(todo_count));
    log.emit_line(&format!(
        "shader_layer: {} shaders ({todo_count} new of the {not_built_yet} not built yet, in the order asked), {} pairs, package {}",
        run_reqs.len(),
        run_pairs.len(),
        pkg.display()
    ))?;
    if !build {
        return Ok(0);
    }

    let layer_game = Game::from_dir(profs.join(&g.id))?;
    let game_in = chain::game_inputs(&g)?;
    let layer_in = chain::game_inputs(&layer_game)?;
    let partners = vs_partners(&profs.join(&g.id), &run_key_set);

    let lib_dir = root_p.join("lib");
    fs::create_dir_all(&lib_dir)
        .map_err(|e| PolarError::io(format!("creating {}", lib_dir.display()), e))?;
    let vdir = lib_dir.join(format!("v-{version}"));
    let prev_state: Option<LayerState> = fs::read_to_string(vdir.join(STATE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let (carried, removed) = carry_results(
        &vdir.join("results"),
        prev_state.as_ref(),
        &game_in,
        &layer_in,
        &partners,
    );
    if carried > 0 || removed > 0 {
        log.emit_line(&format!(
            "shader_layer: {carried} results of the last run kept for the new request tables, {removed} vertex shaders with new pairs translated again"
        ))?;
    }
    save_state(&vdir, &game_in, &layer_in, &partners)?;

    let mut build_env = base_env.clone();
    build_env.set("DM_GAME", &g.id);
    build_env.set("DM_GAMES_DIR", profs.display().to_string());
    build_env.set("DM_GAMES_FIRST", "1");
    build_env.set("DMSH_VK_KEEP", "1");
    build_env.set("DMSH_VK_DELTA_FROM", "");
    build_env.set("DMSH_VK_REQUIRE_ALL", "");
    build_env.set("DMSH_VK_RESULTS", "");
    build_env.set("DMSH_VK_RESULT_SHARDS", "0");

    let clock = Arc::new(Mutex::new(PhaseClock::new(t0, c0)));
    let mem0 = PhaseClock::meminfo();

    // Run `vk_android_build` in-process, teeing its progress lines into `clock` and `log`.
    let build_log = LogSink::in_memory();
    let build_args = vec![
        "--target".to_owned(),
        "vulkan".to_owned(),
        pkg.display().to_string(),
        lib_dir.display().to_string(),
    ];
    let rc = match crate::build::run_cli(&build_args, &build_env, &build_log, cancel) {
        Ok(c) => c,
        Err(e) if e.is_interrupted() => polar_core::EXIT_INTERRUPTED,
        Err(e) => {
            let _ = log.emit_red(&e.to_string());
            e.exit_code()
        }
    };
    if let Some(captured) = build_log.memory_contents() {
        let now = PhaseClock::now_wall();
        let cpu = process_cpu_times();
        if let Ok(mut clk) = clock.lock() {
            clk.feed(&captured, now, cpu);
        }
        for line in captured.lines() {
            let _ = log.emit_line(line);
        }
    }

    let _ = fs::remove_dir_all(&work);
    if rc == 0 {
        write_built(&root_p, &keys, &version)?;
    }
    if rc == 0 {
        if let Some(ref kl) = kept_lib {
            match crate::sample::record_verify(&root_p, &version, kl, &vdir.join("dmsh_vk.lib")) {
                Ok(line) => {
                    log.emit_line(&line)?;
                }
                Err(e) => {
                    eprintln!("shader_layer: verify not recorded: {e}");
                }
            }
        }
    }
    if let Ok(mut clk) = clock.lock() {
        let now = PhaseClock::now_wall();
        let cpu = process_cpu_times();
        clk.mark("built.tsv", now, cpu);
        let timing = clk.line(todo_count, now, cpu, mem0, PhaseClock::meminfo(), peak_mb());
        log.emit_line(&timing)?;
    }
    Ok(rc)
}
