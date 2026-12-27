//! Lazy CPython 3.14 runtime bridge (`dlopen("libpython3.14.so", RTLD_NOW | RTLD_GLOBAL)`).
//!
//! During Phase 4, shader pipeline tools (`shader_split`, `vk_android_build`,
//! `shader_layer`, `shader_sample`, `shader_seed`) execute natively in Rust and
//! never load or initialize CPython. Unported tools (such as `scripts/pack_android.py`
//! and `patch_nso.py`) lazily open `libpython3.14.so` on first invocation, initialize
//! an isolated interpreter via PEP 741's opaque `PyInitConfig` C API (zero struct-offset
//! assumptions), and execute the exact `_dm_pack.run` harness from `dm_pack.c`.

use std::ffi::{c_char, c_int, c_long, c_ulong, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Mutex, OnceLock};

use libloading::os::unix::Library;
use polar_core::{LogSink, EXIT_ERR, EXIT_INTERRUPTED};

#[repr(C)]
struct PyObject {
    _private: [u8; 0],
}

#[repr(C)]
struct PyInitConfig {
    _private: [u8; 0],
}

#[repr(C)]
struct PyThreadState {
    _private: [u8; 0],
}

type PyGIlState = c_int;
const PY_FILE_INPUT: c_int = 257;

/// Exact Python runner from `android/ondevice/dm_pack.c` (`RUNNER[]`), preserving
/// argv/sys.path/os.environ/cwd/stream restoration, `/dev/stdout` without closing fd 1,
/// `[RED]` error lines, `[dm_pack] interrupted` on `KeyboardInterrupt`, and non-stdlib
/// module eviction between runs.
pub const RUNNER: &str = concat!(
    "import os, runpy, signal, sys, traceback\n",
    "_signal, _execs = signal.signal, {k: getattr(os, k) for k in ('fork', 'execv', 'execve')}\n",
    "def _no_signal(s, h):   # signal handlers are the app's: a tool's (patch_nso.py's SIGTERM) is not installed, which also lets it run off Python's main thread\n",
    "    return signal.getsignal(s)\n",
    "def _no_exec(*a, **k):   # a tool must not fork or replace the process (it is the app's)\n",
    "    raise OSError('no fork or exec in the packer process (android/ONDEVICE.md)')\n",
    "def _open(log):   # appended to; /dev/stdout (dm_pack_cli) is the process's fd 1 as it is (adb shell's terminal cannot be opened again by its path)\n",
    "    kw = dict(buffering=1, encoding='utf-8', errors='backslashreplace')\n",
    "    return open(1, 'w', closefd=False, **kw) if log == '/dev/stdout' else open(log, 'a', **kw)\n",
    "def _reason(e):   # a run that ends with an exception: one [RED] line after its traceback, the reason the step's card shows (PackService's Tail reads only [RED] lines)\n",
    "    msg = (str(e).strip().splitlines() or [''])[0]\n",
    "    tb = traceback.extract_tb(e.__traceback__)\n",
    "    at = f' ({os.path.basename(tb[-1].filename)}:{tb[-1].lineno})' if tb else ''\n",
    "    return f'[RED] {type(e).__name__}' + (f': {msg}' if msg else '') + at\n",
    "def run(tool, args, env, log):\n",
    "    saved = (sys.argv, list(sys.path), dict(os.environ), set(sys.modules), sys.stdout, sys.stderr, os.getcwd())\n",
    "    f = _open(log) if log else None\n",
    "    signal.signal = _no_signal\n",
    "    for k in _execs: setattr(os, k, _no_exec)\n",
    "    if f: sys.stdout = sys.stderr = f\n",
    "    code = 0\n",
    "    try:\n",
    "        for kv in env or ():\n",
    "            k, _, v = kv.partition('='); os.environ[k] = v\n",
    "        sys.argv = [tool] + list(args)\n",
    "        sys.path.insert(0, os.path.dirname(os.path.abspath(tool)))\n",
    "        runpy.run_path(tool, run_name='__main__')\n",
    "    except SystemExit as e:\n",
    "        c = e.code\n",
    "        if c is None: code = 0\n",
    "        elif isinstance(c, int): code = c\n",
    "        else:   # sys.exit(<text>): the text is why it stopped, a [RED] line as red() writes it\n",
    "            c = str(c); print(c if c.startswith('[RED] ') else '[RED] ' + c, file=sys.stderr); code = 1\n",
    "    except KeyboardInterrupt:   # dm_pack_interrupt\n",
    "        print('[dm_pack] interrupted', file=sys.stderr); code = 130\n",
    "    except BaseException as e:   # an uncaught exception: its traceback, then its type and message as a [RED] line (MemoryError too: the card's out-of-memory text)\n",
    "        code = 1\n",
    "        try: traceback.print_exc()\n",
    "        except BaseException: pass\n",
    "        try: print(_reason(e), file=sys.stderr)\n",
    "        except BaseException: pass\n",
    "    finally:\n",
    "        try: sys.stdout.flush(); sys.stderr.flush()\n",
    "        except Exception: pass\n",
    "        argv, path, environ, mods, out, err, cwd = saved\n",
    "        sys.argv, sys.path[:], sys.stdout, sys.stderr = argv, path, out, err\n",
    "        signal.signal = _signal\n",
    "        for k, v in _execs.items(): setattr(os, k, v)\n",
    "        for k in set(os.environ) - set(environ): del os.environ[k]\n",
    "        for k, v in environ.items():\n",
    "            if os.environ.get(k) != v: os.environ[k] = v\n",
    "        os.chdir(cwd)\n",
    "        base = os.path.realpath(sys.prefix) + os.sep\n",
    "        for m in set(sys.modules) - mods:\n",
    "            fn = getattr(sys.modules.get(m), '__file__', None) or ''\n",
    "            if not os.path.realpath(fn).startswith(base): sys.modules.pop(m, None)\n",
    "        if f: f.close()\n",
    "    return code\n",
);

