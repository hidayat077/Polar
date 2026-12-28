//! Hybrid tool router for `libnxpack.so`.
//!
//! Routes the 5 shader-pipeline tools and `scripts/pack_android.py` natively into
//! Rust (`polar-shader-split`, `polar-vk-build`, and `polar-nso-rewrite`) without
//! loading CPython, while keeping the lazy CPython 3.14 fallback in [`crate::python`]
//! for any remaining unported scripts until Phase 6 cutover.

use std::ffi::{CString, OsString};
use std::path::{Path, PathBuf};

use polar_core::{CancelToken, EnvOverlay, LogSink, PolarError, Result, EXIT_INTERRUPTED, EXIT_OK};
use polar_shader_split::pipeline::{run_split, SplitArgs, LIST_SEP};

/// Routing decision for a tool path passed to `PackNative.run0` / `dm_pack_run`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutedTool {
    ShaderSplit,
    VkAndroidBuild,
    ShaderLayer,
    ShaderSample,
    ShaderSeed,
    PackAndroid,
    PythonFallback,
}

impl RoutedTool {
    /// Returns `true` when this tool executes natively in Rust without CPython.
    pub fn is_native_rust(self) -> bool {
        !matches!(self, Self::PythonFallback)
    }
}

/// Classify a repository tool path (or basename) into its Phase 4 execution target.
pub fn classify_tool(tool: &str) -> RoutedTool {
    let trimmed = tool.trim();
    let basename = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    match basename {
        "shader_split.py" => RoutedTool::ShaderSplit,
        "vk_android_build.py" => RoutedTool::VkAndroidBuild,
        "shader_layer.py" => RoutedTool::ShaderLayer,
        "shader_sample.py" => RoutedTool::ShaderSample,
        "shader_seed.py" => RoutedTool::ShaderSeed,
        "pack_android.py" => RoutedTool::PackAndroid,
        _ => RoutedTool::PythonFallback,
    }
}

fn is_repo_root(dir: &Path) -> bool {
    dir.join("dm/gfx/tools/dmsh_chain.py").is_file() || dir.join("dm/games/game.py").is_file()
}

/// Infer the unpacked repository root (`filesDir/pack/<ver>/repo` on Android or the
/// git checkout on desktop) from `tool`'s path.
pub fn infer_repo_root(tool: &str) -> Option<PathBuf> {
    let raw = Path::new(tool);
    let abs = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(raw)
    };
    let start = abs.parent().unwrap_or(&abs);
    for anc in start.ancestors() {
        if is_repo_root(anc) {
            return Some(std::fs::canonicalize(anc).unwrap_or_else(|_| anc.to_path_buf()));
        }
    }
    None
}

/// Resolve a single path spec (supporting `<file>.nup:<inner>` virtual paths) against `base`.
fn absolutize_spec(spec: &str, base: &Path) -> String {
    if spec.is_empty() {
        return String::new();
    }
    if let Some((nup_file, rest)) = polar_core::nup::split_virtual(spec) {
        let p = Path::new(&nup_file);
        if p.is_absolute() {
            spec.to_owned()
        } else {
            format!("{}:{rest}", base.join(p).display())
        }
    } else {
        let p = Path::new(spec);
        if p.is_absolute() {
            spec.to_owned()
        } else {
            base.join(p).display().to_string()
        }
    }
}

/// Resolve a comma- or unit-separator-delimited path list used by `shader_split.py`.
fn absolutize_path_list(arg: &str, base: &Path) -> String {
    if arg.is_empty() {
        return String::new();
    }
    if arg.contains(LIST_SEP) {
        return arg
            .split(LIST_SEP)
            .map(|part| absolutize_spec(part, base))
            .collect::<Vec<_>>()
            .join(&LIST_SEP.to_string());
    }
    // Preserve filenames that literally contain commas when the path exists as-is.
    let as_single = absolutize_spec(arg, base);
    let exists_as_single = match polar_core::nup::split_virtual(&as_single) {
        Some((file, _)) => Path::new(&file).exists(),
        None => Path::new(&as_single).exists(),
    };
    if exists_as_single || !arg.contains(',') {
        return as_single;
    }
    arg.split(',')
        .map(|part| absolutize_spec(part, base))
        .collect::<Vec<_>>()
        .join(",")
}

