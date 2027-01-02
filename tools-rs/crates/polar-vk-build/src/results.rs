//! Resumable shader result store supporting individual `<results>/<key>.r` files and batched
//! `DMVKSHD1` shard files (`<results>/shard_<pid>_<seq:06>.rsb`) with atomic write-sync-rename,
//! stale `.tmp` cleanup, corrupt-shard auto-removal, and lazy blob reading
//! (port of `dm/gfx/tools/vk_android_build.py` result cache + sharded extension).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use polar_core::{PolarError, Result};
use serde_json::Value;

use crate::abi::VkAbi;
use crate::delta::decompress_spirv;

pub const RESULT_MAGIC: &[u8; 8] = b"DMVKRES1";
pub const SHARD_MAGIC: &[u8; 8] = b"DMVKSHD1";
pub const SHARD_END_MAGIC: &[u8; 8] = b"ENDSHD1\0";
/// Flush an open result shard early once accumulated bytes reach 16 MiB (8 GB RAM safety).
pub const SHARD_FLUSH_BYTES: usize = 16 << 20;

/// Location of a stored `DMVKRES1` result record on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultLoc {
    Single(PathBuf),
    Shard {
        path: PathBuf,
        offset: u64,
        len: u32,
    },
}

impl ResultLoc {
    pub fn path(&self) -> &Path {
        match self {
            Self::Single(p) | Self::Shard { path: p, .. } => p,
        }
    }
}

/// Maps shader keys to their latest valid `<key>.r` or `shard_*.rsb` record location.
#[derive(Debug, Clone, Default)]
pub struct ResultIndex {
    locs: HashMap<String, ResultLoc>,
}

impl ResultIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, key: &str) -> Option<&ResultLoc> {
        self.locs.get(key)
    }

    pub fn insert(&mut self, key: String, loc: ResultLoc) {
        self.locs.insert(key, loc);
    }

    pub fn insert_single(&mut self, key: String, path: PathBuf) {
        self.locs.insert(key, ResultLoc::Single(path));
    }

    pub fn insert_shard(&mut self, key: String, path: PathBuf, offset: u64, len: u32) {
        self.locs
            .insert(key, ResultLoc::Shard { path, offset, len });
    }

    pub fn remove(&mut self, key: &str) -> Option<ResultLoc> {
        self.locs.remove(key)
    }

    /// Remove every key pointing into `bad_path`, returning those keys so callers can reschedule them.
    pub fn remove_by_path(&mut self, bad_path: &Path) -> Vec<String> {
        let mut gone = Vec::new();
        self.locs.retain(|k, loc| {
            if loc.path() == bad_path {
                gone.push(k.clone());
                false
            } else {
                true
            }
        });
        gone.sort();
        gone
    }

    pub fn loc_or_single(&self, res_dir: &Path, key: &str) -> ResultLoc {
        self.locs
            .get(key)
            .cloned()
            .unwrap_or_else(|| ResultLoc::Single(result_path(res_dir, key)))
    }
}

/// Startup scan summary across both legacy `*.r` files and `*.rsb` shards.
#[derive(Debug, Default)]
pub struct ScanResults {
    pub heads: HashMap<String, ResultHead>,
    pub index: ResultIndex,
    pub cut_keys: Vec<String>,
    pub corrupt_shards: usize,
}

/// Shared monotonic shard sequence generator for concurrent batch writers.
#[derive(Debug, Default)]
pub struct ShardSeq(AtomicU64);

impl ShardSeq {
    pub fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    pub fn starting_at(start: u64) -> Self {
        Self(AtomicU64::new(start))
    }

    pub fn next(&self) -> u64 {
        self.0.fetch_add(1, Ordering::Relaxed)
    }
}

/// Parse `<seq>` from `shard_<pid>_<seq>.rsb` or `shard_<pid>_<seq>.rsb.tmp` for `pid`.
fn parse_shard_seq_for_pid(name: &str, pid: u32) -> Option<u64> {
    let prefix = format!("shard_{pid}_");
    let rest = name.strip_prefix(&prefix)?;
    let seq_s = rest
        .strip_suffix(".rsb.tmp")
        .or_else(|| rest.strip_suffix(".rsb"))?;
    if seq_s.is_empty() || !seq_s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    seq_s.parse::<u64>().ok()
}

/// Return the first unused shard sequence number for `pid` in `res_dir` so resuming inside
/// the same `:pack` process PID never overwrites pre-pause `shard_<pid>_<seq>.rsb` files.
pub fn next_shard_seq(res_dir: &Path, pid: u32) -> u64 {
    let Ok(entries) = fs::read_dir(res_dir) else {
        return 0;
    };
    let mut max_seq: Option<u64> = None;
    for ent in entries.flatten() {
        let name = ent.file_name();
        let name_s = name.to_string_lossy();
        if let Some(seq) = parse_shard_seq_for_pid(&name_s, pid) {
            max_seq = Some(max_seq.map_or(seq, |m| m.max(seq)));
        }
    }
    max_seq.map_or(0, |m| m.saturating_add(1))
}

/// Parsed JSON header of a `<key>.r` result file.
#[derive(Debug, Clone)]
pub struct ResultHead {
    pub vk: String,
    pub inputs: String,
    pub raw: bool,
    pub val: String,
    pub key: String,
    pub stage: String,
    pub st: String,
    pub err: String,
    pub ps_inputs: Option<Vec<u32>>,
    pub reused: Option<String>,
    pub refl: Option<Value>,
    /// `[variant, decompressed_size, stored_len, codec]`
    pub modules: Vec<(u8, u32, u32, u8)>,
    /// Optional precomputed 16-hex `vk_android_delta::entry_hash` for fast `check_lib`.
    pub entry_hash: Option<String>,
}

/// Lazy reference to compressed module bytes sitting inside `<RES>/<key>.r`.
#[derive(Debug, Clone)]
pub enum StoredPayload {
    FileSlice { path: PathBuf, off: u64, len: usize },
    Bytes(Vec<u8>),
}

impl StoredPayload {
    pub fn len(&self) -> usize {
        match self {
            Self::FileSlice { len, .. } => *len,
            Self::Bytes(b) => b.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn read_bytes(&self) -> Result<Vec<u8>> {
        match self {
            Self::Bytes(b) => Ok(b.clone()),
            Self::FileSlice { path, off, len } => {
                let mut f = File::open(path)
                    .map_err(|e| PolarError::io(format!("opening {}", path.display()), e))?;
                read_slice_from_file(&mut f, path, *off, *len)
            }
        }
    }

    /// Read payload bytes using an already-open file handle (`pread` on Unix) so callers with
    /// a bounded FD cache avoid repeated `open`/`close` calls across shards.
    pub fn read_bytes_from(&self, file: &mut File) -> Result<Vec<u8>> {
        match self {
            Self::Bytes(b) => Ok(b.clone()),
            Self::FileSlice { path, off, len } => read_slice_from_file(file, path, *off, *len),
        }
    }
}

fn read_slice_from_file(file: &mut File, path: &Path, off: u64, len: usize) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; len];
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(&mut buf, off).map_err(|_| {
            PolarError::InvalidInput(format!(
                "{} changed while the library was written: run again",
                path.display()
            ))
        })?;
    }
    #[cfg(not(unix))]
    {
        file.seek(SeekFrom::Start(off))
            .map_err(|e| PolarError::io(format!("seeking {}", path.display()), e))?;
        file.read_exact(&mut buf).map_err(|_| {
            PolarError::InvalidInput(format!(
                "{} changed while the library was written: run again",
                path.display()
            ))
        })?;
    }
    Ok(buf)
}

