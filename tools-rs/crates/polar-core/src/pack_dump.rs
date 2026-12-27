//! Dump folder and `.nup` layout scanner & packer (port of `scripts/pack_dump.py`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::cnmt;
use crate::env::EnvOverlay;
use crate::error::{PolarError, Result};
use crate::nup::{self, Nup};
use crate::romfs::RomFs;
use crate::romfs_image;

/// Title ID mask without platform byte (`01` Switch 1, `04` Switch 2).
pub const TITLE_NUMBER: u64 = 0x00FF_FFFF_FFFF_FFFF;

/// Compute an add-on's index (`DM_AOC_DIR` name) relative to application program ID `app`.
pub fn dlc_index(tid: u64, app: u64) -> i64 {
    let lhs = (tid & TITLE_NUMBER) as i128;
    let rhs = ((app & TITLE_NUMBER) & !0xFF) as i128;
    (lhs - rhs - 0x1000) as i64
}

/// Extract the ACI0 program ID from `main.npdm` bytes.
pub fn program_id_from_bytes(d: &[u8], label: &str) -> Result<u64> {
    if d.len() < 0x78 || &d[..4] != b"META" {
        return Err(PolarError::InvalidInput(format!("{label}: not an NPDM")));
    }
    let off = u32::from_le_bytes([d[0x70], d[0x71], d[0x72], d[0x73]]) as usize;
    let size = u32::from_le_bytes([d[0x74], d[0x75], d[0x76], d[0x77]]) as usize;
    if size < 0x18
        || off.checked_add(0x18).is_none_or(|e| e > d.len())
        || &d[off..off + 4] != b"ACI0"
    {
        return Err(PolarError::InvalidInput(format!(
            "{label}: no ACI0 section"
        )));
    }
    Ok(u64::from_le_bytes([
        d[off + 0x10],
        d[off + 0x11],
        d[off + 0x12],
        d[off + 0x13],
        d[off + 0x14],
        d[off + 0x15],
        d[off + 0x16],
        d[off + 0x17],
    ]))
}

/// Read the ACI0 program ID from a `main.npdm` path (plain file or `.nup:` virtual path).
pub fn program_id(npdm_path: &str, env: &EnvOverlay) -> Result<u64> {
    let bytes = if let Some((file, rest)) = nup::split_virtual(npdm_path) {
        let n = Nup::open_with_env(&file, env)?;
        let node = n.node(&rest)?;
        n.read_node(node)?
    } else {
        fs::read(npdm_path).map_err(|e| PolarError::io(format!("reading {npdm_path}"), e))?
    };
    program_id_from_bytes(&bytes, npdm_path)
}

/// Find the package root (`exefs/` or `romfs/`) inside a version folder.
pub fn package_root(v: &Path) -> PathBuf {
    for r in [
        v.to_path_buf(),
        v.join("program/0"),
        v.join("program/0/program"),
    ] {
        if r.join("exefs").is_dir() || r.join("romfs").is_dir() {
            return r;
        }
    }
    v.to_path_buf()
}

pub fn base_dir(dump: &Path) -> PathBuf {
    package_root(&dump.join("base"))
}

/// Map `{version -> package_root}` for `updates/<version>/` inside a folder dump.
pub fn updates(dump: &Path) -> BTreeMap<u32, PathBuf> {
    let mut out = BTreeMap::new();
    let up_dir = dump.join("updates");
    let Ok(rd) = fs::read_dir(&up_dir) else {
        return out;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if name.bytes().all(|b| b.is_ascii_digit()) {
                    if let Ok(ver) = name.parse::<u32>() {
                        out.insert(ver, package_root(&p));
                    }
                }
            }
        }
    }
    out
}

/// Check whether `folder` has a valid folder dump layout.
pub fn is_dump(folder: &Path) -> bool {
    let ups = updates(folder);
    let base = base_dir(folder);
    let has_npdm = base.join("exefs/main.npdm").is_file()
        || ups.values().any(|v| v.join("exefs/main.npdm").is_file());
    let has_romfs = base.join("romfs").is_dir() || ups.values().any(|v| v.join("romfs").is_dir());
    has_npdm && has_romfs
}

