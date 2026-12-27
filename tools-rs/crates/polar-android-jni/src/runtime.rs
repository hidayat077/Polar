//! Packer runtime state, cooperative cancellation, and panic-safe FFI wrapper.

use std::any::Any;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Mutex;

use polar_core::{CancelToken, EnvOverlay, LogSink, EXIT_ERR, EXIT_INTERRUPTED, EXIT_OK};

use crate::affinity;

/// Phase 0 diagnostic emitted by `run0` until hybrid routing lands in Phase 4.
pub const PHASE0_UNROUTED_MSG: &str =
    "polar-android-jni: tool routing not enabled yet (Phase 0 skeleton)";

static INIT_STATE: Mutex<bool> = Mutex::new(false);
static RUN_SERIALIZE: Mutex<()> = Mutex::new(());
static ACTIVE_CANCEL: Mutex<Option<CancelToken>> = Mutex::new(None);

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

/// RAII guard that registers a `CancelToken` as the active run and always clears
/// it on drop (including during unwind).
struct ActiveRunGuard;

impl ActiveRunGuard {
    fn install(token: CancelToken) -> Self {
        let mut slot = match ACTIVE_CANCEL.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        *slot = Some(token);
        Self
    }
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        let mut slot = match ACTIVE_CANCEL.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        *slot = None;
    }
}

/// Core implementation of `PackNative.init0(pythonHome)`.
pub fn init_packer(python_home: &str) -> i32 {
    affinity::pin_fast_cores();
    let mut started = match INIT_STATE.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if *started {
        return EXIT_OK;
    }
    if python_home.is_empty() {
        eprintln!("[RED] dm_pack_init: empty python home");
        return -1;
    }
    *started = true;
    EXIT_OK
}

/// Core implementation of `PackNative.interrupt0()`.
///
/// Signals the currently running tool's `CancelToken` and returns `1` if a tool
/// is active, or `0` when no tool is running.
pub fn interrupt_packer() -> i32 {
    let slot = match ACTIVE_CANCEL.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some(token) = slot.as_ref() {
        token.cancel();
        1
    } else {
        0
    }
}

/// Core implementation of `PackNative.run0(tool, args, env, logPath)` (Phase 0 skeleton).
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
    affinity::pin_fast_cores();

    let log_sink = match log_path.filter(|p| !p.is_empty()) {
        Some(path) => match LogSink::open(path) {
            Ok(sink) => Some(sink),
            Err(err) => {
                eprintln!("[RED] {err}");
                return EXIT_ERR;
            }
        },
        None => None,
    };

    let cancel = CancelToken::new();
    let _active_guard = ActiveRunGuard::install(cancel.clone());

    catch_ffi(log_sink.as_ref(), EXIT_ERR, || {
        // Parse per-run environment overlay without mutating process env.
        let _env = EnvOverlay::from_process_with_pairs(env_pairs);

        if cancel.is_cancelled() {
            if let Some(sink) = log_sink.as_ref() {
                let _ = sink.emit_interrupted();
            } else {
                eprintln!("[dm_pack] interrupted");
            }
            return EXIT_INTERRUPTED;
        }

        let note = format!(
            "[polar-android-jni] phase 0 skeleton received tool={tool:?} argc={} envc={}",
            args.len(),
            env_pairs.len()
        );
        if let Some(sink) = log_sink.as_ref() {
            let _ = sink.emit_line(&note);
            let _ = sink.emit_red(PHASE0_UNROUTED_MSG);
        } else {
            eprintln!("{note}");
            eprintln!("[RED] {PHASE0_UNROUTED_MSG}");
        }

        EXIT_ERR
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn interrupt_returns_zero_when_idle_and_one_when_active() {
        // Hold RUN_SERIALIZE so parallel tests cannot collide on ACTIVE_CANCEL.
        let _run_guard = RUN_SERIALIZE.lock().unwrap();
        assert_eq!(interrupt_packer(), 0);

        let tok = CancelToken::new();
        {
            let _active = ActiveRunGuard::install(tok.clone());
            assert!(!tok.is_cancelled());
            assert_eq!(interrupt_packer(), 1);
            assert!(tok.is_cancelled());
        }
        assert_eq!(interrupt_packer(), 0);
    }

    #[test]
    fn phase0_run_packer_writes_red_message_and_returns_exit_err() {
        let log_file = std::env::temp_dir().join(format!(
            "polar_jni_run0_test_{}_{}.log",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let rc = run_packer(
            "dm/gfx/tools/shader_split.py",
            &["--help".to_owned()],
            &["DM_GAME=01005270232F2000".to_owned()],
            Some(log_file.to_str().unwrap()),
        );
        assert_eq!(rc, EXIT_ERR);

        let logged = std::fs::read_to_string(&log_file).unwrap();
        assert!(logged.contains(&format!("[RED] {PHASE0_UNROUTED_MSG}")));

        let _ = std::fs::remove_file(&log_file);
    }
}
