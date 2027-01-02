//! Phase 2 WU-2.5 Rust-vs-Python parity integration tests:
//! `polar-tool shader-split` vs `dm/gfx/tools/shader_split.py` covering:
//! - Full split byte-for-byte parity (BNSH, SARC, multi-version, DLC, comma/Unicode paths)
//! - Parallel determinism (`J=1` vs `J=4`)
//! - `DM_SPLIT_TARGETED=1` (exact match, comment-only diff, cross-pair fallback, `shader_files.tsv`, `shader_optional.tsv`)
//! - `DM_SPLIT_RESUME=<dir>` (resume byte-identical, `targeted.failed`, cooperative `CancelToken` exit `130`)
//! - `DM_SPLIT_SELECTED=1` (`pkg/selected.txt` + `EMPTY_RECORD`)

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use polar_core::{CancelToken, EnvOverlay, LogSink};
use polar_parity::resolve_polar_tool_bin;
use polar_shader_split::key::{skey, KeySkip, CTL_MAGIC, GFX_MAGIC};
use polar_shader_split::pipeline::{run_split, SplitArgs, LIST_SEP};
use tempfile::TempDir;

const GAME_ID: &str = "0100F00DF00D0000";
const BUILD_BYTES: [u8; 16] = [
    0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f,
];
const TABLES: [&str; 4] = [
    "shader_map.tsv",
    "shader_facts.tsv",
    "shader_pairs.tsv",
    "pso_pairs.tsv",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn build_hex() -> String {
    BUILD_BYTES.iter().map(|b| format!("{b:02x}")).collect()
}

fn make_stage(sph_type: u32, n: u64) -> (Vec<u8>, Vec<u8>) {
    let mut code = Vec::with_capacity(0x30 + 0x50 + 64);
    code.extend_from_slice(&GFX_MAGIC);
    code.resize(0x30, 0);
    code.extend_from_slice(&sph_type.to_le_bytes());
    code.resize(0x80, 0);
    for _ in 0..7 {
        code.extend_from_slice(&[0x0f, 0, 0, 0, 0, 0, 0, 0]);
    }
    code.extend_from_slice(&n.to_le_bytes());

    let mut ctl = vec![0u8; 0x880];
    ctl[..4].copy_from_slice(&CTL_MAGIC);
    ctl[0x20..0x24].copy_from_slice(&0x880u32.to_le_bytes());
    ctl[0x704..0x708].copy_from_slice(&(code.len() as u32).to_le_bytes());
    (ctl, code)
}

fn make_vs(n: u64) -> (Vec<u8>, Vec<u8>) {
    make_stage(0x0461, n)
}

fn make_ps(n: u64) -> (Vec<u8>, Vec<u8>) {
    make_stage(0x1462, n)
}

fn make_bnsh(v: (Vec<u8>, Vec<u8>), p: (Vec<u8>, Vec<u8>)) -> Vec<u8> {
    let mut d = vec![0u8; 0x300];
    d[..8].copy_from_slice(b"BNSH\0\0\0\0");
    d[0x60..0x64].copy_from_slice(b"grsc");
    d[0x7c..0x80].copy_from_slice(&1u32.to_le_bytes());
    d[0x80..0x88].copy_from_slice(&0x100u64.to_le_bytes());
    d[0x110..0x118].copy_from_slice(&0x140u64.to_le_bytes());

    for (si, desc, (ctl, code)) in [(0usize, 0x200usize, v), (4usize, 0x240usize, p)] {
        d[0x148 + 8 * si..0x150 + 8 * si].copy_from_slice(&(desc as u64).to_le_bytes());
        let at = d.len() as u64;
        let ctl_len = ctl.len() as u32;
        let code_len = code.len() as u32;
        d.extend_from_slice(&ctl);
        d.extend_from_slice(&code);
        d[desc + 8..desc + 16].copy_from_slice(&at.to_le_bytes());
        d[desc + 16..desc + 24].copy_from_slice(&(at + u64::from(ctl_len)).to_le_bytes());
        d[desc + 24..desc + 28].copy_from_slice(&code_len.to_le_bytes());
        d[desc + 28..desc + 32].copy_from_slice(&ctl_len.to_le_bytes());
    }
    let total = d.len() as u32;
    d[0x1c..0x20].copy_from_slice(&total.to_le_bytes());
    d
}

fn make_sarc(members: &[(&[u8], Vec<u8>)]) -> Vec<u8> {
    let mut names = Vec::new();
    let mut name_offs = Vec::new();
    for (n, _) in members {
        name_offs.push(names.len());
        names.extend_from_slice(n);
        names.push(0);
        while !names.len().is_multiple_of(4) {
            names.push(0);
        }
    }
    let mut data = Vec::new();
    let mut data_offs = Vec::new();
    for (_, m) in members {
        data_offs.push((data.len(), data.len() + m.len()));
        data.extend_from_slice(m);
        while !data.len().is_multiple_of(0x100) {
            data.push(0);
        }
    }
    let mut sfat = Vec::new();
    sfat.extend_from_slice(b"SFAT");
    sfat.extend_from_slice(&0xcu16.to_le_bytes());
    sfat.extend_from_slice(&(members.len() as u16).to_le_bytes());
    sfat.extend_from_slice(&0x65u32.to_le_bytes());
    for (noff, (lo, hi)) in name_offs.into_iter().zip(data_offs) {
        sfat.extend_from_slice(&0u32.to_le_bytes());
        sfat.extend_from_slice(&(0x0100_0000u32 | ((noff / 4) as u32)).to_le_bytes());
        sfat.extend_from_slice(&(lo as u32).to_le_bytes());
        sfat.extend_from_slice(&(hi as u32).to_le_bytes());
    }
    let head = 0x14 + sfat.len() + 8 + names.len();
    let doff = (head + 0xff) & !0xff;
    let mut d = Vec::with_capacity(doff + data.len());
    d.extend_from_slice(b"SARC");
    d.extend_from_slice(&0x14u16.to_le_bytes());
    d.extend_from_slice(&0xfeffu16.to_le_bytes());
    d.extend_from_slice(&((doff + data.len()) as u32).to_le_bytes());
    d.extend_from_slice(&(doff as u32).to_le_bytes());
    d.extend_from_slice(&[0u8; 4]);
    d.extend_from_slice(&sfat);
    d.extend_from_slice(b"SFNT");
    d.extend_from_slice(&8u16.to_le_bytes());
    d.extend_from_slice(&0u16.to_le_bytes());
    d.extend_from_slice(&names);
    d.resize(doff, 0);
    d.extend_from_slice(&data);
    d
}

fn make_nso() -> Vec<u8> {
    let mut d = vec![0u8; 0x100];
    d[..4].copy_from_slice(b"NSO0");
    d[0x40..0x50].copy_from_slice(&BUILD_BYTES);
    d
}

fn write_file(root: &Path, rel: &str, data: &[u8]) {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, data).unwrap();
}