/// Locate the `main.npdm` used to determine a folder dump's title ID.
pub fn main_npdm(folder: &Path) -> PathBuf {
    let base = base_dir(folder).join("exefs/main.npdm");
    if base.is_file() {
        return base;
    }
    let ups = updates(folder);
    for (_, v) in ups.into_iter().rev() {
        let cand = v.join("exefs/main.npdm");
        if cand.is_file() {
            return cand;
        }
    }
    base
}

/// Scanned contents of a dump folder or `.nup` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanResult {
    pub title_id: u64,
    /// Update version -> package root path (plain path or `<file>.nup:update/<ver>`).
    pub versions: BTreeMap<u32, String>,
    /// DLC title ID (normalized into game's range) -> RomFS path.
    pub dlc: BTreeMap<u64, String>,
}

/// Scan a `.nup` (or `.nsp`) file and any sibling `.nup`/`.nsp` files belonging to the same title.
pub fn nup_scan(path: impl AsRef<Path>, env: &EnvOverlay) -> Result<ScanResult> {
    let p = path.as_ref();
    let n = Nup::open_with_env(p, env)?;
    let npath = n.path.display().to_string();

    let mut code_candidates: Vec<&nup::Package> = n
        .packages
        .iter()
        .filter(|pk| pk.kind == nup::BASE)
        .collect();
    let mut up_pkgs: Vec<&nup::Package> = n
        .packages
        .iter()
        .filter(|pk| pk.kind == nup::UPDATE)
        .collect();
    up_pkgs.sort_by_key(|a| std::cmp::Reverse(a.version));
    code_candidates.extend(up_pkgs);

    let mut app_opt = None;
    for pk in code_candidates {
        if pk.exefs == nup::NONE {
            continue;
        }
        if let Some(sel) = pk.selector() {
            let npdm_rel = format!("{sel}/exefs/main.npdm");
            if let Ok(node) = n.node(&npdm_rel) {
                if !n.is_dir(node) {
                    let bytes = n.read_node(node)?;
                    app_opt = Some(program_id_from_bytes(
                        &bytes,
                        &format!("{npath}:{npdm_rel}"),
                    )?);
                    break;
                }
            }
        }
    }
    let app = app_opt.ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "{}: no package with exefs/main.npdm (neither the base nor an update)",
            p.display()
        ))
    })?;
    if (app & 0xF00) != 0 {
        return Err(PolarError::InvalidInput(format!(
            "{}: base program ID {app:016X} is not a base title ID",
            p.display()
        )));
    }

    let mut versions = BTreeMap::new();
    for pk in &n.packages {
        if pk.kind == nup::UPDATE {
            if let Some(sel) = pk.selector() {
                versions.insert(pk.version, format!("{npath}:{sel}"));
            }
        }
    }
    let has_romfs = n
        .packages
        .iter()
        .any(|pk| matches!(pk.kind, nup::BASE | nup::UPDATE) && pk.romfs != nup::NONE);
    if !has_romfs {
        return Err(PolarError::InvalidInput(format!(
            "{}: no RomFS in the base or an update",
            p.display()
        )));
    }

    let mut dlc = BTreeMap::new();
    for pk in &n.packages {
        if pk.kind != nup::ADDON {
            continue;
        }
        let idx = dlc_index(pk.title_id, app);
        if !(1..=2000).contains(&idx) {
            return Err(PolarError::InvalidInput(format!(
                "{}: add-on {:016X} is not a DLC of {app:016X}",
                p.display(),
                pk.title_id
            )));
        }
        if pk.romfs == nup::NONE {
            return Err(PolarError::InvalidInput(format!(
                "{}: add-on {:016X} has no RomFS",
                p.display(),
                pk.title_id
            )));
        }
        if let Some(sel) = pk.selector() {
            let norm_tid = (app & !0xFF) + 0x1000 + (idx as u64);
            dlc.insert(norm_tid, format!("{npath}:{sel}/romfs"));
        }
    }

    // Check sibling .nsp / .nup files in the same folder.
    if let Some(parent) = n.path.parent() {
        let mut siblings = Vec::new();
        if let Ok(rd) = fs::read_dir(parent) {
            for entry in rd.flatten() {
                let sp = entry.path();
                if sp == n.path {
                    continue;
                }
                let ext = sp.extension().and_then(|e| e.to_str());
                if matches!(ext, Some("nsp" | "nup")) {
                    siblings.push(sp);
                }
            }
        }
        siblings.sort();
        for f in siblings {
            let Ok(m) = Nup::open_with_env(&f, env) else {
                continue;
            };
            let mpath = m.path.display().to_string();
            for pk in &m.packages {
                if pk.kind == nup::ADDON && pk.romfs != nup::NONE {
                    let idx = dlc_index(pk.title_id, app);
                    if (1..=2000).contains(&idx) {
                        if let Some(sel) = pk.selector() {
                            let norm_tid = (app & !0xFF) + 0x1000 + (idx as u64);
                            dlc.entry(norm_tid)
                                .or_insert_with(|| format!("{mpath}:{sel}/romfs"));
                        }
                    }
                } else if pk.kind == nup::UPDATE
                    && pk.title_id == app
                    && pk.exefs != nup::NONE
                    && pk.romfs != nup::NONE
                {
                    if let Some(sel) = pk.selector() {
                        versions
                            .entry(pk.version)
                            .or_insert_with(|| format!("{mpath}:{sel}"));
                    }
                }
            }
        }
    }

    Ok(ScanResult {
        title_id: app,
        versions,
        dlc,
    })
}