/// One module record returned by `read_result`.
#[derive(Debug, Clone)]
pub struct ReadModule {
    pub variant: u8,
    pub size: u32,
    pub stored: StoredPayload,
    pub codec: u8,
    pub loose_spv: Option<Vec<u8>>,
}

/// One shader result read back from `<RES>/<key>.r`.
#[derive(Debug, Clone)]
pub struct ShaderResult {
    pub key: String,
    pub st: String,
    pub err: String,
    pub refl: Option<Value>,
    pub refl_raw: Option<String>,
    pub modules: Vec<ReadModule>,
    pub entry_hash: Option<String>,
}

#[derive(Debug)]
pub enum ReadResultError {
    Cut(PathBuf),
    Other(PolarError),
}

pub fn result_path(res_dir: &Path, key: &str) -> PathBuf {
    res_dir.join(format!("{key}.r"))
}

fn parse_head_value(v: &Value) -> Option<ResultHead> {
    let obj = v.as_object()?;
    let vk = obj.get("vk")?.as_str()?.to_owned();
    let inputs = obj.get("inputs")?.as_str()?.to_owned();
    let raw = obj.get("raw")?.as_bool()?;
    let val = obj.get("val")?.as_str()?.to_owned();
    let key = obj.get("key")?.as_str()?.to_owned();
    let stage = obj.get("stage")?.as_str()?.to_owned();
    let st = obj.get("st")?.as_str()?.to_owned();
    let err = obj.get("err")?.as_str()?.to_owned();
    let ps_inputs = match obj.get("ps_inputs") {
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for x in arr {
                out.push(u32::try_from(x.as_u64()?).ok()?);
            }
            Some(out)
        }
        Some(Value::Null) | None => None,
        _ => return None,
    };
    let reused = obj.get("reused").and_then(Value::as_str).map(str::to_owned);
    let refl = match obj.get("refl") {
        Some(Value::Null) | None => None,
        Some(other) => Some(other.clone()),
    };
    let mods_arr = obj.get("modules")?.as_array()?;
    let mut modules = Vec::with_capacity(mods_arr.len());
    for item in mods_arr {
        let a = item.as_array()?;
        if a.len() < 4 {
            return None;
        }
        let variant = u8::try_from(a[0].as_u64()?).ok()?;
        let size = u32::try_from(a[1].as_u64()?).ok()?;
        let stored_len = u32::try_from(a[2].as_u64()?).ok()?;
        let codec = u8::try_from(a[3].as_u64()?).ok()?;
        modules.push((variant, size, stored_len, codec));
    }
    let entry_hash = obj
        .get("entry_hash")
        .and_then(Value::as_str)
        .filter(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned);
    Some(ResultHead {
        vk,
        inputs,
        raw,
        val,
        key,
        stage,
        st,
        err,
        ps_inputs,
        reused,
        refl,
        modules,
        entry_hash,
    })
}

/// Inspect `<RES>/<key>.r` (`vk_android_build.py::result_file`).
///
/// Returns `(Some(head), false)` when valid for this build's stamp; `(None, true)` when the
/// file is cut short or longer than its header claims; `(None, false)` when missing,
/// unreadable, non-result, or stale (another build stamp).
pub fn result_file(
    path: &Path,
    expected_tools: &str,
    expected_inputs: &str,
    expected_raw: bool,
    expected_val: &str,
) -> (Option<ResultHead>, bool) {
    let fname_stem = path
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_suffix(".r"))
        .unwrap_or("");
    let Ok(mut f) = File::open(path) else {
        return (None, false);
    };
    let Ok(meta) = f.metadata() else {
        return (None, false);
    };
    read_head_slice(
        &mut f,
        0,
        meta.len(),
        Some(fname_stem),
        expected_tools,
        expected_inputs,
        expected_raw,
        expected_val,
    )
}

