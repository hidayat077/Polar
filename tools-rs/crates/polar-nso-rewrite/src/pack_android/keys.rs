//! Key derivation, module discovery, and dump inspection helpers for `pack_android`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use polar_core::game::Game;
use polar_core::romfs::RomFs;
use polar_core::{cnmt, nup, pack_dump, EnvOverlay, PolarError, Result};
use sha2::{Digest, Sha256};

pub const FORMAT: u32 = 1;
pub const ROWS: &str = "game.tsv build rows";

pub const REWRITER: &[&str] = &[
    "patch_nso.py",
    "exefs_patch.py",
    "nso.py",
    "nso_code.py",
    "nso_asm.py",
    "nso_match.py",
    "sdk_patches.py",
    "engine_patches.py",
    "jump_solver.py",
    "ue_cvar.py",
    "ue_malloc.py",
    "fps_target.py",
    "ue_region.py",
    "loader_census.py",
    "monolith_fps.py",
    "ue_fixed_rate.py",
    "unity_fps.py",
    "unity_bucket.py",
    "ue_ring.py",
    "snowdrop_pools.py",
    "monolith_region.py",
    "re_engine_region.py",
];

pub const ARM32_REWRITER: &[&str] = &["arm32_xlate.c", "arm32_thumb.py", "arm32_asm.py"];
pub const ARM32_OUTPUT_EXTS: &[&str] = &["bin", "tr.bin", "tr.idx", "fixups.tsv"];

pub const NRO_TOOLS: &[&str] = &[
    "dm/tools/nro_collect.py",
    "dm/tools/boot_nro.py",
    "dm/tools/nso.py",
    "dm/tools/nso_syms.py",
    "dm/tools/romfs.py",
    "dm/gfx/tools/smash_arc.py",
    "dm/gfx/tools/cra.py",
];

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

pub fn part(h: &mut Sha256, name: &str, bytes: &[u8]) {
    h.update(name.as_bytes());
    h.update([0u8]);
    h.update(bytes);
}

/// Normalize `game.tsv` to the `build` and `fps_decouple` rows that `patch_nso.py` reads.
pub fn build_rows(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for row in b.split(|&x| x == b'\n') {
        let cells: Vec<&[u8]> = row.split(|&x| x == b'\t').map(trim_py_tab_cell).collect();
        if let Some(&first) = cells.first() {
            if first == b"build" || first == b"fps_decouple" {
                for (idx, c) in cells.iter().enumerate() {
                    if idx > 0 {
                        out.push(b'\t');
                    }
                    out.extend_from_slice(c);
                }
                out.push(b'\n');
            }
        }
    }
    out
}

fn trim_py_tab_cell(s: &[u8]) -> &[u8] {
    let is_ws = |b: u8| matches!(b, b' ' | b'\r' | 0x0b | 0x0c);
    let mut start = 0;
    while start < s.len() && is_ws(s[start]) {
        start += 1;
    }
    let mut end = s.len();
    while end > start && is_ws(s[end - 1]) {
        end -= 1;
    }
    &s[start..end]
}

pub fn is_arm32_profile(g: &Game) -> bool {
    g.values("arch")
        .first()
        .is_some_and(|row| row.first().is_some_and(|v| v == "32" || v == "0x32"))
}

pub fn module_ready(out: &Path, m: &str, arm32_m: bool) -> bool {
    if arm32_m {
        ARM32_OUTPUT_EXTS
            .iter()
            .all(|e| out.join(format!("{m}.{e}")).is_file())
    } else {
        out.join(format!("{m}.patched.bin")).is_file()
    }
}

/// Read `<name>.py.<commit>` equivalent rewriter files from `dm/tools/rewriter_equiv/`.
pub fn equiv_files(repo: &Path) -> BTreeMap<String, Vec<Vec<u8>>> {
    let mut out: BTreeMap<String, Vec<Vec<u8>>> = BTreeMap::new();
    let eq_dir = repo.join("dm/tools/rewriter_equiv");
    let Ok(rd) = fs::read_dir(&eq_dir) else {
        return out;
    };
    let mut paths: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.contains('.'))
        })
        .collect();
    paths.sort();
    for p in paths {
        let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some((name, _)) = fname.rsplit_once('.') else {
            continue;
        };
        if REWRITER.contains(&name) {
            if let Ok(bytes) = fs::read(&p) {
                out.entry(name.to_owned()).or_default().push(bytes);
            }
        }
    }
    out
}

