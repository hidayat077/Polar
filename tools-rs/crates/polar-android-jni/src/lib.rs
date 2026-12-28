//! Android `:pack` JNI and C-ABI entrypoints (`libnxpack.so`).
//!
//! Exports both the JNI contract expected by `dev.nxnative.android.PackNative` and
//! the C-ABI contract declared in `android/ondevice/dm_pack.h` (for `dm_pack_cli`):
//! - `Java_dev_nxnative_android_PackNative_init0`
//! - `Java_dev_nxnative_android_PackNative_run0`
//! - `Java_dev_nxnative_android_PackNative_interrupt0`
//! - `dm_pack_init`
//! - `dm_pack_run`
//! - `dm_pack_interrupt`
//!
//! Every `extern "C"` / `extern "system"` entrypoint is wrapped in
//! `std::panic::catch_unwind` (`runtime::catch_ffi`) so no Rust panic can ever
//! unwind across FFI.

#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]

pub mod affinity;
pub mod pack_callbacks;
pub mod python;
pub mod router;
pub mod runtime;

use std::ffi::{c_char, c_int, CStr};

use jni::objects::{JClass, JObjectArray, JString};
use jni::sys::jint;
use jni::JNIEnv;
use polar_core::{LogSink, EXIT_ERR};

fn jstring_to_option(env: &mut JNIEnv<'_>, value: &JString<'_>) -> Result<Option<String>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let java_str = env
        .get_string(value)
        .map_err(|e| format!("failed to read JNI string: {e}"))?;
    Ok(Some(java_str.into()))
}

fn jstring_array_to_vec(
    env: &mut JNIEnv<'_>,
    array: &JObjectArray<'_>,
) -> Result<Vec<String>, String> {
    if array.is_null() {
        return Ok(Vec::new());
    }
    let raw_len = env
        .get_array_length(array)
        .map_err(|e| format!("failed to read JNI String[] length: {e}"))?;
    let len = usize::try_from(raw_len)
        .map_err(|_| format!("invalid negative JNI String[] length: {raw_len}"))?;

    let mut out = Vec::with_capacity(len);
    for idx in 0..raw_len {
        let obj = env
            .get_object_array_element(array, idx)
            .map_err(|e| format!("failed to read JNI String[{idx}]: {e}"))?;
        if !obj.is_null() {
            let jstr = JString::from(obj);
            let converted = {
                let s = env
                    .get_string(&jstr)
                    .map_err(|e| format!("failed to decode JNI String[{idx}]: {e}"))?;
                String::from(s)
            };
            // Explicitly release each local ref so long argv/env arrays never
            // exhaust Android's JNI local reference table.
            let _ = env.delete_local_ref(jstr);
            out.push(converted);
        }
    }
    Ok(out)
}

unsafe fn cstr_to_option(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Caller passes a valid NUL-terminated C string or NULL.
    let s = unsafe { CStr::from_ptr(ptr) };
    Some(s.to_string_lossy().into_owned())
}

unsafe fn c_argv_to_vec(argc: c_int, argv: *const *const c_char) -> Result<Vec<String>, String> {
    if argc <= 0 || argv.is_null() {
        return Ok(Vec::new());
    }
    let len = usize::try_from(argc).map_err(|_| format!("invalid negative argc: {argc}"))?;
    let mut out = Vec::with_capacity(len);
    for idx in 0..len {
        // SAFETY: `argv` holds `argc` pointers per the C-ABI contract.
        let p = unsafe { *argv.add(idx) };
        if let Some(s) = unsafe { cstr_to_option(p) } {
            out.push(s);
        }
    }
    Ok(out)
}

unsafe fn c_null_terminated_to_vec(list: *const *const c_char) -> Vec<String> {
    if list.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut idx = 0usize;
    loop {
        // SAFETY: `list` is NULL-terminated per `dm_pack.h`.
        let p = unsafe { *list.add(idx) };
        if p.is_null() {
            break;
        }
        if let Some(s) = unsafe { cstr_to_option(p) } {
            out.push(s);
        }
        idx += 1;
    }
    out
}

// ---- C-ABI entrypoints (`android/ondevice/dm_pack.h`, used by `dm_pack_cli`) ----

/// C-ABI `int dm_pack_init(const char *python_home)`.
///
/// # Safety
/// `python_home` must be NULL or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn dm_pack_init(python_home: *const c_char) -> c_int {
    runtime::catch_ffi(None, -1, || {
        let home = unsafe { cstr_to_option(python_home) }.unwrap_or_default();
        runtime::init_packer(&home)
    })
}

