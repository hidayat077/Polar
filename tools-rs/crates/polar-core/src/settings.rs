//! Launcher settings generator from `dm/games/settings.tsv` (port of `dm/games/settings.py`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use regex::Regex;
use serde_json::{json, Map, Value};

use crate::env::EnvOverlay;
use crate::error::{PolarError, Result};
use crate::{game, nacp};

pub const SECTIONS: &[&str] = &["Game", "Controls", "Performance"];
pub const SCHEMA: u32 = 1;

fn parse_meta(text: &str, line_no: usize) -> Result<BTreeMap<String, String>> {
    let needs_re = Regex::new(r"^DM_[A-Z0-9_]+=[^;=]+$")
        .map_err(|e| PolarError::InvalidInput(e.to_string()))?;
    let mut out = BTreeMap::new();
    for pair in text.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(PolarError::InvalidInput(format!(
                "settings.tsv:{line_no}: unknown meta key {pair:?} (keys: level, needs)"
            )));
        };
        if !matches!(key, "level" | "needs") {
            return Err(PolarError::InvalidInput(format!(
                "settings.tsv:{line_no}: unknown meta key {pair:?} (keys: level, needs)"
            )));
        }
        if out.contains_key(key) {
            return Err(PolarError::InvalidInput(format!(
                "settings.tsv:{line_no}: meta key {key} given twice"
            )));
        }
        let ok = match key {
            "level" => value == "basic",
            "needs" => needs_re.is_match(value),
            _ => false,
        };
        if !ok {
            return Err(PolarError::InvalidInput(format!(
                "settings.tsv:{line_no}: meta {key}={value:?} does not match pattern"
            )));
        }
        out.insert(key.to_owned(), value.to_owned());
    }
    Ok(out)
}

fn render_base(g: &game::Game) -> Result<Option<Value>> {
    let v = g.get_or("render_base", "");
    if v.is_empty() {
        return Ok(None);
    }
    let re = Regex::new(r"^\s*(\d+)x(\d+)\s+(\d+)x(\d+)\s*$")
        .map_err(|e| PolarError::InvalidInput(e.to_string()))?;
    let Some(caps) = re.captures(&v) else {
        return Err(PolarError::InvalidInput(format!(
            "{}: render_base is \"<w>x<h> <w>x<h>\" (docked, then handheld): {v}",
            g.id
        )));
    };
    let n = |idx: usize| -> Result<u64> {
        caps.get(idx)
            .and_then(|m| m.as_str().parse::<u64>().ok())
            .ok_or_else(|| PolarError::InvalidInput(format!("{}: invalid render_base {v}", g.id)))
    };
    Ok(Some(json!({
        "docked": [n(1)?, n(2)?],
        "handheld": [n(3)?, n(4)?],
    })))
}

fn fixups_keys(path: &Path) -> BTreeSet<String> {
    let Ok(text) = fs::read_to_string(path) else {
        return BTreeSet::new();
    };
    let mut keys = BTreeSet::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("# ") {
            if let Some((k, _)) = rest.split_once('\t') {
                if !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                    keys.insert(k.to_owned());
                }
            }
        }
    }
    keys
}

