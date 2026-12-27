//! Collect registered NRO modules (`nn::ro` NRR SHA-256 registry) from loose files,
//! indexed archives (`data.arc`), boot-stub `main` NSOs, or zstd/raw RomFS scans
//! (port of `dm/tools/nro_collect.py` and `shader_split.py::runtime_nros`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use memchr::memmem;
use polar_containers::{boot_nro, smash_arc};
use polar_core::cancel::CancelToken;
use polar_core::env::EnvOverlay;
use polar_core::log::LogSink;
use polar_core::nso_syms;
use polar_core::romfs::{ReadAt, RomFs};
use polar_core::{PolarError, Result};
use sha2::{Digest, Sha256};

use crate::key::le_u32;

const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
const ONLINE_SDKS: &[(&str, &str)] = &[("EOS_Platform_Create", "Epic Online Services SDK")];

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    let d = h.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&d);
    out
}

fn hex_sha256(hash: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for &b in hash {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Extract every SHA-256 registered by `.nrr` files under `romfs`.
/// Maps `sha256 -> first .nrr filename`.
pub fn nrr_hashes(romfs: &RomFs, only: Option<&str>) -> Result<BTreeMap<[u8; 32], String>> {
    let mut out = BTreeMap::new();
    for wf in romfs.walk_files()? {
        let rel = wf.rel_path;
        let name = rel.rsplit('/').next().unwrap_or(&rel);
        if !name.ends_with(".nrr") {
            continue;
        }
        if let Some(filter) = only {
            if name != filter {
                continue;
            }
        }
        let d = romfs.read_bytes(&rel)?;
        if d.len() < 0x348 || &d[..4] != b"NRR0" {
            continue;
        }
        let tbl_at = if d[5] == 1 { 0x4c0usize } else { 0x340usize };
        let Some(off) = le_u32(&d, tbl_at).map(|v| v as usize) else {
            continue;
        };
        let Some(cnt) = le_u32(&d, tbl_at + 4).map(|v| v as usize) else {
            continue;
        };
        for i in 0..cnt {
            let Some(start) = off.checked_add(32 * i) else {
                break;
            };
            let Some(slice) = d.get(start..start + 32) else {
                break;
            };
            let mut h = [0u8; 32];
            h.copy_from_slice(slice);
            out.entry(h).or_insert_with(|| name.to_owned());
        }
    }
    Ok(out)
}

/// Return an NRO header's total size, or `0` when the bytes do not start an NRO.
pub fn nro_size(h: &[u8]) -> usize {
    if h.len() < 0x40 || &h[0x10..0x14] != b"NRO0" {
        return 0;
    }
    let n = le_u32(h, 0x18).unwrap_or(0) as usize;
    if n > 0x40 && n < (1usize << 30) {
        n
    } else {
        0
    }
}

/// Detect whether an NRO exports a refused online SDK symbol (e.g. Epic Online Services).
pub fn online_sdk(body: &[u8]) -> Option<&'static str> {
    let syms = nso_syms::dynsyms(body).ok()?;
    for sym in syms {
        if !sym.defined {
            continue;
        }
        for &(needle, what) in ONLINE_SDKS {
            if sym.name == needle {
                return Some(what);
            }
        }
    }
    None
}

/// Find an `exefs` sibling directory next to a plain-directory RomFS path, if present.
pub fn exefs_beside(romfs_path: &str) -> Option<PathBuf> {
    let trimmed = romfs_path.trim_end_matches('/');
    let p = Path::new(trimmed);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(p)
    };
    let parent = abs.parent()?;
    let mut entries: Vec<String> = fs::read_dir(parent)
        .ok()?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    entries.sort();
    for name in entries {
        if name.eq_ignore_ascii_case("exefs") {
            let cand = parent.join(&name);
            if cand.is_dir() {
                return Some(cand);
            }
        }
    }
    None
}

