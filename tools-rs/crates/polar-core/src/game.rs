//! Game profile (`game.tsv`) loader, validator, and C header/bundle generator
//! (port of `dm/games/game.py`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;

use crate::env::EnvOverlay;
use crate::error::{PolarError, Result};

/// Console language codes (`nn::settings::LanguageCode`).
pub const LANGUAGE_CODES: &[&str] = &[
    "ja", "en-US", "en-GB", "fr", "fr-CA", "de", "it", "es", "es-419", "nl", "pt", "pt-BR", "ru",
    "ko", "zh-Hans", "zh-Hant", "pl", "th",
];

pub const SEED_FILE: &str = "vk_prewarm.bin";

/// Parsed `dm/games/<id>/game.tsv` profile.
#[derive(Debug, Clone)]
pub struct Game {
    pub dir: PathBuf,
    pub id: String,
    pub rows: Vec<(String, Vec<String>)>,
}

/// One validated `scene_arg` row.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneArg {
    pub name: String,
    pub scale: Option<f64>,
    pub args: String,
    pub label: String,
}

impl Game {
    /// Load a `game.tsv` inside directory `dir`.
    pub fn from_dir(dir: impl AsRef<Path>) -> Result<Self> {
        let p = dir.as_ref();
        let abs = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let id = abs
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                PolarError::InvalidInput(format!("invalid game dir: {}", abs.display()))
            })?
            .to_owned();
        let tsv_path = abs.join("game.tsv");
        let text = fs::read_to_string(&tsv_path)
            .map_err(|e| PolarError::io(format!("reading {}", tsv_path.display()), e))?;
        let mut rows = Vec::new();
        for line in text.lines() {
            if line.trim().is_empty() || line.trim_start().starts_with('#') {
                continue;
            }
            let mut cols = line.split('\t');
            let key = cols.next().unwrap_or("").trim().to_owned();
            let vals: Vec<String> = cols.map(|v| v.trim().to_owned()).collect();
            rows.push((key, vals));
        }
        Ok(Self { dir: abs, id, rows })
    }

    /// Every row matching `key` (in file order).
    pub fn values(&self, key: &str) -> Vec<&[String]> {
        self.rows
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.as_slice())
            .collect()
    }

    /// First row's tab-joined value for `key`, or `None` if absent.
    pub fn get_opt(&self, key: &str) -> Option<String> {
        self.values(key).first().map(|r| r.join("\t"))
    }

    /// First row's tab-joined value for `key`, or `default` if absent.
    pub fn get_or(&self, key: &str, default: &str) -> String {
        self.get_opt(key).unwrap_or_else(|| default.to_owned())
    }

    /// Required key lookup.
    pub fn get(&self, key: &str) -> Result<String> {
        self.get_opt(key).ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "{} has no key {key}",
                self.dir.join("game.tsv").display()
            ))
        })
    }

    /// Whitespace-split words of a key (or empty when default is `Some("")`).
    pub fn words(&self, key: &str, default: Option<&str>) -> Result<Vec<String>> {
        let val = match default {
            Some(d) => self.get_or(key, d),
            None => self.get(key)?,
        };
        Ok(val.split_whitespace().map(str::to_owned).collect())
    }

    /// Key=value pairs parsed from whitespace-separated words (matching `game.py::Game.pairs`).
    pub fn pairs(&self, key: &str) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        for w in self.words(key, Some(""))? {
            let (k, v) = w.split_once('=').ok_or_else(|| {
                PolarError::InvalidInput(format!("{}: {key} entry {w:?} has no '='", self.id))
            })?;
            out.push((k.to_owned(), v.to_owned()));
        }
        Ok(out)
    }

    /// Parse an integer key with Python `int(v, 0)` radix rules (`0x`, `0o`, `0b`, or decimal).
    pub fn get_u64(&self, key: &str) -> Result<u64> {
        let raw = self.get(key)?;
        parse_int_auto(&raw).ok_or_else(|| {
            PolarError::InvalidInput(format!("{}: invalid int {key}={raw:?}", self.id))
        })
    }

    /// Parse an optional integer key with a default string.
    pub fn get_u64_or(&self, key: &str, default: &str) -> Result<u64> {
        let raw = self.get_or(key, default);
        parse_int_auto(&raw).ok_or_else(|| {
            PolarError::InvalidInput(format!("{}: invalid int {key}={raw:?}", self.id))
        })
    }

    /// Path to a companion table in the profile directory.
    pub fn table(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Parsed hex `title_id`.
    pub fn title_id(&self) -> Result<u64> {
        let raw = self.get("title_id")?;
        u64::from_str_radix(raw.trim_start_matches("0x").trim_start_matches("0X"), 16)
            .map_err(|_| PolarError::InvalidInput(format!("{}: invalid title_id {raw:?}", self.id)))
    }

    /// Insertion-ordered build rows preserving Python `dict` order:
    /// `Vec<(version_key, BTreeMap<field, value>)>`.
    pub fn builds(&self) -> Vec<(String, BTreeMap<String, String>)> {
        let mut out: Vec<(String, BTreeMap<String, String>)> = Vec::new();
        for row in self.values("build") {
            if row.len() < 2 {
                continue;
            }
            let ver = row[0].clone();
            let mut map = BTreeMap::new();
            map.insert("display".to_owned(), row[1].clone());
            for m in &row[2..] {
                if let Some((k, v)) = m.split_once('=') {
                    map.insert(k.to_owned(), v.to_owned());
                }
            }
            if let Some(existing) = out.iter_mut().find(|(k, _)| *k == ver) {
                existing.1 = map;
            } else {
                out.push((ver, map));
            }
        }
        out
    }

    /// Validate and return the profile's cheat files (`cheats` rows).
    pub fn cheats(&self) -> Result<Vec<PathBuf>> {
        let mains: BTreeSet<String> = self
            .builds()
            .into_iter()
            .filter_map(|(_, b)| {
                let m = b.get("main")?;
                if m.len() >= 16 {
                    Some(m[..16].to_ascii_uppercase())
                } else {
                    None
                }
            })
            .collect();
        let mut out = Vec::new();
        for row in self.values("cheats") {
            let rel = row.first().map(String::as_str).unwrap_or("");
            if rel.is_empty() {
                return Err(PolarError::InvalidInput(format!(
                    "{}: cheats {rel:?}: a file in the profile folder",
                    self.id
                )));
            }
            let raw_path = self.dir.join(rel);
            let p = fs::canonicalize(&raw_path).unwrap_or(raw_path);
            if !p.starts_with(&self.dir) || p == self.dir {
                return Err(PolarError::InvalidInput(format!(
                    "{}: cheats {rel:?}: a file in the profile folder",
                    self.id
                )));
            }
            let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let valid_name = fname.len() == 20
                && fname.ends_with(".txt")
                && fname[..16]
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'));
            if !valid_name {
                return Err(PolarError::InvalidInput(format!(
                    "{}: cheats {rel}: the name must be the main build ID's first 16 hex digits, upper case, + .txt",
                    self.id
                )));
            }
            let stem = &fname[..16];
            if !mains.contains(stem) {
                let have: Vec<&str> = mains.iter().map(String::as_str).collect();
                let have_s = if have.is_empty() {
                    "none".to_owned()
                } else {
                    have.join(", ")
                };
                return Err(PolarError::InvalidInput(format!(
                    "{}: cheats {rel}: build {stem} is none of the profile's main builds ({have_s})",
                    self.id
                )));
            }
            if !p.is_file() {
                return Err(PolarError::InvalidInput(format!(
                    "{}: cheats {rel}: no such file",
                    self.id
                )));
            }
            out.push(p);
        }
        Ok(out)
    }

    /// Validate and parse `scene_arg` rows.
    pub fn scene_args(&self) -> Result<Vec<SceneArg>> {
        let mut seen: BTreeSet<String> = self
            .values("scene_scale")
            .into_iter()
            .chain(self.values("res_preset"))
            .filter_map(|r| r.first().cloned())
            .collect();
        let mut out = Vec::new();
        for r in self.values("scene_arg") {
            let usage = format!(
                "scene_arg takes <name> <scale or -> <arguments, each starting with -, {{s}} for the scale; no | ; \" \\> <label>: {r:?}"
            );
            let name_ok = r.first().is_some_and(|n| {
                !n.is_empty()
                    && n.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            });
            if r.len() < 4 || !name_ok || r[3].trim().is_empty() {
                return Err(PolarError::InvalidInput(usage));
            }
            let name = &r[0];
            let sc = &r[1];
            let args: Vec<&str> = r[2].split_whitespace().collect();
            let label = r[3..].join(" ").trim().to_owned();
            if !seen.insert(name.clone()) {
                return Err(PolarError::InvalidInput(format!(
                    "scene_arg {name}: the name is taken (another scene_arg, a scene_scale or a res_preset)"
                )));
            }
            let bad_char = |s: &str| s.chars().any(|c| matches!(c, '|' | ';' | '"' | '\\'));
            if args.is_empty()
                || args.iter().any(|a| !a.starts_with('-') || a.len() < 2)
                || bad_char(&r[2])
                || bad_char(&label)
            {
                return Err(PolarError::InvalidInput(usage));
            }
            let scale = if sc == "-" {
                if r[2].contains("{s}") {
                    return Err(PolarError::InvalidInput(format!(
                        "scene_arg {name}: {{s}} needs a scale: {r:?}"
                    )));
                }
                None
            } else {
                let parsed = sc
                    .parse::<f64>()
                    .map_err(|_| PolarError::InvalidInput(usage.clone()))?;
                if !(parsed > 0.0 && parsed <= 4.0) || !r[2].contains("{s}") {
                    return Err(PolarError::InvalidInput(format!(
                        "scene_arg {name}: a scale (above 0, at most 4) goes into the arguments as {{s}}: {r:?}"
                    )));
                }
                Some(parsed)
            };
            let replaced = args
                .into_iter()
                .map(|a| a.replace("{s}", sc))
                .collect::<Vec<_>>()
                .join(" ");
            out.push(SceneArg {
                name: name.clone(),
                scale,
                args: replaced,
                label,
            });
        }
        Ok(out)
    }
}

fn is_games_root(anc: &Path, cand: &Path) -> bool {
    cand.is_dir()
        && (cand.join("game.py").is_file()
            || anc.join("dm/gfx/nvn/dmsh_chain_vk.h").is_file()
            || anc.join("meta/manifest.tsv").is_file())
}

