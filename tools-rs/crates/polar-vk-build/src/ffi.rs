//! Native FFI bridges for `libdmsh_xlate.so` (`dmsh_xlate_main`) and
//! `libSPIRV-Tools-shared.so` (`spvValidateWithOptions`), plus CLI subprocess fallbacks.
//!
//! Safety guarantees:
//! - Every `spvContextCreate` / `spvValidatorOptionsCreate` handle is wrapped in a
//!   per-thread RAII `SpirvValSession` whose `Drop` unconditionally calls
//!   `spvContextDestroy` and `spvValidatorOptionsDestroy` while keeping `Arc<SpirvValLibInner>`
//!   alive so the shared library cannot unload before handles are destroyed.
//! - Pointer null/alignment/length checks guard every FFI boundary.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;
use std::sync::Arc;

use libloading::Library;
use polar_core::{EnvOverlay, PolarError, Result};
use polar_xlate::{XlateError, XlateJob, XlateOutput};
use serde_json::{Map, Value};

use crate::tool_lock::{which_in_env, xlate_command};

/// Environment variable controlling SPIR-V validation mode (`full`, `fast`, or `off`).
pub const ENV_VK_VALIDATE: &str = "DMSH_VK_VALIDATE";

/// Result-cache `"val"` stamp for [`ValidateMode::Fast`] (`polar_spv::verify_fast`).
pub const FAST_VAL_ID: &str = "fast-spv-v1";

/// Result-cache `"val"` stamp for [`ValidateMode::Off`] (validation skipped).
pub const OFF_VAL_ID: &str = "none";

/// SPIR-V validation mode selected via [`ENV_VK_VALIDATE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidateMode {
    /// Full `spirv-val --target-env vulkan1.3` validation (default).
    Full,
    /// Fast pure-Rust 2-pass structural verifier (`polar_spv::verify_fast`); never `dlopen`s
    /// `libSPIRV-Tools-shared.so`.
    Fast,
    /// Skip SPIR-V validation completely (benchmark / opt-in); never `dlopen`s
    /// `libSPIRV-Tools-shared.so`.
    Off,
}

impl ValidateMode {
    /// Parse `DMSH_VK_VALIDATE`. Unset or empty defaults to [`ValidateMode::Full`].
    pub fn from_env_value(val: Option<&str>) -> Result<Self> {
        let Some(raw) = val else {
            return Ok(Self::Full);
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(Self::Full);
        }
        match trimmed.to_ascii_lowercase().as_str() {
            "full" | "1" | "true" | "spirv-val" => Ok(Self::Full),
            "fast" | "structural" => Ok(Self::Fast),
            "off" | "0" | "false" | "none" => Ok(Self::Off),
            _ => Err(PolarError::InvalidInput(format!(
                "invalid {ENV_VK_VALIDATE}={raw:?}: expected full, fast, or off"
            ))),
        }
    }

    /// Canonical lowercase mode string.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Fast => "fast",
            Self::Off => "off",
        }
    }
}

/// Return `true` when `path` names a shared library (`.so` / `.dylib`).
pub fn is_lib(path: &str) -> bool {
    path.ends_with(".so") || path.ends_with(".dylib")
}

/// Translator invocation result matching `vk_android_build.py::Done`.
#[derive(Debug, Clone)]
pub struct XlateDone {
    pub returncode: i32,
    pub stdout: String,
    pub stderr: String,
}

type DmshXlateMainFn = unsafe extern "C" fn(c_int, *const *const c_char, *const c_char) -> c_int;

/// In-process translator shared library (`libdmsh_xlate.so` / `libdmsh_xlate.dylib`).
pub struct XlateLib {
    _lib: Library,
    main_fn: DmshXlateMainFn,
    pub path: String,
}

// SAFETY: `dmsh_xlate_main` is re-entrant up to the caller's `XLATE_GATE` semaphore,
// matching `vk_android_build.py::XlateLib` (ctypes releases the GIL for parallel calls).
unsafe impl Send for XlateLib {}
unsafe impl Sync for XlateLib {}

impl XlateLib {
    pub fn open(path: &str) -> Result<Self> {
        // SAFETY: Loading the translator shared library specified by `XLATE` (or Android linker soname).
        let lib = unsafe { Library::new(path) }.map_err(|e| {
            PolarError::InvalidInput(format!("loading translator library {path}: {e}"))
        })?;
        // SAFETY: Resolving `dmsh_xlate_main`; function pointer stays valid while `_lib` lives in `Self`.
        let main_fn = unsafe {
            let sym = lib
                .get::<DmshXlateMainFn>(b"dmsh_xlate_main\0")
                .map_err(|e| {
                    PolarError::InvalidInput(format!("{path}: missing symbol dmsh_xlate_main: {e}"))
                })?;
            *sym
        };
        Ok(Self {
            _lib: lib,
            main_fn,
            path: path.to_owned(),
        })
    }

