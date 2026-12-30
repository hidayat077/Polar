//! On-device Android shader preparation auditor & simulator on Linux
//! (port of `scripts/test_ondevice_shaders.py`).
//!
//! Modes:
//! - `audit` (default, <1s): checks `shader_map.tsv` parity (`same_map` / `absent_optional`),
//!   `pkg/*.bin` `BTCDBTCD` record structure and shifted-magic bugs, `DMSH_VK_REQUIRE_ALL=1`
//!   completeness against `vk_delta.tsv` (`-` rows for current `DMSH_VK_CHAIN`), `inputs.tsv`,
//!   and `shader_seen.tsv` sanity.
//! - `aot-check`: build/verify host NativeAOT `libdmsh_xlate.{so,dylib}` cached by `xlate_tree::sha()`.
//! - `smoke`: run `vk_android_build` in APK mode on a deterministic high-signal key subset.
//! - `full`: run `vk_android_build` in APK mode on all / selected keys (optionally with `--split`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use memchr::memmem;
use polar_core::{game, pack_dump, CancelToken, EnvOverlay, LogSink, PolarError, Result};
use polar_shader_split::pipeline::{run_split, SplitArgs, LIST_SEP};
use polar_xlate::{XlateBackend, ENV_XLATE_BACKEND, ENV_XLATE_FALLBACK};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::chain;
use crate::delta::{not_built_there, parse_manifest, Manifest};
use crate::ffi;
use crate::xlate_tree;

pub const BTCD_MAGIC: &[u8; 8] = b"BTCDBTCD";
pub const CTL_MAGIC: [u8; 4] = [0x34, 0x12, 0x76, 0x98];
pub const CS_MAGIC: [u8; 4] = [0x79, 0x56, 0x34, 0x12];
pub const GFX_MAGIC: [u8; 4] = [0x78, 0x56, 0x34, 0x12];
pub const RES_MAGIC: &[u8; 8] = b"DMVKRES1";

/// One parsed row of `shader_map.tsv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapEntry {
    pub pkg: String,
    pub index: usize,
    pub stage: String,
    pub key: String,
    pub source: String,
}

/// One structural issue found while scanning `pkg/*.bin`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkgIssue {
    pub pkg: String,
    pub index: i64,
    pub key: String,
    pub kind: String,
    pub detail: String,
}

/// Per-key record metadata collected by [`scan_pkg_records`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkgMeta {
    pub pkg: String,
    pub index: usize,
    pub stage: String,
    pub code_len: usize,
    pub magic: Vec<u8>,
    pub empty: bool,
}

/// One shader status row from `_vk_build.json` or `results/*.r`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildResultRow {
    pub key: String,
    pub st: String,
    pub err: String,
}

/// Structured audit report returned by [`audit_build`].
#[derive(Debug, Clone)]
pub struct AuditReport {
    pub ok: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub unexcused_failures: Vec<BuildResultRow>,
    pub excused_failures: Vec<String>,
    pub pkg_issues: Vec<PkgIssue>,
    pub pkg_meta: HashMap<String, PkgMeta>,
    pub chain: String,
}

fn is_hex16(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn default_cache_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".cache/polar-ondevice-sim")
}

/// Read `DMSH_VK_CHAIN` from `dm/gfx/nvn/dmsh_chain_vk.h`.
pub fn vk_chain(repo: &Path) -> Result<String> {
    let hdr = repo.join("dm/gfx/nvn/dmsh_chain_vk.h");
    chain::committed_version(&hdr, "DMSH_VK_CHAIN")
        .ok_or_else(|| PolarError::InvalidInput(format!("{} has no DMSH_VK_CHAIN", hdr.display())))
}

/// Non-comment lines of a TSV table (`ShaderLibs.tableRows`).
pub fn table_rows(path: &Path) -> Result<Vec<String>> {
    let text = fs::read_to_string(path)
        .map_err(|e| PolarError::io(format!("reading {}", path.display()), e))?;
    Ok(text
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(str::to_owned)
        .collect())
}

/// Keys (column 4) of `shader_map.tsv` package rows.
pub fn map_keys(path: &Path) -> Result<HashSet<String>> {
    let text = fs::read_to_string(path)
        .map_err(|e| PolarError::io(format!("reading {}", path.display()), e))?;
    let mut keys = HashSet::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() > 4 && cols[0].ends_with(".bin") {
            keys.insert(cols[3].to_owned());
        }
    }
    Ok(keys)
}

/// Parsed rows `(pkg, index, stage, key, source)` from `shader_map.tsv`.
pub fn read_map_entries(path: &Path) -> Result<Vec<MapEntry>> {
    let text = fs::read_to_string(path)
        .map_err(|e| PolarError::io(format!("reading {}", path.display()), e))?;
    let mut out = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() > 4 && cols[0].ends_with(".bin") {
            if let Ok(index) = cols[1].parse::<usize>() {
                out.push(MapEntry {
                    pkg: cols[0].to_owned(),
                    index,
                    stage: cols[2].to_owned(),
                    key: cols[3].to_owned(),
                    source: cols[4].to_owned(),
                });
            }
        }
    }
    Ok(out)
}

/// Mirror of `ShaderLibs.sameMap`: identical non-comment rows in identical order.
pub fn same_map(profile_map: &Path, split_map: &Path) -> Result<bool> {
    Ok(table_rows(profile_map)? == table_rows(split_map)?)
}

/// Read `shader_versions` tokens (`v<digits>`) from `game.tsv`.
pub fn shader_versions(game_dir: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(game_dir.join("game.tsv")) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('\t') {
            if k.trim() == "shader_versions" {
                for tok in v.split_whitespace() {
                    if let Some(rest) = tok.strip_prefix('v') {
                        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                            out.push(tok.to_owned());
                        }
                    }
                }
            }
        }
    }
    out
}

/// Keys belonging only to other game versions registered in `shader_versions`.
pub fn other_version_keys(game_dir: &Path, version: Option<u32>) -> HashSet<String> {
    let Some(ver) = version else {
        return HashSet::new();
    };
    let listed = shader_versions(game_dir);
    let want_v = format!("v{ver}");
    if !listed.iter().any(|v| v == &want_v) {
        return HashSet::new();
    }
    let others: Vec<&str> = listed
        .iter()
        .map(String::as_str)
        .filter(|v| *v != want_v)
        .collect();
    if others.is_empty() {
        return HashSet::new();
    }
    let Ok(text) = fs::read_to_string(game_dir.join("shader_map.tsv")) else {
        return HashSet::new();
    };
    let mut keys = HashSet::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() <= 4 || !cols[0].ends_with(".bin") {
            continue;
        }
        let src = cols[4];
        let hits = others.iter().any(|v| {
            let pref = format!("/{v}/");
            if src.starts_with(&pref) {
                return true;
            }
            let at = format!("@{v}");
            if let Some(i) = src.find(&at) {
                let next_byte = src.as_bytes().get(i + at.len());
                if !next_byte.is_some_and(u8::is_ascii_digit) {
                    return true;
                }
            }
            false
        });
        if hits {
            keys.insert(cols[3].to_owned());
        }
    }
    keys
}

