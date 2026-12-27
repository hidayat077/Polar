//! Resumable per-job scan cache (`DM_SPLIT_RESUME`, port of `shader_split.py::ScanCache`).
//!
//! Uses a strict, versioned, SHA-256-verified binary wire format (`PLRSC01\0`) instead of
//! Python pickle: zero arbitrary code execution risk on shared Android storage, compact
//! representation of shader blobs, and atomic `<seq>.bin.tmp` -> `fsync` -> `rename` writes.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use polar_containers::unityfs::{Node, TypeTreeMap};
use polar_core::env::EnvOverlay;
use polar_core::game::Game;
use polar_core::log::LogSink;
use polar_core::{PolarError, Result};
use sha2::{Digest, Sha256};

use crate::key::{PairKind, ShaderEntry, Shaders};
use crate::scanner::{FileScanExtra, FileScanResult};

const CACHE_MAGIC: &[u8; 8] = b"PLRSC01\0";
const DEFAULT_FLUSH_INTERVAL: Duration = Duration::from_secs(2);

/// Compact, serializable scan result for a single job index (drops `seen` / `bahs_var`
/// because `uniq` and `pairs` are already computed per job).
#[derive(Debug, Clone)]
pub struct CachedResult {
    pub rel: String,
    pub uniq: HashMap<String, ShaderEntry>,
    pub pairs: BTreeSet<PairKind>,
    pub extra: CachedExtra,
}

#[derive(Debug, Clone)]
pub enum CachedExtra {
    Trees(TypeTreeMap),
    DeferUnity,
    Unreadable(String, usize),
}

impl From<FileScanResult> for CachedResult {
    fn from(r: FileScanResult) -> Self {
        let extra = match r.extra {
            FileScanExtra::Trees(t) => CachedExtra::Trees(t),
            FileScanExtra::DeferUnity => CachedExtra::DeferUnity,
            FileScanExtra::Unreadable(why) => CachedExtra::Unreadable(why, 1),
            FileScanExtra::UnreadableMany(why, cnt) => CachedExtra::Unreadable(why, cnt),
        };
        Self {
            rel: r.rel,
            uniq: r.shaders.uniq,
            pairs: r.pairs,
            extra,
        }
    }
}

impl CachedResult {
    pub fn from_raw(
        rel: String,
        uniq: HashMap<String, ShaderEntry>,
        pairs: BTreeSet<PairKind>,
        extra: CachedExtra,
    ) -> Self {
        Self {
            rel,
            uniq,
            pairs,
            extra,
        }
    }

    pub fn from_shaders(rel: String, shaders: Shaders, pairs: BTreeSet<PairKind>) -> Self {
        Self {
            rel,
            uniq: shaders.uniq,
            pairs,
            extra: CachedExtra::Trees(TypeTreeMap::new()),
        }
    }
}

/// Remove a file, symlink, or directory tree quietly.
pub fn remove_any(p: &Path) -> std::io::Result<()> {
    let meta = match fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if meta.is_dir() && !meta.file_type().is_symlink() {
        fs::remove_dir_all(p)
    } else {
        fs::remove_file(p)
    }
}

/// On-disk resumable scan cache for `DM_SPLIT_RESUME`.
pub struct ScanCache {
    dir: Option<PathBuf>,
    have: BTreeMap<usize, CachedResult>,
    pending: BTreeMap<usize, CachedResult>,
    seq: u64,
    last_flush: Instant,
    flush_every: Duration,
    log: LogSink,
}

impl ScanCache {
    /// Open or initialize a `ScanCache`. Passing `dir = None` creates a disabled no-op cache.
    pub fn open(dir: Option<&Path>, digest: &str, log: LogSink) -> Self {
        let mut cache = Self {
            dir: dir.map(Path::to_path_buf),
            have: BTreeMap::new(),
            pending: BTreeMap::new(),
            seq: 0,
            last_flush: Instant::now(),
            flush_every: DEFAULT_FLUSH_INTERVAL,
            log,
        };
        if let Some(d) = dir {
            if let Err(e) = cache.open_inner(d, digest) {
                cache.disable(&e.to_string());
            } else if !cache.have.is_empty() {
                let _ = cache.log.emit_line(&format!(
                    "resuming the split: {} file(s) already scanned ({})",
                    cache.have.len(),
                    d.display()
                ));
            }
        }
        cache
    }

