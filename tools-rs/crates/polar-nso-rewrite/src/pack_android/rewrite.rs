//! Module rewrite orchestration, atomic staging swap-in, and variant rewrites for `pack_android`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use polar_core::game::Game;
use polar_core::{nup, CancelToken, EnvOverlay, LogSink, PolarError, Result};
use sha2::{Digest, Sha256};

use crate::arm32::{thumb, xlate_ffi::Arm32XlateLib};
use crate::game_patches::GamePatchRegistry;
use crate::pack_android::keys::{
    hex_lower, is_arm32_profile, module_ready, nso_text_size, pack_nros, rewrite_key, rewrite_keys,
    spec_basename, variants, write_key_atomic, ARM32_OUTPUT_EXTS,
};
use crate::patch_nso::hooks::DefaultPatchHooks;
use crate::patch_nso::{rewrite_file, RewriteConfig, RewriteTarget};

pub fn staging_dir(out: &Path, m: &str) -> PathBuf {
    out.join(format!(".rewrite-{m}"))
}

/// Move all rewritten files from `.rewrite-<m>/` into `out/`, writing `<m>.android.key` last.
pub fn swap_in(out: &Path, m: &str, key: &str) -> Result<()> {
    let st = staging_dir(out, m);
    let mut entries: Vec<PathBuf> = fs::read_dir(&st)
        .map_err(|e| PolarError::io(st.display().to_string(), e))?
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for src in entries {
        if src.exists() || src.is_symlink() {
            if let Some(name) = src.file_name() {
                let dst = out.join(name);
                fs::rename(&src, &dst).map_err(|e| PolarError::io(dst.display().to_string(), e))?;
            }
        }
    }
    fs::remove_dir(&st).map_err(|e| PolarError::io(st.display().to_string(), e))?;
    write_key_atomic(&out.join(format!("{m}.android.key")), key)
}

/// Materialize a `.nup:`/`.nsp:` module into `<out>/.nup-src/<m>/<basename>` for rewriting.
pub fn rewriter_src(src_spec: &str, out: &Path, m: &str, env: &EnvOverlay) -> Result<PathBuf> {
    if nup::split_virtual(src_spec).is_none() {
        return Ok(PathBuf::from(src_spec));
    }
    let dir = out.join(".nup-src").join(m);
    fs::create_dir_all(&dir).map_err(|e| PolarError::io(dir.display().to_string(), e))?;
    let dst = dir.join(spec_basename(src_spec));
    let bytes = crate::pack_android::keys::read_spec_bytes(src_spec, env)?;
    fs::write(&dst, &bytes).map_err(|e| PolarError::io(dst.display().to_string(), e))?;
    Ok(dst)
}

fn in_process_rewrite_workers(env: &EnvOverlay) -> usize {
    env.get_non_empty("DM_REWRITE_J")
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or(1)
}

fn rewrite_workers(
    cpus: usize,
    max_procs: usize,
    active_and_pending: usize,
    env: &EnvOverlay,
) -> usize {
    if let Some(v) = env.get_non_empty("DM_REWRITE_J") {
        if let Ok(n) = v.parse::<usize>() {
            if n >= 1 {
                return n;
            }
        }
    }
    let cpus = cpus.max(1);
    if active_and_pending <= 1 || max_procs <= 1 {
        cpus
    } else {
        (cpus / max_procs.max(1)).max(1)
    }
}

#[allow(clippy::too_many_arguments)]
fn rewrite_one_aarch64(
    src_file: &Path,
    st: &Path,
    m: &str,
    log_path: &Path,
    run_env: &EnvOverlay,
    outer_log: &LogSink,
    progress_window: Option<(u64, u64)>,
    cancel: &CancelToken,
) -> Result<()> {
    cancel.check()?;
    let _ = fs::remove_dir_all(st);
    fs::create_dir_all(st).map_err(|e| PolarError::io(st.display().to_string(), e))?;

    let mod_log = match progress_window {
        Some((base, width)) => {
            let outer = outer_log.clone();
            LogSink::open(log_path)?.with_progress_hook(move |done, total, _st| {
                let scaled = base + width.saturating_mul(done.min(total)) / total.max(1);
                let _ = outer.emit_progress(scaled, 1000, Some("code"));
            })
        }
        None => LogSink::open(log_path)?,
    };
    let cfg = RewriteConfig {
        src: src_file.to_path_buf(),
        outdir: st.to_path_buf(),
        name: m.to_owned(),
        target: RewriteTarget::Android,
    };
    let reg = GamePatchRegistry::load_default(run_env, None)?;
    let mut hooks = DefaultPatchHooks::with_registry(reg);
    let res = rewrite_file(&cfg, &mut hooks, run_env, &mod_log, cancel);
    if let Err(err) = res {
        if err.is_interrupted() {
            let _ = fs::remove_dir_all(st);
            return Err(err);
        }
        let _ = mod_log.emit_red(&err.to_string());
        let tail = read_log_tail(log_path, 20);
        return Err(PolarError::InvalidInput(format!(
            "patch_nso.py exit code {} on {m}:\n{tail}",
            err.exit_code()
        )));
    }
    if let Some((base, width)) = progress_window {
        let _ = outer_log.emit_progress(base + width, 1000, Some("code"));
    }
    Ok(())
}

