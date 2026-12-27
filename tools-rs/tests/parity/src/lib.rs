//! Reusable Rust-vs-Python parity test harness.
//!
//! Runs a Python reference command and `polar-tool` with identical environment
//! variables inside two separate `tempfile::TempDir` workspaces (never writing
//! into the Polar repository) and verifies:
//! 1. Identical exit codes.
//! 2. Identical protocol log lines (`[RED] `, `progress`, `stage:`, `[dm_pack] interrupted`).
//! 3. Byte-for-byte identical SHA-256 digests across all output files.

#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use sha2::{Digest, Sha256};
use tempfile::TempDir;

/// Placeholder token inside command arguments replaced with each runner's
/// isolated temporary output directory.
pub const OUT_DIR_PLACEHOLDER: &str = "{OUT}";

/// Recorded SHA-256 digest and byte size of a single relative output file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDigest {
    pub size: u64,
    pub sha256: String,
}

/// Captured result of running either the Python or Rust command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunCapture {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub protocol_lines: Vec<String>,
    pub files: BTreeMap<PathBuf, FileDigest>,
}

/// Definition of a single Rust-vs-Python parity comparison case.
#[derive(Debug, Clone)]
pub struct ParityCase {
    pub python_bin: OsString,
    pub python_script: PathBuf,
    pub python_args: Vec<String>,
    pub rust_bin: Option<PathBuf>,
    pub rust_args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: Option<PathBuf>,
}

impl ParityCase {
    /// Construct a parity case for `python3 <python_script> <python_args...>` vs
    /// `polar-tool <rust_args...>`.
    pub fn new(
        python_script: impl Into<PathBuf>,
        python_args: impl IntoIterator<Item = impl Into<String>>,
        rust_args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            python_bin: OsString::from("python3"),
            python_script: python_script.into(),
            python_args: python_args.into_iter().map(Into::into).collect(),
            rust_bin: None,
            rust_args: rust_args.into_iter().map(Into::into).collect(),
            env: Vec::new(),
            cwd: None,
        }
    }

    /// Add an environment variable applied identically to both Python and Rust runs.
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Set the working directory for both runs.
    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    /// Override the `polar-tool` binary path.
    pub fn rust_bin(mut self, path: impl Into<PathBuf>) -> Self {
        self.rust_bin = Some(path.into());
        self
    }

    /// Execute both commands in separate `TempDir` directories and return a structured report.
    pub fn run(&self) -> Result<ParityReport, String> {
        let rust_bin = match &self.rust_bin {
            Some(path) => path.clone(),
            None => resolve_polar_tool_bin()?,
        };

        let py_dir =
            TempDir::new().map_err(|e| format!("failed to create Python temp dir: {e}"))?;
        let rs_dir = TempDir::new().map_err(|e| format!("failed to create Rust temp dir: {e}"))?;

        let mut py_cmd_args = Vec::with_capacity(self.python_args.len() + 1);
        py_cmd_args.push(self.python_script.to_string_lossy().into_owned());
        py_cmd_args.extend(expand_args(&self.python_args, py_dir.path()));

        let rs_cmd_args = expand_args(&self.rust_args, rs_dir.path());

        let python = execute_and_capture(
            Path::new(&self.python_bin),
            &py_cmd_args,
            &self.env,
            self.cwd.as_deref(),
            py_dir.path(),
        )?;
        let rust = execute_and_capture(
            &rust_bin,
            &rs_cmd_args,
            &self.env,
            self.cwd.as_deref(),
            rs_dir.path(),
        )?;

        Ok(compare_runs(python, rust))
    }
}

/// Differences found between a Python reference run and a Rust run.
#[derive(Debug, Clone)]
pub struct ParityReport {
    pub python: RunCapture,
    pub rust: RunCapture,
    pub exit_code_match: bool,
    pub protocol_match: bool,
    pub file_diffs: Vec<String>,
}

impl ParityReport {
    /// Return `true` only when exit code, protocol lines, and all output file SHA-256 digests match.
    pub fn is_match(&self) -> bool {
        self.exit_code_match && self.protocol_match && self.file_diffs.is_empty()
    }