/// Read keys from `shader_optional.tsv`.
pub fn optional_keys(game_dir: &Path) -> HashSet<String> {
    let Ok(text) = fs::read_to_string(game_dir.join("shader_optional.tsv")) else {
        return HashSet::new();
    };
    let mut keys = HashSet::new();
    for line in text.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        let k = s.split('\t').next().unwrap_or("").trim();
        if is_hex16(k) {
            keys.insert(k.to_owned());
        }
    }
    keys
}

/// Mirror of `ShaderLibs.absentOptional`.
pub fn absent_optional(
    game_dir: &Path,
    split_map: &Path,
    version: Option<u32>,
) -> Result<Option<Vec<String>>> {
    let want = map_keys(&game_dir.join("shader_map.tsv"))?;
    let have = map_keys(split_map)?;
    if have.iter().any(|k| !want.contains(k)) {
        return Ok(None);
    }
    let mut missing: Vec<String> = want.difference(&have).cloned().collect();
    missing.sort();
    if missing.is_empty() {
        return Ok(None);
    }
    let mut allowed = optional_keys(game_dir);
    allowed.extend(other_version_keys(game_dir, version));
    if missing.iter().all(|k| allowed.contains(k)) {
        Ok(Some(missing))
    } else {
        Ok(None)
    }
}

/// Mirror of `ShaderLibs.selection`: sorted selected keys from `shader_seen.tsv` present in `shader_map.tsv`.
pub fn selection_keys(game_dir: &Path) -> Result<Option<Vec<String>>> {
    let seen = game_dir.join("shader_seen.tsv");
    let mp = game_dir.join("shader_map.tsv");
    if !seen.is_file() || !mp.is_file() {
        return Ok(None);
    }
    let mkeys = map_keys(&mp)?;
    let text = fs::read_to_string(&seen)
        .map_err(|e| PolarError::io(format!("reading {}", seen.display()), e))?;
    let mut keys = BTreeSet::new();
    for line in text.lines() {
        if line.len() >= 16 && is_hex16(&line[..16]) && mkeys.contains(&line[..16]) {
            keys.insert(line[..16].to_owned());
        }
    }
    Ok(Some(keys.into_iter().collect()))
}

/// Load `vk_delta.tsv` manifest if present.
pub fn load_delta_manifest(game_dir: &Path) -> Option<Manifest> {
    let p = game_dir.join("vk_delta.tsv");
    let text = fs::read_to_string(p).ok()?;
    parse_manifest(&text).ok()
}

/// Keys among `failed_keys` excused as `-` in `vk_delta.tsv` for `cur_version`.
pub fn excused_failures(
    game_dir: &Path,
    failed_keys: &[String],
    cur_version: &str,
) -> (BTreeSet<String>, Option<Manifest>) {
    let Some(manifest) = load_delta_manifest(game_dir) else {
        return (BTreeSet::new(), None);
    };
    if manifest.version != cur_version {
        return (BTreeSet::new(), Some(manifest));
    }
    let exc = not_built_there(Some(&manifest), failed_keys);
    (exc, Some(manifest))
}

/// Read build results from `_vk_build.json`, falling back to `results/*.r`.
pub fn load_build_results(lib_dir: &Path) -> Result<Option<Vec<BuildResultRow>>> {
    let summary = lib_dir.join("_vk_build.json");
    if summary.is_file() {
        let text = fs::read_to_string(&summary)
            .map_err(|e| PolarError::io(format!("reading {}", summary.display()), e))?;
        let arr: Vec<Value> = serde_json::from_str(&text)
            .map_err(|e| PolarError::InvalidInput(format!("parsing {}: {e}", summary.display())))?;
        let out = arr
            .into_iter()
            .map(|v| BuildResultRow {
                key: v
                    .get("key")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                st: v.get("st").and_then(Value::as_str).unwrap_or("").to_owned(),
                err: v
                    .get("err")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            })
            .collect();
        return Ok(Some(out));
    }

    let res_dir = lib_dir.join("results");
    if !res_dir.is_dir() {
        return Ok(None);
    }
    let mut files: Vec<PathBuf> = fs::read_dir(&res_dir)
        .map_err(|e| PolarError::io(format!("reading {}", res_dir.display()), e))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("r"))
        .collect();
    files.sort();

    let mut out = Vec::with_capacity(files.len());
    for p in files {
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_owned();
        let name = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_owned();
        let data =
            fs::read(&p).map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
        if data.len() < 12 || &data[..8] != RES_MAGIC {
            out.push(BuildResultRow {
                key: stem,
                st: "corrupt result".to_owned(),
                err: format!("bad header in {name}"),
            });
            continue;
        }
        let hlen = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
        if 12 + hlen > data.len() {
            out.push(BuildResultRow {
                key: stem,
                st: "corrupt result".to_owned(),
                err: format!("truncated header in {name}"),
            });
            continue;
        }
        match serde_json::from_slice::<Value>(&data[12..12 + hlen]) {
            Ok(head) => out.push(BuildResultRow {
                key: head
                    .get("key")
                    .and_then(Value::as_str)
                    .unwrap_or(&stem)
                    .to_owned(),
                st: head
                    .get("st")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned(),
                err: head
                    .get("err")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            }),
            Err(e) => out.push(BuildResultRow {
                key: stem,
                st: "corrupt result".to_owned(),
                err: e.to_string(),
            }),
        }
    }
    Ok(Some(out))
}

/// Accept either an `android-shaders/` directory or a `<TITLE>-work/` directory containing it.
pub fn resolve_dirs(path: &Path) -> PathBuf {
    let p = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if p.join("android-shaders").is_dir() {
        p.join("android-shaders")
    } else {
        p
    }
}

fn hex_bytes(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for &byte in b {
        use std::fmt::Write as _;
        let _ = write!(s, "{byte:02x}");
    }
    s
}