fn snapshot_dir(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut map = BTreeMap::new();
    fn walk(base: &Path, cur: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for ent in fs::read_dir(cur).unwrap().flatten() {
            let p = ent.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                let rel = p
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::read(&p).unwrap());
            }
        }
    }
    walk(dir, dir, &mut map);
    map
}

fn run_py_split(
    romfs: &str,
    main: &str,
    out_dir: &Path,
    dlc: Option<&str>,
    extra_env: &[(&str, &str)],
) -> (i32, String) {
    let repo = repo_root();
    let script = repo.join("dm/gfx/tools/shader_split.py");
    let mut cmd = Command::new("python3");
    cmd.arg(&script)
        .arg(romfs)
        .arg(main)
        .arg(out_dir.join("pkg"))
        .arg(out_dir.join("shader_map.tsv"))
        .arg(out_dir.join("shader_facts.tsv"))
        .arg(out_dir.join("shader_pairs.tsv"))
        .arg(out_dir.join("pso_pairs.tsv"));
    if let Some(d) = dlc {
        cmd.arg(d);
    }
    for k in [
        "DM_SPLIT_RESUME",
        "DM_SPLIT_TARGETED",
        "DM_SPLIT_FILES",
        "DM_SPLIT_SELECTED",
        "DM_SPLIT_DUMP",
        "J",
    ] {
        cmd.env_remove(k);
    }
    for &(k, v) in extra_env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code().unwrap_or(-1), combined)
}

