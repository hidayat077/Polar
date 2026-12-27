//! In-place NUP package metadata block reader & writer (port of `scripts/nup_meta.py`).

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::env::EnvOverlay;
use crate::error::{PolarError, Result};
use crate::nup::{self, Nup, Package};

pub const ICON: u16 = 3;
pub const VERSION: u16 = 4;
pub const TITLE: u16 = 5;
pub const PUBLISHER: u16 = 6;
const REC_SIZE: usize = 8;
const MAX_META_BLOCK: usize = 8 << 20;

/// Human-readable name for a SPEC §5 metadata TLV type.
pub fn record_type_name(t: u16) -> String {
    match t {
        1 => "console meta".to_owned(),
        3 => "icon".to_owned(),
        4 => "version".to_owned(),
        5 => "title".to_owned(),
        6 => "publisher".to_owned(),
        7 => "id".to_owned(),
        8 => "name".to_owned(),
        other => format!("type {other}"),
    }
}

/// Parse TLV (`<HHI`: type, reserved=0, len) records from a NUP package meta block.
pub fn parse_records(bytes: &[u8]) -> Vec<(u16, Vec<u8>)> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + REC_SIZE <= bytes.len() {
        let typ = u16::from_le_bytes([bytes[off], bytes[off + 1]]);
        let len = u32::from_le_bytes([
            bytes[off + 4],
            bytes[off + 5],
            bytes[off + 6],
            bytes[off + 7],
        ]) as usize;
        if len > bytes.len() - off - REC_SIZE {
            break;
        }
        out.push((typ, bytes[off + REC_SIZE..off + REC_SIZE + len].to_vec()));
        off += REC_SIZE + len;
    }
    out
}

/// Pick a target package: explicit selector, or `base` (falling back to package 0).
pub fn pick_package<'a>(n: &'a Nup, sel: Option<&str>) -> Result<&'a Package> {
    match sel {
        None => Ok(n
            .packages
            .iter()
            .find(|p| p.kind == nup::BASE)
            .unwrap_or(&n.packages[0])),
        Some(want) => {
            for p in &n.packages {
                if p.selector().as_deref() == Some(want) {
                    return Ok(p);
                }
            }
            let have: Vec<String> = n.packages.iter().filter_map(Package::selector).collect();
            Err(PolarError::InvalidInput(format!(
                "{}: no package {want} (has {})",
                n.path.display(),
                have.join(", ")
            )))
        }
    }
}

/// Format the `--show` output lines (matching `scripts/nup_meta.py --show`).
pub fn show(path: impl AsRef<Path>, env: &EnvOverlay) -> Result<Vec<String>> {
    let p = path.as_ref();
    let n = Nup::open_with_env(p, env)?;
    let fd = nup::open_dup_fd(&n.path, env)?;
    let mut lines = Vec::new();
    for pkg in &n.packages {
        let sel = pkg
            .selector()
            .unwrap_or_else(|| nup::kind_name(pkg.kind).unwrap_or("?").to_owned());
        if pkg.meta_size == 0 {
            lines.push(format!("{sel}: no meta block"));
            continue;
        }
        lines.push(format!("{sel}: meta block {} bytes", pkg.meta_size));
        let mut buf = vec![0u8; pkg.meta_size as usize];
        use std::os::fd::AsRawFd;
        crate::nsp::pread_exact(
            fd.as_raw_fd(),
            &mut buf,
            pkg.meta_off,
            &n.path.display().to_string(),
        )?;
        for (t, d) in parse_records(&buf) {
            let what = record_type_name(t);
            let desc = if matches!(t, 4 | 5 | 6 | 8) {
                String::from_utf8_lossy(&d).into_owned()
            } else if t == ICON {
                let fmt_label = if d.starts_with(&[0xFF, 0xD8]) {
                    "JPEG"
                } else if d.starts_with(b"\x89P") {
                    "PNG"
                } else {
                    "unknown image"
                };
                format!("{} bytes ({fmt_label})", d.len())
            } else {
                format!("{} bytes", d.len())
            };
            lines.push(format!("  {what}: {desc}"));
        }
    }
    Ok(lines)
}