    pub fn call(&self, args: &[&str], log_path: &Path) -> Result<XlateDone> {
        let mut c_args = Vec::with_capacity(args.len());
        for a in args {
            let cs = CString::new(*a).map_err(|_| {
                PolarError::InvalidInput(format!("translator argument contains NUL byte: {a:?}"))
            })?;
            c_args.push(cs);
        }
        let ptrs: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
        let log_str = log_path.to_string_lossy();
        let c_log = CString::new(log_str.as_ref()).map_err(|_| {
            PolarError::InvalidInput(format!(
                "translator log path contains NUL byte: {log_str:?}"
            ))
        })?;
        let argc = c_int::try_from(ptrs.len())
            .map_err(|_| PolarError::InvalidInput("too many translator arguments".to_owned()))?;
        let argv_ptr = if ptrs.is_empty() {
            ptr::null()
        } else {
            ptrs.as_ptr()
        };
        // SAFETY: `argv_ptr` points to `argc` valid NUL-terminated C strings (`c_args` alive
        // throughout call), and `c_log` is a valid NUL-terminated C string.
        let rc = unsafe { (self.main_fn)(argc, argv_ptr, c_log.as_ptr()) };
        let text = match fs::read(log_path) {
            Ok(bytes) => {
                let _ = fs::remove_file(log_path);
                String::from_utf8_lossy(&bytes).into_owned()
            }
            Err(_) => String::new(),
        };
        Ok(XlateDone {
            returncode: rc,
            stdout: text.clone(),
            stderr: text,
        })
    }
}

/// Unified translator runner: in-process C# `libdmsh_xlate.so`, external CLI
/// (`dotnet dmsh_xlate.dll`), or pure-Rust in-memory `polar-xlate` (`InProcessRust`).
pub enum XlateRunner {
    Lib(XlateLib),
    Program { cmd: Vec<String>, env: EnvOverlay },
    InProcessRust,
}

impl XlateRunner {
    pub fn open(xlate_path: &str, env: &EnvOverlay) -> Result<Self> {
        if is_lib(xlate_path) {
            Ok(Self::Lib(XlateLib::open(xlate_path)?))
        } else {
            let cmd = xlate_command(Path::new(xlate_path), env);
            Ok(Self::Program {
                cmd,
                env: env.clone(),
            })
        }
    }

    /// Construct a pure-Rust in-memory translator runner (does not load `libdmsh_xlate.so`).
    #[inline]
    pub const fn in_process_rust() -> Self {
        Self::InProcessRust
    }

    pub fn as_lib(&self) -> Option<&XlateLib> {
        match self {
            Self::Lib(l) => Some(l),
            Self::Program { .. } | Self::InProcessRust => None,
        }
    }

    pub fn is_lib(&self) -> bool {
        matches!(self, Self::Lib(_))
    }

    pub fn is_rust(&self) -> bool {
        matches!(self, Self::InProcessRust)
    }

    /// Translate one shader completely in RAM using `polar-xlate` (zero disk I/O).
    pub fn translate_in_memory(
        code: &[u8],
        job: &Map<String, Value>,
    ) -> std::result::Result<XlateOutput, XlateError> {
        let xlate_job = XlateJob::from_json_object(job)?;
        polar_xlate::translate_job_in_memory(code, &xlate_job)
    }

    /// Translate one shader in RAM while reusing a per-worker [`polar_xlate::XlateScratch`].
    pub fn translate_in_memory_with_scratch(
        code: &[u8],
        job: &Map<String, Value>,
        scratch: &mut polar_xlate::XlateScratch,
    ) -> std::result::Result<XlateOutput, XlateError> {
        let xlate_job = XlateJob::from_json_object(job)?;
        polar_xlate::translate_job_in_memory_with_scratch(code, &xlate_job, scratch)
    }

