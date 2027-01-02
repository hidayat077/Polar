//! Phase 1 Rust-vs-Python parity integration tests (`WU-1.1` through `WU-1.5`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use polar_parity::{resolve_polar_tool_bin, ParityCase, OUT_DIR_PLACEHOLDER};
use tempfile::TempDir;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

#[test]
fn parity_game_header_all_profiles_byte_identical() {
    let repo = repo_root();
    let games_dir = repo.join("dm/games");
    let game_py = games_dir.join("game.py");
    let polar_bin = resolve_polar_tool_bin().unwrap();

    let mut profile_ids: Vec<String> = fs::read_dir(&games_dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("game.tsv").is_file())
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned))
        .collect();
    profile_ids.sort();
    assert!(
        !profile_ids.is_empty(),
        "expected game profiles in dm/games/"
    );

    let py_dir = TempDir::new().unwrap();
    let rs_dir = TempDir::new().unwrap();

    // Generate all headers in one Python subprocess to keep the test fast, then compare every profile byte-for-byte.
    let py_script = format!(
        "import sys\nimport pathlib\nsys.path.insert(0, {:?})\nimport game\nout = pathlib.Path({:?})\nfor gid in sys.argv[1:]:\n    g = game.load(gid)\n    (out / f'{{gid}}.h').write_text(game.header(g), encoding='utf-8')\n",
        games_dir.to_string_lossy(),
        py_dir.path().to_string_lossy()
    );
    let py_status = Command::new("python3")
        .arg("-c")
        .arg(&py_script)
        .args(&profile_ids)
        .current_dir(&repo)
        .status()
        .unwrap();
    assert!(py_status.success(), "python game.py header batch failed");

    let mut mismatches = Vec::new();
    for gid in &profile_ids {
        let out_h = rs_dir.path().join(format!("{gid}.h"));
        let out = Command::new(&polar_bin)
            .args(["game", "header", gid, out_h.to_str().unwrap()])
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "polar-tool game header {gid} failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let py_bytes = fs::read(py_dir.path().join(format!("{gid}.h"))).unwrap();
        let rs_bytes = fs::read(&out_h).unwrap();
        if py_bytes != rs_bytes {
            let py_s = String::from_utf8_lossy(&py_bytes);
            let rs_s = String::from_utf8_lossy(&rs_bytes);
            let diff_line = py_s
                .lines()
                .zip(rs_s.lines())
                .enumerate()
                .find(|(_, (a, b))| a != b)
                .map(|(i, (a, b))| format!("line {}: py={a:?} rs={b:?}", i + 1))
                .unwrap_or_else(|| format!("len py={} rs={}", py_bytes.len(), rs_bytes.len()));
            mismatches.push(format!("{gid}: {diff_line}"));
        }
    }
    assert!(
        mismatches.is_empty(),
        "game header parity mismatches:\n{}",
        mismatches.join("\n")
    );

    // Also run one full ParityCase through the reusable harness for game.py seed + header.
    let first = &profile_ids[0];
    let report = ParityCase::new(
        &game_py,
        ["header", first, &format!("{OUT_DIR_PLACEHOLDER}/game.h")],
        [
            "game",
            "header",
            first,
            &format!("{OUT_DIR_PLACEHOLDER}/game.h"),
        ],
    )
    .cwd(&repo)
    .run()
    .unwrap();
    assert!(report.is_match(), "{}", report.diff_summary());

    let seed_report = ParityCase::new(
        &game_py,
        ["seed", first, &format!("{OUT_DIR_PLACEHOLDER}/seed.h")],
        [
            "game",
            "seed",
            first,
            &format!("{OUT_DIR_PLACEHOLDER}/seed.h"),
        ],
    )
    .cwd(&repo)
    .run()
    .unwrap();
    assert!(seed_report.is_match(), "{}", seed_report.diff_summary());
}

