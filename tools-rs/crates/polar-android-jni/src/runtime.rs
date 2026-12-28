//! Hybrid packer runtime state, dual-path cooperative cancellation, and panic-safe FFI wrapper.

use std::any::Any;
use std::ffi::c_ulong;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Mutex;

use polar_core::{CancelToken, LogSink, EXIT_ERR, EXIT_OK};

use crate::affinity;
use crate::python::{self, PythonRunHooks};
use crate::router::{self, RoutedTool};

static INIT_HOME: Mutex<Option<String>> = Mutex::new(None);
static RUN_SERIALIZE: Mutex<()> = Mutex::new(());
static ACTIVE_RUN: Mutex<Option<ActiveRun>> = Mutex::new(None);

enum ActiveRun {
    Rust(CancelToken),
    Python { tid: c_ulong, interrupted: bool },
}

/// Extract a human-readable panic payload message formatted for `PackService`'s `[RED]` log line.
pub fn format_panic_payload(payload: &(dyn Any + Send)) -> String {
    let detail = if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_owned()
    };
    let clean = detail.trim().replace(['\r', '\n'], " ");
    if clean.is_empty() {
        "[RED] internal panic: unknown".to_owned()
    } else {
        format!("[RED] internal panic: {clean}")
    }
}

/// Run an FFI body inside `std::panic::catch_unwind`, logging any caught panic
/// as `[RED] internal panic: ...` and returning `fallback_code`.
pub fn catch_ffi<F>(log: Option<&LogSink>, fallback_code: i32, f: F) -> i32
where
    F: FnOnce() -> i32,
{
    match panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let line = format_panic_payload(payload.as_ref());
            if let Some(sink) = log {
                let _ = sink.emit_red(&line);
            }
            eprintln!("{line}");
            fallback_code
        }
    }
}

/// RAII guard that registers a Rust `CancelToken` as the active run and always
/// clears it on drop (including during unwind).
struct ActiveRustGuard;

impl ActiveRustGuard {
    fn install(token: CancelToken) -> Self {
        let mut slot = match ACTIVE_RUN.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        *slot = Some(ActiveRun::Rust(token));
        Self
    }
}

impl Drop for ActiveRustGuard {
    fn drop(&mut self) {
        let mut slot = match ACTIVE_RUN.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        *slot = None;
    }
}

struct ActivePythonHooks;

impl PythonRunHooks for ActivePythonHooks {
    fn on_start(&self, tid: c_ulong) {
        let mut slot = match ACTIVE_RUN.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        *slot = Some(ActiveRun::Python {
            tid,
            interrupted: false,
        });
    }

    fn on_finish(&self) -> bool {
        let mut slot = match ACTIVE_RUN.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        match slot.take() {
            Some(ActiveRun::Python { interrupted, .. }) => interrupted,
            _ => false,
        }
    }
}

/// Core implementation of `PackNative.init0(pythonHome)` / `dm_pack_init(python_home)`.
///
/// Records `python_home` and pins big cores without eagerly loading or initializing
/// CPython; CPython is loaded lazily only when a non-Rust tool is invoked.
pub fn init_packer(python_home: &str) -> i32 {
    affinity::pin_fast_cores();
    let mut home = match INIT_HOME.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if home.is_some() {
        return EXIT_OK;
    }
    if python_home.is_empty() {
        eprintln!("[RED] dm_pack_init: empty python home");
        return -1;
    }
    *home = Some(python_home.to_owned());
    EXIT_OK
}

/// Core implementation of `PackNative.interrupt0()` / `dm_pack_interrupt()`.
///
/// Dual-path cooperative cancellation:
/// - If a native Rust tool is running: cancels its global [`CancelToken`] and returns `1`.
/// - If a CPython fallback tool is running: delivers an asynchronous `KeyboardInterrupt`
///   via `PyThreadState_SetAsyncExc` and returns `1` (or `0` if the tool finished first).
/// - If idle: returns `0`.
pub fn interrupt_packer() -> i32 {
    let py_tid = {
        let slot = match ACTIVE_RUN.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        match slot.as_ref() {
            Some(ActiveRun::Rust(token)) => {
                token.cancel();
                return 1;
            }
            Some(ActiveRun::Python { tid, .. }) => *tid,
            None => return 0,
        }
    };

    let sent = python::interrupt_python_thread(py_tid, || {
        let mut slot = match ACTIVE_RUN.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        match slot.as_mut() {
            Some(ActiveRun::Python { tid, interrupted }) if *tid == py_tid => {
                *interrupted = true;
                true
            }
            _ => false,
        }
    });
    i32::from(sent)
}