fn ensure_arm32_xlate_lib(
    out: &Path,
    repo: &Path,
    env: &EnvOverlay,
    log: &LogSink,
) -> Result<Arm32XlateLib> {
    if env.get_non_empty("ARM32_XLATE_LIB").is_some() {
        return Arm32XlateLib::load(None, env);
    }
    let first_err = match Arm32XlateLib::load(None, env) {
        Ok(lib) => return Ok(lib),
        Err(err) => err,
    };
    if cfg!(target_os = "android") {
        return Err(first_err);
    }
    let src = repo.join("dm/tools/arm32_xlate.c");
    let hdr = repo.join("dm/host/arm32.h");
    if !src.is_file() || !hdr.is_file() {
        return Err(first_err);
    }
    let workdir = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(out);
    let lib_path = workdir.join("libarm32_xlate.so");
    let key_path = workdir.join("libarm32_xlate.key");

    let mut hasher = Sha256::new();
    for rel in ["dm/tools/arm32_xlate.c", "dm/host/arm32.h"] {
        let p = repo.join(rel);
        let bytes = fs::read(&p).map_err(|e| PolarError::io(p.display().to_string(), e))?;
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
        hasher.update([0u8]);
    }
    let key = hex_lower(&hasher.finalize());
    let cached = lib_path.is_file()
        && key_path.is_file()
        && fs::read_to_string(&key_path)
            .map(|s| s.trim() == key)
            .unwrap_or(false);
    if !cached {
        fs::create_dir_all(workdir)
            .map_err(|e| PolarError::io(workdir.display().to_string(), e))?;
        let tmp = workdir.join("libarm32_xlate.so.partial");
        let _ = fs::remove_file(&tmp);
        let _ = log.emit_line("  arm32_xlate: building libarm32_xlate.so with clang");
        let inc_dir = repo.join("dm/host");
        let output = Command::new("clang")
            .args([
                "-shared",
                "-fPIC",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Wno-unused-function",
            ])
            .arg(format!("-I{}", inc_dir.display()))
            .arg("-o")
            .arg(&tmp)
            .arg(&src)
            .output()
            .map_err(|e| {
                PolarError::InvalidInput(format!(
                    "arm32_xlate: failed to run clang ({e}); install clang or set ARM32_XLATE_LIB"
                ))
            })?;
        if !output.status.success() {
            let _ = fs::remove_file(&tmp);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let tail = stderr.trim();
            return Err(PolarError::InvalidInput(format!(
                "arm32_xlate build failed (clang exit {}){}",
                output.status,
                if tail.is_empty() {
                    String::new()
                } else {
                    format!(":\n{tail}")
                }
            )));
        }
        fs::rename(&tmp, &lib_path)
            .map_err(|e| PolarError::io(lib_path.display().to_string(), e))?;
        write_key_atomic(&key_path, &key)?;
    }
    let path_str = lib_path.to_str().ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "arm32_xlate: non-UTF-8 library path {}",
            lib_path.display()
        ))
    })?;
    Arm32XlateLib::load(Some(path_str), env)
}