fn run_rs_split(
    romfs: &str,
    main: &str,
    out_dir: &Path,
    dlc: Option<&str>,
    extra_env: &[(&str, &str)],
) -> (i32, String) {
    let bin = resolve_polar_tool_bin().unwrap();
    let mut cmd = Command::new(bin);
    cmd.arg("shader-split")
        .arg(romfs)
        .arg(main)
        .arg(out_dir.join("pkg"))
        .arg(out_dir.join("shader_map.tsv"))
        .arg(out_dir.join("shader_facts.tsv"))
        .arg(out_dir.join("shader_pairs.tsv"))
        .arg(out_dir.join("pso_pairs.tsv"));
    if let Some(d) = dlc {
        cmd.arg(d);
    }
    for k in [
        "DM_SPLIT_RESUME",
        "DM_SPLIT_TARGETED",
        "DM_SPLIT_FILES",
        "DM_SPLIT_SELECTED",
        "DM_SPLIT_DUMP",
        "J",
    ] {
        cmd.env_remove(k);
    }
    for &(k, v) in extra_env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code().unwrap_or(-1), combined)
}

fn assert_dirs_byte_identical(a: &Path, b: &Path, label: &str) {
    let sa = snapshot_dir(a);
    let sb = snapshot_dir(b);
    let ka: Vec<&String> = sa.keys().collect();
    let kb: Vec<&String> = sb.keys().collect();
    assert_eq!(ka, kb, "{label}: file set mismatch");
    for k in ka {
        assert_eq!(
            sa[k],
            sb[k],
            "{label}: byte mismatch in {k}\n--- py ---\n{}\n--- rs ---\n{}",
            String::from_utf8_lossy(&sa[k]),
            String::from_utf8_lossy(&sb[k]),
        );
    }
}

fn setup_profile(tmp: &Path) -> PathBuf {
    let prof_root = tmp.join("profiles");
    let prof = prof_root.join(GAME_ID);
    fs::create_dir_all(&prof).unwrap();
    fs::write(
        prof.join("game.tsv"),
        format!(
            "title_id\t{GAME_ID}\nbuild\tv0\t1.0.0\tmain={}\nshader_groups\t/Shader/=shader\nshader_note\tTest shaders\n",
            build_hex()
        ),
    )
    .unwrap();
    prof_root
}