/// Inspect a `DMVKRES1` head at either a legacy `<key>.r` file or inside a `DMVKSHD1` shard.
pub fn result_head_at(
    loc: &ResultLoc,
    expected_tools: &str,
    expected_inputs: &str,
    expected_raw: bool,
    expected_val: &str,
) -> (Option<ResultHead>, bool) {
    match loc {
        ResultLoc::Single(p) => result_file(
            p,
            expected_tools,
            expected_inputs,
            expected_raw,
            expected_val,
        ),
        ResultLoc::Shard { path, offset, len } => {
            let Ok(mut f) = File::open(path) else {
                return (None, false);
            };
            let Ok(meta) = f.metadata() else {
                return (None, false);
            };
            let end = offset.saturating_add(u64::from(*len));
            if end > meta.len() {
                return (None, true);
            }
            read_head_slice(
                &mut f,
                *offset,
                u64::from(*len),
                None,
                expected_tools,
                expected_inputs,
                expected_raw,
                expected_val,
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn read_head_slice(
    f: &mut File,
    base: u64,
    size: u64,
    expected_key: Option<&str>,
    expected_tools: &str,
    expected_inputs: &str,
    expected_raw: bool,
    expected_val: &str,
) -> (Option<ResultHead>, bool) {
    if size < 12 {
        return (None, false);
    }
    if base > 0 && f.seek(SeekFrom::Start(base)).is_err() {
        return (None, true);
    }
    let mut header = [0u8; 12];
    if f.read_exact(&mut header).is_err() || &header[..8] != RESULT_MAGIC {
        return (None, false);
    }
    let n = u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as usize;
    if (12u64).saturating_add(n as u64) > size {
        return (None, true);
    }
    let mut j = vec![0u8; n];
    if f.read_exact(&mut j).is_err() {
        return (None, true);
    }
    let Ok(val) = serde_json::from_slice::<Value>(&j) else {
        return (None, false);
    };
    let Some(head) = parse_head_value(&val) else {
        return (None, false);
    };
    let mod_bytes: u64 = head.modules.iter().map(|m| u64::from(m.2)).sum();
    if 12u64.saturating_add(n as u64).saturating_add(mod_bytes) != size {
        return (None, true);
    }
    let key_ok = expected_key.is_none_or(|want| head.key == want);
    let matches = key_ok
        && head.vk == expected_tools
        && head.inputs == expected_inputs
        && head.raw == expected_raw
        && head.val == expected_val;
    (if matches { Some(head) } else { None }, false)
}

/// Inspect a `DMVKSHD1` shard file completely (header, every frame boundary/header, and
/// `ENDSHD1\0` trailer) without reading module payloads.
///
/// Returns `None` if the shard is truncated or structurally corrupt; otherwise returns the
/// parsed matching `ResultHead` entries with their `(offset, len)` inside the shard.
fn scan_shard_file(
    path: &Path,
    want_keys: &HashSet<&str>,
    expected_tools: &str,
    expected_inputs: &str,
    expected_raw: bool,
    expected_val: &str,
) -> Option<Vec<(ResultHead, u64, u32)>> {
    let mut f = File::open(path).ok()?;
    let size = f.metadata().ok()?.len();
    if size < 24 {
        return None;
    }
    let mut hdr = [0u8; 12];
    f.read_exact(&mut hdr).ok()?;
    if &hdr[..8] != SHARD_MAGIC {
        return None;
    }
    let count = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);

    let body_end = size.checked_sub(12)?;
    f.seek(SeekFrom::Start(body_end)).ok()?;
    let mut trailer = [0u8; 12];
    f.read_exact(&mut trailer).ok()?;
    if &trailer[..8] != SHARD_END_MAGIC {
        return None;
    }
    let trailer_len = u32::from_le_bytes([trailer[8], trailer[9], trailer[10], trailer[11]]);
    if trailer_len != (size & 0xFFFF_FFFF) as u32 {
        return None;
    }

    let mut pos: u64 = 12;
    let mut out = Vec::new();
    for _ in 0..count {
        if pos.saturating_add(4) > body_end {
            return None;
        }
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut lb = [0u8; 4];
        f.read_exact(&mut lb).ok()?;
        let frame_len = u32::from_le_bytes(lb);
        if frame_len < 12 {
            return None;
        }
        let frame_off = pos + 4;
        let frame_end = frame_off.checked_add(u64::from(frame_len))?;
        if frame_end > body_end {
            return None;
        }

        let mut rhdr = [0u8; 12];
        f.read_exact(&mut rhdr).ok()?;
        if &rhdr[..8] != RESULT_MAGIC {
            return None;
        }
        let jlen = u32::from_le_bytes([rhdr[8], rhdr[9], rhdr[10], rhdr[11]]) as usize;
        if (12u64).saturating_add(jlen as u64) > u64::from(frame_len) {
            return None;
        }
        let mut j = vec![0u8; jlen];
        f.read_exact(&mut j).ok()?;
        let val: Value = serde_json::from_slice(&j).ok()?;
        let head = parse_head_value(&val)?;
        let mod_bytes: u64 = head.modules.iter().map(|m| u64::from(m.2)).sum();
        if 12u64.saturating_add(jlen as u64).saturating_add(mod_bytes) != u64::from(frame_len) {
            return None;
        }
        if want_keys.contains(head.key.as_str())
            && head.vk == expected_tools
            && head.inputs == expected_inputs
            && head.raw == expected_raw
            && head.val == expected_val
        {
            out.push((head, frame_off, frame_len));
        }
        pos = frame_end;
    }
    if pos != body_end {
        return None;
    }
    Some(out)
}

/// Scan `res_dir` once for both `*.rsb` shards and legacy `*.r` files matching `keys`.
///
/// Corrupt or truncated `*.rsb` shards are removed immediately so their keys are cleanly
/// scheduled for re-translation without failing cut-retry cleanup.
pub fn scan_results(
    res_dir: &Path,
    keys: &[String],
    expected_tools: &str,
    expected_inputs: &str,
    expected_raw: bool,
    expected_val: &str,
) -> ScanResults {
    let want: HashSet<&str> = keys.iter().map(String::as_str).collect();
    let mut best: HashMap<String, (Option<SystemTime>, ResultHead, ResultLoc)> = HashMap::new();
    let mut cut_keys = Vec::new();
    let mut corrupt_shards = 0usize;

    let Ok(entries) = fs::read_dir(res_dir) else {
        return ScanResults::default();
    };
    let mut shard_paths = Vec::new();
    let mut single_paths = Vec::new();
    for ent in entries.flatten() {
        let name = ent.file_name();
        let name_s = name.to_string_lossy();
        if name_s.ends_with(".rsb") {
            shard_paths.push(ent.path());
        } else if let Some(stem) = name_s.strip_suffix(".r") {
            if want.contains(stem) {
                single_paths.push((stem.to_owned(), ent.path()));
            }
        }
    }
    shard_paths.sort();
    single_paths.sort_by(|a, b| a.0.cmp(&b.0));

    let insert_if_newer =
        |best: &mut HashMap<String, (Option<SystemTime>, ResultHead, ResultLoc)>,
         key: String,
         mtime: Option<SystemTime>,
         head: ResultHead,
         loc: ResultLoc| {
            let replace = match best.get(&key) {
                None => true,
                Some((old_mt, _, _)) => match (mtime, *old_mt) {
                    (Some(n), Some(o)) => n >= o,
                    (Some(_), None) => true,
                    _ => false,
                },
            };
            if replace {
                best.insert(key, (mtime, head, loc));
            }
        };

    for sp in shard_paths {
        let mtime = fs::metadata(&sp).and_then(|m| m.modified()).ok();
        match scan_shard_file(
            &sp,
            &want,
            expected_tools,
            expected_inputs,
            expected_raw,
            expected_val,
        ) {
            Some(items) => {
                for (head, off, len) in items {
                    let k = head.key.clone();
                    insert_if_newer(
                        &mut best,
                        k,
                        mtime,
                        head,
                        ResultLoc::Shard {
                            path: sp.clone(),
                            offset: off,
                            len,
                        },
                    );
                }
            }
            None => {
                let _ = fs::remove_file(&sp);
                corrupt_shards += 1;
            }
        }
    }

    for (k, p) in single_paths {
        let mtime = fs::metadata(&p).and_then(|m| m.modified()).ok();
        let (h, cut) = result_file(
            &p,
            expected_tools,
            expected_inputs,
            expected_raw,
            expected_val,
        );
        if let Some(head) = h {
            insert_if_newer(&mut best, k, mtime, head, ResultLoc::Single(p));
        } else if cut {
            cut_keys.push(k);
        }
    }

    let mut heads = HashMap::with_capacity(best.len());
    let mut index = ResultIndex::new();
    for (k, (_, head, loc)) in best {
        heads.insert(k.clone(), head);
        index.insert(k, loc);
    }
    ScanResults {
        heads,
        index,
        cut_keys,
        corrupt_shards,
    }
}

/// Format a result header JSON string with exact key ordering (`"st"` before `"refl"`,
/// matching `vk_android_build.py::write_result` and `ShaderResults.java`).
#[allow(clippy::too_many_arguments)]
fn format_result_head_json(
    tools: &str,
    inputs: &str,
    raw: bool,
    val_id: &str,
    key: &str,
    stage: &str,
    st: &str,
    err: &str,
    ps_inputs: Option<&[u32]>,
    refl_json: Option<&str>,
    modules: &[(u8, u32, usize, u8)],
    reused: Option<&str>,
    entry_hash: Option<&str>,
) -> Result<String> {
    let mut out = String::with_capacity(256 + refl_json.map_or(0, str::len));
    let q = |s: &str| -> Result<String> {
        serde_json::to_string(s)
            .map_err(|e| PolarError::InvalidInput(format!("json escape error: {e}")))
    };
    out.push_str("{\"vk\":");
    out.push_str(&q(tools)?);
    out.push_str(",\"inputs\":");
    out.push_str(&q(inputs)?);
    out.push_str(",\"raw\":");
    out.push_str(if raw { "true" } else { "false" });
    out.push_str(",\"val\":");
    out.push_str(&q(val_id)?);
    out.push_str(",\"key\":");
    out.push_str(&q(key)?);
    out.push_str(",\"stage\":");
    out.push_str(&q(stage)?);
    out.push_str(",\"st\":");
    out.push_str(&q(st)?);
    out.push_str(",\"err\":");
    out.push_str(&q(err)?);
    out.push_str(",\"ps_inputs\":");
    match ps_inputs {
        None => out.push_str("null"),
        Some(ins) => {
            let mut sorted = ins.to_vec();
            sorted.sort_unstable();
            sorted.dedup();
            out.push('[');
            for (i, v) in sorted.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&v.to_string());
            }
            out.push(']');
        }
    }
    out.push_str(",\"refl\":");
    out.push_str(refl_json.unwrap_or("null"));
    out.push_str(",\"modules\":[");
    for (i, &(variant, size, stored_len, codec)) in modules.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!("[{variant},{size},{stored_len},{codec}]"));
    }
    out.push(']');
    if let Some(rv) = reused {
        out.push_str(",\"reused\":");
        out.push_str(&q(rv)?);
    }
    if let Some(eh) = entry_hash {
        out.push_str(",\"entry_hash\":");
        out.push_str(&q(eh)?);
    }
    out.push('}');
    Ok(out)
}