/// Truncate any trailing bytes left past the superblock's recorded file size by a killed run.
pub fn cut_unfinished(path: impl AsRef<Path>) -> Result<Option<u64>> {
    let p = path.as_ref();
    let mut fh = OpenOptions::new()
        .read(true)
        .write(true)
        .open(p)
        .map_err(|e| PolarError::io(format!("opening {} for write", p.display()), e))?;
    let mut head = [0u8; nup::SB_SIZE];
    if fh.read_exact(&mut head).is_ok() && head[0..3] == nup::MAGIC[0..3] {
        let fsize = u64::from_le_bytes([
            head[64], head[65], head[66], head[67], head[68], head[69], head[70], head[71],
        ]);
        let actual = fh
            .metadata()
            .map_err(|e| PolarError::io(format!("stating {}", p.display()), e))?
            .len();
        if actual > fsize {
            fh.set_len(fsize)
                .map_err(|e| PolarError::io(format!("truncating {}", p.display()), e))?;
            return Ok(Some(fsize));
        }
    }
    Ok(None)
}

/// Fields to update in a package's meta block.
#[derive(Debug, Default)]
pub struct MetaUpdate<'a> {
    pub package: Option<&'a str>,
    pub icon: Option<&'a [u8]>,
    pub title: Option<&'a str>,
    pub version: Option<&'a str>,
    pub publisher: Option<&'a str>,
}