/// Scan either a `.nup`/`.nsp` file or a dump folder.
pub fn scan(dump: impl AsRef<Path>, env: &EnvOverlay) -> Result<ScanResult> {
    let dump = dump.as_ref();
    if nup::is_nup(dump, env) {
        return nup_scan(dump, env);
    }
    if !is_dump(dump) {
        return Err(PolarError::InvalidInput(format!(
            "{}: no base/exefs/main.npdm (or an update's exefs/main.npdm) and base/romfs (or an update's romfs), in the console's layout base/program/0/ and updates/<version>/program/0/ or in the flattened one",
            dump.display()
        )));
    }
    let npdm_p = main_npdm(dump);
    let app = program_id(&npdm_p.display().to_string(), env)?;
    if (app & 0xF00) != 0 {
        return Err(PolarError::InvalidInput(format!(
            "{}: base program ID {app:016X} is not a base title ID",
            dump.display()
        )));
    }
    let versions: BTreeMap<u32, String> = updates(dump)
        .into_iter()
        .map(|(v, p)| (v, p.display().to_string()))
        .collect();

    let mut dlc = BTreeMap::new();
    let mut patches = BTreeMap::new();
    let mut dlc_dirs = Vec::new();
    for root_name in ["dlc", "addons"] {
        let r = dump.join(root_name);
        if let Ok(rd) = fs::read_dir(&r) {
            for entry in rd.flatten() {
                if entry.path().is_dir() {
                    dlc_dirs.push(entry.path());
                }
            }
        }
    }
    dlc_dirs.sort();
    for d in dlc_dirs {
        let name = d.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
            PolarError::InvalidInput(format!("{}: not a DLC title ID", d.display()))
        })?;
        let tid = u64::from_str_radix(name, 16).map_err(|_| {
            PolarError::InvalidInput(format!("{}: not a DLC title ID", d.display()))
        })?;
        if let Some(addon) = data_patch_of(&d, tid)? {
            let idx = dlc_index(addon, app);
            if !(1..=2000).contains(&idx) {
                return Err(PolarError::InvalidInput(format!(
                    "{}: data patch {tid:016X} of {addon:016X}, which is not a DLC of {app:016X}",
                    d.display()
                )));
            }
            let norm = (app & !0xFF) + 0x1000 + (idx as u64);
            patches.insert(norm, dlc_romfs(&d)?.display().to_string());
            continue;
        }
        let idx = dlc_index(tid, app);
        if !(1..=2000).contains(&idx) {
            return Err(PolarError::InvalidInput(format!(
                "{}: {tid:016X} is not a DLC of {app:016X}",
                d.display()
            )));
        }
        let norm = (app & !0xFF) + 0x1000 + (idx as u64);
        dlc.insert(norm, dlc_romfs(&d)?.display().to_string());
    }
    dlc.extend(patches);

    Ok(ScanResult {
        title_id: app,
        versions,
        dlc,
    })
}