    pub fn translate(
        &self,
        job_json_path: &Path,
        out_dir: &Path,
        log_path: &Path,
    ) -> Result<XlateDone> {
        let jp = job_json_path.to_string_lossy();
        let od = out_dir.to_string_lossy();
        match self {
            Self::Lib(lib) => lib.call(&[jp.as_ref(), od.as_ref()], log_path),
            Self::Program { cmd, env } => {
                let Some((prog, rest)) = cmd.split_first() else {
                    return Err(PolarError::InvalidInput(
                        "empty translator command".to_owned(),
                    ));
                };
                let mut c = Command::new(prog);
                c.args(rest).arg(job_json_path).arg(out_dir);
                for (k, v) in env.iter() {
                    c.env(k, v);
                }
                let out = c
                    .output()
                    .map_err(|e| PolarError::io(format!("executing translator {prog}"), e))?;
                Ok(XlateDone {
                    returncode: out.status.code().unwrap_or(-1),
                    stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                })
            }
            Self::InProcessRust => {
                let text = fs::read_to_string(job_json_path).map_err(|e| {
                    PolarError::io(format!("reading {}", job_json_path.display()), e)
                })?;
                let val: Value = serde_json::from_str(&text).map_err(|e| {
                    PolarError::InvalidInput(format!("parsing {}: {e}", job_json_path.display()))
                })?;
                let jobs = val.as_array().ok_or_else(|| {
                    PolarError::InvalidInput(format!(
                        "{}: expected JSON array",
                        job_json_path.display()
                    ))
                })?;
                fs::create_dir_all(out_dir)
                    .map_err(|e| PolarError::io(format!("creating {}", out_dir.display()), e))?;

                let mut ok = 0usize;
                let mut bad = 0usize;
                let mut stderr = String::new();
                for entry in jobs {
                    let Some(obj) = entry.as_object() else {
                        bad += 1;
                        stderr.push_str("[RED] unknown: job entry is not a JSON object\n");
                        continue;
                    };
                    let key = obj.get("key").and_then(Value::as_str).unwrap_or("unknown");
                    let code_path = match obj.get("code").and_then(Value::as_str) {
                        Some(p) => p,
                        None => {
                            bad += 1;
                            stderr.push_str(&format!("[RED] {key}: missing 'code' path\n"));
                            continue;
                        }
                    };
                    let code = match fs::read(code_path) {
                        Ok(b) => b,
                        Err(e) => {
                            bad += 1;
                            stderr.push_str(&format!("[RED] {key}: IOError: {e}\n"));
                            continue;
                        }
                    };
                    match Self::translate_in_memory(&code, obj) {
                        Ok(out) => {
                            let spv_bytes: Vec<u8> = out
                                .spirv_words
                                .iter()
                                .flat_map(|w| w.to_le_bytes())
                                .collect();
                            fs::write(out_dir.join(format!("{key}.spv")), spv_bytes)
                                .map_err(|e| PolarError::io(format!("writing {key}.spv"), e))?;
                            if let Some(reader) = out.reader_spirv_words {
                                let reader_bytes: Vec<u8> =
                                    reader.iter().flat_map(|w| w.to_le_bytes()).collect();
                                fs::write(out_dir.join(format!("{key}.reader.spv")), reader_bytes)
                                    .map_err(|e| {
                                        PolarError::io(format!("writing {key}.reader.spv"), e)
                                    })?;
                            }
                            let res_text =
                                serde_json::to_string_pretty(&out.res_json).map_err(|e| {
                                    PolarError::InvalidInput(format!(
                                        "serializing {key}.res.json: {e}"
                                    ))
                                })?;
                            fs::write(out_dir.join(format!("{key}.res.json")), res_text).map_err(
                                |e| PolarError::io(format!("writing {key}.res.json"), e),
                            )?;
                            ok += 1;
                        }
                        Err(e) => {
                            bad += 1;
                            let first_line = e.to_string();
                            let msg = first_line.lines().next().unwrap_or("translation failed");
                            stderr.push_str(&format!("[RED] {key}: {msg}\n"));
                        }
                    }
                }
                Ok(XlateDone {
                    returncode: if bad == 0 { 0 } else { 1 },
                    stdout: format!("translated: {ok} ok, {bad} failed\n"),
                    stderr,
                })
            }
        }
    }
}

// ---- libSPIRV-Tools-shared.so FFI ----

#[repr(C)]
struct SpvConstBinary {
    code: *const u32,
    word_count: usize,
}

#[repr(C)]
struct SpvDiagnostic {
    line: usize,
    column: usize,
    index: usize,
    error: *const c_char,
    is_text_source: bool,
}

type SpvParseTargetEnvFn = unsafe extern "C" fn(*const c_char, *mut c_int) -> bool;
type SpvContextCreateFn = unsafe extern "C" fn(c_int) -> *mut c_void;
type SpvContextDestroyFn = unsafe extern "C" fn(*mut c_void);
type SpvValidatorOptionsCreateFn = unsafe extern "C" fn() -> *mut c_void;
type SpvValidatorOptionsDestroyFn = unsafe extern "C" fn(*mut c_void);
type SpvValidatorOptionsSetFriendlyNamesFn = unsafe extern "C" fn(*mut c_void, bool);
type SpvValidateWithOptionsFn = unsafe extern "C" fn(
    *const c_void,
    *const c_void,
    *const SpvConstBinary,
    *mut *mut SpvDiagnostic,
) -> c_int;
type SpvDiagnosticDestroyFn = unsafe extern "C" fn(*mut SpvDiagnostic);
type SpvSoftwareVersionDetailsFn = unsafe extern "C" fn() -> *const c_char;

struct SpirvValLibInner {
    _lib: Library,
    env: c_int,
    context_create: SpvContextCreateFn,
    context_destroy: SpvContextDestroyFn,
    options_create: SpvValidatorOptionsCreateFn,
    options_destroy: SpvValidatorOptionsDestroyFn,
    set_friendly_names: Option<SpvValidatorOptionsSetFriendlyNamesFn>,
    validate_with_options: SpvValidateWithOptionsFn,
    diagnostic_destroy: SpvDiagnosticDestroyFn,
    version: String,
}

