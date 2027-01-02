//! Read-only NUP (format 1.0-draft) and transparent plaintext NSP reader (port of `dm/tools/nup.py`).
//!
//! Supports non-owning `DM_NUP_FD=<fd>:<path>` via `libc::dup` + `libc::pread`
//! (never closing the caller's original descriptor), full SPEC §6.1 validation,
//! and streaming RAW / ZSTD / LZ4B content decompression.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::env::EnvOverlay;
use crate::error::{PolarError, Result};
use crate::nsp;

pub const MAGIC: &[u8; 4] = b"NUP\x01";
pub const TOC_MAGIC: &[u8; 4] = b"TOC\x01";
pub const ZSTD_MAGIC: &[u8; 4] = b"\x28\xb5\x2f\xfd";
pub const LZ4B_MAGIC: &[u8; 4] = b"LZ4B";

pub const SB_SIZE: usize = 0x80;
pub const TOC_SIZE: usize = 0x30;
pub const PKG_SIZE: usize = 0x40;
pub const DIR_SIZE: usize = 0x18;
pub const FILE_SIZE: usize = 0x50;
pub const NONE: u32 = 0xFFFF_FFFF;

pub const BASE: u8 = 0;
pub const UPDATE: u8 = 1;
pub const ADDON: u8 = 2;

pub const RAW: u8 = 0;
pub const ZSTD: u8 = 1;
pub const LZ4: u8 = 2;

const VERIFY_CHUNK: usize = 8 << 20;

/// Display name for a NUP package kind (`0..=4`).
pub fn kind_name(kind: u8) -> Option<&'static str> {
    match kind {
        BASE => Some("base"),
        UPDATE => Some("update"),
        ADDON => Some("addon"),
        3 => Some("addon_update"),
        4 => Some("system"),
        _ => None,
    }
}

/// Package record from a NUP TOC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub index: usize,
    pub title_id: u64,
    pub root: u32,
    pub exefs: u32,
    pub romfs: u32,
    pub version: u32,
    pub kind: u8,
    pub flags: u8,
    pub meta_off: u64,
    pub meta_size: u32,
}

impl Package {
    /// Selector string (`base`, `update/<version>`, `addon/<16 lowercase hex>`), or `None` for reserved kinds.
    pub fn selector(&self) -> Option<String> {
        match self.kind {
            BASE => Some("base".to_owned()),
            UPDATE => Some(format!("update/{}", self.version)),
            ADDON => Some(format!("addon/{:016x}", self.title_id)),
            _ => None,
        }
    }
}

impl fmt::Display for Package {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind_str = kind_name(self.kind)
            .map(str::to_owned)
            .unwrap_or_else(|| self.kind.to_string());
        write!(f, "<{kind_str} {:016X} v{}>", self.title_id, self.version)
    }
}

/// Node handle inside a `Nup` container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Node {
    /// Container virtual root (`""`).
    Root,
    /// Virtual `"update"` folder.
    Updates,
    /// Virtual `"addon"` folder.
    Addons,
    /// Package root (`("pkg", index)`).
    Pkg(usize),
    /// Concrete TOC directory (`0..nd`) or file (`nd..nd+nf`).
    Entry(u32),
}

/// Decoded file record from a NUP TOC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileRecord {
    pub size: u64,
    pub offset: u64,
    pub stored: u64,
    pub sha256: [u8; 32],
    pub codec: u8,
}

/// One directory entry yielded by `Nup::walk`: `(rel_dir, dirs, files)`.
pub type WalkDirEntry = (String, Vec<String>, Vec<String>);

/// Basic file stat metadata retained for a `Nup` container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NupStat {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_ns: i64,
    pub ctime_ns: i64,
}

/// Best-effort `realpath` matching Python's `os.path.realpath` even when the
/// target leaf does not exist on disk (e.g. Android SAF stand-in paths).
pub fn realpath_like(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    };
    let mut existing = abs.as_path();
    let mut tail = Vec::new();
    while !existing.exists() {
        if let Some(name) = existing.file_name() {
            tail.push(name.to_os_string());
        } else {
            break;
        }
        match existing.parent() {
            Some(p) if p != existing => existing = p,
            _ => break,
        }
    }
    let mut base = std::fs::canonicalize(existing).unwrap_or_else(|_| normalize_lexical(existing));
    for part in tail.into_iter().rev() {
        base.push(part);
    }
    normalize_lexical(&base)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Look up a non-owning descriptor from `DM_NUP_FD=<fd>:<path>` in `env`.
pub fn fd_of(path: &Path, env: &EnvOverlay) -> Option<RawFd> {
    let val = env.get("DM_NUP_FD")?;
    let (fd_str, named) = val.split_once(':')?;
    if fd_str.is_empty() || named.is_empty() || !fd_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let fd = fd_str.parse::<RawFd>().ok()?;
    if realpath_like(path) == realpath_like(Path::new(named)) {
        Some(fd)
    } else {
        None
    }
}

/// Open a read descriptor for a `.nup`: duplicates `DM_NUP_FD`'s descriptor when
/// matched (never closing the original fd!), otherwise opens `path` read-only.
pub fn open_dup_fd(path: &Path, env: &EnvOverlay) -> Result<OwnedFd> {
    if let Some(raw_fd) = fd_of(path, env) {
        // SAFETY: `libc::dup` duplicates a caller-supplied open descriptor without
        // taking ownership of `raw_fd`; on success `dup_fd` is a fresh owned fd.
        let dup_fd = unsafe { libc::dup(raw_fd) };
        if dup_fd < 0 {
            return Err(PolarError::io(
                format!("duplicating DM_NUP_FD {raw_fd} for {}", path.display()),
                io::Error::last_os_error(),
            ));
        }
        // SAFETY: `dup_fd >= 0` is a newly created descriptor exclusively owned here.
        return Ok(unsafe { OwnedFd::from_raw_fd(dup_fd) });
    }
    let file =
        File::open(path).map_err(|e| PolarError::io(format!("opening {}", path.display()), e))?;
    Ok(OwnedFd::from(file))
}

fn fstat_fd(fd: RawFd, path: &Path) -> Result<(NupStat, bool)> {
    // SAFETY: `stat` is a plain C struct initialized by `libc::fstat`.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::fstat(fd, &mut st) };
    if rc != 0 {
        return Err(PolarError::io(
            format!("stating {}", path.display()),
            io::Error::last_os_error(),
        ));
    }
    let is_reg = (st.st_mode & libc::S_IFMT) == libc::S_IFREG;
    #[allow(clippy::unnecessary_cast)]
    let mtime_ns = (st.st_mtime as i64)
        .saturating_mul(1_000_000_000)
        .saturating_add(st.st_mtime_nsec as i64);
    #[allow(clippy::unnecessary_cast)]
    let ctime_ns = (st.st_ctime as i64)
        .saturating_mul(1_000_000_000)
        .saturating_add(st.st_ctime_nsec as i64);
    Ok((
        NupStat {
            dev: st.st_dev as u64,
            ino: st.st_ino as u64,
            size: u64::try_from(st.st_size).unwrap_or(0),
            mtime_ns,
            ctime_ns,
        },
        is_reg,
    ))
}

/// Stat a `.nup` path (via `fstat` on `DM_NUP_FD` if matched, else `open_dup_fd`).
pub fn stat_nup(path: &Path, env: &EnvOverlay) -> Result<(NupStat, bool)> {
    if let Some(raw_fd) = fd_of(path, env) {
        return fstat_fd(raw_fd, path);
    }
    let fd = open_dup_fd(path, env)?;
    fstat_fd(fd.as_raw_fd(), path)
}