#[test]
fn parity_romfs_image_pack_and_identity() {
    let repo = repo_root();
    let src_dir = TempDir::new().unwrap();
    fs::create_dir_all(src_dir.path().join("alpha/sub")).unwrap();
    fs::create_dir_all(src_dir.path().join("beta")).unwrap();
    fs::write(src_dir.path().join("alpha/sub/x.bin"), b"0123456789abcdef").unwrap();
    fs::write(src_dir.path().join("beta/y.txt"), b"hello polar romfs").unwrap();
    fs::write(src_dir.path().join(".listing"), b"artifact ignored").unwrap();

    let py_out = TempDir::new().unwrap();
    let rs_out = TempDir::new().unwrap();
    let py_img = py_out.path().join("RomFS.img");
    let rs_img = rs_out.path().join("RomFS.img");

    let romfs_image_py = repo.join("dm/tools/romfs_image.py");
    let polar_bin = resolve_polar_tool_bin().unwrap();

    let st1 = Command::new("python3")
        .arg(&romfs_image_py)
        .arg(src_dir.path())
        .arg(&py_img)
        .status()
        .unwrap();
    assert!(st1.success());

    let st2 = Command::new(&polar_bin)
        .arg("romfs-image")
        .arg(src_dir.path())
        .arg(&rs_img)
        .status()
        .unwrap();
    assert!(st2.success());

    assert_eq!(
        fs::read(&py_img).unwrap(),
        fs::read(&rs_img).unwrap(),
        "DMROMFS1 image bytes differ between Python and Rust"
    );

    let py_id = Command::new("python3")
        .arg(&romfs_image_py)
        .args([
            "--identity",
            py_img.to_str().unwrap(),
            "Test Game",
            "1.0.5",
            "deadbeef",
        ])
        .output()
        .unwrap();
    let rs_id = Command::new(&polar_bin)
        .args([
            "romfs-image",
            "--identity",
            rs_img.to_str().unwrap(),
            "Test Game",
            "1.0.5",
            "deadbeef",
        ])
        .output()
        .unwrap();
    assert!(py_id.status.success() && rs_id.status.success());
    assert_eq!(
        String::from_utf8_lossy(&py_id.stdout),
        String::from_utf8_lossy(&rs_id.stdout)
    );
}

#[test]
fn parity_nacp_and_cnmt() {
    let repo = repo_root();
    let dir = TempDir::new().unwrap();
    let polar_bin = resolve_polar_tool_bin().unwrap();

    // Synthetic control.nacp
    let mut nacp_bytes = vec![0u8; 0x4000];
    nacp_bytes[0..14].copy_from_slice(b"Polar Parity 0");
    nacp_bytes[0x200..0x20C].copy_from_slice(b"Polar Studio");
    nacp_bytes[0x302C..0x3030].copy_from_slice(&0b1101u32.to_le_bytes());
    nacp_bytes[0x3060..0x3065].copy_from_slice(b"1.2.3");
    let nacp_path = dir.path().join("control.nacp");
    fs::write(&nacp_path, &nacp_bytes).unwrap();

    let nacp_py = repo.join("dm/tools/nacp.py");
    for extra in [&[][..], &["--publisher"], &["--version"], &["--languages"]] {
        let mut py_cmd = Command::new("python3");
        py_cmd.arg(&nacp_py).args(extra).arg(&nacp_path);
        let py = py_cmd.output().unwrap();

        let mut rs_cmd = Command::new(&polar_bin);
        rs_cmd.arg("nacp").args(extra).arg(&nacp_path);
        let rs = rs_cmd.output().unwrap();

        assert_eq!(py.status.code(), rs.status.code());
        assert_eq!(py.stdout, rs.stdout);
    }

    // Synthetic .cnmt
    let mut cnmt_bytes = vec![0u8; 0x20 + 0x10 + 0x38 + 0x20];
    cnmt_bytes[0..8].copy_from_slice(&0x0100_5270_232F_2000u64.to_le_bytes());
    cnmt_bytes[8..12].copy_from_slice(&327680u32.to_le_bytes());
    cnmt_bytes[12] = 0x80;
    cnmt_bytes[14..16].copy_from_slice(&0x10u16.to_le_bytes());
    cnmt_bytes[16..18].copy_from_slice(&1u16.to_le_bytes());
    cnmt_bytes[0x20..0x28].copy_from_slice(&0x0100_5270_232F_2800u64.to_le_bytes());
    cnmt_bytes[0x2C..0x30].copy_from_slice(&65536u32.to_le_bytes());
    let sz = 9_876_543u64.to_le_bytes();
    cnmt_bytes[0x30 + 0x30..0x30 + 0x35].copy_from_slice(&sz[..5]);
    cnmt_bytes[0x30 + 0x36] = 1;
    let cnmt_path = dir.path().join("app.cnmt");
    fs::write(&cnmt_path, &cnmt_bytes).unwrap();

    let py = Command::new("python3")
        .arg(repo.join("dm/tools/cnmt.py"))
        .arg(&cnmt_path)
        .output()
        .unwrap();
    let rs = Command::new(&polar_bin)
        .arg("cnmt")
        .arg(&cnmt_path)
        .output()
        .unwrap();
    assert_eq!(py.status.code(), rs.status.code());
    assert_eq!(
        String::from_utf8_lossy(&py.stdout),
        String::from_utf8_lossy(&rs.stdout)
    );
}