/// Ensure `DM_ZBIC_LIB` is available on non-Android hosts when rewriting ZBIC-compressed NSOs,
/// building `dm/third_party/zstd-zbic` into `<out>/../libzbicdec.{so,dylib}` with SHA-256 caching.
pub(crate) fn ensure_zbic_lib(
    out: &Path,
    repo: &Path,
    run_env: &mut EnvOverlay,
    log: &LogSink,
) -> Result<()> {
    if cfg!(target_os = "android") || run_env.get_non_empty("DM_ZBIC_LIB").is_some() {
        return Ok(());
    }
    let script = repo.join("dm/third_party/zstd-zbic/build.sh");
    if !script.is_file() {
        return Ok(());
    }
    let workdir = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(out);
    let lib_name = if cfg!(target_os = "macos") {
        "libzbicdec.dylib"
    } else {
        "libzbicdec.so"
    };
    let lib_path = workdir.join(lib_name);
    let key_path = workdir.join("libzbicdec.key");

    const INPUTS: &[&str] = &[
        "dm/third_party/zstd-zbic/build.sh",
        "dm/third_party/zstd-zbic/zbic/zbic.c",
        "dm/third_party/zstd-zbic/zbic/zbic_entropy.c",
        "dm/third_party/zstd-zbic/zbic/zbic_frame.c",
        "dm/third_party/zstd-zbic/zbic/zbic_ncount.c",
        "dm/third_party/zstd-zbic/lib/decompress/zstd_decompress_block.c",
    ];
    let mut hasher = Sha256::new();
    for rel in INPUTS {
        let p = repo.join(rel);
        if let Ok(bytes) = fs::read(&p) {
            hasher.update(rel.as_bytes());
            hasher.update([0u8]);
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
            hasher.update([0u8]);
        }
    }
    let key = hex_lower(&hasher.finalize());
    let cached = lib_path.is_file()
        && key_path.is_file()
        && fs::read_to_string(&key_path)
            .map(|s| s.trim() == key)
            .unwrap_or(false);
    if !cached {
        fs::create_dir_all(workdir)
            .map_err(|e| PolarError::io(workdir.display().to_string(), e))?;
        let tmp = workdir.join(format!("{lib_name}.partial"));
        let _ = fs::remove_file(&tmp);
        let _ = log.emit_line(&format!("  zbic: building {lib_name} via build.sh"));
        let output = Command::new("sh")
            .arg(&script)
            .arg(&tmp)
            .output()
            .map_err(|e| {
                PolarError::InvalidInput(format!(
                    "zbic: failed to run {} ({e}); set DM_ZBIC_LIB manually",
                    script.display()
                ))
            })?;
        if !output.status.success() {
            let _ = fs::remove_file(&tmp);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let tail = stderr.trim();
            return Err(PolarError::InvalidInput(format!(
                "zbic build failed (exit {}){}",
                output.status,
                if tail.is_empty() {
                    String::new()
                } else {
                    format!(":\n{tail}")
                }
            )));
        }
        fs::rename(&tmp, &lib_path)
            .map_err(|e| PolarError::io(lib_path.display().to_string(), e))?;
        write_key_atomic(&key_path, &key)?;
    }
    let path_str = lib_path.to_str().ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "zbic: non-UTF-8 library path {}",
            lib_path.display()
        ))
    })?;
    run_env.set("DM_ZBIC_LIB", path_str);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn rewrite_one_arm32(
    src_file: &Path,
    out: &Path,
    st: &Path,
    m: &str,
    repo: &Path,
    log_path: &Path,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<()> {
    cancel.check()?;
    let _ = fs::remove_dir_all(st);
    fs::create_dir_all(st).map_err(|e| PolarError::io(st.display().to_string(), e))?;

    let lib = ensure_arm32_xlate_lib(out, repo, env, log)?;
    let nso_mod = polar_core::nso::read_file(src_file, env)?;
    let text = &nso_mod.image[..nso_mod.text_end()];
    let seen = thumb::decode(text)?;
    let recs = thumb::records(&seen)?;
    let out_prefix = st.join(m);
    let rc = lib.translate_nso(
        src_file,
        &out_prefix,
        !seen.is_empty(),
        &recs,
        Some(log_path),
    )?;
    if rc != 0 {
        let tail = read_log_tail(log_path, 20);
        return Err(PolarError::InvalidInput(format!(
            "arm32_thumb.py/arm32_xlate exit code {rc} on {m}:\n{tail}"
        )));
    }
    let missing: Vec<String> = ARM32_OUTPUT_EXTS
        .iter()
        .map(|e| format!("{m}.{e}"))
        .filter(|f| !st.join(f).is_file())
        .collect();
    if !missing.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "arm32_xlate finished without expected outputs for {m}: {}",
            missing.join(", ")
        )));
    }
    Ok(())
}

fn read_log_tail(log_path: &Path, lines: usize) -> String {
    let Ok(text) = fs::read_to_string(log_path) else {
        return String::new();
    };
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    all[start..].join("\n")
}