struct PyApi {
    _lib: Library,
    init_config_create: unsafe extern "C" fn() -> *mut PyInitConfig,
    init_config_free: unsafe extern "C" fn(*mut PyInitConfig),
    init_config_set_int: unsafe extern "C" fn(*mut PyInitConfig, *const c_char, i64) -> c_int,
    init_config_set_str:
        unsafe extern "C" fn(*mut PyInitConfig, *const c_char, *const c_char) -> c_int,
    init_config_get_error: unsafe extern "C" fn(*mut PyInitConfig, *mut *const c_char) -> c_int,
    initialize_from_init_config: unsafe extern "C" fn(*mut PyInitConfig) -> c_int,
    eval_save_thread: unsafe extern "C" fn() -> *mut PyThreadState,
    gil_ensure: unsafe extern "C" fn() -> PyGIlState,
    gil_release: unsafe extern "C" fn(PyGIlState),
    import_add_module: unsafe extern "C" fn(*const c_char) -> *mut PyObject,
    module_get_dict: unsafe extern "C" fn(*mut PyObject) -> *mut PyObject,
    run_string_flags: unsafe extern "C" fn(
        *const c_char,
        c_int,
        *mut PyObject,
        *mut PyObject,
        *mut c_void,
    ) -> *mut PyObject,
    dict_get_item_string: unsafe extern "C" fn(*mut PyObject, *const c_char) -> *mut PyObject,
    inc_ref: unsafe extern "C" fn(*mut PyObject),
    dec_ref: unsafe extern "C" fn(*mut PyObject),
    err_print: unsafe extern "C" fn(),
    err_occurred: unsafe extern "C" fn() -> *mut PyObject,
    err_clear: unsafe extern "C" fn(),
    thread_ident: unsafe extern "C" fn() -> c_ulong,
    list_new: unsafe extern "C" fn(isize) -> *mut PyObject,
    list_append: unsafe extern "C" fn(*mut PyObject, *mut PyObject) -> c_int,
    tuple_new: unsafe extern "C" fn(isize) -> *mut PyObject,
    tuple_set_item: unsafe extern "C" fn(*mut PyObject, isize, *mut PyObject) -> c_int,
    unicode_decode_fs_default: unsafe extern "C" fn(*const c_char) -> *mut PyObject,
    object_call_object: unsafe extern "C" fn(*mut PyObject, *mut PyObject) -> *mut PyObject,
    long_as_long: unsafe extern "C" fn(*mut PyObject) -> c_long,
    set_async_exc: unsafe extern "C" fn(c_ulong, *mut PyObject) -> c_int,
    exc_keyboard_interrupt: *mut *mut PyObject,
    py_none: *mut PyObject,
}

// SAFETY: Every pointer stored inside `PyApi` is a static symbol inside the permanently
// loaded `libpython3.14.so` image (never unloaded for process lifetime).
unsafe impl Send for PyApi {}
unsafe impl Sync for PyApi {}

struct PythonRuntime {
    api: PyApi,
    runner: *mut PyObject,
}

