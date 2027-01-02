//! Shader translation chain version digests, `vk_android_same.tsv` lookup,
//! game profile input digests, and generated C header helpers
//! (port of `dm/gfx/tools/dmsh_chain.py` and `dm/gfx/tools/vk_android_build.py` chain helpers).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use polar_core::{game::Game, EnvOverlay, PolarError, Result};
use regex::Regex;
use sha2::{Digest, Sha256};

use crate::borrowed::hex_lower;

pub const STAMP_FILE: &str = "inputs.tsv";

/// Files hashed into `DMSH_CHAIN` (`dm/gfx/tools/dmsh_chain.py::FILES`).
pub const DMSH_CHAIN_FILES: &[&str] = &[
    "tools/dmsh_chain.py",
    "tools/dmsh_build.py",
    "tools/dmsh_atomic.py",
    "tools/dmsh_fetch.py",
    "tools/dmsh_vin.py",
    "tools/dmsh_pull.py",
    "tools/dmsh_pull.metal",
    "tools/dmsh_alpha.py",
    "tools/dmsh_logic.py",
    "tools/dmsh_geometry.py",
    "tools/dmsh_mesh.py",
    "tools/dmsh_facts.py",
    "tools/dmsh_ampere.py",
    "nvn/dmsh_abi.h",
    "tools/dmsh_abi.py",
    "tools/dmsh_xlate/Program.cs",
    "tools/dmsh_xlate/dmsh_xlate.csproj",
    "../ios/tools/ios_metal.py",
    "tools/dmsh_chain.lock",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/Instructions/InstEmitSurface.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/IntermediateRepresentation/TextureFlags.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/Translation/TranslationFlags.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/Translation/HostCapabilities.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/Translation/Transforms/GeometryToCompute.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/Translation/TranslatorContext.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/Translation/Translator.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/Translation/EmitterContext.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/Translation/ShaderDefinitions.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/CodeGen/Spirv/Declarations.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/CodeGen/Spirv/SamplerDeclaration.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/CodeGen/Spirv/Instructions.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/StructuredIr/ShaderProperties.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/Translation/Optimizations/BindlessElimination.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/Translation/Optimizations/Optimizer.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/Translation/Optimizations/GlobalToStorage.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/CodeGen/Spirv/SpirvGenerator.cs",
    "../third_party/ryujinx/src/Ryujinx.Graphics.Shader/Translation/Transforms/ForcePreciseEnable.cs",
];

/// Files hashed into `tools_digest()` (`dm/gfx/tools/vk_android_build.py::VK_FILES`).
pub const VK_FILES: &[&str] = &[
    "tools/vk_android_build.py",
    "tools/vk_android_spv.py",
    "tools/vk_android_delta.py",
    "nvn/dmsh_abi_vk.h",
];

/// Profile tables hashed into `inputs(game)` (`dm/gfx/tools/dmsh_chain.py::INPUT_TABLES`).
pub const INPUT_TABLES: &[&str] = &[
    "shader_facts.tsv",
    "shader_map.tsv",
    "shader_map.tsv.conflicts.tsv",
    "shader_pairs.tsv",
    "pso_pairs.tsv",
    "bf_want.tsv",
    "geo_mesh.tsv",
    "dual_want.tsv",
];

