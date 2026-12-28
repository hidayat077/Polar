//! Parity tests for Phase 5 WU-5D `pack_android` orchestrator, native
//! `polar-android-jni` routing, `DM_EXEFS_PATCHES` / `DM_PATCH_VARIANT` /
//! `DM_PACKER_COMMIT`, and cooperative `CancelToken` exit code `130`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use polar_core::{CancelToken, EnvOverlay, LogSink, EXIT_INTERRUPTED};
use polar_nso_rewrite::pack_android::assets::packer_commit;
use polar_nso_rewrite::pack_android::keys::{build_rows, rewrite_key};
use polar_nso_rewrite::pack_android::{parse_cli_args, run_pack, NoopCallbacks, PackOptions};
use polar_parity::resolve_polar_tool_bin;

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("workspace parent")
        .to_path_buf()
}

/// Build a minimal valid uncompressed 64-bit NSO0 with MOD0, empty `.dynamic`,
/// and empty `.eh_frame_hdr`, placing `code` at `.text+0x10`.
fn make_minimal_nso(build_id_16: [u8; 16], code: &[u8]) -> Vec<u8> {
    let text_size = 0x2000usize;
    let ro_size = 0x2000usize;
    let data_size = 0x1000usize;
    let text_off = 0x100usize;
    let ro_off = text_off + text_size;
    let data_off = ro_off + ro_size;
    let mut buf = vec![0u8; data_off + data_size];

    buf[0x00..0x04].copy_from_slice(b"NSO0");
    buf[0x0c..0x10].copy_from_slice(&0u32.to_le_bytes()); // uncompressed
    buf[0x10..0x14].copy_from_slice(&(text_off as u32).to_le_bytes());
    buf[0x14..0x18].copy_from_slice(&0u32.to_le_bytes());
    buf[0x18..0x1c].copy_from_slice(&(text_size as u32).to_le_bytes());
    buf[0x20..0x24].copy_from_slice(&(ro_off as u32).to_le_bytes());
    buf[0x24..0x28].copy_from_slice(&(text_size as u32).to_le_bytes());
    buf[0x28..0x2c].copy_from_slice(&(ro_size as u32).to_le_bytes());
    buf[0x30..0x34].copy_from_slice(&(data_off as u32).to_le_bytes());
    buf[0x34..0x38].copy_from_slice(&((text_size + ro_size) as u32).to_le_bytes());
    buf[0x38..0x3c].copy_from_slice(&(data_size as u32).to_le_bytes());
    buf[0x3c..0x40].copy_from_slice(&0u32.to_le_bytes());
    buf[0x40..0x50].copy_from_slice(&build_id_16);
    buf[0x60..0x64].copy_from_slice(&(text_size as u32).to_le_bytes());
    buf[0x64..0x68].copy_from_slice(&(ro_size as u32).to_le_bytes());
    buf[0x68..0x6c].copy_from_slice(&(data_size as u32).to_le_bytes());

    // `.text+0x00`: b +8; `.text+0x04`: MOD0 offset (0x2000); `.text+0x10`: caller code
    buf[text_off..text_off + 4].copy_from_slice(&0x1400_0002u32.to_le_bytes());
    buf[text_off + 4..text_off + 8].copy_from_slice(&(text_size as u32).to_le_bytes());
    buf[text_off + 0x10..text_off + 0x10 + code.len()].copy_from_slice(code);

    // MOD0 header at ro+0 (`image` offset `text_size`)
    buf[ro_off..ro_off + 4].copy_from_slice(b"MOD0");
    buf[ro_off + 4..ro_off + 8].copy_from_slice(&0x20i32.to_le_bytes());
    buf[ro_off + 8..ro_off + 12].copy_from_slice(&0x40i32.to_le_bytes());
    buf[ro_off + 12..ro_off + 16].copy_from_slice(&0x40i32.to_le_bytes());
    buf[ro_off + 16..ro_off + 20].copy_from_slice(&0x1000i32.to_le_bytes());
    buf[ro_off + 20..ro_off + 24].copy_from_slice(&0x1008i32.to_le_bytes());
    let eh = ro_off + 0x1000;
    buf[eh] = 1;
    buf[eh + 1] = 0x1b;
    buf[eh + 2] = 0x03;
    buf[eh + 3] = 0x3b;
    buf[eh + 4..eh + 8].copy_from_slice(&0i32.to_le_bytes());
    buf[eh + 8..eh + 12].copy_from_slice(&0u32.to_le_bytes());
    buf
}