// SAFETY: `runner` is accessed exclusively while holding the CPython GIL.
unsafe impl Send for PythonRuntime {}
unsafe impl Sync for PythonRuntime {}

static PYTHON_RT: OnceLock<PythonRuntime> = OnceLock::new();
static PYTHON_INIT_LOCK: Mutex<()> = Mutex::new(());

/// Returns whether the lazy CPython runtime has been loaded and initialized.
pub fn is_initialized() -> bool {
    PYTHON_RT.get().is_some()
}

fn sibling_python_lib(soname: &str) -> Option<PathBuf> {
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    let addr = crate::dm_pack_init as *const c_void;
    // SAFETY: `dm_pack_init` is a valid code address inside this shared object.
    let ok = unsafe { libc::dladdr(addr, &mut info) };
    if ok == 0 || info.dli_fname.is_null() {
        return None;
    }
    // SAFETY: `dli_fname` is a valid NUL-terminated path returned by `dladdr`.
    let fname = unsafe { CStr::from_ptr(info.dli_fname) }.to_str().ok()?;
    Some(Path::new(fname).parent()?.join(soname))
}

fn candidate_python_libs() -> Vec<String> {
    let mut out = Vec::new();
    #[cfg(not(target_os = "android"))]
    if let Ok(explicit) = std::env::var("POLAR_TEST_PYTHON_LIB") {
        if !explicit.is_empty() {
            out.push(explicit);
        }
    }
    out.push("libpython3.14.so".to_owned());
    if let Some(sib) = sibling_python_lib("libpython3.14.so") {
        out.push(sib.display().to_string());
    }
    #[cfg(not(target_os = "android"))]
    {
        out.push("libpython3.14.so.1.0".to_owned());
        out.push("libpython3.15.so".to_owned());
        out.push("libpython3.15.so.1.0".to_owned());
    }
    out
}

fn open_python_library() -> Result<Library, String> {
    let flags = libc::RTLD_NOW | libc::RTLD_GLOBAL;
    let mut last_err = String::from("no candidate library");
    for cand in candidate_python_libs() {
        // SAFETY: `RTLD_NOW | RTLD_GLOBAL` exposes CPython's symbols to dynamically
        // loaded extension modules (`lib-dynload/*.so`, `lz4`, `ctypes`).
        match unsafe { Library::open(Some(&cand), flags) } {
            Ok(lib) => return Ok(lib),
            Err(e) => last_err = format!("{cand}: {e}"),
        }
    }
    Err(format!("failed to dlopen libpython3.14.so ({last_err})"))
}

unsafe fn load_fn<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, String> {
    // SAFETY: Caller guarantees the symbol matches type `T` in CPython 3.14+.
    let sym = unsafe { lib.get::<T>(name) }.map_err(|e| {
        let label = String::from_utf8_lossy(name);
        format!("missing CPython symbol {label}: {e}")
    })?;
    Ok(*sym)
}

unsafe fn load_ptr<T>(lib: &Library, name: &[u8]) -> Result<*mut T, String> {
    // SAFETY: Caller guarantees the exported data symbol has type `T`.
    let sym = unsafe { lib.get::<*mut T>(name) }.map_err(|e| {
        let label = String::from_utf8_lossy(name);
        format!("missing CPython symbol {label}: {e}")
    })?;
    Ok(*sym)
}

