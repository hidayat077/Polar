//! Android `:pack` JNI entrypoints (`libnxpack.so`).
//!
//! Exports the exact JNI contract expected by `dev.nxnative.android.PackNative`
//! (`android/ondevice/dm_pack.h`):
//! - `Java_dev_nxnative_android_PackNative_init0`
//! - `Java_dev_nxnative_android_PackNative_run0`
//! - `Java_dev_nxnative_android_PackNative_interrupt0`
//!
//! Every `extern "system"` entrypoint is wrapped in `std::panic::catch_unwind`
//! (`runtime::catch_ffi`) so no Rust panic can ever unwind across FFI.

#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]

pub mod affinity;
pub mod runtime;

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
