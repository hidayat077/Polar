//! Targeted split (`DM_SPLIT_TARGETED=1`), selected-shader package pruning
//! (`DM_SPLIT_SELECTED=1`), and optional-key table normalization
//! (port of `shader_split.py::profile_files`, `profile_differs`, `absent_tables`, `keep_set`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

use polar_core::env::EnvOverlay;
use polar_core::game::Game;
use polar_core::log::LogSink;
use polar_core::romfs::{ReadAt, RomFile};
use polar_core::Result;

use crate::writer::SplitTables;

const NOT_ROMFS: &[&str] = &["/glslc_capture/", "/ue_shaders/", "/nvn_shdump"];

/// Read an NSO's 16-byte build ID at `+0x40..+0x50` formatted as lowercase hex,
/// or `None` if the file is not an NSO.
pub fn build_id(path: &str, env: &EnvOverlay) -> Option<String> {
    let fh = RomFile::open_path(path, env).ok()?;
    let h = fh.read_prefix_at(0, 0x60).ok()?;
    if h.len() < 0x60 || &h[..4] != b"NSO0" {
        return None;
    }
    let mut out = String::with_capacity(32);
    for &b in &h[0x40..0x50] {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    Some(out)
}

/// Keys of the profile's `shader_map.tsv` that only some registered builds contain
/// (`shader_optional.tsv`).
pub fn optional_keys(game: &Game) -> HashSet<String> {
    let p = game.table("shader_optional.tsv");
    let Ok(text) = fs::read_to_string(&p) else {
        return HashSet::new();
    };
    text.lines()
        .filter(|ln| !ln.is_empty() && !ln.starts_with('#'))
        .filter_map(|ln| ln.split('\t').next().map(str::to_owned))
        .collect()
}

/// Versions listed in `game.tsv`'s `shader_versions` row (`v<digits>`).
pub fn shader_versions(game: &Game) -> Vec<String> {
    let Ok(text) = fs::read_to_string(game.dir.join("game.tsv")) else {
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

/// Match `main`'s build ID against `game.tsv` `build` rows to find the dump's version tag (`v<n>`).
pub fn version_for_main_build(game: &Game, main_build_id: &str) -> Option<String> {
    for (ver, b) in game.builds() {
        if b.get("main").map(String::as_str) == Some(main_build_id) {
            return Some(ver);
        }
    }
    None
}

/// Keys belonging only to other versions listed in `shader_versions` (matches `scripts/pack_android.py::other_version_keys`).
pub fn other_version_keys(game: &Game, version: Option<&str>) -> HashSet<String> {
    let Some(ver) = version else {
        return HashSet::new();
    };
    let listed = shader_versions(game);
    if !listed.iter().any(|v| v == ver) {
        return HashSet::new();
    }
    let others: Vec<&str> = listed
        .iter()
        .map(String::as_str)
        .filter(|v| *v != ver)
        .collect();
    if others.is_empty() {
        return HashSet::new();
    }
    let Ok(text) = fs::read_to_string(game.table("shader_map.tsv")) else {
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

/// Keys a dump of `version` may lack: `shader_optional.tsv` plus `other_version_keys`.
pub fn may_lack(game: &Game, version: Option<&str>) -> HashSet<String> {
    let mut out = optional_keys(game);
    out.extend(other_version_keys(game, version));
    out
}

/// Column 4 (`dm_ctl_sha16`) keys of a `shader_map.tsv`.
pub fn map_keys(path: &Path) -> HashSet<String> {
    let Ok(text) = fs::read_to_string(path) else {
        return HashSet::new();
    };
    let mut out = HashSet::new();
    for ln in text.lines() {
        let cols: Vec<&str> = ln.split('\t').collect();
        if cols.len() > 4 && cols[0].ends_with(".bin") {
            out.insert(cols[3].to_owned());
        }
    }
    out
}

/// Non-comment lines of a TSV table (stripped of line endings).
pub fn tables_data(text: &str) -> Vec<&str> {
    text.lines().filter(|ln| !ln.starts_with('#')).collect()
}

/// Remove rows belonging to `absent` optional keys from a profile table and renumber
/// per-package indices in `shader_map.tsv` so it matches a split of a dump without them.
pub fn absent_tables(name: &str, text: &str, absent: &HashSet<String>) -> String {
    if absent.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut idx: HashMap<String, usize> = HashMap::new();
    for chunk in text.split_inclusive('\n') {
        let stripped = chunk.strip_suffix('\n').unwrap_or(chunk);
        let stripped = stripped.strip_suffix('\r').unwrap_or(stripped);
        let cols: Vec<&str> = stripped.split('\t').collect();
        if chunk.starts_with('#') || cols.len() < 2 {
            out.push_str(chunk);
            continue;
        }
        if name == "shader_map.tsv" {
            if cols.len() <= 4 || !cols[0].ends_with(".bin") {
                out.push_str(chunk);
                continue;
            }
            if absent.contains(cols[3]) {
                continue;
            }
            let n = idx.entry(cols[0].to_owned()).or_insert(0);
            let cur = *n;
            *n += 1;
            out.push_str(cols[0]);
            out.push('\t');
            out.push_str(&cur.to_string());
            for c in &cols[2..] {
                out.push('\t');
                out.push_str(c);
            }
            out.push('\n');
        } else if !cols.iter().any(|c| absent.contains(*c)) {
            out.push_str(chunk);
        }
    }
    out
}

/// Determine the subset of RomFS files to scan for `DM_SPLIT_TARGETED=1`.
/// Returns `(Some(wanted_rels), None)` when targeted split can proceed, or `(None, Some(reason))`.
pub fn profile_files(
    game: &Game,
    rels: &HashSet<String>,
    main_v: &[String],
    env: &EnvOverlay,
) -> Result<(Option<HashSet<String>>, Option<String>)> {
    let map_path = game.table("shader_map.tsv");
    if !map_path.is_file() {
        return Ok((None, Some("the profile has no shader_map.tsv".to_owned())));
    }
    let builds: BTreeSet<String> = game
        .builds()
        .into_iter()
        .filter_map(|(_, b)| b.get("main").cloned())
        .collect();
    for p in main_v {
        let b = build_id(p, env);
        let matched = b.as_deref().is_some_and(|id| builds.contains(id));
        if !matched {
            let b_str = b.unwrap_or_else(|| "None".to_owned());
            let list = if builds.is_empty() {
                "it has no build rows".to_owned()
            } else {
                builds.iter().cloned().collect::<Vec<_>>().join(", ")
            };
            return Ok((
                None,
                Some(format!(
                    "main's build {b_str} is not one the profile was made from ({list})"
                )),
            ));
        }
    }
    let opt = optional_keys(game);
    let mut srcs: HashSet<String> = HashSet::new();
    let mut req_srcs: HashSet<String> = HashSet::new();
    let map_text = fs::read_to_string(&map_path).unwrap_or_default();
    for ln in map_text.lines() {
        let cols: Vec<&str> = ln.split('\t').collect();
        if cols.len() > 4
            && cols[0].ends_with(".bin")
            && cols[4].starts_with('/')
            && !NOT_ROMFS.iter().any(|p| cols[4].starts_with(p))
        {
            let s = cols[4][1..].to_owned();
            if !opt.contains(cols[3]) {
                req_srcs.insert(s.clone());
            }
            srcs.insert(s);
        }
    }

    let mut want: HashSet<String> = HashSet::new();
    let mut sorted_srcs: Vec<&String> = srcs.iter().collect();
    sorted_srcs.sort();
    for s in sorted_srcs {
        let mut found_rel: Option<&str> = None;
        for (i, ch) in s.char_indices() {
            if matches!(ch, '/' | '#' | '@' | ':') && rels.contains(&s[..i]) {
                found_rel = Some(&s[..i]);
                break;
            }
        }
        if found_rel.is_none() && rels.contains(s.as_str()) {
            found_rel = Some(s.as_str());
        }
        match found_rel {
            Some(r) => {
                want.insert(r.to_owned());
            }
            None => {
                if req_srcs.contains(s) {
                    return Ok((
                        None,
                        Some(format!(
                            "the profile's shader_map.tsv names /{s}, and the dump has no such file"
                        )),
                    ));
                }
            }
        }
    }

    let fl = game.table("shader_files.tsv");
    if fl.is_file() {
        if let Ok(text) = fs::read_to_string(&fl) {
            for ln in text.lines() {
                if !ln.starts_with('#') && rels.contains(ln) {
                    want.insert(ln.to_owned());
                }
            }
        }
    }
    Ok((Some(want), None))
}

fn profile_full_rels(game: &Game, rels: &HashSet<String>) -> HashSet<String> {
    let mut full_rels: HashSet<String> = HashSet::new();
    let fl = game.table("shader_files.tsv");
    if fl.is_file() {
        if let Ok(text) = fs::read_to_string(&fl) {
            for ln in text.lines() {
                if !ln.starts_with('#') && rels.contains(ln) {
                    full_rels.insert(ln.to_owned());
                }
            }
        }
    }
    full_rels
}

/// Inner entry names referenced by `shader_map.tsv` for Unreal `.pak` and `.utoc` files
/// (e.g. `Engine/GlobalShaderCache-SP_GLSL_SWITCH.bin` or `Engine/Content/.../Foo.uasset`).
/// Files listed in `shader_files.tsv` are excluded so all of their inner entries are scanned.
pub fn profile_ue_inner(game: &Game, rels: &HashSet<String>) -> HashMap<String, HashSet<String>> {
    let mut out: HashMap<String, HashSet<String>> = HashMap::new();
    let map_path = game.table("shader_map.tsv");
    let Ok(map_text) = fs::read_to_string(&map_path) else {
        return out;
    };
    let full_rels = profile_full_rels(game, rels);
    for ln in map_text.lines() {
        let cols: Vec<&str> = ln.split('\t').collect();
        if cols.len() <= 4
            || !cols[0].ends_with(".bin")
            || !cols[4].starts_with('/')
            || NOT_ROMFS.iter().any(|p| cols[4].starts_with(p))
        {
            continue;
        }
        let s = &cols[4][1..];
        let Some((rel, rest)) = s.split_once('#') else {
            continue;
        };
        if !(rel.ends_with(".pak") || rel.ends_with(".utoc"))
            || !rels.contains(rel)
            || full_rels.contains(rel)
        {
            continue;
        }
        let inner = rest.split_once('#').map(|(a, _)| a).unwrap_or(rest);
        if !inner.is_empty() {
            out.entry(rel.to_owned())
                .or_default()
                .insert(inner.to_owned());
        }
    }
    out
}

/// BHD5 entry hashes referenced by `shader_map.tsv` for FromSoftware `.bdt` archives
/// (e.g. `/dvdbnd0.bdt#31812108/FRPG_...`). Files listed in `shader_files.tsv` are excluded
/// so all of their entries are scanned.
pub fn profile_bdt_inner(game: &Game, rels: &HashSet<String>) -> HashMap<String, HashSet<u32>> {
    let mut out: HashMap<String, HashSet<u32>> = HashMap::new();
    let map_path = game.table("shader_map.tsv");
    let Ok(map_text) = fs::read_to_string(&map_path) else {
        return out;
    };
    let full_rels = profile_full_rels(game, rels);
    for ln in map_text.lines() {
        let cols: Vec<&str> = ln.split('\t').collect();
        if cols.len() <= 4
            || !cols[0].ends_with(".bin")
            || !cols[4].starts_with('/')
            || NOT_ROMFS.iter().any(|p| cols[4].starts_with(p))
        {
            continue;
        }
        let s = &cols[4][1..];
        let Some((rel, rest)) = s.split_once('#') else {
            continue;
        };
        if !rel.ends_with(".bdt") || !rels.contains(rel) || full_rels.contains(rel) {
            continue;
        }
        let hex = rest.split(['/', '#']).next().unwrap_or("");
        if let Ok(h) = u32::from_str_radix(hex, 16) {
            out.entry(rel.to_owned()).or_default().insert(h);
        }
    }
    out
}

/// Compare the tables produced by a targeted scan against the profile's tables byte-for-byte
/// (ignoring `#` comment lines and handling `shader_optional.tsv` absent keys).
/// Returns `None` on exact match, or `Some(reason)` on mismatch.
pub fn profile_differs(
    game: &Game,
    tables: &SplitTables,
    has_pairs: bool,
    has_pso: bool,
    log: &LogSink,
) -> Option<String> {
    profile_differs_for_version(game, None, tables, has_pairs, has_pso, log)
}

/// Like [`profile_differs`], also tolerating keys tagged for other `shader_versions`.
pub fn profile_differs_for_version(
    game: &Game,
    version: Option<&str>,
    tables: &SplitTables,
    has_pairs: bool,
    has_pso: bool,
    log: &LogSink,
) -> Option<String> {
    let have: HashSet<&str> = tables.rows.iter().map(|r| r.key.as_str()).collect();
    let opt = may_lack(game, version);
    let mkeys = map_keys(&game.table("shader_map.tsv"));
    let absent: HashSet<String> = opt
        .into_iter()
        .filter(|k| mkeys.contains(k) && !have.contains(k.as_str()))
        .collect();

    let checks: [(&str, Option<&str>); 4] = [
        ("shader_map.tsv", Some(tables.map.as_str())),
        ("shader_facts.tsv", Some(tables.facts.as_str())),
        (
            "shader_pairs.tsv",
            has_pairs.then_some(tables.pairs.as_str()),
        ),
        ("pso_pairs.tsv", has_pso.then_some(tables.pso.as_str())),
    ];
    for (name, text_opt) in checks {
        let Some(text) = text_opt else {
            continue;
        };
        let p = game.table(name);
        if !p.is_file() {
            continue;
        }
        let Ok(raw_want) = fs::read_to_string(&p) else {
            continue;
        };
        let want = absent_tables(name, &raw_want, &absent);
        let wd = tables_data(&want);
        let td = tables_data(text);
        if wd != td {
            let mut detail = format!("want {} lines vs got {} lines", wd.len(), td.len());
            if let Some((i, (w, g))) = wd
                .iter()
                .zip(td.iter())
                .enumerate()
                .find(|(_, (w, g))| w != g)
            {
                detail.push_str(&format!("; first diff at row {i}: want={w:?} got={g:?}"));
            }
            let _ = log.emit_line(&format!("targeted diff ({name}): {detail}"));
            return Some(format!("made a {name} that differs from the profile's"));
        }
    }
    if !absent.is_empty() {
        let mut sorted: Vec<&str> = absent.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        let preview = sorted
            .iter()
            .take(3)
            .copied()
            .collect::<Vec<_>>()
            .join(", ");
        let _ = log.emit_line(&format!(
            "targeted split: compared with the profile's tables less the {} shader(s) of shader_optional.tsv this dump does not have ({preview})",
            absent.len()
        ));
    }
    None
}

/// Compute `KEEP` for `DM_SPLIT_SELECTED=1`: keys from `shader_seen.tsv` plus every pixel
/// shader paired with them in `shader_pairs.tsv` and `pso_pairs.tsv`.
pub fn keep_set(game: &Game, env: &EnvOverlay) -> Option<HashSet<String>> {
    if env.get("DM_SPLIT_SELECTED") != Some("1") {
        return None;
    }
    let seen_path = game.table("shader_seen.tsv");
    if !seen_path.is_file() {
        return None;
    }
    let text = fs::read_to_string(&seen_path).ok()?;
    let mut keys: HashSet<String> = HashSet::new();
    for ln in text.lines() {
        if ln.len() >= 16 {
            let prefix = &ln[..16];
            let boundary = ln
                .as_bytes()
                .get(16)
                .is_none_or(|&b| !(b.is_ascii_alphanumeric() || b == b'_'));
            if boundary
                && prefix
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            {
                keys.insert(prefix.to_owned());
            }
        }
    }
    let mut pairs: HashMap<String, Vec<String>> = HashMap::new();
    for t in ["shader_pairs.tsv", "pso_pairs.tsv"] {
        let p = game.table(t);
        if let Ok(pt) = fs::read_to_string(&p) {
            for ln in pt.lines() {
                if !ln.trim().is_empty() && !ln.starts_with('#') {
                    let mut it = ln.split_whitespace();
                    if let (Some(v), Some(ps)) = (it.next(), it.next()) {
                        pairs.entry(v.to_owned()).or_default().push(ps.to_owned());
                    }
                }
            }
        }
    }
    let extra: Vec<String> = keys
        .iter()
        .filter_map(|v| pairs.get(v))
        .flat_map(|ps| ps.iter().cloned())
        .collect();
    keys.extend(extra);
    Some(keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_tables_renumbers_shader_map() {
        let map = "# comment\npackage\tindex\tstage\tdm_ctl_sha16\tsource\nvs_a.bin\t0\tvertex\t1111111111111111\t/a\nvs_a.bin\t1\tvertex\t2222222222222222\t/b\n";
        let absent: HashSet<String> = ["1111111111111111".to_owned()].into_iter().collect();
        let got = absent_tables("shader_map.tsv", map, &absent);
        assert_eq!(
            got,
            "# comment\npackage\tindex\tstage\tdm_ctl_sha16\tsource\nvs_a.bin\t0\tvertex\t2222222222222222\t/b\n"
        );
    }

    #[test]
    fn absent_tables_filters_pairs() {
        let pairs =
            "# header\n1111111111111111\taaaaaaaaaaaaaaaa\n2222222222222222\tbbbbbbbbbbbbbbbb\n";
        let absent: HashSet<String> = ["1111111111111111".to_owned()].into_iter().collect();
        let got = absent_tables("shader_pairs.tsv", pairs, &absent);
        assert_eq!(got, "# header\n2222222222222222\tbbbbbbbbbbbbbbbb\n");
    }

    #[test]
    fn profile_ue_inner_extracts_pak_and_utoc_entries_and_respects_shader_files() {
        let dir = std::env::temp_dir().join(format!("polar_ue_inner_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).ok();
        let map = "\
package\tindex\tstage\tdm_ctl_sha16\tsource
cs_g.bin\t0\tcompute\t0000000000000001\t/Paks/pak0.pak#Engine/GlobalShaderCache.bin#UE100
ps_e.bin\t0\tpixel\t0000000000000002\t/Paks/pak0.utoc#Engine/Mat.uasset#UE200
rt_e.bin\t0\trt\t0000000000000003\t/Paks/pak0.utoc#0123456789abcdef01234567#UE300#RT0
ps_x.bin\t0\tpixel\t0000000000000004\t/Paks/pak1.pak#Game/SkipMe.uasset#UE400
";
        let _ = fs::write(dir.join("game.tsv"), "title_id\t0100000000000000\n");
        let _ = fs::write(dir.join("shader_map.tsv"), map);
        let _ = fs::write(dir.join("shader_files.tsv"), "Paks/pak1.pak\n");
        let game = Game::from_dir(&dir).ok();
        let rels: HashSet<String> = ["Paks/pak0.pak", "Paks/pak0.utoc", "Paks/pak1.pak"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let got = game
            .as_ref()
            .map(|g| profile_ue_inner(g, &rels))
            .unwrap_or_default();
        let _ = fs::remove_dir_all(&dir);
        assert!(game.is_some());
        assert_eq!(got.len(), 2);
        assert_eq!(
            got.get("Paks/pak0.pak"),
            Some(
                &["Engine/GlobalShaderCache.bin".to_owned()]
                    .into_iter()
                    .collect()
            )
        );
        assert_eq!(
            got.get("Paks/pak0.utoc"),
            Some(
                &[
                    "Engine/Mat.uasset".to_owned(),
                    "0123456789abcdef01234567".to_owned(),
                ]
                .into_iter()
                .collect()
            )
        );
        assert!(!got.contains_key("Paks/pak1.pak"));
    }

    #[test]
    fn profile_bdt_inner_extracts_hashes_and_respects_shader_files() {
        let dir = std::env::temp_dir().join(format!("polar_bdt_inner_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).ok();
        let map = "\
package\tindex\tstage\tdm_ctl_sha16\tsource
ps_d.bin\t0\tpixel\t0000000000000001\t/dvdbnd0.bdt#31812108/FRPG_Dbg.fpo#GLSLC@0x0
vs_d.bin\t0\tvertex\t0000000000000002\t/dvdbnd0.bdt#00aabbcc/Foo.vpo#GLSLC@0x0
ps_x.bin\t0\tpixel\t0000000000000003\t/dvdbnd1.bdt#deadbeef/Skip.fpo#GLSLC@0x0
";
        let _ = fs::write(dir.join("game.tsv"), "title_id\t01004AB00A260000\n");
        let _ = fs::write(dir.join("shader_map.tsv"), map);
        let _ = fs::write(dir.join("shader_files.tsv"), "dvdbnd1.bdt\n");
        let game = Game::from_dir(&dir).ok();
        let rels: HashSet<String> = ["dvdbnd0.bdt", "dvdbnd1.bdt"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let got = game
            .as_ref()
            .map(|g| profile_bdt_inner(g, &rels))
            .unwrap_or_default();
        let _ = fs::remove_dir_all(&dir);
        assert!(game.is_some());
        assert_eq!(got.len(), 1);
        assert_eq!(
            got.get("dvdbnd0.bdt"),
            Some(&[0x3181_2108u32, 0x00aa_bbccu32].into_iter().collect())
        );
        assert!(!got.contains_key("dvdbnd1.bdt"));
    }

    #[test]
    fn other_version_keys_matches_multi_version_tags() {
        let dir = std::env::temp_dir().join(format!("polar_ovk_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).ok();
        let gtsv = "\
title_id\t0100000000000000
build\tv100\t1.0.0\tmain=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
build\tv200\t2.0.0\tmain=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
shader_versions\tv100 v200
";
        let map = "\
package\tindex\tstage\tdm_ctl_sha16\tsource
ps_a.bin\t0\tpixel\t0000000000000001\t/Common/a.bin#BNSH@0x0
ps_b.bin\t0\tpixel\t0000000000000002\t/v200/Common/b.bin#BNSH@0x0
ps_c.bin\t0\tpixel\t0000000000000003\t/main@v200#RAW@0x0
ps_d.bin\t0\tpixel\t0000000000000004\t/main@v2001#RAW@0x0
";
        let _ = fs::write(dir.join("game.tsv"), gtsv);
        let _ = fs::write(dir.join("shader_map.tsv"), map);
        let game = Game::from_dir(&dir).ok();
        let got = game
            .as_ref()
            .map(|g| {
                let ver = version_for_main_build(g, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
                other_version_keys(g, ver.as_deref())
            })
            .unwrap_or_default();
        let _ = fs::remove_dir_all(&dir);
        assert!(game.is_some());
        assert_eq!(
            got,
            ["0000000000000002", "0000000000000003"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        );
    }
}