fn load_api() -> Result<PyApi, String> {
    let lib = open_python_library()?;
    // SAFETY: All symbols below are part of CPython 3.14+ (PEP 741 `PyInitConfig` and
    // standard embedding C API) with exact C signatures.
    unsafe {
        Ok(PyApi {
            init_config_create: load_fn(&lib, b"PyInitConfig_Create\0")?,
            init_config_free: load_fn(&lib, b"PyInitConfig_Free\0")?,
            init_config_set_int: load_fn(&lib, b"PyInitConfig_SetInt\0")?,
            init_config_set_str: load_fn(&lib, b"PyInitConfig_SetStr\0")?,
            init_config_get_error: load_fn(&lib, b"PyInitConfig_GetError\0")?,
            initialize_from_init_config: load_fn(&lib, b"Py_InitializeFromInitConfig\0")?,
            eval_save_thread: load_fn(&lib, b"PyEval_SaveThread\0")?,
            gil_ensure: load_fn(&lib, b"PyGILState_Ensure\0")?,
            gil_release: load_fn(&lib, b"PyGILState_Release\0")?,
            import_add_module: load_fn(&lib, b"PyImport_AddModule\0")?,
            module_get_dict: load_fn(&lib, b"PyModule_GetDict\0")?,
            run_string_flags: load_fn(&lib, b"PyRun_StringFlags\0")?,
            dict_get_item_string: load_fn(&lib, b"PyDict_GetItemString\0")?,
            inc_ref: load_fn(&lib, b"Py_IncRef\0")?,
            dec_ref: load_fn(&lib, b"Py_DecRef\0")?,
            err_print: load_fn(&lib, b"PyErr_Print\0")?,
            err_occurred: load_fn(&lib, b"PyErr_Occurred\0")?,
            err_clear: load_fn(&lib, b"PyErr_Clear\0")?,
            thread_ident: load_fn(&lib, b"PyThread_get_thread_ident\0")?,
            list_new: load_fn(&lib, b"PyList_New\0")?,
            list_append: load_fn(&lib, b"PyList_Append\0")?,
            tuple_new: load_fn(&lib, b"PyTuple_New\0")?,
            tuple_set_item: load_fn(&lib, b"PyTuple_SetItem\0")?,
            unicode_decode_fs_default: load_fn(&lib, b"PyUnicode_DecodeFSDefault\0")?,
            object_call_object: load_fn(&lib, b"PyObject_CallObject\0")?,
            long_as_long: load_fn(&lib, b"PyLong_AsLong\0")?,
            set_async_exc: load_fn(&lib, b"PyThreadState_SetAsyncExc\0")?,
            exc_keyboard_interrupt: load_ptr::<*mut PyObject>(&lib, b"PyExc_KeyboardInterrupt\0")?,
            py_none: load_ptr::<PyObject>(&lib, b"_Py_NoneStruct\0")?,
            _lib: lib,
        })
    }
}

fn cstring_of(s: &str, label: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| format!("{label} contains interior NUL byte"))
}

fn config_error_text(api: &PyApi, cfg: *mut PyInitConfig) -> String {
    let mut err_ptr: *const c_char = ptr::null();
    // SAFETY: `cfg` is a live `PyInitConfig` pointer.
    let has_err = unsafe { (api.init_config_get_error)(cfg, &mut err_ptr) };
    if has_err != 0 && !err_ptr.is_null() {
        // SAFETY: `err_ptr` is a valid NUL-terminated error string owned by `cfg`.
        unsafe { CStr::from_ptr(err_ptr) }
            .to_string_lossy()
            .into_owned()
    } else {
        "?".to_owned()
    }
}

fn ensure_initialized(python_home: &str) -> Result<&'static PythonRuntime, String> {
    if let Some(rt) = PYTHON_RT.get() {
        return Ok(rt);
    }
    let _guard = match PYTHON_INIT_LOCK.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if let Some(rt) = PYTHON_RT.get() {
        return Ok(rt);
    }

    let api = load_api()?;
    let home_c = cstring_of(python_home, "python_home")?;
    let prog_c = cstring_of("python3", "program_name")?;
    let opt_sig = cstring_of("install_signal_handlers", "opt")?;
    let opt_site = cstring_of("site_import", "opt")?;
    let opt_home = cstring_of("home", "opt")?;
    let opt_prog = cstring_of("program_name", "opt")?;
    let mod_name = cstring_of("_dm_pack", "module")?;
    let runner_c = cstring_of(RUNNER, "RUNNER")?;
    let run_name = cstring_of("run", "run")?;

    // SAFETY: PEP 741 opaque `PyInitConfig` initialization. All C strings remain
    // alive until after `PyInitConfig_Free`, and the GIL is released before returning.
    let runner = unsafe {
        let cfg = (api.init_config_create)();
        if cfg.is_null() {
            return Err("PyInitConfig_Create returned NULL".to_owned());
        }

        let mut ok = (api.init_config_set_int)(cfg, opt_sig.as_ptr(), 0) == 0;
        if ok {
            ok = (api.init_config_set_int)(cfg, opt_site.as_ptr(), 1) == 0;
        }
        if ok {
            ok = (api.init_config_set_str)(cfg, opt_home.as_ptr(), home_c.as_ptr()) == 0;
        }
        if ok {
            ok = (api.init_config_set_str)(cfg, opt_prog.as_ptr(), prog_c.as_ptr()) == 0;
        }
        if !ok {
            let msg = config_error_text(&api, cfg);
            (api.init_config_free)(cfg);
            return Err(format!(
                "dm_pack_init: Python config failed (home {python_home}): {msg}"
            ));
        }

        let rc = (api.initialize_from_init_config)(cfg);
        if rc < 0 {
            let msg = config_error_text(&api, cfg);
            (api.init_config_free)(cfg);
            return Err(format!(
                "dm_pack_init: Python did not start (home {python_home}): {msg}"
            ));
        }
        (api.init_config_free)(cfg);

        let m = (api.import_add_module)(mod_name.as_ptr());
        let d = if m.is_null() {
            ptr::null_mut()
        } else {
            (api.module_get_dict)(m)
        };
        let r = if d.is_null() {
            ptr::null_mut()
        } else {
            (api.run_string_flags)(runner_c.as_ptr(), PY_FILE_INPUT, d, d, ptr::null_mut())
        };
        let runner_obj = if r.is_null() {
            ptr::null_mut()
        } else {
            (api.dict_get_item_string)(d, run_name.as_ptr())
        };
        if !runner_obj.is_null() {
            (api.inc_ref)(runner_obj);
        }
        if !r.is_null() {
            (api.dec_ref)(r);
        }
        if runner_obj.is_null() {
            (api.err_print)();
            let _ = (api.eval_save_thread)();
            return Err("dm_pack_init: failed to compile _dm_pack.run".to_owned());
        }
        // Release the GIL so subsequent tool calls acquire it from whichever thread calls.
        let _ = (api.eval_save_thread)();
        runner_obj
    };

    let _ = PYTHON_RT.set(PythonRuntime { api, runner });
    PYTHON_RT
        .get()
        .ok_or_else(|| "failed to store initialized Python runtime".to_owned())
}

