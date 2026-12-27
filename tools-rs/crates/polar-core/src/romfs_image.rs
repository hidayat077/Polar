//! `DMROMFS1` RomFS image packer and FNV-1a 64-bit identity calculator
//! (port of `dm/tools/romfs_image.py`).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::env::EnvOverlay;
use crate::error::{PolarError, Result};
use crate::romfs::{self, ENT_SIZE, HEAD_SIZE, MAGIC};

pub const ID_MAGIC: &str = "DMROMFSID1";
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Dump-tool artifact filenames omitted from RomFS images and surveys.
pub const ARTIFACTS: &[&str] = &[".listing"];

struct PackEntry {
    name: Vec<u8>,
    rel_path: String,
    is_dir: bool,
    a: u64,
    b: u64,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct ReuseStamp {
    source: String,
    image: [i64; 5],
}

fn file_identity(path: &Path) -> Result<[i64; 5]> {
    use std::os::unix::fs::MetadataExt;
    let st =
        fs::metadata(path).map_err(|e| PolarError::io(format!("stating {}", path.display()), e))?;
    Ok([
        st.dev() as i64,
        st.ino() as i64,
        st.size() as i64,
        st.mtime()
            .saturating_mul(1_000_000_000)
            .saturating_add(st.mtime_nsec()),
        st.ctime()
            .saturating_mul(1_000_000_000)
            .saturating_add(st.ctime_nsec()),
    ])
}

fn collect_entries_bfs(rfs: &romfs::RomFs) -> Result<Vec<PackEntry>> {
    let mut ents = vec![PackEntry {
        name: Vec::new(),
        rel_path: String::new(),
        is_dir: true,
        a: 0,
        b: 0,
    }];
    let mut i = 0usize;
    while i < ents.len() {
        if ents[i].is_dir {
            let parent_rel = ents[i].rel_path.clone();
            let kids = rfs.list_dir(&parent_rel)?;
            let mut filtered: Vec<(Vec<u8>, String, bool)> = kids
                .into_iter()
                .filter(|(name, is_dir)| *is_dir || !ARTIFACTS.contains(&name.as_str()))
                .map(|(name, is_dir)| {
                    let rel = if parent_rel.is_empty() {
                        name.clone()
                    } else {
                        format!("{parent_rel}/{name}")
                    };
                    (name.into_bytes(), rel, is_dir)
                })
                .collect();
            filtered.sort_by(|a, b| a.0.cmp(&b.0));

            let first_child = ents.len() as u64;
            let count = filtered.len() as u64;
            ents[i].a = first_child;
            ents[i].b = count;
            for (name, rel_path, is_dir) in filtered {
                ents.push(PackEntry {
                    name,
                    rel_path,
                    is_dir,
                    a: 0,
                    b: 0,
                });
            }
        }
        i += 1;
    }
    Ok(ents)
}

fn source_digest(src: &str, rfs: &romfs::RomFs, ents: &[PackEntry]) -> Result<String> {
    let mut h = Sha256::new();
    h.update(b"polar-romfs-image-v1\0");
    h.update(src.as_bytes());
    h.update([0u8]);
    for e in ents {
        h.update((e.name.len() as u32).to_le_bytes());
        h.update([u8::from(e.is_dir)]);
        h.update(&e.name);
        let st = rfs.stat(&e.rel_path)?;
        h.update(st.size.to_le_bytes());
        h.update([0u8]);
    }
    let digest = h.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

/// Pack a RomFS source (plain directory or `.nup:<selector>/romfs`) into a `DMROMFS1` image.
///
/// Writes to `<dst>.part` and atomically renames to `<dst>`. Returns entry count.
pub fn pack(src: &str, dst: impl AsRef<Path>, reuse: bool, env: &EnvOverlay) -> Result<usize> {
    let dst = dst.as_ref();
    let rfs = romfs::RomFs::open(src, env)?;
    let mut ents = collect_entries_bfs(&rfs)?;
    let digest = source_digest(src, &rfs, &ents)?;
    let stamp_path = PathBuf::from(format!("{}.inputs.json", dst.display()));

    if reuse && dst.is_file() && stamp_path.is_file() {
        if let (Ok(raw), Ok(img_id)) = (fs::read_to_string(&stamp_path), file_identity(dst)) {
            if let Ok(cached) = serde_json::from_str::<ReuseStamp>(&raw) {
                if cached.source == digest && cached.image == img_id {
                    return Ok(ents.len());
                }
            }
        }
    }

    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                PolarError::io(format!("creating directory {}", parent.display()), e)
            })?;
        }
    }

    let part_path = PathBuf::from(format!("{}.part", dst.display()));
    {
        let mut out = File::create(&part_path)
            .map_err(|e| PolarError::io(format!("creating {}", part_path.display()), e))?;
        out.write_all(&[0u8; HEAD_SIZE])
            .map_err(|e| PolarError::io("writing RomFS header placeholder", e))?;
        let mut off = HEAD_SIZE as u64;
        for e in &mut ents {
            if e.is_dir {
                continue;
            }
            let bytes = rfs.read_bytes(&e.rel_path)?;
            out.write_all(&bytes)
                .map_err(|err| PolarError::io(format!("writing {}", e.rel_path), err))?;
            e.a = off;
            e.b = bytes.len() as u64;
            off += e.b;
        }
        let mut pool = Vec::<u8>::new();
        let mut idx = Vec::<u8>::with_capacity(ents.len() * ENT_SIZE);
        for e in &ents {
            idx.extend_from_slice(&e.a.to_le_bytes());
            idx.extend_from_slice(&e.b.to_le_bytes());
            idx.extend_from_slice(&(pool.len() as u32).to_le_bytes());
            idx.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            idx.push(if e.is_dir { 0 } else { 1 });
            idx.push(0);
            pool.extend_from_slice(&e.name);
        }
        out.write_all(&idx)
            .map_err(|e| PolarError::io("writing RomFS index", e))?;
        out.write_all(&pool)
            .map_err(|e| PolarError::io("writing RomFS string pool", e))?;

        let mut head = [0u8; HEAD_SIZE];
        head[0..8].copy_from_slice(MAGIC);
        head[8..16].copy_from_slice(&off.to_le_bytes());
        head[16..24].copy_from_slice(&((idx.len() + pool.len()) as u64).to_le_bytes());
        head[24..32].copy_from_slice(&(ents.len() as u64).to_le_bytes());
        out.seek(SeekFrom::Start(0))
            .map_err(|e| PolarError::io("seeking RomFS header", e))?;
        out.write_all(&head)
            .map_err(|e| PolarError::io("writing RomFS header", e))?;
        out.flush()
            .map_err(|e| PolarError::io("flushing RomFS image", e))?;
    }

    let check_ents = collect_entries_bfs(&rfs)?;
    if source_digest(src, &rfs, &check_ents)? != digest {
        let _ = fs::remove_file(&part_path);
        return Err(PolarError::InvalidInput(
            "RomFS changed while packing; run the packer again when its files are stable"
                .to_owned(),
        ));
    }

    fs::rename(&part_path, dst)
        .map_err(|e| PolarError::io(format!("renaming to {}", dst.display()), e))?;

    let stamp = ReuseStamp {
        source: digest,
        image: file_identity(dst)?,
    };
    let stamp_tmp = PathBuf::from(format!("{}.part", stamp_path.display()));
    let json = serde_json::to_string(&stamp)
        .map_err(|e| PolarError::InvalidInput(format!("serializing stamp: {e}")))?;
    fs::write(&stamp_tmp, json)
        .map_err(|e| PolarError::io(format!("writing {}", stamp_tmp.display()), e))?;
    fs::rename(&stamp_tmp, &stamp_path)
        .map_err(|e| PolarError::io(format!("renaming {}", stamp_path.display()), e))?;

    Ok(ents.len())
}