impl SpirvValLibInner {
    /// Configure a freshly created `spv_validator_options` handle.
    ///
    /// Both the fast-path `opt` (`friendly_names = false`) and the lazy diagnostic-rerun
    /// `opt_diag` (`friendly_names = true`) pass through this helper so every other SPIRV-Tools
    /// validator option stays identical.
    ///
    /// # Safety
    /// `opt` must be a valid non-null handle returned by `spvValidatorOptionsCreate` from `_lib`.
    unsafe fn configure_validator_options(&self, opt: *mut c_void, friendly_names: bool) {
        if let Some(set_friendly) = self.set_friendly_names {
            // SAFETY: `set_friendly` is a valid C function pointer from `_lib`, and caller
            // guarantees `opt` is a live `spv_validator_options` handle.
            unsafe { set_friendly(opt, friendly_names) };
        }
    }
}

// SAFETY: `libSPIRV-Tools-shared` exposes thread-safe creation/destruction of per-thread
// `spv_context` and `spv_validator_options` handles. Each `SpirvValSession` owns its own
// context and options exclusively on one thread.
unsafe impl Send for SpirvValLibInner {}
unsafe impl Sync for SpirvValLibInner {}

/// Loaded `libSPIRV-Tools-shared.so` library handle.
#[derive(Clone)]
pub struct SpirvValLib {
    inner: Arc<SpirvValLibInner>,
}

impl SpirvValLib {
    pub fn open(path: &str) -> Result<Self> {
        // SAFETY: Loading SPIRV-Tools shared library from known system/env/Android path.
        let lib = unsafe { Library::new(path) }
            .map_err(|e| PolarError::InvalidInput(format!("loading {path}: {e}")))?;

        // SAFETY: Resolving documented C ABI entrypoints from `spirv-tools/libspirv.h`.
        // Function pointers stay valid for the lifetime of `_lib` stored inside `Arc<SpirvValLibInner>`.
        let (
            parse_target_env,
            context_create,
            context_destroy,
            options_create,
            options_destroy,
            set_friendly_names,
            validate_with_options,
            diagnostic_destroy,
            version_details,
        ) = unsafe {
            let parse_target_env = *lib
                .get::<SpvParseTargetEnvFn>(b"spvParseTargetEnv\0")
                .map_err(|e| PolarError::InvalidInput(format!("{path}: spvParseTargetEnv: {e}")))?;
            let context_create = *lib
                .get::<SpvContextCreateFn>(b"spvContextCreate\0")
                .map_err(|e| PolarError::InvalidInput(format!("{path}: spvContextCreate: {e}")))?;
            let context_destroy = *lib
                .get::<SpvContextDestroyFn>(b"spvContextDestroy\0")
                .map_err(|e| PolarError::InvalidInput(format!("{path}: spvContextDestroy: {e}")))?;
            let options_create = *lib
                .get::<SpvValidatorOptionsCreateFn>(b"spvValidatorOptionsCreate\0")
                .map_err(|e| {
                    PolarError::InvalidInput(format!("{path}: spvValidatorOptionsCreate: {e}"))
                })?;
            let options_destroy = *lib
                .get::<SpvValidatorOptionsDestroyFn>(b"spvValidatorOptionsDestroy\0")
                .map_err(|e| {
                    PolarError::InvalidInput(format!("{path}: spvValidatorOptionsDestroy: {e}"))
                })?;
            // Optional symbol: older SPIRV-Tools builds may not export
            // `spvValidatorOptionsSetFriendlyNames`; fall back cleanly when absent.
            let set_friendly_names = lib
                .get::<SpvValidatorOptionsSetFriendlyNamesFn>(
                    b"spvValidatorOptionsSetFriendlyNames\0",
                )
                .ok()
                .map(|sym| *sym);
            let validate_with_options = *lib
                .get::<SpvValidateWithOptionsFn>(b"spvValidateWithOptions\0")
                .map_err(|e| {
                    PolarError::InvalidInput(format!("{path}: spvValidateWithOptions: {e}"))
                })?;
            let diagnostic_destroy = *lib
                .get::<SpvDiagnosticDestroyFn>(b"spvDiagnosticDestroy\0")
                .map_err(|e| {
                    PolarError::InvalidInput(format!("{path}: spvDiagnosticDestroy: {e}"))
                })?;
            let version_details = *lib
                .get::<SpvSoftwareVersionDetailsFn>(b"spvSoftwareVersionDetailsString\0")
                .map_err(|e| {
                    PolarError::InvalidInput(format!(
                        "{path}: spvSoftwareVersionDetailsString: {e}"
                    ))
                })?;
            (
                parse_target_env,
                context_create,
                context_destroy,
                options_create,
                options_destroy,
                set_friendly_names,
                validate_with_options,
                diagnostic_destroy,
                version_details,
            )
        };

        let mut env_val: c_int = 0;
        let target = c"vulkan1.3";
        // SAFETY: `target` is a static NUL-terminated string and `env_val` is valid writable storage.
        let ok = unsafe { parse_target_env(target.as_ptr(), &mut env_val) };
        if !ok {
            return Err(PolarError::InvalidInput(format!(
                "{path}: no vulkan1.3 target environment"
            )));
        }

        // SAFETY: `spvSoftwareVersionDetailsString` returns a static NUL-terminated string.
        let ver_ptr = unsafe { version_details() };
        let version = if ver_ptr.is_null() {
            "unknown".to_owned()
        } else {
            // SAFETY: Non-null static NUL-terminated C string returned by SPIRV-Tools.
            unsafe { CStr::from_ptr(ver_ptr) }
                .to_string_lossy()
                .trim()
                .to_owned()
        };

        Ok(Self {
            inner: Arc::new(SpirvValLibInner {
                _lib: lib,
                env: env_val,
                context_create,
                context_destroy,
                options_create,
                options_destroy,
                set_friendly_names,
                validate_with_options,
                diagnostic_destroy,
                version,
            }),
        })
    }

