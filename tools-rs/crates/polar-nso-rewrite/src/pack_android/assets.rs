//! Guest Vulkan bank checks, cheat placement, `scene_res` overlays, shader library
//! staging, and packer commit lookup for `pack_android`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use polar_core::game::Game;
use polar_core::{nup, CancelToken, EnvOverlay, LogSink, PolarError, Result};
use sha2::{Digest, Sha256};

use crate::pack_android::keys::hex_lower;
use crate::pack_android::{PackCallbacks, PackOptions};
use crate::scene_res;

pub const VK_LIB: &str = "dmsh_vk.lib";
pub const VK_PREFIX: &str = "v-";
pub const STAMP_FILE: &str = "inputs.tsv";
const COPY_CHUNK: usize = 8 * 1024 * 1024;

/// Verify `guest_vulkan` or `guest_spirv` declarations against rewritten `main.patched.bin`.
pub fn verified_guest_bank(
    g: &Game,
    out: &Path,
    main_id: Option<&str>,
    log: &LogSink,
) -> Result<bool> {
    let vk = g.values("guest_vulkan");
    if !vk.is_empty() {
        let Some(main_id) = main_id else {
            return Err(PolarError::InvalidInput(
                "guest_vulkan does not identify the rewritten main build".to_owned(),
            ));
        };
        if vk.len() != 1 || vk[0].len() != 1 || vk[0][0] != main_id {
            return Err(PolarError::InvalidInput(
                "guest_vulkan does not identify the rewritten main build".to_owned(),
            ));
        }
        let _ = log.emit_line(&format!(
            "guest Vulkan: main build {main_id} draws with its own SPIR-V (RomFS), no NVN shader library"
        ));
        return Ok(true);
    }

    let rows = g.values("guest_spirv");
    if rows.is_empty() {
        return Ok(false);
    }
    let Some(main_id) = main_id else {
        return Err(PolarError::InvalidInput(
            "guest_spirv does not identify the rewritten main build".to_owned(),
        ));
    };
    if rows.len() != 1 || rows[0].len() != 4 || rows[0][0] != main_id {
        return Err(PolarError::InvalidInput(
            "guest_spirv does not identify the rewritten main build".to_owned(),
        ));
    }
    let at = usize::from_str_radix(&rows[0][1], 16).map_err(|_| {
        PolarError::InvalidInput("guest_spirv offset and length must be hexadecimal".to_owned())
    })?;
    let mut size = usize::from_str_radix(&rows[0][2], 16).map_err(|_| {
        PolarError::InvalidInput("guest_spirv offset and length must be hexadecimal".to_owned())
    })?;
    let want = &rows[0][3];
    let main_path = out.join("main.patched.bin");
    let meta =
        fs::metadata(&main_path).map_err(|e| PolarError::io(main_path.display().to_string(), e))?;
    if size == 0 || at.saturating_add(size) > meta.len() as usize {
        return Err(PolarError::InvalidInput(
            "guest_spirv bank is outside the rewritten main".to_owned(),
        ));
    }
    let mut f =
        File::open(&main_path).map_err(|e| PolarError::io(main_path.display().to_string(), e))?;
    use std::io::Seek;
    f.seek(std::io::SeekFrom::Start(at as u64))
        .map_err(|e| PolarError::io(main_path.display().to_string(), e))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    while size > 0 {
        let want_read = size.min(buf.len());
        let n = f
            .read(&mut buf[..want_read])
            .map_err(|e| PolarError::io(main_path.display().to_string(), e))?;
        if n == 0 {
            return Err(PolarError::InvalidInput(
                "short read in guest_spirv bank".to_owned(),
            ));
        }
        h.update(&buf[..n]);
        size -= n;
    }
    let got = hex_lower(&h.finalize());
    if got != *want {
        return Err(PolarError::InvalidInput(
            "guest_spirv bank differs from the registered build".to_owned(),
        ));
    }
    let _ = log.emit_line(&format!(
        "guest Vulkan: verified embedded SPIR-V bank in main (SHA-256 {want})"
    ));
    Ok(true)
}