/// Split `<file>.nup:<rest>` or `<file>.nsp:<rest>` at the last `.nup:` / `.nsp:`.
pub fn split_virtual(path: &str) -> Option<(String, String)> {
    let idx = match (path.rfind(".nup:"), path.rfind(".nsp:")) {
        (Some(a), Some(b)) => a.max(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    let file = path[..idx + 4].to_owned();
    let rest = path[idx + 5..].trim_matches('/').to_owned();
    Some((file, rest))
}

/// Check whether `path` is a NUP (`NUP\x01`) or plaintext NSP (`PFS0`) file by magic.
pub fn is_nup(path: impl AsRef<Path>, env: &EnvOverlay) -> bool {
    let p = path.as_ref();
    let Ok(fd) = open_dup_fd(p, env) else {
        return false;
    };
    let Ok((st, is_reg)) = fstat_fd(fd.as_raw_fd(), p) else {
        return false;
    };
    if !is_reg || st.size < 4 {
        return false;
    }
    let mut magic = [0u8; 4];
    if nsp::pread_exact(fd.as_raw_fd(), &mut magic, 0, &p.display().to_string()).is_err() {
        return false;
    }
    &magic == MAGIC || &magic == b"PFS0"
}

/// Read-only validated NUP (or synthetic plaintext NSP) container.
pub struct Nup {
    pub path: PathBuf,
    pub stat: NupStat,
    pub synthetic: bool,
    pub uuid: [u8; 16],
    pub toc_off: u64,
    pub toc: Vec<u8>,
    pub blob: u64,
    pub size: u64,
    pub nd: u32,
    pub nf: u32,
    pub o_pkg: usize,
    pub o_dir: usize,
    pub o_file: usize,
    pub o_kids: usize,
    pub pool: usize,
    pub pool_end: usize,
    pub kids: Vec<u32>,
    pub packages: Vec<Package>,
    env: EnvOverlay,
}

impl Nup {
    /// Open and validate a `.nup` (or plaintext `.nsp`) using the process environment.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_env(path, &EnvOverlay::from_process())
    }

    /// Open and validate a `.nup` (or plaintext `.nsp`) using an explicit `EnvOverlay`.
    pub fn open_with_env(path: impl AsRef<Path>, env: &EnvOverlay) -> Result<Self> {
        let orig_path = path.as_ref();
        let abs_path = if orig_path.is_absolute() {
            orig_path.to_path_buf()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("/"))
                .join(orig_path)
        };
        let label = orig_path.display().to_string();

        let fd = open_dup_fd(&abs_path, env)?;
        let (st, is_reg) = fstat_fd(fd.as_raw_fd(), orig_path)?;
        if !is_reg {
            return Err(PolarError::InvalidInput(format!("{label}: not a file")));
        }

        let head_len = usize::try_from(st.size.min(SB_SIZE as u64)).unwrap_or(0);
        let mut head = vec![0u8; head_len];
        if head_len > 0 {
            nsp::pread_exact(fd.as_raw_fd(), &mut head, 0, &label)?;
        }

        let synthetic = head.len() >= 4 && &head[..4] == b"PFS0";
        let (toc_off, toc_size, blob, fsize, npk, uuid, toc_sha, toc) = if synthetic {
            let parsed = nsp::Nsp::open_fd(fd.as_raw_fd(), st.size, &abs_path, false)?;
            let (toc, recs) = nsp::nup_toc(&parsed.packages);
            let tlen = toc.len() as u64;
            (
                SB_SIZE as u64,
                tlen,
                0u64,
                st.size,
                recs.len() as u32,
                [0u8; 16],
                None,
                toc,
            )
        } else {
            if head.len() < SB_SIZE {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: not a NUP file (shorter than its superblock)"
                )));
            }
            if head[0..3] != MAGIC[0..3] {
                return Err(PolarError::InvalidInput(format!("{label}: not a NUP file")));
            }
            if &head[0..4] != MAGIC {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: NUP format {}, this reader knows format 1",
                    head[3]
                )));
            }
            let hsize = u64::from(read_u16_le(&head, 4)?);
            let _hver = read_u16_le(&head, 6)?;
            let toc_off = read_u64_le(&head, 8)?;
            let toc_size = read_u64_le(&head, 16)?;
            let mut sha = [0u8; 32];
            sha.copy_from_slice(&head[24..56]);
            let blob = read_u64_le(&head, 56)?;
            let fsize = read_u64_le(&head, 64)?;
            let npk = read_u32_le(&head, 72)?;
            let flags = read_u32_le(&head, 76)?;
            let mut uuid = [0u8; 16];
            uuid.copy_from_slice(&head[80..96]);

            if (hsize as usize) < SB_SIZE {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: header size {hsize:#x} is below 0x80"
                )));
            }
            if flags != 0 {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: unknown superblock flags {flags:#x}"
                )));
            }
            if fsize != st.size {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: {} bytes, the superblock says {fsize} (a copy cut off, or not a whole NUP file)",
                    st.size
                )));
            }
            let toc_end = toc_off.checked_add(toc_size);
            if toc_off != hsize
                || !blob.is_multiple_of(16)
                || toc_end.is_none_or(|e| blob < e)
                || blob > fsize
                || (toc_size as usize) < TOC_SIZE
            {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: bad region bounds in the superblock"
                )));
            }
            if npk == 0 {
                return Err(PolarError::InvalidInput(format!("{label}: no packages")));
            }
            let toc_len = usize::try_from(toc_size)
                .map_err(|_| PolarError::InvalidInput(format!("{label}: TOC too large")))?;
            let mut toc = vec![0u8; toc_len];
            nsp::pread_exact(fd.as_raw_fd(), &mut toc, toc_off, &label)?;
            (toc_off, toc_size, blob, fsize, npk, uuid, Some(sha), toc)
        };
        drop(fd);

        if toc.len() as u64 != toc_size {
            return Err(PolarError::InvalidInput(format!("{label}: TOC cut off")));
        }
        if let Some(expected_sha) = toc_sha {
            let actual: [u8; 32] = Sha256::digest(&toc).into();
            if actual != expected_sha {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: the TOC does not match its SHA-256 (damaged)"
                )));
            }
        }

        if &toc[0..4] != TOC_MAGIC {
            return Err(PolarError::InvalidInput(format!("{label}: bad TOC magic")));
        }
        let tpk = read_u32_le(&toc, 4)?;
        if tpk != npk {
            return Err(PolarError::InvalidInput(format!(
                "{label}: {npk} packages in the superblock, {tpk} in the TOC"
            )));
        }
        let nd_u64 = read_u64_le(&toc, 8)?;
        let nf_u64 = read_u64_le(&toc, 16)?;
        let pool_u64 = read_u64_le(&toc, 24)?;
        let pool_size_u64 = read_u64_le(&toc, 32)?;

        let nd = u32::try_from(nd_u64)
            .map_err(|_| PolarError::InvalidInput(format!("{label}: TOC records out of bounds")))?;
        let nf = u32::try_from(nf_u64)
            .map_err(|_| PolarError::InvalidInput(format!("{label}: TOC records out of bounds")))?;

        let o_pkg = TOC_SIZE;
        let o_dir = o_pkg
            .checked_add(PKG_SIZE.checked_mul(npk as usize).ok_or_else(|| {
                PolarError::InvalidInput(format!("{label}: TOC records out of bounds"))
            })?)
            .ok_or_else(|| {
                PolarError::InvalidInput(format!("{label}: TOC records out of bounds"))
            })?;
        let o_file = o_dir
            .checked_add(DIR_SIZE.checked_mul(nd as usize).ok_or_else(|| {
                PolarError::InvalidInput(format!("{label}: TOC records out of bounds"))
            })?)
            .ok_or_else(|| {
                PolarError::InvalidInput(format!("{label}: TOC records out of bounds"))
            })?;
        let o_kids = o_file
            .checked_add(FILE_SIZE.checked_mul(nf as usize).ok_or_else(|| {
                PolarError::InvalidInput(format!("{label}: TOC records out of bounds"))
            })?)
            .ok_or_else(|| {
                PolarError::InvalidInput(format!("{label}: TOC records out of bounds"))
            })?;

        let pool = usize::try_from(pool_u64)
            .map_err(|_| PolarError::InvalidInput(format!("{label}: TOC records out of bounds")))?;
        let pool_size = usize::try_from(pool_size_u64)
            .map_err(|_| PolarError::InvalidInput(format!("{label}: TOC records out of bounds")))?;
        let pool_end = pool.checked_add(pool_size).ok_or_else(|| {
            PolarError::InvalidInput(format!("{label}: TOC records out of bounds"))
        })?;

        if nd == NONE || o_kids > toc.len() || pool < o_kids || pool_end > toc.len() {
            return Err(PolarError::InvalidInput(format!(
                "{label}: TOC records out of bounds"
            )));
        }

        let mut nkids = 0usize;
        for d in 0..(nd as usize) {
            let count = read_u32_le(&toc, o_dir + DIR_SIZE * d + 12)? as usize;
            nkids = nkids.checked_add(count).ok_or_else(|| {
                PolarError::InvalidInput(format!("{label}: children array overflow"))
            })?;
        }
        let kids_bytes = nkids.checked_mul(4).and_then(|b| o_kids.checked_add(b));
        if kids_bytes.is_none_or(|e| e > pool) {
            return Err(PolarError::InvalidInput(format!(
                "{label}: the children array runs into the string pool"
            )));
        }
        let mut kids = Vec::with_capacity(nkids);
        for i in 0..nkids {
            kids.push(read_u32_le(&toc, o_kids + 4 * i)?);
        }

        let mut packages = Vec::with_capacity(npk as usize);
        let mut base_count = 0usize;
        for i in 0..(npk as usize) {
            let o = o_pkg + PKG_SIZE * i;
            let tid = read_u64_le(&toc, o)?;
            let root = read_u32_le(&toc, o + 8)?;
            let exe = read_u32_le(&toc, o + 12)?;
            let rom = read_u32_le(&toc, o + 16)?;
            let ver = read_u32_le(&toc, o + 20)?;
            let kind = toc[o + 24];
            let pflags = toc[o + 25];
            let moff = read_u64_le(&toc, o + 32)?;
            let msize = read_u32_le(&toc, o + 40)?;

            if kind >= 5 {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: package {i} has unknown kind {kind}"
                )));
            }
            if (pflags & !1) != 0 {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: package {i} has unknown flags {pflags:#x}"
                )));
            }
            if root >= nd || (exe != NONE && exe >= nd) || (rom != NONE && rom >= nd) {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: package {i} names a directory out of range"
                )));
            }
            if moff != 0 {
                let mend = moff.checked_add(u64::from(msize));
                if moff < toc_off + toc_size || mend.is_none_or(|e| e > fsize) {
                    return Err(PolarError::InvalidInput(format!(
                        "{label}: package {i} meta block out of bounds"
                    )));
                }
            }
            if kind == BASE {
                base_count += 1;
            }
            packages.push(Package {
                index: i,
                title_id: tid,
                root,
                exefs: exe,
                romfs: rom,
                version: ver,
                kind,
                flags: pflags,
                meta_off: moff,
                meta_size: msize,
            });
        }
        if base_count > 1 {
            return Err(PolarError::InvalidInput(format!(
                "{label}: more than one base package"
            )));
        }

        let nup = Self {
            path: abs_path,
            stat: st,
            synthetic,
            uuid,
            toc_off,
            toc,
            blob,
            size: fsize,
            nd,
            nf,
            o_pkg,
            o_dir,
            o_file,
            o_kids,
            pool,
            pool_end,
            kids,
            packages,
            env: env.clone(),
        };
        nup.check_dirs()?;
        nup.check_files()?;
        nup.check_tree()?;
        Ok(nup)
    }

    fn name_ok(&self, off: u32, len: u32) -> bool {
        (off as usize)
            .checked_add(len as usize)
            .is_some_and(|e| e <= self.pool_end - self.pool)
    }

    fn check_dirs(&self) -> Result<()> {
        let total = u64::from(self.nd) + u64::from(self.nf);
        for d in 0..(self.nd as usize) {
            let o = self.o_dir + DIR_SIZE * d;
            let no = read_u32_le(&self.toc, o)?;
            let nl = read_u32_le(&self.toc, o + 4)?;
            let first = read_u32_le(&self.toc, o + 8)? as usize;
            let count = read_u32_le(&self.toc, o + 12)? as usize;
            if !self.name_ok(no, nl) || first.checked_add(count).is_none_or(|e| e > self.kids.len())
            {
                return Err(PolarError::InvalidInput(format!(
                    "{}: directory {d} out of bounds",
                    self.path.display()
                )));
            }
            let mut prev: Option<&[u8]> = None;
            for &k in &self.kids[first..first + count] {
                if u64::from(k) >= total {
                    return Err(PolarError::InvalidInput(format!(
                        "{}: directory {d} has a child out of range",
                        self.path.display()
                    )));
                }
                let n = self.name_bytes(k)?;
                if n.is_empty() || n.contains(&b'/') || n == b"." || n == b".." || n.contains(&0) {
                    return Err(PolarError::InvalidInput(format!(
                        "{}: bad name {:?} in directory {d}",
                        self.path.display(),
                        String::from_utf8_lossy(n)
                    )));
                }
                if let Some(p) = prev {
                    if p >= n {
                        return Err(PolarError::InvalidInput(format!(
                            "{}: directory {d}: children unsorted or not unique ({:?}, {:?})",
                            self.path.display(),
                            String::from_utf8_lossy(p),
                            String::from_utf8_lossy(n)
                        )));
                    }
                }
                prev = Some(n);
            }
        }
        Ok(())
    }

    fn check_files(&self) -> Result<()> {
        let mut extents = BTreeSet::<(u64, u64)>::new();
        for i in 0..(self.nf as usize) {
            let o = self.o_file + FILE_SIZE * i;
            let no = read_u32_le(&self.toc, o)?;
            let nl = read_u32_le(&self.toc, o + 4)?;
            let size = read_u64_le(&self.toc, o + 8)?;
            let off = read_u64_le(&self.toc, o + 16)?;
            let stored = read_u64_le(&self.toc, o + 24)?;
            let codec = self.toc[o + 64];
            let cflags = self.toc[o + 65];

            if !self.name_ok(no, nl) {
                return Err(PolarError::InvalidInput(format!(
                    "{}: file {i} name out of bounds",
                    self.path.display()
                )));
            }
            if codec != RAW && codec != ZSTD && codec != LZ4 {
                let fname = String::from_utf8_lossy(self.name_bytes(self.nd + i as u32)?);
                return Err(PolarError::InvalidInput(format!(
                    "{}: file {:?} has unknown codec {codec}",
                    self.path.display(),
                    fname
                )));
            }
            if cflags != 0 {
                let fname = String::from_utf8_lossy(self.name_bytes(self.nd + i as u32)?);
                return Err(PolarError::InvalidInput(format!(
                    "{}: file {:?} has unknown codec flags {cflags:#x}",
                    self.path.display(),
                    fname
                )));
            }
            if size == 0 {
                if stored != 0 || codec != 0 {
                    return Err(PolarError::InvalidInput(format!(
                        "{}: empty file {i} with an extent",
                        self.path.display()
                    )));
                }
                continue;
            }
            if codec == RAW && stored != size {
                return Err(PolarError::InvalidInput(format!(
                    "{}: raw file {i}: extent {stored} bytes, size {size}",
                    self.path.display()
                )));
            }
            if stored == 0
                || (!off.is_multiple_of(16) && !self.synthetic)
                || off < self.blob
                || off.checked_add(stored).is_none_or(|e| e > self.size)
            {
                return Err(PolarError::InvalidInput(format!(
                    "{}: file {i} extent out of the blob region",
                    self.path.display()
                )));
            }
            extents.insert((off, stored));
        }

        let mut end = 0u64;
        for (off, stored) in extents {
            if off < end {
                return Err(PolarError::InvalidInput(format!(
                    "{}: overlapping extents at {off:#x}",
                    self.path.display()
                )));
            }
            end = off + stored;
        }
        Ok(())
    }

    fn check_tree(&self) -> Result<()> {
        let mut state = vec![0u8; self.nd as usize]; // 0 unseen, 1 active, 2 done
        for pkg in &self.packages {
            for r in [pkg.root, pkg.exefs, pkg.romfs] {
                if r == NONE || state[r as usize] != 0 {
                    continue;
                }
                let mut stack = vec![(r, 0usize)];
                state[r as usize] = 1;
                while let Some((d, pos)) = stack.last_mut() {
                    let kids = self.dir_kids(*d)?;
                    let mut next_dir = None;
                    while *pos < kids.len() {
                        let k = kids[*pos];
                        *pos += 1;
                        if k < self.nd {
                            next_dir = Some(k);
                            break;
                        }
                    }
                    match next_dir {
                        None => {
                            state[*d as usize] = 2;
                            stack.pop();
                        }
                        Some(k) => {
                            if state[k as usize] == 1 {
                                return Err(PolarError::InvalidInput(format!(
                                    "{}: directory {k} contains itself",
                                    self.path.display()
                                )));
                            }
                            if state[k as usize] == 0 {
                                state[k as usize] = 1;
                                stack.push((k, 0));
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn dir_kids(&self, d: u32) -> Result<&[u32]> {
        let o = self.o_dir + DIR_SIZE * (d as usize);
        let first = read_u32_le(&self.toc, o + 8)? as usize;
        let count = read_u32_le(&self.toc, o + 12)? as usize;
        self.kids
            .get(first..first + count)
            .ok_or_else(|| PolarError::InvalidInput("NUP directory kids out of bounds".to_owned()))
    }

    /// Raw UTF-8/byte name of a concrete TOC node `k`.
    pub fn name_bytes(&self, k: u32) -> Result<&[u8]> {
        let o = if k < self.nd {
            self.o_dir + DIR_SIZE * (k as usize)
        } else {
            self.o_file + FILE_SIZE * ((k - self.nd) as usize)
        };
        let no = read_u32_le(&self.toc, o)? as usize;
        let nl = read_u32_le(&self.toc, o + 4)? as usize;
        self.toc
            .get(self.pool + no..self.pool + no + nl)
            .ok_or_else(|| PolarError::InvalidInput("NUP name out of pool bounds".to_owned()))
    }

    /// Decoded file record of concrete file node `k`.
    pub fn file_record(&self, k: u32) -> Result<FileRecord> {
        if k < self.nd {
            return Err(PolarError::InvalidInput("node is a directory".to_owned()));
        }
        let o = self.o_file + FILE_SIZE * ((k - self.nd) as usize);
        let size = read_u64_le(&self.toc, o + 8)?;
        let offset = read_u64_le(&self.toc, o + 16)?;
        let stored = read_u64_le(&self.toc, o + 24)?;
        let mut sha256 = [0u8; 32];
        sha256.copy_from_slice(&self.toc[o + 32..o + 64]);
        let codec = self.toc[o + 64];
        Ok(FileRecord {
            size,
            offset,
            stored,
            sha256,
            codec,
        })
    }

    pub fn is_dir(&self, node: Node) -> bool {
        match node {
            Node::Entry(k) => k < self.nd,
            _ => true,
        }
    }

    pub fn file_size(&self, node: Node) -> Result<u64> {
        match node {
            Node::Entry(k) if k >= self.nd => Ok(self.file_record(k)?.size),
            _ => Ok(0),
        }
    }

    /// Default package: highest-version `update`, else `base`.
    pub fn default_package(&self) -> Result<&Package> {
        if let Some(up) = self
            .packages
            .iter()
            .filter(|p| p.kind == UPDATE)
            .max_by_key(|p| p.version)
        {
            return Ok(up);
        }
        self.packages
            .iter()
            .find(|p| p.kind == BASE)
            .ok_or_else(|| {
                PolarError::InvalidInput(format!(
                    "{}: no update and no base package",
                    self.path.display()
                ))
            })
    }

    /// Select a package by selector (`""` = default, `"base"`, `"update/<ver>"`, `"addon/<16hex>"`).
    pub fn select(&self, selector: &str) -> Result<&Package> {
        if selector.is_empty() {
            return self.default_package();
        }
        let hits: Vec<&Package> = if selector == "base" {
            self.packages.iter().filter(|p| p.kind == BASE).collect()
        } else if let Some(ver_s) = selector.strip_prefix("update/") {
            if ver_s.is_empty() || !ver_s.bytes().all(|b| b.is_ascii_digit()) {
                return Err(PolarError::InvalidInput(format!(
                    "{selector:?} is not a package selector (base, update/<version>, addon/<16 hex digits>)"
                )));
            }
            let ver = ver_s.parse::<u32>().map_err(|_| {
                PolarError::InvalidInput(format!("{selector:?}: invalid update version"))
            })?;
            self.packages
                .iter()
                .filter(|p| p.kind == UPDATE && p.version == ver)
                .collect()
        } else if let Some(tid_s) = selector.strip_prefix("addon/") {
            if tid_s.len() != 16 || !tid_s.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(PolarError::InvalidInput(format!(
                    "{selector:?} is not a package selector (base, update/<version>, addon/<16 hex digits>)"
                )));
            }
            let tid = u64::from_str_radix(tid_s, 16).map_err(|_| {
                PolarError::InvalidInput(format!("{selector:?}: invalid addon title ID"))
            })?;
            self.packages
                .iter()
                .filter(|p| p.kind == ADDON && p.title_id == tid)
                .collect()
        } else {
            return Err(PolarError::InvalidInput(format!(
                "{selector:?} is not a package selector (base, update/<version>, addon/<16 hex digits>)"
            )));
        };

        if hits.is_empty() {
            let have: Vec<String> = self.packages.iter().filter_map(Package::selector).collect();
            let have_s = if have.is_empty() {
                "none".to_owned()
            } else {
                have.join(", ")
            };
            return Err(PolarError::InvalidInput(format!(
                "{}: no package {selector} (has: {have_s})",
                self.path.display()
            )));
        }
        if hits.len() > 1 {
            return Err(PolarError::InvalidInput(format!(
                "{}: {} packages {selector}",
                self.path.display(),
                hits.len()
            )));
        }
        Ok(hits[0])
    }

    /// Children of a directory node, sorted by UTF-8 name bytes.
    pub fn children(&self, node: Node) -> Result<Vec<(String, Node)>> {
        match node {
            Node::Root => {
                let mut out = Vec::new();
                if self.packages.iter().any(|p| p.kind == ADDON) {
                    out.push(("addon".to_owned(), Node::Addons));
                }
                if let Some(base) = self.packages.iter().find(|p| p.kind == BASE) {
                    out.push(("base".to_owned(), Node::Pkg(base.index)));
                }
                if self.packages.iter().any(|p| p.kind == UPDATE) {
                    out.push(("update".to_owned(), Node::Updates));
                }
                Ok(out)
            }
            Node::Updates | Node::Addons => {
                let want_kind = if node == Node::Updates { UPDATE } else { ADDON };
                let mut out: Vec<(String, Node)> = self
                    .packages
                    .iter()
                    .filter(|p| p.kind == want_kind)
                    .filter_map(|p| {
                        let sel = p.selector()?;
                        let (_, tail) = sel.split_once('/')?;
                        Some((tail.to_owned(), Node::Pkg(p.index)))
                    })
                    .collect();
                out.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
                Ok(out)
            }
            Node::Pkg(idx) => {
                let p = self.packages.get(idx).ok_or_else(|| {
                    PolarError::InvalidInput(format!("invalid package index {idx}"))
                })?;
                let mut map = BTreeMap::<String, Node>::new();
                for &c in self.dir_kids(p.root)? {
                    let name = String::from_utf8_lossy(self.name_bytes(c)?).into_owned();
                    map.insert(name, Node::Entry(c));
                }
                for (name, dir_idx) in [("exefs", p.exefs), ("romfs", p.romfs)] {
                    if dir_idx == NONE {
                        map.remove(name);
                    } else {
                        map.insert(name.to_owned(), Node::Entry(dir_idx));
                    }
                }
                Ok(map.into_iter().collect())
            }
            Node::Entry(k) => {
                if k >= self.nd {
                    return Err(PolarError::io(
                        format!("{} is not a directory", self.path.display()),
                        io::Error::from_raw_os_error(libc::ENOTDIR),
                    ));
                }
                let kids = self.dir_kids(k)?;
                let mut out = Vec::with_capacity(kids.len());
                for &c in kids {
                    let name = String::from_utf8_lossy(self.name_bytes(c)?).into_owned();
                    out.push((name, Node::Entry(c)));
                }
                Ok(out)
            }
        }
    }

    /// Look up one child by exact name inside directory node `node`.
    pub fn lookup(&self, node: Node, name: &str) -> Result<Option<Node>> {
        if let Node::Entry(k) = node {
            if k >= self.nd {
                return Err(PolarError::io(
                    format!("{} is not a directory", self.path.display()),
                    io::Error::from_raw_os_error(libc::ENOTDIR),
                ));
            }
            let want = name.as_bytes();
            let kids = self.dir_kids(k)?;
            let mut lo = 0usize;
            let mut hi = kids.len();
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let cur = self.name_bytes(kids[mid])?;
                if cur < want {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo < kids.len() && self.name_bytes(kids[lo])? == want {
                return Ok(Some(Node::Entry(kids[lo])));
            }
            return Ok(None);
        }
        let kids = self.children(node)?;
        Ok(kids.into_iter().find(|(n, _)| n == name).map(|(_, c)| c))
    }

    /// Resolve a relative inner path starting from `start`.
    pub fn find(&self, inner: &str, start: Node) -> Result<Node> {
        let mut cur = start;
        for part in inner.split('/') {
            if part.is_empty() || part == "." {
                continue;
            }
            cur = self.lookup(cur, part)?.ok_or_else(|| {
                PolarError::io(
                    format!("no such file in the NUP: {}:{inner}", self.path.display()),
                    io::Error::new(io::ErrorKind::NotFound, "no such file in the NUP"),
                )
            })?;
        }
        Ok(cur)
    }

    /// Resolve `<file>.nup:<rest>` to a `Node`.
    pub fn node(&self, rest: &str) -> Result<Node> {
        let rest = rest.trim_matches('/');
        if rest.is_empty() {
            return Ok(Node::Root);
        }
        if let Some((selector, tail)) = parse_selector_prefix(rest) {
            let pkg = self.select(selector).map_err(|e| {
                PolarError::io(
                    format!("{}:{rest}: {e}", self.path.display()),
                    io::Error::new(io::ErrorKind::NotFound, e.to_string()),
                )
            })?;
            return self.find(tail, Node::Pkg(pkg.index));
        }
        let found = self.find(rest, Node::Root)?;
        if matches!(found, Node::Root | Node::Updates | Node::Addons) {
            return Ok(found);
        }
        Err(PolarError::io(
            format!("not a package selector: {}:{rest}", self.path.display()),
            io::Error::new(io::ErrorKind::NotFound, "not a package selector"),
        ))
    }

    /// Walk all directories top-down under `start` in deterministic order, returning
    /// `(relative_dir_path, dir_names, file_names)`.
    pub fn walk(&self, start: Node) -> Result<Vec<WalkDirEntry>> {
        let mut result = Vec::new();
        let mut stack = vec![(String::new(), start)];
        while let Some((rel, dir)) = stack.pop() {
            let kids = self.children(dir)?;
            let mut dirs = Vec::new();
            let mut files = Vec::new();
            for (name, child) in &kids {
                if self.is_dir(*child) {
                    dirs.push(name.clone());
                } else {
                    files.push(name.clone());
                }
            }
            result.push((rel.clone(), dirs, files));
            for (name, child) in kids.into_iter().rev() {
                if self.is_dir(child) {
                    let sub = if rel.is_empty() {
                        name
                    } else {
                        format!("{rel}/{name}")
                    };
                    stack.push((sub, child));
                }
            }
        }
        Ok(result)
    }

    /// File record for a file node, plus a duplicated non-owning OS file descriptor.
    pub fn raw_file_handle(&self, node: Node) -> Result<(FileRecord, OwnedFd)> {
        let k = match node {
            Node::Entry(k) if k >= self.nd => k,
            _ => {
                return Err(PolarError::io(
                    format!("{} is a directory", self.path.display()),
                    io::Error::from_raw_os_error(libc::EISDIR),
                ));
            }
        };
        let rec = self.file_record(k)?;
        let fd = open_dup_fd(&self.path, &self.env)?;
        Ok((rec, fd))
    }

    /// Underlying container stat `(size, mtime_ns)`.
    pub fn container_stat(&self) -> NupStat {
        self.stat
    }

    /// Read all bytes of file node `node`.
    pub fn read_node(&self, node: Node) -> Result<Vec<u8>> {
        let k = match node {
            Node::Entry(k) if k >= self.nd => k,
            _ => {
                return Err(PolarError::io(
                    format!("{} is a directory", self.path.display()),
                    io::Error::from_raw_os_error(libc::EISDIR),
                ));
            }
        };
        let rec = self.file_record(k)?;
        let out_len = usize::try_from(rec.size).map_err(|_| {
            PolarError::InvalidInput("file too large to read into memory".to_owned())
        })?;
        let mut out = Vec::with_capacity(out_len);
        self.stream_node(node, |chunk| {
            out.extend_from_slice(chunk);
            Ok(())
        })?;
        Ok(out)
    }

    /// Read at most the first `max_bytes` of file node `node` without decompressing
    /// the entire file for ZSTD or LZ4B extents.
    pub fn read_prefix(&self, node: Node, max_bytes: usize) -> Result<Vec<u8>> {
        let k = match node {
            Node::Entry(k) if k >= self.nd => k,
            _ => {
                return Err(PolarError::io(
                    format!("{} is a directory", self.path.display()),
                    io::Error::from_raw_os_error(libc::EISDIR),
                ));
            }
        };
        let rec = self.file_record(k)?;
        let want = usize::try_from(rec.size.min(max_bytes as u64)).unwrap_or(max_bytes);
        if want == 0 {
            return Ok(Vec::new());
        }
        let fd = open_dup_fd(&self.path, &self.env)?;
        match rec.codec {
            RAW => {
                let mut buf = vec![0u8; want];
                nsp::pread_exact(
                    fd.as_raw_fd(),
                    &mut buf,
                    rec.offset,
                    &self.path.display().to_string(),
                )?;
                Ok(buf)
            }
            ZSTD => {
                let fname = String::from_utf8_lossy(self.name_bytes(k)?).into_owned();
                let slice_reader = PreadSlice::new(fd.as_raw_fd(), rec.offset, rec.stored);
                let mut dec = zstd::stream::read::Decoder::new(slice_reader)
                    .map_err(|e| self.zstd_refused(fd.as_raw_fd(), rec, &fname, &e))?;
                let mut out = vec![0u8; want];
                let mut filled = 0usize;
                while filled < want {
                    match dec.read(&mut out[filled..]) {
                        Ok(0) => {
                            return Err(PolarError::InvalidInput(format!(
                                "{}: zstd extent at {:#x} gives {filled} bytes, its record says {}",
                                self.path.display(),
                                rec.offset,
                                rec.size
                            )));
                        }
                        Ok(n) => filled += n,
                        Err(e) => return Err(self.zstd_refused(fd.as_raw_fd(), rec, &fname, &e)),
                    }
                }
                Ok(out)
            }
            LZ4 => self.read_lz4b_range(fd.as_raw_fd(), rec, 0, want),
            other => Err(PolarError::InvalidInput(format!(
                "{}: unknown codec {other}",
                self.path.display()
            ))),
        }
    }

    /// Stream file node `node` in bounded chunks to `on_chunk`, validating exact
    /// uncompressed length.
    pub fn stream_node<F>(&self, node: Node, mut on_chunk: F) -> Result<()>
    where
        F: FnMut(&[u8]) -> Result<()>,
    {
        let k = match node {
            Node::Entry(k) if k >= self.nd => k,
            _ => {
                return Err(PolarError::io(
                    format!("{} is a directory", self.path.display()),
                    io::Error::from_raw_os_error(libc::EISDIR),
                ));
            }
        };
        let rec = self.file_record(k)?;
        if rec.size == 0 {
            return Ok(());
        }
        let fd = open_dup_fd(&self.path, &self.env)?;
        match rec.codec {
            RAW => {
                let mut rem = rec.size;
                let mut at = rec.offset;
                let mut buf = vec![
                    0u8;
                    usize::try_from(rem.min(VERIFY_CHUNK as u64))
                        .unwrap_or(VERIFY_CHUNK)
                ];
                while rem > 0 {
                    let take = usize::try_from(rem.min(buf.len() as u64)).unwrap_or(buf.len());
                    nsp::pread_exact(
                        fd.as_raw_fd(),
                        &mut buf[..take],
                        at,
                        &self.path.display().to_string(),
                    )?;
                    on_chunk(&buf[..take])?;
                    at += take as u64;
                    rem -= take as u64;
                }
                Ok(())
            }
            ZSTD => {
                let fname = String::from_utf8_lossy(self.name_bytes(k)?).into_owned();
                let slice_reader = PreadSlice::new(fd.as_raw_fd(), rec.offset, rec.stored);
                let mut dec = zstd::stream::read::Decoder::new(slice_reader)
                    .map_err(|e| self.zstd_refused(fd.as_raw_fd(), rec, &fname, &e))?;
                let mut buf = vec![0u8; 64 << 10];
                let mut total = 0u64;
                loop {
                    let n = dec
                        .read(&mut buf)
                        .map_err(|e| self.zstd_refused(fd.as_raw_fd(), rec, &fname, &e))?;
                    if n == 0 {
                        break;
                    }
                    total += n as u64;
                    if total > rec.size {
                        return Err(PolarError::InvalidInput(format!(
                            "{}: zstd extent at {:#x} gives {total} bytes, its record says {}",
                            self.path.display(),
                            rec.offset,
                            rec.size
                        )));
                    }
                    on_chunk(&buf[..n])?;
                }
                if total != rec.size {
                    return Err(PolarError::InvalidInput(format!(
                        "{}: zstd extent at {:#x} gives {total} bytes, its record says {}",
                        self.path.display(),
                        rec.offset,
                        rec.size
                    )));
                }
                Ok(())
            }
            LZ4 => self.stream_lz4b(fd.as_raw_fd(), rec, on_chunk),
            other => Err(PolarError::InvalidInput(format!(
                "{}: unknown codec {other}",
                self.path.display()
            ))),
        }
    }

    fn zstd_refused(&self, fd: RawFd, rec: FileRecord, name: &str, err: &io::Error) -> PolarError {
        let peek_len = usize::try_from(rec.stored.min(16)).unwrap_or(0);
        let mut head = vec![0u8; peek_len];
        let got_head = peek_len > 0
            && nsp::pread_exact(fd, &mut head, rec.offset, &self.path.display().to_string())
                .is_ok();
        let held = if got_head && head.len() >= 4 && &head[..4] == ZSTD_MAGIC {
            "a zstd frame damaged after its start".to_owned()
        } else if got_head && !head.is_empty() && head.iter().all(|&b| b == 0) {
            "zeros, not a zstd frame".to_owned()
        } else {
            let hex: Vec<String> = head.iter().map(|b| format!("{b:02x}")).collect();
            format!("bytes that are not a zstd frame ({})", hex.join(" "))
        };
        let what = if name.is_empty() {
            String::new()
        } else {
            format!("{name:?}, ")
        };
        PolarError::InvalidInput(format!(
            "{}: {what}zstd extent at {:#x} ({} bytes): {err}: the extent holds {held}. The .nup is damaged: copy it again from the computer that made it (check it there with `nup verify`), or make it again",
            self.path.display(),
            rec.offset,
            rec.stored
        ))
    }

    fn parse_lz4b_header(&self, fd: RawFd, rec: FileRecord) -> Result<(u64, Vec<u64>)> {
        let what = format!(
            "{}: LZ4B extent at {:#x} ({} bytes): ",
            self.path.display(),
            rec.offset,
            rec.stored
        );
        if rec.stored < 16 {
            return Err(PolarError::InvalidInput(format!(
                "{what}shorter than its header"
            )));
        }
        let mut head = [0u8; 16];
        nsp::pread_exact(fd, &mut head, rec.offset, &self.path.display().to_string())?;
        if &head[..4] != LZ4B_MAGIC {
            let hex: Vec<String> = head.iter().map(|b| format!("{b:02x}")).collect();
            return Err(PolarError::InvalidInput(format!(
                "{what}not an LZ4B extent (holds {})",
                hex.join(" ")
            )));
        }
        let shift = read_u32_le(&head, 4)?;
        let count = u64::from(read_u32_le(&head, 8)?);
        let bs = if (8..=24).contains(&shift) {
            1u64 << shift
        } else {
            0
        };
        if bs == 0 || count != rec.size.div_ceil(bs) {
            return Err(PolarError::InvalidInput(format!(
                "{what}header block shift {shift}, block count {count} for {} bytes",
                rec.size
            )));
        }
        let idx_bytes = (count + 1)
            .checked_mul(8)
            .and_then(|n| n.checked_add(16))
            .ok_or_else(|| PolarError::InvalidInput(format!("{what}block index overflow")))?;
        if rec.stored < idx_bytes {
            return Err(PolarError::InvalidInput(format!(
                "{what}shorter than its block index"
            )));
        }
        let raw_len = usize::try_from((count + 1) * 8)
            .map_err(|_| PolarError::InvalidInput(format!("{what}block index too large")))?;
        let mut raw = vec![0u8; raw_len];
        nsp::pread_exact(
            fd,
            &mut raw,
            rec.offset + 16,
            &self.path.display().to_string(),
        )?;
        let mut idx = Vec::with_capacity((count + 1) as usize);
        for i in 0..=(count as usize) {
            idx.push(read_u64_le(&raw, i * 8)?);
        }
        if idx.first().copied() != Some(idx_bytes)
            || idx.last().copied() != Some(rec.stored)
            || idx.windows(2).any(|w| w[0] > w[1])
        {
            return Err(PolarError::InvalidInput(format!(
                "{what}block index does not span the extent"
            )));
        }
        Ok((bs, idx))
    }

    fn decode_lz4b_block(
        &self,
        fd: RawFd,
        rec: FileRecord,
        bs: u64,
        idx: &[u64],
        i: usize,
    ) -> Result<Vec<u8>> {
        let raw_len = usize::try_from(bs.min(rec.size - (i as u64) * bs))
            .map_err(|_| PolarError::InvalidInput("LZ4B block length overflow".to_owned()))?;
        let clen = usize::try_from(idx[i + 1] - idx[i])
            .map_err(|_| PolarError::InvalidInput("LZ4B compressed block too large".to_owned()))?;
        let mut comp = vec![0u8; clen];
        nsp::pread_exact(
            fd,
            &mut comp,
            rec.offset + idx[i],
            &self.path.display().to_string(),
        )?;
        let data = match lz4_flex::block::decompress(&comp, raw_len) {
            Ok(d) => d,
            Err(_) => {
                if clen == raw_len {
                    comp
                } else {
                    return Err(PolarError::InvalidInput(format!(
                        "{}: LZ4B block {i} at {:#x} ({clen} bytes) does not decompress as LZ4 to {raw_len} bytes",
                        self.path.display(),
                        rec.offset + idx[i]
                    )));
                }
            }
        };
        if data.len() != raw_len {
            return Err(PolarError::InvalidInput(format!(
                "{}: LZ4B block {i} gives {} bytes, its index says {raw_len}",
                self.path.display(),
                data.len()
            )));
        }
        Ok(data)
    }

    fn read_lz4b_range(
        &self,
        fd: RawFd,
        rec: FileRecord,
        start_pos: u64,
        want: usize,
    ) -> Result<Vec<u8>> {
        let (bs, idx) = self.parse_lz4b_header(fd, rec)?;
        let mut out = Vec::with_capacity(want);
        let mut pos = start_pos;
        while out.len() < want {
            let blk_i = usize::try_from(pos / bs).unwrap_or(0);
            let at = usize::try_from(pos % bs).unwrap_or(0);
            let blk = self.decode_lz4b_block(fd, rec, bs, &idx, blk_i)?;
            let take = (want - out.len()).min(blk.len() - at);
            out.extend_from_slice(&blk[at..at + take]);
            pos += take as u64;
        }
        Ok(out)
    }

    fn stream_lz4b<F>(&self, fd: RawFd, rec: FileRecord, mut on_chunk: F) -> Result<()>
    where
        F: FnMut(&[u8]) -> Result<()>,
    {
        let (bs, idx) = self.parse_lz4b_header(fd, rec)?;
        let count = idx.len().saturating_sub(1);
        for i in 0..count {
            let blk = self.decode_lz4b_block(fd, rec, bs, &idx, i)?;
            on_chunk(&blk)?;
        }
        Ok(())
    }

    /// Verify a file node's SHA-256 using streaming decompression (constant RAM).
    pub fn verify_node(&self, node: Node) -> Result<bool> {
        if self.synthetic {
            return Ok(true);
        }
        let k = match node {
            Node::Entry(k) if k >= self.nd => k,
            _ => return Ok(true),
        };
        let expected = self.file_record(k)?.sha256;
        let mut hasher = Sha256::new();
        self.stream_node(node, |chunk| {
            hasher.update(chunk);
            Ok(())
        })?;
        let actual: [u8; 32] = hasher.finalize().into();
        Ok(actual == expected)
    }

    /// Collect all file nodes under `top` matching `nup.py verify` traversal order.
    pub fn collect_verify_nodes(&self, top: Node) -> Result<Vec<Node>> {
        if !self.is_dir(top) {
            return Ok(vec![top]);
        }
        let mut nodes = Vec::new();
        let mut stack = vec![top];
        while let Some(d) = stack.pop() {
            for (_, c) in self.children(d)? {
                if self.is_dir(c) {
                    stack.push(c);
                } else {
                    nodes.push(c);
                }
            }
        }
        Ok(nodes)
    }

    /// Format the `nup.py packages` output lines.
    pub fn format_packages(&self) -> Vec<String> {
        self.packages
            .iter()
            .map(|p| {
                let sel = p
                    .selector()
                    .or_else(|| kind_name(p.kind).map(str::to_owned))
                    .unwrap_or_else(|| p.kind.to_string());
                let exefs = if p.exefs != NONE { "yes" } else { "no" };
                let romfs = if p.romfs != NONE { "yes" } else { "no" };
                let standalone = if (p.flags & 1) != 0 {
                    "\tstandalone"
                } else {
                    ""
                };
                format!(
                    "{sel}\t{:016X}\tv{}\texefs={exefs}\tromfs={romfs}{standalone}",
                    p.title_id, p.version
                )
            })
            .collect()
    }
}

/// Resolve a bare `<file>.nup` or `<file>.nup:<selector>` to `<file>.nup:<selector>/romfs`.
pub fn default_romfs(path: &str, env: &EnvOverlay) -> Result<String> {
    match split_virtual(path) {
        None => {
            if (path.ends_with(".nup") || path.ends_with(".nsp")) && is_nup(path, env) {
                let n = Nup::open_with_env(path, env)?;
                let sel = n.default_package()?.selector().ok_or_else(|| {
                    PolarError::InvalidInput("default package has no selector".to_owned())
                })?;
                return Ok(format!("{path}:{sel}/romfs"));
            }
            Ok(path.to_owned())
        }
        Some((file, rest)) => {
            if rest.is_empty() && is_nup(&file, env) {
                let n = Nup::open_with_env(&file, env)?;
                let sel = n.default_package()?.selector().ok_or_else(|| {
                    PolarError::InvalidInput("default package has no selector".to_owned())
                })?;
                return Ok(format!("{file}:{sel}/romfs"));
            }
            if let Some((sel, tail)) = parse_selector_prefix(&rest) {
                if tail.is_empty() && is_nup(&file, env) {
                    return Ok(format!("{file}:{sel}/romfs"));
                }
            }
            Ok(path.to_owned())
        }
    }
}

fn parse_selector_prefix(rest: &str) -> Option<(&str, &str)> {
    if rest == "base" {
        return Some(("base", ""));
    }
    if let Some(tail) = rest.strip_prefix("base/") {
        return Some(("base", tail));
    }
    if let Some(after) = rest.strip_prefix("update/") {
        let (ver, tail) = match after.split_once('/') {
            Some((v, t)) => (v, t),
            None => (after, ""),
        };
        if !ver.is_empty() && ver.bytes().all(|b| b.is_ascii_digit()) {
            let sel_len = "update/".len() + ver.len();
            return Some((&rest[..sel_len], tail));
        }
    }
    if let Some(after) = rest.strip_prefix("addon/") {
        let (tid, tail) = match after.split_once('/') {
            Some((t, r)) => (t, r),
            None => (after, ""),
        };
        if tid.len() == 16 && tid.bytes().all(|b| b.is_ascii_hexdigit()) {
            let sel_len = "addon/".len() + tid.len();
            return Some((&rest[..sel_len], tail));
        }
    }
    None
}

/// Bounded `Read` adapter backed by `libc::pread` over a single extent slice.
struct PreadSlice {
    fd: RawFd,
    start: u64,
    len: u64,
    pos: u64,
}

impl PreadSlice {
    fn new(fd: RawFd, start: u64, len: u64) -> Self {
        Self {
            fd,
            start,
            len,
            pos: 0,
        }
    }
}

impl Read for PreadSlice {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let rem = self.len.saturating_sub(self.pos);
        if rem == 0 || buf.is_empty() {
            return Ok(0);
        }
        let want = usize::try_from(rem.min(buf.len() as u64)).unwrap_or(buf.len());
        let off = libc::off_t::try_from(self.start + self.pos)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "pread offset overflow"))?;
        loop {
            // SAFETY: `buf.as_mut_ptr()` is valid for `want` bytes.
            let n = unsafe { libc::pread(self.fd, buf.as_mut_ptr().cast(), want, off) };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            let got = usize::try_from(n).unwrap_or(0);
            self.pos += got as u64;
            return Ok(got);
        }
    }
}

fn read_u16_le(b: &[u8], off: usize) -> Result<u16> {
    let s = b
        .get(off..off + 2)
        .ok_or_else(|| PolarError::InvalidInput("truncated u16 in NUP".to_owned()))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(b: &[u8], off: usize) -> Result<u32> {
    let s = b
        .get(off..off + 4)
        .ok_or_else(|| PolarError::InvalidInput("truncated u32 in NUP".to_owned()))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64_le(b: &[u8], off: usize) -> Result<u64> {
    let s = b
        .get(off..off + 8)
        .ok_or_else(|| PolarError::InvalidInput("truncated u64 in NUP".to_owned()))?;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    /// Build a minimal valid NUP file with 3 files: raw, zstd, and LZ4B.
    pub(crate) fn build_test_nup() -> Vec<u8> {
        let raw_payload = b"hello raw nup world";
        let zstd_payload = b"hello zstd compressed payload repeated repeated repeated!";
        let zstd_comp = zstd::bulk::compress(zstd_payload, 1).unwrap();

        let lz4_payload = b"hello lz4b payload block data! hello lz4b payload block data!";
        let lz4_blk = lz4_flex::block::compress(lz4_payload);
        let mut lz4b_ext = Vec::new();
        lz4b_ext.extend_from_slice(LZ4B_MAGIC);
        lz4b_ext.extend_from_slice(&12u32.to_le_bytes()); // block shift 12 -> 4096
        lz4b_ext.extend_from_slice(&1u32.to_le_bytes()); // 1 block
        lz4b_ext.extend_from_slice(&0u32.to_le_bytes());
        let data_start = 16u64 + 16u64;
        lz4b_ext.extend_from_slice(&data_start.to_le_bytes());
        lz4b_ext.extend_from_slice(&(data_start + lz4_blk.len() as u64).to_le_bytes());
        lz4b_ext.extend_from_slice(&lz4_blk);

        // Names: "", "romfs", "a_raw.txt", "b_zstd.txt", "c_lz4.txt"
        let mut pool = Vec::new();
        let mut add_name = |s: &str| -> (u32, u32) {
            let off = pool.len() as u32;
            pool.extend_from_slice(s.as_bytes());
            (off, s.len() as u32)
        };
        let n_empty = add_name("");
        let n_romfs = add_name("romfs");
        let n_raw = add_name("a_raw.txt");
        let n_zstd = add_name("b_zstd.txt");
        let n_lz4 = add_name("c_lz4.txt");

        let nd = 2u32; // 0 = root, 1 = romfs
        let nf = 3u32; // files 0, 1, 2
        let kids = [1u32, nd, nd + 1, nd + 2];

        let o_pkg = TOC_SIZE;
        let o_dir = o_pkg + PKG_SIZE;
        let o_file = o_dir + DIR_SIZE * (nd as usize);
        let o_kids = o_file + FILE_SIZE * (nf as usize);
        let o_pool = o_kids + 4 * kids.len();
        let toc_size = o_pool + pool.len();

        let blob = ((SB_SIZE + toc_size) + 15) & !15;
        let off_raw = blob as u64;
        let off_zstd = ((off_raw as usize + raw_payload.len() + 15) & !15) as u64;
        let off_lz4 = ((off_zstd as usize + zstd_comp.len() + 15) & !15) as u64;
        let fsize = off_lz4 + lz4b_ext.len() as u64;

        let mut toc = vec![0u8; toc_size];
        toc[0..4].copy_from_slice(TOC_MAGIC);
        toc[4..8].copy_from_slice(&1u32.to_le_bytes());
        toc[8..16].copy_from_slice(&u64::from(nd).to_le_bytes());
        toc[16..24].copy_from_slice(&u64::from(nf).to_le_bytes());
        toc[24..32].copy_from_slice(&(o_pool as u64).to_le_bytes());
        toc[32..40].copy_from_slice(&(pool.len() as u64).to_le_bytes());

        // Package 0 (base)
        toc[o_pkg..o_pkg + 8].copy_from_slice(&0x0100_5270_232F_2000u64.to_le_bytes());
        toc[o_pkg + 8..o_pkg + 12].copy_from_slice(&0u32.to_le_bytes()); // root
        toc[o_pkg + 12..o_pkg + 16].copy_from_slice(&NONE.to_le_bytes()); // exefs
        toc[o_pkg + 16..o_pkg + 20].copy_from_slice(&1u32.to_le_bytes()); // romfs
        toc[o_pkg + 20..o_pkg + 24].copy_from_slice(&0u32.to_le_bytes()); // version
        toc[o_pkg + 24] = BASE;

        // Dir 0 (root): 1 child (dir 1)
        toc[o_dir..o_dir + 4].copy_from_slice(&n_empty.0.to_le_bytes());
        toc[o_dir + 4..o_dir + 8].copy_from_slice(&n_empty.1.to_le_bytes());
        toc[o_dir + 8..o_dir + 12].copy_from_slice(&0u32.to_le_bytes());
        toc[o_dir + 12..o_dir + 16].copy_from_slice(&1u32.to_le_bytes());

        // Dir 1 (romfs): 3 children (files 0, 1, 2)
        let d1 = o_dir + DIR_SIZE;
        toc[d1..d1 + 4].copy_from_slice(&n_romfs.0.to_le_bytes());
        toc[d1 + 4..d1 + 8].copy_from_slice(&n_romfs.1.to_le_bytes());
        toc[d1 + 8..d1 + 12].copy_from_slice(&1u32.to_le_bytes());
        toc[d1 + 12..d1 + 16].copy_from_slice(&3u32.to_le_bytes());

        let file_specs = [
            (
                n_raw,
                raw_payload.as_slice(),
                off_raw,
                raw_payload.len() as u64,
                RAW,
            ),
            (
                n_zstd,
                zstd_payload.as_slice(),
                off_zstd,
                zstd_comp.len() as u64,
                ZSTD,
            ),
            (
                n_lz4,
                lz4_payload.as_slice(),
                off_lz4,
                lz4b_ext.len() as u64,
                LZ4,
            ),
        ];
        for (i, ((no, nl), orig, off, stored, codec)) in file_specs.iter().enumerate() {
            let fo = o_file + FILE_SIZE * i;
            let sha: [u8; 32] = Sha256::digest(orig).into();
            toc[fo..fo + 4].copy_from_slice(&no.to_le_bytes());
            toc[fo + 4..fo + 8].copy_from_slice(&nl.to_le_bytes());
            toc[fo + 8..fo + 16].copy_from_slice(&(orig.len() as u64).to_le_bytes());
            toc[fo + 16..fo + 24].copy_from_slice(&off.to_le_bytes());
            toc[fo + 24..fo + 32].copy_from_slice(&stored.to_le_bytes());
            toc[fo + 32..fo + 64].copy_from_slice(&sha);
            toc[fo + 64] = *codec;
        }

        for (i, &k) in kids.iter().enumerate() {
            toc[o_kids + 4 * i..o_kids + 4 * i + 4].copy_from_slice(&k.to_le_bytes());
        }
        toc[o_pool..].copy_from_slice(&pool);

        let toc_sha: [u8; 32] = Sha256::digest(&toc).into();
        let mut out = vec![0u8; fsize as usize];
        out[0..4].copy_from_slice(MAGIC);
        out[4..6].copy_from_slice(&(SB_SIZE as u16).to_le_bytes());
        out[6..8].copy_from_slice(&1u16.to_le_bytes());
        out[8..16].copy_from_slice(&(SB_SIZE as u64).to_le_bytes());
        out[16..24].copy_from_slice(&(toc.len() as u64).to_le_bytes());
        out[24..56].copy_from_slice(&toc_sha);
        out[56..64].copy_from_slice(&(blob as u64).to_le_bytes());
        out[64..72].copy_from_slice(&fsize.to_le_bytes());
        out[72..76].copy_from_slice(&1u32.to_le_bytes());
        out[SB_SIZE..SB_SIZE + toc.len()].copy_from_slice(&toc);
        out[off_raw as usize..off_raw as usize + raw_payload.len()].copy_from_slice(raw_payload);
        out[off_zstd as usize..off_zstd as usize + zstd_comp.len()].copy_from_slice(&zstd_comp);
        out[off_lz4 as usize..off_lz4 as usize + lz4b_ext.len()].copy_from_slice(&lz4b_ext);
        out
    }

    #[test]
    fn reads_raw_zstd_lz4_and_verifies_sha256() {
        let bytes = build_test_nup();
        let mut tmp = NamedTempFile::new().unwrap();
        tmp.write_all(&bytes).unwrap();
        tmp.flush().unwrap();

        let nup = Nup::open(tmp.path()).unwrap();
        assert_eq!(nup.packages.len(), 1);
        assert_eq!(
            nup.format_packages(),
            vec!["base\t01005270232F2000\tv0\texefs=no\tromfs=yes"]
        );

        let raw_node = nup.node("base/romfs/a_raw.txt").unwrap();
        let zstd_node = nup.node("base/romfs/b_zstd.txt").unwrap();
        let lz4_node = nup.node("base/romfs/c_lz4.txt").unwrap();

        assert_eq!(nup.read_node(raw_node).unwrap(), b"hello raw nup world");
        assert_eq!(nup.read_prefix(zstd_node, 10).unwrap(), b"hello zstd");
        assert_eq!(
            nup.read_node(zstd_node).unwrap(),
            b"hello zstd compressed payload repeated repeated repeated!"
        );
        assert_eq!(nup.read_prefix(lz4_node, 10).unwrap(), b"hello lz4b");
        assert_eq!(
            nup.read_node(lz4_node).unwrap(),
            b"hello lz4b payload block data! hello lz4b payload block data!"
        );

        for k in nup.collect_verify_nodes(Node::Root).unwrap() {
            assert!(nup.verify_node(k).unwrap());
        }
    }

    #[test]
    fn dm_nup_fd_is_non_owning_and_works_on_standin_path() {
        let bytes = build_test_nup();
        let mut tmp = NamedTempFile::new().unwrap();
        tmp.write_all(&bytes).unwrap();
        tmp.flush().unwrap();

        let caller_file = File::open(tmp.path()).unwrap();
        let raw_fd = caller_file.as_raw_fd();
        let standin = PathBuf::from("/nonexistent/saf/picked/game.nup");

        let env = EnvOverlay::from_pairs([format!("DM_NUP_FD={raw_fd}:{}", standin.display())]);
        assert!(is_nup(&standin, &env));

        {
            let nup = Nup::open_with_env(&standin, &env).unwrap();
            let node = nup.node("base/romfs/a_raw.txt").unwrap();
            assert_eq!(nup.read_node(node).unwrap(), b"hello raw nup world");
        }

        // Caller's original fd MUST still be open and readable after Nup drops!
        let mut magic = [0u8; 4];
        nsp::pread_exact(raw_fd, &mut magic, 0, "caller_fd").unwrap();
        assert_eq!(&magic, MAGIC);
    }
}