    /// Render a human-readable diff report describing every detected mismatch.
    pub fn diff_summary(&self) -> String {
        if self.is_match() {
            return "parity OK: exit code, protocol lines, and all output files match".to_owned();
        }
        let mut out = String::from("parity MISMATCH:\n");
        if !self.exit_code_match {
            let _ = writeln!(
                out,
                "  exit_code: python={} rust={}",
                self.python.exit_code, self.rust.exit_code
            );
        }
        if !self.protocol_match {
            let _ = writeln!(out, "  protocol_lines:");
            let _ = writeln!(out, "    python: {:?}", self.python.protocol_lines);
            let _ = writeln!(out, "    rust:   {:?}", self.rust.protocol_lines);
        }
        if !self.file_diffs.is_empty() {
            let _ = writeln!(out, "  files:");
            for diff in &self.file_diffs {
                let _ = writeln!(out, "    - {diff}");
            }
        }
        out
    }

    /// Return `Ok(())` on 100% parity or `Err(diff_summary)` on any mismatch.
    pub fn assert_parity(&self) -> Result<(), String> {
        if self.is_match() {
            Ok(())
        } else {
            Err(self.diff_summary())
        }
    }
}

/// Compare two already-captured runs.
pub fn compare_runs(python: RunCapture, rust: RunCapture) -> ParityReport {
    let exit_code_match = python.exit_code == rust.exit_code;
    let protocol_match = python.protocol_lines == rust.protocol_lines;

    let mut all_paths = BTreeSet::new();
    for p in python.files.keys() {
        all_paths.insert(p.clone());
    }
    for p in rust.files.keys() {
        all_paths.insert(p.clone());
    }

    let mut file_diffs = Vec::new();
    for rel in all_paths {
        match (python.files.get(&rel), rust.files.get(&rel)) {
            (Some(py), Some(rs)) => {
                if py != rs {
                    file_diffs.push(format!(
                        "{}: python=(size={}, sha256={}) rust=(size={}, sha256={})",
                        rel.display(),
                        py.size,
                        py.sha256,
                        rs.size,
                        rs.sha256
                    ));
                }
            }
            (Some(py), None) => {
                file_diffs.push(format!(
                    "{}: missing in rust (python size={}, sha256={})",
                    rel.display(),
                    py.size,
                    py.sha256
                ));
            }
            (None, Some(rs)) => {
                file_diffs.push(format!(
                    "{}: extra in rust (size={}, sha256={})",
                    rel.display(),
                    rs.size,
                    rs.sha256
                ));
            }
            (None, None) => {}
        }
    }

    ParityReport {
        python,
        rust,
        exit_code_match,
        protocol_match,
        file_diffs,
    }
}

/// Extract Polar protocol lines (`[RED] `, `progress`, `stage:`, `[dm_pack] interrupted`)
/// from combined output text.
pub fn extract_protocol_lines(stdout: &str, stderr: &str) -> Vec<String> {
    let mut out = Vec::new();
    for stream in [stdout, stderr] {
        for raw_line in stream.lines() {
            let line = raw_line.trim();
            if is_protocol_line(line) {
                out.push(line.to_owned());
            }
        }
    }
    out
}

/// Check whether a trimmed log line is a Polar `:pack` protocol token line.
pub fn is_protocol_line(line: &str) -> bool {
    if line.starts_with("[RED] ") || line.starts_with("stage: ") || line == "[dm_pack] interrupted"
    {
        return true;
    }
    is_progress_line(line)
}

/// Match `PackService.PROGRESS`: `^progress:? (\d+)(?: |/)(\d+)(?: (\S+))?`.
fn is_progress_line(line: &str) -> bool {
    let rest = if let Some(r) = line.strip_prefix("progress: ") {
        r
    } else if let Some(r) = line.strip_prefix("progress ") {
        r
    } else {
        return false;
    };

    let (first, tail) = match rest.find([' ', '/']) {
        Some(idx) => (&rest[..idx], &rest[idx + 1..]),
        None => return false,
    };
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let second = tail.split(' ').next().unwrap_or("");
    !second.is_empty() && second.bytes().all(|b| b.is_ascii_digit())
}

