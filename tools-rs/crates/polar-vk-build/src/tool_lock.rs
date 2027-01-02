//! Translation chain lockfile verification and translator command resolution
//! (port of `dm/gfx/tools/tool_lock.py` and `vk_android_build.py::check_translator`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use polar_core::{EnvOverlay, PolarError, Result};
use sha2::{Digest, Sha256};

use crate::borrowed::hex_lower;
use crate::chain::xlate_source_sha;
use crate::ffi::XlateLib;
use crate::xlate_tree;

pub const NO_RUN: &str = "does not run";

/// First 16 hex digits of SHA-256 of a file (`tool_lock.py::sha16`).
pub fn sha16(path: &Path) -> Result<String> {
    let data =
        fs::read(path).map_err(|e| PolarError::io(format!("reading {}", path.display()), e))?;
    let digest = Sha256::digest(&data);
    Ok(hex_lower(&digest[..8]))
}

/// Locate an executable on `PATH` from `env`.
pub fn which_in_env(bin: &str, env: &EnvOverlay) -> Option<PathBuf> {
    let p = Path::new(bin);
    if p.components().count() > 1 {
        return p.is_file().then(|| p.to_path_buf());
    }
    let path_var = env.get("PATH")?;
    for dir in std::env::split_paths(path_var) {
        let cand = dir.join(bin);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Resolve the command vector that launches the translator at `path`
/// (`tool_lock.py::xlate_command`).
///
/// On Linux, if `path` is the Mach-O apphost (`dmsh_xlate`) and `<path>.dll` exists,
/// launches `dotnet <path>.dll` (respecting `DOTNET_ROOT` and `PATH`).
pub fn xlate_command(path: &Path, env: &EnvOverlay) -> Vec<String> {
    let path_str = path.to_string_lossy().into_owned();
    let lower = path_str.to_ascii_lowercase();
    let dll_path = if lower.ends_with(".dll") {
        path.to_path_buf()
    } else {
        PathBuf::from(format!("{path_str}.dll"))
    };
    let linux_portable =
        cfg!(target_os = "linux") && !lower.ends_with(".dll") && dll_path.is_file();
    let needs_dotnet = linux_portable || lower.ends_with(".dll");
    if !needs_dotnet {
        return vec![path_str];
    }
    let exe_path = PathBuf::from(format!("{path_str}.exe"));
    if cfg!(windows) && exe_path.is_file() {
        return vec![exe_path.to_string_lossy().into_owned()];
    }
    let exe_name = if cfg!(windows) {
        "dotnet.exe"
    } else {
        "dotnet"
    };
    let dotnet = env
        .get_non_empty("DOTNET_ROOT")
        .map(|root| Path::new(root).join(exe_name))
        .filter(|p| p.is_file())
        .or_else(|| which_in_env(exe_name, env))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "dotnet".to_owned());
    vec![dotnet, dll_path.to_string_lossy().into_owned()]
}

pub fn no_run_message(embedded: &str) -> String {
    if cfg!(windows) {
        format!(
            "the translator {embedded}: it needs the .NET 10 runtime (x64) and dotnet on PATH (winget install Microsoft.DotNet.Runtime.10); unset DOTNET_ROOT if it names another one"
        )
    } else if cfg!(target_os = "linux") {
        format!(
            "the translator {embedded}: it needs the .NET 10 runtime and dotnet on PATH (or DOTNET_ROOT naming it)"
        )
    } else {
        format!(
            "the translator {embedded}: it needs the .NET 10 runtime for this Mac's architecture (brew install --cask dotnet-sdk); unset DOTNET_ROOT if it names another one"
        )
    }
}

/// Run `dmsh_xlate --source-sha` as a subprocess (`tool_lock.py::xlate_embedded`).
pub fn xlate_embedded(xlate_path: &Path, env: &EnvOverlay) -> String {
    let cmd = xlate_command(xlate_path, env);
    let Some((prog, rest)) = cmd.split_first() else {
        return format!("{NO_RUN} (empty command)");
    };
    let mut c = Command::new(prog);
    c.args(rest).arg("--source-sha");
    for (k, v) in env.iter() {
        c.env(k, v);
    }
    match c.output() {
        Err(e) => format!("{NO_RUN} ({e})"),
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let trimmed = stdout.trim();
            if out.status.success() && !trimmed.is_empty() {
                return trimmed.to_owned();
            }
            let stderr = String::from_utf8_lossy(&out.stderr);
            let first = stderr
                .trim()
                .lines()
                .next()
                .or_else(|| trimmed.lines().next())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("exit code {}", out.status.code().unwrap_or(-1)));
            format!("{NO_RUN} ({first})")
        }
    }
}

