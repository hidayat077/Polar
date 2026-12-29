//! Rust vs Python parity tests for Phase 3 WU-3.3 tooling:
//! - `library-caps` vs `dm/tools/library_caps.py`
//! - `shader-layer` vs `dm/gfx/tools/shader_layer.py`
//! - `shader-sample` vs `dm/gfx/tools/shader_sample.py` (exact PRNG + exit codes 0/10/11/12/130)
//! - `shader-seed` vs `dm/gfx/tools/shader_seed.py`
//! - `test-ondevice-shaders` vs `scripts/test_ondevice_shaders.py`
//! - `RUST_VK_FILES` & unpacked `meta.zip` (`meta/manifest.tsv` `dmsh_vk_chain` parity)

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use polar_core::{game::Game, CancelToken, EnvOverlay, LogSink};
use polar_shader_split::key::{skey, KeySkip};
use polar_vk_build::{
    abi::VkAbi,
    chain, delta, layer, ondevice_audit,
    sample::{self, SampleRunConfig},
    seed,
};
use serde_json::{json, Value};
use tempfile::TempDir;

const GAME: &str = "0400245021D2C000";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("workspace inside Polar repo")
        .to_path_buf()
}

fn polar_tool_bin() -> PathBuf {
    polar_parity::resolve_polar_tool_bin().expect("build/locate polar-tool")
}

