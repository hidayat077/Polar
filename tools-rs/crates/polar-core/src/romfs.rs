//! Unified read-only virtual filesystem across plain folders, `DMROMFS1` images,
//! and `.nup`/`.nsp` packages (port of `dm/tools/romfs.py`).

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use crate::env::EnvOverlay;
use crate::error::{PolarError, Result};
use crate::nsp;
use crate::nup::{self, Node, Nup};

pub const MAGIC: &[u8; 8] = b"DMROMFS1";
pub const HEAD_SIZE: usize = 32;
pub const ENT_SIZE: usize = 24;

/// Decoded entry in a `DMROMFS1` RomFS image index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageEntry {
    /// For a directory: first child index; for a file: data offset in the image.
    pub a: u64,
    /// For a directory: number of children; for a file: byte length.
    pub b: u64,
    pub name_off: u32,
    pub name_len: u16,
    /// `0` = directory, `1` = file.
    pub kind: u8,
    pub flags: u8,
}

impl ImageEntry {
    pub fn is_dir(&self) -> bool {
        self.kind == 0
    }
    pub fn is_file(&self) -> bool {
        self.kind == 1
    }
}

/// Validated read-only `DMROMFS1` image reader.
pub struct Image {
    pub path: PathBuf,
    pub size: u64,
    pub count: usize,
    pub pool: usize,
    index: Vec<u8>,
}

impl Image {
    /// Check whether `path` begins with the `DMROMFS1` magic header.
    pub fn is_image(path: impl AsRef<Path>) -> bool {
        let Ok(mut f) = File::open(path.as_ref()) else {
            return false;
        };
        let mut buf = [0u8; 8];
        f.read_exact(&mut buf).is_ok() && &buf == MAGIC
    }