/// Decode NROs packed into known boot-stub modules inside `exefs` (via `polar_containers::boot_nro`).
pub fn boot_stub_nros(
    romfs_path: &str,
    exefs_override: Option<&str>,
    env: &EnvOverlay,
) -> Result<Vec<(String, Vec<u8>)>> {
    let exe_str = match exefs_override {
        Some(e) => e.to_owned(),
        None => match exefs_beside(romfs_path) {
            Some(p) => p.to_string_lossy().into_owned(),
            None => return Ok(Vec::new()),
        },
    };
    let exefs = match RomFs::open(&exe_str, env) {
        Ok(r) => r,
        Err(_) => return Ok(Vec::new()),
    };
    let known: BTreeSet<&str> = boot_nro::BUILDS.iter().map(|b| b.build_id).collect();
    let mut out = Vec::new();
    for wf in exefs.walk_files()? {
        let rel = wf.rel_path;
        if rel.contains('/') {
            continue;
        }
        let fh = exefs.open_file(&rel)?;
        let head = fh.read_prefix_at(0, 0x60)?;
        if head.len() < 0x50 || &head[..4] != b"NSO0" {
            continue;
        }
        let mut bid = String::with_capacity(32);
        for &b in &head[0x40..0x50] {
            use std::fmt::Write as _;
            let _ = write!(bid, "{b:02x}");
        }
        if !known.contains(bid.as_str()) {
            continue;
        }
        let whole = fh.read_all()?;
        out.extend(boot_nro::nros(&whole, &rel, env)?);
    }
    Ok(out)
}

/// Runtime NROs loaded outside loose RomFS files (`DM_NRO_DIR` or boot-stub NROs matching NRR).
pub fn runtime_nros(
    romfs_path: &str,
    main_nso_path: &str,
    env: &EnvOverlay,
) -> Result<Vec<(String, Vec<u8>)>> {
    if let Some(dir) = env.get("DM_NRO_DIR") {
        let mut paths: Vec<PathBuf> = fs::read_dir(dir)
            .map_err(|e| PolarError::InvalidInput(format!("DM_NRO_DIR {dir}: {e}")))?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("nro"))
            .collect();
        paths.sort();
        let mut out = Vec::with_capacity(paths.len());
        for p in paths {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("nro.nro")
                .to_owned();
            let body = fs::read(&p).map_err(|e| PolarError::io(p.display().to_string(), e))?;
            out.push((name, body));
        }
        return Ok(out);
    }

    let romfs = RomFs::open(romfs_path, env)?;
    let want = nrr_hashes(&romfs, None)?;
    if want.is_empty() {
        return Ok(Vec::new());
    }
    let exe_dir = main_nso_path
        .rsplit_once('/')
        .map(|(d, _)| d)
        .filter(|d| !d.is_empty());
    let mut got: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    for (_, body) in boot_stub_nros(romfs_path, exe_dir, env)? {
        let h = sha256_bytes(&body);
        if want.contains_key(&h) {
            got.entry(h).or_insert(body);
        }
    }
    Ok(got
        .into_values()
        .enumerate()
        .map(|(i, body)| (format!("nro{i}.nro"), body))
        .collect())
}

/// Hit produced by scanning a byte range of a file for registered NROs.
#[derive(Debug, Clone)]
pub struct NroHit {
    pub sha256: [u8; 32],
    pub rel_path: String,
    pub offset: u64,
    pub how: &'static str,
    pub body: Vec<u8>,
}

fn inflate_zstd_frame_prefix(reader: &dyn ReadAt, offset: u64, max_out: usize) -> Option<Vec<u8>> {
    let probe = reader.read_prefix_at(offset, 0x48000).ok()?;
    let mut dec = zstd::stream::read::Decoder::new(probe.as_slice()).ok()?;
    let mut buf = vec![0u8; max_out];
    let mut filled = 0usize;
    while filled < max_out {
        match dec.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(_) => return None,
        }
    }
    buf.truncate(filled);
    Some(buf)
}

fn inflate_zstd_frame_full(reader: &dyn ReadAt, offset: u64) -> Option<Vec<u8>> {
    struct ReadAtStream<'a> {
        reader: &'a dyn ReadAt,
        pos: u64,
        limit: u64,
    }
    impl Read for ReadAtStream<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.pos >= self.limit {
                return Ok(0);
            }
            let avail = (self.limit - self.pos) as usize;
            let want = buf.len().min(avail);
            self.reader
                .read_exact_at(self.pos, &mut buf[..want])
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            self.pos += want as u64;
            Ok(want)
        }
    }
    let limit = reader.len().min(offset.saturating_add(1u64 << 30));
    let stream = ReadAtStream {
        reader,
        pos: offset,
        limit,
    };
    let mut dec = zstd::stream::read::Decoder::new(stream).ok()?;
    let mut out = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        match dec.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if out.len().saturating_add(n) > (1usize << 30) {
                    return None;
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(_) => return None,
        }
    }
    Some(out)
}