/// Absolutize relative path arguments against `orig_cwd` before temporarily switching
/// `cwd` to the unpacked Android `repo/` directory.
pub fn absolutize_tool_args(kind: RoutedTool, args: &[String], orig_cwd: &Path) -> Vec<String> {
    let mut out = args.to_vec();
    match kind {
        RoutedTool::ShaderSplit => {
            // <romfs> <main> <pkg_dir> <map.tsv> <facts.tsv> [<pairs.tsv> [<pso_pairs.tsv> [<dlc>]]]
            for (idx, item) in out.iter_mut().enumerate() {
                if item.is_empty() {
                    continue;
                }
                *item = if matches!(idx, 0 | 1 | 7) {
                    absolutize_path_list(item, orig_cwd)
                } else {
                    absolutize_spec(item, orig_cwd)
                };
            }
        }
        RoutedTool::VkAndroidBuild => {
            if out.len() >= 4
                && out[0] == "--target"
                && matches!(out[1].as_str(), "vulkan" | "android")
            {
                out[2] = absolutize_spec(&out[2], orig_cwd);
                out[3] = absolutize_spec(&out[3], orig_cwd);
            } else if out.len() == 2 && out[0] == "--check" {
                out[1] = absolutize_spec(&out[1], orig_cwd);
            } else if out.first().map(String::as_str) == Some("--publish-delta") {
                for item in out.iter_mut().skip(1) {
                    *item = absolutize_spec(item, orig_cwd);
                }
            }
        }
        RoutedTool::ShaderLayer => {
            let mut i = 0;
            while i < out.len() {
                if matches!(out[i].as_str(), "--root" | "--work" | "--kept") && i + 1 < out.len() {
                    out[i + 1] = absolutize_spec(&out[i + 1], orig_cwd);
                    i += 2;
                } else {
                    i += 1;
                }
            }
        }
        RoutedTool::ShaderSample => {
            let mut i = 0;
            while i < out.len() {
                if matches!(out[i].as_str(), "--pack" | "--work" | "--romfs" | "--main")
                    && i + 1 < out.len()
                {
                    out[i + 1] = if matches!(out[i].as_str(), "--romfs" | "--main") {
                        absolutize_path_list(&out[i + 1], orig_cwd)
                    } else {
                        absolutize_spec(&out[i + 1], orig_cwd)
                    };
                    i += 2;
                } else {
                    i += 1;
                }
            }
        }
        RoutedTool::ShaderSeed => {
            let mut i = 0;
            while i < out.len() {
                if matches!(out[i].as_str(), "--root" | "--first" | "--romfs" | "--main")
                    && i + 1 < out.len()
                {
                    out[i + 1] = if matches!(out[i].as_str(), "--romfs" | "--main") {
                        absolutize_path_list(&out[i + 1], orig_cwd)
                    } else {
                        absolutize_spec(&out[i + 1], orig_cwd)
                    };
                    i += 2;
                } else {
                    i += 1;
                }
            }
        }
        RoutedTool::PackAndroid => {
            let mut i = 0;
            while i < out.len() {
                match out[i].as_str() {
                    "--out" | "--shader-cache" | "--shader-pkg" | "--exefs-patches"
                        if i + 1 < out.len() =>
                    {
                        out[i + 1] = absolutize_spec(&out[i + 1], orig_cwd);
                        i += 2;
                    }
                    "--version" | "--program" | "-j" | "-J" | "--shader-python" | "--made-by"
                        if i + 1 < out.len() =>
                    {
                        i += 2;
                    }
                    flag if flag.starts_with('-') => {
                        i += 1;
                    }
                    _ => {
                        out[i] = absolutize_spec(&out[i], orig_cwd);
                        i += 1;
                    }
                }
            }
        }
        RoutedTool::PythonFallback => {}
    }
    out
}