    /// Open and validate a `DMROMFS1` image file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let p = path.as_ref();
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("/"))
                .join(p)
        };
        let label = p.display().to_string();
        let mut f = File::open(&abs).map_err(|e| PolarError::io(format!("opening {label}"), e))?;
        let file_size = f
            .metadata()
            .map_err(|e| PolarError::io(format!("stating {label}"), e))?
            .len();

        let mut head = [0u8; HEAD_SIZE];
        if f.read_exact(&mut head).is_err() {
            return Err(PolarError::InvalidInput(format!(
                "invalid RomFS image header: {label}"
            )));
        }
        let off = read_u64_le(&head, 8)?;
        let idx_size = read_u64_le(&head, 16)?;
        let count_u64 = read_u64_le(&head, 24)?;

        if &head[..8] != MAGIC
            || count_u64 == 0
            || count_u64 > 0xFFFF_FFFF
            || (off as usize) < HEAD_SIZE
            || off > file_size
            || idx_size != file_size - off
            || count_u64 > idx_size / (ENT_SIZE as u64)
        {
            return Err(PolarError::InvalidInput(format!(
                "invalid RomFS image header: {label}"
            )));
        }

        let idx_len = usize::try_from(idx_size)
            .map_err(|_| PolarError::InvalidInput(format!("RomFS index too large: {label}")))?;
        let mut index = vec![0u8; idx_len];
        f.seek(SeekFrom::Start(off))
            .map_err(|e| PolarError::io(format!("seeking index in {label}"), e))?;
        f.read_exact(&mut index)
            .map_err(|_| PolarError::InvalidInput(format!("incomplete RomFS image: {label}")))?;

        let count = usize::try_from(count_u64).unwrap_or(0);
        let pool = count * ENT_SIZE;

        let img = Self {
            path: abs,
            size: file_size,
            count,
            pool,
            index,
        };

        let mut next_child = 1usize;
        for k in 0..count {
            let e = img.entry(k)?;
            let name_end = (e.name_off as usize).checked_add(usize::from(e.name_len));
            if name_end.is_none_or(|ne| ne > idx_len - pool)
                || e.kind > 1
                || e.flags > e.kind
                || (k == 0 && (e.kind != 0 || e.name_len != 0))
            {
                return Err(PolarError::InvalidInput(format!(
                    "invalid RomFS image entry {k}: {label}"
                )));
            }
            let name = img.name_bytes(k)?;
            if k != 0
                && (e.name_len == 0
                    || e.name_len > 0x300
                    || name.contains(&0)
                    || name.contains(&b'/')
                    || name == b"."
                    || name == b"..")
            {
                return Err(PolarError::InvalidInput(format!(
                    "invalid RomFS image name: {label}"
                )));
            }
            if e.is_file() {
                if (e.a as usize) < HEAD_SIZE || e.a > off || e.b > off - e.a {
                    return Err(PolarError::InvalidInput(format!(
                        "invalid RomFS image file range: {label}"
                    )));
                }
            } else {
                let a = usize::try_from(e.a).unwrap_or(usize::MAX);
                let b = usize::try_from(e.b).unwrap_or(usize::MAX);
                if a != next_child || a <= k || a > count || b > count - a {
                    return Err(PolarError::InvalidInput(format!(
                        "invalid RomFS image tree: {label}"
                    )));
                }
                next_child += b;
            }
        }
        if next_child != count {
            return Err(PolarError::InvalidInput(format!(
                "unreachable RomFS image entries: {label}"
            )));
        }
        for k in 0..count {
            let e = img.entry(k)?;
            if e.is_dir() {
                let a = e.a as usize;
                let b = e.b as usize;
                for j in (a + 1)..(a + b) {
                    if img.name_bytes(j - 1)? >= img.name_bytes(j)? {
                        return Err(PolarError::InvalidInput(format!(
                            "unsorted or duplicate RomFS image names: {label}"
                        )));
                    }
                }
            }
        }

        Ok(img)
    }

    pub fn entry(&self, k: usize) -> Result<ImageEntry> {
        let o = k
            .checked_mul(ENT_SIZE)
            .ok_or_else(|| PolarError::InvalidInput("RomFS entry index overflow".to_owned()))?;
        let s = self
            .index
            .get(o..o + ENT_SIZE)
            .ok_or_else(|| PolarError::InvalidInput("RomFS entry out of bounds".to_owned()))?;
        Ok(ImageEntry {
            a: read_u64_le(s, 0)?,
            b: read_u64_le(s, 8)?,
            name_off: read_u32_le(s, 16)?,
            name_len: read_u16_le(s, 20)?,
            kind: s[22],
            flags: s[23],
        })
    }

    pub fn name_bytes(&self, k: usize) -> Result<&[u8]> {
        let e = self.entry(k)?;
        let start = self.pool + e.name_off as usize;
        let end = start + usize::from(e.name_len);
        self.index
            .get(start..end)
            .ok_or_else(|| PolarError::InvalidInput("RomFS name out of bounds".to_owned()))
    }

    /// Resolve a POSIX relative path inside the image using binary search per component.
    pub fn find(&self, relative: &str) -> Result<usize> {
        let mut k = 0usize;
        for part in relative.split('/') {
            if part.is_empty() || part == "." {
                continue;
            }
            if part == ".." {
                return Err(PolarError::InvalidInput(format!(
                    "RomFS path escape rejected: {relative}"
                )));
            }
            let e = self.entry(k)?;
            if e.is_file() {
                return Err(PolarError::io(
                    format!("not a directory: {relative}"),
                    io::Error::from_raw_os_error(libc::ENOTDIR),
                ));
            }
            let a = e.a as usize;
            let b = e.b as usize;
            let want = part.as_bytes();
            let mut lo = a;
            let mut hi = a + b;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if self.name_bytes(mid)? < want {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo == a + b || self.name_bytes(lo)? != want {
                return Err(PolarError::io(
                    format!("file not found in RomFS image: {relative}"),
                    io::Error::new(io::ErrorKind::NotFound, relative),
                ));
            }
            k = lo;
        }
        Ok(k)
    }

    /// Children `(name, index)` of directory entry `k` in deterministic sorted order.
    pub fn children(&self, k: usize) -> Result<Vec<(String, usize)>> {
        let e = self.entry(k)?;
        if e.is_file() {
            return Err(PolarError::io(
                format!("not a directory: {}", self.path.display()),
                io::Error::from_raw_os_error(libc::ENOTDIR),
            ));
        }
        let a = e.a as usize;
        let b = e.b as usize;
        let mut out = Vec::with_capacity(b);
        for j in a..(a + b) {
            let name = String::from_utf8_lossy(self.name_bytes(j)?).into_owned();
            out.push((name, j));
        }
        Ok(out)
    }

    /// Read full bytes of file entry `k`.
    pub fn read_entry(&self, k: usize) -> Result<Vec<u8>> {
        let e = self.entry(k)?;
        if e.is_dir() {
            return Err(PolarError::io(
                "cannot read directory entry".to_owned(),
                io::Error::from_raw_os_error(libc::EISDIR),
            ));
        }
        let len = usize::try_from(e.b)
            .map_err(|_| PolarError::InvalidInput("RomFS file too large".to_owned()))?;
        let f = File::open(&self.path)
            .map_err(|err| PolarError::io(format!("opening {}", self.path.display()), err))?;
        let mut buf = vec![0u8; len];
        if len > 0 {
            nsp::pread_exact(
                f.as_raw_fd(),
                &mut buf,
                e.a,
                &self.path.display().to_string(),
            )?;
        }
        Ok(buf)
    }

    /// Read at most `max_bytes` from the start of file entry `k`.
    pub fn read_prefix(&self, k: usize, max_bytes: usize) -> Result<Vec<u8>> {
        let e = self.entry(k)?;
        if e.is_dir() {
            return Err(PolarError::io(
                "cannot read directory entry".to_owned(),
                io::Error::from_raw_os_error(libc::EISDIR),
            ));
        }
        let want = usize::try_from(e.b.min(max_bytes as u64)).unwrap_or(max_bytes);
        let f = File::open(&self.path)
            .map_err(|err| PolarError::io(format!("opening {}", self.path.display()), err))?;
        let mut buf = vec![0u8; want];
        if want > 0 {
            nsp::pread_exact(
                f.as_raw_fd(),
                &mut buf,
                e.a,
                &self.path.display().to_string(),
            )?;
        }
        Ok(buf)
    }
}