/// Rewrite every module in `srcs` whose `<m>.android.key` is missing or stale.
#[allow(clippy::too_many_arguments)]
pub fn rewrite_modules(
    srcs: &BTreeMap<String, String>,
    out: &Path,
    g: &Game,
    repo: &Path,
    in_process: bool,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<()> {
    let cpus = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(2);
    let arm32 = is_arm32_profile(g);
    let mut todo: Vec<(String, String, String)> = Vec::new();

    for (m, src) in srcs {
        cancel.check()?;
        let keys = rewrite_keys(src, g, Some(out), repo, env)?;
        let canon = keys[0].clone();
        let kf = out.join(format!("{m}.android.key"));
        let ready = module_ready(out, m, arm32 && !m.starts_with("nro"));
        if ready && kf.is_file() {
            if let Ok(raw) = fs::read_to_string(&kf) {
                let have = raw.trim();
                if keys.iter().any(|k| k == have) {
                    if have != canon {
                        write_key_atomic(&kf, &canon)?;
                    }
                    let _ = log.emit_line(&format!("  {m}: unchanged, kept"));
                    continue;
                }
            }
        }
        todo.push((m.clone(), src.clone(), canon));
    }

    for (m, _, _) in &todo {
        let _ = fs::remove_file(out.join(format!("{m}.android.key")));
    }

    if todo.is_empty() {
        if in_process {
            let _ = log.emit_progress(1000, 1000, Some("code"));
        }
        return Ok(());
    }

    // Sort largest `.text` first for deterministic scheduling.
    let mut sized: Vec<(String, String, String, PathBuf, u64)> = Vec::with_capacity(todo.len());
    if in_process {
        let _ = log.emit_stage("reading the game's code");
    }
    for (m, src, key) in todo {
        cancel.check()?;
        let file = rewriter_src(&src, out, &m, env)?;
        let sz = u64::from(nso_text_size(&file.display().to_string(), env)).max(1);
        sized.push((m, src, key, file, sz));
    }
    if !in_process {
        sized.sort_by(|a, b| b.4.cmp(&a.4).then_with(|| a.0.cmp(&b.0)));
    }

    let total_size: u64 = sized.iter().map(|t| t.4).sum::<u64>().max(1);
    let mut base = 0u64;
    if in_process {
        let _ = log.emit_progress(0, 1000, Some("code"));
    }

    let count = sized.len();
    for (idx, (m, src, key, file, sz)) in sized.into_iter().enumerate() {
        cancel.check()?;
        let kf = out.join(format!("{m}.android.key"));
        let _ = fs::remove_file(&kf);
        let st = staging_dir(out, &m);
        let _ = fs::remove_dir_all(&st);
        let log_path = out.join(format!("rewrite_{m}.log"));
        let width = (1000 * sz) / total_size;
        let rw_j = if in_process {
            in_process_rewrite_workers(env)
        } else {
            rewrite_workers(cpus, 1, count - idx, env)
        };
        let t0 = Instant::now();
        if in_process {
            let _ = log.emit_stage(&format!("rewriting {m} ({} of {count})", idx + 1));
            let _ = log.emit_line(&format!(
                "  {m}: rewriting {src} (in process, DM_REWRITE_J={rw_j})"
            ));
        } else {
            let _ = log.emit_line(&format!("  {m}: rewriting {src} (DM_REWRITE_J={rw_j})"));
        }

        let mut run_env = env.clone();
        run_env.set("DM_GAME", &g.id);
        run_env.set("DM_REWRITE_J", rw_j.to_string());

        if arm32 && !m.starts_with("nro") {
            rewrite_one_arm32(&file, out, &st, &m, repo, &log_path, &run_env, log, cancel)?;
        } else {
            let win = in_process.then_some((base, width));
            rewrite_one_aarch64(&file, &st, &m, &log_path, &run_env, log, win, cancel)?;
        }

        cancel.check()?;
        swap_in(out, &m, &key)?;
        base += width;
        let _ = log.emit_line(&format!(
            "  {m}: done ({:.1} s)",
            t0.elapsed().as_secs_f64()
        ));
    }

    if in_process {
        let _ = log.emit_progress(1000, 1000, Some("code"));
    }
    Ok(())
}

/// Rewrite `game.tsv` `variant` rows into `<out>/<variant>/` with `DM_PATCH_VARIANT`.
#[allow(clippy::too_many_arguments)]
pub fn rewrite_variants(
    srcs: &BTreeMap<String, String>,
    out: &Path,
    g: &Game,
    repo: &Path,
    in_process: bool,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<()> {
    let vs = variants(g);
    if vs.is_empty() {
        return Ok(());
    }
    if is_arm32_profile(g) {
        return Err(PolarError::InvalidInput(format!(
            "{}: variants of a 32-bit ARM profile are not supported (translated modules have no patch variants)",
            g.id
        )));
    }
    for (v, mods) in vs {
        if !v.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(PolarError::InvalidInput(format!(
                "{}: variant name '{v}' is not a plain folder name",
                g.id
            )));
        }
        let vout = out.join(&v);
        fs::create_dir_all(&vout).map_err(|e| PolarError::io(vout.display().to_string(), e))?;
        for m in mods {
            cancel.check()?;
            let Some(src) = srcs.get(&m) else {
                return Err(PolarError::InvalidInput(format!(
                    "{}: variant {v} names module {m}, which the profile does not have",
                    g.id
                )));
            };
            let key = format!("{} variant={v}", rewrite_key(src, g, repo, env)?);
            let kf = vout.join(format!("{m}.android.key"));
            if vout.join(format!("{m}.patched.bin")).is_file() && kf.is_file() {
                if let Ok(have) = fs::read_to_string(&kf) {
                    if have.trim() == key {
                        let _ = log.emit_line(&format!("  {m} ({v}): unchanged, kept"));
                        continue;
                    }
                }
            }
            let _ = fs::remove_file(&kf);
            let st = staging_dir(&vout, &m);
            let _ = fs::remove_dir_all(&st);
            let _ = log.emit_line(&format!("  {m} ({v}): rewriting"));
            let t0 = Instant::now();
            let src_file = rewriter_src(src, out, &m, env)?;
            let log_path = vout.join(format!("rewrite_{m}.log"));
            let mut run_env = env.clone();
            run_env.set("DM_GAME", &g.id);
            run_env.set("DM_PATCH_VARIANT", &v);
            if in_process {
                run_env.set("DM_REWRITE_J", in_process_rewrite_workers(env).to_string());
            }
            rewrite_one_aarch64(&src_file, &st, &m, &log_path, &run_env, log, None, cancel)?;
            cancel.check()?;
            swap_in(&vout, &m, &key)?;
            let _ = log.emit_line(&format!(
                "  {m} ({v}): done ({:.1} s)",
                t0.elapsed().as_secs_f64()
            ));
        }
    }
    Ok(())
}

/// Copy `coll/nro.tsv` into `out/nro.tsv` atomically, or remove it if absent.
pub fn place_nros(coll: Option<&Path>, out: &Path) -> Result<()> {
    let dst = out.join("nro.tsv");
    let Some(src) = coll.map(|d| d.join("nro.tsv")).filter(|p| p.is_file()) else {
        let _ = fs::remove_file(&dst);
        return Ok(());
    };
    let tmp = out.join("nro.tsv.partial");
    fs::copy(&src, &tmp).map_err(|e| PolarError::io(tmp.display().to_string(), e))?;
    fs::rename(&tmp, &dst).map_err(|e| PolarError::io(dst.display().to_string(), e))?;
    Ok(())
}

/// Report any NRO listed in `out/nro.tsv` whose rewrite outputs are incomplete.
pub fn unfinished_nros(out: &Path) -> Vec<String> {
    let mut gaps = Vec::new();
    for n in pack_nros(out) {
        let missing: Vec<String> = [format!("{n}.patched.bin"), format!("{n}.android.key")]
            .into_iter()
            .filter(|f| !out.join(f).is_file())
            .collect();
        if !missing.is_empty() {
            gaps.push(format!("{n} ({} missing)", missing.join(" and ")));
        }
    }
    gaps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_process_rewrite_workers_respects_explicit_env() {
        let empty = EnvOverlay::empty();
        assert_eq!(in_process_rewrite_workers(&empty), 1);

        let mut env4 = EnvOverlay::empty();
        env4.set("DM_REWRITE_J", "4");
        assert_eq!(in_process_rewrite_workers(&env4), 4);

        let mut env_bad = EnvOverlay::empty();
        env_bad.set("DM_REWRITE_J", "0");
        assert_eq!(in_process_rewrite_workers(&env_bad), 1);

        env_bad.set("DM_REWRITE_J", "abc");
        assert_eq!(in_process_rewrite_workers(&env_bad), 1);
    }
}