/// Callback hooks allowing `runtime.rs` to track the running Python thread ID and
/// interrupt status while a fallback tool is executing.
pub trait PythonRunHooks {
    fn on_start(&self, tid: c_ulong);
    /// Clears active thread tracking and returns whether `interrupt_thread` fired during the run.
    fn on_finish(&self) -> bool;
}

/// Execute an unported Python tool through the lazily initialized CPython 3.14 runtime.
pub fn run_python_tool(
    python_home: &str,
    tool: &str,
    args: &[String],
    env_pairs: &[String],
    log_path: Option<&str>,
    hooks: &dyn PythonRunHooks,
) -> i32 {
    let rt = match ensure_initialized(python_home) {
        Ok(rt) => rt,
        Err(msg) => {
            if let Some(p) = log_path.filter(|s| !s.is_empty()) {
                if let Ok(sink) = LogSink::open(p) {
                    let _ = sink.emit_red(&msg);
                }
            }
            eprintln!("[RED] {msg}");
            return EXIT_ERR;
        }
    };

    let tool_c = match cstring_of(tool, "tool") {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("[RED] {msg}");
            return EXIT_ERR;
        }
    };
    let log_c = match log_path.filter(|s| !s.is_empty()) {
        Some(p) => match cstring_of(p, "log_path") {
            Ok(c) => Some(c),
            Err(msg) => {
                eprintln!("[RED] {msg}");
                return EXIT_ERR;
            }
        },
        None => None,
    };

    let api = &rt.api;

    // SAFETY: We hold the CPython GIL across all `Py*` calls below and strictly
    // manage reference ownership for every created tuple/list/string.
    unsafe {
        let gil = (api.gil_ensure)();
        let tid = (api.thread_ident)();
        hooks.on_start(tid);

        let mut code: i32 = EXIT_ERR;
        let args_list = (api.list_new)(0);
        let env_list = (api.list_new)(0);
        let mut build_ok = !args_list.is_null() && !env_list.is_null();

        if build_ok {
            for a in args {
                if let Ok(cs) = CString::new(a.as_str()) {
                    let s = (api.unicode_decode_fs_default)(cs.as_ptr());
                    if s.is_null() {
                        build_ok = false;
                        break;
                    }
                    let rc = (api.list_append)(args_list, s);
                    (api.dec_ref)(s);
                    if rc != 0 {
                        build_ok = false;
                        break;
                    }
                }
            }
        }
        if build_ok {
            for kv in env_pairs {
                if let Ok(cs) = CString::new(kv.as_str()) {
                    let s = (api.unicode_decode_fs_default)(cs.as_ptr());
                    if s.is_null() {
                        build_ok = false;
                        break;
                    }
                    let rc = (api.list_append)(env_list, s);
                    (api.dec_ref)(s);
                    if rc != 0 {
                        build_ok = false;
                        break;
                    }
                }
            }
        }

        if build_ok {
            let tuple = (api.tuple_new)(4);
            let tool_obj = (api.unicode_decode_fs_default)(tool_c.as_ptr());
            let log_obj = match log_c.as_ref() {
                Some(cs) => (api.unicode_decode_fs_default)(cs.as_ptr()),
                None => {
                    (api.inc_ref)(api.py_none);
                    api.py_none
                }
            };
            if !tuple.is_null() && !tool_obj.is_null() && !log_obj.is_null() {
                // `PyTuple_SetItem` steals references to all 4 elements.
                let s0 = (api.tuple_set_item)(tuple, 0, tool_obj);
                let s1 = (api.tuple_set_item)(tuple, 1, args_list);
                let s2 = (api.tuple_set_item)(tuple, 2, env_list);
                let s3 = (api.tuple_set_item)(tuple, 3, log_obj);
                if s0 == 0 && s1 == 0 && s2 == 0 && s3 == 0 {
                    let res = (api.object_call_object)(rt.runner, tuple);
                    if !res.is_null() {
                        code = (api.long_as_long)(res) as i32;
                        (api.dec_ref)(res);
                    } else {
                        (api.err_print)();
                    }
                } else {
                    (api.err_print)();
                }
                (api.dec_ref)(tuple);
            } else {
                if !tuple.is_null() {
                    (api.dec_ref)(tuple);
                }
                if !tool_obj.is_null() {
                    (api.dec_ref)(tool_obj);
                }
                if !log_obj.is_null() {
                    (api.dec_ref)(log_obj);
                }
                (api.dec_ref)(args_list);
                (api.dec_ref)(env_list);
                (api.err_print)();
            }
        } else {
            if !args_list.is_null() {
                (api.dec_ref)(args_list);
            }
            if !env_list.is_null() {
                (api.dec_ref)(env_list);
            }
            (api.err_print)();
        }

        let was_interrupted = hooks.on_finish();
        if was_interrupted {
            // Clear any undelivered async exception so it cannot hit the next run.
            let _ = (api.set_async_exc)(tid, ptr::null_mut());
            if code != 0 {
                code = EXIT_INTERRUPTED;
            }
        }
        if !(api.err_occurred)().is_null() {
            (api.err_clear)();
        }
        (api.gil_release)(gil);
        code
    }
}

