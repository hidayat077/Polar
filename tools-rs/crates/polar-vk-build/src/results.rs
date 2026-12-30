//! Resumable per-shader result files (`<results>/<key>.r`) with atomic write-fsync-rename,
//! batched `sync_results`, stale `.tmp` cleanup, and lazy blob reading
//! (port of `dm/gfx/tools/vk_android_build.py` result cache).

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use polar_core::{PolarError, Result};
use serde_json::Value;

use crate::abi::VkAbi;
use crate::delta::decompress_spirv;

pub const RESULT_MAGIC: &[u8; 8] = b"DMVKRES1";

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
                f.seek(SeekFrom::Start(*off))
                    .map_err(|e| PolarError::io(format!("seeking {}", path.display()), e))?;
                let mut buf = vec![0u8; *len];
                f.read_exact(&mut buf).map_err(|_| {
                    PolarError::InvalidInput(format!(
                        "{} changed while the library was written: run again",
                        path.display()
                    ))
                })?;
                Ok(buf)
            }
        }
    }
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
    let Ok(mut f) = File::open(path) else {
        return (None, false);
    };
    let mut header = [0u8; 12];
    if f.read_exact(&mut header).is_err() || &header[..8] != RESULT_MAGIC {
        return (None, false);
    }
    let n = u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as usize;
    let Ok(meta) = f.metadata() else {
        return (None, false);
    };
    let size = meta.len();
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
    let fname_stem = path
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_suffix(".r"))
        .unwrap_or("");
    let matches = head.vk == expected_tools
        && head.inputs == expected_inputs
        && head.raw == expected_raw
        && head.val == expected_val
        && head.key == fname_stem;
    (if matches { Some(head) } else { None }, false)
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
    let mod_meta: Vec<(u8, u32, usize, u8)> = modules
        .iter()
        .map(|&(v, sz, b, c)| (v, sz, b.len(), c))
        .collect();
    let json_text = format_result_head_json(
        tools, inputs, raw, val_id, key, stage, st, err, ps_inputs, refl_json, &mod_meta, reused,
        entry_hash,
    )?;
    let jbytes = json_text.as_bytes();
    let final_path = result_path(res_dir, key);
    let tmp_path = res_dir.join(format!("{key}.r.{}.tmp", std::process::id()));
    let mut f = File::create(&tmp_path)
        .map_err(|e| PolarError::io(format!("creating {}", tmp_path.display()), e))?;
    f.write_all(RESULT_MAGIC)
        .and_then(|()| f.write_all(&(jbytes.len() as u32).to_le_bytes()))
        .and_then(|()| f.write_all(jbytes))
        .map_err(|e| PolarError::io(format!("writing {}", tmp_path.display()), e))?;
    for &(_, _, stored, _) in modules {
        f.write_all(stored)
            .map_err(|e| PolarError::io(format!("writing {}", tmp_path.display()), e))?;
    }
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
    let p = result_path(res_dir, key);
    let mut f = File::open(&p).map_err(|e| {
        ReadResultError::Other(PolarError::io(format!("opening {}", p.display()), e))
    })?;
    let mut d = [0u8; 12];
    if f.read_exact(&mut d).is_err() || &d[..8] != RESULT_MAGIC {
        return Err(ReadResultError::Cut(p));
    }
    let n = u32::from_le_bytes([d[8], d[9], d[10], d[11]]) as usize;
    let end = f
        .metadata()
        .map_err(|e| ReadResultError::Other(PolarError::io(format!("stating {}", p.display()), e)))?
        .len();
    if 12u64.saturating_add(n as u64) > end {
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
    let mut o = 12u64 + n as u64;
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

/// Return `true` if a temporary result file (`<key>.r.<pid>.tmp`) belongs to no live process
/// (`vk_android_build.py::_tmp_owner_gone`).
pub fn tmp_owner_gone(name: &str) -> bool {
    let parts: Vec<&str> = name.rsplitn(3, '.').collect();
    if parts.len() < 3 {
        return true;
    }
    let Ok(pid_i64) = parts[1].parse::<i64>() else {
        return true;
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