fn expand_args(args: &[String], out_dir: &Path) -> Vec<String> {
    let out_str = out_dir.to_string_lossy();
    args.iter()
        .map(|arg| arg.replace(OUT_DIR_PLACEHOLDER, &out_str))
        .collect()
}

fn execute_and_capture(
    program: &Path,
    args: &[String],
    env: &[(String, String)],
    cwd: Option<&Path>,
    out_dir: &Path,
) -> Result<RunCapture, String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }

    let output = cmd
        .output()
        .map_err(|e| format!("failed to spawn {}: {e}", program.display()))?;
    let exit_code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let protocol_lines = extract_protocol_lines(&stdout, &stderr);
    let files = collect_file_digests(out_dir)
        .map_err(|e| format!("failed to hash outputs under {}: {e}", out_dir.display()))?;

    Ok(RunCapture {
        exit_code,
        stdout,
        stderr,
        protocol_lines,
        files,
    })
}

/// Recursively hash every regular file under `root`, keyed by deterministic relative path.
pub fn collect_file_digests(root: &Path) -> io::Result<BTreeMap<PathBuf, FileDigest>> {
    let mut out = BTreeMap::new();
    walk_dir(root, root, &mut out)?;
    Ok(out)
}

fn walk_dir(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, FileDigest>) -> io::Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    entries.sort();

    for path in entries {
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            walk_dir(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(io::Error::other)?
                .to_path_buf();
            let digest = hash_file(&path)?;
            out.insert(rel, digest);
        }
    }
    Ok(())
}

fn hash_file(path: &Path) -> io::Result<FileDigest> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let size = io::copy(&mut file, &mut hasher)?;
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(FileDigest { size, sha256: hex })
}

/// Locate the compiled `polar-tool` binary in the workspace target directory,
/// building `polar-cli` once on demand if `parity_smoke` was invoked standalone
/// on a cold target directory.
pub fn resolve_polar_tool_bin() -> Result<PathBuf, String> {
    if let Some(explicit) = std::env::var_os("POLAR_TOOL_BIN") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!("POLAR_TOOL_BIN does not exist: {}", path.display()));
    }

    static RESOLVED: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    RESOLVED.get_or_init(discover_or_build_polar_tool).clone()
}

fn find_polar_tool_in_target(exe_name: &str) -> Option<PathBuf> {
    if let Ok(current) = std::env::current_exe() {
        for ancestor in current.ancestors().skip(1) {
            let candidate = ancestor.join(exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
            if ancestor.file_name().and_then(|n| n.to_str()) == Some("target") {
                break;
            }
        }
    }

    let debug_bin = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug")
        .join(exe_name);
    if debug_bin.is_file() {
        return Some(debug_bin);
    }
    None
}

fn discover_or_build_polar_tool() -> Result<PathBuf, String> {
    let exe_name = if cfg!(windows) {
        "polar-tool.exe"
    } else {
        "polar-tool"
    };

    if let Some(found) = find_polar_tool_in_target(exe_name) {
        return Ok(found);
    }

    // Fallback: build `polar-cli` once via Cargo so `cargo test --test parity_smoke`
    // works even on a cold target directory.
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("Cargo.toml");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let status = Command::new(&cargo)
        .args(["build", "--manifest-path"])
        .arg(&manifest)
        .args(["-p", "polar-cli", "--bin", "polar-tool"])
        .status()
        .map_err(|e| format!("failed to build polar-tool via cargo: {e}"))?;
    if !status.success() {
        return Err(format!(
            "cargo build polar-tool failed with status {status}"
        ));
    }

    find_polar_tool_in_target(exe_name).ok_or_else(|| {
        format!(
            "could not locate built {exe_name} binary after cargo build (manifest {})",
            manifest.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_extractor_filters_non_protocol_lines() {
        let lines = extract_protocol_lines(
            "info line\nstage: scanning RomFS\nprogress 1 4 translate\nprogress: 2/4\nprogress invalid\n",
            "[RED] missing dump\n[dm_pack] interrupted\nnormal stderr\n",
        );
        assert_eq!(
            lines,
            vec![
                "stage: scanning RomFS",
                "progress 1 4 translate",
                "progress: 2/4",
                "[RED] missing dump",
                "[dm_pack] interrupted",
            ]
        );
    }
}