/// Locate the repository's `dm/games` directory (`HERE` in `dm/games/game.py`).
///
/// Accepts both a full repository checkout (`dm/games/game.py`) and an unpacked
/// Android `meta.zip` tree (`dm/gfx/nvn/dmsh_chain_vk.h` or `meta/manifest.tsv`).
pub fn default_games_dir() -> PathBuf {
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors() {
            let cand = anc.join("dm/games");
            if is_games_root(anc, &cand) {
                return fs::canonicalize(&cand).unwrap_or(cand);
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors() {
            let cand = anc.join("dm/games");
            if is_games_root(anc, &cand) {
                return fs::canonicalize(&cand).unwrap_or(cand);
            }
        }
    }
    let fallback = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../dm/games");
    fs::canonicalize(&fallback).unwrap_or(fallback)
}

pub fn extra_dirs(env: &EnvOverlay) -> Vec<PathBuf> {
    env.get("DM_GAMES_DIR")
        .unwrap_or("")
        .split(':')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
}

pub fn search_dirs(env: &EnvOverlay, repo_games_dir: &Path) -> Vec<PathBuf> {
    let extra = extra_dirs(env);
    let first = env.get_non_empty("DM_GAMES_FIRST").is_some();
    if first {
        let mut v = extra;
        v.push(repo_games_dir.to_path_buf());
        v
    } else {
        let mut v = vec![repo_games_dir.to_path_buf()];
        v.extend(extra);
        v
    }
}

pub fn find_dir(name: &str, env: &EnvOverlay, repo_games_dir: &Path) -> PathBuf {
    if name.contains(std::path::MAIN_SEPARATOR) || name.contains('/') {
        return PathBuf::from(name);
    }
    for root in search_dirs(env, repo_games_dir) {
        let cand = root.join(name);
        if cand.join("game.tsv").is_file() {
            return cand;
        }
    }
    repo_games_dir.join(name)
}

/// Load all unique game profiles across `search_dirs` (sorted by directory name).
pub fn all_games(env: &EnvOverlay, repo_games_dir: &Path) -> Result<Vec<Game>> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for root in search_dirs(env, repo_games_dir) {
        if !root.is_dir() {
            continue;
        }
        let mut dirs: Vec<PathBuf> = fs::read_dir(&root)
            .map_err(|e| PolarError::io(format!("reading {}", root.display()), e))?
            .flatten()
            .map(|e| e.path())
            .collect();
        dirs.sort();
        for d in dirs {
            if d.join("game.tsv").is_file() {
                if let Some(name) = d.file_name().and_then(|n| n.to_str()) {
                    if seen.insert(name.to_owned()) {
                        out.push(Game::from_dir(&d)?);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Load a profile by explicit `name` or `DM_GAME` in `env`.
pub fn load(name: Option<&str>, env: &EnvOverlay, repo_games_dir: &Path) -> Result<Game> {
    let target = name
        .filter(|s| !s.is_empty())
        .or_else(|| env.get_non_empty("DM_GAME"));
    let Some(target) = target else {
        let games = all_games(env, repo_games_dir).unwrap_or_default();
        let have: Vec<String> = games
            .iter()
            .map(|g| format!("{} ({})", g.id, g.get_or("name", "")))
            .collect();
        return Err(PolarError::InvalidInput(format!(
            "DM_GAME is not set: pick a game profile by base game title ID: {}",
            have.join(", ")
        )));
    };
    let d = find_dir(target, env, repo_games_dir);
    if !d.join("game.tsv").is_file() {
        let games = all_games(env, repo_games_dir).unwrap_or_default();
        let have: Vec<String> = games
            .iter()
            .map(|g| format!("{} ({})", g.id, g.get_or("name", "")))
            .collect();
        return Err(PolarError::InvalidInput(format!(
            "no game profile {} (DM_GAME / GAME take the base game title ID: {})",
            d.join("game.tsv").display(),
            have.join(", ")
        )));
    }
    Game::from_dir(&d)
}

pub fn by_title(tid: u64, env: &EnvOverlay, repo_games_dir: &Path) -> Result<Option<Game>> {
    for g in all_games(env, repo_games_dir)? {
        if g.title_id().ok() == Some(tid) {
            return Ok(Some(g));
        }
    }
    Ok(None)
}

pub fn by_build(main_id: &str, env: &EnvOverlay, repo_games_dir: &Path) -> Result<Option<Game>> {
    for g in all_games(env, repo_games_dir)? {
        if g.builds()
            .into_iter()
            .any(|(_, b)| b.get("main").map(String::as_str) == Some(main_id))
        {
            return Ok(Some(g));
        }
    }
    Ok(None)
}

fn c_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_hex_prefixed(s: &str) -> bool {
    s.strip_prefix("0x")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn parse_int_auto(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else if let Some(bin) = s.strip_prefix("0b").or_else(|| s.strip_prefix("0B")) {
        u64::from_str_radix(bin, 2).ok()
    } else if let Some(oct) = s.strip_prefix("0o").or_else(|| s.strip_prefix("0O")) {
        u64::from_str_radix(oct, 8).ok()
    } else {
        s.parse::<u64>().ok()
    }
}

fn parse_wxh(s: &str) -> Option<(u32, u32)> {
    let (ws, hs) = s.split_once('x')?;
    if ws.is_empty()
        || ws.len() > 5
        || hs.is_empty()
        || hs.len() > 5
        || !ws.bytes().all(|b| b.is_ascii_digit())
        || !hs.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((ws.parse().ok()?, hs.parse().ok()?))
}

struct ProfileData<'a> {
    g: &'a Game,
    mods: Vec<String>,
    vers: String,
    vers_list: Vec<(String, String)>,
    pi: String,
    ft: u32,
    fl: u32,
    fh: String,
    utp: u64,
    ufc: String,
    ps: String,
    p4: String,
    et: String,
    cp: String,
    qm: String,
    qe1: u32,
    qe2: u32,
    aba: String,
    sf: String,
    aw: String,
    pl: usize,
    sko: u64,
    skl: u64,
    rcd: String,
    tfu: String,
    tdu: String,
    tds: String,
    tsf: String,
    rss: String,
    oqs: String,
    evw: String,
    arn: String,
    av1: String,
    lpp: u64,
    lpg: u64,
    lic: u64,
    lap: u64,
    vcr: String,
    mml: String,
    m39: String,
    sp_mb: [u64; 3],
    gts: String,
    rsub: String,
    dbr: String,
    om: String,
    langs: Vec<String>,
    pm: String,
    wfn: Vec<String>,
    shp: Vec<String>,
    sol: Vec<String>,
    skf: Vec<String>,
    vegetation: Vec<String>,
    mpc: Vec<String>,
    fst: Vec<String>,
    fhd: Vec<String>,
    drs: Vec<String>,
    rcf: Vec<String>,
    rq: [u32; 4],
    rtp: Vec<String>,
    rlv: Vec<String>,
    api: String,
    header_text: String,
}

fn build_profile_data<'a>(g: &'a Game, repo_games_dir: &Path) -> Result<ProfileData<'a>> {
    let err = |msg: String| PolarError::InvalidInput(msg);
    let mods = g.words("modules", None)?;
    let vers_list: Vec<(String, String)> = g
        .builds()
        .into_iter()
        .filter_map(|(_, b)| {
            let main = b.get("main")?.clone();
            let disp = b.get("display")?.clone();
            Some((main, disp))
        })
        .collect();
    let vers = vers_list
        .iter()
        .map(|(m, d)| format!("{{{}, {}}}", c_quote(m), c_quote(d)))
        .collect::<Vec<_>>()
        .join(", ");

    let pi = g.get_or("present_interval", "game");
    if !matches!(pi.as_str(), "game" | "display") {
        return Err(err(format!(
            "{}: present_interval must be game or display: {pi}",
            g.id
        )));
    }
    let ft_s = g.get_or("fps_target", "0");
    if !matches!(ft_s.as_str(), "0" | "30" | "60") {
        return Err(err(format!(
            "{}: fps_target must be 0, 30 or 60: {ft_s}",
            g.id
        )));
    }
    let ft: u32 = ft_s.parse().unwrap_or(0);

    let fl_s = g.get_or("fps_limit", "0");
    let fl_ok = fl_s.bytes().all(|b| b.is_ascii_digit())
        && fl_s
            .parse::<u32>()
            .is_ok_and(|v| v == 0 || (10..=60).contains(&v));
    if !fl_ok {
        return Err(err(format!(
            "{}: fps_limit must be 0 (none) or 10 to 60 frames a second: {fl_s}",
            g.id
        )));
    }
    let fl: u32 = fl_s.parse().unwrap_or(0);

    let fh = g.get_or("fps_hold", "on");
    if !matches!(fh.as_str(), "on" | "off") {
        return Err(err(format!("{}: fps_hold must be on or off: {fh}", g.id)));
    }
    g.cheats()?;

    let utp_s = g.get_or("ue_texture_pool", "0");
    if utp_s.is_empty() || !utp_s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(err(format!(
            "{}: ue_texture_pool must be megabytes (0 = the game's own pool): {utp_s}",
            g.id
        )));
    }
    let utp: u64 = utp_s.parse().unwrap_or(0);

    let ufc = g.get_or("ue_fps_cvar", "t.MaxFPS");
    let ufc_ok = !ufc.is_empty()
        && ufc.len() <= 31
        && ufc.as_bytes()[0].is_ascii_alphabetic()
        && ufc
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.');
    if !ufc_ok {
        return Err(err(format!(
            "{}: ue_fps_cvar must be a console variable name: {ufc}",
            g.id
        )));
    }

    let check_on_off = |key: &str, default: &str| -> Result<String> {
        let v = g.get_or(key, default);
        if !matches!(v.as_str(), "on" | "off") {
            return Err(err(format!("{}: {key} must be on or off: {v}", g.id)));
        }
        Ok(v)
    };

    let ps = check_on_off("present_snap", "off")?;
    let p4 = check_on_off("pso_mtl4", "off")?;
    let pg = g.words("pso_gpu", Some(""))?;
    let pg_re = Regex::new(r"^(applegpu_)?[A-Za-z0-9]+$").ok();
    if !pg.is_empty()
        && (pg.len() > 4
            || pg
                .iter()
                .any(|w| w == "none" || !pg_re.as_ref().is_some_and(|re| re.is_match(w))))
    {
        return Err(err(format!(
            "{}: pso_gpu takes 1-4 whitespace-separated GPU architectures such as 'g18p applegpu_g19p' (each an optional applegpu_ prefix then an alphanumeric token; there is no none: omit the key for g18p with pso_mtl4 on, or no archive with pso_mtl4 off): {pg:?}",
            g.id
        )));
    }

    let et = check_on_off("enc_thread", "off")?;
    let cp = check_on_off("core_preempt", "off")?;
    let qm = check_on_off("qos_map", "off")?;
    let qe = g.get_or("qos_edges", "44,59");
    let (qe1, qe2) = match qe.split_once(',') {
        Some((a, b))
            if !a.is_empty()
                && !b.is_empty()
                && a.bytes().all(|c| c.is_ascii_digit())
                && b.bytes().all(|c| c.is_ascii_digit()) =>
        {
            let v1 = a.parse::<u32>().unwrap_or(99);
            let v2 = b.parse::<u32>().unwrap_or(99);
            if v1 <= v2 && v2 <= 63 {
                (v1, v2)
            } else {
                return Err(err(format!(
                    "{}: qos_edges must be e1,e2 with 0 <= e1 <= e2 <= 63: {qe}",
                    g.id
                )));
            }
        }
        _ => {
            return Err(err(format!(
                "{}: qos_edges must be e1,e2 with 0 <= e1 <= e2 <= 63: {qe}",
                g.id
            )));
        }
    };

    let aba = check_on_off("alloc_big_align", "off")?;
    let sf = g.get_or("shared_font", "bfttf");
    if !matches!(sf.as_str(), "bfttf" | "ttf") {
        return Err(err(format!(
            "{}: shared_font must be bfttf or ttf: {sf}",
            g.id
        )));
    }

    for rc in g.values("romfs_check") {
        let line_ok = rc.len() == 3
            && ((rc[1].bytes().all(|b| b.is_ascii_digit())
                && rc[1].parse::<u64>().is_ok_and(|n| n >= 1))
                || rc[1].strip_prefix("key:").is_some_and(|k| {
                    !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                }));
        let joined = rc.join("");
        if rc.len() != 3
            || rc[0].is_empty()
            || rc[0].starts_with('/')
            || rc[0].split('/').any(|s| s == "..")
            || !line_ok
            || rc[2].trim().is_empty()
            || joined.contains('|')
            || joined.contains(';')
        {
            return Err(err(format!(
                "{}: romfs_check takes <path in the RomFS> <line, from 1, or key:<name> of a MessagePack map> <expected text (no | or ;), or main for the version's main build ID>: {rc:?}",
                g.id
            )));
        }
    }

    g.scene_args().map_err(|e| err(format!("{}: {e}", g.id)))?;

    let aw = g.get_or("android_window", "");
    if !aw.is_empty() && !matches!(aw.as_str(), "1920x1080" | "original" | "1280x720") {
        return Err(err(format!(
            "{}: android_window must be 1920x1080, original or 1280x720: {aw}",
            g.id
        )));
    }

    let pl_s = g.get_or("pad_layout", "simple");
    let pl = match pl_s.as_str() {
        "simple" => 0usize,
        "full" => 1,
        "touch" => 2,
        _ => {
            return Err(err(format!(
                "{}: pad_layout must be simple, full or touch: {pl_s}",
                g.id
            )));
        }
    };

    let sks = g.get_or("shader_key_skip", "");
    let (sko, skl) = if sks.is_empty() {
        (0u64, 0u64)
    } else {
        let parsed = sks.split_once('+').and_then(|(a, b)| {
            let ok_tok = |t: &str| {
                is_hex_prefixed(t) || (!t.is_empty() && t.bytes().all(|c| c.is_ascii_digit()))
            };
            if !ok_tok(a) || !ok_tok(b) {
                return None;
            }
            Some((parse_int_auto(a)?, parse_int_auto(b)?))
        });
        let Some((o, l)) = parsed else {
            return Err(err(format!(
                "{}: shader_key_skip takes <offset>+<length> within the first 0x880 bytes of the control section, past its header (+0x30) and clear of +0x700..+0x75f: {sks}",
                g.id
            )));
        };
        if o < 0x30 || l == 0 || o + l > 0x880 || (o < 0x760 && o + l > 0x700) {
            return Err(err(format!(
                "{}: shader_key_skip takes <offset>+<length> within the first 0x880 bytes of the control section, past its header (+0x30) and clear of +0x700..+0x75f: {sks}",
                g.id
            )));
        }
        (o, l)
    };

    let rcd = check_on_off("render_cond", "off")?;
    let tfu = check_on_off("tex_flush_upload", "off")?;
    let tdu = g.get_or("tex_dirty_upload", "off");
    if !matches!(tdu.as_str(), "on" | "off") || (tdu == "on" && tfu != "on") {
        return Err(err(format!(
            "{}: tex_dirty_upload must be on or off, and needs tex_flush_upload on: {tdu}",
            g.id
        )));
    }
    let tds = check_on_off("tex_dyn_slots", "off")?;
    let tsf = check_on_off("tex_soft", "off")?;
    let rss = check_on_off("ram_saver_soft", "on")?;
    let evw = check_on_off("event_wait", "on")?;
    let arn = check_on_off("audren_noblock", "off")?;
    let oqs = check_on_off("occlusion_split_pass", "off")?;

    let av1 = g.get_or("av1_decoder", "hardware");
    if !matches!(av1.as_str(), "hardware" | "dav1d") {
        return Err(err(format!(
            "{}: av1_decoder must be hardware or dav1d: {av1}",
            g.id
        )));
    }

    let parse_mb_range = |key: &str, lo: u64, hi: u64| -> Result<u64> {
        let s = g.get_or(key, "0");
        let v = if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse::<u64>().ok()
        } else {
            None
        };
        match v {
            Some(0) => Ok(0),
            Some(n) if (lo..=hi).contains(&n) => Ok(n),
            _ => Err(err(format!(
                "{}: {key} must be 0 (not set) or {lo} to {hi} MiB: {s}",
                g.id
            ))),
        }
    };
    let lpp = parse_mb_range("low_ram_place_part_mb", 16, 65536)?;
    let lpg = parse_mb_range("low_ram_place_granule_mb", 16, 65536)?;
    let lic = parse_mb_range("low_ram_img_cache_max_mb", 512, 65536)?;
    let app_pool_val = g.get_u64("app_pool")?;
    let lap_s = g.get_or("low_ram_app_pool_mb", "0");
    let lap = match if !lap_s.is_empty() && lap_s.bytes().all(|b| b.is_ascii_digit()) {
        lap_s.parse::<u64>().ok()
    } else {
        None
    } {
        Some(0) => 0,
        Some(n) if n >= 1024 && n < (app_pool_val >> 20) => n,
        _ => {
            return Err(err(format!(
                "{}: low_ram_app_pool_mb must be 0 (not set) or 1024 MiB to below the profile's app_pool ({} MiB): {lap_s}",
                g.id,
                app_pool_val >> 20
            )));
        }
    };

    let vcr = check_on_off("vconv_range", "off")?;
    let mml = check_on_off("mem_map_limit", "on")?;
    let m39 = check_on_off("mem_39bit", "off")?;

    let sp = g.words("snowdrop_pools", Some(""))?;
    let sp_mb: [u64; 3] = if sp.is_empty() {
        [2048, 512, 1280]
    } else {
        let parsed: Option<Vec<u64>> = sp.iter().map(|x| parse_int_auto(x)).collect();
        match parsed {
            Some(v) if v.len() == 3 && v.iter().all(|&x| x > 0) && v.iter().sum::<u64>() < 4096 => {
                [v[0], v[1], v[2]]
            }
            _ => {
                return Err(err(format!(
                    "{}: snowdrop_pools takes the large, 512 KB and 64 KB ranges in MB, under 4 GB in all: {}",
                    g.id,
                    sp.join(" ")
                )));
            }
        }
    };

    let gts = g.get_or("gpu_timestamps", "submission");
    if !matches!(gts.as_str(), "submission" | "segment") {
        return Err(err(format!(
            "{}: gpu_timestamps must be submission or segment: {gts}",
            g.id
        )));
    }

    let rsub = g
        .get_or("romfs_substitute", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if rsub.split_whitespace().any(|w| {
        w.matches('=').count() != 1
            || w.starts_with('=')
            || w.starts_with('/')
            || w.ends_with('=')
            || w.contains("=/")
    }) {
        return Err(err(format!(
            "{}: romfs_substitute takes <path>=<substitute path> pairs, RomFS paths without a leading /: {rsub}",
            g.id
        )));
    }

    let dbr = g.get_or("draw_barriers", "full");
    if !matches!(dbr.as_str(), "full" | "game") {
        return Err(err(format!(
            "{}: draw_barriers must be full or game: {dbr}",
            g.id
        )));
    }

    let om = g.get_or("op_mode", "console");
    if !matches!(om.as_str(), "console" | "handheld") {
        return Err(err(format!(
            "{}: op_mode must be console or handheld: {om}",
            g.id
        )));
    }
    if pl_s == "touch" && om != "handheld" {
        return Err(err(format!(
            "{}: pad_layout touch needs op_mode handheld (the touch screen reaches the game only in handheld mode)",
            g.id
        )));
    }

    let langs = g.words("languages", Some(""))?;
    let bad_langs: Vec<&str> = langs
        .iter()
        .map(String::as_str)
        .filter(|c| !LANGUAGE_CODES.contains(c))
        .collect();
    if !bad_langs.is_empty() {
        return Err(err(format!(
            "{}: languages: not a console language code: {} (the codes: {})",
            g.id,
            bad_langs.join(" "),
            LANGUAGE_CODES.join(" ")
        )));
    }

    let pm = g.get_or("perf_mode", "follow");
    if !matches!(pm.as_str(), "follow" | "boost") {
        return Err(err(format!(
            "{}: perf_mode must be follow or boost: {pm}",
            g.id
        )));
    }

    let dmo = g.get_or("depth_mode", "gl");
    if !matches!(dmo.as_str(), "gl" | "zero") {
        return Err(err(format!(
            "{}: depth_mode must be gl or zero: {dmo}",
            g.id
        )));
    }

    let mut wfn = Vec::new();
    if !g.get_or("window_fn", "").is_empty() {
        for r in g.values("window_fn") {
            let wh = r.get(3).and_then(|s| parse_wxh(s));
            if r.len() != 4
                || !is_lower_hex(&r[0], 32)
                || !is_hex_prefixed(&r[1])
                || !is_hex_prefixed(&r[2])
                || wh.is_none()
            {
                return Err(err(format!(
                    "{}: window_fn takes <main build ID (32 hex)> <width function offset> <height function offset> <the game's own WxH>: {r:?}",
                    g.id
                )));
            }
            let (w, h) = wh.unwrap_or((0, 0));
            if !(0 < w && w < 65536 && 0 < h && h < 65536) {
                return Err(err(format!(
                    "{}: window_fn size must be 1..65535 each: {}",
                    g.id, r[3]
                )));
            }
            wfn.push(format!(
                "{{{}, {}, {}, {w}, {h}}}",
                c_quote(&r[0]),
                r[1],
                r[2]
            ));
        }
    }

    let mut shp = Vec::new();
    if !g.get_or("shape_table", "").is_empty() {
        for r in g.values("shape_table") {
            if r.len() != 9
                || !is_lower_hex(&r[0], 32)
                || r[1].is_empty()
                || !r[1].chars().all(char::is_alphanumeric)
                || !r[2..].iter().all(|x| is_hex_prefixed(x))
            {
                return Err(err(format!(
                    "{}: shape_table takes <main build ID (32 hex)> <variant> and seven word offsets (cam squeeze shift nshift fade top stretch): {r:?}",
                    g.id
                )));
            }
            shp.push(format!(
                "{{{}, {}, {{{}}}}}",
                c_quote(&r[0]),
                c_quote(&r[1]),
                r[2..].join(", ")
            ));
        }
    }

    if !g.get_or("fps_decouple", "").is_empty() {
        let dec = g.values("fps_decouple");
        for r in &dec {
            if r.len() != 1 || !matches!(r[0].as_str(), "sead" | "skip") {
                return Err(err(format!(
                    "{}: fps_decouple takes sead (the rewriter finds the controller; a build's own place is an OBS row of the profile's patches.py) or skip (the game's own draw flag, at OBS rows of its patches.py): {r:?}",
                    g.id
                )));
            }
        }
        if dec.len() > 1 {
            return Err(err(format!(
                "{}: one fps_decouple row (sead or skip): {dec:?}",
                g.id
            )));
        }
    }

    let mut fst = Vec::new();
    if !g.get_or("fps_steps", "").is_empty() {
        for r in g.values("fps_steps") {
            let offs: Vec<&str> = if r.len() == 5 && r[2] != "-" {
                r[2].split(',').collect()
            } else {
                Vec::new()
            };
            if r.len() != 5
                || !is_lower_hex(&r[0], 32)
                || !is_hex_prefixed(&r[1])
                || !is_hex_prefixed(&r[3])
                || !is_hex_prefixed(&r[4])
                || !offs.iter().all(|x| is_hex_prefixed(x))
                || offs.len() > 3
            {
                return Err(err(format!(
                    "{}: fps_steps takes <main build ID (32 hex)> <global offset> <member offsets, comma-separated (at most 3), or -> <mode field> <step count field>: {r:?}",
                    g.id
                )));
            }
            let offs_c = if offs.is_empty() {
                "0".to_owned()
            } else {
                offs.join(", ")
            };
            fst.push(format!(
                "{{{}, {}, {}, {}, {}, {{{offs_c}}}}}",
                c_quote(&r[0]),
                r[1],
                r[3],
                r[4],
                offs.len()
            ));
        }
    }

    let mut fhd = Vec::new();
    if !g.get_or("fps_half_draw", "").is_empty() {
        for r in g.values("fps_half_draw") {
            let mask_ok = r.get(3).is_some_and(|m| {
                m.strip_prefix("0x").is_some_and(|h| {
                    (1..=2).contains(&h.len())
                        && h.bytes().all(|b| b.is_ascii_hexdigit())
                        && u8::from_str_radix(h, 16).is_ok_and(|v| v.count_ones() == 1)
                })
            });
            if r.len() != 4
                || r[0].is_empty()
                || !r[0]
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
                || !is_lower_hex(&r[1], 32)
                || !is_hex_prefixed(&r[2])
                || !mask_ok
            {
                return Err(err(format!(
                    "{}: fps_half_draw takes <module name> <build ID (32 hex)> <byte offset> <bit mask (one bit of the byte)>: {r:?}",
                    g.id
                )));
            }
            fhd.push(format!(
                "{{{}, {}, {}, {}}}",
                c_quote(&r[0]),
                c_quote(&r[1]),
                r[2],
                r[3]
            ));
        }
    }

    let mut drs = Vec::new();
    if !g.get_or("drs_ctl", "").is_empty() {
        for r in g.values("drs_ctl") {
            if r.len() != 5
                || !is_lower_hex(&r[0], 32)
                || !r[1..].iter().all(|x| is_hex_prefixed(x))
            {
                return Err(err(format!(
                    "{}: drs_ctl takes <main build ID (32 hex)> <parameter object probe> <pick> <budget load> <preset flag> (offsets): {r:?}",
                    g.id
                )));
            }
            drs.push(format!("{{{}, {}}}", c_quote(&r[0]), r[1..].join(", ")));
        }
    }

    if !g.get_or("graphics_scale", "").is_empty() {
        let mut seen = BTreeSet::new();
        for r in g.values("graphics_scale") {
            let choice_ok = r
                .first()
                .is_some_and(|c| c == "original" || parse_wxh(c).is_some());
            if r.len() != 3
                || !choice_ok
                || !matches!(r[1].as_str(), "0" | "1" | "2")
                || !matches!(r[2].as_str(), "console" | "handheld")
                || !seen.insert(r[0].clone())
            {
                return Err(err(format!(
                    "{}: graphics_scale takes <WxH | original> <scale 0|1|2> <console | handheld>, one row per choice: {r:?}",
                    g.id
                )));
            }
        }
        if !wfn.is_empty() {
            return Err(err(format!(
                "{}: graphics_scale and window_fn are two levers for one setting: keep one",
                g.id
            )));
        }
    }

    let mut rlv = Vec::new();
    if !g.get_or("res_levels", "").is_empty() {
        for r in g.values("res_levels") {
            let list_ok = |x: &str| {
                x.split_once(':').is_some_and(|(o, l)| {
                    is_hex_prefixed(o)
                        && (1..=2).contains(&l.len())
                        && l.bytes().all(|b| b.is_ascii_digit())
                })
            };
            if r.len() < 4
                || r.len() > 15
                || !is_lower_hex(&r[0], 32)
                || !is_hex_prefixed(&r[1])
                || !(1..=3).contains(&r[2].len())
                || !r[2].bytes().all(|b| b.is_ascii_digit())
                || !r[3..].iter().all(|x| list_ok(x))
            {
                return Err(err(format!(
                    "{}: res_levels takes <main build ID (32 hex)> <size table offset> <levels> <list offset>:<length> (1 to 12 lists): {r:?}",
                    g.id
                )));
            }
            let n: u32 = r[2].parse().unwrap_or(0);
            if !(2..=255).contains(&n) {
                return Err(err(format!(
                    "{}: res_levels: the size table must have 2..255 levels: {}",
                    g.id, r[2]
                )));
            }
            let mut ls: Vec<(String, u32)> = r[3..]
                .iter()
                .filter_map(|x| {
                    let (o, l) = x.split_once(':')?;
                    Some((o.to_owned(), l.parse::<u32>().ok()?))
                })
                .collect();
            if ls.iter().any(|(_, ln)| !(1..=32).contains(ln)) {
                return Err(err(format!(
                    "{}: res_levels: each list is 1..32 bytes: {r:?}",
                    g.id
                )));
            }
            while ls.len() < 12 {
                ls.push(("0".to_owned(), 0));
            }
            let ls_c = ls
                .iter()
                .map(|(o, ln)| format!("{{{o}, {ln}}}"))
                .collect::<Vec<_>>()
                .join(", ");
            rlv.push(format!(
                "{{{}, {}, {n}, {}, {{{ls_c}}}}}",
                c_quote(&r[0]),
                r[1],
                r.len() - 3
            ));
        }
        if !g.get_or("graphics_scale", "").is_empty() {
            return Err(err(format!(
                "{}: graphics_scale and res_levels are two levers for one setting: keep one",
                g.id
            )));
        }
    }

    let mut rcf = Vec::new();
    let mut rq = [0u32; 4];
    if !g.get_or("render_cfg", "").is_empty() {
        for r in g.values("render_cfg") {
            let mut kv = BTreeMap::<&str, &str>::new();
            for item in r.iter().skip(7) {
                if let Some((k, v)) = item.split_once('=') {
                    kv.insert(k, v);
                }
            }
            let keys: Vec<&str> = kv.keys().copied().collect();
            let orig_sz = kv.get("original").and_then(|s| parse_wxh(s));
            let max_sz = kv.get("max_render").and_then(|s| parse_wxh(s));
            let min_ok = kv
                .get("min")
                .is_some_and(|m| matches!(*m, "480" | "540" | "720" | "1080" | "1440"));
            let base_ok = r.len() == 10
                && is_lower_hex(&r[0], 32)
                && is_hex_prefixed(&r[1])
                && is_hex_prefixed(&r[4])
                && is_hex_prefixed(&r[5])
                && !r[2].is_empty()
                && r[2].bytes().all(|b| b.is_ascii_digit())
                && !r[3].is_empty()
                && r[3].bytes().all(|b| b.is_ascii_digit())
                && keys == ["max_render", "min", "original"]
                && orig_sz.is_some()
                && max_sz.is_some()
                && min_ok;
            let ents: Option<Vec<(u32, u32, u32, u32)>> = if base_ok {
                r[6].split(',')
                    .map(|e| {
                        let (a, b) = e.split_once('/')?;
                        let (ow, oh) = parse_wxh(a)?;
                        let (rw, rh) = parse_wxh(b)?;
                        Some((ow, oh, rw, rh))
                    })
                    .collect()
            } else {
                None
            };
            let slots = r.get(2).and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
            let stride = r.get(3).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let f4 = r.get(4).and_then(|s| parse_int_auto(s)).unwrap_or(0);
            let f5 = r.get(5).and_then(|s| parse_int_auto(s)).unwrap_or(0);
            let valid = base_ok
                && (1..=8).contains(&slots)
                && stride >= 8
                && stride.is_multiple_of(8)
                && f4.abs_diff(f5) >= 8
                && ents.as_ref().is_some_and(|v| {
                    v.len() == slots
                        && v.iter()
                            .all(|&(a, b, c, d)| a > 0 && b > 0 && c > 0 && d > 0)
                })
                && orig_sz.is_some_and(|(w, h)| w > 0 && h > 0)
                && max_sz.is_some_and(|(w, h)| w > 0 && h > 0);
            if !valid {
                return Err(err(format!(
                    "{}: render_cfg takes <main build ID (32 hex)> <slot table offset> <slots 1-8> <slot stride (a multiple of 8)> <output field> <render field (8 bytes apart at least)> <OWxOH/RWxRH per slot, comma-separated> original=<WxH> max_render=<WxH> min=<480|540|720|1080|1440>: {r:?}",
                    g.id
                )));
            }
            let (ow, oh) = orig_sz.unwrap_or((0, 0));
            let (mw, mh) = max_sz.unwrap_or((0, 0));
            let rows_c = ents
                .unwrap_or_default()
                .into_iter()
                .map(|(a, b, c, d)| format!("{{{a}, {b}, {c}, {d}}}"))
                .collect::<Vec<_>>()
                .join(", ");
            let min_s = kv.get("min").copied().unwrap_or("0");
            rcf.push(format!(
                "{{{}, {}, {}, {}, {}, {}, {{{rows_c}}}, {ow}, {oh}, {mw}, {mh}, {min_s}}}",
                c_quote(&r[0]),
                r[1],
                r[2],
                r[3],
                r[4],
                r[5]
            ));
        }
        for k in ["graphics_scale", "window_fn", "res_levels"] {
            if !g.get_or(k, "").is_empty() {
                return Err(err(format!(
                    "{}: render_cfg and {k} are two levers for one setting: keep one",
                    g.id
                )));
            }
        }
        let qr = g.values("render_quality");
        let parsed_qr = if qr.len() == 1 {
            let joined = qr[0].join(" ");
            let toks: Vec<&str> = joined.split_whitespace().collect();
            let mut words = BTreeMap::<&str, &str>::new();
            for w in &toks {
                if let Some((k, v)) = w.split_once('=') {
                    words.insert(k, v);
                }
            }
            let parse_q = |s: &str| -> Option<(u32, u32)> {
                let (mode, lvl) = s.split_once(':')?;
                let boost = match mode {
                    "boost" => 1u32,
                    "normal" => 0u32,
                    _ => return None,
                };
                if lvl.len() == 1 && matches!(lvl.as_bytes()[0], b'0'..=b'3') {
                    Some((boost, u32::from(lvl.as_bytes()[0] - b'0')))
                } else {
                    None
                }
            };
            let keys: Vec<&str> = words.keys().copied().collect();
            if toks.len() == 2 && keys == ["performance", "quality"] {
                if let (Some((qb, ql)), Some((pb, plv))) = (
                    words.get("quality").and_then(|s| parse_q(s)),
                    words.get("performance").and_then(|s| parse_q(s)),
                ) {
                    Some([qb, ql, pb, plv])
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        match parsed_qr {
            Some(vals) => rq = vals,
            None => {
                return Err(err(format!(
                    "{}: render_cfg needs one render_quality row: quality=<boost|normal>:<level 0-3> performance=<boost|normal>:<level 0-3>: {qr:?}",
                    g.id
                )));
            }
        }
    } else if !g.get_or("render_quality", "").is_empty() {
        return Err(err(format!(
            "{}: render_quality needs a render_cfg row",
            g.id
        )));
    }

    let mut rtp = Vec::new();
    if !g.get_or("rt_pool", "").is_empty() {
        for r in g.values("rt_pool") {
            let mut tiers_parsed = Vec::<(u64, u32, u32)>::new();
            let mut outh_list = Vec::<u32>::new();
            let mut seen_outh = false;
            let mut order_ok = true;
            for item in r.iter().skip(5) {
                if let Some(rest) = item.strip_prefix("out_h=") {
                    seen_outh = true;
                    if !rest.is_empty()
                        && rest.bytes().all(|b| b.is_ascii_digit())
                        && rest.parse::<u32>().is_ok_and(|v| v > 0 && v <= 4320)
                    {
                        outh_list.push(rest.parse().unwrap_or(0));
                    } else {
                        order_ok = false;
                    }
                } else {
                    if seen_outh {
                        order_ok = false;
                    }
                    let parsed = item.split_once('=').and_then(|(mb_s, wh_s)| {
                        if !(1..=4).contains(&mb_s.len())
                            || !mb_s.bytes().all(|b| b.is_ascii_digit())
                        {
                            return None;
                        }
                        let mb = mb_s.parse::<u64>().ok()?;
                        let (w, h) = parse_wxh(wh_s)?;
                        Some((mb, w, h))
                    });
                    match parsed {
                        Some(t) => tiers_parsed.push(t),
                        None => order_ok = false,
                    }
                }
            }

            let mut ok = order_ok
                && r.len() >= 6
                && is_lower_hex(&r[0], 32)
                && mods.contains(&r[1])
                && is_hex_prefixed(&r[2])
                && is_lower_hex(&r[3], 8)
                && !r[4].is_empty()
                && r[4].bytes().all(|b| b.is_ascii_digit())
                && (1..=4).contains(&tiers_parsed.len())
                && outh_list.len() <= 1;

            let base_mb = r.get(4).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            if ok {
                let w = u32::from_str_radix(&r[3], 16).unwrap_or(0);
                let off = parse_int_auto(&r[2]).unwrap_or(1);
                let mbs: Vec<u64> = tiers_parsed.iter().map(|t| t.0).collect();
                let ws: Vec<u32> = tiers_parsed.iter().map(|t| t.1).collect();
                let hs: Vec<u32> = tiers_parsed.iter().map(|t| t.2).collect();
                ok = (w & 0xFFE0_0000) == 0x52A0_0000
                    && u64::from((w >> 5) & 0xFFFF) == (base_mb << 4)
                    && base_mb >= 16
                    && base_mb < mbs[0]
                    && mbs.windows(2).all(|p| p[0] < p[1])
                    && *mbs.last().unwrap_or(&9999) <= 4095
                    && off.is_multiple_of(4)
                    && ws.iter().all(|&x| x > 0)
                    && hs.iter().all(|&x| x > 0)
                    && ws.windows(2).all(|p| p[0] <= p[1])
                    && hs.windows(2).all(|p| p[0] <= p[1]);
            }
            if !ok {
                return Err(err(format!(
                    "{}: rt_pool takes <build ID (32 hex)> <module> <word offset (a multiple of 4)> <the word there (8 hex): movz w, #<the game's own MiB << 4>, lsl #16> <the game's own MiB> <MiB>=<max_render WxH> (1 to 4, the MiB ascending up to 4095, the sizes not shrinking) [out_h=<lines>]: {r:?}",
                    g.id
                )));
            }
            let matching_rc: Vec<&[String]> = g
                .values("render_cfg")
                .into_iter()
                .filter(|x| x.first().map(String::as_str) == Some(r[0].as_str()))
                .collect();
            if r[1] != "main" || matching_rc.len() != 1 {
                return Err(err(format!(
                    "{}: rt_pool needs a render_cfg row of the same main build (the setting that picks the size, the max_render it raises): {r:?}",
                    g.id
                )));
            }
            let cm = matching_rc[0]
                .iter()
                .skip(7)
                .find_map(|x| x.strip_prefix("max_render="))
                .and_then(parse_wxh)
                .unwrap_or((0, 0));
            if tiers_parsed[0].1 < cm.0 || tiers_parsed[0].2 < cm.1 {
                return Err(err(format!(
                    "{}: rt_pool max_render must be at least render_cfg's {}x{}: {r:?}",
                    g.id, cm.0, cm.1
                )));
            }
            if lpp == 0 && lpg == 0 && lic == 0 && lap == 0 {
                return Err(err(format!(
                    "{}: rt_pool needs a low-RAM key (low_ram_place_part_mb, low_ram_place_granule_mb, low_ram_img_cache_max_mb or low_ram_app_pool_mb), the device gate: a device of 12 GB or less gets a larger pool only when the starting setting needs it, a larger device at least the first larger size",
                    g.id
                )));
            }
            let prefix = format!("{{{}, {},", c_quote(&r[0]), c_quote(&r[1]));
            if rtp.iter().any(|x: &String| x.starts_with(&prefix)) {
                return Err(err(format!(
                    "{}: rt_pool: one row per build and module: {r:?}",
                    g.id
                )));
            }
            let mbs_c = tiers_parsed
                .iter()
                .map(|t| t.0.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let ws_c = tiers_parsed
                .iter()
                .map(|t| t.1.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let hs_c = tiers_parsed
                .iter()
                .map(|t| t.2.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let outh = outh_list.first().copied().unwrap_or(0);
            rtp.push(format!(
                "{{{}, {}, {}, 0x{}u, {base_mb}, {}, {{{mbs_c}}}, {{{ws_c}}}, {{{hs_c}}}, {outh}}}",
                c_quote(&r[0]),
                c_quote(&r[1]),
                r[2],
                r[3],
                tiers_parsed.len()
            ));
        }
    }

    let mut mpc = Vec::new();
    for r in g.values("mesh_prepass_cut") {
        if !(2..=3).contains(&r.len())
            || !is_lower_hex(&r[0], 16)
            || !is_lower_hex(&r[1], 16)
            || r[0] == r[1]
        {
            return Err(err(format!(
                "{}: mesh_prepass_cut takes <prepass mesh shader key> <colour pass mesh shader key> [<map>], two different keys of 16 lowercase hex digits: {r:?}",
                g.id
            )));
        }
        let mut mask = u64::MAX;
        let mut has = 0u32;
        if r.len() == 3 {
            has = 1;
            if r[2] != "-" {
                for it in r[2].split(',') {
                    let pair = it.split_once(':').and_then(|(a, b)| {
                        if a.is_empty()
                            || b.is_empty()
                            || !a.bytes().all(|c| c.is_ascii_digit())
                            || !b.bytes().all(|c| c.is_ascii_digit())
                        {
                            return None;
                        }
                        let x = a.parse::<u32>().ok()?;
                        let y = b.parse::<u32>().ok()?;
                        if x <= 14 && y <= 14 {
                            Some((x, y))
                        } else {
                            None
                        }
                    });
                    let Some((a, b)) = pair else {
                        return Err(err(format!(
                            "{}: mesh_prepass_cut: a map is <prepass location>:<colour location>,... (0-14, each location once on either side) or -: {r:?}",
                            g.id
                        )));
                    };
                    let existing = (mask >> (4 * a)) & 15;
                    let dup_dst = (0..15).any(|k| ((mask >> (4 * k)) & 15) == u64::from(b));
                    if existing != 15 || dup_dst {
                        return Err(err(format!(
                            "{}: mesh_prepass_cut: a map is <prepass location>:<colour location>,... (0-14, each location once on either side) or -: {r:?}",
                            g.id
                        )));
                    }
                    mask = (mask & !(15u64 << (4 * a))) | (u64::from(b) << (4 * a));
                }
            }
        }
        mpc.push(format!(
            "{{0x{}ull, 0x{}ull, 0x{mask:016x}ull, {has}}}",
            r[0], r[1]
        ));
    }
    if mpc.len() > 64 {
        return Err(err(format!("{}: mesh_prepass_cut: at most 64 pairs", g.id)));
    }

    let mut vegetation = Vec::new();
    for row in g.values("mesh_vegetation_cut") {
        if row.len() != 2
            || !is_lower_hex(&row[0], 16)
            || !is_lower_hex(&row[1], 16)
            || row[0] == row[1]
        {
            return Err(err(format!(
                "{}: mesh_vegetation_cut takes two different mesh shader keys: {row:?}",
                g.id
            )));
        }
        vegetation.push(row[0].clone());
        vegetation.push(row[1].clone());
    }
    let veg_unique: BTreeSet<&String> = vegetation.iter().collect();
    if vegetation.len() > 128 || vegetation.len() != veg_unique.len() {
        return Err(err(format!(
            "{}: mesh_vegetation_cut: at most 64 pairs, with unique keys",
            g.id
        )));
    }

    let ident_ok = |s: &str| {
        !s.is_empty()
            && (s.as_bytes()[0].is_ascii_alphabetic() || s.as_bytes()[0] == b'_')
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    };
    for r in g.values("option") {
        if r.len() < 3 || !ident_ok(&r[0]) || r[1].trim().is_empty() || r[2].trim().is_empty() {
            return Err(err(format!(
                "{}: option takes <ENV name> <label> <one-line description> [restart|live|settings] [implies=<ENV>] [needs=<marker>]: {r:?}",
                g.id
            )));
        }
        for col in &r[3..] {
            for tok in col.split_whitespace() {
                if matches!(tok, "restart" | "live" | "settings") {
                    continue;
                } else if let Some(imp) = tok.strip_prefix("implies=") {
                    if !ident_ok(imp) {
                        return Err(err(format!(
                            "{}: option implies takes an environment variable name: {tok}",
                            g.id
                        )));
                    }
                } else if let Some(mk) = tok.strip_prefix("needs=") {
                    if mk.is_empty() || !mk.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        return Err(err(format!(
                            "{}: option needs takes a fixup marker: {tok}",
                            g.id
                        )));
                    }
                } else {
                    return Err(err(format!(
                        "{}: option unknown attribute (expected restart|live|settings, implies=<ENV>, needs=<marker>): {tok}",
                        g.id
                    )));
                }
            }
        }
    }

    let mut sol = Vec::new();
    for r in g.values("subgroup_one_lane") {
        if r.len() != 1 || !is_lower_hex(&r[0], 16) {
            return Err(err(format!(
                "{}: subgroup_one_lane takes one shader key of 16 lowercase hex digits: {r:?}",
                g.id
            )));
        }
        sol.push(format!("0x{}ull", r[0]));
    }
    if sol.len() > 16 {
        return Err(err(format!("{}: subgroup_one_lane: at most 16 keys", g.id)));
    }

    let mut skf = Vec::new();
    for r in g.values("skip_fs") {
        if r.len() != 1 || !is_lower_hex(&r[0], 16) {
            return Err(err(format!(
                "{}: skip_fs takes one shader key of 16 lowercase hex digits: {r:?}",
                g.id
            )));
        }
        skf.push(format!("0x{}ull", r[0]));
    }
    if skf.len() > 64 {
        return Err(err(format!("{}: skip_fs: at most 64 keys", g.id)));
    }

    let api = g.get_or("device_api", "55.15");
    let api_ok = api.split_once('.').is_some_and(|(a, b)| {
        !a.is_empty()
            && !b.is_empty()
            && a.bytes().all(|c| c.is_ascii_digit())
            && b.bytes().all(|c| c.is_ascii_digit())
    });
    if !api_ok {
        return Err(err(format!(
            "{}: device_api must be major.minor: {api}",
            g.id
        )));
    }

    let canon_repo =
        fs::canonicalize(repo_games_dir).unwrap_or_else(|_| repo_games_dir.to_path_buf());
    let src = if g.dir.parent() == Some(canon_repo.as_path()) {
        format!("dm/games/{}", g.id)
    } else {
        g.dir.display().to_string()
    };

    let program_id = u64::from_str_radix(
        g.get("program_id")?
            .trim_start_matches("0x")
            .trim_start_matches("0X"),
        16,
    )
    .map_err(|_| err(format!("{}: invalid program_id", g.id)))?;

    let mut lines = vec![
        format!("// Generated by dm/games/game.py from {src}/game.tsv; do not edit"),
        "#pragma once".to_owned(),
        format!("#define DM_GAME_ID {}", c_quote(&g.id)),
        format!("#define DM_GAME_NAME {}", c_quote(&g.get("name")?)),
        format!("#define DM_GAME_PROGRAM_ID 0x{program_id:016X}ull"),
        format!(
            "#define DM_GAME_MODULES {{{}}}",
            mods.iter()
                .map(|m| c_quote(m))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        format!("#define DM_GAME_NMOD {}", mods.len()),
        format!(
            "#define DM_GAME_ROMFS_MARKER {}",
            c_quote(&g.get("romfs_marker")?)
        ),
        format!(
            "#define DM_GAME_MEM_RESERVE {:#x}ull",
            g.get_u64("mem_reserve")?
        ),
        format!(
            "#define DM_GAME_MEM_ALIAS {:#x}ull",
            g.get_u64("mem_alias")?
        ),
        format!(
            "#define DM_GAME_MEM_STACK {:#x}ull",
            g.get_u64("mem_stack")?
        ),
        format!("#define DM_GAME_APP_POOL {app_pool_val:#x}ull"),
        format!(
            "#define DM_GAME_MEM_USED {:#x}ull",
            g.get_u64_or("mem_used", "0x4000000")?
        ),
        format!(
            "#define DM_GAME_SYS_RESOURCE {:#x}ull",
            g.get_u64_or("sys_resource", "0x2000000")?
        ),
        format!(
            "#define DM_GAME_ARGS {}",
            c_quote(&g.get_or("game_args", ""))
        ),
        format!("#define DM_GAME_ENV {}", c_quote(&g.get_or("game_env", ""))),
        format!(
            "#define DM_GAME_FASTBOOT_ENV {}",
            c_quote(&g.get_or("fastboot_env", ""))
        ),
        format!(
            "#define DM_GAME_DEVTOOLS {}",
            c_quote(&g.get_or("devtools", ""))
        ),
        format!("#define DM_GAME_MEM_MAP_LIMIT {}", u8::from(mml == "on")),
        format!("#define DM_GAME_MEM_39BIT {}", u8::from(m39 == "on")),
        format!(
            "#define DM_GAME_STDALLOC_CAP {:#x}ull",
            g.get_u64_or("stdalloc_cap", "0")?
        ),
        format!("#define DM_GAME_SNOWDROP_LARGE {:#x}ull", sp_mb[0] << 20),
        format!("#define DM_GAME_SNOWDROP_512K {:#x}ull", sp_mb[1] << 20),
        format!("#define DM_GAME_SNOWDROP_64K {:#x}ull", sp_mb[2] << 20),
        format!("#define DM_GAME_DISPLAY_VERSIONS {vers}"),
        format!(
            "#define DM_GAME_PRESENT_DISPLAY {}",
            u8::from(pi == "display")
        ),
        format!("#define DM_GAME_CORE_PREEMPT {}", u8::from(cp == "on")),
        format!("#define DM_GAME_QOS_MAP {}", u8::from(qm == "on")),
        format!("#define DM_GAME_QOS_E1 {qe1}"),
        format!("#define DM_GAME_QOS_E2 {qe2}"),
        format!("#define DM_GAME_ALLOC_BIG_ALIGN {}", u8::from(aba == "on")),
        format!("#define DM_GAME_FPS_TARGET {ft}"),
        format!("#define DM_GAME_FPS_HOLD {}", u8::from(fh == "on")),
        format!("#define DM_GAME_FPS_LIMIT {fl}"),
        format!("#define DM_GAME_UE_TEXTURE_POOL {utp}"),
        format!("#define DM_GAME_UE_FPS_CVAR {}", c_quote(&ufc)),
        format!("#define DM_GAME_PRESENT_SNAP {}", u8::from(ps == "on")),
        format!("#define DM_GAME_PSO_MTL4 {}", u8::from(p4 == "on")),
        format!("#define DM_GAME_ENC_THREAD {}", u8::from(et == "on")),
    ];

    if !g.get_or("shared_font", "").is_empty() {
        lines.push(format!(
            "#define DM_GAME_SHARED_FONT_TTF {}",
            u8::from(sf == "ttf")
        ));
    }

    let join_or = |v: &[String], empty: &str| -> String {
        if v.is_empty() {
            empty.to_owned()
        } else {
            v.join(", ")
        }
    };
    let veg_c = if vegetation.is_empty() {
        "0".to_owned()
    } else {
        vegetation
            .iter()
            .map(|k| format!("0x{k}ull"))
            .collect::<Vec<_>>()
            .join(", ")
    };

    lines.extend([
        format!("#define DM_GAME_PAD_LAYOUT {pl}"),
        format!("#define DM_GAME_OPMODE {}", u8::from(om == "console")),
        format!("#define DM_GAME_PERF_BOOST {}", u8::from(pm == "boost")),
        format!("#define DM_GAME_LANGUAGES {}", c_quote(&langs.join(" "))),
        format!("#define DM_GAME_TEX_FLUSH_UPLOAD {}", u8::from(tfu == "on")),
        format!("#define DM_GAME_SHADER_KEY_SKIP_OFF {sko:#x}"),
        format!("#define DM_GAME_SHADER_KEY_SKIP_LEN {skl:#x}"),
        format!("#define DM_GAME_RENDER_COND {}", u8::from(rcd == "on")),
        format!("#define DM_GAME_TEX_DIRTY_UPLOAD {}", u8::from(tdu == "on")),
        format!("#define DM_GAME_TEX_DYN_SLOTS {}", u8::from(tds == "on")),
        format!("#define DM_GAME_TEX_SOFT {}", u8::from(tsf == "on")),
        format!("#define DM_GAME_RAM_SAVER_SOFT {}", u8::from(rss == "on")),
        format!(
            "#define DM_GAME_OCCLUSION_SPLIT_PASS {}",
            u8::from(oqs == "on")
        ),
        format!("#define DM_GAME_EVENT_WAIT {}", u8::from(evw == "on")),
        format!("#define DM_GAME_AUDREN_NOBLOCK {}", u8::from(arn == "on")),
        format!(
            "#define DM_GAME_GPU_TS_SEGMENT {}",
            u8::from(gts == "segment")
        ),
        format!(
            "#define DM_GAME_DRAW_BARRIERS_GAME {}",
            u8::from(dbr == "game")
        ),
        format!("#define DM_GAME_VCONV_RANGE {}", u8::from(vcr == "on")),
        format!("#define DM_GAME_AV1_DAV1D {}", u8::from(av1 == "dav1d")),
        format!("#define DM_GAME_LOW_RAM_PLACE_PART_MB {lpp}"),
        format!("#define DM_GAME_LOW_RAM_PLACE_GRANULE_MB {lpg}"),
        format!("#define DM_GAME_LOW_RAM_IMG_CACHE_MAX_MB {lic}"),
        format!("#define DM_GAME_LOW_RAM_APP_POOL_MB {lap}"),
        format!("#define DM_GAME_ROMFS_SUBST {}", c_quote(&rsub)),
        format!(
            "#define DM_GAME_WINDOW_FN {{{}}}",
            join_or(&wfn, r#"{"", 0, 0, 0, 0}"#)
        ),
        format!("#define DM_GAME_NWINDOW_FN {}", wfn.len()),
        format!(
            "#define DM_GAME_SHAPE_TABLE {{{}}}",
            join_or(&shp, r#"{"", "", {0}}"#)
        ),
        format!("#define DM_GAME_NSHAPE_TABLE {}", shp.len()),
        format!(
            "#define DM_GAME_SUBGROUP_ONE_LANE {{{}}}",
            join_or(&sol, "0")
        ),
        format!("#define DM_GAME_NSUBGROUP_ONE_LANE {}", sol.len()),
        format!("#define DM_GAME_SKIP_FS {{{}}}", join_or(&skf, "0")),
        format!("#define DM_GAME_NSKIP_FS {}", skf.len()),
        format!("#define DM_GAME_MESH_VEGETATION_CUT {{{veg_c}}}"),
        format!("#define DM_GAME_NMESH_VEGETATION_CUT {}", vegetation.len()),
        format!(
            "#define DM_GAME_MESH_PREPASS_CUT {{{}}}",
            join_or(&mpc, "{0, 0, 0, 0}")
        ),
        format!("#define DM_GAME_NMESH_PREPASS_CUT {}", mpc.len()),
        format!(
            "#define DM_GAME_FPS_STEPS {{{}}}",
            join_or(&fst, r#"{"", 0, 0, 0, 0, {0}}"#)
        ),
        format!("#define DM_GAME_NFPS_STEPS {}", fst.len()),
        format!(
            "#define DM_GAME_FPS_HALF_DRAW {{{}}}",
            join_or(&fhd, r#"{"", "", 0, 0}"#)
        ),
        format!("#define DM_GAME_NFPS_HALF_DRAW {}", fhd.len()),
        format!(
            "#define DM_GAME_DRS_CTL {{{}}}",
            join_or(&drs, r#"{"", 0, 0, 0, 0}"#)
        ),
        format!("#define DM_GAME_NDRS_CTL {}", drs.len()),
        format!(
            "#define DM_GAME_RENDER_CFG {{{}}}",
            join_or(
                &rcf,
                r#"{"", 0, 0, 0, 0, 0, {{0, 0, 0, 0}}, 0, 0, 0, 0, 0}"#
            )
        ),
        format!("#define DM_GAME_NRENDER_CFG {}", rcf.len()),
        format!(
            "#define DM_GAME_RENDER_QUALITY {{{}, {}, {}, {}}}",
            rq[0], rq[1], rq[2], rq[3]
        ),
        format!(
            "#define DM_GAME_RENDER_DEFAULT_OUT {}",
            c_quote(if aw.is_empty() { "1920x1080" } else { &aw })
        ),
        format!(
            "#define DM_GAME_RT_POOL {{{}}}",
            join_or(&rtp, r#"{"", "", 0, 0, 0, 0, {0}, {0}, {0}, 0}"#)
        ),
        format!("#define DM_GAME_NRT_POOL {}", rtp.len()),
        format!(
            "#define DM_GAME_RES_LEVELS {{{}}}",
            join_or(&rlv, r#"{"", 0, 0, 0, {{0, 0}}}"#)
        ),
        format!("#define DM_GAME_NRES_LEVELS {}", rlv.len()),
    ]);

    if !g.get_or("device_api", "").is_empty() {
        if let Some((maj, min)) = api.split_once('.') {
            lines.push(format!("#define DM_GAME_NVN_API_MAJOR {maj}"));
            lines.push(format!("#define DM_GAME_NVN_API_MINOR {min}"));
        }
    }
    lines.push(String::new());
    let header_text = lines.join("\n");

    Ok(ProfileData {
        g,
        mods,
        vers,
        vers_list,
        pi,
        ft,
        fl,
        fh,
        utp,
        ufc,
        ps,
        p4,
        et,
        cp,
        qm,
        qe1,
        qe2,
        aba,
        sf,
        aw,
        pl,
        sko,
        skl,
        rcd,
        tfu,
        tdu,
        tds,
        tsf,
        rss,
        oqs,
        evw,
        arn,
        av1,
        lpp,
        lpg,
        lic,
        lap,
        vcr,
        mml,
        m39,
        sp_mb,
        gts,
        rsub,
        dbr,
        om,
        langs,
        pm,
        wfn,
        shp,
        sol,
        skf,
        vegetation,
        mpc,
        fst,
        fhd,
        drs,
        rcf,
        rq,
        rtp,
        rlv,
        api,
        header_text,
    })
}

/// Generate `game_profile.h` text (byte-identical to `dm/games/game.py header`).
pub fn header(g: &Game, repo_games_dir: &Path) -> Result<String> {
    Ok(build_profile_data(g, repo_games_dir)?.header_text)
}

/// Generate `vk_prewarm_seed.h` text (byte-identical to `dm/games/game.py seed`).
pub fn seed_header(g: &Game) -> Result<String> {
    let p = g.dir.join(SEED_FILE);
    let bytes = if p.is_file() {
        fs::read(&p).map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?
    } else {
        Vec::new()
    };
    let mut lines = vec![
        format!(
            "// Generated by dm/games/game.py seed from {}/{SEED_FILE} ({} bytes): the prewarm seed list (dm/gfx/vk_android/vka_pwlist.h). Do not edit",
            g.id,
            bytes.len()
        ),
        "#include <stddef.h>".to_owned(),
        format!(
            "static const unsigned char dm_vk_prewarm_seed[{}] __attribute__((aligned(8))) = {{",
            bytes.len().max(1)
        ),
    ];
    if bytes.is_empty() {
        lines.push("0".to_owned());
    } else {
        for chunk in bytes.chunks(32) {
            let mut row = String::with_capacity(chunk.len() * 4);
            for &b in chunk {
                use std::fmt::Write as _;
                let _ = write!(row, "{b},");
            }
            lines.push(row);
        }
    }
    lines.push("};".to_owned());
    lines.push(format!(
        "static const size_t dm_vk_prewarm_seed_len = {};",
        bytes.len()
    ));
    lines.push(String::new());
    Ok(lines.join("\n"))
}

/// Write `text` to `out` atomically only when the content differs.
pub fn write_if_changed(out: impl AsRef<Path>, text: &str) -> Result<()> {
    let out = out.as_ref();
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| PolarError::io(format!("creating {}", parent.display()), e))?;
        }
    }
    if out.is_file() && fs::read_to_string(out).ok().as_deref() == Some(text) {
        return Ok(());
    }
    let tmp = out.with_file_name(format!(
        "{}.tmp",
        out.file_name().and_then(|n| n.to_str()).unwrap_or("out")
    ));
    fs::write(&tmp, text).map_err(|e| PolarError::io(format!("writing {}", tmp.display()), e))?;
    fs::rename(&tmp, out).map_err(|e| PolarError::io(format!("renaming {}", out.display()), e))
}

/// Generate `game_profile.h`, `vk_prewarm_seed.h`, and `game_profiles_data.c` for a multi-game host bundle.
pub fn bundle(games: &[Game], out_dir: impl AsRef<Path>, repo_games_dir: &Path) -> Result<()> {
    let out = out_dir.as_ref();
    let datas: Vec<ProfileData<'_>> = games
        .iter()
        .map(|g| build_profile_data(g, repo_games_dir))
        .collect::<Result<Vec<_>>>()?;
    let ids = datas
        .iter()
        .map(|d| d.g.id.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let max_fps_steps = datas.iter().map(|d| d.fst.len()).max().unwrap_or(1).max(1);

    let hdr = format!(
        "// Generated by dm/games/game.py bundle ({} profiles: {ids}); do not edit\n\
#pragma once\n\
#define DM_SINGLE_HOST 1\n\
#include <stddef.h>\n\
#include <stdint.h>\n\
#include \"render_cfg.h\"\n\
#include \"rt_pool.h\"\n\
typedef struct {{ const char *build, *ver; }} dm_display_ver_t;\n\
typedef struct {{ const char *build; uint64_t wfn, hfn; unsigned w, h; }} dm_window_fn_t;\n\
typedef struct {{ const char *build, *variant; uint64_t off[7]; }} dm_shape_row_t;\n\
typedef struct {{ const char *build; uint64_t ptr_off; uint32_t mode, count; uint8_t nderef; uint16_t deref[3]; }} dm_fps_steps_row_t;\n\
typedef struct {{ const char *module, *build; uint64_t off; uint8_t mask; }} dm_fps_half_row_t;\n\
typedef struct {{ const char *build; uint64_t params, pick, budget, preset; }} dm_drs_ctl_t;\n\
typedef struct {{ const char *build; uint64_t table; unsigned n, nl; struct {{ uint64_t off; unsigned len; }} l[12]; }} dm_res_levels_row_t;\n\
typedef uint64_t dm_u64x4_t[4];\n\
typedef struct {{\n\
    const char *id, *name;\n\
    uint64_t program_id;\n\
    const char *const *modules; int nmod;\n\
    const char *romfs_marker;\n\
    uint64_t mem_reserve, mem_alias, mem_stack, app_pool, mem_used, sys_resource;\n\
    const char *args, *env, *fastboot_env, *devtools;\n\
    int mem_map_limit, mem_39bit;\n\
    uint64_t stdalloc_cap, snowdrop_large, snowdrop_512k, snowdrop_64k;\n\
    const dm_display_ver_t *display_versions; int ndisplay_versions;\n\
    int present_display, core_preempt, qos_map, qos_e1, qos_e2, alloc_big_align, fps_target, fps_hold, fps_limit;\n\
    int ue_texture_pool;\n\
    const char *ue_fps_cvar;\n\
    int present_snap, pso_mtl4, enc_thread, shared_font_ttf;\n\
    int pad_layout, opmode, perf_boost;\n\
    const char *languages;\n\
    int tex_flush_upload;\n\
    uint64_t shader_key_skip_off, shader_key_skip_len;\n\
    int render_cond, tex_dirty_upload, tex_dyn_slots, tex_soft, ram_saver_soft, occlusion_split_pass, event_wait, audren_noblock;\n\
    int gpu_ts_segment, draw_barriers_game, vconv_range, av1_dav1d;\n\
    int low_ram_place_part_mb, low_ram_place_granule_mb, low_ram_img_cache_max_mb, low_ram_app_pool_mb;\n\
    const char *romfs_subst;\n\
    const dm_window_fn_t *window_fn; int nwindow_fn;\n\
    const dm_shape_row_t *shape_table; int nshape_table;\n\
    const uint64_t *subgroup_one_lane; int nsubgroup_one_lane;\n\
    const uint64_t *skip_fs; int nskip_fs;\n\
    const uint64_t *mesh_vegetation_cut; int nmesh_vegetation_cut;\n\
    const dm_u64x4_t *mesh_prepass_cut; int nmesh_prepass_cut;\n\
    const dm_fps_steps_row_t *fps_steps; int nfps_steps;\n\
    const dm_fps_half_row_t *fps_half_draw; int nfps_half_draw;\n\
    const dm_drs_ctl_t *drs_ctl; int ndrs_ctl;\n\
    const rcfg_row_t *render_cfg; int nrender_cfg;\n\
    int render_quality[4];\n\
    const char *render_default_out;\n\
    const rtpool_row_t *rt_pool; int nrt_pool;\n\
    const dm_res_levels_row_t *res_levels; int nres_levels;\n\
    int nvn_api_major, nvn_api_minor;\n\
    const unsigned char *vk_prewarm_seed; size_t vk_prewarm_seed_len;\n\
}} dm_game_profile_t;\n\
extern const dm_game_profile_t *g_dm_profile;\n\
void dm_game_profile_select(const char *id);\n\
#define DM_GAME_ID (g_dm_profile->id)\n\
#define DM_GAME_NAME (g_dm_profile->name)\n\
#define DM_GAME_PROGRAM_ID (g_dm_profile->program_id)\n\
#define DM_GAME_NMOD (g_dm_profile->nmod)\n\
#define DM_GAME_ROMFS_MARKER (g_dm_profile->romfs_marker)\n\
#define DM_GAME_MEM_RESERVE (g_dm_profile->mem_reserve)\n\
#define DM_GAME_MEM_ALIAS (g_dm_profile->mem_alias)\n\
#define DM_GAME_MEM_STACK (g_dm_profile->mem_stack)\n\
#define DM_GAME_APP_POOL (g_dm_profile->app_pool)\n\
#define DM_GAME_MEM_USED (g_dm_profile->mem_used)\n\
#define DM_GAME_SYS_RESOURCE (g_dm_profile->sys_resource)\n\
#define DM_GAME_ARGS (g_dm_profile->args)\n\
#define DM_GAME_ENV (g_dm_profile->env)\n\
#define DM_GAME_FASTBOOT_ENV (g_dm_profile->fastboot_env)\n\
#define DM_GAME_DEVTOOLS (g_dm_profile->devtools)\n\
#define DM_GAME_MEM_MAP_LIMIT (g_dm_profile->mem_map_limit)\n\
#define DM_GAME_MEM_39BIT (g_dm_profile->mem_39bit)\n\
#define DM_GAME_STDALLOC_CAP (g_dm_profile->stdalloc_cap)\n\
#define DM_GAME_SNOWDROP_LARGE (g_dm_profile->snowdrop_large)\n\
#define DM_GAME_SNOWDROP_512K (g_dm_profile->snowdrop_512k)\n\
#define DM_GAME_SNOWDROP_64K (g_dm_profile->snowdrop_64k)\n\
#define DM_GAME_PRESENT_DISPLAY (g_dm_profile->present_display)\n\
#define DM_GAME_CORE_PREEMPT (g_dm_profile->core_preempt)\n\
#define DM_GAME_QOS_MAP (g_dm_profile->qos_map)\n\
#define DM_GAME_QOS_E1 (g_dm_profile->qos_e1)\n\
#define DM_GAME_QOS_E2 (g_dm_profile->qos_e2)\n\
#define DM_GAME_ALLOC_BIG_ALIGN (g_dm_profile->alloc_big_align)\n\
#define DM_GAME_FPS_TARGET (g_dm_profile->fps_target)\n\
#define DM_GAME_FPS_HOLD (g_dm_profile->fps_hold)\n\
#define DM_GAME_FPS_LIMIT (g_dm_profile->fps_limit)\n\
#define DM_GAME_UE_TEXTURE_POOL (g_dm_profile->ue_texture_pool)\n\
#define DM_GAME_UE_FPS_CVAR (g_dm_profile->ue_fps_cvar)\n\
#define DM_GAME_PRESENT_SNAP (g_dm_profile->present_snap)\n\
#define DM_GAME_PSO_MTL4 (g_dm_profile->pso_mtl4)\n\
#define DM_GAME_ENC_THREAD (g_dm_profile->enc_thread)\n\
#define DM_GAME_SHARED_FONT_TTF (g_dm_profile->shared_font_ttf)\n\
#define DM_GAME_PAD_LAYOUT (g_dm_profile->pad_layout)\n\
#define DM_GAME_OPMODE (g_dm_profile->opmode)\n\
#define DM_GAME_PERF_BOOST (g_dm_profile->perf_boost)\n\
#define DM_GAME_LANGUAGES (g_dm_profile->languages)\n\
#define DM_GAME_TEX_FLUSH_UPLOAD (g_dm_profile->tex_flush_upload)\n\
#define DM_GAME_SHADER_KEY_SKIP_OFF (g_dm_profile->shader_key_skip_off)\n\
#define DM_GAME_SHADER_KEY_SKIP_LEN (g_dm_profile->shader_key_skip_len)\n\
#define DM_GAME_RENDER_COND (g_dm_profile->render_cond)\n\
#define DM_GAME_TEX_DIRTY_UPLOAD (g_dm_profile->tex_dirty_upload)\n\
#define DM_GAME_TEX_DYN_SLOTS (g_dm_profile->tex_dyn_slots)\n\
#define DM_GAME_TEX_SOFT (g_dm_profile->tex_soft)\n\
#define DM_GAME_RAM_SAVER_SOFT (g_dm_profile->ram_saver_soft)\n\
#define DM_GAME_OCCLUSION_SPLIT_PASS (g_dm_profile->occlusion_split_pass)\n\
#define DM_GAME_EVENT_WAIT (g_dm_profile->event_wait)\n\
#define DM_GAME_AUDREN_NOBLOCK (g_dm_profile->audren_noblock)\n\
#define DM_GAME_GPU_TS_SEGMENT (g_dm_profile->gpu_ts_segment)\n\
#define DM_GAME_DRAW_BARRIERS_GAME (g_dm_profile->draw_barriers_game)\n\
#define DM_GAME_VCONV_RANGE (g_dm_profile->vconv_range)\n\
#define DM_GAME_AV1_DAV1D (g_dm_profile->av1_dav1d)\n\
#define DM_GAME_LOW_RAM_PLACE_PART_MB (g_dm_profile->low_ram_place_part_mb)\n\
#define DM_GAME_LOW_RAM_PLACE_GRANULE_MB (g_dm_profile->low_ram_place_granule_mb)\n\
#define DM_GAME_LOW_RAM_IMG_CACHE_MAX_MB (g_dm_profile->low_ram_img_cache_max_mb)\n\
#define DM_GAME_LOW_RAM_APP_POOL_MB (g_dm_profile->low_ram_app_pool_mb)\n\
#define DM_GAME_ROMFS_SUBST (g_dm_profile->romfs_subst)\n\
#define DM_GAME_NWINDOW_FN (g_dm_profile->nwindow_fn)\n\
#define DM_GAME_NSHAPE_TABLE (g_dm_profile->nshape_table)\n\
#define DM_GAME_NSUBGROUP_ONE_LANE (g_dm_profile->nsubgroup_one_lane)\n\
#define DM_GAME_NSKIP_FS (g_dm_profile->nskip_fs)\n\
#define DM_GAME_NMESH_VEGETATION_CUT (g_dm_profile->nmesh_vegetation_cut)\n\
#define DM_GAME_NMESH_PREPASS_CUT (g_dm_profile->nmesh_prepass_cut)\n\
#define DM_GAME_NFPS_STEPS (g_dm_profile->nfps_steps)\n\
#define DM_GAME_MAX_FPS_STEPS {max_fps_steps}\n\
#define DM_GAME_NFPS_HALF_DRAW (g_dm_profile->nfps_half_draw)\n\
#define DM_GAME_NDRS_CTL (g_dm_profile->ndrs_ctl)\n\
#define DM_GAME_NRENDER_CFG (g_dm_profile->nrender_cfg)\n\
#define DM_GAME_RENDER_DEFAULT_OUT (g_dm_profile->render_default_out)\n\
#define DM_GAME_NRT_POOL (g_dm_profile->nrt_pool)\n\
#define DM_GAME_NRES_LEVELS (g_dm_profile->nres_levels)\n\
#define DM_GAME_NVN_API_MAJOR (g_dm_profile->nvn_api_major)\n\
#define DM_GAME_NVN_API_MINOR (g_dm_profile->nvn_api_minor)\n",
        datas.len()
    );

    let seed_h = "// Generated by dm/games/game.py bundle; do not edit\n\
#pragma once\n\
#include \"game_profile.h\"\n\
#define dm_vk_prewarm_seed (g_dm_profile->vk_prewarm_seed)\n\
#define dm_vk_prewarm_seed_len (g_dm_profile->vk_prewarm_seed_len)\n";

    let mut c = vec![
        format!(
            "// Generated by dm/games/game.py bundle ({} profiles); do not edit",
            datas.len()
        ),
        "#include \"game_profile.h\"".to_owned(),
        "#include <strings.h>".to_owned(),
        String::new(),
    ];

    let join_or = |v: &[String], empty: &str| -> String {
        if v.is_empty() {
            empty.to_owned()
        } else {
            v.join(", ")
        }
    };

    let mut entries = Vec::new();
    for d in &datas {
        let g = d.g;
        let gid = &g.id;
        c.push(format!(
            "static const char *const mods_{gid}[] = {{{}}};",
            d.mods
                .iter()
                .map(|m| c_quote(m))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        c.push(format!(
            "static const dm_display_ver_t vers_{gid}[] = {{{}}};",
            if d.vers.is_empty() {
                r#"{"", ""}"#
            } else {
                &d.vers
            }
        ));
        c.push(format!(
            "static const dm_window_fn_t wfn_{gid}[] = {{{}}};",
            join_or(&d.wfn, r#"{"", 0, 0, 0, 0}"#)
        ));
        c.push(format!(
            "static const dm_shape_row_t shp_{gid}[] = {{{}}};",
            join_or(&d.shp, r#"{"", "", {0}}"#)
        ));
        c.push(format!(
            "static const uint64_t sol_{gid}[] = {{{}}};",
            join_or(&d.sol, "0")
        ));
        c.push(format!(
            "static const uint64_t skf_{gid}[] = {{{}}};",
            join_or(&d.skf, "0")
        ));
        let veg_c = if d.vegetation.is_empty() {
            "0".to_owned()
        } else {
            d.vegetation
                .iter()
                .map(|k| format!("0x{k}ull"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        c.push(format!("static const uint64_t veg_{gid}[] = {{{veg_c}}};"));
        c.push(format!(
            "static const dm_u64x4_t mpc_{gid}[] = {{{}}};",
            join_or(&d.mpc, "{0, 0, 0, 0}")
        ));
        c.push(format!(
            "static const dm_fps_steps_row_t fst_{gid}[] = {{{}}};",
            join_or(&d.fst, r#"{"", 0, 0, 0, 0, {0}}"#)
        ));
        c.push(format!(
            "static const dm_fps_half_row_t fhd_{gid}[] = {{{}}};",
            join_or(&d.fhd, r#"{"", "", 0, 0}"#)
        ));
        c.push(format!(
            "static const dm_drs_ctl_t drs_{gid}[] = {{{}}};",
            join_or(&d.drs, r#"{"", 0, 0, 0, 0}"#)
        ));
        c.push(format!(
            "static const rcfg_row_t rcf_{gid}[] = {{{}}};",
            join_or(
                &d.rcf,
                r#"{"", 0, 0, 0, 0, 0, {{0, 0, 0, 0}}, 0, 0, 0, 0, 0}"#
            )
        ));
        c.push(format!(
            "static const rtpool_row_t rtp_{gid}[] = {{{}}};",
            join_or(&d.rtp, r#"{"", "", 0, 0, 0, 0, {0}, {0}, {0}, 0}"#)
        ));
        c.push(format!(
            "static const dm_res_levels_row_t rlv_{gid}[] = {{{}}};",
            join_or(&d.rlv, r#"{"", 0, 0, 0, {{0, 0}}}"#)
        ));
        let sb_path = g.dir.join(SEED_FILE);
        let sb = if sb_path.is_file() {
            fs::read(&sb_path).unwrap_or_default()
        } else {
            Vec::new()
        };
        c.push(format!(
            "static const unsigned char seed_{gid}[{}] __attribute__((aligned(8))) = {{",
            sb.len().max(1)
        ));
        if sb.is_empty() {
            c.push("0".to_owned());
        } else {
            for chunk in sb.chunks(32) {
                let mut row = String::with_capacity(chunk.len() * 4);
                for &b in chunk {
                    use std::fmt::Write as _;
                    let _ = write!(row, "{b},");
                }
                c.push(row);
            }
        }
        c.push("};".to_owned());

        let sf_val: i32 = if !g.get_or("shared_font", "").is_empty() {
            i32::from(d.sf == "ttf")
        } else {
            -1
        };
        let (api_maj, api_min) = if !g.get_or("device_api", "").is_empty() {
            d.api.split_once('.').unwrap_or(("-1", "-1"))
        } else {
            ("-1", "-1")
        };
        let program_id = u64::from_str_radix(
            g.get("program_id")?
                .trim_start_matches("0x")
                .trim_start_matches("0X"),
            16,
        )
        .unwrap_or(0);
        let entry = [
            format!(
                "        {}, {}, 0x{program_id:016X}ull,",
                c_quote(gid),
                c_quote(&g.get("name")?)
            ),
            format!(
                "        mods_{gid}, {}, {},",
                d.mods.len(),
                c_quote(&g.get("romfs_marker")?)
            ),
            format!(
                "        {:#x}ull, {:#x}ull, {:#x}ull, {:#x}ull,",
                g.get_u64("mem_reserve")?,
                g.get_u64("mem_alias")?,
                g.get_u64("mem_stack")?,
                g.get_u64("app_pool")?
            ),
            format!(
                "        {:#x}ull, {:#x}ull,",
                g.get_u64_or("mem_used", "0x4000000")?,
                g.get_u64_or("sys_resource", "0x2000000")?
            ),
            format!(
                "        {}, {}, {}, {},",
                c_quote(&g.get_or("game_args", "")),
                c_quote(&g.get_or("game_env", "")),
                c_quote(&g.get_or("fastboot_env", "")),
                c_quote(&g.get_or("devtools", ""))
            ),
            format!(
                "        {}, {}, {:#x}ull, {:#x}ull, {:#x}ull, {:#x}ull,",
                u8::from(d.mml == "on"),
                u8::from(d.m39 == "on"),
                g.get_u64_or("stdalloc_cap", "0")?,
                d.sp_mb[0] << 20,
                d.sp_mb[1] << 20,
                d.sp_mb[2] << 20
            ),
            format!("        vers_{gid}, {},", d.vers_list.len()),
            format!(
                "        {}, {}, {}, {}, {}, {}, {}, {}, {},",
                u8::from(d.pi == "display"),
                u8::from(d.cp == "on"),
                u8::from(d.qm == "on"),
                d.qe1,
                d.qe2,
                u8::from(d.aba == "on"),
                d.ft,
                u8::from(d.fh == "on"),
                d.fl
            ),
            format!("        {}, {},", d.utp, c_quote(&d.ufc)),
            format!(
                "        {}, {}, {}, {sf_val},",
                u8::from(d.ps == "on"),
                u8::from(d.p4 == "on"),
                u8::from(d.et == "on")
            ),
            format!(
                "        {}, {}, {},",
                d.pl,
                u8::from(d.om == "console"),
                u8::from(d.pm == "boost")
            ),
            format!(
                "        {}, {}, {:#x}, {:#x},",
                c_quote(&d.langs.join(" ")),
                u8::from(d.tfu == "on"),
                d.sko,
                d.skl
            ),
            format!(
                "        {}, {}, {}, {}, {}, {}, {}, {},",
                u8::from(d.rcd == "on"),
                u8::from(d.tdu == "on"),
                u8::from(d.tds == "on"),
                u8::from(d.tsf == "on"),
                u8::from(d.rss == "on"),
                u8::from(d.oqs == "on"),
                u8::from(d.evw == "on"),
                u8::from(d.arn == "on")
            ),
            format!(
                "        {}, {}, {}, {},",
                u8::from(d.gts == "segment"),
                u8::from(d.dbr == "game"),
                u8::from(d.vcr == "on"),
                u8::from(d.av1 == "dav1d")
            ),
            format!(
                "        {}, {}, {}, {}, {},",
                d.lpp,
                d.lpg,
                d.lic,
                d.lap,
                c_quote(&d.rsub)
            ),
            format!(
                "        wfn_{gid}, {}, shp_{gid}, {}, sol_{gid}, {}, skf_{gid}, {},",
                d.wfn.len(),
                d.shp.len(),
                d.sol.len(),
                d.skf.len()
            ),
            format!(
                "        veg_{gid}, {}, mpc_{gid}, {},",
                d.vegetation.len(),
                d.mpc.len()
            ),
            format!(
                "        fst_{gid}, {}, fhd_{gid}, {}, drs_{gid}, {},",
                d.fst.len(),
                d.fhd.len(),
                d.drs.len()
            ),
            format!(
                "        rcf_{gid}, {}, {{{}, {}, {}, {}}}, {},",
                d.rcf.len(),
                d.rq[0],
                d.rq[1],
                d.rq[2],
                d.rq[3],
                c_quote(if d.aw.is_empty() { "1920x1080" } else { &d.aw })
            ),
            format!(
                "        rtp_{gid}, {}, rlv_{gid}, {},",
                d.rtp.len(),
                d.rlv.len()
            ),
            format!("        {api_maj}, {api_min}, seed_{gid}, {},", sb.len()),
        ]
        .join("\n");
        entries.push(format!("    {{\n{entry}\n    }}"));
    }

    c.push(format!(
        "static const dm_game_profile_t g_dm_profiles[] = {{\n{}\n}};",
        entries.join(",\n")
    ));
    c.push("const dm_game_profile_t *g_dm_profile = &g_dm_profiles[0];".to_owned());
    c.push("void dm_game_profile_select(const char *id) {".to_owned());
    c.push("    if (!id || !*id) return;".to_owned());
    c.push(
        "    for (size_t i = 0; i < sizeof g_dm_profiles / sizeof *g_dm_profiles; i++) {"
            .to_owned(),
    );
    c.push("        if (!strcasecmp(g_dm_profiles[i].id, id)) { g_dm_profile = &g_dm_profiles[i]; return; }".to_owned());
    c.push("    }".to_owned());
    c.push("}".to_owned());
    c.push(String::new());

    write_if_changed(out.join("game_profile.h"), &hdr)?;
    write_if_changed(out.join("vk_prewarm_seed.h"), seed_h)?;
    write_if_changed(out.join("game_profiles_data.c"), &c.join("\n"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn generates_header_and_respects_dm_games_dir_and_first() {
        let dir = TempDir::new().unwrap();
        let id = "0100000000F0F000";
        let gdir = dir.path().join(id);
        fs::create_dir_all(&gdir).unwrap();
        fs::write(
            gdir.join("game.tsv"),
            format!(
                "title_id\t{id}\n\
                 name\tSynthetic\n\
                 program_id\t{id}\n\
                 modules\tmain sdk\n\
                 romfs_marker\tData/marker\n\
                 mem_reserve\t0x100000000\n\
                 mem_alias\t0x10000000\n\
                 mem_stack\t0x10000000\n\
                 app_pool\t0xcd500000\n"
            ),
        )
        .unwrap();

        let env = EnvOverlay::from_pairs([
            format!("DM_GAMES_DIR={}", dir.path().display()),
            "DM_GAMES_FIRST=1".to_owned(),
        ]);
        let repo_games = default_games_dir();
        let g = load(Some(id), &env, &repo_games).unwrap();
        let h = header(&g, &repo_games).unwrap();
        assert!(h.contains("#define DM_GAME_ID \"0100000000F0F000\""));
        assert!(h.contains("#define DM_GAME_MODULES {\"main\", \"sdk\"}"));
        assert!(h.contains("#define DM_GAME_NMOD 2"));
    }

    #[test]
    fn is_games_root_accepts_meta_zip_layout_without_game_py() {
        let dir = tempfile::tempdir().unwrap();
        let games = dir.path().join("dm/games");
        let nvn = dir.path().join("dm/gfx/nvn");
        fs::create_dir_all(&games).unwrap();
        assert!(
            !is_games_root(dir.path(), &games),
            "bare dm/games without markers must not match"
        );

        fs::create_dir_all(&nvn).unwrap();
        fs::write(
            nvn.join("dmsh_chain_vk.h"),
            "#define DMSH_VK_CHAIN \"000000000000\"\n",
        )
        .unwrap();
        assert!(
            is_games_root(dir.path(), &games),
            "meta.zip layout with dmsh_chain_vk.h must match without game.py"
        );

        let dir2 = tempfile::tempdir().unwrap();
        let games2 = dir2.path().join("dm/games");
        let meta2 = dir2.path().join("meta");
        fs::create_dir_all(&games2).unwrap();
        fs::create_dir_all(&meta2).unwrap();
        fs::write(meta2.join("manifest.tsv"), "format\t1\n").unwrap();
        assert!(
            is_games_root(dir2.path(), &games2),
            "meta.zip layout with meta/manifest.tsv must match without game.py"
        );
    }
}