/// Write one shader result file (`vk_android_build.py::write_result`).
///
/// When `sync == true`, flushes + `fsync`s and atomically renames to `<RES>/<key>.r`,
/// returning `Ok(None)`. When `sync == false`, returns `Ok(Some(tmp_path))` for the caller
/// to commit with [`sync_results`].
#[allow(clippy::too_many_arguments)]
pub fn write_result(
    res_dir: &Path,
    tools: &str,
    inputs: &str,
    raw: bool,
    val_id: &str,
    key: &str,
    stage: &str,
    st: &str,
    err: &str,
    refl_json: Option<&str>,
    reused: Option<&str>,
    modules: &[(u8, u32, &[u8], u8)],
    ps_inputs: Option<&[u32]>,
    sync: bool,
) -> Result<Option<PathBuf>> {
    write_result_with_hash(
        res_dir, tools, inputs, raw, val_id, key, stage, st, err, refl_json, reused, modules,
        ps_inputs, None, sync,
    )
}

/// Encode one complete `DMVKRES1` result record into memory (shared by `<key>.r` and
/// `DMVKSHD1` shard writers so the wire format is never duplicated).
#[allow(clippy::too_many_arguments)]
pub fn encode_result_record(
    tools: &str,
    inputs: &str,
    raw: bool,
    val_id: &str,
    key: &str,
    stage: &str,
    st: &str,
    err: &str,
    refl_json: Option<&str>,
    reused: Option<&str>,
    modules: &[(u8, u32, &[u8], u8)],
    ps_inputs: Option<&[u32]>,
    entry_hash: Option<&str>,
) -> Result<Vec<u8>> {
    let mod_meta: Vec<(u8, u32, usize, u8)> = modules
        .iter()
        .map(|&(v, sz, b, c)| (v, sz, b.len(), c))
        .collect();
    let json_text = format_result_head_json(
        tools, inputs, raw, val_id, key, stage, st, err, ps_inputs, refl_json, &mod_meta, reused,
        entry_hash,
    )?;
    let jbytes = json_text.as_bytes();
    let mod_total: usize = modules.iter().map(|m| m.2.len()).sum();
    let mut buf = Vec::with_capacity(12 + jbytes.len() + mod_total);
    buf.extend_from_slice(RESULT_MAGIC);
    buf.extend_from_slice(&(jbytes.len() as u32).to_le_bytes());
    buf.extend_from_slice(jbytes);
    for &(_, _, stored, _) in modules {
        buf.extend_from_slice(stored);
    }
    Ok(buf)
}

/// Write one shader result file with an optional precomputed 16-hex `entry_hash` stored at
/// the end of the JSON header (invisible to `ShaderResults.java` and Python `read_result`).
#[allow(clippy::too_many_arguments)]
pub fn write_result_with_hash(
    res_dir: &Path,
    tools: &str,
    inputs: &str,
    raw: bool,
    val_id: &str,
    key: &str,
    stage: &str,
    st: &str,
    err: &str,
    refl_json: Option<&str>,
    reused: Option<&str>,
    modules: &[(u8, u32, &[u8], u8)],
    ps_inputs: Option<&[u32]>,
    entry_hash: Option<&str>,
    sync: bool,
) -> Result<Option<PathBuf>> {
    let record = encode_result_record(
        tools, inputs, raw, val_id, key, stage, st, err, refl_json, reused, modules, ps_inputs,
        entry_hash,
    )?;
    let final_path = result_path(res_dir, key);
    let tmp_path = res_dir.join(format!("{key}.r.{}.tmp", std::process::id()));
    let mut f = File::create(&tmp_path)
        .map_err(|e| PolarError::io(format!("creating {}", tmp_path.display()), e))?;
    f.write_all(&record)
        .map_err(|e| PolarError::io(format!("writing {}", tmp_path.display()), e))?;
    if !sync {
        f.flush()
            .map_err(|e| PolarError::io(format!("flushing {}", tmp_path.display()), e))?;
        return Ok(Some(tmp_path));
    }
    f.flush()
        .and_then(|()| f.sync_all())
        .map_err(|e| PolarError::io(format!("fsync {}", tmp_path.display()), e))?;
    drop(f);
    fs::rename(&tmp_path, &final_path)
        .map_err(|e| PolarError::io(format!("renaming {}", final_path.display()), e))?;
    Ok(None)
}

struct OpenShard {
    tmp_path: PathBuf,
    final_path: PathBuf,
    writer: BufWriter<File>,
    offset: u64,
    pending: Vec<(String, u64, u32)>,
}

/// Streams successful `DMVKRES1` records into `shard_<pid>_<seq:06>.rsb.tmp`, committing with
/// one `sync_data()` + atomic `rename()` when reaching `max_entries`, `max_bytes`, or `flush()`.
pub struct ShardWriter<'a> {
    res_dir: &'a Path,
    seq: &'a ShardSeq,
    max_entries: usize,
    max_bytes: usize,
    cur: Option<OpenShard>,
}