fn py_cmd(script_rel: &str, args: &[&str], env_pairs: &[(&str, &str)]) -> (i32, String, String) {
    let repo = repo_root();
    let mut cmd = Command::new("python3");
    cmd.arg(repo.join(script_rel)).args(args).current_dir(&repo);
    for &(k, v) in env_pairs {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("spawn python3");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn rust_cmd(args: &[&str], env_pairs: &[(&str, &str)]) -> (i32, String, String) {
    let repo = repo_root();
    let mut cmd = Command::new(polar_tool_bin());
    cmd.args(args).current_dir(&repo);
    for &(k, v) in env_pairs {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("spawn polar-tool");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn make_nvn2(stage_byte: u8, seed_val: u8, extra_ctl: usize) -> (Vec<u8>, Vec<u8>) {
    let mut ctl = vec![0u8; 0xd8 + extra_ctl];
    ctl[0..4].copy_from_slice(&[0x34, 0x12, 0x76, 0x98]);
    ctl[4..8].copy_from_slice(&[0xc9, 0, 0, 0]);
    ctl[0x56] = stage_byte;
    ctl[0x60] = seed_val;
    let code = vec![seed_val; 64];
    ctl[0x44..0x48].copy_from_slice(&(code.len() as u32).to_le_bytes());
    (ctl, code)
}

fn make_synth_spirv(nwords: usize, tag: u32) -> Vec<u8> {
    let mut words = vec![0x0723_0203u32, 0x0001_0300, 0, 8, 0];
    while words.len() < nwords.max(6) {
        words.push(tag.wrapping_add(words.len() as u32));
    }
    let mut out = Vec::with_capacity(words.len() * 4);
    for w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

type SynthShader = (String, u8, Vec<Vec<u8>>, Vec<u8>);

fn write_synth_lib(
    path: &Path,
    version: &str,
    game_id: &str,
    abi: &str,
    inputs: &str,
    shaders: &[SynthShader],
    vk: &VkAbi,
) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut entries = Vec::new();
    let mut binds = Vec::new();
    let mut mods = Vec::new();
    let mut blob = Vec::new();
    let mut nm = 0u32;

    let mut sorted = shaders.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));

    for (key_hex, st, spvs, c1) in &sorted {
        let key_u = u64::from_str_radix(key_hex, 16).unwrap();
        let c1_off = blob.len() as u64;
        blob.extend_from_slice(c1);
        while blob.len() % 16 != 0 {
            blob.push(0);
        }

        let m0 = nm;
        for (vi, spv_bytes) in spvs.iter().enumerate() {
            let stored = zstd::bulk::compress(spv_bytes, 1).unwrap();
            let off = blob.len() as u64;
            blob.extend_from_slice(&stored);
            while blob.len() % 16 != 0 {
                blob.push(0);
            }
            mods.extend_from_slice(&delta::pack_mod(
                (off & 0xffff_ffff) as u32,
                spv_bytes.len() as u32,
                stored.len() as u32,
                vi as u8,
                vk.codec_zstd,
                (off >> 32) as u16,
            ));
            nm += 1;
        }
        let mut ent = delta::pack_entry(
            key_u,
            0,
            *st,
            spvs.len() as u8,
            0,
            m0,
            0,
            0,
            0,
            [1, 1, 1],
            0,
            0,
            0,
            (c1_off & 0xffff_ffff) as u32,
            c1.len() as u32,
            0,
        );
        ent[56..60].copy_from_slice(&((c1_off >> 32) as u32).to_le_bytes());
        entries.extend_from_slice(&ent);
    }
    let _ = &mut binds;

    let eo = vk.header_size as u32;
    let bo = eo + entries.len() as u32;
    let mo = bo + binds.len() as u32;
    let blob_off = (mo as u64 + mods.len() as u64).div_ceil(16) * 16;
    let head = delta::pack_header(
        vk.lib_magic,
        vk.lib_version,
        "4b53c1440ada",
        version,
        game_id,
        inputs,
        sorted.len() as u32,
        eo,
        0,
        bo,
        nm,
        mo,
        blob_off,
        blob.len() as u64,
        64,
        64,
        abi,
    );
    let mut data = Vec::new();
    data.extend_from_slice(&head);
    data.extend_from_slice(&entries);
    data.extend_from_slice(&binds);
    data.extend_from_slice(&mods);
    while (data.len() as u64) < blob_off {
        data.push(0);
    }
    data.extend_from_slice(&blob);
    fs::write(path, data).unwrap();
}

#[test]
fn parity_library_caps_matches_python_verbatim() {
    let tmp = TempDir::new().unwrap();
    let idx = json!({
        "vk_chain": "c457ee91e324",
        "game": "01005270232F2000",
        "shaders": {
            "0000000000000001": {
                "stage": "ps",
                "caps": ["Shader", "Geometry", "GroupNonUniformBallot"],
                "shared": 0
            },
            "0000000000000002": {
                "stage": "cs",
                "caps": ["Shader", "Int64", "GroupNonUniformBallot", "StorageImageWriteWithoutFormat"],
                "shared": 32768
            },
            "0000000000000003": {
                "stage": "ms",
                "caps": ["Shader", "Int64"],
                "shared": 32768,
                "mesh": true
            }
        }
    });
    fs::write(
        tmp.path().join("index.json"),
        serde_json::to_string_pretty(&idx).unwrap(),
    )
    .unwrap();

    let dir_s = tmp.path().to_string_lossy().into_owned();
    let (py_rc, py_out, py_err) = py_cmd("dm/tools/library_caps.py", &[&dir_s], &[]);
    let (rs_rc, rs_out, rs_err) = rust_cmd(&["library-caps", &dir_s], &[]);

    assert_eq!(py_rc, 0, "python stderr: {py_err}");
    assert_eq!(rs_rc, 0, "rust stderr: {rs_err}");
    assert_eq!(
        rs_out, py_out,
        "library-caps stdout must match byte-for-byte"
    );
}

#[test]
fn parity_shader_layer_inputs_quota_and_carry() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("layer");
    let req = root.join("req");
    fs::create_dir_all(&req).unwrap();

    let (ctl1, code1) = make_nvn2(5, 1, 0);
    let k1 = skey(&ctl1, &code1, KeySkip::default());
    let (ctl2, code2) = make_nvn2(5, 2, 0);
    let k2 = skey(&ctl2, &code2, KeySkip::default());

    fs::write(req.join(format!("{k1}.ctl")), &ctl1).unwrap();
    fs::write(req.join(format!("{k1}.code")), &code1).unwrap();
    fs::write(req.join(format!("{k2}.ctl")), &ctl2).unwrap();
    fs::write(req.join(format!("{k2}.code")), &code2).unwrap();
    fs::write(
        req.join("pairs.tsv"),
        format!("{k1}\t{k2}\nffffffffffffffff\t{k1}\n"),
    )
    .unwrap();

    let work_py = tmp.path().join("work_py");
    let work_rs = tmp.path().join("work_rs");
    let root_s = root.to_string_lossy().into_owned();
    let wp_s = work_py.to_string_lossy().into_owned();
    let wr_s = work_rs.to_string_lossy().into_owned();

    let (py_rc, _py_out, py_err) = py_cmd(
        "dm/gfx/tools/shader_layer.py",
        &["--game", GAME, "--root", &root_s, "--work", &wp_s],
        &[],
    );
    let (rs_rc, _rs_out, rs_err) = rust_cmd(
        &[
            "shader-layer",
            "--game",
            GAME,
            "--root",
            &root_s,
            "--work",
            &wr_s,
        ],
        &[],
    );
    assert_eq!(py_rc, 0, "python stderr: {py_err}");
    assert_eq!(rs_rc, 0, "rust stderr: {rs_err}");

    assert_eq!(
        fs::read(work_rs.join("pkg/cs_req.bin")).unwrap(),
        fs::read(work_py.join("pkg/cs_req.bin")).unwrap(),
        "cs_req.bin must be byte-identical"
    );
    assert_eq!(
        fs::read(work_rs.join(format!("profile/{GAME}/shader_map.tsv"))).unwrap(),
        fs::read(work_py.join(format!("profile/{GAME}/shader_map.tsv"))).unwrap(),
        "shader_map.tsv must be byte-identical"
    );
    assert_eq!(
        fs::read(work_rs.join(format!("profile/{GAME}/shader_pairs.tsv"))).unwrap(),
        fs::read(work_py.join(format!("profile/{GAME}/shader_pairs.tsv"))).unwrap(),
        "shader_pairs.tsv must be byte-identical"
    );

    // Quota exit code 3 matches Python.
    let (py_q, _, _) = py_cmd(
        "dm/gfx/tools/shader_layer.py",
        &["--game", GAME, "--root", &root_s, "--max-bytes", "10"],
        &[],
    );
    let (rs_q, _, _) = rust_cmd(
        &[
            "shader-layer",
            "--game",
            GAME,
            "--root",
            &root_s,
            "--max-bytes",
            "10",
        ],
        &[],
    );
    assert_eq!(py_q, 3);
    assert_eq!(rs_q, 3);

    // PhaseClock formatting matches test_shader_layer.py::Timing::test_split verbatim.
    let mut clk = layer::PhaseClock::new(100.0, (0.0, 0.0));
    clk.feed("progress 0 90 transla", 102.0, (1.5, 0.2));
    clk.feed(
        "te\nstage: reading\nprogress 10 90 translate\n",
        102.0,
        (1.5, 0.2),
    );
    clk.feed("progress 90 90 library\n", 130.0, (40.0, 3.0));
    clk.feed(
        "progress 90 90 check\nprogress 90 90 done\n",
        134.0,
        (43.0, 3.5),
    );
    clk.mark("built.tsv", 135.0, (43.5, 3.6));
    let line = clk.line(
        90,
        135.0,
        (43.5, 3.6),
        Some((900, 4000)),
        Some((300, 4700)),
        Some(3100),
    );
    assert_eq!(
        line,
        "shader_layer timing: 90 shaders in 35.0 s, 2.57/s (cpu 43.5+3.6 s): setup 2.0 s, translate 28.0 s (cpu 41.3), library 4.0 s, check 0.0 s, after 1.0 s, built.tsv at 35.0 s; peak 3100 MB; free 900 to 300 MB, swap 4000 to 4700 MB"
    );
}

#[test]
fn parity_shader_sample_prng_and_exit_codes_0_10_11_12() {
    let repo = repo_root();
    let vk = VkAbi::load(repo.join("dm/gfx/nvn/dmsh_abi_vk.h")).unwrap();
    let abi_str = delta::abi_digest(&[
        &repo.join("dm/gfx/nvn/dmsh_abi.h"),
        &repo.join("dm/gfx/nvn/dmsh_abi_vk.h"),
    ])
    .unwrap();

    // 1. Verify PyRandom / pick_sample / draw_capped / stable_seed match Python 100% identically.
    let mut infos: Vec<(String, u8, u64)> = Vec::new();
    for i in 0..200u64 {
        infos.push((format!("{i:016x}"), 4, 100 + i % 50));
    }
    for i in 200..230u64 {
        infos.push((format!("{i:016x}"), 4, 5000 + i));
    }
    for i in 230..240u64 {
        infos.push((format!("{i:016x}"), 0, 300 + i % 7));
    }
    for i in 240..243u64 {
        infos.push((format!("{i:016x}"), 5, 90));
    }
    let first_keys: Vec<String> = (230..236u64).map(|i| format!("{i:016x}")).collect();
    let mut pairs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for v in 230..236u64 {
        let vk_s = format!("{v:016x}");
        let ps_s = format!("{:016x}", v - 230);
        pairs.entry(vk_s.clone()).or_default().push(ps_s.clone());
        pairs.entry(ps_s).or_default().push(vk_s);
    }

    let rs_pick = sample::pick_sample(&infos, 50, 7);
    let rs_cap = sample::draw_capped(&infos, &pairs, 40, 6, &first_keys, 7, sample::MAX_MATES);
    let rs_seed = sample::stable_seed(GAME, "111111111111", "aaaaaaaaaaaa", "cccc");

    let py_script = format!(
        r#"
import json, sys
sys.path.insert(0, 'dm/gfx/tools'); sys.path.insert(0, 'dm/games')
import shader_sample as SS
infos = [(f'{{i:016x}}', 4, 100 + i % 50) for i in range(200)] + \
        [(f'{{i:016x}}', 4, 5000 + i) for i in range(200, 230)] + \
        [(f'{{i:016x}}', 0, 300 + i % 7) for i in range(230, 240)] + \
        [(f'{{i:016x}}', 5, 90) for i in range(240, 243)]
first = [f'{{i:016x}}' for i in range(230, 236)]
pairs = {{}}
for v in range(230, 236):
    vk, ps = f'{{v:016x}}', f'{{v - 230:016x}}'
    pairs.setdefault(vk, []).append(ps)
    pairs.setdefault(ps, []).append(vk)
p = SS.pick_sample(infos, 50, 7)
s, nf, nr, ks, dr = SS.draw_capped(infos, pairs, 40, 6, first, 7)
st = SS.stable_seed('{GAME}', '111111111111', 'aaaaaaaaaaaa', 'cccc')
print(json.dumps({{'pick': p, 'sample': s, 'nf': nf, 'nr': nr, 'keys': ks, 'dropped': dr, 'seed': st}}))
"#
    );
    let py_res = Command::new("python3")
        .arg("-c")
        .arg(&py_script)
        .current_dir(&repo)
        .output()
        .expect("run python3");
    assert!(
        py_res.status.success(),
        "python error: {}",
        String::from_utf8_lossy(&py_res.stderr)
    );
    let py_json: Value = serde_json::from_slice(&py_res.stdout).unwrap();
    let py_pick: Vec<String> = serde_json::from_value(py_json["pick"].clone()).unwrap();
    let py_sample: Vec<String> = serde_json::from_value(py_json["sample"].clone()).unwrap();
    let py_keys: Vec<String> = serde_json::from_value(py_json["keys"].clone()).unwrap();
    assert_eq!(
        rs_pick, py_pick,
        "pick_sample must match Python MT19937 100%"
    );
    assert_eq!(
        rs_cap.sample, py_sample,
        "draw_capped sample must match Python"
    );
    assert_eq!(rs_cap.keys, py_keys, "draw_capped keys must match Python");
    assert_eq!(rs_cap.from_first, py_json["nf"].as_u64().unwrap() as usize);
    assert_eq!(rs_cap.from_random, py_json["nr"].as_u64().unwrap() as usize);
    assert_eq!(rs_seed, py_json["seed"].as_i64().unwrap());

    // 2. Verify exit codes 0 (accepted), 10 (different), 11 (ineligible), 12 (stopped / interrupted 130).
    let tmp = TempDir::new().unwrap();
    let prof = tmp.path().join(GAME);
    fs::create_dir_all(&prof).unwrap();
    fs::write(prof.join("game.tsv"), format!("title_id\t{GAME}\n")).unwrap();
    let mut shaders = Vec::new();
    let mut map_text = String::from("package\tindex\tstage\tdm_ctl_sha16\tsource\n");
    for i in 1..=20u32 {
        let k = format!("{i:016x}");
        let spv = make_synth_spirv(20 + (i as usize % 7), i);
        shaders.push((k.clone(), 4u8, vec![spv], vec![1u8; 8]));
        map_text.push_str(&format!("a.bin\t{i}\tpixel\t{k}\t/Shader/a.bfsha.zs\n"));
    }
    fs::write(prof.join("shader_map.tsv"), map_text).unwrap();
    let fake_game = Game::from_dir(&prof).unwrap();

    let inputs = "5dd843bed8d1";
    let pack = tmp.path().join("pack");
    write_synth_lib(
        &pack.join("shaders/v-111111111111/dmsh_vk.lib"),
        "111111111111",
        GAME,
        &abi_str,
        inputs,
        &shaders,
        &vk,
    );
    fs::write(
        pack.join("shaders/v-111111111111/inputs.tsv"),
        format!("game\t{GAME}\ninputs\t{inputs}\n"),
    )
    .unwrap();

    let log = LogSink::in_memory();
    let cur_v = layer::chain_version(&repo.join("dm/gfx")).unwrap();

    // 2a. Exit 12 (STOPPED) when cancelled / translator returns 130 (INTERRUPTED).
    let cfg_stop = SampleRunConfig {
        game: &fake_game,
        pack: &pack,
        old_version: "111111111111",
        abi: &abi_str,
        inputs,
        work: &tmp.path().join("work_stop"),
        rom: "romfs",
        main_spec: None,
        n: 20,
        n_first: 0,
        seed: Some(5),
        jobs: 1,
        same_abis: Vec::new(),
        known_path: tmp.path().join("no_known.tsv"),
    };
    let cancel_none = CancelToken::new();
    let (rc_stop, _) =
        sample::run_with_translator(&cfg_stop, &log, &cancel_none, |_, _, _, _, _, _, _| {
            Ok((None, sample::INTERRUPTED, 0))
        })
        .unwrap();
    assert_eq!(rc_stop, sample::EXIT_STOPPED);
    assert!(tmp.path().join("work_stop/stopped.json").is_file());
    assert!(!sample::result_path(&pack.join("shaders"), &cur_v).exists());

    // 2b. Exit 10 (DIFFERENT) when one sampled shader differs.
    let cfg_diff = SampleRunConfig {
        work: &tmp.path().join("work_diff"),
        ..cfg_stop
    };
    let (rc_diff, rec_diff) =
        sample::run_with_translator(&cfg_diff, &log, &cancel_none, |_, w, keys, _, _, _, _| {
            let mut tampered = Vec::new();
            for k in keys {
                let spv = if k == "0000000000000007" {
                    make_synth_spirv(33, 99)
                } else {
                    shaders.iter().find(|s| &s.0 == k).unwrap().2[0].clone()
                };
                tampered.push((k.clone(), 4u8, vec![spv], vec![1u8; 8]));
            }
            let out = w.join("new/dmsh_vk.lib");
            write_synth_lib(&out, &cur_v, GAME, &abi_str, inputs, &tampered, &vk);
            Ok((Some(out), 0, keys.len()))
        })
        .unwrap();
    assert_eq!(rc_diff, sample::EXIT_DIFFERENT);
    assert_eq!(rec_diff["mismatches"], 1);
    assert!(!pack.join(format!("shaders/v-{cur_v}")).exists());

    // 2c. Exit 11 (INELIGIBLE) on mismatched ABI + CLI parity on DM_SHADER_SAMPLE=0.
    let cfg_inelig = SampleRunConfig {
        abi: "aaaaaaaaaaaa",
        work: &tmp.path().join("work_inelig"),
        ..cfg_diff
    };
    let (rc_inelig, _) =
        sample::run_with_translator(&cfg_inelig, &log, &cancel_none, |_, _, _, _, _, _, _| {
            panic!("translator must not run when ineligible")
        })
        .unwrap();
    assert_eq!(rc_inelig, sample::EXIT_INELIGIBLE);

    let pack_s = pack.to_string_lossy().into_owned();
    let w0_s = tmp.path().join("w0").to_string_lossy().into_owned();
    fs::create_dir_all(&w0_s).unwrap();
    let cli_args = [
        "--game",
        GAME,
        "--pack",
        &pack_s,
        "--old",
        "111111111111",
        "--abi",
        &abi_str,
        "--inputs",
        inputs,
        "--work",
        &w0_s,
        "--romfs",
        "romfs",
        "--n",
        "0",
    ];
    let (py_0, _, _) = py_cmd("dm/gfx/tools/shader_sample.py", &cli_args, &[]);
    let mut rs_args = vec!["shader-sample"];
    rs_args.extend_from_slice(&cli_args);
    let (rs_0, _, _) = rust_cmd(&rs_args, &[]);
    assert_eq!(py_0, 11);
    assert_eq!(rs_0, 11);

    // 2d. Exit 0 (ACCEPTED) when all sampled entries match.
    let cfg_ok = SampleRunConfig {
        abi: &abi_str,
        work: &tmp.path().join("work_ok"),
        ..cfg_inelig
    };
    let (rc_ok, rec_ok) =
        sample::run_with_translator(&cfg_ok, &log, &cancel_none, |_, w, keys, _, _, _, _| {
            let subset: Vec<_> = keys
                .iter()
                .map(|k| shaders.iter().find(|s| &s.0 == k).unwrap().clone())
                .collect();
            let out = w.join("new/dmsh_vk.lib");
            write_synth_lib(&out, &cur_v, GAME, &abi_str, inputs, &subset, &vk);
            Ok((Some(out), 0, keys.len()))
        })
        .unwrap();
    assert_eq!(rc_ok, sample::EXIT_ACCEPTED);
    assert_eq!(rec_ok["accepted"], true);
    assert!(pack
        .join(format!("shaders/v-{cur_v}/dmsh_vk.lib"))
        .is_file());
    assert!(pack
        .join(format!("shaders/v-{cur_v}/sampled-keep.json"))
        .is_file());
}

#[test]
fn parity_shader_seed_cli_errors_and_dry_run() {
    let tmp = TempDir::new().unwrap();
    let root_py = tmp.path().join("root_py");
    let root_rs = tmp.path().join("root_rs");
    let first = tmp.path().join("first.tsv");
    fs::write(&first, "nothex\tvertex\n").unwrap();

    // Invalid starter list -> exit 2 in both Python and Rust.
    let r_py_s = root_py.to_string_lossy().into_owned();
    let r_rs_s = root_rs.to_string_lossy().into_owned();
    let f_s = first.to_string_lossy().into_owned();

    let (py_rc, _, _) = py_cmd(
        "dm/gfx/tools/shader_seed.py",
        &[
            "--game", GAME, "--root", &r_py_s, "--first", &f_s, "--romfs", "x",
        ],
        &[],
    );
    let (rs_rc, _, _) = rust_cmd(
        &[
            "shader-seed",
            "--game",
            GAME,
            "--root",
            &r_rs_s,
            "--first",
            &f_s,
            "--romfs",
            "x",
        ],
        &[],
    );
    assert_eq!(py_rc, 2);
    assert_eq!(rs_rc, 2);

    // Valid starter list with --dry-run and empty RomFS directory -> exit 0, identical summary.
    let rom_dir = tmp.path().join("romfs");
    fs::create_dir_all(&rom_dir).unwrap();
    let rom_s = rom_dir.to_string_lossy().into_owned();
    fs::write(&first, "# starter\n0123456789abcdef\tvertex\n").unwrap();
    let (py_rc2, py_out2, py_err2) = py_cmd(
        "dm/gfx/tools/shader_seed.py",
        &[
            "--game",
            GAME,
            "--root",
            &r_py_s,
            "--first",
            &f_s,
            "--romfs",
            &rom_s,
            "--dry-run",
            "--jobs",
            "1",
        ],
        &[],
    );
    let (rs_rc2, rs_out2, rs_err2) = rust_cmd(
        &[
            "shader-seed",
            "--game",
            GAME,
            "--root",
            &r_rs_s,
            "--first",
            &f_s,
            "--romfs",
            &rom_s,
            "--dry-run",
            "--jobs",
            "1",
        ],
        &[],
    );
    assert_eq!(py_rc2, 0, "python stderr: {py_err2}");
    assert_eq!(rs_rc2, 0, "rust stderr: {rs_err2}");
    assert_eq!(rs_out2, py_out2);

    // Unit-check rel_of & record cutting to 0xd8 bytes.
    let rels = ["Shader/a.bfsha.zs".to_owned(), "Lib/x.sarc.zs".to_owned()]
        .into_iter()
        .collect();
    assert_eq!(
        seed::rel_of("/Shader/a.bfsha.zs#BNSH@0x10#var0", &rels).as_deref(),
        Some("Shader/a.bfsha.zs")
    );
    assert_eq!(
        seed::rel_of("/Lib/x.sarc.zs/m#BAHS@3", &rels).as_deref(),
        Some("Lib/x.sarc.zs")
    );
    assert_eq!(seed::rel_of("main", &rels), None);
    let (ctl, code) = make_nvn2(5, 3, 0x20);
    let cut_key = skey(&ctl[..seed::CTL_LEN], &code, KeySkip::default());
    let (cut, out_code) = seed::record(&cut_key, &ctl, &code, KeySkip::default()).unwrap();
    assert_eq!(cut.len(), seed::CTL_LEN);
    assert_eq!(out_code, code);
}

#[test]
fn parity_test_ondevice_shaders_audit_matches_python() {
    let repo = repo_root();
    let cur_v = ondevice_audit::vk_chain(&repo).unwrap();
    let tmp = TempDir::new().unwrap();
    let sdir = tmp.path().join("android-shaders");
    let pkg = sdir.join("pkg");
    let lib_dir = sdir.join("lib").join(format!("v-{cur_v}"));
    fs::create_dir_all(&pkg).unwrap();
    fs::create_dir_all(&lib_dir).unwrap();

    // Copy real profile shader_map.tsv so splitMatchesProfile passes, then inject an unexcused failure.
    let real_map = repo.join(format!("dm/games/{GAME}/shader_map.tsv"));
    fs::copy(&real_map, sdir.join("shader_map.tsv")).unwrap();
    fs::write(lib_dir.join("dmsh_vk.lib"), b"stub").unwrap();
    fs::write(
        lib_dir.join("inputs.tsv"),
        format!("game\t{GAME}\ninputs\t000000000000\n"),
    )
    .unwrap();
    fs::write(
        lib_dir.join("_vk_build.json"),
        serde_json::to_string(&json!([
            {"key": "8aa74780ca24ff4c", "st": "translation failed", "err": "boom"}
        ]))
        .unwrap(),
    )
    .unwrap();

    let sdir_s = sdir.to_string_lossy().into_owned();
    let (py_rc, py_out, py_err) = py_cmd(
        "scripts/test_ondevice_shaders.py",
        &["--mode", "audit", "--game", GAME, &sdir_s],
        &[],
    );
    let (rs_rc, rs_out, rs_err) = rust_cmd(
        &[
            "test-ondevice-shaders",
            "--mode",
            "audit",
            "--game",
            GAME,
            &sdir_s,
        ],
        &[],
    );
    assert_eq!(py_rc, 1, "python stderr: {py_err}");
    assert_eq!(rs_rc, 1, "rust stderr: {rs_err}");

    let strip_timing = |s: &str| -> Vec<String> {
        s.lines()
            .filter(|l| !l.starts_with("[sim] audit finished in"))
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(
        strip_timing(&rs_out),
        strip_timing(&py_out),
        "audit diagnostics must match Python line-for-line"
    );

    // Fix failure -> both return exit 0.
    fs::write(
        lib_dir.join("_vk_build.json"),
        serde_json::to_string(&json!([
            {"key": "8aa74780ca24ff4c", "st": "ok", "err": ""}
        ]))
        .unwrap(),
    )
    .unwrap();
    let (py_ok, py_ok_out, _) = py_cmd(
        "scripts/test_ondevice_shaders.py",
        &["--mode", "audit", "--game", GAME, &sdir_s],
        &[],
    );
    let (rs_ok, rs_ok_out, _) = rust_cmd(
        &[
            "test-ondevice-shaders",
            "--mode",
            "audit",
            "--game",
            GAME,
            &sdir_s,
        ],
        &[],
    );
    assert_eq!(py_ok, 0);
    assert_eq!(rs_ok, 0);
    assert_eq!(strip_timing(&rs_ok_out), strip_timing(&py_ok_out));
}

#[test]
fn parity_rust_vk_files_and_unpacked_meta_zip_manifest() {
    let repo = repo_root();
    let committed =
        chain::committed_version(&repo.join("dm/gfx/nvn/dmsh_chain_vk.h"), "DMSH_VK_CHAIN")
            .expect("DMSH_VK_CHAIN in dmsh_chain_vk.h");
    assert_eq!(committed.len(), 12);
    assert!(committed.chars().all(|c| c.is_ascii_hexdigit()));

    // 1. In repo (with tools-rs/): Python and Rust agree on both --digest and --version == committed.
    let (py_v_rc, py_v, _) = py_cmd("dm/gfx/tools/vk_android_build.py", &["--version"], &[]);
    let (rs_v_rc, rs_v, _) = rust_cmd(&["vk-build", "--version"], &[]);
    let (py_d_rc, py_d, _) = py_cmd("dm/gfx/tools/vk_android_build.py", &["--digest"], &[]);
    let (rs_d_rc, rs_d, _) = rust_cmd(&["vk-build", "--digest"], &[]);

    assert_eq!(py_v_rc, 0);
    assert_eq!(rs_v_rc, 0);
    assert_eq!(py_d_rc, 0);
    assert_eq!(rs_d_rc, 0);
    assert_eq!(
        py_d.trim(),
        rs_d.trim(),
        "tools_digest must match between Python and Rust"
    );
    assert_eq!(py_v.trim(), committed);
    assert_eq!(rs_v.trim(), committed);

    // 2. Without tools-rs/ and without meta/manifest.tsv: tools_digest differs (RUST_VK_FILES contributes).
    let tmp = TempDir::new().unwrap();
    let fake_repo = tmp.path().join("no_tools_rs_repo");
    fs::create_dir_all(fake_repo.join("dm")).unwrap();
    symlink(repo.join("dm/gfx"), fake_repo.join("dm/gfx")).unwrap();
    symlink(repo.join("dm/ios"), fake_repo.join("dm/ios")).unwrap();
    symlink(
        repo.join("dm/third_party"),
        fake_repo.join("dm/third_party"),
    )
    .unwrap();
    let env = EnvOverlay::empty();
    let rs_no_rust_digest = chain::tools_digest(&fake_repo.join("dm/gfx"), &env).unwrap();
    assert_ne!(
        rs_no_rust_digest,
        rs_d.trim(),
        "RUST_VK_FILES must contribute to tools_digest when tools-rs/ is present"
    );

    // 3. Simulate unpacked Android meta.zip (NO tools-rs/, WITH meta/manifest.tsv):
    //    both Rust and Python read dmsh_vk_chain == committed from meta/manifest.tsv.
    let meta_repo = tmp.path().join("unpacked_meta_zip");
    fs::create_dir_all(meta_repo.join("dm/gfx/tools")).unwrap();
    fs::create_dir_all(meta_repo.join("dm/gfx/nvn")).unwrap();
    fs::create_dir_all(meta_repo.join("meta")).unwrap();
    symlink(repo.join("dm/ios"), meta_repo.join("dm/ios")).unwrap();
    symlink(
        repo.join("dm/third_party"),
        meta_repo.join("dm/third_party"),
    )
    .unwrap();
    for entry in fs::read_dir(repo.join("dm/gfx/tools")).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        let src = entry.path();
        let dst = meta_repo.join("dm/gfx/tools").join(&name);
        if name == "vk_android_build.py" {
            fs::copy(&src, &dst).unwrap();
        } else {
            symlink(&src, &dst).unwrap();
        }
    }
    for entry in fs::read_dir(repo.join("dm/gfx/nvn")).unwrap() {
        let entry = entry.unwrap();
        symlink(
            entry.path(),
            meta_repo.join("dm/gfx/nvn").join(entry.file_name()),
        )
        .unwrap();
    }
    fs::write(
        meta_repo.join("meta/manifest.tsv"),
        format!("format\t1\ndmsh_vk_chain\t{committed}\n"),
    )
    .unwrap();

    assert_eq!(
        chain::tools_digest(&meta_repo.join("dm/gfx"), &env).unwrap(),
        committed
    );
    assert_eq!(
        chain::vk_version(&meta_repo.join("dm/gfx"), &env).unwrap(),
        committed
    );

    let out_py_v = Command::new("python3")
        .arg(meta_repo.join("dm/gfx/tools/vk_android_build.py"))
        .arg("--version")
        .output()
        .expect("run python3 in unpacked meta.zip sim");
    let out_py_d = Command::new("python3")
        .arg(meta_repo.join("dm/gfx/tools/vk_android_build.py"))
        .arg("--digest")
        .output()
        .expect("run python3 digest in unpacked meta.zip sim");
    assert!(out_py_v.status.success());
    assert!(out_py_d.status.success());
    assert_eq!(String::from_utf8_lossy(&out_py_d.stdout).trim(), committed);
    assert_eq!(String::from_utf8_lossy(&out_py_v.stdout).trim(), committed);

    // 4. Ensure RUST_VK_FILES covers polar-spv, polar-vk-build, and polar-xlate*, and is sorted.
    let rfiles = chain::rust_vk_files(&repo).unwrap();
    assert!(!rfiles.is_empty());
    assert!(rfiles
        .iter()
        .any(|f| f.starts_with("tools-rs/crates/polar-spv/src/")));
    assert!(rfiles
        .iter()
        .any(|f| f.starts_with("tools-rs/crates/polar-vk-build/src/")));
    assert!(rfiles
        .iter()
        .any(|f| f.starts_with("tools-rs/crates/polar-xlate/src/")));
    assert!(rfiles
        .iter()
        .any(|f| f.starts_with("tools-rs/crates/polar-xlate-spv/src/")));
    let sorted: BTreeSet<String> = rfiles.iter().cloned().collect();
    let sorted_vec: Vec<String> = sorted.into_iter().collect();
    assert_eq!(
        rfiles, sorted_vec,
        "RUST_VK_FILES must be lexicographically sorted"
    );
}