/// Metadata returned for an entry in any `RomFs` source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryStat {
    pub is_dir: bool,
    pub size: u64,
}

/// One walked file entry returned by `RomFs::walk_files`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkedFile {
    /// Relative POSIX path with leading `/` (matching `profile_guess.py`) or without.
    pub rel_path: String,
    pub size: u64,
}

/// Unified read-only filesystem handle over a plain directory, a `DMROMFS1` `.img`,
/// or a `.nup`/`.nsp` virtual path (`<file>.nup:<selector>/...`).
pub enum RomFs {
    Dir(PathBuf),
    Img { image: Image, base_rel: String },
    Nup { nup: Nup, base_node: Node },
}

impl RomFs {
    /// Open a root path transparently as a plain folder, `DMROMFS1` image, or `.nup`/`.nsp` path.
    pub fn open(path: &str, env: &EnvOverlay) -> Result<Self> {
        if let Some((file, rest)) = nup::split_virtual(path) {
            let n = Nup::open_with_env(&file, env)?;
            let node = n.node(&rest)?;
            return Ok(Self::Nup {
                nup: n,
                base_node: node,
            });
        }
        if let Some((img_path, rel)) = split_img_path(path) {
            if Image::is_image(&img_path) {
                let image = Image::open(&img_path)?;
                // Verify base_rel resolves cleanly.
                let _ = image.find(&rel)?;
                return Ok(Self::Img {
                    image,
                    base_rel: rel,
                });
            }
        }
        Ok(Self::Dir(PathBuf::from(path)))
    }

    fn join_rel(base: &str, rel: &str) -> String {
        let a = base.trim_matches('/');
        let b = rel.trim_matches('/');
        if a.is_empty() {
            b.to_owned()
        } else if b.is_empty() {
            a.to_owned()
        } else {
            format!("{a}/{b}")
        }
    }

    /// Normalize a relative path safely (rejecting `..` escapes).
    fn check_rel(rel: &str) -> Result<String> {
        let mut parts = Vec::new();
        for part in rel.split('/') {
            if part.is_empty() || part == "." {
                continue;
            }
            if part == ".." {
                return Err(PolarError::InvalidInput(format!(
                    "RomFS relative path escape rejected: {rel}"
                )));
            }
            parts.push(part);
        }
        Ok(parts.join("/"))
    }

    /// Stat a relative path inside this RomFS root.
    pub fn stat(&self, rel: &str) -> Result<EntryStat> {
        let clean = Self::check_rel(rel)?;
        match self {
            Self::Dir(root) => {
                let full = if clean.is_empty() {
                    root.clone()
                } else {
                    root.join(&clean)
                };
                let meta = fs::metadata(&full)
                    .map_err(|e| PolarError::io(format!("stating {}", full.display()), e))?;
                Ok(EntryStat {
                    is_dir: meta.is_dir(),
                    size: if meta.is_dir() { 0 } else { meta.len() },
                })
            }
            Self::Img { image, base_rel } => {
                let target = Self::join_rel(base_rel, &clean);
                let k = image.find(&target)?;
                let e = image.entry(k)?;
                Ok(EntryStat {
                    is_dir: e.is_dir(),
                    size: if e.is_dir() { 0 } else { e.b },
                })
            }
            Self::Nup { nup, base_node } => {
                let node = nup.find(&clean, *base_node)?;
                let is_dir = nup.is_dir(node);
                let size = if is_dir { 0 } else { nup.file_size(node)? };
                Ok(EntryStat { is_dir, size })
            }
        }
    }