    /// Create a disabled in-memory no-op cache.
    pub fn disabled(log: LogSink) -> Self {
        Self::open(None, "", log)
    }

    /// Override the periodic flush interval (useful in tests).
    pub fn set_flush_interval(&mut self, dur: Duration) {
        self.flush_every = dur;
    }

    pub fn is_active(&self) -> bool {
        self.dir.is_some()
    }

    pub fn cached_count(&self) -> usize {
        self.have.len()
    }

    /// Return cached results for job indices `first .. first + n` if every index is present.
    pub fn cached(&self, first: usize, n: usize) -> Option<Vec<CachedResult>> {
        for i in 0..n {
            if !self.have.contains_key(&(first + i)) {
                return None;
            }
        }
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            if let Some(r) = self.have.get(&(first + i)) {
                out.push(r.clone());
            }
        }
        Some(out)
    }

    /// Return a single cached job result if present.
    pub fn get(&self, idx: usize) -> Option<&CachedResult> {
        self.have.get(&idx)
    }

    /// Record completed results starting at job index `first`, flushing periodically.
    pub fn add_batch(&mut self, first: usize, results: &[CachedResult]) {
        if self.dir.is_none() {
            return;
        }
        for (i, r) in results.iter().enumerate() {
            self.pending.insert(first + i, r.clone());
        }
        if self.last_flush.elapsed() >= self.flush_every {
            self.flush();
        }
    }

    /// Record one completed job result, flushing periodically.
    pub fn add_one(&mut self, idx: usize, result: CachedResult) {
        if self.dir.is_none() {
            return;
        }
        self.pending.insert(idx, result);
        if self.last_flush.elapsed() >= self.flush_every {
            self.flush();
        }
    }

    /// Atomically flush all pending completed jobs to `<seq>.bin` (`tmp` -> `fsync` -> `rename`).
    pub fn flush(&mut self) {
        if self.dir.is_some() && !self.pending.is_empty() {
            let encoded = encode_chunk(&self.pending);
            let name = format!("{}.bin", self.seq);
            if let Err(e) = self.write_atomic(&name, &encoded) {
                self.disable(&e.to_string());
                self.last_flush = Instant::now();
                return;
            }
            let pending = std::mem::take(&mut self.pending);
            self.have.extend(pending);
            self.seq += 1;
        }
        self.last_flush = Instant::now();
    }

    fn disable(&mut self, err: &str) {
        if let Some(d) = &self.dir {
            let _ = self.log.emit_red(&format!(
                "the split cannot keep its results in {} ({err}): it goes on, but a stop will start it over",
                d.display()
            ));
        }
        self.dir = None;
        self.pending.clear();
    }

    fn open_inner(&mut self, d: &Path, digest: &str) -> Result<()> {
        fs::create_dir_all(d)
            .map_err(|e| PolarError::io(format!("creating {}", d.display()), e))?;
        let dg_path = d.join("digest");
        let old = if dg_path.is_file() {
            fs::read_to_string(&dg_path)
                .ok()
                .map(|s| s.trim().to_owned())
        } else {
            None
        };
        if old.as_deref() != Some(digest) {
            for ent in fs::read_dir(d)
                .map_err(|e| PolarError::io(format!("reading {}", d.display()), e))?
            {
                let ent = ent.map_err(|e| PolarError::io("reading cache dir entry", e))?;
                remove_any(&ent.path())
                    .map_err(|e| PolarError::io(format!("removing {}", ent.path().display()), e))?;
            }
            self.write_atomic("digest", digest.as_bytes())?;
            return Ok(());
        }

        let mut entries: Vec<PathBuf> = Vec::new();
        for ent in
            fs::read_dir(d).map_err(|e| PolarError::io(format!("reading {}", d.display()), e))?
        {
            let ent = ent.map_err(|e| PolarError::io("reading cache dir entry", e))?;
            entries.push(ent.path());
        }
        entries.sort();

        for path in entries {
            let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if fname == "digest" {
                continue;
            }
            let stem_num = fname
                .strip_suffix(".bin")
                .and_then(|s| s.parse::<u64>().ok());
            let Some(num) = stem_num else {
                let _ = remove_any(&path);
                continue;
            };
            let raw = match fs::read(&path) {
                Ok(b) => b,
                Err(_) => {
                    let _ = remove_any(&path);
                    continue;
                }
            };
            match decode_chunk(&raw) {
                Ok(part) => {
                    self.have.extend(part);
                    self.seq = self.seq.max(num + 1);
                }
                Err(_) => {
                    // Truncated or corrupted by a reboot/kill: drop and rescan its jobs.
                    let _ = remove_any(&path);
                }
            }
        }
        Ok(())
    }

    fn write_atomic(&self, name: &str, data: &[u8]) -> Result<()> {
        let Some(d) = &self.dir else {
            return Ok(());
        };
        let tmp = d.join(format!("{name}.tmp"));
        let dst = d.join(name);
        let mut f = File::create(&tmp)
            .map_err(|e| PolarError::io(format!("creating {}", tmp.display()), e))?;
        f.write_all(data)
            .map_err(|e| PolarError::io(format!("writing {}", tmp.display()), e))?;
        f.flush()
            .map_err(|e| PolarError::io(format!("flushing {}", tmp.display()), e))?;
        f.sync_all()
            .map_err(|e| PolarError::io(format!("syncing {}", tmp.display()), e))?;
        drop(f);
        fs::rename(&tmp, &dst)
            .map_err(|e| PolarError::io(format!("renaming {}", dst.display()), e))?;
        Ok(())
    }
}