#[test]
fn parity_full_split_multi_version_dlc_commas_and_parallel_determinism() {
    let tmp = TempDir::new().unwrap();
    let prof_root = setup_profile(tmp.path());

    let d0 = tmp
        .path()
        .join("Yoru, Tomosu [0100C2901153C000] (夜、灯す), v0");
    write_file(
        &d0.join("romfs"),
        "Shader/a.bnsh",
        &make_bnsh(make_vs(1), make_ps(1)),
    );
    write_file(
        &d0.join("romfs"),
        "Shader/pack.sarc",
        &make_sarc(&[(b"b.bnsh", make_bnsh(make_vs(2), make_ps(2)))]),
    );
    for i in 0..12 {
        write_file(
            &d0.join("romfs"),
            &format!("Model/m{i:02}.bin"),
            format!("no shaders here {i}").as_bytes(),
        );
    }
    write_file(&d0.join("exefs"), "main", &make_nso());

    let d1 = tmp.path().join("v65536, update");
    write_file(
        &d1.join("romfs"),
        "Shader/s2.bnsh",
        &make_bnsh(make_vs(3), make_ps(3)),
    );
    write_file(&d1.join("exefs"), "main", &make_nso());

    let dlc = tmp.path().join("dlc, [0001]/1");
    write_file(&dlc, "Shader/s3.bnsh", &make_bnsh(make_vs(4), make_ps(4)));

    let romfs_arg = format!(
        "{}{LIST_SEP}{}",
        d0.join("romfs").display(),
        d1.join("romfs").display()
    );
    let main_arg = format!(
        "{}{LIST_SEP}{}",
        d0.join("exefs/main").display(),
        d1.join("exefs/main").display()
    );
    let dlc_arg = dlc.display().to_string();

    let py_out = tmp.path().join("py_out");
    let rs_j1 = tmp.path().join("rs_j1");
    let rs_j4 = tmp.path().join("rs_j4");
    let py_files = tmp.path().join("py_files.tsv");
    let rs_files = tmp.path().join("rs_files.tsv");
    let prof_s = prof_root.display().to_string();
    let py_files_s = py_files.display().to_string();
    let rs_files_s = rs_files.display().to_string();

    let (py_rc, py_log) = run_py_split(
        &romfs_arg,
        &main_arg,
        &py_out,
        Some(&dlc_arg),
        &[
            ("DM_GAME", GAME_ID),
            ("DM_GAMES_DIR", &prof_s),
            ("J", "1"),
            ("DM_SPLIT_FILES", &py_files_s),
        ],
    );
    assert_eq!(py_rc, 0, "python failed:\n{py_log}");

    let (rs1_rc, rs1_log) = run_rs_split(
        &romfs_arg,
        &main_arg,
        &rs_j1,
        Some(&dlc_arg),
        &[
            ("DM_GAME", GAME_ID),
            ("DM_GAMES_DIR", &prof_s),
            ("J", "1"),
            ("DM_SPLIT_FILES", &rs_files_s),
        ],
    );
    assert_eq!(rs1_rc, 0, "rust J=1 failed:\n{rs1_log}");

    let (rs4_rc, rs4_log) = run_rs_split(
        &romfs_arg,
        &main_arg,
        &rs_j4,
        Some(&dlc_arg),
        &[("DM_GAME", GAME_ID), ("DM_GAMES_DIR", &prof_s), ("J", "4")],
    );
    assert_eq!(rs4_rc, 0, "rust J=4 failed:\n{rs4_log}");

    assert_dirs_byte_identical(&py_out, &rs_j1, "py vs rs J=1");
    assert_dirs_byte_identical(&rs_j1, &rs_j4, "rs J=1 vs rs J=4");
    assert_eq!(
        fs::read(&py_files).unwrap(),
        fs::read(&rs_files).unwrap(),
        "DM_SPLIT_FILES shader_files.tsv mismatch"
    );
}

