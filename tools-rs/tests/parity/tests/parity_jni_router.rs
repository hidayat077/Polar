//! Phase 4 C-ABI & hybrid router integration tests (`libnxpack.so`).
//!
//! Verifies the full lifecycle of `dm_pack_init` / `dm_pack_run` / `dm_pack_interrupt`:
//! - Uninitialized guard (`-1` + `[RED] dm_pack_run before dm_pack_init`).
//! - Native Rust routing for all 5 shader tools without loading CPython.
//! - Byte-for-byte parity on `vk_android_build.py --version` even from an external `cwd`.
//! - Process-env overlay and clean restoration across runs.
//! - Lazy `dlopen` CPython fallback (`_dm_pack.run`), `[RED]` exception formatting,
//!   and dual-path `dm_pack_interrupt()` raising `KeyboardInterrupt` (exit `130`).

use std::ffi::{c_char, c_int, CString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use nxpack::{dm_pack_init, dm_pack_interrupt, dm_pack_run, python};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("repo root")
}

fn call_dm_pack_run(tool: &str, args: &[&str], env: &[&str], log: Option<&Path>) -> c_int {
    let tool_c = CString::new(tool).expect("tool cstr");
    let args_c: Vec<CString> = args
        .iter()
        .map(|s| CString::new(*s).expect("arg cstr"))
        .collect();
    let arg_ptrs: Vec<*const c_char> = args_c.iter().map(|s| s.as_ptr()).collect();

    let env_c: Vec<CString> = env
        .iter()
        .map(|s| CString::new(*s).expect("env cstr"))
        .collect();
    let mut env_ptrs: Vec<*const c_char> = env_c.iter().map(|s| s.as_ptr()).collect();
    env_ptrs.push(ptr::null());

    let log_c = log.map(|p| CString::new(p.to_str().expect("utf8 log path")).expect("log cstr"));
    let log_ptr = log_c.as_ref().map_or(ptr::null(), |s| s.as_ptr());

    // SAFETY: All CStrings live through the synchronous `dm_pack_run` call.
    unsafe {
        dm_pack_run(
            tool_c.as_ptr(),
            arg_ptrs.len() as c_int,
            if arg_ptrs.is_empty() {
                ptr::null()
            } else {
                arg_ptrs.as_ptr()
            },
            if env.is_empty() {
                ptr::null()
            } else {
                env_ptrs.as_ptr()
            },
            log_ptr,
        )
    }
}