/// Scan `pkg/*.bin` for structural issues and shifted magic bytes.
pub fn scan_pkg_records(
    pkg_dir: &Path,
    game_dir: Option<&Path>,
) -> Result<(Vec<PkgIssue>, HashMap<String, PkgMeta>)> {
    let mut issues = Vec::new();
    let mut meta = HashMap::new();
    let mut loc_to_entry: HashMap<(String, usize), (String, String)> = HashMap::new();
    if let Some(gd) = game_dir {
        let mp = gd.join("shader_map.tsv");
        if mp.is_file() {
            for e in read_map_entries(&mp)? {
                loc_to_entry.insert((e.pkg, e.index), (e.stage, e.key));
            }
        }
    }
    if !pkg_dir.is_dir() {
        issues.push(PkgIssue {
            pkg: pkg_dir.display().to_string(),
            index: -1,
            key: String::new(),
            kind: "missing_pkg".to_owned(),
            detail: "pkg directory not found".to_owned(),
        });
        return Ok((issues, meta));
    }

    let mut bins: Vec<PathBuf> = fs::read_dir(pkg_dir)
        .map_err(|e| PolarError::io(format!("reading {}", pkg_dir.display()), e))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("bin"))
        .collect();
    bins.sort();

    for bin_path in bins {
        let name = bin_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_owned();
        let data = fs::read(&bin_path)
            .map_err(|e| PolarError::io(format!("reading {}", bin_path.display()), e))?;
        if data.is_empty() {
            continue;
        }
        if !data.starts_with(BTCD_MAGIC) {
            issues.push(PkgIssue {
                pkg: name,
                index: 0,
                key: String::new(),
                kind: "bad_magic".to_owned(),
                detail: "file does not start with b'BTCDBTCD'".to_owned(),
            });
            continue;
        }

        let mut offs: Vec<usize> = memmem::find_iter(&data, BTCD_MAGIC).collect();
        offs.push(data.len());
        let is_cs = name.starts_with("cs_");
        let is_gfx = ["vs_", "ps_", "gs_", "hs_", "ds_"]
            .iter()
            .any(|p| name.starts_with(p));

        for idx in 0..offs.len().saturating_sub(1) {
            let rec = &data[offs[idx]..offs[idx + 1]];
            let (stage, key) = loc_to_entry
                .get(&(name.clone(), idx))
                .cloned()
                .unwrap_or_else(|| (name.chars().take(2).collect(), String::new()));

            if rec.len() < 0x38 {
                issues.push(PkgIssue {
                    pkg: name.clone(),
                    index: idx as i64,
                    key,
                    kind: "truncated_record".to_owned(),
                    detail: format!("record length {} < 0x38", rec.len()),
                });
                continue;
            }
            let ctl_len = u32::from_le_bytes([rec[0x28], rec[0x29], rec[0x2a], rec[0x2b]]) as usize;
            let code_len =
                u32::from_le_bytes([rec[0x2c], rec[0x2d], rec[0x2e], rec[0x2f]]) as usize;
            if ctl_len == 0 && code_len == 0 {
                if !key.is_empty() {
                    meta.insert(
                        key,
                        PkgMeta {
                            pkg: name.clone(),
                            index: idx,
                            stage,
                            code_len: 0,
                            magic: Vec::new(),
                            empty: true,
                        },
                    );
                }
                continue;
            }
            if 0x38usize.saturating_add(code_len).saturating_add(ctl_len) > rec.len() {
                issues.push(PkgIssue {
                    pkg: name.clone(),
                    index: idx as i64,
                    key,
                    kind: "size_mismatch".to_owned(),
                    detail: format!(
                        "0x38 + code({code_len:#x}) + ctl({ctl_len:#x}) > record({:#x})",
                        rec.len()
                    ),
                });
                continue;
            }
            let code = &rec[0x38..0x38 + code_len];
            let magic = &code[..code.len().min(4)];
            if !key.is_empty() {
                meta.insert(
                    key.clone(),
                    PkgMeta {
                        pkg: name.clone(),
                        index: idx,
                        stage,
                        code_len,
                        magic: magic.to_vec(),
                        empty: false,
                    },
                );
            }
            if is_cs && magic != CS_MAGIC {
                if let Some(shifted) = memmem::find(code, &CS_MAGIC) {
                    if shifted > 0 {
                        issues.push(PkgIssue {
                            pkg: name.clone(),
                            index: idx as i64,
                            key,
                            kind: "shifted_cs_magic".to_owned(),
                            detail: format!(
                                "code[:4]={} (expected {}); CS_MAGIC found at +{shifted:#x}",
                                hex_bytes(magic),
                                hex_bytes(&CS_MAGIC)
                            ),
                        });
                    }
                } else if magic == GFX_MAGIC {
                    issues.push(PkgIssue {
                        pkg: name.clone(),
                        index: idx as i64,
                        key,
                        kind: "wrong_magic".to_owned(),
                        detail: format!(
                            "compute record starts with GFX_MAGIC ({})",
                            hex_bytes(magic)
                        ),
                    });
                }
            } else if is_gfx && magic != GFX_MAGIC {
                let ctl = &rec[0x38 + code_len..0x38 + code_len + ctl_len];
                let is_nvn2 = ctl.len() >= 0x48
                    && ctl[..4] == CTL_MAGIC
                    && u32::from_le_bytes([ctl[0x44], ctl[0x45], ctl[0x46], ctl[0x47]]) as usize
                        == code_len
                    && ctl[0x04..0x08] != [1, 0, 0, 0];
                if !is_nvn2 {
                    if let Some(shifted) = memmem::find(code, &GFX_MAGIC) {
                        if shifted > 0 {
                            issues.push(PkgIssue {
                                pkg: name.clone(),
                                index: idx as i64,
                                key,
                                kind: "shifted_gfx_magic".to_owned(),
                                detail: format!(
                                    "code[:4]={} (expected {}); GFX_MAGIC found at +{shifted:#x}",
                                    hex_bytes(magic),
                                    hex_bytes(&GFX_MAGIC)
                                ),
                            });
                        }
                    }
                }
            }
        }
    }

    Ok((issues, meta))
}