/// Update a package's meta block in-place (appending the new block and updating TOC + superblock
/// with rollback on failure). Returns `(changed, status_message)`.
pub fn set_meta(path: impl AsRef<Path>, update: &MetaUpdate<'_>) -> Result<(bool, String)> {
    let p = path.as_ref();
    cut_unfinished(p)?;
    let n = Nup::open(p)?;
    let pkg = pick_package(&n, update.package)?;
    let idx = pkg.index;
    let sel = pkg
        .selector()
        .unwrap_or_else(|| nup::kind_name(pkg.kind).unwrap_or("?").to_owned());
    let moff = pkg.meta_off;
    let msize = pkg.meta_size;

    let mut old = Vec::new();
    if msize > 0 {
        let mut fh =
            File::open(p).map_err(|e| PolarError::io(format!("opening {}", p.display()), e))?;
        fh.seek(SeekFrom::Start(moff))
            .map_err(|e| PolarError::io("seeking meta block", e))?;
        old.resize(msize as usize, 0);
        fh.read_exact(&mut old)
            .map_err(|e| PolarError::io("reading meta block", e))?;
    }

    let recs = parse_records(&old);
    let shifted = recs.iter().any(|(t, _)| *t == 0);
    let mut new_map = BTreeMap::<u16, Vec<u8>>::new();
    if let Some(icon) = update.icon {
        if !(icon.starts_with(&[0xFF, 0xD8]) || icon.starts_with(b"\x89PNG")) {
            return Err(PolarError::InvalidInput(
                "the icon is not a JPEG or a PNG file".to_owned(),
            ));
        }
        new_map.insert(ICON, icon.to_vec());
    }
    if let Some(t) = update.title {
        new_map.insert(TITLE, t.as_bytes().to_vec());
    }
    if let Some(v) = update.version {
        new_map.insert(VERSION, v.as_bytes().to_vec());
    }
    if let Some(pub_s) = update.publisher {
        new_map.insert(PUBLISHER, pub_s.as_bytes().to_vec());
    }
    if new_map.is_empty() {
        return Err(PolarError::InvalidInput(
            "nothing to set: give --icon, --title, --version or --publisher".to_owned(),
        ));
    }

    let sh: u16 = if shifted { 1 } else { 0 };
    let mut merged: Vec<(u16, Vec<u8>)> = recs
        .iter()
        .filter(|(t, _)| !new_map.contains_key(&(t.saturating_add(sh))))
        .cloned()
        .collect();
    for (&t, d) in &new_map {
        merged.push((t - sh, d.clone()));
    }

    let mut sorted_new = merged.clone();
    sorted_new.sort();
    let mut sorted_old = recs.clone();
    sorted_old.sort();
    if sorted_new == sorted_old {
        return Ok((
            false,
            format!("{}: {sel} already holds this, nothing changed", p.display()),
        ));
    }

    let mut block = Vec::new();
    for (t, d) in &merged {
        block.extend_from_slice(&t.to_le_bytes());
        block.extend_from_slice(&0u16.to_le_bytes());
        block.extend_from_slice(&(d.len() as u32).to_le_bytes());
        block.extend_from_slice(d);
    }
    if block.len() > MAX_META_BLOCK {
        return Err(PolarError::InvalidInput(
            "the meta block would be over 8 MiB".to_owned(),
        ));
    }

    let mut fh = OpenOptions::new()
        .read(true)
        .write(true)
        .open(p)
        .map_err(|e| PolarError::io(format!("opening {} for write", p.display()), e))?;
    let mut sb_old = [0u8; nup::SB_SIZE];
    fh.read_exact(&mut sb_old)
        .map_err(|e| PolarError::io("reading superblock", e))?;
    let toc_old = n.toc.clone();
    let toc_off = n.toc_off;
    let end = n.size;

    let write_res: std::io::Result<()> = (|| {
        let pad = ((16 - (end % 16)) % 16) as usize;
        fh.seek(SeekFrom::Start(end))?;
        if pad > 0 {
            fh.write_all(&vec![0u8; pad])?;
        }
        fh.write_all(&block)?;
        fh.flush()?;

        let mut toc_new = toc_old.clone();
        let pkg_off = n.o_pkg + nup::PKG_SIZE * idx;
        let new_moff = end + pad as u64;
        let new_msize = block.len() as u32;
        toc_new[pkg_off + 32..pkg_off + 40].copy_from_slice(&new_moff.to_le_bytes());
        toc_new[pkg_off + 40..pkg_off + 44].copy_from_slice(&new_msize.to_le_bytes());

        let mut sb_new = sb_old;
        let toc_sha: [u8; 32] = Sha256::digest(&toc_new).into();
        sb_new[24..56].copy_from_slice(&toc_sha);
        let new_fsize = new_moff + block.len() as u64;
        sb_new[64..72].copy_from_slice(&new_fsize.to_le_bytes());

        fh.seek(SeekFrom::Start(toc_off))?;
        fh.write_all(&toc_new)?;
        fh.seek(SeekFrom::Start(0))?;
        fh.write_all(&sb_new)?;
        fh.flush()?;
        fh.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fh.seek(SeekFrom::Start(toc_off));
        let _ = fh.write_all(&toc_old);
        let _ = fh.seek(SeekFrom::Start(0));
        let _ = fh.write_all(&sb_old);
        let _ = fh.set_len(end);
        let _ = fh.flush();
        return Err(PolarError::io("writing updated NUP meta block", err));
    }

    // Validate the resulting file reads back cleanly.
    Nup::open(p)?;
    let set_names: Vec<String> = new_map.keys().map(|&t| record_type_name(t)).collect();
    Ok((
        true,
        format!(
            "{}: {sel} meta block {msize} -> {} bytes ({} set)",
            p.display(),
            block.len(),
            set_names.join(", ")
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nup::tests::build_test_nup;
    use tempfile::NamedTempFile;

    #[test]
    fn sets_and_shows_nup_meta_in_place() {
        let bytes = build_test_nup();
        let mut tmp = NamedTempFile::new().unwrap();
        tmp.write_all(&bytes).unwrap();
        tmp.flush().unwrap();

        let env = EnvOverlay::empty();
        assert_eq!(show(tmp.path(), &env).unwrap(), vec!["base: no meta block"]);

        let (changed, msg) = set_meta(
            tmp.path(),
            &MetaUpdate {
                title: Some("Octopath 0"),
                version: Some("1.0.5"),
                publisher: Some("Square Enix"),
                ..MetaUpdate::default()
            },
        )
        .unwrap();
        assert!(changed);
        assert!(msg.contains("version, title, publisher set"));

        let shown = show(tmp.path(), &env).unwrap();
        assert!(shown.iter().any(|l| l == "  version: 1.0.5"));
        assert!(shown.iter().any(|l| l == "  title: Octopath 0"));
        assert!(shown.iter().any(|l| l == "  publisher: Square Enix"));

        // Setting the exact same values again is a no-op.
        let (changed2, _) = set_meta(
            tmp.path(),
            &MetaUpdate {
                title: Some("Octopath 0"),
                version: Some("1.0.5"),
                publisher: Some("Square Enix"),
                ..MetaUpdate::default()
            },
        )
        .unwrap();
        assert!(!changed2);
    }
}