    pub fn version(&self) -> &str {
        &self.inner.version
    }

    /// Create a per-thread validation session whose `Drop` frees `spv_context` and all
    /// `spv_validator_options` handles before the library can unload.
    pub fn session(&self) -> Result<SpirvValSession> {
        // SAFETY: `context_create` and `options_create` are valid C functions from `_lib`.
        let ctx = unsafe { (self.inner.context_create)(self.inner.env) };
        if ctx.is_null() {
            return Err(PolarError::InvalidInput(
                "spvContextCreate returned null".to_owned(),
            ));
        }
        let opt = unsafe { (self.inner.options_create)() };
        if opt.is_null() {
            // SAFETY: `ctx` was created above and is not null.
            unsafe { (self.inner.context_destroy)(ctx) };
            return Err(PolarError::InvalidInput(
                "spvValidatorOptionsCreate returned null".to_owned(),
            ));
        }
        // SAFETY: `opt` was just created above and is non-null.
        unsafe { self.inner.configure_validator_options(opt, false) };
        Ok(SpirvValSession {
            inner: Arc::clone(&self.inner),
            ctx,
            opt,
            opt_diag: ptr::null_mut(),
            words_buf: Vec::new(),
        })
    }
}

/// Per-thread SPIRV-Tools validator session with deterministic RAII `Drop` cleanup.
///
/// Reuses `words_buf` across validations on the same thread to avoid repeated allocations.
pub struct SpirvValSession {
    inner: Arc<SpirvValLibInner>,
    ctx: *mut c_void,
    opt: *mut c_void,
    opt_diag: *mut c_void,
    words_buf: Vec<u32>,
}

impl SpirvValSession {
    /// Validate SPIR-V bytes against `vulkan1.3`. Returns `None` when valid, or the first line
    /// of the diagnostic error matching `vk_android_build.py::SpirvValLib.__call__`.
    pub fn validate(&mut self, data: &[u8]) -> Option<String> {
        let word_count = data.len() / 4;
        self.words_buf.clear();
        self.words_buf.reserve(word_count);
        for chunk in data.as_chunks::<4>().0 {
            self.words_buf.push(u32::from_le_bytes(*chunk));
        }
        let binary = SpvConstBinary {
            code: if self.words_buf.is_empty() {
                ptr::null()
            } else {
                self.words_buf.as_ptr()
            },
            word_count: self.words_buf.len(),
        };
        let mut diag: *mut SpvDiagnostic = ptr::null_mut();
        // SAFETY: `self.ctx` and `self.opt` are valid handles created by `_lib` and owned
        // exclusively by this `&mut self`; `binary` points to `self.words_buf`.
        let mut rc =
            unsafe { (self.inner.validate_with_options)(self.ctx, self.opt, &binary, &mut diag) };
        if rc != 0 && self.inner.set_friendly_names.is_some() {
            // Re-run once on failure with `friendly_names = true` so error messages keep full
            // human-readable SPIR-V names while the passing fast path saves ~31% CPU.
            if self.opt_diag.is_null() {
                // SAFETY: `options_create` is a valid C function from `_lib`.
                let opt_d = unsafe { (self.inner.options_create)() };
                if !opt_d.is_null() {
                    // SAFETY: `opt_d` was just created above and is non-null.
                    unsafe { self.inner.configure_validator_options(opt_d, true) };
                    self.opt_diag = opt_d;
                }
            }
            if !self.opt_diag.is_null() {
                if !diag.is_null() {
                    // SAFETY: `diag` was allocated by `spvValidateWithOptions` and is destroyed once.
                    unsafe { (self.inner.diagnostic_destroy)(diag) };
                    diag = ptr::null_mut();
                }
                // SAFETY: `self.ctx` and `self.opt_diag` are live handles owned by `&mut self`.
                rc = unsafe {
                    (self.inner.validate_with_options)(self.ctx, self.opt_diag, &binary, &mut diag)
                };
            }
        }
        let msg = if rc != 0 {
            if !diag.is_null() {
                // SAFETY: `diag` is non-null and allocated by `spvValidateWithOptions`.
                let d = unsafe { &*diag };
                let err_str = if d.error.is_null() {
                    String::new()
                } else {
                    // SAFETY: `d.error` is a valid NUL-terminated C string owned by `diag`.
                    unsafe { CStr::from_ptr(d.error) }
                        .to_string_lossy()
                        .into_owned()
                };
                Some(format!("error: line {}: {err_str}", d.index))
            } else {
                Some(format!("spvValidateWithOptions returned {rc}"))
            }
        } else {
            None
        };
        if !diag.is_null() {
            // SAFETY: `diag` was allocated by `spvValidateWithOptions` and is destroyed once.
            unsafe { (self.inner.diagnostic_destroy)(diag) };
        }
        msg.map(|m| {
            m.lines()
                .next()
                .map(str::to_owned)
                .unwrap_or_else(|| "spirv-val failed".to_owned())
        })
    }
}