/// Build the launcher settings JSON object for `gid` matching `dm/games/settings.py::build`.
pub fn build(
    gid: &str,
    patched_dir: impl AsRef<Path>,
    control_nacp: impl AsRef<Path>,
    env: &EnvOverlay,
    repo_games_dir: &Path,
) -> Result<Value> {
    let platform = env.get_non_empty("SETTINGS_PLATFORM").unwrap_or("ios");
    if !matches!(platform, "ios" | "mac") {
        return Err(PolarError::InvalidInput(format!(
            "SETTINGS_PLATFORM must be ios or mac: {platform}"
        )));
    }

    let g = game::load(Some(gid), env, repo_games_dir)?;
    let hdr = game::header(&g, repo_games_dir)?;
    let mut macros = BTreeMap::<String, String>::new();
    for line in hdr.lines() {
        if let Some(rest) = line.strip_prefix("#define ") {
            if let Some((k, v)) = rest.split_once(' ') {
                if k.starts_with("DM_GAME_") {
                    macros.insert(k.to_owned(), v.to_owned());
                }
            }
        }
    }

    let keys = fixups_keys(&patched_dir.as_ref().join("main.fixups.tsv"));
    let supported_langs = nacp::languages(control_nacp.as_ref());
    let langs: Vec<(&str, &str)> = nacp::LANGUAGES
        .iter()
        .copied()
        .filter(|(c, _)| supported_langs.contains(c))
        .collect();

    let tsv_path = repo_games_dir.join("settings.tsv");
    let tsv = fs::read_to_string(&tsv_path)
        .map_err(|e| PolarError::io(format!("reading {}", tsv_path.display()), e))?;

    let mut parsed_rows: Vec<(usize, Vec<String>)> = Vec::new();
    for (idx, line) in tsv.lines().enumerate() {
        let line_no = idx + 1;
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols: Vec<String> = line.split('\t').map(str::to_owned).collect();
        if !(7..=9).contains(&cols.len()) {
            return Err(PolarError::InvalidInput(format!(
                "settings.tsv:{line_no}: 7 to 9 columns expected, {} found",
                cols.len()
            )));
        }
        if !SECTIONS.contains(&cols[5].as_str()) {
            return Err(PolarError::InvalidInput(format!(
                "settings.tsv:{line_no}: unknown section: {}",
                cols[5]
            )));
        }
        while cols.len() < 9 {
            cols.push(String::new());
        }
        parsed_rows.push((line_no, cols));
    }

    let takes = |kind: &str, values: &str| -> Option<BTreeSet<String>> {
        if kind == "toggle" {
            let vals: Vec<&str> = if values == "-" {
                vec!["1", "0"]
            } else {
                values.split('/').collect()
            };
            Some(vals.into_iter().map(str::to_owned).collect())
        } else if kind == "choice" && values != "languages" {
            Some(
                values
                    .split(',')
                    .map(|v| v.split_once('=').map_or(v, |(a, _)| a).to_owned())
                    .collect(),
            )
        } else {
            None
        }
    };

    let mut table = BTreeMap::<String, Option<BTreeSet<String>>>::new();
    for (_, cols) in &parsed_rows {
        table.insert(cols[0].clone(), takes(&cols[1], &cols[2]));
    }

    let macro_val = |name: &str, line_no: usize| -> Result<String> {
        macros
            .get(name)
            .map(|v| v.trim_matches('"').to_owned())
            .ok_or_else(|| {
                PolarError::InvalidInput(format!(
                    "settings.tsv:{line_no}: no {name} in the game profile header (game.py header)"
                ))
            })
    };

    let cond_re = Regex::new(r"^(DM_GAME_\w+)(!=|==)(.*)$")
        .map_err(|e| PolarError::InvalidInput(e.to_string()))?;

    let base = render_base(&g)?;
    let mut out = Vec::<Value>::new();

    for (line_no, cols) in parsed_rows {
        let var = &cols[0];
        let kind = &cols[1];
        let values = &cols[2];
        let default_raw = &cols[3];
        let cond = &cols[4];
        let section = &cols[5];
        let label = &cols[6];
        let note = &cols[7];
        let extra = &cols[8];

        let meta_map = parse_meta(extra, line_no)?;
        if let Some(needs) = meta_map.get("needs") {
            if let Some((need, want)) = needs.split_once('=') {
                let Some(can_opt) = table.get(need) else {
                    return Err(PolarError::InvalidInput(format!(
                        "settings.tsv:{line_no}: needs names a variable no row sets: {needs}"
                    )));
                };
                if let Some(can) = can_opt {
                    if !can.contains(want) {
                        let avail: Vec<&str> = can.iter().map(String::as_str).collect();
                        return Err(PolarError::InvalidInput(format!(
                            "settings.tsv:{line_no}: needs a value {need} never takes: {want} (it takes {})",
                            avail.join(", ")
                        )));
                    }
                }
            }
        }

        let is_shown = if cond == "always" {
            true
        } else if cond == "languages>1" {
            langs.len() > 1
        } else if let Some(k) = cond.strip_prefix("fixups:") {
            keys.contains(k)
        } else if let Some(api) = cond.strip_prefix("gfxapi:") {
            env.get("GFXAPI").unwrap_or("") == api
        } else if let Some(p) = cond.strip_prefix("platform:") {
            platform == p
        } else if let Some(caps) = cond_re.captures(cond) {
            let mname = caps.get(1).map_or("", |m| m.as_str());
            let op = caps.get(2).map_or("", |m| m.as_str());
            let rhs = caps.get(3).map_or("", |m| m.as_str());
            (macro_val(mname, line_no)? == rhs) == (op == "==")
        } else {
            return Err(PolarError::InvalidInput(format!(
                "settings.tsv:{line_no}: unknown condition {cond}"
            )));
        };

        if !is_shown {
            continue;
        }

        let default_resolved = {
            let d = if default_raw.contains('|') {
                let parts: Vec<&str> = default_raw.split('|').collect();
                if parts.len() != 2 || parts[0].is_empty() || parts[1].is_empty() {
                    return Err(PolarError::InvalidInput(format!(
                        "settings.tsv:{line_no}: platform default is <ios>|<mac>: {default_raw}"
                    )));
                }
                if platform == "ios" {
                    parts[0]
                } else {
                    parts[1]
                }
            } else {
                default_raw.as_str()
            };
            if d.starts_with("DM_GAME_") {
                macro_val(d, line_no)?
            } else if let Some(bvar) = d.strip_prefix("build:") {
                match env.get(bvar).unwrap_or("") {
                    "YES" => "1".to_owned(),
                    "NO" | "" => "0".to_owned(),
                    other => other.to_owned(),
                }
            } else {
                d.to_owned()
            }
        };

        let mut obj = Map::new();
        obj.insert("env".to_owned(), json!(var));
        obj.insert("kind".to_owned(), json!(kind));
        obj.insert("section".to_owned(), json!(section));
        obj.insert("label".to_owned(), json!(label));
        obj.insert("note".to_owned(), json!(note));
        obj.insert("default".to_owned(), json!(default_resolved));
        for (mk, mv) in &meta_map {
            obj.insert(mk.clone(), json!(mv));
        }
        if var == "DM_RENDER_SCALE" {
            if let Some(b) = &base {
                obj.insert("base".to_owned(), b.clone());
            }
        }

        if kind == "choice" {
            let opts: Vec<[String; 2]> = if values == "languages" {
                langs
                    .iter()
                    .map(|(c, n)| [(*c).to_owned(), (*n).to_owned()])
                    .collect()
            } else {
                let mut v = Vec::new();
                for item in values.split(',') {
                    let Some((a, b)) = item.split_once('=') else {
                        return Err(PolarError::InvalidInput(format!(
                            "settings.tsv:{line_no}: choice values are value=label,..."
                        )));
                    };
                    v.push([a.to_owned(), b.to_owned()]);
                }
                v
            };
            if !opts.is_empty() && !opts.iter().any(|o| o[0] == default_resolved) {
                obj.insert("default".to_owned(), json!(opts[0][0]));
            }
            obj.insert("options".to_owned(), json!(opts));
        } else if kind == "range" {
            let parts: Vec<&str> = values.split(':').collect();
            if parts.len() != 3 {
                return Err(PolarError::InvalidInput(format!(
                    "settings.tsv:{line_no}: range values are min:max:step: {values}"
                )));
            }
            let parse_f = |s: &str| -> Result<f64> {
                s.parse::<f64>().map_err(|_| {
                    PolarError::InvalidInput(format!(
                        "settings.tsv:{line_no}: invalid range float {s:?}"
                    ))
                })
            };
            obj.insert("min".to_owned(), json!(parse_f(parts[0])?));
            obj.insert("max".to_owned(), json!(parse_f(parts[1])?));
            obj.insert("step".to_owned(), json!(parse_f(parts[2])?));
        } else if kind == "toggle" {
            if !matches!(default_resolved.as_str(), "0" | "1") {
                return Err(PolarError::InvalidInput(format!(
                    "settings.tsv:{line_no}: a toggle defaults to 0 or 1: {default_resolved}"
                )));
            }
            let on_off: Vec<&str> = if values == "-" {
                vec!["1", "0"]
            } else {
                values.split('/').collect()
            };
            if on_off.len() != 2
                || on_off[0].is_empty()
                || on_off[1].is_empty()
                || on_off[0] == on_off[1]
            {
                return Err(PolarError::InvalidInput(format!(
                    "settings.tsv:{line_no}: toggle values are - or <on>/<off>: {values}"
                )));
            }
            obj.insert("on".to_owned(), json!(on_off[0]));
            obj.insert("off".to_owned(), json!(on_off[1]));
            obj.insert(
                "default".to_owned(),
                json!(if default_resolved == "1" {
                    on_off[0]
                } else {
                    on_off[1]
                }),
            );
        } else {
            return Err(PolarError::InvalidInput(format!(
                "settings.tsv:{line_no}: unknown kind {kind}"
            )));
        }

        out.push(Value::Object(obj));
    }

    Ok(json!({
        "schema": SCHEMA,
        "game": g.id,
        "settings": out,
    }))
}