/// Read raw bytes from a plain filesystem path or a `<file>.nup:<inner>` virtual path.
pub fn read_spec_bytes(spec: &str, env: &EnvOverlay) -> Result<Vec<u8>> {
    if let Some((file, inner)) = nup::split_virtual(spec) {
        let (parent, leaf) = match inner.rsplit_once('/') {
            Some((p, l)) => (p, l),
            None => ("", inner.as_str()),
        };
        let root_spec = if parent.is_empty() {
            format!("{file}:")
        } else {
            format!("{file}:{parent}")
        };
        let rfs = RomFs::open(&root_spec, env)?;
        rfs.read_bytes(leaf)
    } else {
        fs::read(spec).map_err(|e| PolarError::io(spec, e))
    }
}

/// Read up to `max_len` leading bytes from a plain path or `<file>.nup:<inner>` virtual path.
pub fn read_spec_prefix(spec: &str, max_len: usize, env: &EnvOverlay) -> Result<Vec<u8>> {
    if let Some((file, inner)) = nup::split_virtual(spec) {
        let (parent, leaf) = match inner.rsplit_once('/') {
            Some((p, l)) => (p, l),
            None => ("", inner.as_str()),
        };
        let root_spec = if parent.is_empty() {
            format!("{file}:")
        } else {
            format!("{file}:{parent}")
        };
        let rfs = RomFs::open(&root_spec, env)?;
        rfs.read_prefix(leaf, max_len)
    } else {
        use std::io::Read;
        let mut f = fs::File::open(spec).map_err(|e| PolarError::io(spec, e))?;
        let mut buf = vec![0u8; max_len];
        let mut total = 0;
        while total < max_len {
            let n = f
                .read(&mut buf[total..])
                .map_err(|e| PolarError::io(spec, e))?;
            if n == 0 {
                break;
            }
            total += n;
        }
        buf.truncate(total);
        Ok(buf)
    }
}

/// Return the virtual or OS file basename of `spec`.
pub fn spec_basename(spec: &str) -> &str {
    let tail = spec.rsplit('/').next().unwrap_or(spec);
    tail.rsplit(':').next().unwrap_or(tail)
}

/// Decompressed `.text` size from an NSO0 (`+0x18`) or NRO0 (`+0x24`) header.
pub fn nso_text_size(spec: &str, env: &EnvOverlay) -> u32 {
    let Ok(b) = read_spec_prefix(spec, 0x28, env) else {
        return 0;
    };
    if b.len() >= 0x1c && &b[..4] == b"NSO0" {
        u32::from_le_bytes([b[0x18], b[0x19], b[0x1a], b[0x1b]])
    } else if b.len() >= 0x28 && &b[0x10..0x14] == b"NRO0" {
        u32::from_le_bytes([b[0x24], b[0x25], b[0x26], b[0x27]])
    } else {
        0
    }
}

/// First 16 bytes of an NSO0 build ID (`+0x40..+0x50`) as lowercase hex.
pub fn nso_build_id(spec: &str, env: &EnvOverlay) -> Result<String> {
    let b = read_spec_prefix(spec, 0x60, env)?;
    if b.len() < 0x50 || &b[..4] != b"NSO0" {
        return Err(PolarError::InvalidInput(format!("{spec}: not an NSO")));
    }
    Ok(hex_lower(&b[0x40..0x50]))
}

/// Whether an NSO0 module carries flag bit 7 (ZBIC compression, system 22.0.0+).
pub fn nso_zbic(spec: &str, env: &EnvOverlay) -> bool {
    let Ok(b) = read_spec_prefix(spec, 0x10, env) else {
        return false;
    };
    b.len() >= 0x10
        && &b[..4] == b"NSO0"
        && (u32::from_le_bytes([b[0x0c], b[0x0d], b[0x0e], b[0x0f]]) & 0x80) != 0
}