/// Verify translator against `dm/gfx/tools/dmsh_chain.lock` and repository source
/// (`vk_android_build.py::check_translator`).
pub fn check_translator(
    repo_root: &Path,
    xlate_lib: Option<&XlateLib>,
    xlate_path: &Path,
    env: &EnvOverlay,
) -> Result<Vec<String>> {
    let tools_dir = repo_root.join("dm/gfx/tools");
    let lock = xlate_tree::read_lock(&tools_dir.join("dmsh_chain.lock"))?;
    let repo_src = xlate_source_sha(&tools_dir)?;
    let want_src = lock.get("xlate_source").map(String::as_str);

    if let Some(lib) = xlate_lib {
        let work_root = env.get_non_empty("WORK").map(PathBuf::from);
        let tmp = match work_root {
            Some(ref d) => tempfile::tempdir_in(d),
            None => tempfile::tempdir(),
        }
        .map_err(|e| PolarError::io("creating temp dir for translator check", e))?;
        let r = lib.call(&["--source-sha"], &tmp.path().join("log.txt"))?;
        let t = lib.call(&["--tree-sha"], &tmp.path().join("tree.txt"))?;
        let emb = r.stdout.trim();
        let tree = t.stdout.trim();
        let want_tree = xlate_tree::sha(repo_root)?;
        let mut bad = Vec::new();
        if !(r.returncode == 0 && Some(emb) == want_src && emb == repo_src) {
            let emb_disp = if emb.is_empty() {
                format!("none, exit code {}", r.returncode)
            } else {
                emb.to_owned()
            };
            bad.push(format!(
                "translator library: embedded source {emb_disp} / lock {} / in repo {repo_src}",
                want_src.unwrap_or("None")
            ));
        }
        if !(t.returncode == 0 && tree == want_tree) {
            let got = if t.returncode == 0 && !tree.is_empty() {
                tree.to_owned()
            } else {
                format!(
                    "unknown (no --tree-sha: exit code {}, a library from before it)",
                    t.returncode
                )
            };
            bad.push(format!(
                "translator library: built from source tree {got}, this tree is {want_tree} (dmsh_xlate_android/build.sh builds it again)"
            ));
        }
        return Ok(bad);
    }

    let xlate_dir = xlate_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| tools_dir.join("dmsh_xlate_bin"));
    let mut bad = Vec::new();
    for dll in [
        "dmsh_xlate.dll",
        "Ryujinx.Graphics.Shader.dll",
        "Ryujinx.Common.dll",
    ] {
        let actual = sha16(&xlate_dir.join(dll))?;
        let want = lock.get(dll).map(String::as_str);
        if want != Some(actual.as_str()) {
            bad.push(format!(
                "{dll}: lock {} / actual {actual}",
                want.unwrap_or("None")
            ));
        }
    }
    let emb = xlate_embedded(xlate_path, env);
    if emb.starts_with(NO_RUN) {
        bad.push(no_run_message(&emb));
    } else if Some(emb.as_str()) != want_src || emb != repo_src {
        bad.push(format!(
            "translator source: embedded {emb} / lock {} / in repo {repo_src}",
            want_src.unwrap_or("None")
        ));
    }
    Ok(bad)
}