impl<'a> ShardWriter<'a> {
    pub fn new(res_dir: &'a Path, seq: &'a ShardSeq, max_entries: usize, max_bytes: usize) -> Self {
        Self {
            res_dir,
            seq,
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
            cur: None,
        }
    }

    fn ensure_open(&mut self) -> Result<&mut OpenShard> {
        if self.cur.is_none() {
            let pid = std::process::id();
            let (tmp_path, final_path, f) = loop {
                let id = self.seq.next();
                let name = format!("shard_{pid}_{id:06}.rsb");
                let final_path = self.res_dir.join(&name);
                let tmp_path = self.res_dir.join(format!("{name}.tmp"));
                // Never clobber an existing finalized shard (e.g. same-PID resume or PID reuse).
                if final_path.exists() {
                    continue;
                }
                match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp_path)
                {
                    Ok(f) => break (tmp_path, final_path, f),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => {
                        return Err(PolarError::io(
                            format!("creating {}", tmp_path.display()),
                            e,
                        ));
                    }
                }
            };
            let mut writer = BufWriter::with_capacity(256 * 1024, f);
            writer
                .write_all(SHARD_MAGIC)
                .and_then(|()| writer.write_all(&0u32.to_le_bytes()))
                .map_err(|e| PolarError::io(format!("writing {}", tmp_path.display()), e))?;
            self.cur = Some(OpenShard {
                tmp_path,
                final_path,
                writer,
                offset: 12,
                pending: Vec::new(),
            });
        }
        self.cur
            .as_mut()
            .ok_or_else(|| PolarError::InvalidInput("internal error: shard missing".to_owned()))
    }

    /// Append one `DMVKRES1` record; returns committed `(key, ResultLoc)` entries if the shard
    /// flushed automatically due to `max_entries` or `max_bytes`.
    pub fn push(&mut self, key: String, record: &[u8]) -> Result<Vec<(String, ResultLoc)>> {
        let rec_len = u32::try_from(record.len()).map_err(|_| {
            PolarError::InvalidInput(format!("{key}: result record exceeds 4 GiB shard limit"))
        })?;
        let max_entries = self.max_entries;
        let max_bytes = self.max_bytes as u64;
        let should_flush = {
            let sh = self.ensure_open()?;
            let frame_off = sh.offset + 4;
            sh.writer
                .write_all(&rec_len.to_le_bytes())
                .and_then(|()| sh.writer.write_all(record))
                .map_err(|e| PolarError::io(format!("writing {}", sh.tmp_path.display()), e))?;
            sh.offset = frame_off + u64::from(rec_len);
            sh.pending.push((key, frame_off, rec_len));
            sh.pending.len() >= max_entries || sh.offset >= max_bytes
        };
        if should_flush {
            return self.flush();
        }
        Ok(Vec::new())
    }

    /// Finalize and atomically commit the active shard file, if any.
    pub fn flush(&mut self) -> Result<Vec<(String, ResultLoc)>> {
        let Some(mut sh) = self.cur.take() else {
            return Ok(Vec::new());
        };
        if sh.pending.is_empty() {
            drop(sh.writer);
            let _ = fs::remove_file(&sh.tmp_path);
            return Ok(Vec::new());
        }
        let count = sh.pending.len() as u32;
        let total_len = sh.offset + 12;
        let commit_res: Result<()> = (|| {
            sh.writer
                .write_all(SHARD_END_MAGIC)
                .and_then(|()| sh.writer.write_all(&((total_len as u32).to_le_bytes())))
                .and_then(|()| sh.writer.flush())
                .map_err(|e| PolarError::io(format!("writing {}", sh.tmp_path.display()), e))?;
            let mut file = sh.writer.into_inner().map_err(|e| {
                PolarError::io(
                    format!("flushing {}", sh.tmp_path.display()),
                    e.into_error(),
                )
            })?;
            file.seek(SeekFrom::Start(8))
                .and_then(|_| file.write_all(&count.to_le_bytes()))
                .and_then(|()| file.flush())
                .and_then(|()| file.sync_data())
                .map_err(|e| PolarError::io(format!("fdatasync {}", sh.tmp_path.display()), e))?;
            drop(file);
            fs::rename(&sh.tmp_path, &sh.final_path)
                .map_err(|e| PolarError::io(format!("renaming {}", sh.final_path.display()), e))?;
            Ok(())
        })();
        if let Err(e) = commit_res {
            let _ = fs::remove_file(&sh.tmp_path);
            return Err(e);
        }
        let committed = sh
            .pending
            .into_iter()
            .map(|(k, offset, len)| {
                (
                    k,
                    ResultLoc::Shard {
                        path: sh.final_path.clone(),
                        offset,
                        len,
                    },
                )
            })
            .collect();
        Ok(committed)
    }
}

impl Drop for ShardWriter<'_> {
    fn drop(&mut self) {
        if let Some(sh) = self.cur.take() {
            drop(sh.writer);
            let _ = fs::remove_file(&sh.tmp_path);
        }
    }
}

/// Commit a batch of temporary result files (`vk_android_build.py::sync_results`):
/// one `libc::sync()` on Unix (or per-file `sync_all()` otherwise), then atomic `rename`.
pub fn sync_results(res_dir: &Path, done: &[(PathBuf, String)]) -> Result<()> {
    if done.is_empty() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        // SAFETY: `libc::sync` takes no arguments and flushes kernel buffers to storage.
        unsafe { libc::sync() };
    }
    #[cfg(not(unix))]
    {
        for (tmp, _) in done {
            let f = OpenOptions::new()
                .read(true)
                .write(true)
                .open(tmp)
                .map_err(|e| PolarError::io(format!("opening {}", tmp.display()), e))?;
            f.sync_all()
                .map_err(|e| PolarError::io(format!("fsync {}", tmp.display()), e))?;
        }
    }
    for (tmp, k) in done {
        let dst = result_path(res_dir, k);
        fs::rename(tmp, &dst)
            .map_err(|e| PolarError::io(format!("renaming {}", dst.display()), e))?;
    }
    Ok(())
}

/// Commit a batch of temporary result files.
/// On Android (`UFS`/`F2FS`), calls `sync_data()` per temp file before atomic rename to avoid
/// stalling unrelated dirty buffers with a global kernel `sync()`.
/// On non-Android hosts (e.g. Linux desktop HDDs), delegates to [`sync_results`] (one
/// `libc::sync()` per batch) to avoid hundreds of per-file disk seek barriers.
pub fn sync_batch_results(res_dir: &Path, done: &[(PathBuf, String)]) -> Result<()> {
    #[cfg(target_os = "android")]
    {
        if done.is_empty() {
            return Ok(());
        }
        for (tmp, k) in done {
            let f = OpenOptions::new()
                .read(true)
                .open(tmp)
                .map_err(|e| PolarError::io(format!("opening {}", tmp.display()), e))?;
            f.sync_data()
                .map_err(|e| PolarError::io(format!("fdatasync {}", tmp.display()), e))?;
            drop(f);
            let dst = result_path(res_dir, k);
            fs::rename(tmp, &dst)
                .map_err(|e| PolarError::io(format!("renaming {}", dst.display()), e))?;
        }
        Ok(())
    }
    #[cfg(not(target_os = "android"))]
    {
        sync_results(res_dir, done)
    }
}