/// Copy profile cheat files into `<out>/cheats/` and remove stale ones.
pub fn place_cheats(g: &Game, out: &Path, log: &LogSink) -> Result<()> {
    let files = g.cheats()?;
    let d = out.join("cheats");
    if !files.is_empty() {
        fs::create_dir_all(&d).map_err(|e| PolarError::io(d.display().to_string(), e))?;
    }
    let mut keep = BTreeSet::new();
    let mut names = Vec::with_capacity(files.len());
    for f in &files {
        let fname = f.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
            PolarError::InvalidInput(format!("invalid cheat path {}", f.display()))
        })?;
        keep.insert(fname.to_owned());
        names.push(fname.to_owned());
        let tmp = d.join(format!("{fname}.partial"));
        fs::copy(f, &tmp).map_err(|e| PolarError::io(tmp.display().to_string(), e))?;
        fs::rename(&tmp, d.join(fname))
            .map_err(|e| PolarError::io(d.join(fname).display().to_string(), e))?;
    }
    if d.is_dir() {
        if let Ok(rd) = fs::read_dir(&d) {
            for entry in rd.flatten() {
                if let Some(n) = entry.file_name().to_str() {
                    if !keep.contains(n) {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
        }
        if files.is_empty() {
            let _ = fs::remove_dir(&d);
        }
    }
    if !names.is_empty() {
        let _ = log.emit_line(&format!(
            "cheats: {} into {}",
            names.join(", "),
            d.display()
        ));
    }
    Ok(())
}

/// Build `scene_res` overlays for profiles with `scene_scale_palette` rows.
pub fn scene_overlays(
    g: &Game,
    romfs_spec: &str,
    out: &Path,
    env: &EnvOverlay,
    log: &LogSink,
) -> Vec<(String, String)> {
    let d = out.join("scene_res");
    if g.values("scene_scale_palette").is_empty() {
        let _ = fs::remove_dir_all(&d);
        return Vec::new();
    }
    let _ = log.emit_stage("writing the scene resolution overlays");
    let names: BTreeSet<String> = match scene_res::presets(g) {
        Ok(ps) => ps.into_iter().map(|p| p.name).collect(),
        Err(err) => {
            let _ = log.emit_red(&format!("scene resolution overlays not made: {err}"));
            let _ = fs::remove_dir_all(&d);
            return Vec::new();
        }
    };
    if d.is_dir() {
        if let Ok(rd) = fs::read_dir(&d) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    if let Some(n) = entry.file_name().to_str() {
                        if !names.contains(n) {
                            let _ = fs::remove_dir_all(&p);
                        }
                    }
                }
            }
        }
    }
    match scene_res::make(romfs_spec, &d, g, None, env) {
        Ok(made) => made
            .into_iter()
            .map(|(name, ..)| {
                let rel = format!("scene_res/{name}");
                (name, rel)
            })
            .collect(),
        Err(err) => {
            let _ = log.emit_red(&format!("scene resolution overlays not made: {err}"));
            let _ = fs::remove_dir_all(&d);
            Vec::new()
        }
    }
}

/// Resolve the packer commit: `git -C <repo> rev-parse --short=12 HEAD`, else
/// `DM_PACKER_COMMIT`, else `"unknown"`.
pub fn packer_commit(repo: &Path, env: &EnvOverlay) -> String {
    if repo.join(".git").exists() {
        if let Ok(out) = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["rev-parse", "--short=12", "HEAD"])
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !s.is_empty() {
                    return s;
                }
            }
        }
    }
    env.get_non_empty("DM_PACKER_COMMIT")
        .unwrap_or("unknown")
        .to_owned()
}

pub fn work_dir(out: &Path, app: u64) -> PathBuf {
    let want = format!("{app:016X}-work");
    let parent = out.parent().unwrap_or(out);
    if parent
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(&want))
    {
        parent.to_path_buf()
    } else {
        parent.join(want)
    }
}