impl Drop for SpirvValSession {
    fn drop(&mut self) {
        if !self.opt_diag.is_null() {
            // SAFETY: `self.opt_diag` was returned by `spvValidatorOptionsCreate` and freed once here.
            unsafe { (self.inner.options_destroy)(self.opt_diag) };
            self.opt_diag = ptr::null_mut();
        }
        if !self.opt.is_null() {
            // SAFETY: `self.opt` was returned by `spvValidatorOptionsCreate` and freed once here.
            unsafe { (self.inner.options_destroy)(self.opt) };
            self.opt = ptr::null_mut();
        }
        if !self.ctx.is_null() {
            // SAFETY: `self.ctx` was returned by `spvContextCreate` and freed once here.
            unsafe { (self.inner.context_destroy)(self.ctx) };
            self.ctx = ptr::null_mut();
        }
    }
}

/// Search standard desktop and Android paths for `libSPIRV-Tools-shared`
/// (matching `vk_android_build.py::find_spirv_val_lib`).
pub fn find_spirv_val_lib() -> Option<SpirvValLib> {
    let cands = [
        "/usr/lib64/libSPIRV-Tools-shared.so",
        "/usr/lib/x86_64-linux-gnu/libSPIRV-Tools-shared.so",
        "/usr/lib/aarch64-linux-gnu/libSPIRV-Tools-shared.so",
        "/usr/lib/libSPIRV-Tools-shared.so",
        "/opt/homebrew/lib/libSPIRV-Tools-shared.dylib",
        "/usr/local/lib/libSPIRV-Tools-shared.dylib",
        "libSPIRV-Tools-shared.so",
        "libSPIRV-Tools-shared.dylib",
    ];
    for p in cands {
        if p.contains('/') && !Path::new(p).exists() {
            continue;
        }
        if let Ok(lib) = SpirvValLib::open(p) {
            return Some(lib);
        }
    }
    None
}

/// Unified SPIR-V validator: in-process `libSPIRV-Tools-shared`, `spirv-val` CLI fallback,
/// fast pure-Rust structural verifier (`Fast`), or disabled (`Off`).
#[derive(Clone)]
pub enum SpirvValidator {
    Lib(SpirvValLib),
    Program {
        path: PathBuf,
        version: String,
        work_dir: Option<PathBuf>,
    },
    Fast,
    Off,
}

/// Per-thread validator handle (wraps `SpirvValSession` for in-process `Full` mode, or reusable
/// `polar_spv::VerifyScratch` for `Fast` mode).
pub enum ValidatorHandle {
    Lib(SpirvValSession),
    Program {
        path: PathBuf,
        work_dir: Option<PathBuf>,
    },
    Fast(polar_spv::VerifyScratch),
    Off,
}

impl SpirvValidator {
    /// Resolve validator for `mode`. `Fast` and `Off` return immediately without `dlopen`ing
    /// `libSPIRV-Tools-shared.so` or probing `spirv-val` on `PATH`.
    pub fn resolve_for_mode(env: &EnvOverlay, mode: ValidateMode) -> Result<Self> {
        match mode {
            ValidateMode::Full => Self::resolve(env),
            ValidateMode::Fast => Ok(Self::Fast),
            ValidateMode::Off => Ok(Self::Off),
        }
    }

    /// Resolve full `spirv-val` validator from `SPIRV_VAL`, else `find_spirv_val_lib()`, else
    /// `spirv-val` on `PATH` (matching `vk_android_build.py`).
    pub fn resolve(env: &EnvOverlay) -> Result<Self> {
        let work_dir = env.get_non_empty("WORK").map(PathBuf::from);
        if let Some(p) = env.get_non_empty("SPIRV_VAL") {
            return Self::from_path(p, work_dir);
        }
        if let Some(lib) = find_spirv_val_lib() {
            return Ok(Self::Lib(lib));
        }
        if let Some(cli) = which_in_env("spirv-val", env) {
            return Self::from_program(cli, work_dir);
        }
        Err(PolarError::InvalidInput(
            "no spirv-val (SPIRV-Tools: brew install spirv-tools, or micromamba install -c conda-forge spirv-tools)"
                .to_owned(),
        ))
    }

    /// Resolve validator explicitly from a path (`--check` or `SPIRV_VAL=...`).
    pub fn from_path(path: &str, work_dir: Option<PathBuf>) -> Result<Self> {
        if is_lib(path) {
            Ok(Self::Lib(SpirvValLib::open(path)?))
        } else {
            Self::from_program(PathBuf::from(path), work_dir)
        }
    }

