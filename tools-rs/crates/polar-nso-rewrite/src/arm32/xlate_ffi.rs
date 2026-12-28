//! Safe `libloading` FFI wrapper for `libarm32_xlate.so` (`arm32_xlate_nso`).
//!
//! Resolves the library path using `ARM32_XLATE_LIB` (defaulting to the bare soname
//! `libarm32_xlate.so` on Android), checks pointer/length invariants before crossing FFI,
//! redirects stderr to `ARM32_XLATE_LOG` when set (restored cleanly on `Drop`), and frees
//! the loaded library handle on `Drop`.

use std::ffi::{c_char, c_int, CString};
use std::path::Path;

use polar_core::{EnvOverlay, PolarError, Result};

type Arm32XlateNsoFn = unsafe extern "C" fn(
    in_path: *const c_char,
    out_prefix: *const c_char,
    thumb: c_int,
    recs: *const u8,
    recs_len: usize,
) -> c_int;

/// Loaded `libarm32_xlate.so` handle. The library is closed automatically on `Drop`.
pub struct Arm32XlateLib {
    lib: libloading::Library,
}

impl Arm32XlateLib {
    /// Load `libarm32_xlate.so` from an explicit path or `ARM32_XLATE_LIB` env override.
    pub fn load(lib_path: Option<&str>, env: &EnvOverlay) -> Result<Self> {
        let target = lib_path
            .filter(|s| !s.is_empty())
            .or_else(|| env.get_non_empty("ARM32_XLATE_LIB"))
            .unwrap_or("libarm32_xlate.so");
        // SAFETY: Loading a trusted native translator library via dlopen.
        let lib = unsafe { libloading::Library::new(target) }
            .map_err(|e| PolarError::InvalidInput(format!("{target}: {e}")))?;
        Ok(Self { lib })
    }

    /// Translate one AArch32 NSO using `arm32_xlate_nso`.
    pub fn translate_nso(
        &self,
        in_path: &Path,
        out_prefix: &Path,
        has_thumb: bool,
        recs: &[u8],
        log_path: Option<&Path>,
    ) -> Result<i32> {
        let in_c = CString::new(in_path.to_string_lossy().as_bytes())
            .map_err(|e| PolarError::InvalidInput(format!("invalid input path: {e}")))?;
        let out_c = CString::new(out_prefix.to_string_lossy().as_bytes())
            .map_err(|e| PolarError::InvalidInput(format!("invalid output prefix: {e}")))?;

        // SAFETY: Symbol matches `int arm32_xlate_nso(const char*, const char*, int, const uint8_t*, size_t)`
        // in `dm/tools/arm32_xlate.c:2413`.
        let func: libloading::Symbol<'_, Arm32XlateNsoFn> = unsafe {
            self.lib
                .get(b"arm32_xlate_nso\0")
                .map_err(|e| PolarError::InvalidInput(format!("missing arm32_xlate_nso: {e}")))?
        };

        let _guard = match log_path {
            Some(p) => Some(StderrRedirect::open(p)?),
            None => None,
        };

        let recs_ptr = if recs.is_empty() {
            std::ptr::null()
        } else {
            recs.as_ptr()
        };
        // SAFETY: All pointers are valid for the duration of the call; `recs_ptr` is null iff `recs.is_empty()`.
        let rc = unsafe {
            func(
                in_c.as_ptr(),
                out_c.as_ptr(),
                i32::from(has_thumb),
                recs_ptr,
                recs.len(),
            )
        };
        Ok(rc)
    }
}

struct StderrRedirect {
    saved_fd: c_int,
}

impl StderrRedirect {
    fn open(path: &Path) -> Result<Self> {
        let c_path = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|e| PolarError::InvalidInput(format!("invalid log path: {e}")))?;
        // SAFETY: Standard POSIX open/dup/dup2/close sequence for stderr redirection.
        unsafe {
            let fd = libc::open(
                c_path.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND,
                0o644,
            );
            if fd < 0 {
                return Err(PolarError::io(
                    path.display().to_string(),
                    std::io::Error::last_os_error(),
                ));
            }
            let saved_fd = libc::dup(2);
            if saved_fd < 0 {
                libc::close(fd);
                return Err(PolarError::io("dup(2)", std::io::Error::last_os_error()));
            }
            if libc::dup2(fd, 2) < 0 {
                let err = std::io::Error::last_os_error();
                libc::close(fd);
                libc::close(saved_fd);
                return Err(PolarError::io("dup2(fd, 2)", err));
            }
            libc::close(fd);
            Ok(Self { saved_fd })
        }
    }
}

impl Drop for StderrRedirect {
    fn drop(&mut self) {
        // SAFETY: Restore the saved stderr descriptor and close the duplicate.
        unsafe {
            let _ = libc::fflush(std::ptr::null_mut());
            libc::dup2(self.saved_fd, 2);
            libc::close(self.saved_fd);
        }
    }
}
