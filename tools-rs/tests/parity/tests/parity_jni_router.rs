//! Phase 6 pure-Rust C-ABI router integration tests (`libnxpack.so`).
//!
//! Verifies the full lifecycle of `dm_pack_init` / `dm_pack_run` / `dm_pack_interrupt`:
//! - Uninitialized guard (`-1` + `[RED] dm_pack_run before dm_pack_init`).
//! - Native Rust routing for all 6 packer/shader tools with no CPython runtime.
//! - Byte-for-byte parity on `vk_android_build.py --version` even from an external `cwd`.
//! - Process-env overlay and clean restoration across runs.
//! - Unknown tools fail cleanly with `[RED] unknown tool: ...` and exit code `1`.

use std::ffi::{c_char, c_int, CString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;

use nxpack::{dm_pack_init, dm_pack_interrupt, dm_pack_run};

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

#[test]
fn c_abi_pure_rust_router_lifecycle_and_unknown_tool_rejection() {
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

    // 2. Empty home is rejected; valid home succeeds.
    let empty_c = CString::new("").expect("empty");
    assert_eq!(unsafe { dm_pack_init(empty_c.as_ptr()) }, -1);

    let home_c = CString::new("/nonexistent/meta/home").expect("home");
    assert_eq!(unsafe { dm_pack_init(home_c.as_ptr()) }, 0);
    // Second init is a no-op returning 0.
    assert_eq!(unsafe { dm_pack_init(home_c.as_ptr()) }, 0);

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

    // 5. Rust-native routing for the other 5 tools.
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
    assert_eq!(
        call_dm_pack_run(
            repo.join("dm/gfx/tools/shader_layer.py")
                .to_str()
                .expect("utf8"),
            &["--unknown-flag"],
            &[],
            Some(&layer_log),
        ),
        2
    );

    let seed_log = tmp.path().join("seed.log");
    assert_eq!(
        call_dm_pack_run(
            repo.join("dm/gfx/tools/shader_seed.py")
                .to_str()
                .expect("utf8"),
            &["--unknown-flag"],
            &[],
            Some(&seed_log),
        ),
        2
    );

    let split_log = tmp.path().join("split.log");
    assert_eq!(
        call_dm_pack_run(
            repo.join("dm/gfx/tools/shader_split.py")
                .to_str()
                .expect("utf8"),
            &["missing_args"],
            &[],
            Some(&split_log),
        ),
        1
    );
    assert!(fs::read_to_string(&split_log)
        .expect("read split.log")
        .contains("[RED] "));

    let pack_log = tmp.path().join("pack.log");
    assert_eq!(
        call_dm_pack_run(
            repo.join("scripts/pack_android.py").to_str().expect("utf8"),
            &[tmp.path().join("missing_game").to_str().expect("utf8")],
            &[],
            Some(&pack_log),
        ),
        1
    );
    assert!(fs::read_to_string(&pack_log)
        .expect("read pack.log")
        .contains("[RED] "));

    // 6. Unknown tools are rejected purely in Rust with [RED] unknown tool and exit code 1.
    let unknown_log = tmp.path().join("unknown.log");
    let rc_unknown = call_dm_pack_run("dm/tools/patch_nso.py", &[], &[], Some(&unknown_log));
    assert_eq!(rc_unknown, 1);
    let unknown_out = fs::read_to_string(&unknown_log).expect("read unknown.log");
    assert_eq!(
        unknown_out.trim(),
        "[RED] unknown tool: dm/tools/patch_nso.py"
    );
    assert_eq!(dm_pack_interrupt(), 0);
}