/// Add-on RomFS roots read alongside a Switch 2 Edition program `n > 0`.
pub fn split_addons(app: u64, dlc: &BTreeMap<u64, String>) -> Vec<String> {
    if (app & 0xFF) != 0 {
        dlc.values().cloned().collect()
    } else {
        Vec::new()
    }
}

/// Return the add-on ID if flattened DLC folder `d` is a data patch, else `None`.
pub fn data_patch_of(d: &Path, tid: u64) -> Result<Option<u64>> {
    let mut subdirs = vec![d.to_path_buf()];
    if let Ok(rd) = fs::read_dir(d) {
        let mut kids: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        kids.sort();
        subdirs.extend(kids);
    }
    if subdirs
        .iter()
        .any(|v| v.join("base").is_dir() || v.join("updates").is_dir())
    {
        return Ok(None);
    }
    let mut recs = Vec::new();
    for v in &subdirs {
        let meta = v.join("meta");
        if meta.is_dir() {
            let mut files: Vec<PathBuf> = fs::read_dir(&meta)
                .map_err(|e| PolarError::io(format!("reading {}", meta.display()), e))?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("cnmt"))
                .collect();
            files.sort();
            for f in files {
                recs.push(cnmt::read(&f)?);
            }
        }
    }
    if let Some(patch) = recs.iter().find(|r| r.kind == cnmt::DATA_PATCH) {
        return Ok(Some(patch.data_id.unwrap_or(tid - 0x800)));
    }
    if recs.iter().any(|r| r.kind == cnmt::ADDON) || (tid & 0x800) == 0 {
        return Ok(None);
    }
    Ok(Some(tid - 0x800))
}

