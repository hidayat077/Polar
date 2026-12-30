//! Thread-safe line-buffered log sink matching `PackService.java` and `dm_pack.c`.
//!
//! Protocol tokens parsed by `PackService.Tail`:
//! - Progress: `^progress:? (\d+)(?: |/)(\d+)(?: (\S+))?`
//! - Stage:    `^stage: (.+)$`
//! - Fatal:    `[RED] <message>`
//!
//! Special path `"/dev/stdout"` writes directly to process stdout (fd 1) without
//! reopening the path or closing fd 1 on drop (matching `dm_pack.c::_open`).

use std::fs::OpenOptions;
use std::io::{self, LineWriter, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::error::{PolarError, Result};

/// Special log path used by `dm_pack_cli` to write directly to fd 1.
pub const STDOUT_LOG_PATH: &str = "/dev/stdout";

enum SinkBackend {
    /// Writes directly to `std::io::stdout()` without ever closing fd 1.
    Stdout,
    /// Line-buffered append writer to a log file.
    File(LineWriter<std::fs::File>),
    /// In-memory UTF-8 buffer for deterministic unit tests.
    Memory(Vec<u8>),
}

type ProgressHook = Arc<dyn Fn(u64, u64, Option<&str>) + Send + Sync>;

/// Thread-safe, cheaply cloneable log sink for Polar tools.
#[derive(Clone)]
pub struct LogSink {
    inner: Arc<Mutex<SinkBackend>>,
    progress_hook: Option<ProgressHook>,
}

impl std::fmt::Debug for LogSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogSink").finish_non_exhaustive()
    }
}

impl LogSink {
    /// Open a log sink for `path`, appending line-buffered UTF-8 lines.
    ///
    /// If `path` is `"/dev/stdout"`, writes go directly to `std::io::stdout()`
    /// and fd 1 is never closed when the sink is dropped.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if path == Path::new(STDOUT_LOG_PATH) {
            return Ok(Self::stdout());
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    PolarError::io(format!("creating log directory {}", parent.display()), e)
                })?;
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|e| PolarError::io(format!("opening log file {}", path.display()), e))?;
        Ok(Self {
            inner: Arc::new(Mutex::new(SinkBackend::File(LineWriter::new(file)))),
            progress_hook: None,
        })
    }

    /// Create a log sink backed by process stdout (fd 1, never closed on drop).
    pub fn stdout() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SinkBackend::Stdout)),
            progress_hook: None,
        }
    }

    /// Create an in-memory log sink for unit tests.
    pub fn in_memory() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SinkBackend::Memory(Vec::new()))),
            progress_hook: None,
        }
    }

    /// Return a clone of this sink that also forwards `emit_progress` calls to `hook`
    /// after the line is written (without holding the inner writer lock).
    pub fn with_progress_hook<F>(&self, hook: F) -> Self
    where
        F: Fn(u64, u64, Option<&str>) + Send + Sync + 'static,
    {
        Self {
            inner: Arc::clone(&self.inner),
            progress_hook: Some(Arc::new(hook)),
        }
    }

    /// Return the accumulated UTF-8 text when backed by `LogSink::in_memory()`.
    pub fn memory_contents(&self) -> Option<String> {
        let guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        match &*guard {
            SinkBackend::Memory(buf) => Some(String::from_utf8_lossy(buf).into_owned()),
            _ => None,
        }
    }

    /// Write a single line (appending `\n` if not already newline-terminated) and flush.
    pub fn emit_line(&self, line: &str) -> Result<()> {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let needs_nl = !line.ends_with('\n');
        let res: io::Result<()> = (|| match &mut *guard {
            SinkBackend::Stdout => {
                let stdout = io::stdout();
                let mut handle = stdout.lock();
                handle.write_all(line.as_bytes())?;
                if needs_nl {
                    handle.write_all(b"\n")?;
                }
                handle.flush()
            }
            SinkBackend::File(writer) => {
                writer.write_all(line.as_bytes())?;
                if needs_nl {
                    writer.write_all(b"\n")?;
                }
                writer.flush()
            }
            SinkBackend::Memory(buf) => {
                buf.extend_from_slice(line.as_bytes());
                if needs_nl {
                    buf.push(b'\n');
                }
                Ok(())
            }
        })();
        res.map_err(|e| PolarError::io("writing log line", e))
    }

    /// Emit a fatal card error line: `[RED] <msg>\n`.
    ///
    /// Existing `[RED] ` prefixes are not duplicated, and embedded newlines are
    /// collapsed to spaces so `PackService.Tail` sees one self-contained line.
    pub fn emit_red(&self, msg: &str) -> Result<()> {
        let single_line = sanitize_single_line(msg);
        if single_line.starts_with("[RED] ") {
            self.emit_line(&single_line)
        } else {
            self.emit_line(&format!("[RED] {single_line}"))
        }
    }

    /// Emit a progress line matching `PackService.PROGRESS`:
    /// `progress <done> <total>` or `progress <done> <total> <stage>`.
    ///
    /// Whitespace in `stage` is replaced with `_` because the `PackService` regex
    /// captures `(\S+)` for the optional third token.
    pub fn emit_progress(&self, done: u64, total: u64, stage: Option<&str>) -> Result<()> {
        let res = match stage.map(str::trim).filter(|s| !s.is_empty()) {
            Some(st) => {
                let token: String = st
                    .chars()
                    .map(|c| if c.is_whitespace() { '_' } else { c })
                    .collect();
                self.emit_line(&format!("progress {done} {total} {token}"))
            }
            None => self.emit_line(&format!("progress {done} {total}")),
        };
        if res.is_ok() {
            if let Some(hook) = &self.progress_hook {
                hook(done, total, stage);
            }
        }
        res
    }

    /// Emit a ratio progress line (`progress: <done>/<total>`), matching
    /// `shader_split.py` and `PackService.PROGRESS`.
    pub fn emit_progress_ratio(&self, done: u64, total: u64) -> Result<()> {
        self.emit_line(&format!("progress: {done}/{total}"))
    }

    /// Emit a stage note matching `PackService.STAGE`: `stage: <stage>\n`.
    pub fn emit_stage(&self, stage: &str) -> Result<()> {
        let clean = sanitize_single_line(stage);
        self.emit_line(&format!("stage: {clean}"))
    }

    /// Emit the standard cooperative interruption marker (`[dm_pack] interrupted`).
    pub fn emit_interrupted(&self) -> Result<()> {
        self.emit_line("[dm_pack] interrupted")
    }
}