/// Compute a deterministic SHA-256 digest of the split inputs, job descriptors, selected key set,
/// relevant environment variables, profile `game.tsv`/`*.py`, and tool version.
pub fn scan_digest(
    inputs: &[String],
    job_keys: &[(String, String, u64)],
    env: &EnvOverlay,
    game: &Game,
    keep: Option<&HashSet<String>>,
) -> String {
    let mut h = Sha256::new();
    h.update(b"polar-shader-split\0");
    h.update(env!("CARGO_PKG_VERSION").as_bytes());
    h.update(b"\0inputs\0");
    for a in inputs {
        h.update((a.len() as u64).to_le_bytes());
        h.update(a.as_bytes());
    }
    for k in [
        "DM_GAME",
        "DM_GLSLC_CAPTURE",
        "DM_UE_SHADERS",
        "DM_PACKER_COMMIT",
        "DM_NRO_DIR",
    ] {
        h.update(b"\0env\0");
        h.update(k.as_bytes());
        h.update(b"=");
        if let Some(v) = env.get(k) {
            h.update(b"1");
            h.update(v.as_bytes());
        } else {
            h.update(b"0");
        }
    }
    h.update(b"\0jobs\0");
    for (path, desc, size) in job_keys {
        h.update((path.len() as u64).to_le_bytes());
        h.update(path.as_bytes());
        h.update((desc.len() as u64).to_le_bytes());
        h.update(desc.as_bytes());
        h.update(size.to_le_bytes());
        if let Ok(meta) = fs::metadata(path) {
            h.update(meta.len().to_le_bytes());
            if let Ok(mt) = meta.modified() {
                if let Ok(dur) = mt.duration_since(std::time::UNIX_EPOCH) {
                    h.update(dur.as_nanos().to_le_bytes());
                }
            }
        }
    }
    if let Some(ks) = keep {
        let mut sorted: Vec<&str> = ks.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        h.update(b"\0keep\0");
        for k in sorted {
            h.update(k.as_bytes());
            h.update(b",");
        }
    }
    if let Ok(rd) = fs::read_dir(&game.dir) {
        let mut prof_files: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n == "game.tsv" || n.ends_with(".py"))
            })
            .collect();
        prof_files.sort();
        for p in prof_files {
            if let Ok(bytes) = fs::read(&p) {
                h.update(b"\0");
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    h.update(name.as_bytes());
                }
                h.update(b"\0");
                let mut fh = Sha256::new();
                fh.update(&bytes);
                h.update(fh.finalize());
            }
        }
    }
    let digest = h.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