    pub fn exists(&self, rel: &str) -> bool {
        self.stat(rel).is_ok()
    }

    pub fn is_dir(&self, rel: &str) -> bool {
        self.stat(rel).is_ok_and(|s| s.is_dir)
    }

    pub fn is_file(&self, rel: &str) -> bool {
        self.stat(rel).is_ok_and(|s| !s.is_dir)
    }

    /// List direct children `(name, is_dir)` of relative directory `rel` sorted by UTF-8 bytes.
    pub fn list_dir(&self, rel: &str) -> Result<Vec<(String, bool)>> {
        let clean = Self::check_rel(rel)?;
        match self {
            Self::Dir(root) => {
                let full = if clean.is_empty() {
                    root.clone()
                } else {
                    root.join(&clean)
                };
                let mut out = Vec::new();
                for entry in fs::read_dir(&full)
                    .map_err(|e| PolarError::io(format!("reading {}", full.display()), e))?
                {
                    let entry = entry
                        .map_err(|e| PolarError::io(format!("iterating {}", full.display()), e))?;
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let is_dir = entry.metadata().map(|m| m.is_dir()).unwrap_or(false);
                    out.push((name, is_dir));
                }
                out.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
                Ok(out)
            }
            Self::Img { image, base_rel } => {
                let target = Self::join_rel(base_rel, &clean);
                let k = image.find(&target)?;
                let kids = image.children(k)?;
                let mut out = Vec::with_capacity(kids.len());
                for (name, idx) in kids {
                    out.push((name, image.entry(idx)?.is_dir()));
                }
                Ok(out)
            }
            Self::Nup { nup, base_node } => {
                let node = nup.find(&clean, *base_node)?;
                let kids = nup.children(node)?;
                Ok(kids.into_iter().map(|(n, c)| (n, nup.is_dir(c))).collect())
            }
        }
    }

    /// Read full bytes of relative file `rel`.
    pub fn read_bytes(&self, rel: &str) -> Result<Vec<u8>> {
        let clean = Self::check_rel(rel)?;
        match self {
            Self::Dir(root) => {
                let full = if clean.is_empty() {
                    root.clone()
                } else {
                    root.join(&clean)
                };
                fs::read(&full)
                    .map_err(|e| PolarError::io(format!("reading {}", full.display()), e))
            }
            Self::Img { image, base_rel } => {
                let target = Self::join_rel(base_rel, &clean);
                let k = image.find(&target)?;
                image.read_entry(k)
            }
            Self::Nup { nup, base_node } => {
                let node = nup.find(&clean, *base_node)?;
                nup.read_node(node)
            }
        }
    }

    /// Read up to `max_bytes` from the start of relative file `rel`.
    pub fn read_prefix(&self, rel: &str, max_bytes: usize) -> Result<Vec<u8>> {
        let clean = Self::check_rel(rel)?;
        match self {
            Self::Dir(root) => {
                let full = if clean.is_empty() {
                    root.clone()
                } else {
                    root.join(&clean)
                };
                let mut f = File::open(&full)
                    .map_err(|e| PolarError::io(format!("opening {}", full.display()), e))?;
                let mut buf = Vec::with_capacity(max_bytes.min(4096));
                let mut limited = (&mut f).take(max_bytes as u64);
                limited
                    .read_to_end(&mut buf)
                    .map_err(|e| PolarError::io(format!("reading {}", full.display()), e))?;
                Ok(buf)
            }
            Self::Img { image, base_rel } => {
                let target = Self::join_rel(base_rel, &clean);
                let k = image.find(&target)?;
                image.read_prefix(k, max_bytes)
            }
            Self::Nup { nup, base_node } => {
                let node = nup.find(&clean, *base_node)?;
                nup.read_prefix(node, max_bytes)
            }
        }
    }