fn sanitize_single_line(s: &str) -> String {
    s.trim().replace(['\r', '\n'], " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::thread;

    #[test]
    fn emits_exact_pack_service_protocol_lines() {
        let sink = LogSink::in_memory();
        sink.emit_stage("scanning RomFS").unwrap();
        sink.emit_progress(12, 100, Some("translate")).unwrap();
        sink.emit_progress(100, 100, None).unwrap();
        sink.emit_progress_ratio(3, 7).unwrap();
        sink.emit_red("missing profile").unwrap();
        sink.emit_red("[RED] already prefixed").unwrap();
        sink.emit_interrupted().unwrap();

        let text = sink.memory_contents().unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            vec![
                "stage: scanning RomFS",
                "progress 12 100 translate",
                "progress 100 100",
                "progress: 3/7",
                "[RED] missing profile",
                "[RED] already prefixed",
                "[dm_pack] interrupted",
            ]
        );
    }

    #[test]
    fn appends_to_file_across_threads() {
        let dir = std::env::temp_dir().join(format!(
            "polar_core_log_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("nested").join("step.log");

        let sink1 = LogSink::open(&path).unwrap();
        sink1.emit_line("initial").unwrap();
        drop(sink1);

        let sink2 = LogSink::open(&path).unwrap();
        let handles: Vec<_> = (0..4)
            .map(|idx| {
                let s = sink2.clone();
                thread::spawn(move || {
                    s.emit_progress(idx, 4, Some("worker")).unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }

        let content = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[0], "initial");
        for l in &lines[1..] {
            assert!(l.starts_with("progress ") && l.ends_with(" 4 worker"));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn progress_hook_forwards_without_blocking() {
        let outer = LogSink::in_memory();
        let outer_clone = outer.clone();
        let inner = LogSink::in_memory().with_progress_hook(move |done, total, st| {
            let _ = outer_clone.emit_progress(100 + done, total, st);
        });
        inner.emit_line("ignored").unwrap();
        inner.emit_progress(25, 100, Some("functions")).unwrap();
        assert_eq!(
            inner.memory_contents().unwrap(),
            "ignored\nprogress 25 100 functions\n"
        );
        assert_eq!(
            outer.memory_contents().unwrap(),
            "progress 125 100 functions\n"
        );
    }

    #[test]
    fn dev_stdout_does_not_close_fd_1_on_drop() {
        let sink = LogSink::open(STDOUT_LOG_PATH).unwrap();
        assert!(sink.memory_contents().is_none());
        drop(sink);

        // Process stdout (fd 1) must still be open and writable after LogSink drops.
        let mut out = io::stdout().lock();
        out.write_all(b"").unwrap();
        out.flush().unwrap();
    }
}