// ---- Strict versioned binary wire codec (magic + body + 32-byte SHA-256 footer) ----

fn push_u8(buf: &mut Vec<u8>, v: u8) {
    buf.push(v);
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_i32(buf: &mut Vec<u8>, v: i32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_bytes(buf: &mut Vec<u8>, b: &[u8]) {
    push_u32(buf, b.len() as u32);
    buf.extend_from_slice(b);
}

fn push_str(buf: &mut Vec<u8>, s: &str) {
    push_bytes(buf, s.as_bytes());
}

fn encode_node(buf: &mut Vec<u8>, node: &Node) {
    push_str(buf, &node.ty);
    push_str(buf, &node.name);
    push_i32(buf, node.size);
    push_u32(buf, node.flags);
    push_u32(buf, node.kids.len() as u32);
    for kid in &node.kids {
        encode_node(buf, kid);
    }
}

fn encode_chunk(map: &BTreeMap<usize, CachedResult>) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(CACHE_MAGIC);
    push_u32(&mut buf, map.len() as u32);
    for (&idx, r) in map {
        push_u64(&mut buf, idx as u64);
        push_str(&mut buf, &r.rel);
        // uniq entries (sorted by key for deterministic serialization)
        let mut keys: Vec<&String> = r.uniq.keys().collect();
        keys.sort();
        push_u32(&mut buf, keys.len() as u32);
        for k in keys {
            if let Some(ent) = r.uniq.get(k) {
                push_str(&mut buf, k);
                push_str(&mut buf, &ent.where_label);
                push_str(&mut buf, ent.stage);
                push_bytes(&mut buf, &ent.ctl);
                push_bytes(&mut buf, &ent.code);
                buf.extend_from_slice(&ent.sig);
                match ent.problem {
                    None => push_u8(&mut buf, 0),
                    Some(p) => {
                        push_u8(&mut buf, 1);
                        push_str(&mut buf, p);
                    }
                }
                push_u8(&mut buf, u8::from(ent.kept));
            }
        }
        // pairs
        push_u32(&mut buf, r.pairs.len() as u32);
        for p in &r.pairs {
            match p {
                PairKind::Normal(a, b) => {
                    push_u8(&mut buf, 0);
                    push_str(&mut buf, a);
                    push_str(&mut buf, b);
                }
                PairKind::Prog(a, b) => {
                    push_u8(&mut buf, 1);
                    push_str(&mut buf, a);
                    push_str(&mut buf, b);
                }
                PairKind::Mesh(a, b) => {
                    push_u8(&mut buf, 2);
                    push_str(&mut buf, a);
                    push_str(&mut buf, b);
                }
                PairKind::Task(a, b) => {
                    push_u8(&mut buf, 3);
                    push_str(&mut buf, a);
                    push_str(&mut buf, b);
                }
            }
        }
        // extra
        match &r.extra {
            CachedExtra::Trees(trees) => {
                push_u8(&mut buf, 0);
                push_u32(&mut buf, trees.len() as u32);
                for ((cid, hash), node) in trees {
                    push_i32(&mut buf, *cid);
                    buf.extend_from_slice(hash);
                    encode_node(&mut buf, node);
                }
            }
            CachedExtra::DeferUnity => {
                push_u8(&mut buf, 1);
            }
            CachedExtra::Unreadable(why, count) => {
                push_u8(&mut buf, 2);
                push_str(&mut buf, why);
                push_u32(&mut buf, *count as u32);
            }
        }
    }
    let mut h = Sha256::new();
    h.update(&buf);
    buf.extend_from_slice(&h.finalize());
    buf
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| PolarError::InvalidInput("cache decode overflow".to_owned()))?;
        let s = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| PolarError::InvalidInput("cache file truncated".to_owned()))?;
        self.pos = end;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(self.u32()? as i32)
    }

    fn u64(&mut self) -> Result<u64> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn bytes(&mut self) -> Result<Vec<u8>> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }

    fn string(&mut self) -> Result<String> {
        let b = self.bytes()?;
        String::from_utf8(b)
            .map_err(|_| PolarError::InvalidInput("cache contains invalid UTF-8".to_owned()))
    }
}