/// Core implementation of `PackNative.run0(tool, args, env, logPath)` / `dm_pack_run(...)`.
pub fn run_packer(
    tool: &str,
    args: &[String],
    env_pairs: &[String],
    log_path: Option<&str>,
) -> i32 {
    let _run_guard = match RUN_SERIALIZE.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };

    let python_home = {
        let home = match INIT_HOME.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        home.clone()
    };

    let Some(python_home) = python_home else {
        if let Some(p) = log_path.filter(|s| !s.is_empty()) {
            if let Ok(sink) = LogSink::open(p) {
                let _ = sink.emit_red("dm_pack_run before dm_pack_init");
            }
        }
        eprintln!("[RED] dm_pack_run before dm_pack_init");
        return -1;
    };

    affinity::pin_fast_cores();

    let kind = router::classify_tool(tool);
    if kind.is_native_rust() {
        let log_sink = match log_path.filter(|p| !p.is_empty()) {
            Some(path) => match LogSink::open(path) {
                Ok(sink) => sink,
                Err(err) => {
                    eprintln!("[RED] {err}");
                    return EXIT_ERR;
                }
            },
            None => LogSink::stdout(),
        };
        let cancel = CancelToken::new();
        let _active_guard = ActiveRustGuard::install(cancel.clone());
        catch_ffi(Some(&log_sink), EXIT_ERR, || {
            router::run_rust_tool(kind, tool, args, env_pairs, &log_sink, &cancel)
        })
    } else {
        let err_sink = log_path
            .filter(|p| !p.is_empty())
            .and_then(|p| LogSink::open(p).ok());
        catch_ffi(err_sink.as_ref(), EXIT_ERR, || {
            let hooks = ActivePythonHooks;
            python::run_python_tool(&python_home, tool, args, env_pairs, log_path, &hooks)
        })
    }
}

/// Expose `RoutedTool` classification helper for tests and callers.
pub fn classify(tool: &str) -> RoutedTool {
    router::classify_tool(tool)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn catch_ffi_captures_str_and_string_panics_into_red_log() {
        let sink = LogSink::in_memory();
        let rc = catch_ffi(Some(&sink), EXIT_ERR, || {
            panic!("synthetic boom\nsecond line");
        });
        assert_eq!(rc, EXIT_ERR);
        assert_eq!(
            sink.memory_contents().unwrap().trim(),
            "[RED] internal panic: synthetic boom second line"
        );

        let sink2 = LogSink::in_memory();
        let rc2 = catch_ffi(Some(&sink2), EXIT_ERR, || {
            panic!("{}", String::from("owned panic message"));
        });
        assert_eq!(rc2, EXIT_ERR);
        assert_eq!(
            sink2.memory_contents().unwrap().trim(),
            "[RED] internal panic: owned panic message"
        );

        let sink3 = LogSink::in_memory();
        let rc3 = catch_ffi(Some(&sink3), 0, || {
            std::panic::panic_any(42u32);
        });
        assert_eq!(rc3, 0);
        assert_eq!(
            sink3.memory_contents().unwrap().trim(),
            "[RED] internal panic: non-string panic payload"
        );
    }

    #[test]
    fn interrupt_returns_zero_when_idle_and_one_when_rust_active() {
        let _run_guard = RUN_SERIALIZE.lock().unwrap();
        assert_eq!(interrupt_packer(), 0);

        let tok = CancelToken::new();
        {
            let _active = ActiveRustGuard::install(tok.clone());
            assert!(!tok.is_cancelled());
            assert_eq!(interrupt_packer(), 1);
            assert!(tok.is_cancelled());
        }
        assert_eq!(interrupt_packer(), 0);
    }

    #[test]
    fn rust_routed_tool_runs_without_loading_cpython() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let tool = repo.join("dm/gfx/tools/vk_android_build.py");
        let tmp = tempfile::tempdir().unwrap();
        let log_file = tmp.path().join("vk.log");

        // Ensure init_packer accepts a dummy home without trying to open libpython.
        assert_eq!(init_packer("/nonexistent/python/home"), EXIT_OK);
        let rc = run_packer(
            tool.to_str().unwrap(),
            &["--version".to_owned()],
            &[],
            Some(log_file.to_str().unwrap()),
        );
        assert_eq!(rc, EXIT_OK);
        let out = std::fs::read_to_string(&log_file).unwrap();
        assert_eq!(
            out.trim().len(),
            12,
            "expected 12-hex DMSH_VK_CHAIN: {out:?}"
        );
        assert!(
            out.trim().chars().all(|c| c.is_ascii_hexdigit()),
            "expected hex chain version: {out:?}"
        );
    }

    #[test]
    fn rust_routed_shader_split_reports_red_error_on_bad_args() {
        let tmp = tempfile::tempdir().unwrap();
        let log_file = tmp.path().join("split.log");
        assert_eq!(init_packer("/nonexistent/python/home"), EXIT_OK);

        let rc = run_packer(
            "dm/gfx/tools/shader_split.py",
            &["only_one_arg".to_owned()],
            &["DM_GAME=01005270232F2000".to_owned()],
            Some(log_file.to_str().unwrap()),
        );
        assert_eq!(rc, EXIT_ERR);
        let out = std::fs::read_to_string(&log_file).unwrap();
        assert!(out.contains("[RED] "), "expected [RED] error line: {out:?}");
    }

    #[test]
    fn rust_routed_pack_android_runs_without_loading_cpython() {
        let tmp = tempfile::tempdir().unwrap();
        let log_file = tmp.path().join("pack.log");
        assert_eq!(init_packer("/nonexistent/python/home"), EXIT_OK);

        let rc = run_packer(
            "scripts/pack_android.py",
            &[tmp.path().join("missing_game").display().to_string()],
            &[],
            Some(log_file.to_str().unwrap()),
        );
        assert_eq!(rc, EXIT_ERR);
        let out = std::fs::read_to_string(&log_file).unwrap();
        assert!(out.contains("[RED] "), "expected [RED] error line: {out:?}");
        assert!(
            !out.contains("libpython"),
            "pack_android must not touch CPython: {out:?}"
        );
    }
}