fn host_python_info() -> Option<(String, PathBuf)> {
    let out = Command::new("python3")
        .args([
            "-c",
            "import os, sys, sysconfig; \
             ld = sysconfig.get_config_var('LDLIBRARY') or ''; \
             libd = sysconfig.get_config_var('LIBDIR') or ''; \
             print(sys.prefix); \
             print(os.path.join(libd, ld) if (libd and ld) else '')",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let mut lines = text.lines();
    let prefix = lines.next()?.trim().to_owned();
    let lib_str = lines.next()?.trim();
    let lib_path = PathBuf::from(lib_str);
    let is_shared = lib_str.ends_with(".so") || lib_str.contains(".so.");
    if !prefix.is_empty() && is_shared && lib_path.is_file() {
        Some((prefix, lib_path))
    } else {
        None
    }
}

#[test]
fn c_abi_hybrid_router_lifecycle_and_python_fallback() {
    let repo = repo_root();
    let tmp = tempfile::tempdir().expect("tempdir");

    // 1. Pre-init guard: dm_pack_run before dm_pack_init must return -1.
    let pre_log = tmp.path().join("pre_init.log");
    let rc_pre = call_dm_pack_run(
        repo.join("dm/gfx/tools/vk_android_build.py")
            .to_str()
            .expect("utf8"),
        &["--version"],
        &[],
        Some(&pre_log),
    );
    assert_eq!(rc_pre, -1);
    let pre_text = fs::read_to_string(&pre_log).expect("read pre_init.log");
    assert!(
        pre_text.contains("[RED] dm_pack_run before dm_pack_init"),
        "unexpected pre-init log: {pre_text:?}"
    );

    // 2. Empty home is rejected; valid home succeeds without initializing CPython.
    let empty_c = CString::new("").expect("empty");
    assert_eq!(unsafe { dm_pack_init(empty_c.as_ptr()) }, -1);

    let py_info = host_python_info();
    let py_home = py_info
        .as_ref()
        .map_or_else(|| "/nonexistent/python/home".to_owned(), |(p, _)| p.clone());
    let home_c = CString::new(py_home.as_str()).expect("home");
    assert_eq!(unsafe { dm_pack_init(home_c.as_ptr()) }, 0);
    // Second init is a no-op returning 0.
    assert_eq!(unsafe { dm_pack_init(home_c.as_ptr()) }, 0);
    assert!(
        !python::is_initialized(),
        "dm_pack_init must not eagerly load CPython"
    );

    // 3. Idle interrupt returns 0; NULL tool is rejected safely without UB.
    assert_eq!(dm_pack_interrupt(), 0);
    let null_log = tmp.path().join("null_tool.log");
    let null_log_c = CString::new(null_log.to_str().expect("utf8")).expect("cstr");
    assert_eq!(
        unsafe {
            dm_pack_run(
                ptr::null(),
                0,
                ptr::null(),
                ptr::null(),
                null_log_c.as_ptr(),
            )
        },
        1
    );
    assert!(fs::read_to_string(&null_log)
        .expect("read null_tool.log")
        .contains("[RED] dm_pack_run: tool path is null or empty"));

    // 4. Rust-native routing: vk_android_build.py --version from an external cwd matches Python.
    let py_ver = Command::new("python3")
        .arg(repo.join("dm/gfx/tools/vk_android_build.py"))
        .arg("--version")
        .output()
        .expect("python vk_android_build --version");
    assert!(py_ver.status.success());
    let expected_ver = String::from_utf8(py_ver.stdout)
        .expect("utf8")
        .trim()
        .to_owned();

    let orig_cwd = std::env::current_dir().expect("cwd");
    std::env::set_current_dir(tmp.path()).expect("chdir tmp");
    let vk_log = tmp.path().join("vk_version.log");
    let rc_vk = call_dm_pack_run(
        repo.join("dm/gfx/tools/vk_android_build.py")
            .to_str()
            .expect("utf8"),
        &["--version"],
        &["POLAR_JNI_TEST_OVERLAY=active"],
        Some(&vk_log),
    );
    let cwd_after = std::env::current_dir().expect("cwd after");
    std::env::set_current_dir(&orig_cwd).expect("restore cwd");

    assert_eq!(rc_vk, 0);
    assert_eq!(
        fs::read_to_string(&vk_log).expect("read vk_log").trim(),
        expected_ver
    );
    assert_eq!(
        cwd_after.canonicalize().expect("canon"),
        tmp.path().canonicalize().expect("canon"),
        "CwdGuard must restore caller cwd"
    );
    assert!(
        std::env::var("POLAR_JNI_TEST_OVERLAY").is_err(),
        "ProcessEnvGuard must restore caller process env"
    );

    // 5. Rust-native routing for the other 4 shader tools (without touching CPython).
    let sample_log = tmp.path().join("sample.log");
    let rc_sample = call_dm_pack_run(
        repo.join("dm/gfx/tools/shader_sample.py")
            .to_str()
            .expect("utf8"),
        &[
            "--game",
            "01005270232F2000",
            "--pack",
            tmp.path().to_str().expect("utf8"),
            "--old",
            "000000000000",
            "--abi",
            "000000000000",
            "--inputs",
            "000000000000",
            "--work",
            tmp.path().to_str().expect("utf8"),
            "--romfs",
            tmp.path().to_str().expect("utf8"),
            "--n",
            "0",
        ],
        &[],
        Some(&sample_log),
    );
    assert_eq!(
        rc_sample, 11,
        "shader_sample --n 0 must return EXIT_INELIGIBLE (11)"
    );
    assert!(fs::read_to_string(&sample_log)
        .expect("read sample.log")
        .contains("switched off"));

    let layer_log = tmp.path().join("layer.log");
    let rc_layer = call_dm_pack_run(
        repo.join("dm/gfx/tools/shader_layer.py")
            .to_str()
            .expect("utf8"),
        &["--unknown-flag"],
        &[],
        Some(&layer_log),
    );
    assert_eq!(rc_layer, 2);

    let seed_log = tmp.path().join("seed.log");
    let rc_seed = call_dm_pack_run(
        repo.join("dm/gfx/tools/shader_seed.py")
            .to_str()
            .expect("utf8"),
        &["--unknown-flag"],
        &[],
        Some(&seed_log),
    );
    assert_eq!(rc_seed, 2);

    let split_log = tmp.path().join("split.log");
    let rc_split = call_dm_pack_run(
        repo.join("dm/gfx/tools/shader_split.py")
            .to_str()
            .expect("utf8"),
        &["missing_args"],
        &[],
        Some(&split_log),
    );
    assert_eq!(rc_split, 1);
    assert!(fs::read_to_string(&split_log)
        .expect("read split.log")
        .contains("[RED] "));

    assert!(
        !python::is_initialized(),
        "CPython must remain completely uninitialized after all 5 Rust-routed tools"
    );

    // 6. Lazy CPython fallback: execute real Python scripts & interrupt via dm_pack_interrupt().
    if let Some((_, lib_path)) = py_info {
        let key_c = CString::new("POLAR_TEST_PYTHON_LIB").expect("cstr");
        let val_c = CString::new(lib_path.to_str().expect("utf8")).expect("cstr");
        // SAFETY: Single-threaded test setup prior to lazy dlopen.
        unsafe {
            libc::setenv(key_c.as_ptr(), val_c.as_ptr(), 1);
        }

        // 6a. Normal script reading per-run env and argv.
        let ok_py = tmp.path().join("ok_tool.py");
        fs::write(
            &ok_py,
            "import os, sys\nprint('ok:', sys.argv[1:], os.environ.get('POLAR_PY_ENV_CHECK'))\n",
        )
        .expect("write ok_tool.py");
        let ok_log = tmp.path().join("ok_tool.log");
        let rc_ok = call_dm_pack_run(
            ok_py.to_str().expect("utf8"),
            &["--flag", "42"],
            &["POLAR_PY_ENV_CHECK=from_overlay"],
            Some(&ok_log),
        );
        assert_eq!(rc_ok, 0);
        assert!(
            python::is_initialized(),
            "lazy CPython must initialize on first non-Rust tool"
        );
        let ok_out = fs::read_to_string(&ok_log).expect("read ok_log");
        assert!(
            ok_out.contains("ok: ['--flag', '42'] from_overlay"),
            "unexpected ok_tool output: {ok_out:?}"
        );

        // 6b. Uncaught exception writes traceback + [RED] line and returns 1.
        let err_py = tmp.path().join("err_tool.py");
        fs::write(&err_py, "raise ValueError('synthetic fallback failure')\n")
            .expect("write err_tool.py");
        let err_log = tmp.path().join("err_tool.log");
        let rc_err = call_dm_pack_run(err_py.to_str().expect("utf8"), &[], &[], Some(&err_log));
        assert_eq!(rc_err, 1);
        let err_out = fs::read_to_string(&err_log).expect("read err_log");
        assert!(
            err_out.contains("[RED] ValueError: synthetic fallback failure (err_tool.py:1)"),
            "unexpected err_tool output: {err_out:?}"
        );

        // 6c. Dual-path interrupt on Python fallback raises KeyboardInterrupt -> exit 130.
        let spin_py = tmp.path().join("spin_tool.py");
        fs::write(
            &spin_py,
            "import time\nprint('stage: spinning', flush=True)\nfor _ in range(500):\n    time.sleep(0.01)\n",
        )
        .expect("write spin_tool.py");
        let spin_log = tmp.path().join("spin_tool.log");
        let t0 = Instant::now();
        let handle = thread::spawn(|| {
            thread::sleep(Duration::from_millis(80));
            dm_pack_interrupt()
        });
        let rc_spin = call_dm_pack_run(spin_py.to_str().expect("utf8"), &[], &[], Some(&spin_log));
        let sent = handle.join().expect("interrupt thread");
        let elapsed = t0.elapsed();
        assert_eq!(
            sent, 1,
            "dm_pack_interrupt should report 1 while Python runs"
        );
        assert_eq!(rc_spin, 130, "interrupted Python tool must return 130");
        assert!(
            elapsed < Duration::from_secs(2),
            "interrupt took too long: {elapsed:?}"
        );
        let spin_out = fs::read_to_string(&spin_log).expect("read spin_log");
        assert!(
            spin_out.contains("[dm_pack] interrupted"),
            "missing interrupted marker in {spin_out:?}"
        );
        assert_eq!(dm_pack_interrupt(), 0);
    }
}