#[test]
fn parity_targeted_resume_optional_and_selected() {
    let tmp = TempDir::new().unwrap();
    let prof_root = setup_profile(tmp.path());
    let prof = prof_root.join(GAME_ID);
    let rom = tmp.path().join("romfs");
    write_file(&rom, "Shader/a.bnsh", &make_bnsh(make_vs(1), make_ps(1)));
    write_file(
        &rom,
        "Shader/pack.sarc",
        &make_sarc(&[
            (b"a0.bnsh", make_bnsh(make_vs(3), make_ps(3))),
            (b"b.bnsh", make_bnsh(make_vs(2), make_ps(2))),
        ]),
    );
    for i in 0..10 {
        write_file(&rom, &format!("Model/m{i:02}.bin"), b"no shaders");
    }
    write_file(&rom, "Zdup/cross.bnsh", &make_bnsh(make_vs(1), make_ps(2)));
    let main = tmp.path().join("main");
    fs::write(&main, make_nso()).unwrap();

    let rom_s = rom.display().to_string();
    let main_s = main.display().to_string();
    let prof_s = prof_root.display().to_string();

    // 1. Generate reference full split & populate profile tables (without shader_files.tsv first).
    let full_out = tmp.path().join("full");
    let sf_path = tmp.path().join("full_files.tsv");
    let sf_s = sf_path.display().to_string();
    let (rc, log) = run_rs_split(
        &rom_s,
        &main_s,
        &full_out,
        None,
        &[
            ("DM_GAME", GAME_ID),
            ("DM_GAMES_DIR", &prof_s),
            ("J", "2"),
            ("DM_SPLIT_FILES", &sf_s),
        ],
    );
    assert_eq!(rc, 0, "{log}");
    for t in TABLES {
        fs::copy(full_out.join(t), prof.join(t)).unwrap();
    }

    // 2. Targeted split WITHOUT shader_files.tsv must detect missing cross-pair, fall back,
    //    write targeted.failed, and next run must reuse full cache.
    let cache_dir = tmp.path().join("resume_cache");
    let cache_s = cache_dir.display().to_string();
    let t_fb = tmp.path().join("t_fallback");
    let (rc, log) = run_rs_split(
        &rom_s,
        &main_s,
        &t_fb,
        None,
        &[
            ("DM_GAME", GAME_ID),
            ("DM_GAMES_DIR", &prof_s),
            ("DM_SPLIT_TARGETED", "1"),
            ("DM_SPLIT_RESUME", &cache_s),
            ("J", "2"),
        ],
    );
    assert_eq!(rc, 0, "{log}");
    assert!(
        log.contains(
            "not taken, the targeted scan made a shader_pairs.tsv that differs from the profile's: every file is scanned"
        ),
        "{log}"
    );
    assert!(cache_dir.join("targeted.failed").is_file());
    assert_dirs_byte_identical(&full_out, &t_fb, "targeted fallback vs full");

    let t_again = tmp.path().join("t_again");
    let (rc, log) = run_rs_split(
        &rom_s,
        &main_s,
        &t_again,
        None,
        &[
            ("DM_GAME", GAME_ID),
            ("DM_GAMES_DIR", &prof_s),
            ("DM_SPLIT_TARGETED", "1"),
            ("DM_SPLIT_RESUME", &cache_s),
            ("J", "2"),
        ],
    );
    assert_eq!(rc, 0, "{log}");
    assert!(
        log.contains("an earlier run on these inputs found the targeted scan"),
        "{log}"
    );
    assert!(
        log.contains("resuming the split: 13 file(s) already scanned"),
        "{log}"
    );
    assert_dirs_byte_identical(&full_out, &t_again, "resumed full vs full");

    // 3. Copy shader_files.tsv into profile: now targeted split succeeds byte-for-byte.
    fs::copy(&sf_path, prof.join("shader_files.tsv")).unwrap();
    let t_ok = tmp.path().join("t_ok");
    let (rc, log) = run_rs_split(
        &rom_s,
        &main_s,
        &t_ok,
        None,
        &[
            ("DM_GAME", GAME_ID),
            ("DM_GAMES_DIR", &prof_s),
            ("DM_SPLIT_TARGETED", "1"),
            ("J", "2"),
        ],
    );
    assert_eq!(rc, 0, "{log}");
    assert!(
        log.contains("targeted split: 3 of 13 RomFS files hold the shaders"),
        "{log}"
    );
    assert!(log.contains("progress: 3/3"), "{log}");
    assert!(
        log.contains("targeted split: its tables are the profile's, byte for byte"),
        "{log}"
    );
    assert_dirs_byte_identical(&full_out, &t_ok, "targeted ok vs full");

    // 4. Test DM_SPLIT_SELECTED=1 parity against Python.
    let (v1_ctl, v1_code) = make_vs(1);
    let k_v1 = skey(&v1_ctl, &v1_code, KeySkip::default());
    fs::write(prof.join("shader_seen.tsv"), format!("{k_v1}\n")).unwrap();

    let py_sel = tmp.path().join("py_sel");
    let rs_sel = tmp.path().join("rs_sel");
    let (py_rc, py_log) = run_py_split(
        &rom_s,
        &main_s,
        &py_sel,
        None,
        &[
            ("DM_GAME", GAME_ID),
            ("DM_GAMES_DIR", &prof_s),
            ("DM_SPLIT_SELECTED", "1"),
            ("J", "1"),
        ],
    );
    assert_eq!(py_rc, 0, "{py_log}");
    let (rs_rc, rs_log) = run_rs_split(
        &rom_s,
        &main_s,
        &rs_sel,
        None,
        &[
            ("DM_GAME", GAME_ID),
            ("DM_GAMES_DIR", &prof_s),
            ("DM_SPLIT_SELECTED", "1"),
            ("J", "2"),
        ],
    );
    assert_eq!(rs_rc, 0, "{rs_log}");
    assert_dirs_byte_identical(&py_sel, &rs_sel, "DM_SPLIT_SELECTED py vs rs");

    // 5. Test shader_optional.tsv absent keys renumbering parity.
    let (v3_ctl, v3_code) = make_vs(3);
    let (p3_ctl, p3_code) = make_ps(3);
    let k_v3 = skey(&v3_ctl, &v3_code, KeySkip::default());
    let k_p3 = skey(&p3_ctl, &p3_code, KeySkip::default());
    fs::write(
        prof.join("shader_optional.tsv"),
        format!("# optional\n{k_v3}\tfirst build\n{k_p3}\tfirst build\n"),
    )
    .unwrap();
    write_file(
        &rom,
        "Shader/pack.sarc",
        &make_sarc(&[(b"b.bnsh", make_bnsh(make_vs(2), make_ps(2)))]),
    );
    let py_opt = tmp.path().join("py_opt");
    let rs_opt = tmp.path().join("rs_opt");
    let (py_rc, py_log) = run_py_split(
        &rom_s,
        &main_s,
        &py_opt,
        None,
        &[
            ("DM_GAME", GAME_ID),
            ("DM_GAMES_DIR", &prof_s),
            ("DM_SPLIT_TARGETED", "1"),
            ("J", "1"),
        ],
    );
    assert_eq!(py_rc, 0, "{py_log}");
    let (rs_rc, rs_log) = run_rs_split(
        &rom_s,
        &main_s,
        &rs_opt,
        None,
        &[
            ("DM_GAME", GAME_ID),
            ("DM_GAMES_DIR", &prof_s),
            ("DM_SPLIT_TARGETED", "1"),
            ("J", "2"),
        ],
    );
    assert_eq!(rs_rc, 0, "{rs_log}");
    assert!(
        rs_log.contains(
            "compared with the profile's tables less the 2 shader(s) of shader_optional.tsv"
        ),
        "{rs_log}"
    );
    assert_dirs_byte_identical(&py_opt, &rs_opt, "shader_optional targeted py vs rs");
}