/// Scan `[start, end)` of `reader` for stored `NRO0` modules and zstd frames inflating to one.
pub fn scan_range(
    reader: &dyn ReadAt,
    rel_path: &str,
    start: u64,
    end: u64,
    want: &BTreeSet<[u8; 32]>,
    cancel: &CancelToken,
) -> Result<Vec<NroHit>> {
    let mut hits = Vec::new();
    let total_len = reader.len();
    let end = end.min(total_len);
    if start >= end || want.is_empty() {
        return Ok(hits);
    }

    const CHUNK: usize = 8 << 20;
    const OVERLAP: usize = 0x14;
    let nro_finder = memmem::Finder::new(b"NRO0");
    let zstd_finder = memmem::Finder::new(&ZSTD_MAGIC);

    let mut cursor = start;
    while cursor < end {
        cancel.check()?;
        let win_start = cursor.saturating_sub(OVERLAP as u64);
        let win_end = cursor.saturating_add(CHUNK as u64).min(end);
        let win_len = (win_end - win_start) as usize;
        let buf = reader.read_range(win_start, win_len)?;
        let cut = (cursor - win_start) as usize;

        let mut pos = 0usize;
        while let Some(rel) = nro_finder.find(&buf[pos..]) {
            let p = pos + rel;
            pos = p + 4;
            if p < cut {
                continue;
            }
            let abs_p = win_start + p as u64;
            if abs_p < 0x10 {
                continue;
            }
            let s = abs_p - 0x10;
            if let Ok(head) = reader.read_prefix_at(s, 0x40) {
                let n = nro_size(&head);
                if n > 0 && s.checked_add(n as u64).is_some_and(|e| e <= total_len) {
                    if let Ok(body) = reader.read_range(s, n) {
                        let h = sha256_bytes(&body);
                        if want.contains(&h) {
                            hits.push(NroHit {
                                sha256: h,
                                rel_path: rel_path.to_owned(),
                                offset: s,
                                how: "stored",
                                body,
                            });
                        }
                    }
                }
            }
        }

        let mut zpos = 0usize;
        while let Some(rel) = zstd_finder.find(&buf[zpos..]) {
            let p = zpos + rel;
            zpos = p + 4;
            if p < cut {
                continue;
            }
            let abs_p = win_start + p as u64;
            if let Some(head) = inflate_zstd_frame_prefix(reader, abs_p, 0x40) {
                if nro_size(&head) > 0 {
                    if let Some(body) = inflate_zstd_frame_full(reader, abs_p) {
                        let h = sha256_bytes(&body);
                        if want.contains(&h) {
                            hits.push(NroHit {
                                sha256: h,
                                rel_path: rel_path.to_owned(),
                                offset: abs_p,
                                how: "zstd",
                                body,
                            });
                        }
                    }
                }
            }
        }

        cursor = win_end;
    }
    Ok(hits)
}

/// Summary of a completed NRO collection run.
#[derive(Debug, Clone)]
pub struct NroCollectSummary {
    pub found: usize,
    pub wanted: usize,
    pub refused: usize,
    pub missing: Vec<String>,
}