/// Locate the repository root containing `dm/gfx/nvn/dmsh_chain_vk.h`,
/// `dm/gfx/tools/dmsh_chain.py`, or `meta/manifest.tsv` (unpacked Android `meta.zip`).
pub fn default_repo_root() -> PathBuf {
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors() {
            if anc.join("dm/gfx/nvn/dmsh_chain_vk.h").is_file()
                || anc.join("dm/gfx/tools/dmsh_chain.py").is_file()
                || anc.join("meta/manifest.tsv").is_file()
            {
                return fs::canonicalize(anc).unwrap_or_else(|_| anc.to_path_buf());
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors() {
            if anc.join("dm/gfx/nvn/dmsh_chain_vk.h").is_file()
                || anc.join("dm/gfx/tools/dmsh_chain.py").is_file()
                || anc.join("meta/manifest.tsv").is_file()
            {
                return fs::canonicalize(anc).unwrap_or_else(|_| anc.to_path_buf());
            }
        }
    }
    let fallback = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    fs::canonicalize(&fallback).unwrap_or(fallback)
}

/// Locate `dm/gfx` inside the repository.
pub fn default_gfx_dir() -> PathBuf {
    default_repo_root().join("dm/gfx")
}

/// `dmsh_chain.py::options()`.
pub fn options(env: &EnvOverlay) -> String {
    let debug = if env.get("XLATE_DEBUG").unwrap_or("1") != "0" {
        "True"
    } else {
        "False"
    };
    let reduced = if env.get("XLATE_REDUCED").unwrap_or("1") == "1" {
        "True"
    } else {
        "False"
    };
    format!("debug={debug} reduced={reduced}")
}

/// Compute `DMSH_CHAIN` (12 hex chars, `dmsh_chain.py::version()`).
pub fn dmsh_chain_version(gfx_dir: &Path, env: &EnvOverlay) -> Result<String> {
    let mut h = Sha256::new();
    for f in DMSH_CHAIN_FILES {
        let p = gfx_dir.join(f);
        let data =
            fs::read(&p).map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
        h.update(f.as_bytes());
        h.update(b"\0");
        h.update(&data);
        h.update(b"\0");
    }
    h.update(options(env).as_bytes());
    let digest = h.finalize();
    Ok(hex_lower(&digest[..6]))
}

/// Compute `xlate_source_sha()` (16 hex chars, `dmsh_chain.py::xlate_source_sha()`).
pub fn xlate_source_sha(tools_dir: &Path) -> Result<String> {
    let mut h = Sha256::new();
    for f in ["Program.cs", "dmsh_xlate.csproj"] {
        let p = tools_dir.join("dmsh_xlate").join(f);
        let data =
            fs::read(&p).map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
        h.update(&data);
    }
    let digest = h.finalize();
    Ok(hex_lower(&digest[..8]))
}

/// Profile `nvn_*` / `shader_*` rows bytes (`dmsh_chain.py::profile_rows`).
pub fn profile_rows(game: &Game) -> Vec<u8> {
    let mut out = String::new();
    for (k, v) in &game.rows {
        if k.starts_with("nvn_") || k.starts_with("shader_") {
            out.push_str(k);
            out.push('\t');
            out.push_str(&v.join("\t"));
            out.push('\n');
        }
    }
    out.into_bytes()
}

/// Digest of a game profile's shader inputs (`dmsh_chain.py::inputs`, 12 hex chars).
pub fn game_inputs(game: &Game) -> Result<String> {
    let mut h = Sha256::new();
    for f in INPUT_TABLES {
        let p = game.table(f);
        h.update(format!("game/{f}").as_bytes());
        h.update(b"\0");
        if p.exists() {
            let data =
                fs::read(&p).map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
            h.update(&data);
        } else {
            h.update(b"missing");
        }
        h.update(b"\0");
    }
    h.update(profile_rows(game));
    let digest = h.finalize();
    Ok(hex_lower(&digest[..6]))
}

/// Read `<lib>/inputs.tsv` stamp (`dmsh_chain.py::read_stamp`).
pub fn read_stamp(lib_dir: &Path) -> BTreeMap<String, String> {
    let p = lib_dir.join(STAMP_FILE);
    let Ok(text) = fs::read_to_string(p) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for l in text.lines() {
        if l.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = l.split_once('\t') {
            out.insert(k.to_owned(), v.to_owned());
        }
    }
    out
}

/// Atomically write `<lib>/inputs.tsv` (`dmsh_chain.py::write_stamp`).
pub fn write_stamp(lib_dir: &Path, game_id: &str, digest: &str) -> Result<()> {
    let tmp = lib_dir.join(format!("{STAMP_FILE}.tmp"));
    let dst = lib_dir.join(STAMP_FILE);
    let body = format!(
        "# the game and the profile inputs this library was built from (dm/gfx/tools/dmsh_chain.py inputs)\ngame\t{game_id}\ninputs\t{digest}\n"
    );
    fs::write(&tmp, body).map_err(|e| PolarError::io(format!("writing {}", tmp.display()), e))?;
    fs::rename(&tmp, &dst).map_err(|e| PolarError::io(format!("renaming {}", dst.display()), e))?;
    Ok(())
}

/// `dmsh_chain.py::header_text(v)`.
pub fn dmsh_chain_header_text(v: &str) -> String {
    format!(
        "// Generated file (dm/gfx/tools/dmsh_chain.py --header): the B shader library translation chain version this source tree expects (default options), one for every game;\n\
         // the host loads only <library dir>/b-<V>/. Run dmsh_chain.py --header after changing the chain's tools and commit this file with the change\n\
         #define DMSH_CHAIN \"{v}\"\n"
    )
}

/// Rust crate source roots hashed into `tools_digest()` (`RUST_VK_FILES`) when present.
/// Covers the SPIR-V post-passes (`polar-spv`), Vulkan library builder (`polar-vk-build`),
/// and the pure-Rust Maxwell/Ampere shader translator stack (`polar-xlate*`).
pub const RUST_VK_ROOTS: &[&str] = &[
    "tools-rs/crates/polar-spv/src",
    "tools-rs/crates/polar-vk-build/src",
    "tools-rs/crates/polar-xlate-ir/src",
    "tools-rs/crates/polar-xlate-decoders/src",
    "tools-rs/crates/polar-xlate-emit/src",
    "tools-rs/crates/polar-xlate-mesh-gpl/src",
    "tools-rs/crates/polar-xlate-opt/src",
    "tools-rs/crates/polar-xlate-spv/src",
    "tools-rs/crates/polar-xlate/src",
];

/// Read `<key>` from `<repo>/meta/manifest.tsv` (present in unpacked Android `meta.zip`,
/// absent in desktop source checkouts).
pub fn meta_manifest_value(repo: &Path, key: &str) -> Option<String> {
    let text = fs::read_to_string(repo.join("meta/manifest.tsv")).ok()?;
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once('\t') {
            if k == key {
                let trimmed = v.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
    }
    None
}

fn collect_rs_files(repo: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    let entries =
        fs::read_dir(dir).map_err(|e| PolarError::io(format!("reading {}", dir.display()), e))?;
    for ent in entries {
        let ent = ent.map_err(|e| PolarError::io(format!("iterating {}", dir.display()), e))?;
        let p = ent.path();
        let meta =
            fs::metadata(&p).map_err(|e| PolarError::io(format!("stating {}", p.display()), e))?;
        if meta.is_dir() {
            collect_rs_files(repo, &p, out)?;
        } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
            let rel = p
                .strip_prefix(repo)
                .map_err(|_| {
                    PolarError::InvalidInput(format!(
                        "{} is not under {}",
                        p.display(),
                        repo.display()
                    ))
                })?
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
    Ok(())
}

/// Lexicographically sorted list of Rust Vulkan chain source files (`RUST_VK_FILES`) relative to
/// `repo`. Returns an empty list when `tools-rs/` is absent (e.g. Android `tools.zip`).
pub fn rust_vk_files(repo: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for root in RUST_VK_ROOTS {
        let base = repo.join(root);
        if base.is_dir() {
            collect_rs_files(repo, &base, &mut out)?;
        }
    }
    out.sort();
    Ok(out)
}

/// Compute `tools_digest()` (`vk_android_build.py::tools_digest()`, 12 hex chars).
///
/// When running on Android from an unpacked `meta.zip` (no `tools-rs/` sources on disk,
/// `<repo>/meta/manifest.tsv` present with `dmsh_vk_chain`), returns the APK's stamped
/// `dmsh_vk_chain` so result caches and `dmsh_chain_vk.h` checks stay in sync with the
/// compiled Rust translator instead of falling back to the Python-only digest.
pub fn tools_digest(gfx_dir: &Path, env: &EnvOverlay) -> Result<String> {
    let rust_files = if let Some(repo) = gfx_dir.parent().and_then(Path::parent) {
        let files = rust_vk_files(repo)?;
        if files.is_empty() {
            if let Some(manifest_vk) = meta_manifest_value(repo, "dmsh_vk_chain") {
                return Ok(manifest_vk);
            }
        }
        Some((repo, files))
    } else {
        None
    };
    let chain = dmsh_chain_version(gfx_dir, env)?;
    let mut h = Sha256::new();
    h.update(b"dmsh_chain\0");
    h.update(chain.as_bytes());
    h.update(b"\0");
    for f in VK_FILES {
        let p = gfx_dir.join(f);
        let data =
            fs::read(&p).map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
        h.update(f.as_bytes());
        h.update(b"\0");
        h.update(&data);
        h.update(b"\0");
    }
    if let Some((repo, files)) = rust_files {
        for f in files {
            let p = repo.join(&f);
            let data =
                fs::read(&p).map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
            h.update(f.as_bytes());
            h.update(b"\0");
            h.update(&data);
            h.update(b"\0");
        }
    }
    let digest = h.finalize();
    Ok(hex_lower(&digest[..6]))
}

/// Parse `dm/gfx/tools/vk_android_same.tsv` (`{tools_digest: library_version}`).
pub fn same_rows(tools_dir: &Path) -> Result<BTreeMap<String, String>> {
    let p = tools_dir.join("vk_android_same.tsv");
    let text = fs::read_to_string(&p)
        .map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
    let mut rows = BTreeMap::new();
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        if let (Some(digest), Some(version)) = (parts.next(), parts.next()) {
            rows.insert(digest.to_owned(), version.to_owned());
        }
    }
    Ok(rows)
}

/// Compute `DMSH_VK_CHAIN` (`vk_android_build.py::vk_version()`).
///
/// On unpacked Android `meta.zip` (where `tools-rs/` is absent and `meta/manifest.tsv`
/// carries `dmsh_vk_chain`), returns `dmsh_vk_chain` directly.
pub fn vk_version(gfx_dir: &Path, env: &EnvOverlay) -> Result<String> {
    if let Some(repo) = gfx_dir.parent().and_then(Path::parent) {
        if rust_vk_files(repo)?.is_empty() {
            if let Some(manifest_vk) = meta_manifest_value(repo, "dmsh_vk_chain") {
                return Ok(manifest_vk);
            }
        }
    }
    let d = tools_digest(gfx_dir, env)?;
    let rows = same_rows(&gfx_dir.join("tools"))?;
    Ok(rows.get(&d).cloned().unwrap_or(d))
}

/// `vk_android_build.py::header_text(v, a)`.
pub fn vk_header_text(v: &str, a: &str) -> String {
    format!(
        "// Generated file (dm/gfx/tools/vk_android_build.py --header): the Android Vulkan shader library version this source tree expects. It covers DMSH_CHAIN\n\
         // (the translator front half), vk_android_build.py, vk_android_spv.py, vk_android_delta.py and dmsh_abi_vk.h; the replay loads <library dir>/v-<V>/dmsh_vk.lib.\n\
         // DMSH_VK_ABI: what the replay reads of a library (vk_android_delta.py abi_digest); a library of another version with this ABI is played while its update runs\n\
         #define DMSH_VK_CHAIN \"{v}\"\n\
         #define DMSH_VK_ABI \"{a}\"\n"
    )
}

/// Read `#define <name> "<hex>"` from a header file (`vk_android_build.py::committed_version`).
pub fn committed_version(header_path: &Path, name: &str) -> Option<String> {
    let text = fs::read_to_string(header_path).ok()?;
    let pat = format!(r#"#define {}\s+"([0-9a-f]+)""#, regex::escape(name));
    static CACHE: OnceLock<std::sync::Mutex<BTreeMap<String, Regex>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(BTreeMap::new()));
    let re = {
        let mut g = match cache.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some(existing) = g.get(&pat) {
            existing.clone()
        } else {
            let compiled = Regex::new(&pat).ok()?;
            g.insert(pat.clone(), compiled.clone());
            compiled
        }
    };
    re.captures(&text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacked_meta_zip_reads_dmsh_vk_chain_from_manifest() {
        let tmp = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let repo = tmp.path();
        let gfx = repo.join("dm/gfx");
        fs::create_dir_all(&gfx).unwrap_or_else(|e| panic!("mkdir gfx: {e}"));
        fs::create_dir_all(repo.join("meta")).unwrap_or_else(|e| panic!("mkdir meta: {e}"));
        fs::write(
            repo.join("meta/manifest.tsv"),
            "# comment\nformat\t1\ndmsh_chain\t3b38de60f53b\ndmsh_vk_chain\tdeadbeef1234\ndmsh_vk_abi\tabd0416b2496\n",
        )
        .unwrap_or_else(|e| panic!("write manifest: {e}"));

        assert_eq!(
            meta_manifest_value(repo, "dmsh_vk_chain").as_deref(),
            Some("deadbeef1234")
        );
        assert_eq!(meta_manifest_value(repo, "missing_key"), None);

        let env = EnvOverlay::empty();
        assert_eq!(
            tools_digest(&gfx, &env).unwrap_or_else(|e| panic!("tools_digest: {e}")),
            "deadbeef1234"
        );
        assert_eq!(
            vk_version(&gfx, &env).unwrap_or_else(|e| panic!("vk_version: {e}")),
            "deadbeef1234"
        );
    }
}