/// Every key that counts as the current rewriter's (the canonical `rewrite_key` first).
pub fn rewrite_keys(
    src_spec: &str,
    g: &Game,
    pack: Option<&Path>,
    repo: &Path,
    env: &EnvOverlay,
) -> Result<Vec<String>> {
    let src_name = spec_basename(src_spec);
    let src_bytes = read_spec_bytes(src_spec, env)?;
    let gt = fs::read(g.dir.join("game.tsv"))
        .map_err(|e| PolarError::io(g.dir.join("game.tsv").display().to_string(), e))?;

    if is_arm32_profile(g) {
        let mut h = Sha256::new();
        let arm_files = [
            ("arm32_xlate.c", repo.join("dm/tools/arm32_xlate.c")),
            ("arm32_thumb.py", repo.join("dm/tools/arm32_thumb.py")),
            ("arm32_asm.py", repo.join("dm/tools/arm32_asm.py")),
            ("arm32.h", repo.join("dm/host/arm32.h")),
        ];
        if arm_files.iter().all(|(_, p)| p.is_file()) {
            for (name, p) in &arm_files {
                let b = fs::read(p).map_err(|e| PolarError::io(p.display().to_string(), e))?;
                part(&mut h, name, &b);
            }
        } else {
            part(
                &mut h,
                "polar-nso-rewrite-arm32",
                env!("CARGO_PKG_VERSION").as_bytes(),
            );
        }
        part(&mut h, src_name, &src_bytes);
        part(&mut h, ROWS, &build_rows(&gt));
        return Ok(vec![format!("{} target=android", hex_lower(&h.finalize()))]);
    }

    let tools_present = REWRITER
        .iter()
        .all(|f| repo.join("dm/tools").join(f).is_file());
    let mut hs: Vec<Sha256> = Vec::new();
    if tools_present {
        let eq = equiv_files(repo);
        let mut variants: Vec<Vec<(&str, Vec<u8>)>> = vec![Vec::new()];
        for &f in REWRITER {
            let cur_path = repo.join("dm/tools").join(f);
            let cur = fs::read(&cur_path)
                .map_err(|e| PolarError::io(cur_path.display().to_string(), e))?;
            let mut choices = Vec::with_capacity(1 + eq.get(f).map_or(0, Vec::len));
            choices.push(cur);
            if let Some(alts) = eq.get(f) {
                choices.extend(alts.iter().cloned());
            }
            let mut next = Vec::with_capacity(variants.len() * choices.len());
            for v in &variants {
                for b in &choices {
                    let mut nv = v.clone();
                    nv.push((f, b.clone()));
                    next.push(nv);
                }
            }
            variants = next;
        }
        for v in variants {
            let mut h = Sha256::new();
            for (name, b) in v {
                part(&mut h, name, &b);
            }
            hs.push(h);
        }
    } else {
        let mut h = Sha256::new();
        part(
            &mut h,
            "polar-nso-rewrite",
            env!("CARGO_PKG_VERSION").as_bytes(),
        );
        hs.push(h);
    }

    for h in &mut hs {
        part(h, src_name, &src_bytes);
    }
    let patches_py = g.dir.join("patches.py");
    if patches_py.is_file() {
        let pb = fs::read(&patches_py)
            .map_err(|e| PolarError::io(patches_py.display().to_string(), e))?;
        for h in &mut hs {
            part(h, "patches.py", &pb);
        }
    }

    let mut tails: Vec<(&str, Vec<u8>)> = vec![(ROWS, build_rows(&gt)), ("game.tsv", gt.clone())];
    if let Some(pack_dir) = pack {
        let pg = pack_dir.join("game.tsv");
        if pg.is_file() {
            if let Ok(pb) = fs::read(&pg) {
                if pb != gt && build_rows(&pb) == build_rows(&gt) {
                    tails.push(("game.tsv", pb));
                }
            }
        }
    }

    let mut out = Vec::with_capacity(tails.len() * hs.len());
    for (name, b) in &tails {
        for h in &hs {
            let mut t = h.clone();
            part(&mut t, name, b);
            out.push(format!("{} target=android", hex_lower(&t.finalize())));
        }
    }
    Ok(out)
}

pub fn rewrite_key(src_spec: &str, g: &Game, repo: &Path, env: &EnvOverlay) -> Result<String> {
    let mut keys = rewrite_keys(src_spec, g, None, repo, env)?;
    Ok(keys.swap_remove(0))
}

/// Write `text` with LF endings atomically via `<path>.partial` rename.
pub fn write_lf_atomic(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| PolarError::io(parent.display().to_string(), e))?;
    }
    let tmp = path.with_file_name(format!(
        "{}.partial",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("tmp")
    ));
    fs::write(&tmp, text.as_bytes()).map_err(|e| PolarError::io(tmp.display().to_string(), e))?;
    fs::rename(&tmp, path).map_err(|e| PolarError::io(path.display().to_string(), e))?;
    Ok(())
}