/// RAII guard that temporarily sets the process working directory to the unpacked
/// repository root so `default_repo_root()` and `default_games_dir()` resolve profiles
/// and chain files cleanly on Android (where `:pack` starts with `cwd == /`).
pub struct CwdGuard {
    prev: Option<PathBuf>,
}

impl CwdGuard {
    pub fn enter(target: Option<&Path>) -> Self {
        let Some(dir) = target else {
            return Self { prev: None };
        };
        let Ok(cur) = std::env::current_dir() else {
            let _ = std::env::set_current_dir(dir);
            return Self { prev: None };
        };
        let cur_canon = std::fs::canonicalize(&cur).unwrap_or_else(|_| cur.clone());
        if cur_canon == dir {
            return Self { prev: None };
        }
        if std::env::set_current_dir(dir).is_ok() {
            Self { prev: Some(cur) }
        } else {
            Self { prev: None }
        }
    }
}

impl Drop for CwdGuard {
    fn drop(&mut self) {
        if let Some(prev) = self.prev.take() {
            let _ = std::env::set_current_dir(prev);
        }
    }
}

/// RAII guard that applies per-run `KEY=VALUE` pairs to the process environment while
/// a serialized tool runs (so native FFI helpers like `libdmsh_xlate.so`,
/// `libSPIRV-Tools-shared.so`, `OodleService` sockets, and `DM_NUP_FD` consumers reading
/// `getenv` see the run's overlay) and restores every touched key on drop (including unwind).
pub struct ProcessEnvGuard {
    saved: Vec<(CString, Option<OsString>)>,
}

impl ProcessEnvGuard {
    pub fn apply(env_pairs: &[String]) -> Self {
        let mut saved: Vec<(CString, Option<OsString>)> = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for raw in env_pairs {
            let (key, val) = match raw.split_once('=') {
                Some((k, v)) => (k, v),
                None => (raw.as_str(), ""),
            };
            if key.is_empty() {
                continue;
            }
            let Ok(key_c) = CString::new(key) else {
                continue;
            };
            let Ok(val_c) = CString::new(val) else {
                continue;
            };
            if seen.insert(key.to_owned()) {
                saved.push((key_c.clone(), std::env::var_os(key)));
            }
            // SAFETY: Tool execution is strictly serialized by `RUN_SERIALIZE` in
            // `runtime.rs`, and `ProcessEnvGuard` runs before any worker threads are
            // spawned and drops only after all tool threads have finished.
            unsafe {
                libc::setenv(key_c.as_ptr(), val_c.as_ptr(), 1);
            }
        }

        Self { saved }
    }
}

impl Drop for ProcessEnvGuard {
    fn drop(&mut self) {
        for (key_c, prev) in self.saved.drain(..).rev() {
            match prev.and_then(|v| CString::new(v.to_string_lossy().as_bytes()).ok()) {
                Some(val_c) => {
                    // SAFETY: Serialized by `RUN_SERIALIZE` after all tool work has joined.
                    unsafe {
                        libc::setenv(key_c.as_ptr(), val_c.as_ptr(), 1);
                    }
                }
                None => {
                    // SAFETY: Serialized by `RUN_SERIALIZE` after all tool work has joined.
                    unsafe {
                        libc::unsetenv(key_c.as_ptr());
                    }
                }
            }
        }
    }
}

