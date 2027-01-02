//! Translator source tree digest and NativeAOT `.so` embedded resource check
//! (port of `dm/gfx/tools/xlate_tree.py`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use memchr::memmem;
use polar_core::{PolarError, Result};
use sha2::{Digest, Sha256};

use crate::borrowed::hex_lower;
use crate::chain::xlate_source_sha;

pub const DIRS: &[&str] = &[
    "dm/gfx/tools/dmsh_xlate_android",
    "dm/third_party/ryujinx/src/Ryujinx.Graphics.Shader",
    "dm/third_party/ryujinx/src/Ryujinx.Common",
    "dm/third_party/ryujinx/src/Spv.Generator",
];

pub const FILES: &[&str] = &[
    "dm/gfx/tools/dmsh_xlate/Program.cs",
    "dm/gfx/tools/dmsh_xlate/dmsh_xlate.csproj",
];

pub const FIX_MSG: &str = "run android/ondevice/build.sh <work dir> tools (it runs dm/gfx/tools/dmsh_xlate_android/build.sh lib and copies libdmsh_xlate.so into <work dir>/stage/lib), then build the APK again";

fn walk_dir(repo_root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    let entries = fs::read_dir(dir)
        .map_err(|e| PolarError::io(format!("reading directory {}", dir.display()), e))?;
    let mut subdirs = Vec::new();
    let mut files = Vec::new();
    for ent in entries {
        let ent =
            ent.map_err(|e| PolarError::io(format!("reading entry in {}", dir.display()), e))?;
        let p = ent.path();
        let name = ent.file_name();
        let name_str = name.to_string_lossy();
        let ft = ent
            .file_type()
            .map_err(|e| PolarError::io(format!("stating {}", p.display()), e))?;
        if ft.is_dir() {
            if name_str != "bin" && name_str != "obj" {
                subdirs.push(p);
            }
        } else if ft.is_file() && (name_str.ends_with(".cs") || name_str.ends_with(".csproj")) {
            files.push(p);
        }
    }
    subdirs.sort();
    files.sort();
    for f in files {
        let rel = f
            .strip_prefix(repo_root)
            .unwrap_or(&f)
            .to_string_lossy()
            .replace('\\', "/");
        out.push(rel);
    }
    for d in subdirs {
        walk_dir(repo_root, &d, out)?;
    }
    Ok(())
}

/// Sorted repository-relative list of C# and `.csproj` files compiled into `libdmsh_xlate.so`.
pub fn files(repo_root: &Path) -> Result<Vec<String>> {
    let mut out: Vec<String> = FILES.iter().map(|&s| s.to_owned()).collect();
    for d in DIRS {
        let full = repo_root.join(d);
        if full.is_dir() {
            walk_dir(repo_root, &full, &mut out)?;
        }
    }
    out.sort();
    Ok(out)
}

/// 16-hex-character SHA-256 digest of the translator source tree (`xlate_tree.py::sha`).
pub fn sha(repo_root: &Path) -> Result<String> {
    let mut h = Sha256::new();
    for f in files(repo_root)? {
        let p = repo_root.join(&f);
        let data =
            fs::read(&p).map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
        h.update(f.as_bytes());
        h.update(b"\0");
        h.update(&data);
        h.update(b"\0");
    }
    let digest = h.finalize();
    Ok(hex_lower(&digest[..8]))
}

/// Extract delimited 16-hex-digit `\n`-terminated tree digests embedded in binary `data`
/// (`xlate_tree.py::embedded`, matching `(?<![0-9A-Za-z])([0-9a-f]{16})\n`).
pub fn embedded(data: &[u8]) -> Vec<String> {
    let mut found = BTreeSet::new();
    let mut i = 0usize;
    while i < data.len() {
        if let Some(rel) = memchr::memchr(b'\n', &data[i..]) {
            let nl = i + rel;
            if nl >= 16 {
                let start = nl - 16;
                let prev_ok = start == 0 || !data[start - 1].is_ascii_alphanumeric();
                if prev_ok
                    && data[start..nl]
                        .iter()
                        .all(|&b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                {
                    if let Ok(s) = std::str::from_utf8(&data[start..nl]) {
                        found.insert(s.to_owned());
                    }
                }
            }
            i = nl + 1;
        } else {
            break;
        }
    }
    found.into_iter().collect()
}

/// Verify an arm64/host `libdmsh_xlate.so` binary against this repository tree without executing it
/// (`xlate_tree.py::check_lib`).
pub fn check_lib(
    repo_root: &Path,
    lib_path: &Path,
    lock_override: Option<&Path>,
) -> Result<Vec<String>> {
    let tools_dir = repo_root.join("dm/gfx/tools");
    let data = fs::read(lib_path)
        .map_err(|e| PolarError::io(format!("reading {}", lib_path.display()), e))?;
    let want = sha(repo_root)?;
    let got = embedded(&data);
    let mut bad = Vec::new();
    let lib_disp = lib_path.display();

    if !got.iter().any(|g| g == &want) {
        let got_desc = if got.is_empty() {
            "unknown (no embedded tree digest: a library from before --tree-sha)".to_owned()
        } else {
            got.join(", ")
        };
        bad.push(format!(
            "{lib_disp}: built from source tree {got_desc}, this tree is {want}"
        ));
    } else {
        let prog_path = tools_dir.join("dmsh_xlate/Program.cs");
        let prog = fs::read(&prog_path)
            .map_err(|e| PolarError::io(format!("reading {}", prog_path.display()), e))?;
        if memmem::find(&data, &prog).is_none() {
            bad.push(format!(
                "{lib_disp}: its embedded dmsh_xlate/Program.cs is not this tree's"
            ));
        }
    }

    let lock_path = lock_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| tools_dir.join("dmsh_chain.lock"));
    let lock = read_lock(&lock_path)?;
    let src_sha = xlate_source_sha(&tools_dir)?;
    if lock.get("xlate_source").map(String::as_str) != Some(src_sha.as_str()) {
        bad.push(format!(
            "{}: xlate_source {}, this tree's Program.cs is {src_sha}",
            lock_path.display(),
            lock.get("xlate_source")
                .map(String::as_str)
                .unwrap_or("None")
        ));
    }
    Ok(bad)
}

pub fn read_lock(lock_path: &Path) -> Result<BTreeMap<String, String>> {
    let text = fs::read_to_string(lock_path)
        .map_err(|e| PolarError::io(format!("reading {}", lock_path.display()), e))?;
    let mut out = BTreeMap::new();
    for line in text.lines() {
        if line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('\t') {
            out.insert(k.to_owned(), v.to_owned());
        }
    }
    Ok(out)
}