/// Send an asynchronous `KeyboardInterrupt` to the running Python thread (`dm_pack.c` contract).
///
/// Acquires the GIL and invokes `PyThreadState_SetAsyncExc(tid, PyExc_KeyboardInterrupt)`.
/// Returns `true` when CPython reported at least one thread state updated.
pub fn interrupt_python_thread(tid: c_ulong, is_still_running: impl FnOnce() -> bool) -> bool {
    let Some(rt) = PYTHON_RT.get() else {
        return false;
    };
    let api = &rt.api;
    // SAFETY: Acquiring the GIL serializes `PyThreadState_SetAsyncExc` with the interpreter.
    unsafe {
        let gil = (api.gil_ensure)();
        let sent = if is_still_running() {
            let exc = *api.exc_keyboard_interrupt;
            if exc.is_null() {
                false
            } else {
                (api.set_async_exc)(tid, exc) > 0
            }
        } else {
            false
        };
        (api.gil_release)(gil);
        sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_source_matches_dm_pack_c_verbatim() {
        let dm_pack =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../android/ondevice/dm_pack.c");
        if !dm_pack.is_file() {
            return;
        }
        let src = std::fs::read_to_string(&dm_pack).unwrap();
        let start = src.find("static const char RUNNER[] =").unwrap();
        let rest = &src[start..];
        let end = rest.find("\";\n").unwrap() + 2;
        let block = &rest[..end];

        let mut extracted = String::new();
        for line in block.lines().skip(1) {
            let t = line.trim();
            if let Some(inner) = t.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                let unescaped = inner
                    .replace("\\n", "\n")
                    .replace("\\'", "'")
                    .replace("\\\"", "\"")
                    .replace("\\\\", "\\");
                extracted.push_str(&unescaped);
            } else if let Some(inner) = t.strip_prefix('"').and_then(|s| s.strip_suffix("\";")) {
                let unescaped = inner
                    .replace("\\n", "\n")
                    .replace("\\'", "'")
                    .replace("\\\"", "\"")
                    .replace("\\\\", "\\");
                extracted.push_str(&unescaped);
            }
        }
        assert_eq!(RUNNER, extracted);
    }
}
