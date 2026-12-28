//! Build script embedding declarative `data/game_patches/*.toml` files in sorted order.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir = match env::var_os("CARGO_MANIFEST_DIR") {
        Some(v) => PathBuf::from(v),
        None => return,
    };
    let data_dir = manifest_dir.join("data/game_patches");
    println!("cargo:rerun-if-changed={}", data_dir.display());

    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir(&data_dir) {
        for item in rd.flatten() {
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    println!("cargo:rerun-if-changed={}", path.display());
                    entries.push((stem.to_owned(), path));
                }
            }
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let out_dir = match env::var_os("OUT_DIR") {
        Some(v) => PathBuf::from(v),
        None => return,
    };
    let out_file = out_dir.join("embedded_game_patches.rs");
    let mut code = String::from("pub static EMBEDDED_GAME_PATCHES: &[(&str, &str)] = &[\n");
    for (tid, path) in &entries {
        let abs = path
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        code.push_str(&format!("    (\"{tid}\", include_str!(\"{abs}\")),\n"));
    }
    code.push_str("];\n");
    let _ = fs::write(&out_file, code);
}