/// Instant pre-flight audit of an existing `android-shaders/` directory.
pub fn audit_build(
    repo: &Path,
    game_dir: &Path,
    shaders_dir: &Path,
    version: Option<u32>,
) -> Result<AuditReport> {
    let cur_v = vk_chain(repo)?;
    let lib_dir = shaders_dir.join("lib").join(format!("v-{cur_v}"));
    let pkg_dir = shaders_dir.join("pkg");
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut unexcused = Vec::new();
    let mut excused = Vec::new();

    if !game_dir.is_dir() {
        errors.push(format!("profile directory missing: {}", game_dir.display()));
        return Ok(AuditReport {
            ok: false,
            errors,
            warnings,
            unexcused_failures: unexcused,
            excused_failures: excused,
            pkg_issues: Vec::new(),
            pkg_meta: HashMap::new(),
            chain: cur_v,
        });
    }

    // 1. Check shader_map.tsv parity (mirrors PackService.splitMatchesProfile)
    let prof_map = game_dir.join("shader_map.tsv");
    let split_map = shaders_dir.join("shader_map.tsv");
    if prof_map.is_file() && split_map.is_file() {
        if !same_map(&prof_map, &split_map)? {
            if let Some(opt) = absent_optional(game_dir, &split_map, version)? {
                warnings.push(format!(
                    "shader_map.tsv lacks {} optional/other-version key(s) (allowed on APK)",
                    opt.len()
                ));
            } else {
                let want = map_keys(&prof_map)?;
                let have = map_keys(&split_map)?;
                let mut missing: Vec<String> = want.difference(&have).cloned().collect();
                let mut extra: Vec<String> = have.difference(&want).cloned().collect();
                missing.sort();
                extra.sort();
                errors.push(format!(
                    "shader_map.tsv differs from profile (APK splitMatchesProfile will reject): {} missing (e.g. {}), {} extra (e.g. {})",
                    missing.len(),
                    missing.iter().take(3).cloned().collect::<Vec<_>>().join(", "),
                    extra.len(),
                    extra.iter().take(3).cloned().collect::<Vec<_>>().join(", "),
                ));
            }
        }
    } else if !split_map.is_file() {
        warnings.push(format!(
            "no split shader_map.tsv at {}",
            split_map.display()
        ));
    }

    // 2. Check package records
    let (pkg_issues, pkg_meta) = if pkg_dir.is_dir() {
        scan_pkg_records(
            &pkg_dir,
            Some(if split_map.is_file() {
                shaders_dir
            } else {
                game_dir
            }),
        )?
    } else {
        warnings.push(format!("no pkg/ directory at {}", pkg_dir.display()));
        (Vec::new(), HashMap::new())
    };

    for iss in &pkg_issues {
        let tag = if iss.key.is_empty() {
            format!("{}[{}]", iss.pkg, iss.index)
        } else {
            format!("{}[{}] ({})", iss.pkg, iss.index, iss.key)
        };
        if matches!(
            iss.kind.as_str(),
            "shifted_cs_magic"
                | "shifted_gfx_magic"
                | "wrong_magic"
                | "bad_magic"
                | "truncated_record"
                | "size_mismatch"
        ) {
            errors.push(format!("{tag}: {}: {}", iss.kind, iss.detail));
        } else {
            warnings.push(format!("{tag}: {}: {}", iss.kind, iss.detail));
        }
    }

    // 3. Check build results against DMSH_VK_REQUIRE_ALL=1 + vk_delta.tsv
    let results = if lib_dir.is_dir() {
        load_build_results(&lib_dir)?
    } else {
        None
    };
    match results {
        None => {
            warnings.push(format!(
                "no build results found at {} (cannot verify DMSH_VK_REQUIRE_ALL=1)",
                lib_dir.display()
            ));
        }
        Some(res) => {
            let failed: Vec<BuildResultRow> =
                res.iter().filter(|r| r.st != "ok").cloned().collect();
            if !failed.is_empty() {
                let failed_keys: Vec<String> = failed.iter().map(|r| r.key.clone()).collect();
                let (exc_set, manifest) = excused_failures(game_dir, &failed_keys, &cur_v);
                excused = exc_set.iter().cloned().collect();
                unexcused = failed
                    .into_iter()
                    .filter(|r| !exc_set.contains(&r.key))
                    .collect();
                if let Some(ref m) = manifest {
                    if m.version != cur_v {
                        warnings.push(format!(
                            "vk_delta.tsv is for v-{}, current chain is v-{cur_v} (manifest excuses ignored)",
                            m.version
                        ));
                    }
                }
                if !excused.is_empty() {
                    warnings.push(format!(
                        "{} failed shader(s) excused by vk_delta.tsv \"-\": {}",
                        excused.len(),
                        excused
                            .iter()
                            .take(5)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                if let Some(eg) = unexcused.first() {
                    errors.push(format!(
                        "DMSH_VK_REQUIRE_ALL=1 FAIL: {} of {} shader(s) failed and are not excused in vk_delta.tsv (e.g. {}: {}: {})",
                        unexcused.len(),
                        res.len(),
                        eg.key,
                        eg.st,
                        eg.err
                    ));
                }
            }
        }
    }

    // 4. Check inputs.tsv stamp and dmsh_vk.lib presence
    if lib_dir.is_dir() {
        let stamp = chain::read_stamp(&lib_dir);
        if !lib_dir.join("dmsh_vk.lib").is_file() {
            warnings.push(format!("missing {}", lib_dir.join("dmsh_vk.lib").display()));
        }
        if !stamp.is_empty() {
            let expected_game = game_dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if stamp.get("game").map(String::as_str) != Some(expected_game) {
                errors.push(format!(
                    "inputs.tsv game mismatch: got {}, expected {expected_game}",
                    stamp.get("game").map(String::as_str).unwrap_or("None")
                ));
            }
            let games_root = fs::canonicalize(repo.join("dm/games")).ok();
            let g_parent = fs::canonicalize(game_dir)
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf));
            if games_root.is_some() && g_parent == games_root {
                if let Ok(g) = game::Game::from_dir(game_dir) {
                    if let Ok(want_inputs) = chain::game_inputs(&g) {
                        if stamp.get("inputs").map(String::as_str) != Some(want_inputs.as_str()) {
                            warnings.push(format!(
                                "inputs.tsv is stale: got {}, current profile inputs {want_inputs}",
                                stamp.get("inputs").map(String::as_str).unwrap_or("None")
                            ));
                        }
                    }
                }
            }
        } else {
            warnings.push(format!("no inputs.tsv in {}", lib_dir.display()));
        }
    }

    // 5. Check shader_seen.tsv sanity
    if let Some(sel) = selection_keys(game_dir)? {
        if sel.is_empty() {
            errors.push(
                "shader_seen.tsv names none of the keys in shader_map.tsv (APK will abort)"
                    .to_owned(),
            );
        }
    }

    Ok(AuditReport {
        ok: errors.is_empty(),
        errors,
        warnings,
        unexcused_failures: unexcused,
        excused_failures: excused,
        pkg_issues,
        pkg_meta,
        chain: cur_v,
    })
}

/// Select a deterministic high-signal key subset for `--mode smoke`, matching
/// `scripts/test_ondevice_shaders.py::select_smoke_keys`.
pub fn select_smoke_keys(
    game_dir: &Path,
    pkg_dir: Option<&Path>,
    lib_dir: Option<&Path>,
    sample_size: usize,
    pkg_issues_in: Option<&[PkgIssue]>,
    pkg_meta_in: Option<&HashMap<String, PkgMeta>>,
) -> Result<Vec<String>> {
    let sel = selection_keys(game_dir)?;
    let mut entries = read_map_entries(&game_dir.join("shader_map.tsv"))?;
    if let Some(ref sel_vec) = sel {
        let sel_set: HashSet<&str> = sel_vec.iter().map(String::as_str).collect();
        entries.retain(|e| sel_set.contains(e.key.as_str()));
    }
    let all_keys: HashSet<String> = entries.iter().map(|e| e.key.clone()).collect();
    let stage_of: HashMap<String, String> = entries
        .iter()
        .map(|e| (e.key.clone(), e.stage.clone()))
        .collect();

    let (owned_issues, owned_meta);
    let (pkg_issues, pkg_meta) = if let Some(m) = pkg_meta_in {
        (pkg_issues_in.unwrap_or(&[]), m)
    } else if let Some(pd) = pkg_dir.filter(|p| p.is_dir()) {
        let (i, m) = scan_pkg_records(pd, Some(game_dir))?;
        owned_issues = i;
        owned_meta = m;
        (owned_issues.as_slice(), &owned_meta)
    } else {
        owned_issues = Vec::new();
        owned_meta = HashMap::new();
        (pkg_issues_in.unwrap_or(&owned_issues), &owned_meta)
    };

    let mut chosen: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |k: &str| {
        if !k.is_empty() && all_keys.contains(k) && seen.insert(k.to_owned()) {
            chosen.push(k.to_owned());
        }
    };

    // 1. All previously failed shaders
    if let Some(ld) = lib_dir.filter(|p| p.is_dir()) {
        if let Some(res) = load_build_results(ld)? {
            for r in res {
                if r.st != "ok" {
                    add(&r.key);
                }
            }
        }
    }

    // 2. All keys flagged in pkg scan
    for iss in pkg_issues {
        add(&iss.key);
    }

    // 3. Top 5 largest code-size shaders per stage
    let mut by_stage: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (k, st) in &stage_of {
        if pkg_meta.get(k).is_some_and(|m| m.empty) {
            continue;
        }
        by_stage.entry(st.as_str()).or_default().push(k.as_str());
    }
    for (_, mut ks) in by_stage {
        ks.sort_by(|a, b| {
            let la = pkg_meta.get(*a).map(|m| m.code_len).unwrap_or(0);
            let lb = pkg_meta.get(*b).map(|m| m.code_len).unwrap_or(0);
            lb.cmp(&la).then_with(|| a.cmp(b))
        });
        for k in ks.into_iter().take(5) {
            add(k);
        }
    }

    // 4. Compute shaders with shared memory > 0 (up to 10)
    let facts_path = game_dir.join("shader_facts.tsv");
    if facts_path.is_file() {
        if let Ok(text) = fs::read_to_string(&facts_path) {
            let mut shared_cs: Vec<(u64, String)> = Vec::new();
            for line in text.lines() {
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let Some((k, rest)) = line.split_once('\t') else {
                    continue;
                };
                if !all_keys.contains(k) {
                    continue;
                }
                if let Ok(obj) = serde_json::from_str::<Value>(rest) {
                    let sh = obj.get("shared").and_then(Value::as_u64).unwrap_or(0);
                    if sh > 0 {
                        shared_cs.push((sh, k.to_owned()));
                    }
                }
            }
            shared_cs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            for (_, k) in shared_cs.into_iter().take(10) {
                add(&k);
            }
        }
    }

    // 5. Deterministic spread sample across remaining keys up to sample_size
    drop(add);
    let mut remaining: Vec<(String, [u8; 32])> = all_keys
        .iter()
        .filter(|k| !seen.contains(*k) && !pkg_meta.get(*k).is_some_and(|m| m.empty))
        .map(|k| {
            let mut h = Sha256::new();
            h.update(k.as_bytes());
            let d: [u8; 32] = h.finalize().into();
            (k.clone(), d)
        })
        .collect();
    remaining.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let need = sample_size.saturating_sub(chosen.len());
    for (k, _) in remaining.into_iter().take(need) {
        if !k.is_empty() && all_keys.contains(&k) && seen.insert(k.clone()) {
            chosen.push(k);
        }
    }

    chosen.sort();
    Ok(chosen)
}

/// Build an [`EnvOverlay`] matching `PackService.java`.
///
/// When `xlate_lib` is `None` (default `DMSH_VK_XLATE_BACKEND=rust`), `XLATE` is left unset so
/// `polar-vk-build` runs completely in-memory with zero dependency on `libdmsh_xlate.so`.
#[allow(clippy::too_many_arguments)]
pub fn build_ondevice_env(
    base: &EnvOverlay,
    game_id: &str,
    xlate_lib: Option<&Path>,
    spirv_lib: &str,
    results_dir: &Path,
    procs: usize,
    xlate_j: usize,
    batch: usize,
    require_all: bool,
    work_dir: Option<&Path>,
    delta_from: Option<&Path>,
) -> EnvOverlay {
    let mut env = base.clone();
    env.set("DM_GAME", game_id);
    if let Some(xl) = xlate_lib {
        env.set("XLATE", xl.display().to_string());
    }
    env.set("SPIRV_VAL", spirv_lib);
    env.set(ffi::ENV_VK_VALIDATE, "full");
    env.set("DMSH_VK_RESULTS", results_dir.display().to_string());
    env.set("DMSH_VK_REQUIRE_ALL", if require_all { "1" } else { "0" });
    env.set("DMSH_VK_PROCS", procs.to_string());
    env.set("DMSH_VK_XLATE_J", xlate_j.to_string());
    env.set("DMSH_VK_BATCH", batch.to_string());
    env.set("J", procs.max(xlate_j).to_string());
    if let Some(w) = work_dir {
        env.set("WORK", w.display().to_string());
    }
    if let Some(df) = delta_from {
        env.set("DMSH_VK_DELTA_FROM", df.display().to_string());
    }
    env
}

/// Find `libSPIRV-Tools-shared.so` and verify it loads via [`ffi::SpirvValLib`].
pub fn find_spirv_tools_lib() -> Option<String> {
    let cands = [
        "/usr/lib64/libSPIRV-Tools-shared.so",
        "/usr/lib/x86_64-linux-gnu/libSPIRV-Tools-shared.so",
        "/usr/lib/aarch64-linux-gnu/libSPIRV-Tools-shared.so",
        "/usr/lib/libSPIRV-Tools-shared.so",
        "libSPIRV-Tools-shared.so",
    ];
    for p in cands {
        if p.contains('/') && !Path::new(p).exists() {
            continue;
        }
        if ffi::SpirvValLib::open(p).is_ok() {
            return Some(p.to_owned());
        }
    }
    None
}

fn host_rid() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "aarch64") => Ok("linux-arm64"),
        ("linux", _) => Ok("linux-x64"),
        ("macos", "aarch64") => Ok("osx-arm64"),
        ("macos", _) => Ok("osx-x64"),
        (os, arch) => Err(PolarError::Unsupported(format!(
            "unsupported host platform for NativeAOT simulation: {os} {arch}"
        ))),
    }
}