pub fn read_stamp(lib_dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let p = lib_dir.join(STAMP_FILE);
    if let Ok(text) = fs::read_to_string(&p) {
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('\t') {
                out.insert(k.to_owned(), v.to_owned());
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    // Fallback: read game and inputs from the 72-byte `dmsh_vk.lib` header.
    let lib = lib_dir.join(VK_LIB);
    if let Ok(mut f) = File::open(&lib) {
        let mut h = [0u8; 72];
        if f.read_exact(&mut h).is_ok() {
            let game = String::from_utf8_lossy(&h[40..56])
                .trim_end_matches('\0')
                .to_owned();
            let inputs = String::from_utf8_lossy(&h[56..72])
                .trim_end_matches('\0')
                .to_owned();
            out.insert("game".to_owned(), game);
            out.insert("inputs".to_owned(), inputs);
        }
    }
    out
}

pub fn write_stamp(lib_dir: &Path, game_id: &str, inputs: &str) -> Result<()> {
    let text = format!("game\t{game_id}\ninputs\t{inputs}\n");
    let dst = lib_dir.join(STAMP_FILE);
    crate::pack_android::keys::write_lf_atomic(&dst, &text)
}

pub fn map_keys(path: &Path) -> Result<BTreeSet<String>> {
    let text =
        fs::read_to_string(path).map_err(|e| PolarError::io(path.display().to_string(), e))?;
    Ok(text
        .lines()
        .filter_map(|line| {
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() > 4 && cols[0].ends_with(".bin") {
                Some(cols[3].to_owned())
            } else {
                None
            }
        })
        .collect())
}

pub fn no_nvn_shaders(g: &Game) -> bool {
    let note = g.get_or("shader_note", "");
    note.to_ascii_lowercase().contains("no nvn shaders")
        || g.dir.join("vk_capture.tsv").is_file()
        || g.dir.join("gl_capture.tsv").is_file()
}

pub fn require_shaders(g: &Game) -> Result<()> {
    let f = g.dir.join("shader_map.tsv");
    if f.is_file() && map_keys(&f)?.is_empty() && !no_nvn_shaders(g) {
        return Err(PolarError::InvalidInput(format!(
            "the profile {} has no shader in its shader_map.tsv, and does not say that the game has none: its shader library would be empty, and the game could not draw. --no-shaders packs the code alone",
            g.id
        )));
    }
    Ok(())
}

pub fn same_copy(src: &Path, dst: &Path) -> bool {
    let (Ok(sm), Ok(dm)) = (fs::metadata(src), fs::metadata(dst)) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if sm.dev() == dm.dev() && sm.ino() == dm.ino() {
            return true;
        }
    }
    if sm.len() != dm.len() {
        return false;
    }
    if sm.len() > (1 << 20) {
        return true;
    }
    matches!((fs::read(src), fs::read(dst)), (Ok(a), Ok(b)) if a == b)
}

struct CopyProgress<'a> {
    total: u64,
    last: Instant,
    what: &'a str,
    log: &'a LogSink,
    cancel: &'a CancelToken,
}

impl CopyProgress<'_> {
    fn maybe_report(&mut self, done: u64) {
        if self.last.elapsed().as_millis() >= 500 {
            let _ = self.log.emit_stage(&format!(
                "{}: {} of {} MB",
                self.what,
                done >> 20,
                self.total >> 20
            ));
            self.last = Instant::now();
        }
    }
}

fn copy_read_write_loop(
    input: &mut File,
    output: &mut File,
    src: &Path,
    dst: &Path,
    mut done: u64,
    progress: &mut CopyProgress<'_>,
) -> Result<()> {
    let mut buf = vec![0u8; COPY_CHUNK];
    loop {
        if progress.cancel.is_cancelled() {
            return Err(PolarError::Interrupted);
        }
        let n = input
            .read(&mut buf)
            .map_err(|e| PolarError::io(src.display().to_string(), e))?;
        if n == 0 {
            break;
        }
        output
            .write_all(&buf[..n])
            .map_err(|e| PolarError::io(dst.display().to_string(), e))?;
        done += n as u64;
        progress.maybe_report(done);
    }
    Ok(())
}