/// Read the entire guest path index of a `DMROMFS1` image: `{path -> (is_dir, offset, size)}`.
pub fn read_index(img_path: impl AsRef<Path>) -> Result<BTreeMap<String, (bool, u64, u64)>> {
    let img = romfs::Image::open(img_path)?;
    let mut out = BTreeMap::new();
    let mut todo = vec![(0usize, String::new())];
    while let Some((k, path)) = todo.pop() {
        let e = img.entry(k)?;
        if e.is_dir() {
            if !path.is_empty() {
                out.insert(path.clone(), (true, 0, 0));
            }
            for (name, c) in img.children(k)? {
                let next = if path.is_empty() {
                    name
                } else {
                    format!("{path}/{name}")
                };
                todo.push((c, next));
            }
        } else {
            out.insert(path, (false, e.a, e.b));
        }
    }
    Ok(out)
}

fn clean_token(text: &str) -> String {
    let s: String = text
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '+') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() {
        "-".to_owned()
    } else {
        s
    }
}

fn fnv_mix_words(mut h: u64, data: &[u8]) -> u64 {
    for chunk in data.as_chunks::<8>().0 {
        let w = u64::from_le_bytes(*chunk);
        h = (h ^ w).wrapping_mul(FNV_PRIME);
    }
    h
}