/// Build a minimal valid `META` NPDM header with 64-bit flag set and given program ID.
fn make_minimal_npdm(program_id: u64) -> Vec<u8> {
    let mut buf = vec![0u8; 0x80];
    buf[0x00..0x04].copy_from_slice(b"META");
    buf[0x0c] = 0x01; // 64-bit instructions
                      // aci0 offset at +0x70, size at +0x74
    buf[0x70..0x74].copy_from_slice(&0x50u32.to_le_bytes());
    buf[0x74..0x78].copy_from_slice(&0x30u32.to_le_bytes());
    buf[0x50..0x54].copy_from_slice(b"ACI0");
    buf[0x60..0x68].copy_from_slice(&program_id.to_le_bytes());
    buf
}

fn make_synthetic_dump(
    root: &Path,
    title_id: u64,
    bid: [u8; 16],
    code: &[u8],
) -> (PathBuf, PathBuf) {
    let dump = root.join("dump");
    let exe = dump.join("base/exefs");
    let romfs = dump.join("base/romfs");
    fs::create_dir_all(&exe).unwrap();
    fs::create_dir_all(&romfs).unwrap();
    fs::write(exe.join("main"), make_minimal_nso(bid, code)).unwrap();
    fs::write(exe.join("main.npdm"), make_minimal_npdm(title_id)).unwrap();
    fs::write(romfs.join("marker.txt"), b"ok").unwrap();

    let games_dir = root.join("games");
    let prof = games_dir.join(format!("{title_id:016X}"));
    fs::create_dir_all(&prof).unwrap();
    let bid_hex: String = bid.iter().map(|b| format!("{b:02x}")).collect();
    fs::write(
        prof.join("game.tsv"),
        format!(
            "title_id\t{title_id:016X}\nname\tSynthetic Pack Test\nmodules\tmain\nbuild\t0\tmain={bid_hex}\nvariant\twide\tmain\tWide\n"
        ),
    )
    .unwrap();
    // Provide a declarative `patches.toml` overlay with a variant cut on offset 0x10.
    fs::write(
        prof.join("patches.toml"),
        format!(
            r#"title_id = "{title_id:016X}"

[[variant_cuts]]
variant = "wide"
build_id = "{bid_hex}"
offset = 0x10
old = "c0035fd6"
new = "1f2003d5"
reason = "synthetic wide test"
"#
        ),
    )
    .unwrap();
    // Matching Python `patches.py` for Python parity run.
    fs::write(
        prof.join("patches.py"),
        format!(
            "VARIANT_CUTS = {{\n    'wide': {{\n        '{bid_hex}': [(0x10, 'c0035fd6', '1f2003d5', 'synthetic wide test')],\n    }},\n}}\n"
        ),
    )
    .unwrap();

    (dump, games_dir)
}

fn parse_tsv_map(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('\t') {
            map.entry(k.to_owned()).or_default().push(v.to_owned());
        }
    }
    map
}