/// Read `<RES>/<key>.r` back (`vk_android_build.py::read_result`).
///
/// Raises `ReadResultError::Cut` if the file was truncated after the startup check.
pub fn read_result(
    res_dir: &Path,
    key: &str,
    loose: bool,
    vk: &VkAbi,
) -> std::result::Result<ShaderResult, ReadResultError> {
    read_result_at(
        &ResultLoc::Single(result_path(res_dir, key)),
        key,
        loose,
        vk,
    )
}

/// Read one `DMVKRES1` result from either a `<key>.r` file or a slice inside a `DMVKSHD1` shard.
///
/// Raises `ReadResultError::Cut` if the record or backing file was truncated.
pub fn read_result_at(
    loc: &ResultLoc,
    key: &str,
    loose: bool,
    vk: &VkAbi,
) -> std::result::Result<ShaderResult, ReadResultError> {
    let p = loc.path().to_path_buf();
    let mut f = File::open(&p).map_err(|e| {
        ReadResultError::Other(PolarError::io(format!("opening {}", p.display()), e))
    })?;
    let file_len = f
        .metadata()
        .map_err(|e| ReadResultError::Other(PolarError::io(format!("stating {}", p.display()), e)))?
        .len();
    let (base, end) = match loc {
        ResultLoc::Single(_) => (0u64, file_len),
        ResultLoc::Shard { offset, len, .. } => {
            let e = offset.saturating_add(u64::from(*len));
            if e > file_len {
                return Err(ReadResultError::Cut(p));
            }
            (*offset, e)
        }
    };
    if end.saturating_sub(base) < 12 {
        return Err(ReadResultError::Cut(p));
    }
    if base > 0 {
        f.seek(SeekFrom::Start(base)).map_err(|e| {
            ReadResultError::Other(PolarError::io(format!("seeking {}", p.display()), e))
        })?;
    }
    let mut d = [0u8; 12];
    if f.read_exact(&mut d).is_err() || &d[..8] != RESULT_MAGIC {
        return Err(ReadResultError::Cut(p));
    }
    let n = u32::from_le_bytes([d[8], d[9], d[10], d[11]]) as usize;
    if base.saturating_add(12u64).saturating_add(n as u64) > end {
        return Err(ReadResultError::Cut(p));
    }
    let mut j = vec![0u8; n];
    if f.read_exact(&mut j).is_err() {
        return Err(ReadResultError::Cut(p));
    }
    let val: Value = serde_json::from_slice(&j).map_err(|e| {
        ReadResultError::Other(PolarError::InvalidInput(format!(
            "{}: invalid JSON head: {e}",
            p.display()
        )))
    })?;
    let head = parse_head_value(&val).ok_or_else(|| {
        ReadResultError::Other(PolarError::InvalidInput(format!(
            "{}: missing fields in JSON head",
            p.display()
        )))
    })?;
    let Some(refl) = head.refl else {
        return Ok(ShaderResult {
            key: key.to_owned(),
            st: head.st,
            err: head.err,
            refl: None,
            refl_raw: None,
            modules: Vec::new(),
            entry_hash: head.entry_hash,
        });
    };
    let refl_raw = extract_json_field_raw(&j, "refl");
    let mut o = base + 12u64 + n as u64;
    let mut mods = Vec::with_capacity(head.modules.len());
    for (variant, size, ln, codec) in head.modules {
        let ln_u64 = u64::from(ln);
        if o.saturating_add(ln_u64) > end {
            return Err(ReadResultError::Cut(p));
        }
        if loose {
            f.seek(SeekFrom::Start(o)).map_err(|e| {
                ReadResultError::Other(PolarError::io(format!("seeking {}", p.display()), e))
            })?;
            let mut stored = vec![0u8; ln as usize];
            f.read_exact(&mut stored)
                .map_err(|_| ReadResultError::Cut(p.clone()))?;
            let spv = decompress_spirv(&stored, codec, vk).map_err(ReadResultError::Other)?;
            mods.push(ReadModule {
                variant,
                size,
                stored: StoredPayload::Bytes(stored),
                codec,
                loose_spv: Some(spv),
            });
        } else {
            mods.push(ReadModule {
                variant,
                size,
                stored: StoredPayload::FileSlice {
                    path: p.clone(),
                    off: o,
                    len: ln as usize,
                },
                codec,
                loose_spv: None,
            });
        }
        o += ln_u64;
    }
    Ok(ShaderResult {
        key: key.to_owned(),
        st: head.st,
        err: head.err,
        refl: Some(refl),
        refl_raw,
        modules: mods,
        entry_hash: head.entry_hash,
    })
}

/// Extract the exact raw JSON slice of a top-level object field (e.g. `"refl"`) so key
/// insertion order from `<key>.r` is preserved verbatim into `index.json`.
fn extract_json_field_raw(json_bytes: &[u8], target_key: &str) -> Option<String> {
    let s = std::str::from_utf8(json_bytes).ok()?;
    let b = s.as_bytes();
    let mut i = skip_ws(b, 0);
    if *b.get(i)? != b'{' {
        return None;
    }
    i += 1;
    loop {
        i = skip_ws(b, i);
        match *b.get(i)? {
            b'}' => return None,
            b',' => {
                i += 1;
                continue;
            }
            b'"' => {
                let (k_end, key_raw) = scan_json_string(b, i)?;
                let key: String = serde_json::from_str(std::str::from_utf8(key_raw).ok()?).ok()?;
                i = skip_ws(b, k_end);
                if *b.get(i)? != b':' {
                    return None;
                }
                i = skip_ws(b, i + 1);
                let val_start = i;
                let val_end = scan_json_value(b, val_start)?;
                if key == target_key {
                    return Some(s[val_start..val_end].to_owned());
                }
                i = val_end;
            }
            _ => return None,
        }
    }
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn scan_json_string(b: &[u8], start: usize) -> Option<(usize, &[u8])> {
    if *b.get(start)? != b'"' {
        return None;
    }
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return Some((i + 1, &b[start..i + 1])),
            _ => i += 1,
        }
    }
    None
}