fn dispatch_shader_split(
    args: &[String],
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<i32> {
    if args.len() < 5 || args.len() > 8 {
        return Err(PolarError::InvalidInput(
            "usage: shader_split.py <romfs> <main> <pkg_dir> <map.tsv> <facts.tsv> [<pairs.tsv> [<pso_pairs.tsv> [<dlc>]]]"
                .to_owned(),
        ));
    }
    let split_args = SplitArgs {
        romfs_list: args[0].clone(),
        main_list: args[1].clone(),
        pkg_dir: PathBuf::from(&args[2]),
        map_out: PathBuf::from(&args[3]),
        facts_out: PathBuf::from(&args[4]),
        pairs_out: args.get(5).filter(|s| !s.is_empty()).map(PathBuf::from),
        pso_out: args.get(6).filter(|s| !s.is_empty()).map(PathBuf::from),
        dlc_list: args.get(7).filter(|s| !s.is_empty()).cloned(),
    };
    run_split(&split_args, env, log, cancel)?;
    Ok(EXIT_OK)
}

/// Execute one of the 5 Rust-native tools in-process with `EnvOverlay`, `LogSink`,
/// `CancelToken`, process-env overlay/restore, and repository root `cwd` handling.
pub fn run_rust_tool(
    kind: RoutedTool,
    tool: &str,
    args: &[String],
    env_pairs: &[String],
    log: &LogSink,
    cancel: &CancelToken,
) -> i32 {
    let orig_cwd = std::env::current_dir().ok();
    let repo_root = infer_repo_root(tool);

    let effective_args = match (orig_cwd.as_deref(), repo_root.as_deref()) {
        (Some(cwd), Some(root)) => {
            let cwd_canon = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
            if cwd_canon != root {
                absolutize_tool_args(kind, args, cwd)
            } else {
                args.to_vec()
            }
        }
        _ => args.to_vec(),
    };

    let _env_guard = ProcessEnvGuard::apply(env_pairs);
    let _cwd_guard = CwdGuard::enter(repo_root.as_deref());
    let env = EnvOverlay::from_process_with_pairs(env_pairs);

    if cancel.is_cancelled() {
        let _ = log.emit_interrupted();
        return EXIT_INTERRUPTED;
    }

    let result = match kind {
        RoutedTool::ShaderSplit => dispatch_shader_split(&effective_args, &env, log, cancel),
        RoutedTool::VkAndroidBuild => polar_vk_build::run_cli(&effective_args, &env, log, cancel),
        RoutedTool::ShaderLayer => {
            polar_vk_build::layer::run_cli(&effective_args, &env, log, cancel)
        }
        RoutedTool::ShaderSample => {
            polar_vk_build::sample::run_cli(&effective_args, &env, log, cancel)
        }
        RoutedTool::ShaderSeed => polar_vk_build::seed::run_cli(&effective_args, &env, log, cancel),
        RoutedTool::PackAndroid => {
            let cb = crate::pack_callbacks::AndroidPackCallbacks;
            polar_nso_rewrite::pack_android::run_cli_with_callbacks(
                &effective_args,
                &cb,
                &env,
                log,
                cancel,
            )
        }
        RoutedTool::PythonFallback => Err(PolarError::InvalidInput(format!(
            "internal router error: {tool} is not a Rust-native tool"
        ))),
    };

    match result {
        Ok(code) => {
            if code == EXIT_INTERRUPTED {
                let _ = log.emit_interrupted();
            }
            code
        }
        Err(err) => {
            if err.is_interrupted() {
                let _ = log.emit_interrupted();
                EXIT_INTERRUPTED
            } else {
                let _ = log.emit_red(&err.to_string());
                err.exit_code()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_tool_routes_five_shader_tools_to_rust_and_others_to_python() {
        assert_eq!(
            classify_tool("/data/user/0/dev.nxnative.android.exp/files/pack/0123456789abcdef/repo/dm/gfx/tools/shader_split.py"),
            RoutedTool::ShaderSplit
        );
        assert_eq!(
            classify_tool("dm/gfx/tools/vk_android_build.py"),
            RoutedTool::VkAndroidBuild
        );
        assert_eq!(
            classify_tool("dm/gfx/tools/shader_layer.py"),
            RoutedTool::ShaderLayer
        );
        assert_eq!(
            classify_tool("dm/gfx/tools/shader_sample.py"),
            RoutedTool::ShaderSample
        );
        assert_eq!(classify_tool("shader_seed.py"), RoutedTool::ShaderSeed);

        assert!(RoutedTool::ShaderSplit.is_native_rust());
        assert!(RoutedTool::VkAndroidBuild.is_native_rust());
        assert!(RoutedTool::ShaderLayer.is_native_rust());
        assert!(RoutedTool::ShaderSample.is_native_rust());
        assert!(RoutedTool::ShaderSeed.is_native_rust());
        assert!(RoutedTool::PackAndroid.is_native_rust());

        for native_pack in [
            "scripts/pack_android.py",
            "/data/user/0/dev.nxnative.android.exp/files/pack/0123456789abcdef/repo/scripts/pack_android.py",
        ] {
            let routed = classify_tool(native_pack);
            assert_eq!(routed, RoutedTool::PackAndroid, "tool={native_pack:?}");
            assert!(routed.is_native_rust());
        }

        for py in ["dm/tools/patch_nso.py", "/tmp/custom_tool.py", ""] {
            let routed = classify_tool(py);
            assert_eq!(routed, RoutedTool::PythonFallback, "tool={py:?}");
            assert!(!routed.is_native_rust());
        }
    }

    #[test]
    fn absolutize_tool_args_preserves_virtual_nup_specs_and_flags() {
        let base = Path::new("/work/dir");

        let split = absolutize_tool_args(
            RoutedTool::ShaderSplit,
            &[
                "game.nup:update/0/romfs".to_owned(),
                "/abs/main".to_owned(),
                "out/pkg".to_owned(),
                "out/map.tsv".to_owned(),
                "out/facts.tsv".to_owned(),
            ],
            base,
        );
        assert_eq!(split[0], "/work/dir/game.nup:update/0/romfs");
        assert_eq!(split[1], "/abs/main");
        assert_eq!(split[2], "/work/dir/out/pkg");

        let vk = absolutize_tool_args(
            RoutedTool::VkAndroidBuild,
            &[
                "--target".to_owned(),
                "vulkan".to_owned(),
                "pkg".to_owned(),
                "lib".to_owned(),
                "0123456789abcdef".to_owned(),
            ],
            base,
        );
        assert_eq!(vk[2], "/work/dir/pkg");
        assert_eq!(vk[3], "/work/dir/lib");
        assert_eq!(vk[4], "0123456789abcdef");

        let sample = absolutize_tool_args(
            RoutedTool::ShaderSample,
            &[
                "--game".to_owned(),
                "01005270232F2000".to_owned(),
                "--pack".to_owned(),
                "pack".to_owned(),
                "--romfs".to_owned(),
                "game.nup:base/romfs".to_owned(),
            ],
            base,
        );
        assert_eq!(sample[1], "01005270232F2000");
        assert_eq!(sample[3], "/work/dir/pack");
        assert_eq!(sample[5], "/work/dir/game.nup:base/romfs");
    }

    #[test]
    fn process_env_guard_applies_and_restores_cleanly() {
        let k_new = "POLAR_PHASE4_TEST_ENV_NEW_771";
        let k_exist = "POLAR_PHASE4_TEST_ENV_EXIST_772";
        // SAFETY: Test-only unique env keys.
        unsafe {
            libc::unsetenv(CString::new(k_new).unwrap().as_ptr());
            libc::setenv(
                CString::new(k_exist).unwrap().as_ptr(),
                CString::new("before").unwrap().as_ptr(),
                1,
            );
        }

        {
            let _g =
                ProcessEnvGuard::apply(&[format!("{k_new}=hello"), format!("{k_exist}=during")]);
            assert_eq!(std::env::var(k_new).ok().as_deref(), Some("hello"));
            assert_eq!(std::env::var(k_exist).ok().as_deref(), Some("during"));
        }

        assert!(std::env::var(k_new).is_err());
        assert_eq!(std::env::var(k_exist).ok().as_deref(), Some("before"));

        // SAFETY: Cleanup test-only unique env key.
        unsafe {
            libc::unsetenv(CString::new(k_exist).unwrap().as_ptr());
        }
    }
}