#[test]
fn parity_pack_android_matches_python_on_synthetic_dump_with_variant_and_exefs_patch() {
    let repo = repo_root();
    let tmp = tempfile::tempdir().unwrap();
    let title_id = 0x0100_9999_8888_0000u64;
    let bid: [u8; 16] = [
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
        0x12,
    ];
    let bid_hex: String = bid.iter().map(|b| format!("{b:02x}")).collect();
    // Two `ret` instructions (0xd65f03c0 LE)
    let code = [0xc0, 0x03, 0x5f, 0xd6, 0xc0, 0x03, 0x5f, 0xd6];
    let (dump, games_dir) = make_synthetic_dump(tmp.path(), title_id, bid, &code);

    // ExeFS IPS32 patch modifying `.text+0x14` (file offset 0x114) from `ret` to `nop` (0xd503201f LE).
    let patch_dir = tmp.path().join("exefs_patches");
    fs::create_dir_all(&patch_dir).unwrap();
    let mut ips = Vec::new();
    ips.extend_from_slice(b"IPS32");
    ips.extend_from_slice(&(0x114u32).to_be_bytes());
    ips.extend_from_slice(&(4u16).to_be_bytes());
    ips.extend_from_slice(&0xd503_201fu32.to_le_bytes());
    ips.extend_from_slice(b"EEOF");
    fs::write(patch_dir.join(format!("{bid_hex}.ips")), &ips).unwrap();

    let out_py = tmp.path().join("out_py");
    let out_rs = tmp.path().join("out_rs");
    let polar_tool = resolve_polar_tool_bin().expect("resolve polar-tool");

    let py = Command::new("python3")
        .current_dir(&repo)
        .env("DM_GAMES_DIR", &games_dir)
        .env("DM_PACKER_COMMIT", "deadbeef1234")
        .args([
            "scripts/pack_android.py",
            dump.to_str().unwrap(),
            "--out",
            out_py.to_str().unwrap(),
            "--no-shaders",
            "--exefs-patches",
            patch_dir.to_str().unwrap(),
        ])
        .output()
        .expect("run python pack_android.py");
    assert!(
        py.status.success(),
        "python pack_android.py failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&py.stdout),
        String::from_utf8_lossy(&py.stderr)
    );

    let rs = Command::new(&polar_tool)
        .current_dir(&repo)
        .env("DM_GAMES_DIR", &games_dir)
        .env("DM_PACKER_COMMIT", "deadbeef1234")
        .args([
            "pack-android",
            dump.to_str().unwrap(),
            "--out",
            out_rs.to_str().unwrap(),
            "--no-shaders",
            "--exefs-patches",
            patch_dir.to_str().unwrap(),
        ])
        .output()
        .expect("run polar-tool pack-android");
    assert!(
        rs.status.success(),
        "polar-tool pack-android failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&rs.stdout),
        String::from_utf8_lossy(&rs.stderr)
    );

    let py_tsv = fs::read_to_string(out_py.join("pack.tsv")).unwrap();
    let rs_tsv = fs::read_to_string(out_rs.join("pack.tsv")).unwrap();
    assert_eq!(rs_tsv, py_tsv, "pack.tsv must be 0-byte-diff");
    let parsed = parse_tsv_map(&rs_tsv);
    assert_eq!(parsed["format"], vec!["1"]);
    assert_eq!(parsed["target"], vec!["android"]);
    assert_eq!(parsed["modules"], vec!["main"]);

    // Verify module android.key byte-identical between Python and Rust.
    let py_key = fs::read_to_string(out_py.join("main.android.key")).unwrap();
    let rs_key = fs::read_to_string(out_rs.join("main.android.key")).unwrap();
    assert_eq!(rs_key, py_key, "main.android.key must be byte-identical");

    // Verify variant `wide` key and patched bytes exist and match.
    let py_vkey = fs::read_to_string(out_py.join("wide/main.android.key")).unwrap();
    let rs_vkey = fs::read_to_string(out_rs.join("wide/main.android.key")).unwrap();
    assert_eq!(rs_vkey, py_vkey, "wide/main.android.key must match");

    let py_main = fs::read(out_py.join("main.patched.bin")).unwrap();
    let rs_main = fs::read(out_rs.join("main.patched.bin")).unwrap();
    assert_eq!(
        &rs_main[..0x18],
        &py_main[..0x18],
        "patched code prefix must match"
    );
    assert_eq!(
        &rs_main[0x14..0x18],
        &0xd503_201fu32.to_le_bytes(),
        "DM_EXEFS_PATCHES IPS32 patch at +0x14 must apply"
    );

    let rs_wide = fs::read(out_rs.join("wide/main.patched.bin")).unwrap();
    assert_eq!(
        &rs_wide[0x10..0x14],
        &0xd503_201fu32.to_le_bytes(),
        "DM_PATCH_VARIANT=wide cut at +0x10 must apply"
    );
    assert_eq!(
        rs_wide.len(),
        fs::metadata(out_py.join("wide/main.patched.bin"))
            .unwrap()
            .len() as usize
    );

    // Check `game.tsv` copied byte-identically.
    assert_eq!(
        fs::read(out_rs.join("game.tsv")).unwrap(),
        fs::read(out_py.join("game.tsv")).unwrap()
    );

    // Verify `build_rows` helper and `rewrite_key` match Python formula.
    let gt = fs::read(games_dir.join(format!("{title_id:016X}/game.tsv"))).unwrap();
    assert!(build_rows(&gt).starts_with(b"build\t0\tmain="));
    let g = polar_core::game::Game::from_dir(games_dir.join(format!("{title_id:016X}"))).unwrap();
    let env = EnvOverlay::from_pairs([format!("DM_GAMES_DIR={}", games_dir.display())]);
    let computed_key = rewrite_key(
        &dump.join("base/exefs/main").display().to_string(),
        &g,
        &repo,
        &env,
    )
    .unwrap();
    assert_eq!(computed_key, py_key.trim());
}