    /// Deterministic top-down walk returning `(rel_dir, sorted_dirs, sorted_files)`.
    pub fn walk(&self) -> Result<Vec<nup::WalkDirEntry>> {
        let mut out = Vec::new();
        let mut stack = vec![String::new()];
        while let Some(dir) = stack.pop() {
            let kids = self.list_dir(&dir)?;
            let mut dirs = Vec::new();
            let mut files = Vec::new();
            for (name, is_dir) in kids {
                if is_dir {
                    dirs.push(name);
                } else {
                    files.push(name);
                }
            }
            for sub in dirs.iter().rev() {
                let next = if dir.is_empty() {
                    sub.clone()
                } else {
                    format!("{dir}/{sub}")
                };
                stack.push(next);
            }
            out.push((dir, dirs, files));
        }
        Ok(out)
    }

    /// Walk all regular files in deterministic order, returning `(rel_path_without_leading_slash, size)`.
    pub fn walk_files(&self) -> Result<Vec<WalkedFile>> {
        let mut out = Vec::new();
        for (dir, _, files) in self.walk()? {
            for f in files {
                let rel = if dir.is_empty() {
                    f
                } else {
                    format!("{dir}/{f}")
                };
                let st = self.stat(&rel)?;
                out.push(WalkedFile {
                    rel_path: rel,
                    size: st.size,
                });
            }
        }
        Ok(out)
    }
}

/// Split `/a/b/RomFS.img/c/d` into `("/a/b/RomFS.img", "c/d")`.
fn split_img_path(path: &str) -> Option<(PathBuf, String)> {
    let parts: Vec<&str> = path.split('/').collect();
    for i in 0..parts.len() {
        if parts[i].ends_with(".img") {
            let img_str = parts[..=i].join("/");
            let img_path = PathBuf::from(if img_str.is_empty() { "/" } else { &img_str });
            if img_path.is_file() {
                let rel = parts[i + 1..].join("/");
                return Some((img_path, rel));
            }
        }
    }
    None
}

/// Return `<extraction>/RomFS.img` if present, else `<extraction>/RomFS`.
pub fn source_path(extraction: impl AsRef<Path>) -> PathBuf {
    let ext = extraction.as_ref();
    let img = ext.join("RomFS.img");
    if img.is_file() {
        img
    } else {
        ext.join("RomFS")
    }
}

fn read_u16_le(b: &[u8], off: usize) -> Result<u16> {
    let s = b
        .get(off..off + 2)
        .ok_or_else(|| PolarError::InvalidInput("truncated u16 in RomFS image".to_owned()))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(b: &[u8], off: usize) -> Result<u32> {
    let s = b
        .get(off..off + 4)
        .ok_or_else(|| PolarError::InvalidInput("truncated u32 in RomFS image".to_owned()))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64_le(b: &[u8], off: usize) -> Result<u64> {
    let s = b
        .get(off..off + 8)
        .ok_or_else(|| PolarError::InvalidInput("truncated u64 in RomFS image".to_owned()))?;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nup::tests::build_test_nup;
    use std::io::Write;
    use tempfile::{NamedTempFile, TempDir};

    #[test]
    fn romfs_reads_folder_and_nup_deterministically() {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("b.txt"), b"bbb").unwrap();
        fs::write(dir.path().join("a.txt"), b"aaa").unwrap();
        fs::write(dir.path().join("sub/c.bin"), b"0123456789").unwrap();

        let env = EnvOverlay::empty();
        let rfs = RomFs::open(dir.path().to_str().unwrap(), &env).unwrap();
        let files: Vec<String> = rfs
            .walk_files()
            .unwrap()
            .into_iter()
            .map(|f| f.rel_path)
            .collect();
        assert_eq!(files, vec!["a.txt", "b.txt", "sub/c.bin"]);
        assert_eq!(rfs.read_prefix("sub/c.bin", 4).unwrap(), b"0123");
        assert!(rfs.read_bytes("../etc/passwd").is_err());

        // NUP virtual path
        let mut tmp = NamedTempFile::with_suffix(".nup").unwrap();
        tmp.write_all(&build_test_nup()).unwrap();
        tmp.flush().unwrap();
        let vpath = format!("{}:base/romfs", tmp.path().display());
        let nrfs = RomFs::open(&vpath, &env).unwrap();
        let nfiles: Vec<String> = nrfs
            .walk_files()
            .unwrap()
            .into_iter()
            .map(|f| f.rel_path)
            .collect();
        assert_eq!(nfiles, vec!["a_raw.txt", "b_zstd.txt", "c_lz4.txt"]);
        assert_eq!(
            nrfs.read_bytes("a_raw.txt").unwrap(),
            b"hello raw nup world"
        );
    }
}