/// Locate the RomFS folder inside a DLC folder (`dlc/<DLC title ID>/`).
pub fn dlc_romfs(d: &Path) -> Result<PathBuf> {
    let name = d
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| PolarError::InvalidInput(format!("{}: invalid DLC folder", d.display())))?;
    let tid = u64::from_str_radix(name, 16)
        .map_err(|_| PolarError::InvalidInput(format!("{}: not a DLC title ID", d.display())))?;

    let package_roms = |v: &Path| -> Vec<PathBuf> {
        let mut r1 = Vec::new();
        let mut r2 = Vec::new();
        let prog = v.join("program");
        if let Ok(rd) = fs::read_dir(&prog) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.join("romfs").is_dir() {
                    r1.push(p.join("romfs"));
                }
                if p.join("data/romfs").is_dir() {
                    r2.push(p.join("data/romfs"));
                }
            }
        }
        r1.sort();
        r2.sort();
        r1.extend(r2);
        r1
    };

    let mut vers: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    let mut kids: Vec<PathBuf> = fs::read_dir(d)
        .map_err(|e| PolarError::io(format!("reading {}", d.display()), e))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.file_name().and_then(|n| n.to_str()) != Some("romfs"))
        .collect();
    kids.sort();

    for n in kids {
        let found = if n.join("romfs").is_dir() {
            vec![n.join("romfs")]
        } else {
            let addon_recs: Vec<_> = cnmt::records(n.join("base"))?
                .into_iter()
                .filter(|r| r.kind == cnmt::ADDON)
                .collect();
            if let Some(wrong) = addon_recs.iter().find(|r| r.id != tid) {
                return Err(PolarError::InvalidInput(format!(
                    "{}: its content meta record is of add-on {:016X}, the folder is {tid:016X}",
                    n.join("base").display(),
                    wrong.id
                )));
            }
            let want = addon_recs.iter().find_map(|r| r.data_patch_id);
            let mut ups: Vec<(u32, PathBuf)> = Vec::new();
            if let Ok(rd) = fs::read_dir(n.join("updates")) {
                for entry in rd.flatten() {
                    let u = entry.path();
                    if u.is_dir() {
                        for r in cnmt::records(&u)?
                            .into_iter()
                            .filter(|r| r.kind == cnmt::DATA_PATCH)
                        {
                            if r.data_id != Some(tid) || want.is_some_and(|w| r.id != w) {
                                return Err(PolarError::InvalidInput(format!(
                                    "{}: its content meta record is data patch {:016X} of add-on {:016X}; this is add-on {tid:016X}",
                                    u.display(),
                                    r.id,
                                    r.data_id.unwrap_or(0)
                                )));
                            }
                        }
                        if let Some(uname) = u.file_name().and_then(|s| s.to_str()) {
                            if let Ok(ver) = uname.parse::<u32>() {
                                ups.push((ver, u));
                            }
                        }
                    }
                }
            }
            ups.sort_by_key(|a| std::cmp::Reverse(a.0));
            let mut chosen = Vec::new();
            for (_, u) in ups {
                let r = package_roms(&u);
                if !r.is_empty() {
                    chosen = r;
                    break;
                }
            }
            if chosen.is_empty() {
                chosen = package_roms(&n.join("base"));
            }
            chosen
        };
        if !found.is_empty() {
            vers.push((n, found));
        }
    }

    if vers.len() > 1
        && vers.iter().all(|(p, _)| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit()))
        })
    {
        vers.sort_by_key(|(p, _)| {
            p.file_name()
                .and_then(|n| n.to_str())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0)
        });
        if let Some(last) = vers.pop() {
            vers = vec![last];
        }
    }

    let roms: Vec<PathBuf> = if vers.is_empty() {
        if d.join("romfs").is_dir() {
            vec![d.join("romfs")]
        } else {
            Vec::new()
        }
    } else {
        vers.into_iter().flat_map(|(_, r)| r).collect()
    };

    if roms.len() != 1 {
        return Err(PolarError::InvalidInput(format!(
            "{}: expected one RomFS folder (<version>/base/program/<index>/romfs and its updates/<version>/, or <version>/romfs), found {}",
            d.display(),
            roms.len()
        )));
    }
    Ok(roms.into_iter().next().unwrap_or_default())
}

/// Resolve the folder of version `ver` (0 = base, >0 = entry in `vers`).
pub fn version_dir(
    dump: &Path,
    vers: &BTreeMap<u32, String>,
    ver: u32,
    env: &EnvOverlay,
) -> Result<String> {
    if ver != 0 {
        return vers.get(&ver).cloned().ok_or_else(|| {
            PolarError::InvalidInput(format!("no updates/{ver} in {}", dump.display()))
        });
    }
    if nup::is_nup(dump, env) {
        let n = Nup::open_with_env(dump, env)?;
        Ok(format!("{}:base", n.path.display()))
    } else {
        Ok(base_dir(dump).display().to_string())
    }
}

/// Resolve a version's `exefs` or `romfs`, falling back to `base` when the update omits that part.
pub fn version_part(
    dump: &Path,
    vers: &BTreeMap<u32, String>,
    ver: u32,
    part: &str,
    env: &EnvOverlay,
) -> Result<String> {
    let vdir = version_dir(dump, vers, ver, env)?;
    let own = format!("{vdir}/{part}");
    let has = RomFs::open(&own, env)
        .and_then(|rfs| {
            if part == "exefs" {
                Ok(rfs.is_file("main"))
            } else {
                Ok(rfs.is_dir("") && !rfs.list_dir("")?.is_empty())
            }
        })
        .unwrap_or(false);
    if has || ver == 0 {
        return Ok(own);
    }
    let base = format!("{}/{part}", version_dir(dump, vers, 0, env)?);
    let base_ok = RomFs::open(&base, env).is_ok_and(|rfs| rfs.is_dir(""));
    Ok(if base_ok { base } else { own })
}