#[test]
fn cancel_token_returns_interrupted_exit_130() {
    let tmp = TempDir::new().unwrap();
    let prof_root = setup_profile(tmp.path());
    let rom = tmp.path().join("romfs");
    write_file(&rom, "Shader/a.bnsh", &make_bnsh(make_vs(1), make_ps(1)));
    let main = tmp.path().join("main");
    fs::write(&main, make_nso()).unwrap();

    let mut env = EnvOverlay::empty();
    env.set("DM_GAME", GAME_ID);
    env.set("DM_GAMES_DIR", prof_root.display().to_string());
    let log = LogSink::in_memory();
    let cancel = CancelToken::new();
    cancel.cancel();

    let out = tmp.path().join("out");
    let args = SplitArgs {
        romfs_list: rom.display().to_string(),
        main_list: main.display().to_string(),
        pkg_dir: out.join("pkg"),
        map_out: out.join("shader_map.tsv"),
        facts_out: out.join("shader_facts.tsv"),
        pairs_out: Some(out.join("shader_pairs.tsv")),
        pso_out: Some(out.join("pso_pairs.tsv")),
        dlc_list: None,
    };
    let err = run_split(&args, &env, &log, &cancel).unwrap_err();
    assert!(err.is_interrupted());
    assert_eq!(err.exit_code(), 130);
}