    fn from_program(path: PathBuf, work_dir: Option<PathBuf>) -> Result<Self> {
        let out = Command::new(&path)
            .arg("--version")
            .output()
            .map_err(|e| PolarError::io(format!("running {} --version", path.display()), e))?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let version = stdout
            .trim()
            .lines()
            .next()
            .map(str::to_owned)
            .unwrap_or_else(|| "unknown".to_owned());
        Ok(Self::Program {
            path,
            version,
            work_dir,
        })
    }

    pub fn version(&self) -> &str {
        match self {
            Self::Lib(l) => l.version(),
            Self::Program { version, .. } => version,
            Self::Fast => FAST_VAL_ID,
            Self::Off => OFF_VAL_ID,
        }
    }

    pub const fn mode(&self) -> ValidateMode {
        match self {
            Self::Lib(_) | Self::Program { .. } => ValidateMode::Full,
            Self::Fast => ValidateMode::Fast,
            Self::Off => ValidateMode::Off,
        }
    }

    pub fn is_lib(&self) -> bool {
        matches!(self, Self::Lib(_))
    }

    pub fn handle(&self) -> Result<ValidatorHandle> {
        match self {
            Self::Lib(l) => Ok(ValidatorHandle::Lib(l.session()?)),
            Self::Program { path, work_dir, .. } => Ok(ValidatorHandle::Program {
                path: path.clone(),
                work_dir: work_dir.clone(),
            }),
            Self::Fast => Ok(ValidatorHandle::Fast(polar_spv::VerifyScratch::default())),
            Self::Off => Ok(ValidatorHandle::Off),
        }
    }
}