/// Copy all non-hidden ExeFS files from `src` (plain dir or `.nup:` path) into `dst`.
pub fn copy_exefs(src: &str, dst: &Path, env: &EnvOverlay) -> Result<()> {
    let rfs = RomFs::open(src, env)?;
    let files: Vec<String> = rfs
        .list_dir("")?
        .into_iter()
        .filter(|(name, is_dir)| !*is_dir && !name.starts_with('.'))
        .map(|(name, _)| name)
        .collect();

    let tmp = dst.with_file_name(format!(
        "{}.partial",
        dst.file_name().and_then(|n| n.to_str()).unwrap_or("ExeFS")
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp)
        .map_err(|e| PolarError::io(format!("creating {}", tmp.display()), e))?;
    for f in &files {
        let data = rfs.read_bytes(f)?;
        fs::write(tmp.join(f), data)
            .map_err(|e| PolarError::io(format!("writing {}", tmp.join(f).display()), e))?;
    }
    let _ = fs::remove_dir_all(dst);
    fs::rename(&tmp, dst).map_err(|e| PolarError::io(format!("renaming to {}", dst.display()), e))
}

/// Pack one game version's `ExeFS/` and `RomFS.img` into `out_dir`.
pub fn pack_version(src: &str, app: u64, out_dir: &Path, env: &EnvOverlay) -> Result<()> {
    let npdm_path = format!("{src}/exefs/main.npdm");
    let pid = program_id(&npdm_path, env)?;
    if pid != app {
        return Err(PolarError::InvalidInput(format!(
            "{src}: program ID {pid:016X}, the base is {app:016X}"
        )));
    }
    copy_exefs(&format!("{src}/exefs"), &out_dir.join("ExeFS"), env)?;
    let _ = romfs_image::pack(
        &format!("{src}/romfs"),
        out_dir.join("RomFS.img"),
        true,
        env,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn make_npdm(program_id: u64, sys_resource: u32) -> Vec<u8> {
        let mut buf = vec![0u8; 0xA0];
        buf[0..4].copy_from_slice(b"META");
        buf[0x0C] = 1; // 64-bit
        buf[0x14..0x18].copy_from_slice(&sys_resource.to_le_bytes());
        buf[0x70..0x74].copy_from_slice(&0x80u32.to_le_bytes());
        buf[0x74..0x78].copy_from_slice(&0x20u32.to_le_bytes());
        buf[0x80..0x84].copy_from_slice(b"ACI0");
        buf[0x90..0x98].copy_from_slice(&program_id.to_le_bytes());
        buf
    }

    #[test]
    fn scans_folder_dump_and_computes_dlc_index() {
        assert_eq!(dlc_index(0x0100_1510_0B51_5001, 0x0400_1510_0B51_4001), 1);

        let dir = TempDir::new().unwrap();
        let tid = 0x0100_5270_232F_2000u64;
        fs::create_dir_all(dir.path().join("base/exefs")).unwrap();
        fs::create_dir_all(dir.path().join("base/romfs")).unwrap();
        fs::create_dir_all(dir.path().join("updates/327680/exefs")).unwrap();
        fs::create_dir_all(dir.path().join("updates/327680/romfs")).unwrap();
        fs::write(
            dir.path().join("base/exefs/main.npdm"),
            make_npdm(tid, 0x0200_0000),
        )
        .unwrap();
        fs::write(dir.path().join("base/exefs/main"), b"NSO0").unwrap();
        fs::write(dir.path().join("base/romfs/data.bin"), b"1234").unwrap();

        let env = EnvOverlay::empty();
        let scanned = scan(dir.path(), &env).unwrap();
        assert_eq!(scanned.title_id, tid);
        assert!(scanned.versions.contains_key(&327680));
        assert!(scanned.dlc.is_empty());
    }
}