/// Build or reuse host NativeAOT `libdmsh_xlate.{so,dylib}` cached by `xlate_tree::sha()`.
pub fn build_or_get_nativeaot_xlate(
    repo: &Path,
    cache_dir: &Path,
    rebuild: bool,
    log: &LogSink,
) -> Result<PathBuf> {
    let tree_sha = xlate_tree::sha(repo)?;
    let ext = if std::env::consts::OS == "macos" {
        ".dylib"
    } else {
        ".so"
    };
    let out_dir = cache_dir.join("xlate").join(&tree_sha);
    let lib_path = out_dir.join(format!("libdmsh_xlate{ext}"));
    if !rebuild && lib_path.is_file() {
        let bad = xlate_tree::check_lib(repo, &lib_path, None)?;
        if bad.is_empty() {
            return Ok(lib_path);
        }
        log.emit_line(&format!(
            "[sim] cached NativeAOT library failed check ({}), rebuilding...",
            bad.join("; ")
        ))?;
    }

    let rid = host_rid()?;
    let xlate_android_dir = repo.join("dm/gfx/tools/dmsh_xlate_android");
    let csproj = xlate_android_dir.join("dmsh_xlate_android.csproj");
    let obj_dir = xlate_android_dir.join("obj");
    fs::create_dir_all(&obj_dir)
        .map_err(|e| PolarError::io(format!("creating {}", obj_dir.display()), e))?;
    fs::write(obj_dir.join("tree.sha"), format!("{tree_sha}\n"))
        .map_err(|e| PolarError::io("writing tree.sha", e))?;
    let _ = fs::remove_dir_all(obj_dir.join("Release/net10.0").join(rid).join("native"));

    let tmp_out = out_dir.with_file_name(format!("{tree_sha}.tmp-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_out);
    fs::create_dir_all(&tmp_out)
        .map_err(|e| PolarError::io(format!("creating {}", tmp_out.display()), e))?;

    log.emit_line(&format!(
        "[sim] building host NativeAOT libdmsh_xlate{ext} ({rid}, tree {tree_sha})..."
    ))?;
    let t0 = Instant::now();
    let out = Command::new("dotnet")
        .arg("publish")
        .arg(&csproj)
        .args([
            "-c",
            "Release",
            "-r",
            rid,
            "-p:NativeLib=Shared",
            "-p:OutputType=Library",
            "-p:PublishAotUsingRuntimePack=false",
            "-nologo",
            "-o",
        ])
        .arg(&tmp_out)
        .output()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&tmp_out);
            PolarError::io("running dotnet publish NativeAOT", e)
        })?;

    if !out.status.success() {
        let _ = fs::remove_dir_all(&tmp_out);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(PolarError::InvalidInput(format!(
            "dotnet publish NativeAOT failed (exit {:?}):\n{}\n{}",
            out.status.code(),
            stdout.trim(),
            stderr.trim()
        )));
    }
    let built = tmp_out.join(format!("dmsh_xlate{ext}"));
    if !built.is_file() {
        let _ = fs::remove_dir_all(&tmp_out);
        return Err(PolarError::InvalidInput(format!(
            "dotnet publish succeeded but {} was not produced",
            built.display()
        )));
    }
    let _ = fs::remove_dir_all(&out_dir);
    if let Some(parent) = out_dir.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| PolarError::io(format!("creating {}", parent.display()), e))?;
    }
    fs::rename(&built, tmp_out.join(format!("libdmsh_xlate{ext}")))
        .map_err(|e| PolarError::io("renaming dmsh_xlate library", e))?;
    fs::rename(&tmp_out, &out_dir)
        .map_err(|e| PolarError::io(format!("renaming {}", out_dir.display()), e))?;

    let bad = xlate_tree::check_lib(repo, &lib_path, None)?;
    if !bad.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "built NativeAOT library failed xlate_tree check: {}",
            bad.join("; ")
        )));
    }
    log.emit_line(&format!(
        "[sim] built {} in {:.1}s (tree {tree_sha})",
        lib_path.display(),
        t0.elapsed().as_secs_f64()
    ))?;
    Ok(lib_path)
}