impl ValidatorHandle {
    pub fn validate(&mut self, data: &[u8]) -> Option<String> {
        match self {
            Self::Lib(s) => s.validate(data),
            Self::Program { path, work_dir } => {
                let mut builder = tempfile::Builder::new();
                builder.suffix(".spv");
                let tmp = match work_dir.as_deref() {
                    Some(d) => builder.tempfile_in(d),
                    None => builder.tempfile(),
                };
                let mut f = match tmp {
                    Ok(f) => f,
                    Err(e) => return Some(format!("spirv-val temp file error: {e}")),
                };
                if let Err(e) = f.write_all(data).and_then(|()| f.flush()) {
                    return Some(format!("spirv-val write error: {e}"));
                }
                let out = match Command::new(path)
                    .arg("--target-env")
                    .arg("vulkan1.3")
                    .arg(f.path())
                    .output()
                {
                    Ok(o) => o,
                    Err(e) => return Some(format!("spirv-val exec error: {e}")),
                };
                if out.status.success() {
                    return None;
                }
                let stderr = String::from_utf8_lossy(&out.stderr);
                let stdout = String::from_utf8_lossy(&out.stdout);
                let text = if !stderr.trim().is_empty() {
                    stderr.trim()
                } else if !stdout.trim().is_empty() {
                    stdout.trim()
                } else {
                    return Some(format!("exit {}", out.status.code().unwrap_or(-1)));
                };
                Some(
                    text.lines()
                        .next()
                        .map(str::to_owned)
                        .unwrap_or_else(|| "spirv-val failed".to_owned()),
                )
            }
            Self::Fast(scratch) => {
                polar_spv::verify_fast_with_scratch(data, scratch).map(|e| format!("fast-val: {e}"))
            }
            Self::Off => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_mode_parses_all_aliases_and_rejects_unknown() {
        assert_eq!(
            ValidateMode::from_env_value(None).ok(),
            Some(ValidateMode::Full)
        );
        assert_eq!(
            ValidateMode::from_env_value(Some("")).ok(),
            Some(ValidateMode::Full)
        );
        assert_eq!(
            ValidateMode::from_env_value(Some("  ")).ok(),
            Some(ValidateMode::Full)
        );
        for v in ["full", "FULL", "1", "true", "spirv-val", " True "] {
            assert_eq!(
                ValidateMode::from_env_value(Some(v)).ok(),
                Some(ValidateMode::Full),
                "expected Full for {v:?}"
            );
        }
        for v in ["fast", "FAST", "structural", " Structural "] {
            assert_eq!(
                ValidateMode::from_env_value(Some(v)).ok(),
                Some(ValidateMode::Fast),
                "expected Fast for {v:?}"
            );
        }
        for v in ["off", "OFF", "0", "false", "none", " None "] {
            assert_eq!(
                ValidateMode::from_env_value(Some(v)).ok(),
                Some(ValidateMode::Off),
                "expected Off for {v:?}"
            );
        }
        for bad in ["bogus", "2", "partial", "skip"] {
            assert!(
                ValidateMode::from_env_value(Some(bad)).is_err(),
                "expected Err for {bad:?}"
            );
        }
    }

    #[test]
    fn resolve_for_mode_fast_and_off_skip_dlopen() {
        let mut env = EnvOverlay::empty();
        env.set("SPIRV_VAL", "/nonexistent/libSPIRV-Tools-shared.so");

        // Full mode must fail when SPIRV_VAL points to a missing library.
        assert!(SpirvValidator::resolve_for_mode(&env, ValidateMode::Full).is_err());

        // Fast and Off succeed without touching libSPIRV-Tools-shared.so.
        let fast = SpirvValidator::resolve_for_mode(&env, ValidateMode::Fast)
            .unwrap_or_else(|e| panic!("fast resolve failed: {e}"));
        assert_eq!(fast.mode(), ValidateMode::Fast);
        assert_eq!(fast.version(), FAST_VAL_ID);
        assert!(!fast.is_lib());
        let mut fh = fast.handle().unwrap_or_else(|e| panic!("fast handle: {e}"));
        let err = fh.validate(&[0x03, 0x02, 0x23, 0x07, 0, 0, 0, 0]);
        assert!(
            err.as_deref().is_some_and(|m| m.starts_with("fast-val: ")),
            "expected fast-val prefix, got {err:?}"
        );

        let off = SpirvValidator::resolve_for_mode(&env, ValidateMode::Off)
            .unwrap_or_else(|e| panic!("off resolve failed: {e}"));
        assert_eq!(off.mode(), ValidateMode::Off);
        assert_eq!(off.version(), OFF_VAL_ID);
        assert!(!off.is_lib());
        let mut oh = off.handle().unwrap_or_else(|e| panic!("off handle: {e}"));
        assert_eq!(oh.validate(&[0x03, 0x02, 0x23, 0x07, 0, 0, 0, 0]), None);
    }

    #[test]
    fn spirv_val_lib_creates_and_drops_sessions_cleanly() {
        let Some(lib) = find_spirv_val_lib() else {
            return;
        };
        assert!(!lib.version().is_empty());
        // Exercise multiple session creations and drops (verifying Drop frees C handles cleanly,
        // including lazy `opt_diag` creation on invalid modules with `friendly_names = false`).
        for _ in 0..4 {
            let mut sess = lib.session().expect("session");
            // Invalid tiny module should fail validation and emit non-empty diagnostic via opt_diag.
            let err = sess.validate(&[0x03, 0x02, 0x23, 0x07, 0, 0, 0, 0]);
            assert!(
                err.as_deref().is_some_and(|m| !m.trim().is_empty()),
                "expected non-empty diagnostic, got {err:?}"
            );
        }
    }

    #[test]
    fn in_process_rust_translates_in_memory_and_to_dir_without_so() {
        let runner = XlateRunner::in_process_rust();
        assert!(runner.is_rust());
        assert!(!runner.is_lib());
        assert!(runner.as_lib().is_none());

        // Minimal Maxwell compute shader: schedule word 0 + EXIT.ALWAYS.
        let mut code = Vec::with_capacity(16);
        code.extend_from_slice(&0u64.to_le_bytes());
        code.extend_from_slice(&0xe300_0000_0007_000fu64.to_le_bytes());

        let mut job = Map::new();
        job.insert(
            "key".to_owned(),
            Value::String("000000000000c500".to_owned()),
        );
        job.insert("stage".to_owned(), Value::String("cs".to_owned()));
        job.insert("local".to_owned(), serde_json::json!([1, 1, 1]));
        job.insert("subgroup_size".to_owned(), serde_json::json!(64));
        job.insert("ssbo_align".to_owned(), serde_json::json!(64));
        job.insert("gs_passthrough".to_owned(), Value::Bool(false));
        job.insert("debug".to_owned(), Value::Bool(false));

        // 1. Pure zero-disk in-memory translation.
        let out = XlateRunner::translate_in_memory(&code, &job)
            .unwrap_or_else(|e| panic!("in-memory rust translate failed: {e}"));
        assert_eq!(out.spirv_words.first().copied(), Some(0x0723_0203));
        assert_eq!(out.res_json["key"], "000000000000c500");
        assert_eq!(out.res_json["stage"], "cs");

        if let Some(lib) = find_spirv_val_lib() {
            let mut sess = lib.session().unwrap_or_else(|e| panic!("session: {e}"));
            let bytes: Vec<u8> = out
                .spirv_words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect();
            assert_eq!(sess.validate(&bytes), None);
        }

        // 2. Directory-mode `XlateRunner::translate` compatibility.
        let tmp = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let code_path = tmp.path().join("000000000000c500.bin");
        fs::write(&code_path, &code).unwrap_or_else(|e| panic!("write bin: {e}"));
        job.insert(
            "code".to_owned(),
            Value::String(code_path.display().to_string()),
        );
        let job_path = tmp.path().join("jobs.json");
        fs::write(
            &job_path,
            serde_json::to_vec(&vec![Value::Object(job)])
                .unwrap_or_else(|e| panic!("serialize jobs: {e}")),
        )
        .unwrap_or_else(|e| panic!("write jobs: {e}"));
        let out_dir = tmp.path().join("out");
        let done = runner
            .translate(&job_path, &out_dir, &tmp.path().join("log.txt"))
            .unwrap_or_else(|e| panic!("runner translate: {e}"));
        assert_eq!(done.returncode, 0, "stderr: {}", done.stderr);
        assert!(out_dir.join("000000000000c500.spv").is_file());
        assert!(out_dir.join("000000000000c500.res.json").is_file());
    }
}