fn scan_json_value(b: &[u8], start: usize) -> Option<usize> {
    let first = *b.get(start)?;
    match first {
        b'"' => scan_json_string(b, start).map(|(end, _)| end),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut i = start;
            while i < b.len() {
                match b[i] {
                    b'"' => i = scan_json_string(b, i)?.0,
                    b'{' | b'[' => {
                        depth += 1;
                        i += 1;
                    }
                    b'}' | b']' => {
                        depth -= 1;
                        i += 1;
                        if depth == 0 {
                            return Some(i);
                        }
                    }
                    _ => i += 1,
                }
            }
            None
        }
        _ => {
            let mut i = start;
            while i < b.len() && !matches!(b[i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n')
            {
                i += 1;
            }
            (i > start).then_some(i)
        }
    }
}

/// Return `true` if a temporary result file (`<key>.r.<pid>.tmp` or `shard_<pid>_<seq>.rsb.tmp`)
/// belongs to no live process (`vk_android_build.py::_tmp_owner_gone`).
pub fn tmp_owner_gone(name: &str) -> bool {
    let pid_i64 = if let Some(rest) = name
        .strip_prefix("shard_")
        .and_then(|s| s.strip_suffix(".rsb.tmp"))
    {
        let Some((pid_s, _)) = rest.split_once('_') else {
            return true;
        };
        let Ok(p) = pid_s.parse::<i64>() else {
            return true;
        };
        p
    } else {
        let parts: Vec<&str> = name.rsplitn(3, '.').collect();
        if parts.len() < 3 {
            return true;
        }
        let Ok(p) = parts[1].parse::<i64>() else {
            return true;
        };
        p
    };
    if pid_i64 == i64::from(std::process::id()) {
        return true;
    }
    #[cfg(unix)]
    {
        let Ok(pid) = libc::pid_t::try_from(pid_i64) else {
            return true;
        };
        if pid <= 0 {
            return true;
        }
        // SAFETY: `kill(pid, 0)` only checks process existence without sending a signal.
        let rc = unsafe { libc::kill(pid, 0) };
        if rc == 0 {
            return false;
        }
        let err = std::io::Error::last_os_error();
        matches!(err.raw_os_error(), Some(libc::ESRCH))
    }
    #[cfg(not(unix))]
    {
        let _ = pid_i64;
        false
    }
}

/// Remove stale `.tmp` files from `res_dir` at startup (`vk_android_build.py`).
pub fn cleanup_stale_tmps(res_dir: &Path, has_want: bool) {
    let Ok(entries) = fs::read_dir(res_dir) else {
        return;
    };
    for ent in entries.flatten() {
        let name = ent.file_name();
        let name_s = name.to_string_lossy();
        if name_s.ends_with(".tmp") && (!has_want || tmp_owner_gone(&name_s)) {
            let _ = fs::remove_file(ent.path());
        }
    }
}

#[allow(dead_code)]
fn _keep_open_options_import() {
    let _ = OpenOptions::new();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain;
    use tempfile::TempDir;

    fn test_vk() -> VkAbi {
        let repo = chain::default_repo_root();
        VkAbi::load(repo.join("dm/gfx/nvn/dmsh_abi_vk.h")).expect("vk abi")
    }

    #[test]
    fn shard_roundtrip_mixed_with_single_and_failed() {
        let dir = TempDir::new().unwrap();
        let res_dir = dir.path();
        let seq = ShardSeq::new();
        let mut sw = ShardWriter::new(res_dir, &seq, 256, SHARD_FLUSH_BYTES);
        let refl = r#"{"stage":"ps","flags":0,"c1":"","bindings":[],"variants":[0]}"#;
        let payload = [0x03u8, 0x02, 0x23, 0x07].repeat(16);

        let mut keys = Vec::new();
        let mut committed = Vec::new();
        for i in 0..256u32 {
            let key = format!("{i:016x}");
            let rec = encode_result_record(
                "vk0",
                "in0",
                false,
                "fast",
                &key,
                "ps",
                "ok",
                "",
                Some(refl),
                None,
                &[(0, payload.len() as u32, &payload, 0)],
                Some(&[0, 1]),
                None,
            )
            .unwrap();
            committed.extend(sw.push(key.clone(), &rec).unwrap());
            keys.push(key);
        }
        committed.extend(sw.flush().unwrap());
        assert_eq!(committed.len(), 256);

        // Exactly one `.rsb` shard was created for all 256 ok records.
        let rsb_files: Vec<_> = fs::read_dir(res_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".rsb"))
            .collect();
        assert_eq!(rsb_files.len(), 1);

        // Add one legacy `.r` ok record and one failed `.r` record.
        let legacy_key = format!("{:016x}", 0x1000u32);
        let fail_key = format!("{:016x}", 0x2000u32);
        write_result_with_hash(
            res_dir,
            "vk0",
            "in0",
            false,
            "fast",
            &legacy_key,
            "vs",
            "ok",
            "",
            Some(refl),
            None,
            &[(0, payload.len() as u32, &payload, 0)],
            None,
            None,
            true,
        )
        .unwrap();
        write_result_with_hash(
            res_dir,
            "vk0",
            "in0",
            false,
            "fast",
            &fail_key,
            "ps",
            "translation failed",
            "boom",
            None,
            None,
            &[],
            None,
            None,
            true,
        )
        .unwrap();
        keys.push(legacy_key.clone());
        keys.push(fail_key.clone());

        let scanned = scan_results(res_dir, &keys, "vk0", "in0", false, "fast");
        assert_eq!(scanned.corrupt_shards, 0);
        assert!(scanned.cut_keys.is_empty());
        assert_eq!(scanned.heads.len(), 258);

        let vk = test_vk();
        for i in 0..256u32 {
            let k = format!("{i:016x}");
            let loc = scanned.index.get(&k).unwrap();
            assert!(matches!(loc, ResultLoc::Shard { .. }));
            let r = read_result_at(loc, &k, false, &vk).unwrap();
            assert_eq!(r.st, "ok");
            assert_eq!(r.modules.len(), 1);
            assert_eq!(r.modules[0].stored.read_bytes().unwrap(), payload);
        }

        let leg_loc = scanned.index.get(&legacy_key).unwrap();
        assert!(matches!(leg_loc, ResultLoc::Single(_)));
        let leg = read_result_at(leg_loc, &legacy_key, false, &vk).unwrap();
        assert_eq!(leg.st, "ok");
        assert_eq!(leg.modules[0].stored.read_bytes().unwrap(), payload);

        let fail_loc = scanned.index.get(&fail_key).unwrap();
        assert!(matches!(fail_loc, ResultLoc::Single(_)));
        let fail = read_result_at(fail_loc, &fail_key, false, &vk).unwrap();
        assert_eq!(fail.st, "translation failed");
        assert_eq!(fail.err, "boom");
    }

    #[test]
    fn truncated_shard_is_detected_and_removed_cleanly() {
        let dir = TempDir::new().unwrap();
        let res_dir = dir.path();
        let seq = ShardSeq::new();
        let mut sw = ShardWriter::new(res_dir, &seq, 16, SHARD_FLUSH_BYTES);
        let refl = r#"{"stage":"ps","flags":0,"c1":"","bindings":[],"variants":[0]}"#;
        let payload = [0x03u8, 0x02, 0x23, 0x07].repeat(8);
        let key = "0000000000000042".to_owned();
        let rec = encode_result_record(
            "vk0",
            "in0",
            false,
            "fast",
            &key,
            "ps",
            "ok",
            "",
            Some(refl),
            None,
            &[(0, payload.len() as u32, &payload, 0)],
            None,
            None,
        )
        .unwrap();
        let committed = {
            let mut v = sw.push(key.clone(), &rec).unwrap();
            v.extend(sw.flush().unwrap());
            v
        };
        let shard_path = committed[0].1.path().to_path_buf();
        let full = fs::read(&shard_path).unwrap();
        fs::write(&shard_path, &full[..full.len() - 5]).unwrap();

        let scanned = scan_results(
            res_dir,
            std::slice::from_ref(&key),
            "vk0",
            "in0",
            false,
            "fast",
        );
        assert_eq!(scanned.corrupt_shards, 1);
        assert!(scanned.heads.is_empty());
        assert!(scanned.index.get(&key).is_none());
        assert!(!shard_path.exists());
    }

    #[test]
    fn tmp_owner_gone_handles_shard_temp_names() {
        let own = format!("shard_{}_000001.rsb.tmp", std::process::id());
        assert!(tmp_owner_gone(&own));
        let dead = "shard_999999999_000001.rsb.tmp";
        assert!(tmp_owner_gone(dead));
    }

    #[test]
    fn same_pid_pause_resume_does_not_overwrite_existing_shards() {
        let dir = TempDir::new().unwrap();
        let res_dir = dir.path();
        let pid = std::process::id();
        let refl = r#"{"stage":"ps","flags":0,"c1":"","bindings":[],"variants":[0]}"#;
        let payload_a = [0x03u8, 0x02, 0x23, 0x07].repeat(16);
        let payload_b = [0x11u8, 0x22, 0x33, 0x44].repeat(24);

        // Run 1 (before pause): writes shard_<pid>_000000.rsb.
        let seq1 = ShardSeq::starting_at(next_shard_seq(res_dir, pid));
        let mut sw1 = ShardWriter::new(res_dir, &seq1, 16, SHARD_FLUSH_BYTES);
        let key1 = format!("{:016x}", 0x100u32);
        let rec1 = encode_result_record(
            "vk0",
            "in0",
            false,
            "fast",
            &key1,
            "ps",
            "ok",
            "",
            Some(refl),
            None,
            &[(0, payload_a.len() as u32, &payload_a, 0)],
            None,
            None,
        )
        .unwrap();
        sw1.push(key1.clone(), &rec1).unwrap();
        let c1 = sw1.flush().unwrap();
        assert_eq!(c1.len(), 1);
        let shard0 = res_dir.join(format!("shard_{pid}_000000.rsb"));
        let shard0_before = fs::read(&shard0).unwrap();

        // Run 2 (resume inside the same PID): must advance to shard_<pid>_000001.rsb.
        let key2 = format!("{:016x}", 0x200u32);
        let keys = vec![key1.clone(), key2.clone()];
        let scanned = scan_results(res_dir, &keys, "vk0", "in0", false, "fast");
        assert!(scanned.heads.contains_key(&key1));
        assert_eq!(scanned.corrupt_shards, 0);

        let start2 = next_shard_seq(res_dir, pid);
        assert_eq!(start2, 1);
        let seq2 = ShardSeq::starting_at(start2);
        let mut sw2 = ShardWriter::new(res_dir, &seq2, 16, SHARD_FLUSH_BYTES);
        let rec2 = encode_result_record(
            "vk0",
            "in0",
            false,
            "fast",
            &key2,
            "ps",
            "ok",
            "",
            Some(refl),
            None,
            &[(0, payload_b.len() as u32, &payload_b, 0)],
            None,
            None,
        )
        .unwrap();
        sw2.push(key2.clone(), &rec2).unwrap();
        let c2 = sw2.flush().unwrap();
        assert_eq!(c2.len(), 1);
        let shard1 = res_dir.join(format!("shard_{pid}_000001.rsb"));
        assert!(shard1.is_file());
        assert_eq!(fs::read(&shard0).unwrap(), shard0_before);

        // Both pre-pause and post-resume entries must read cleanly with zero Cut errors.
        let mut idx = scanned.index;
        for (k, loc) in c2 {
            idx.insert(k, loc);
        }
        let vk = test_vk();
        let r1 = read_result_at(&idx.loc_or_single(res_dir, &key1), &key1, false, &vk).unwrap();
        let r2 = read_result_at(&idx.loc_or_single(res_dir, &key2), &key2, false, &vk).unwrap();
        assert_eq!(r1.modules[0].stored.read_bytes().unwrap(), payload_a);
        assert_eq!(r2.modules[0].stored.read_bytes().unwrap(), payload_b);
    }

    #[test]
    fn shard_writer_skips_preexisting_shard_filename() {
        let dir = TempDir::new().unwrap();
        let res_dir = dir.path();
        let pid = std::process::id();
        let sentinel_path = res_dir.join(format!("shard_{pid}_000000.rsb"));
        let sentinel = b"KEEP_PREEXISTING_SHARD";
        fs::write(&sentinel_path, sentinel).unwrap();

        let seq = ShardSeq::new();
        let mut sw = ShardWriter::new(res_dir, &seq, 16, SHARD_FLUSH_BYTES);
        let refl = r#"{"stage":"ps","flags":0,"c1":"","bindings":[],"variants":[0]}"#;
        let payload = [0x03u8, 0x02, 0x23, 0x07].repeat(8);
        let key = format!("{:016x}", 0x300u32);
        let rec = encode_result_record(
            "vk0",
            "in0",
            false,
            "fast",
            &key,
            "ps",
            "ok",
            "",
            Some(refl),
            None,
            &[(0, payload.len() as u32, &payload, 0)],
            None,
            None,
        )
        .unwrap();
        sw.push(key.clone(), &rec).unwrap();
        let committed = sw.flush().unwrap();
        assert_eq!(committed.len(), 1);
        assert_eq!(fs::read(&sentinel_path).unwrap(), sentinel);
        assert!(res_dir.join(format!("shard_{pid}_000001.rsb")).is_file());
        assert_eq!(
            committed[0].1.path(),
            res_dir.join(format!("shard_{pid}_000001.rsb"))
        );
    }

    #[test]
    fn next_shard_seq_ignores_other_pids_and_handles_tmp_files() {
        let dir = TempDir::new().unwrap();
        let res_dir = dir.path();
        let pid = std::process::id();
        fs::write(res_dir.join(format!("shard_{pid}_000002.rsb")), b"x").unwrap();
        fs::write(res_dir.join(format!("shard_{pid}_000007.rsb.tmp")), b"y").unwrap();
        fs::write(res_dir.join(format!("shard_{}_000099.rsb", pid + 1)), b"z").unwrap();
        assert_eq!(next_shard_seq(res_dir, pid), 8);
        assert_eq!(next_shard_seq(res_dir, pid + 2), 0);
    }
}