/// C-ABI `int dm_pack_run(const char *tool, int argc, char **argv, const char *const *env, const char *log_path)`.
///
/// # Safety
/// `tool` and `log_path` must be NULL or valid NUL-terminated C strings.
/// `argv` must point to at least `argc` valid C string pointers when `argc > 0`.
/// `env` must be NULL or a NULL-terminated array of valid C string pointers.
#[no_mangle]
pub unsafe extern "C" fn dm_pack_run(
    tool: *const c_char,
    argc: c_int,
    argv: *const *const c_char,
    env: *const *const c_char,
    log_path: *const c_char,
) -> c_int {
    runtime::catch_ffi(None, EXIT_ERR, || {
        let log_opt = unsafe { cstr_to_option(log_path) };
        let log_for_errors = log_opt
            .as_deref()
            .filter(|p| !p.is_empty())
            .and_then(|p| LogSink::open(p).ok());

        runtime::catch_ffi(log_for_errors.as_ref(), EXIT_ERR, || {
            let Some(tool_str) = unsafe { cstr_to_option(tool) }.filter(|s| !s.is_empty()) else {
                let msg = "dm_pack_run: tool path is null or empty";
                if let Some(sink) = log_for_errors.as_ref() {
                    let _ = sink.emit_red(msg);
                } else {
                    eprintln!("[RED] {msg}");
                }
                return EXIT_ERR;
            };
            let args_vec = match unsafe { c_argv_to_vec(argc, argv) } {
                Ok(v) => v,
                Err(msg) => {
                    if let Some(sink) = log_for_errors.as_ref() {
                        let _ = sink.emit_red(&format!("dm_pack_run: {msg}"));
                    } else {
                        eprintln!("[RED] dm_pack_run: {msg}");
                    }
                    return EXIT_ERR;
                }
            };
            let env_vec = unsafe { c_null_terminated_to_vec(env) };
            runtime::run_packer(&tool_str, &args_vec, &env_vec, log_opt.as_deref())
        })
    })
}

/// C-ABI `int dm_pack_interrupt(void)`.
#[no_mangle]
pub extern "C" fn dm_pack_interrupt() -> c_int {
    runtime::catch_ffi(None, 0, runtime::interrupt_packer)
}

// ---- JNI entrypoints (`dev.nxnative.android.PackNative`) ----

/// JNI `dev.nxnative.android.PackNative.init0(String pythonHome) -> int`.
#[no_mangle]
pub extern "system" fn Java_dev_nxnative_android_PackNative_init0<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    home: JString<'local>,
) -> jint {
    runtime::catch_ffi(None, EXIT_ERR, || {
        let home_str = match jstring_to_option(&mut env, &home) {
            Ok(Some(s)) => s,
            Ok(None) => String::new(),
            Err(msg) => {
                eprintln!("[RED] init0: {msg}");
                return -1;
            }
        };
        runtime::init_packer(&home_str)
    })
}

/// JNI `dev.nxnative.android.PackNative.run0(String tool, String[] args, String[] env, String logPath) -> int`.
#[no_mangle]
pub extern "system" fn Java_dev_nxnative_android_PackNative_run0<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    tool: JString<'local>,
    args: JObjectArray<'local>,
    env_arr: JObjectArray<'local>,
    log_path: JString<'local>,
) -> jint {
    runtime::catch_ffi(None, EXIT_ERR, || {
        let log_opt = match jstring_to_option(&mut env, &log_path) {
            Ok(v) => v,
            Err(msg) => {
                eprintln!("[RED] run0: {msg}");
                return EXIT_ERR;
            }
        };

        let log_for_errors = log_opt
            .as_deref()
            .filter(|p| !p.is_empty())
            .and_then(|p| LogSink::open(p).ok());

        runtime::catch_ffi(log_for_errors.as_ref(), EXIT_ERR, || {
            let tool_str = match jstring_to_option(&mut env, &tool) {
                Ok(Some(s)) if !s.is_empty() => s,
                Ok(_) => {
                    let msg = "run0: tool path is null or empty";
                    if let Some(sink) = log_for_errors.as_ref() {
                        let _ = sink.emit_red(msg);
                    } else {
                        eprintln!("[RED] {msg}");
                    }
                    return EXIT_ERR;
                }
                Err(msg) => {
                    if let Some(sink) = log_for_errors.as_ref() {
                        let _ = sink.emit_red(&format!("run0: {msg}"));
                    } else {
                        eprintln!("[RED] run0: {msg}");
                    }
                    return EXIT_ERR;
                }
            };

            let args_vec = match jstring_array_to_vec(&mut env, &args) {
                Ok(v) => v,
                Err(msg) => {
                    if let Some(sink) = log_for_errors.as_ref() {
                        let _ = sink.emit_red(&format!("run0: {msg}"));
                    } else {
                        eprintln!("[RED] run0: {msg}");
                    }
                    return EXIT_ERR;
                }
            };

            let env_vec = match jstring_array_to_vec(&mut env, &env_arr) {
                Ok(v) => v,
                Err(msg) => {
                    if let Some(sink) = log_for_errors.as_ref() {
                        let _ = sink.emit_red(&format!("run0: {msg}"));
                    } else {
                        eprintln!("[RED] run0: {msg}");
                    }
                    return EXIT_ERR;
                }
            };

            runtime::run_packer(&tool_str, &args_vec, &env_vec, log_opt.as_deref())
        })
    })
}

/// JNI `dev.nxnative.android.PackNative.interrupt0() -> int`.
#[no_mangle]
pub extern "system" fn Java_dev_nxnative_android_PackNative_interrupt0<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jint {
    runtime::catch_ffi(None, 0, runtime::interrupt_packer)
}
