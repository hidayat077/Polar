//! Loader for embedded declarative `data/game_patches/*.toml` files and runtime
//! `<games_dir>/<title_id>/patches.toml` overlays (`DM_GAMES_DIR` / Phase 6 `meta.zip`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use polar_core::{EnvOverlay, PolarError, Result};

use crate::game_patches::schema::GamePatchFile;

include!(concat!(env!("OUT_DIR"), "/embedded_game_patches.rs"));

/// Load all compile-time embedded declarative patch files in deterministic sorted order.
pub fn load_embedded() -> Result<Vec<GamePatchFile>> {
    let mut out = Vec::with_capacity(EMBEDDED_GAME_PATCHES.len());
    for &(tid, src) in EMBEDDED_GAME_PATCHES {
        let doc = GamePatchFile::parse_toml(src, &format!("embedded:{tid}.toml"))?;
        if doc.title_id != tid {
            return Err(PolarError::InvalidInput(format!(
                "embedded:{tid}.toml: title_id mismatch '{}'",
                doc.title_id
            )));
        }
        out.push(doc);
    }
    Ok(out)
}

/// Load all `<dir>/<title_id>/patches.toml` files found directly under `dir`.
pub fn load_from_dir(dir: &Path) -> Result<Vec<GamePatchFile>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut paths: Vec<(String, PathBuf)> = Vec::new();
    let rd = fs::read_dir(dir).map_err(|e| PolarError::io(dir.display().to_string(), e))?;
    for entry in rd.flatten() {
        let p = entry.path();
        let file = p.join("patches.toml");
        if file.is_file() {
            if let Some(tid) = p.file_name().and_then(|s| s.to_str()) {
                paths.push((tid.to_owned(), file));
            }
        }
    }
    paths.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::with_capacity(paths.len());
    for (tid, file) in paths {
        let src =
            fs::read_to_string(&file).map_err(|e| PolarError::io(file.display().to_string(), e))?;
        let doc = GamePatchFile::parse_toml(&src, &file.display().to_string())?;
        if doc.title_id != tid {
            return Err(PolarError::InvalidInput(format!(
                "{}: title_id '{}' does not match directory '{tid}'",
                file.display(),
                doc.title_id
            )));
        }
        out.push(doc);
    }
    Ok(out)
}

/// Load embedded patches plus any runtime `DM_GAMES_DIR` (`<dir>/<title_id>/patches.toml`) overlays.
pub fn load_all(env: &EnvOverlay, extra_games_dir: Option<&Path>) -> Result<Vec<GamePatchFile>> {
    let mut by_title: BTreeMap<String, GamePatchFile> = BTreeMap::new();
    let mut seen_real = BTreeSet::new();

    for doc in load_embedded()? {
        by_title.insert(doc.title_id.clone(), doc);
    }

    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(spec) = env.get("DM_GAMES_DIR") {
        for part in spec.split(':') {
            if !part.is_empty() {
                dirs.push(PathBuf::from(part));
            }
        }
    }
    if let Some(d) = extra_games_dir {
        dirs.push(d.to_path_buf());
    }

    for dir in dirs {
        let key = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !seen_real.insert(key) {
            continue;
        }
        for doc in load_from_dir(&dir)? {
            // Runtime overlay for a title replaces embedded entry if explicitly provided;
            // different titles claiming the same build ID are caught in `GamePatchRegistry::from_files`.
            by_title.insert(doc.title_id.clone(), doc);
        }
    }

    Ok(by_title.into_values().collect())
}