/// Write `key` atomically via `<path>.tmp` rename (matches `pack_android.py`).
pub fn write_key_atomic(kf: &Path, key: &str) -> Result<()> {
    let tmp = kf.with_file_name(format!(
        "{}.tmp",
        kf.file_name().and_then(|s| s.to_str()).unwrap_or("key")
    ));
    fs::write(&tmp, format!("{key}\n").as_bytes())
        .map_err(|e| PolarError::io(tmp.display().to_string(), e))?;
    fs::rename(&tmp, kf).map_err(|e| PolarError::io(kf.display().to_string(), e))?;
    Ok(())
}

/// Upgrade older equivalent module keys in `out` to the canonical formula.
pub fn upgrade_keys(
    srcs: &BTreeMap<String, String>,
    out: &Path,
    g: &Game,
    repo: &Path,
    env: &EnvOverlay,
    log: &polar_core::LogSink,
) -> Result<()> {
    for (m, src) in srcs {
        let kf = out.join(format!("{m}.android.key"));
        if !kf.is_file() {
            continue;
        }
        let have = fs::read_to_string(&kf)
            .map_err(|e| PolarError::io(kf.display().to_string(), e))?
            .trim()
            .to_owned();
        let keys = rewrite_keys(src, g, Some(out), repo, env)?;
        if let Some(canon) = keys.first() {
            if have != *canon && keys.iter().any(|k| k == &have) {
                write_key_atomic(&kf, canon)?;
                let _ = log.emit_line(&format!(
                    "  {m}: key brought to the current formula (same rewrite)"
                ));
            }
        }
    }
    Ok(())
}

/// Modules whose build ID is absent from every `build` row of `g`.
pub fn unregistered(g: &Game, ids: &BTreeMap<String, String>) -> BTreeMap<String, Vec<String>> {
    let mut known: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (_, row) in g.builds() {
        for (m, i) in row {
            if m != "display" {
                known.entry(m).or_default().insert(i);
            }
        }
    }
    let mut out = BTreeMap::new();
    for (m, id) in ids {
        if let Some(ks) = known.get(m) {
            if !ks.contains(id) {
                out.insert(m.clone(), ks.iter().cloned().collect());
            }
        }
    }
    out
}

/// Select the profile's modules present in `exe` (supporting multi-module-set builds).
pub fn dump_modules(g: &Game, exe_spec: &str, env: &EnvOverlay) -> Result<Vec<String>> {
    let mods = g.words("modules", None)?;
    let rfs = RomFs::open(exe_spec, env)?;
    let have: Vec<String> = mods.iter().filter(|m| rfs.is_file(m)).cloned().collect();
    if have.len() == mods.len() {
        return Ok(mods);
    }
    for (_, row) in g.builds() {
        let want: Vec<String> = mods
            .iter()
            .filter(|m| row.contains_key(m.as_str()))
            .cloned()
            .collect();
        if !want.is_empty() && want == have {
            let mut all_match = true;
            for m in &want {
                let spec = format!("{exe_spec}/{m}");
                let bid = nso_build_id(&spec, env)?;
                if row.get(m.as_str()).map(String::as_str) != Some(bid.as_str()) {
                    all_match = false;
                    break;
                }
            }
            if all_match {
                return Ok(have);
            }
        }
    }
    if have.iter().any(|m| m == "main") {
        Ok(have)
    } else {
        Ok(mods)
    }
}