fn static_stage(s: &str) -> Result<&'static str> {
    match s {
        "vs" => Ok("vs"),
        "hs" => Ok("hs"),
        "ds" => Ok("ds"),
        "gs" => Ok("gs"),
        "ps" => Ok("ps"),
        "cs" => Ok("cs"),
        "ts" => Ok("ts"),
        "ms" => Ok("ms"),
        "rt" => Ok("rt"),
        other => Err(PolarError::InvalidInput(format!(
            "cache contains unknown stage {other:?}"
        ))),
    }
}

fn static_problem(s: &str) -> Result<&'static str> {
    match s {
        "the control magic appears in the code area, dmsh_build would split the record wrongly" => {
            Ok(
                "the control magic appears in the code area, dmsh_build would split the record wrongly",
            )
        }
        "the record separator appears inside the record" => {
            Ok("the record separator appears inside the record")
        }
        other => Err(PolarError::InvalidInput(format!(
            "cache contains unknown record problem {other:?}"
        ))),
    }
}

fn decode_node(r: &mut Reader<'_>, depth: usize) -> Result<Node> {
    if depth > 64 {
        return Err(PolarError::InvalidInput(
            "cache Unity type tree nested too deep".to_owned(),
        ));
    }
    let ty = r.string()?;
    let name = r.string()?;
    let size = r.i32()?;
    let flags = r.u32()?;
    let nkids = r.u32()? as usize;
    let mut kids = Vec::with_capacity(nkids.min(4096));
    for _ in 0..nkids {
        kids.push(decode_node(r, depth + 1)?);
    }
    Ok(Node {
        ty,
        name,
        size,
        flags,
        kids,
    })
}