/// Run APK-mode `shader_split` and verify `sameMap` / `absentOptional` parity.
pub fn run_split_check(
    game_dir: &Path,
    dump_path: &Path,
    version: Option<u32>,
    out_dir: &Path,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<(PathBuf, u32)> {
    let dump = fs::canonicalize(dump_path).unwrap_or_else(|_| dump_path.to_path_buf());
    let info = pack_dump::scan(&dump, env)?;
    let ver = version.unwrap_or_else(|| info.versions.keys().next_back().copied().unwrap_or(0));
    let rd = pack_dump::version_part(&dump, &info.versions, ver, "romfs", env)?;
    let ed = pack_dump::version_part(&dump, &info.versions, ver, "exefs", env)?;
    let aoc: Vec<String> = info.dlc.values().cloned().collect();

    let split_dir = out_dir.join("split");
    let scan_dir = out_dir.join("split_scan");
    let _ = fs::remove_dir_all(&split_dir);
    fs::create_dir_all(&split_dir)
        .map_err(|e| PolarError::io(format!("creating {}", split_dir.display()), e))?;
    fs::create_dir_all(&scan_dir)
        .map_err(|e| PolarError::io(format!("creating {}", scan_dir.display()), e))?;

    let sel = selection_keys(game_dir)?;
    let mut split_env = env.clone();
    let gid = game_dir.file_name().and_then(|s| s.to_str()).unwrap_or("");
    split_env.set("DM_GAME", gid);
    split_env.set("J", "1");
    split_env.set("DM_SPLIT_RESUME", scan_dir.display().to_string());
    split_env.set("DM_SPLIT_DUMP", dump.display().to_string());
    split_env.set("DM_SPLIT_TARGETED", "1");
    split_env.set("DM_SPLIT_SELECTED", if sel.is_some() { "1" } else { "0" });

    log.emit_line(&format!(
        "[sim] running APK-mode split (J=1, DM_SPLIT_TARGETED=1, DM_SPLIT_SELECTED={})...",
        if sel.is_some() { "1" } else { "0" }
    ))?;
    let t0 = Instant::now();
    let main_spec = if ed.contains(':') {
        format!("{ed}/main")
    } else {
        Path::new(&ed).join("main").display().to_string()
    };
    let dlc_list = if aoc.is_empty() {
        None
    } else {
        Some(aoc.join(&LIST_SEP.to_string()))
    };
    let split_args = SplitArgs {
        romfs_list: rd,
        main_list: main_spec,
        pkg_dir: split_dir.join("pkg"),
        map_out: split_dir.join("shader_map.tsv"),
        facts_out: split_dir.join("shader_facts.tsv"),
        pairs_out: Some(split_dir.join("shader_pairs.tsv")),
        pso_out: Some(split_dir.join("pso_pairs.tsv")),
        dlc_list,
    };
    run_split(&split_args, &split_env, log, cancel)?;

    let prof_map = game_dir.join("shader_map.tsv");
    let split_map = split_dir.join("shader_map.tsv");
    if prof_map.is_file() && !same_map(&prof_map, &split_map)? {
        let Some(opt) = absent_optional(game_dir, &split_map, Some(ver))? else {
            return Err(PolarError::InvalidInput(format!(
                "APK splitMatchesProfile FAIL: {} differs from {}",
                split_map.display(),
                prof_map.display()
            )));
        };
        log.emit_line(&format!(
            "[sim] split lacks {} optional/other-version key(s) (allowed by APK)",
            opt.len()
        ))?;
    }
    log.emit_line(&format!(
        "[sim] split passed in {:.1}s -> {}",
        t0.elapsed().as_secs_f64(),
        split_dir.display()
    ))?;
    Ok((split_dir, ver))
}

fn print_audit(report: &AuditReport, log: &LogSink) -> Result<()> {
    for w in &report.warnings {
        log.emit_line(&format!("[WARN] {w}"))?;
    }
    for e in &report.errors {
        log.emit_red(e)?;
    }
    if report.ok {
        log.emit_line(&format!("[OK] audit passed (chain v-{})", report.chain))?;
    } else {
        log.emit_red(&format!(
            "audit FAILED: {} error(s) (chain v-{})",
            report.errors.len(),
            report.chain
        ))?;
    }
    Ok(())
}

/// CLI entrypoint compatible with `scripts/test_ondevice_shaders.py`.
pub fn run_cli(
    args: &[String],
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<i32> {
    let mut mode = "audit".to_owned();
    let mut game_id: Option<String> = None;
    let mut path_arg: Option<PathBuf> = None;
    let mut dump_arg: Option<PathBuf> = None;
    let mut version_arg: Option<u32> = None;
    let mut split_flag = false;
    let mut sample: usize = 200;
    let mut explicit_keys: Vec<String> = Vec::new();
    let mut procs: usize = 2;
    let mut xlate_j: usize = 2;
    let mut batch: usize = 64;
    let mut cache_dir = default_cache_dir();
    let mut rebuild_xlate = false;
    let mut work_dir_arg: Option<PathBuf> = None;
    let mut reuse_results = false;

    let bad = |msg: String| PolarError::Exit {
        code: 2,
        message: Some(msg),
    };

    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        let next_val = |idx: &mut usize, name: &str| -> Result<String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| bad(format!("test_ondevice_shaders: missing value for {name}")))
        };
        match a {
            "--mode" => {
                mode = next_val(&mut i, "--mode")?;
                if !matches!(mode.as_str(), "audit" | "aot-check" | "smoke" | "full") {
                    return Err(bad(format!("invalid --mode {mode:?}")));
                }
            }
            "--game" => game_id = Some(next_val(&mut i, "--game")?),
            "--dump" => dump_arg = Some(PathBuf::from(next_val(&mut i, "--dump")?)),
            "--version" => {
                let raw = next_val(&mut i, "--version")?;
                version_arg = Some(
                    raw.parse::<u32>()
                        .map_err(|_| bad(format!("invalid --version {raw:?}")))?,
                );
            }
            "--split" => split_flag = true,
            "--sample" => {
                let raw = next_val(&mut i, "--sample")?;
                sample = raw
                    .parse::<usize>()
                    .map_err(|_| bad(format!("invalid --sample {raw:?}")))?;
            }
            "--keys" => {
                while i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    i += 1;
                    explicit_keys.push(args[i].clone());
                }
                if explicit_keys.is_empty() {
                    return Err(bad("--keys requires at least one key".to_owned()));
                }
            }
            "--procs" => {
                let raw = next_val(&mut i, "--procs")?;
                procs = raw
                    .parse::<usize>()
                    .map_err(|_| bad(format!("invalid --procs {raw:?}")))?;
            }
            "--xlate-j" => {
                let raw = next_val(&mut i, "--xlate-j")?;
                xlate_j = raw
                    .parse::<usize>()
                    .map_err(|_| bad(format!("invalid --xlate-j {raw:?}")))?;
            }
            "--batch" => {
                let raw = next_val(&mut i, "--batch")?;
                batch = raw
                    .parse::<usize>()
                    .map_err(|_| bad(format!("invalid --batch {raw:?}")))?;
            }
            "--cache-dir" => cache_dir = PathBuf::from(next_val(&mut i, "--cache-dir")?),
            "--rebuild-xlate" => rebuild_xlate = true,
            "--work-dir" => work_dir_arg = Some(PathBuf::from(next_val(&mut i, "--work-dir")?)),
            "--reuse-results" => reuse_results = true,
            other if other.starts_with('-') => {
                return Err(bad(format!("unknown argument {other:?}")));
            }
            pos => {
                if path_arg.is_none() {
                    path_arg = Some(PathBuf::from(pos));
                } else {
                    return Err(bad(format!("unexpected positional argument {pos:?}")));
                }
            }
        }
        i += 1;
    }

    let repo = chain::default_repo_root();
    if mode == "aot-check" {
        let lib_path = build_or_get_nativeaot_xlate(&repo, &cache_dir, rebuild_xlate, log)?;
        log.emit_line(&format!(
            "[OK] NativeAOT check passed: {}",
            lib_path.display()
        ))?;
        return Ok(0);
    }

    let Some(gid) = game_id else {
        return Err(bad(format!(
            "--game <TITLE_ID> is required for mode {mode}"
        )));
    };
    let game_dir = repo.join("dm/games").join(&gid);
    if !game_dir.is_dir() {
        log.emit_red(&format!("unknown game profile: {}", game_dir.display()))?;
        return Ok(2);
    }

    if mode == "audit" {
        let Some(p) = path_arg else {
            return Err(bad(
                "<android-shaders-or-work-dir> is required for --mode audit".to_owned(),
            ));
        };
        let shaders_dir = resolve_dirs(&p);
        let t0 = Instant::now();
        let report = audit_build(&repo, &game_dir, &shaders_dir, version_arg)?;
        print_audit(&report, log)?;
        log.emit_line(&format!(
            "[sim] audit finished in {:.2}s",
            t0.elapsed().as_secs_f64()
        ))?;
        return Ok(if report.ok { 0 } else { 1 });
    }

    // smoke or full
    let backend = XlateBackend::from_env_value(env.get(ENV_XLATE_BACKEND))
        .map_err(|e| PolarError::InvalidInput(e.to_string()))?;
    let fallback_enabled = polar_xlate::parse_fallback_env(env.get(ENV_XLATE_FALLBACK));
    let xlate_lib = if backend != XlateBackend::Rust || fallback_enabled {
        Some(build_or_get_nativeaot_xlate(
            &repo,
            &cache_dir,
            rebuild_xlate,
            log,
        )?)
    } else {
        None
    };
    let Some(spirv_lib) = find_spirv_tools_lib() else {
        log.emit_red("libSPIRV-Tools-shared.so not found (needed to mirror APK SpirvValLib)")?;
        return Ok(2);
    };

    let _split_tmp;
    let (pkg_dir, existing_lib) = if split_flag {
        let Some(dump_p) = dump_arg else {
            return Err(bad(
                "--split requires --dump <game folder or .nup>".to_owned()
            ));
        };
        let split_root = if let Some(ref wd) = work_dir_arg {
            fs::canonicalize(wd).unwrap_or_else(|_| wd.clone())
        } else {
            let td = tempfile::Builder::new()
                .prefix("polar-split-sim-")
                .tempdir()
                .map_err(|e| PolarError::io("creating split temp dir", e))?;
            let p = td.path().to_path_buf();
            _split_tmp = Some(td);
            p
        };
        let (split_dir, _) = run_split_check(
            &game_dir,
            &dump_p,
            version_arg,
            &split_root,
            env,
            log,
            cancel,
        )?;
        (split_dir.join("pkg"), None)
    } else {
        let Some(p) = path_arg else {
            return Err(bad(
                "<android-shaders-or-work-dir> is required unless --split --dump is given"
                    .to_owned(),
            ));
        };
        let shaders_dir = resolve_dirs(&p);
        let pkg_d = shaders_dir.join("pkg");
        let cur_v = vk_chain(&repo)?;
        let ex_lib = shaders_dir.join("lib").join(format!("v-{cur_v}"));
        if !pkg_d.is_dir() {
            log.emit_red(&format!(
                "shader package directory not found: {}",
                pkg_d.display()
            ))?;
            return Ok(2);
        }
        (pkg_d, Some(ex_lib))
    };

    let sel = selection_keys(&game_dir)?;
    let (keys, label) = if !explicit_keys.is_empty() {
        let mut uniq: Vec<String> = explicit_keys
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        uniq.sort();
        let lbl = format!("{} explicit key(s)", uniq.len());
        (uniq, lbl)
    } else if mode == "smoke" {
        let (issues, meta) = scan_pkg_records(&pkg_dir, Some(&game_dir))?;
        let ks = select_smoke_keys(
            &game_dir,
            Some(&pkg_dir),
            existing_lib.as_deref(),
            sample,
            Some(&issues),
            Some(&meta),
        )?;
        let lbl = format!("{} smart-sampled smoke key(s)", ks.len());
        (ks, lbl)
    } else if let Some(sel_ks) = sel {
        let lbl = format!("{} selected key(s)", sel_ks.len());
        (sel_ks, lbl)
    } else {
        (Vec::new(), "all shaders".to_owned())
    };

    let tmp_guard = tempfile::Builder::new()
        .prefix("polar-ondevice-sim-")
        .tempdir()
        .map_err(|e| PolarError::io("creating sim temp dir", e))?;
    let out_root = work_dir_arg
        .as_ref()
        .map(|w| fs::canonicalize(w).unwrap_or_else(|_| w.clone()))
        .unwrap_or_else(|| tmp_guard.path().to_path_buf());
    let out_lib = out_root.join("lib");
    let results_dir = out_root.join("results");
    let work_dir = out_root.join("work");
    if !reuse_results {
        let _ = fs::remove_dir_all(&results_dir);
    }
    fs::create_dir_all(&out_lib)
        .map_err(|e| PolarError::io(format!("creating {}", out_lib.display()), e))?;
    fs::create_dir_all(&results_dir)
        .map_err(|e| PolarError::io(format!("creating {}", results_dir.display()), e))?;
    fs::create_dir_all(&work_dir)
        .map_err(|e| PolarError::io(format!("creating {}", work_dir.display()), e))?;

    let sim_env = build_ondevice_env(
        env,
        &gid,
        xlate_lib.as_deref(),
        &spirv_lib,
        &results_dir,
        procs,
        xlate_j,
        batch,
        true,
        Some(&work_dir),
        None,
    );
    let mut build_args = vec![
        "--target".to_owned(),
        "vulkan".to_owned(),
        pkg_dir.display().to_string(),
        out_lib.display().to_string(),
    ];
    build_args.extend(keys);

    log.emit_line(&format!(
        "[sim] running polar-vk-build ({mode}, {label}, DMSH_VK_REQUIRE_ALL=1, DMSH_VK_PROCS={procs}, DMSH_VK_XLATE_J={xlate_j})..."
    ))?;
    let t0 = Instant::now();
    let rc = crate::build::run_cli(&build_args, &sim_env, log, cancel)?;
    let elapsed = t0.elapsed().as_secs_f64();
    if rc != 0 {
        log.emit_red(&format!(
            "on-device {mode} simulation FAILED (exit {rc}, {elapsed:.1}s)"
        ))?;
        return Ok(rc);
    }
    log.emit_line(&format!(
        "[OK] on-device {mode} simulation PASSED ({label}, {elapsed:.1}s)"
    ))?;
    Ok(0)
}