/// Locate program `n > 0` inside a dump folder (`pack_dump.program_dir`).
pub fn program_dir(dump: &Path, n: u32, env: &EnvOverlay) -> Option<(u32, PathBuf)> {
    if nup::is_nup(dump, env) {
        return None;
    }
    let numbered = |p: PathBuf| -> Vec<(u32, PathBuf)> {
        let Ok(rd) = fs::read_dir(&p) else {
            return Vec::new();
        };
        let mut out: Vec<(u32, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                if !path.is_dir() {
                    return None;
                }
                let name = e.file_name().into_string().ok()?;
                if !name.chars().all(|c| c.is_ascii_digit()) {
                    return None;
                }
                let v = name.parse::<u32>().ok()?;
                Some((v, path))
            })
            .collect();
        out.sort_by_key(|(v, _)| *v);
        out
    };
    let flat = |v: &Path| -> Vec<PathBuf> {
        let Ok(rd) = fs::read_dir(v) else {
            return Vec::new();
        };
        let mut out: Vec<PathBuf> = rd
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                if !path.is_dir() {
                    return None;
                }
                let name = e.file_name().into_string().ok()?;
                let rest = name.strip_prefix("program")?;
                let digits = rest.trim_start_matches('0');
                if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
                    return None;
                }
                if digits.parse::<u32>().ok()? == n {
                    Some(path)
                } else {
                    None
                }
            })
            .collect();
        out.sort();
        out
    };

    let mut roots = numbered(dump.join("updates"));
    roots.push((0, dump.join("base")));
    roots.push((0, dump.to_path_buf()));

    let mut cands: Vec<(u32, PathBuf)> = Vec::new();
    for (ver, v) in roots {
        cands.push((ver, v.join(format!("program/{n}"))));
        cands.push((ver, v.join(format!("program/{n}/program"))));
        for f in flat(&v) {
            cands.push((ver, f));
        }
    }
    if n == 1 {
        cands.extend(numbered(dump.join("switch2/updates")));
        cands.push((0, dump.join("switch2/base")));
    }

    cands
        .into_iter()
        .filter(|(_, r)| r.join("exefs/main.npdm").is_file())
        .max_by_key(|(ver, _)| *ver)
}

/// Minimum game version required by an add-on's `.cnmt` record (`0` for flattened/NUP).
pub fn dlc_required_version(rom_spec: &str) -> Result<u32> {
    if nup::split_virtual(rom_spec).is_some() {
        return Ok(0);
    }
    let rom = Path::new(rom_spec);
    let metas = [
        rom.parent().map(|p| p.join("meta")),
        rom.parent()
            .and_then(|p| p.parent())
            .map(|p| p.join("meta")),
    ];
    let Some(meta_dir) = metas.into_iter().flatten().find(|m| m.is_dir()) else {
        return Ok(0);
    };
    let mut files: Vec<PathBuf> = fs::read_dir(&meta_dir)
        .map_err(|e| PolarError::io(meta_dir.display().to_string(), e))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("cnmt"))
        .collect();
    files.sort();
    let mut req = 0u32;
    for f in files {
        req = req.max(cnmt::read(&f)?.required_version);
    }
    Ok(req)
}

/// Express `full` (plain path or `<file>.nup:<inner>`) relative to `top` with POSIX separators.
pub fn rel_path(full: &str, top: &Path) -> Result<String> {
    if let Some((file, inner)) = nup::split_virtual(full) {
        let rel_file = Path::new(&file)
            .strip_prefix(top)
            .map_err(|_| {
                PolarError::InvalidInput(format!("{full} is not inside {}", top.display()))
            })?
            .to_string_lossy()
            .replace('\\', "/");
        return Ok(format!("{rel_file}:{inner}"));
    }
    let rel = Path::new(full)
        .strip_prefix(top)
        .map_err(|_| PolarError::InvalidInput(format!("{full} is not inside {}", top.display())))?;
    Ok(rel.to_string_lossy().replace('\\', "/"))
}

/// Check `pack_dump::split_addons` wrapper convenience.
pub fn split_addons(app: u64, dlc: &BTreeMap<u64, String>) -> Vec<String> {
    pack_dump::split_addons(app, dlc)
}

/// Parse `game.tsv` `variant` rows into `(name, modules)`.
pub fn variants(g: &Game) -> Vec<(String, Vec<String>)> {
    g.values("variant")
        .into_iter()
        .filter_map(|v| {
            let name = v.first()?.clone();
            if name.is_empty() {
                return None;
            }
            let raw_mods = v
                .get(1)
                .filter(|s| !s.is_empty())
                .map(String::as_str)
                .unwrap_or("main");
            let mods: Vec<String> = raw_mods
                .replace(',', " ")
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            Some((name, mods))
        })
        .collect()
}

/// List non-refused NRO names from `<dir>/nro.tsv`.
pub fn pack_nros(dir: &Path) -> Vec<String> {
    let t = dir.join("nro.tsv");
    let Ok(text) = fs::read_to_string(&t) else {
        return Vec::new();
    };
    text.lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("refused\t"))
        .filter_map(|l| l.split('\t').next().map(str::to_owned))
        .collect()
}