/// Try kernel-side `copy_file_range` in 8 MiB chunks via raw `libc::syscall` (bionic NDK API 31
/// does not export `libc::copy_file_range`). Returns `Ok(Ok(done))` when EOF is reached or
/// `Ok(Err(done))` when the caller should fall back to userspace `read`/`write` starting from the
/// current file offsets.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn try_copy_file_range(
    input: &File,
    output: &File,
    dst: &Path,
    progress: &mut CopyProgress<'_>,
) -> Result<std::result::Result<u64, u64>> {
    use std::os::fd::AsRawFd;

    let in_fd = input.as_raw_fd();
    let out_fd = output.as_raw_fd();
    let mut done = 0u64;
    loop {
        if progress.cancel.is_cancelled() {
            return Err(PolarError::Interrupted);
        }
        // SAFETY: `in_fd` and `out_fd` are live open descriptors borrowed from `input`/`output`;
        // passing NULL offsets instructs the kernel to advance each file's own offset.
        let rc = unsafe {
            libc::syscall(
                libc::SYS_copy_file_range,
                in_fd,
                std::ptr::null_mut::<libc::loff_t>(),
                out_fd,
                std::ptr::null_mut::<libc::loff_t>(),
                COPY_CHUNK,
                0usize,
            )
        };
        if rc > 0 {
            done += rc as u64;
            progress.maybe_report(done);
            continue;
        }
        if rc == 0 {
            return Ok(if done >= progress.total {
                Ok(done)
            } else {
                Err(done)
            });
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        if matches!(
            err.raw_os_error(),
            Some(libc::EXDEV | libc::ENOSYS | libc::EOPNOTSUPP | libc::EINVAL | libc::EPERM)
        ) {
            return Ok(Err(done));
        }
        return Err(PolarError::io(dst.display().to_string(), err));
    }
}

pub fn copy_counted(
    src: &Path,
    dst: &Path,
    what: &str,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<()> {
    let total = fs::metadata(src)
        .map_err(|e| PolarError::io(src.display().to_string(), e))?
        .len();
    let _ = log.emit_stage(&format!("{what}: 0 of {} MB", total >> 20));
    let mut input = File::open(src).map_err(|e| PolarError::io(src.display().to_string(), e))?;
    let mut output = File::create(dst).map_err(|e| PolarError::io(dst.display().to_string(), e))?;
    let mut progress = CopyProgress {
        total,
        last: Instant::now(),
        what,
        log,
        cancel,
    };

    let copied = {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            match try_copy_file_range(&input, &output, dst, &mut progress) {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(done)) => {
                    copy_read_write_loop(&mut input, &mut output, src, dst, done, &mut progress)
                }
                Err(e) => Err(e),
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            copy_read_write_loop(&mut input, &mut output, src, dst, 0, &mut progress)
        }
    };

    if let Err(e) = copied {
        drop(output);
        let _ = fs::remove_file(dst);
        return Err(e);
    }
    output
        .flush()
        .map_err(|e| PolarError::io(dst.display().to_string(), e))?;
    Ok(())
}

/// Stage `dmsh_vk.lib` via a same-filesystem `hard_link` when possible (keeping `src` intact for
/// retry recovery), falling back to `copy_counted` on `EXDEV`/`EPERM` (e.g., Android FUSE).
fn stage_vk_lib(
    src: &Path,
    dst: &Path,
    tmp: &Path,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<()> {
    let _ = fs::remove_file(tmp);
    if fs::hard_link(src, tmp).is_ok() {
        let _ = log.emit_line(&format!(
            "shaders: hard-linked {} -> {}",
            src.display(),
            dst.display()
        ));
    } else {
        copy_counted(
            src,
            tmp,
            "copying the shader library into the pack",
            log,
            cancel,
        )?;
    }
    Ok(())
}

/// Stage `shaders/v-<DMSH_VK_CHAIN>/` into `out` from cache (building via `cb` when absent/stale).
#[allow(clippy::too_many_arguments)]
pub fn pack_shaders(
    opts: &PackOptions,
    g: &Game,
    work: &Path,
    out: &Path,
    romfs_spec: &str,
    exe_spec: &str,
    aoc: &[String],
    collected_nros: Option<&Path>,
    cb: &dyn PackCallbacks,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<Option<PathBuf>> {
    require_shaders(g)?;
    let v = cb.vk_chain(&opts.repo_root, env)?;
    let name = format!("{VK_PREFIX}{v}");
    let cache = opts
        .shader_cache
        .clone()
        .unwrap_or_else(|| work.join("android-shaders/lib"));
    let lib = cache.join(&name);
    let dst = out.join("shaders").join(&name);
    let _ = log.emit_stage("checking the shader library");
    let want_inputs = cb.game_inputs(g)?;
    let cur_stamp = read_stamp(&lib);
    let is_current = lib.join(VK_LIB).is_file()
        && cur_stamp.get("game").map(String::as_str) == Some(g.id.as_str())
        && cur_stamp.get("inputs").map(String::as_str) == Some(want_inputs.as_str());

    if !is_current {
        if opts.optional_shaders {
            let _ = log.emit_line(&format!(
                "shaders: no current library in {} (--optional-shaders): the pack is made without one; the game builds its shaders at run time, or the shaders step makes the whole set",
                cache.display()
            ));
            return Ok(None);
        }
        if opts.in_process {
            return Err(PolarError::InvalidInput(format!(
                "no current shader library {}: --in-process does not build one yet; --no-shaders packs without",
                lib.display()
            )));
        }
        let pkg = opts
            .shader_pkg
            .clone()
            .unwrap_or_else(|| work.join("android-shaders/pkg"));
        if !pkg.is_dir() {
            let main_spec = format!("{exe_spec}/main");
            cb.split_shaders(
                romfs_spec,
                &main_spec,
                &pkg,
                g,
                aoc,
                collected_nros,
                env,
                log,
                cancel,
            )?;
        }
        let swork = opts
            .shader_cache
            .as_ref()
            .and_then(|c| c.parent().map(|p| p.join("work")))
            .unwrap_or_else(|| work.join("android-shaders/work"));
        fs::create_dir_all(&swork).map_err(|e| PolarError::io(swork.display().to_string(), e))?;
        cb.vk_build(&pkg, &cache, &swork, g, opts.xlate_jobs, env, log, cancel)?;
        let st_after = read_stamp(&lib);
        if !lib.join(VK_LIB).is_file()
            || st_after.get("game").map(String::as_str) != Some(g.id.as_str())
            || st_after.get("inputs").map(String::as_str) != Some(want_inputs.as_str())
        {
            return Err(PolarError::InvalidInput(format!(
                "vk_android_build.py finished but {} is not a full library of {} with the current inputs",
                lib.display(),
                g.id
            )));
        }
        cb.warn_ondevice_failures(g, &lib, &v, log);
    } else {
        let _ = log.emit_line(&format!(
            "shaders: {} is current (game {}, inputs {want_inputs})",
            lib.display(),
            g.id
        ));
    }

    // Preserve an existing pack library that already holds strictly more shaders than `lib`.
    let dst_lib = dst.join(VK_LIB);
    if dst_lib.is_file() {
        let dst_st = read_stamp(&dst);
        let dst_current = dst_st.get("game").map(String::as_str) == Some(g.id.as_str())
            && dst_st.get("inputs").map(String::as_str) == Some(want_inputs.as_str());
        if dst_current {
            if let (Ok((ov, old_keys)), Ok((nv, new_keys))) = (
                cb.library_keys(&dst_lib),
                cb.library_keys(&lib.join(VK_LIB)),
            ) {
                if ov == nv && old_keys.len() > new_keys.len() && new_keys.is_subset(&old_keys) {
                    let _ = log.emit_line(&format!(
                        "shaders: keeping the pack's library {}: it has every shader of the new one and more",
                        dst_lib.display()
                    ));
                    return Ok(Some(dst_lib));
                }
            }
        }
    }

    fs::create_dir_all(&dst).map_err(|e| PolarError::io(dst.display().to_string(), e))?;
    if !lib.join(STAMP_FILE).is_file() {
        let st = read_stamp(&lib);
        if let (Some(gid), Some(inp)) = (st.get("game"), st.get("inputs")) {
            write_stamp(&lib, gid, inp)?;
        }
    }
    for f in [VK_LIB, STAMP_FILE] {
        let s = lib.join(f);
        let d = dst.join(f);
        if same_copy(&s, &d) {
            continue;
        }
        let tmp = dst.join(format!("{f}.partial"));
        if f == VK_LIB {
            stage_vk_lib(&s, &d, &tmp, log, cancel)?;
        } else {
            fs::copy(&s, &tmp).map_err(|e| PolarError::io(tmp.display().to_string(), e))?;
        }
        fs::rename(&tmp, &d).map_err(|e| PolarError::io(d.display().to_string(), e))?;
    }
    let _ = nup::split_virtual(""); // keep import clear across targets
    Ok(Some(dst_lib))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn stage_vk_lib_hard_links_same_fs_and_same_copy_matches() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("src.lib");
        let tmp = dir.path().join("dst.lib.partial");
        let dst = dir.path().join("dst.lib");
        let payload = b"DMVKLIB-test-payload";
        fs::write(&src, payload).unwrap();
        // A stale `.partial` must not prevent hard-linking.
        fs::write(&tmp, b"stale").unwrap();

        let log = LogSink::in_memory();
        let cancel = CancelToken::new();
        stage_vk_lib(&src, &dst, &tmp, &log, &cancel).unwrap();
        fs::rename(&tmp, &dst).unwrap();

        assert!(same_copy(&src, &dst));
        assert_eq!(fs::read(&dst).unwrap(), payload);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let sm = fs::metadata(&src).unwrap();
            let dm = fs::metadata(&dst).unwrap();
            assert_eq!((sm.dev(), sm.ino()), (dm.dev(), dm.ino()));
            assert_eq!(sm.nlink(), 2);
        }
    }

    #[test]
    fn copy_counted_and_fallback_copy_bytes_and_cancel_cleans_partial() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("src.bin");
        let dst = dir.path().join("dst.bin.partial");
        let payload: Vec<u8> = (0..128 * 1024).map(|i| (i % 251) as u8).collect();
        fs::write(&src, &payload).unwrap();

        let log = LogSink::in_memory();
        let cancel = CancelToken::new();
        copy_counted(&src, &dst, "copy test", &log, &cancel).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), payload);
        assert!(same_copy(&src, &dst));

        // Exercise the userspace read/write fallback directly.
        let fb_dst = dir.path().join("fb.bin.partial");
        let mut input = File::open(&src).unwrap();
        let mut output = File::create(&fb_dst).unwrap();
        let mut progress = CopyProgress {
            total: payload.len() as u64,
            last: Instant::now(),
            what: "fallback test",
            log: &log,
            cancel: &cancel,
        };
        copy_read_write_loop(&mut input, &mut output, &src, &fb_dst, 0, &mut progress).unwrap();
        output.flush().unwrap();
        drop(output);
        assert_eq!(fs::read(&fb_dst).unwrap(), payload);

        // Cancellation returns Interrupted and removes the `.partial` file.
        let cancelled = CancelToken::new();
        cancelled.cancel();
        let cancel_dst = dir.path().join("cancelled.bin.partial");
        let err = copy_counted(&src, &cancel_dst, "cancel test", &log, &cancelled).unwrap_err();
        assert!(err.is_interrupted(), "expected Interrupted, got {err:?}");
        assert!(!cancel_dst.exists());
    }
}