#[test]
fn packer_commit_uses_dm_packer_commit_when_repo_has_no_git() {
    let tmp = tempfile::tempdir().unwrap();
    let env = EnvOverlay::from_pairs(["DM_PACKER_COMMIT=abc123def456".to_owned()]);
    assert_eq!(packer_commit(tmp.path(), &env), "abc123def456");

    let empty_env = EnvOverlay::default();
    assert_eq!(packer_commit(tmp.path(), &empty_env), "unknown");
}

#[test]
fn cancel_token_returns_interrupted_exit_130_and_cleans_tmp() {
    let repo = repo_root();
    let tmp = tempfile::tempdir().unwrap();
    let title_id = 0x0100_9999_8888_0001u64;
    let bid: [u8; 16] = [0xaa; 16];
    let code = [0xc0, 0x03, 0x5f, 0xd6];
    let (dump, games_dir) = make_synthetic_dump(tmp.path(), title_id, bid, &code);
    let out = tmp.path().join("out_cancel");
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("stale.partial"), b"leftover").unwrap();
    fs::create_dir_all(out.join(".rewrite-main")).unwrap();

    let opts = PackOptions {
        game: dump,
        out: Some(out.clone()),
        no_shaders: true,
        repo_root: repo,
        ..PackOptions::default()
    };
    let env = EnvOverlay::from_pairs([format!("DM_GAMES_DIR={}", games_dir.display())]);
    let log = LogSink::in_memory();
    let cancel = CancelToken::new();
    cancel.cancel();

    let err = run_pack(&opts, &NoopCallbacks, &env, &log, &cancel).unwrap_err();
    assert_eq!(err.exit_code(), EXIT_INTERRUPTED);
    assert!(err.is_interrupted());
    assert!(!out.join("stale.partial").exists());
    assert!(!out.join(".rewrite-main").exists());
}

#[test]
fn jni_router_executes_pack_android_without_cpython() {
    let repo = repo_root();
    let tmp = tempfile::tempdir().unwrap();
    let log_file = tmp.path().join("jni_pack.log");
    let title_id = 0x0100_9999_8888_0002u64;
    let bid: [u8; 16] = [0xbb; 16];
    let code = [0xc0, 0x03, 0x5f, 0xd6];
    let (dump, games_dir) = make_synthetic_dump(tmp.path(), title_id, bid, &code);
    let out = tmp.path().join("out_jni");

    assert_eq!(
        nxpack::router::classify_tool("scripts/pack_android.py"),
        Some(nxpack::router::RoutedTool::PackAndroid)
    );
    assert_eq!(nxpack::runtime::init_packer("/nonexistent/meta/home"), 0);
    let tool = repo.join("scripts/pack_android.py");
    let rc = nxpack::runtime::run_packer(
        tool.to_str().unwrap(),
        &[
            dump.display().to_string(),
            "--out".to_owned(),
            out.display().to_string(),
            "--no-shaders".to_owned(),
            "--in-process".to_owned(),
        ],
        &[
            format!("DM_GAMES_DIR={}", games_dir.display()),
            "DM_PACKER_COMMIT=feedface0000".to_owned(),
        ],
        Some(log_file.to_str().unwrap()),
    );
    assert_eq!(
        rc,
        0,
        "jni run_packer failed: {}",
        fs::read_to_string(&log_file).unwrap_or_default()
    );
    assert!(out.join("pack.tsv").is_file());
    assert!(out.join("main.android.key").is_file());
    let log_text = fs::read_to_string(&log_file).unwrap();
    assert!(!log_text.contains("libpython"));
    assert!(log_text.contains("stage: writing the pack's list of files"));

    // Sanity check CLI parser flags.
    let parsed = parse_cli_args(&[
        dump.display().to_string(),
        "--no-shaders".to_owned(),
        "--made-by".to_owned(),
        "app 1.0".to_owned(),
    ])
    .unwrap();
    assert!(parsed.no_shaders);
    assert_eq!(parsed.made_by.as_deref(), Some("app 1.0"));
}