/// Compute the `DMROMFSID1` identity line matching `dm/tools/romfs_image.py::identity`
/// and `dm/host/romfs_identity.h` byte-for-byte.
pub fn identity(
    img_path: impl AsRef<Path>,
    title: &str,
    version: &str,
    build: &str,
) -> Result<String> {
    let p = img_path.as_ref();
    let label = p.display().to_string();
    let mut f = File::open(p).map_err(|e| PolarError::io(format!("opening {label}"), e))?;
    let size = f
        .metadata()
        .map_err(|e| PolarError::io(format!("stating {label}"), e))?
        .len();
    let mut head = [0u8; HEAD_SIZE];
    if f.read_exact(&mut head).is_err() {
        return Err(PolarError::InvalidInput(format!(
            "not a RomFS image: {label}"
        )));
    }
    let ioff = u64::from_le_bytes([
        head[8], head[9], head[10], head[11], head[12], head[13], head[14], head[15],
    ]);
    let isz = u64::from_le_bytes([
        head[16], head[17], head[18], head[19], head[20], head[21], head[22], head[23],
    ]);
    if &head[..8] != MAGIC || (ioff as usize) < HEAD_SIZE || ioff > size || isz != size - ioff {
        return Err(PolarError::InvalidInput(format!(
            "incomplete or invalid RomFS image: {label}"
        )));
    }

    let mut h = fnv_mix_words(FNV_OFFSET, &head);
    f.seek(SeekFrom::Start(ioff))
        .map_err(|e| PolarError::io(format!("seeking index in {label}"), e))?;
    let mut left = isz;
    let mut rest = Vec::<u8>::new();
    let mut buf = vec![0u8; 64 << 10];
    while left > 0 {
        let want = usize::try_from(left.min(buf.len() as u64)).unwrap_or(buf.len());
        let n = f
            .read(&mut buf[..want])
            .map_err(|e| PolarError::io(format!("reading {label}"), e))?;
        if n == 0 {
            return Err(PolarError::InvalidInput(format!(
                "incomplete RomFS image: {label}"
            )));
        }
        left -= n as u64;
        let mut combined = Vec::with_capacity(rest.len() + n + 8);
        combined.extend_from_slice(&rest);
        combined.extend_from_slice(&buf[..n]);
        rest.clear();
        if left > 0 {
            let keep = combined.len() % 8;
            let split = combined.len() - keep;
            rest.extend_from_slice(&combined[split..]);
            h = fnv_mix_words(h, &combined[..split]);
        } else {
            let rem = combined.len() % 8;
            if rem != 0 {
                combined.resize(combined.len() + (8 - rem), 0);
            }
            h = fnv_mix_words(h, &combined);
        }
    }

    Ok(format!(
        "{ID_MAGIC} title={} version={} build={} size={size} index={h:016x}",
        clean_token(title),
        clean_token(version),
        clean_token(build)
    ))
}

/// Parsed fields from a `DMROMFSID1` identity line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedIdentity {
    pub fields: BTreeMap<String, String>,
    pub size: u64,
    pub index: String,
}

/// Parse a `DMROMFSID1` identity line.
pub fn parse_identity(text: &str) -> Result<ParsedIdentity> {
    let mut parts = text.split_whitespace();
    if parts.next() != Some(ID_MAGIC) {
        return Err(PolarError::InvalidInput("not an identity line".to_owned()));
    }
    let mut fields = BTreeMap::new();
    for p in parts {
        if let Some((k, v)) = p.split_once('=') {
            fields.insert(k.to_owned(), v.to_owned());
        }
    }
    let size_s = fields.get("size").ok_or_else(|| {
        PolarError::InvalidInput("identity line without size or index".to_owned())
    })?;
    let index = fields
        .get("index")
        .ok_or_else(|| PolarError::InvalidInput("identity line without size or index".to_owned()))?
        .clone();
    let size = size_s
        .parse::<u64>()
        .map_err(|_| PolarError::InvalidInput(format!("invalid identity size: {size_s}")))?;
    Ok(ParsedIdentity {
        fields,
        size,
        index,
    })
}

/// Two identity lines refer to the same image iff `(size, index)` match.
pub fn same_identity(a: &str, b: &str) -> Result<bool> {
    let x = parse_identity(a)?;
    let y = parse_identity(b)?;
    Ok((x.size, x.index) == (y.size, y.index))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn packs_reads_index_and_computes_identity() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("romfs");
        fs::create_dir_all(src.join("Data")).unwrap();
        fs::write(src.join("Data/file.bin"), b"hello romfs image").unwrap();
        fs::write(src.join(".listing"), b"should be skipped").unwrap();

        let img_path = dir.path().join("RomFS.img");
        let env = EnvOverlay::empty();
        let count = pack(src.to_str().unwrap(), &img_path, false, &env).unwrap();
        // Entries: root, Data, Data/file.bin (3 entries; .listing excluded)
        assert_eq!(count, 3);

        let idx = read_index(&img_path).unwrap();
        assert!(idx.contains_key("Data"));
        assert!(idx.contains_key("Data/file.bin"));
        assert!(!idx.contains_key(".listing"));

        let vfs = romfs::RomFs::open(img_path.to_str().unwrap(), &env).unwrap();
        assert_eq!(
            vfs.read_bytes("Data/file.bin").unwrap(),
            b"hello romfs image"
        );

        let id1 = identity(&img_path, "Octopath 0", "1.0.5", "abc").unwrap();
        let id2 = identity(&img_path, "Other Title", "0", "-").unwrap();
        assert!(id1.starts_with("DMROMFSID1 title=Octopath_0 version=1.0.5 build=abc "));
        assert!(same_identity(&id1, &id2).unwrap());
    }
}