fn decode_chunk(raw: &[u8]) -> Result<BTreeMap<usize, CachedResult>> {
    if raw.len() < CACHE_MAGIC.len() + 32 || &raw[..8] != CACHE_MAGIC {
        return Err(PolarError::InvalidInput("bad cache header".to_owned()));
    }
    let (body, trailer) = raw.split_at(raw.len() - 32);
    let mut h = Sha256::new();
    h.update(body);
    if h.finalize().as_slice() != trailer {
        return Err(PolarError::InvalidInput(
            "cache checksum mismatch".to_owned(),
        ));
    }

    let mut r = Reader::new(&body[8..]);
    let count = r.u32()? as usize;
    let mut out = BTreeMap::new();
    for _ in 0..count {
        let idx = r.u64()? as usize;
        let rel = r.string()?;
        let n_uniq = r.u32()? as usize;
        let mut uniq = HashMap::with_capacity(n_uniq.min(65536));
        for _ in 0..n_uniq {
            let key = r.string()?;
            let where_label = r.string()?;
            let stage = static_stage(&r.string()?)?;
            let ctl = r.bytes()?;
            let code = r.bytes()?;
            let sig_slice = r.take(32)?;
            let mut sig = [0u8; 32];
            sig.copy_from_slice(sig_slice);
            let problem = match r.u8()? {
                0 => None,
                1 => Some(static_problem(&r.string()?)?),
                _ => return Err(PolarError::InvalidInput("bad problem tag".to_owned())),
            };
            let kept = match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(PolarError::InvalidInput("bad kept flag".to_owned())),
            };
            uniq.insert(
                key,
                ShaderEntry {
                    where_label,
                    stage,
                    ctl,
                    code,
                    sig,
                    problem,
                    kept,
                },
            );
        }
        let n_pairs = r.u32()? as usize;
        let mut pairs = BTreeSet::new();
        for _ in 0..n_pairs {
            let tag = r.u8()?;
            let a = r.string()?;
            let b = r.string()?;
            let pk = match tag {
                0 => PairKind::Normal(a, b),
                1 => PairKind::Prog(a, b),
                2 => PairKind::Mesh(a, b),
                3 => PairKind::Task(a, b),
                _ => return Err(PolarError::InvalidInput("bad pair tag".to_owned())),
            };
            pairs.insert(pk);
        }
        let extra = match r.u8()? {
            0 => {
                let nt = r.u32()? as usize;
                let mut trees = TypeTreeMap::new();
                for _ in 0..nt {
                    let cid = r.i32()?;
                    let hs = r.take(16)?;
                    let mut hash = [0u8; 16];
                    hash.copy_from_slice(hs);
                    let node = decode_node(&mut r, 0)?;
                    trees.insert((cid, hash), Arc::new(node));
                }
                CachedExtra::Trees(trees)
            }
            1 => CachedExtra::DeferUnity,
            2 => {
                let why = r.string()?;
                let cnt = r.u32()? as usize;
                CachedExtra::Unreadable(why, cnt)
            }
            _ => return Err(PolarError::InvalidInput("bad extra tag".to_owned())),
        };
        out.insert(
            idx,
            CachedResult {
                rel,
                uniq,
                pairs,
                extra,
            },
        );
    }
    if r.pos != r.data.len() {
        return Err(PolarError::InvalidInput(
            "trailing bytes in cache chunk".to_owned(),
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::KeySkip;
    use tempfile::TempDir;

    fn sample_entry() -> CachedResult {
        let mut uniq = HashMap::new();
        uniq.insert(
            "0123456789abcdef".to_owned(),
            ShaderEntry::from_raw(
                "/Shader/a.bnsh#BNSH@0x0#var0".to_owned(),
                "vs",
                vec![0x34, 0x12, 0x76, 0x98, 1, 2, 3, 4],
                vec![0x78, 0x56, 0x34, 0x12, 5, 6, 7, 8],
                "0123456789abcdef",
                KeySkip::default(),
                None,
            ),
        );
        let mut pairs = BTreeSet::new();
        pairs.insert(PairKind::Normal("aaaa".to_owned(), "bbbb".to_owned()));
        pairs.insert(PairKind::Prog("cccc".to_owned(), "dddd".to_owned()));
        let mut trees = TypeTreeMap::new();
        trees.insert(
            (48, [7u8; 16]),
            Arc::new(Node {
                ty: "Shader".to_owned(),
                name: "Base".to_owned(),
                size: -1,
                flags: 0,
                kids: vec![Node {
                    ty: "int".to_owned(),
                    name: "x".to_owned(),
                    size: 4,
                    flags: 0,
                    kids: Vec::new(),
                }],
            }),
        );
        CachedResult {
            rel: "Shader/a.bnsh".to_owned(),
            uniq,
            pairs,
            extra: CachedExtra::Trees(trees),
        }
    }

    #[test]
    fn roundtrip_and_resume_with_corruption_drop() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("cache");
        let log = LogSink::in_memory();

        let mut c = ScanCache::open(Some(&dir), "DIGEST1", log.clone());
        c.set_flush_interval(Duration::ZERO);
        c.add_one(0, sample_entry());
        c.add_one(1, sample_entry());
        c.flush();
        assert_eq!(c.cached_count(), 2);

        // Corrupt a temp file and a bogus folder; leave 0.bin intact.
        fs::write(dir.join("9.bin.tmp"), b"half").unwrap();
        fs::create_dir_all(dir.join("sub/deeper")).unwrap();

        let log2 = LogSink::in_memory();
        let c2 = ScanCache::open(Some(&dir), "DIGEST1", log2.clone());
        assert_eq!(c2.cached_count(), 2);
        assert!(log2
            .memory_contents()
            .unwrap()
            .contains("resuming the split: 2 file(s) already scanned"));
        assert!(!dir.join("9.bin.tmp").exists());
        assert!(!dir.join("sub").exists());

        // Truncate 0.bin and verify graceful drop.
        let p0 = dir.join("0.bin");
        let raw = fs::read(&p0).unwrap();
        fs::write(&p0, &raw[..raw.len() / 2]).unwrap();
        let c3 = ScanCache::open(Some(&dir), "DIGEST1", LogSink::in_memory());
        assert_eq!(c3.cached_count(), 1);
        assert!(!p0.exists());

        // Digest change wipes cache.
        let c4 = ScanCache::open(Some(&dir), "DIGEST2", LogSink::in_memory());
        assert_eq!(c4.cached_count(), 0);
    }
}