/// Collect all registered NROs from `romfs_path` into `out_dir`, writing `nro<i>.nro` and `nro.tsv`.
pub fn collect_nros(
    romfs_path: &str,
    out_dir: &Path,
    only_nrr: Option<&str>,
    exefs_override: Option<&str>,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<NroCollectSummary> {
    let romfs = RomFs::open(romfs_path, env)?;
    let mut want = nrr_hashes(&romfs, only_nrr)?;
    if want.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "no NRR file with hashes in {romfs_path}"
        )));
    }
    fs::create_dir_all(out_dir).map_err(|e| PolarError::io(out_dir.display().to_string(), e))?;

    let mut found: BTreeMap<[u8; 32], (String, &'static str, Vec<u8>)> = BTreeMap::new();
    let mut big: Vec<(String, u64)> = Vec::new();
    let mut indexed = 0usize;

    for wf in romfs.walk_files()? {
        let rel = wf.rel_path;
        cancel.check()?;
        if rel.ends_with(".nrr") {
            continue;
        }
        let fh = romfs.open_file(&rel)?;
        let sz = fh.len();
        if sz < 0x40 {
            continue;
        }
        let head = fh.read_prefix_at(0, 0x40)?;
        if nro_size(&head) as u64 == sz {
            let body = fh.read_all()?;
            let h = sha256_bytes(&body);
            if want.contains_key(&h) {
                found.insert(h, (rel, "loose", body));
            }
        } else if head.len() >= 8 && head[..8] == smash_arc::MAGIC {
            indexed += 1;
            let nro_ext = smash_arc::hash40("nro");
            if let Some(entries) = smash_arc::files(&fh, false)? {
                for e in entries {
                    if e.ext_hash40 != nro_ext {
                        continue;
                    }
                    let body = smash_arc::read_entry(&fh, e)?;
                    let h = sha256_bytes(&body);
                    let where_s = format!("{rel}#{:010x}", e.path_hash40);
                    if want.contains_key(&h) {
                        found.insert(h, (where_s, "index", body));
                    } else {
                        let _ = log.emit_red(&format!("{where_s}: an NRO that no NRR registers"));
                    }
                }
            }
        } else {
            big.push((rel, sz));
        }
    }

    for (label, body) in boot_stub_nros(romfs_path, exefs_override, env)? {
        let h = sha256_bytes(&body);
        if want.contains_key(&h) {
            found.entry(h).or_insert((label, "boot-stub", body));
        } else {
            let _ = log.emit_red(&format!(
                "{label}: decoded an NRO that no NRR registers (SHA-256 {}): the decoder or its constants are wrong for this build",
                hex_sha256(&h)
            ));
        }
    }

    if indexed > 0 {
        let _ = log.emit_line(&format!(
            "{} NROs among the current files of {indexed} indexed archive(s); {} registered hashes are superseded copies, left out",
            found.len(),
            want.len().saturating_sub(found.len())
        ));
        want.retain(|h, _| found.contains_key(h));
    }

    let left: BTreeSet<[u8; 32]> = want
        .keys()
        .filter(|h| !found.contains_key(*h))
        .copied()
        .collect();
    if !left.is_empty() && !big.is_empty() {
        let total_gb: f64 = big.iter().map(|(_, s)| *s as f64).sum::<f64>() / (1u64 << 30) as f64;
        let _ = log.emit_line(&format!(
            "{} registered NROs, {} loose; scanning {} files ({total_gb:.1} GB) for the other {}",
            want.len(),
            found.len(),
            big.len(),
            left.len()
        ));
        for (rel, sz) in &big {
            cancel.check()?;
            let fh = romfs.open_file(rel)?;
            for hit in scan_range(&fh, rel, 0, *sz, &left, cancel)? {
                found.entry(hit.sha256).or_insert_with(|| {
                    (
                        format!("{}+{:#x}", hit.rel_path, hit.offset),
                        hit.how,
                        hit.body,
                    )
                });
            }
        }
    }

    let mut rows = Vec::new();
    let mut idx = 0usize;
    let mut refused = 0usize;
    let mut total_bytes = 0usize;
    for (h, (where_s, how, body)) in &found {
        total_bytes += body.len();
        let hex = hex_sha256(h);
        let nrr_name = want.get(h).map(String::as_str).unwrap_or("");
        if let Some(what) = online_sdk(body) {
            rows.push(format!(
                "refused\t{hex}\t{}\t{nrr_name}\t{how} {where_s} ({what})",
                body.len()
            ));
            refused += 1;
            continue;
        }
        let name = format!("nro{idx}");
        idx += 1;
        let dest = out_dir.join(format!("{name}.nro"));
        fs::write(&dest, body).map_err(|e| PolarError::io(dest.display().to_string(), e))?;
        rows.push(format!(
            "{name}\t{hex}\t{}\t{nrr_name}\t{how} {where_s}",
            body.len()
        ));
    }
    if refused > 0 {
        let _ = log.emit_line(&format!(
            "{refused} NRO(s) of an online SDK refused, not rewritten (listed as refused in nro.tsv)"
        ));
    }
    let mut tsv = String::from("# name\tsha256\tsize\tnrr\twhere\n");
    for row in &rows {
        tsv.push_str(row);
        tsv.push('\n');
    }
    let tsv_path = out_dir.join("nro.tsv");
    fs::write(&tsv_path, tsv).map_err(|e| PolarError::io(tsv_path.display().to_string(), e))?;

    let missing: Vec<String> = want
        .keys()
        .filter(|h| !found.contains_key(*h))
        .map(hex_sha256)
        .collect();
    let mb = total_bytes as f64 / (1u64 << 20) as f64;
    let _ = log.emit_line(&format!(
        "{} of {} registered NROs found ({mb:.1} MB) -> {}",
        found.len(),
        want.len(),
        out_dir.display()
    ));
    if let Some(first) = missing.first() {
        let _ = log.emit_red(&format!(
            "{} registered NROs not found, first {first}",
            missing.len()
        ));
        return Err(PolarError::InvalidInput(format!(
            "{} registered NROs not found, first {first}",
            missing.len()
        )));
    }
    Ok(NroCollectSummary {
        found: found.len(),
        wanted: want.len(),
        refused,
        missing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn make_nro(size: usize) -> Vec<u8> {
        let mut b = vec![0u8; size];
        b[0x10..0x14].copy_from_slice(b"NRO0");
        b[0x18..0x1c].copy_from_slice(&(size as u32).to_le_bytes());
        b
    }

    fn make_nrr(hashes: &[[u8; 32]], version: u8) -> Vec<u8> {
        let off: usize = if version == 1 { 0x4e0 } else { 0x360 };
        let mut d = vec![0u8; off + 32 * hashes.len()];
        d[..4].copy_from_slice(b"NRR0");
        d[5] = version;
        let tbl_at = if version == 1 { 0x4c0 } else { 0x340 };
        d[tbl_at..tbl_at + 4].copy_from_slice(&(off as u32).to_le_bytes());
        d[tbl_at + 4..tbl_at + 8].copy_from_slice(&(hashes.len() as u32).to_le_bytes());
        for (i, h) in hashes.iter().enumerate() {
            d[off + 32 * i..off + 32 * (i + 1)].copy_from_slice(h);
        }
        d
    }

    #[test]
    fn collect_loose_and_zstd_nros() {
        let tmp = TempDir::new().unwrap();
        let romfs_dir = tmp.path().join("romfs");
        let out_dir = tmp.path().join("out");
        fs::create_dir_all(romfs_dir.join(".nrr")).unwrap();

        let nro1 = make_nro(0x200);
        let mut nro2 = make_nro(0x240);
        nro2[0x40] = 0x42;
        let h1 = sha256_bytes(&nro1);
        let h2 = sha256_bytes(&nro2);

        fs::write(romfs_dir.join("a.nro"), &nro1).unwrap();
        let z2 = zstd::stream::encode_all(nro2.as_slice(), 1).unwrap();
        let mut blob = vec![0xaa; 32];
        blob.extend_from_slice(&z2);
        fs::write(romfs_dir.join("packed.bin"), &blob).unwrap();
        fs::write(romfs_dir.join(".nrr/test.nrr"), make_nrr(&[h1, h2], 1)).unwrap();

        let env = EnvOverlay::default();
        let log = LogSink::in_memory();
        let cancel = CancelToken::new();
        let summary = collect_nros(
            &romfs_dir.to_string_lossy(),
            &out_dir,
            None,
            None,
            &env,
            &log,
            &cancel,
        )
        .unwrap();
        assert_eq!(summary.found, 2);
        assert_eq!(summary.wanted, 2);
        assert!(out_dir.join("nro0.nro").is_file());
        assert!(out_dir.join("nro1.nro").is_file());
        let tsv = fs::read_to_string(out_dir.join("nro.tsv")).unwrap();
        assert!(tsv.contains("loose a.nro"));
        assert!(tsv.contains("zstd packed.bin+0x20"));
    }
}
