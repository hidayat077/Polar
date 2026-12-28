//! Parity tests comparing all 35 migrated declarative `data/game_patches/*.toml`
//! entries against the original `dm/games/<id>/patches.py` files (0-diff).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("workspace parent")
        .to_path_buf()
}

fn polar_tool_bin() -> PathBuf {
    polar_parity::resolve_polar_tool_bin().expect("resolve polar-tool")
}

const PY_DUMP_SCRIPT: &str = r#"
import ast, glob, importlib.util, json, sys
sys.path.insert(0, "dm/tools")
sys.path.insert(0, "dm/gfx/tools")

def check_name(fn):
    if fn is None:
        return None
    if fn.__name__ == "check_lets_go_period_table":
        return "lets_go_period_table"
    raise ValueError(f"Unknown check callable: {fn!r}")

out = {}
for path in sorted(glob.glob("dm/games/*/patches.py")):
    src = open(path, "r", encoding="utf-8").read()
    tree = ast.parse(src, path)
    if any(isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)) for n in tree.body):
        continue
    if any(isinstance(n, ast.Lambda) for n in ast.walk(tree)):
        continue
    if any(isinstance(n, ast.Call) for node in tree.body if isinstance(node, ast.Assign) for n in ast.walk(node.value)):
        continue
    tid = path.split("/")[2]
    spec = importlib.util.spec_from_file_location(f"p_{tid}", path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)

    cuts = [
        {"build_id": bid, "offset": off, "old": old_h.lower(), "new": new_h.lower(), "reason": reason}
        for bid, entries in getattr(mod, "CUTS", {}).items()
        for off, old_h, new_h, reason in entries
    ]
    obs = [
        {"build_id": bid, "offset": off, "oid": oid, "orig_word": orig_w.lower(), "why": why, "replay": True}
        for bid, entries in getattr(mod, "OBS", {}).items()
        for off, oid, orig_w, why in entries
    ]
    caps = [
        {"build_id": bid, "values": list(values)}
        for bid, values in getattr(mod, "CAPABILITIES", {}).items()
    ]
    vcuts = [
        {"variant": var, "build_id": bid, "offset": off, "old": old_h.lower(), "new": new_h.lower(), "reason": reason}
        for var, builds in getattr(mod, "VARIANT_CUTS", {}).items()
        for bid, entries in builds.items()
        for off, old_h, new_h, reason in entries
    ]
    mcuts = []
    for modname, rules in getattr(mod, "MATCH_CUTS", {}).items():
        for r in rules:
            if "functions" in r:
                mcuts.append({
                    "module": modname,
                    "name": r["name"],
                    "size": None,
                    "fingerprints": None,
                    "check": None,
                    "cuts": None,
                    "functions": [
                        {
                            "size": fn["size"],
                            "fingerprints": list(fn["fingerprints"]),
                            "check": check_name(fn.get("check")),
                            "cuts": [
                                {"offset": off, "old": old_h.lower(), "new": new_h.lower(), "reason": reason}
                                for off, old_h, new_h, reason in fn["cuts"]
                            ],
                        }
                        for fn in r["functions"]
                    ],
                })
            else:
                mcuts.append({
                    "module": modname,
                    "name": r["name"],
                    "size": r["size"],
                    "fingerprints": list(r["fingerprints"]),
                    "check": check_name(r.get("check")),
                    "cuts": [
                        {"offset": off, "old": old_h.lower(), "new": new_h.lower(), "reason": reason}
                        for off, old_h, new_h, reason in r["cuts"]
                    ],
                    "functions": None,
                })
    out[tid] = {
        "title_id": tid,
        "cuts": cuts,
        "obs": obs,
        "capabilities": caps,
        "variant_cuts": vcuts,
        "match_cuts": mcuts,
    }
print(json.dumps(out, sort_keys=True))
"#;

#[test]
fn parity_all_35_declarative_game_patches_match_python() {
    let root = repo_root();
    let py = Command::new("python3")
        .arg("-c")
        .arg(PY_DUMP_SCRIPT)
        .current_dir(&root)
        .output()
        .expect("run python3 parity dump");
    assert!(
        py.status.success(),
        "python dump failed: {}",
        String::from_utf8_lossy(&py.stderr)
    );
    let py_json: BTreeMap<String, Value> =
        serde_json::from_slice(&py.stdout).expect("parse python json");

    let rs = Command::new(polar_tool_bin())
        .args(["game-patches", "--dump"])
        .current_dir(&root)
        .output()
        .expect("run polar-tool game-patches --dump");
    assert!(
        rs.status.success(),
        "polar-tool failed: {}",
        String::from_utf8_lossy(&rs.stderr)
    );
    let rs_json: BTreeMap<String, Value> =
        serde_json::from_slice(&rs.stdout).expect("parse rust json");

    assert_eq!(py_json.len(), 35, "expected 35 declarative titles");
    let py_keys: Vec<&String> = py_json.keys().collect();
    let rs_keys: Vec<&String> = rs_json.keys().collect();
    assert_eq!(py_keys, rs_keys, "title ID sets differ");

    for (tid, py_val) in &py_json {
        let rs_val = &rs_json[tid];
        assert_eq!(rs_val, py_val, "mismatch for declarative game patch {tid}");
    }
}

#[test]
fn runtime_games_dir_overlay_loads_custom_patches_toml() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let game_dir = tmp.path().join("0100999999999000");
    fs::create_dir_all(&game_dir).expect("mkdir");
    fs::write(
        game_dir.join("patches.toml"),
        r#"
title_id = "0100999999999000"

[[cuts]]
build_id = "00112233445566778899aabbccddeeff"
offset = 0x100
old = "1f2003d5"
new = "c0035fd6"
reason = "overlay cut test"
"#,
    )
    .expect("write patches.toml");

    let out = Command::new(polar_tool_bin())
        .args([
            "game-patches",
            "--dump",
            "--game",
            "0100999999999000",
            "--games-dir",
            tmp.path().to_str().expect("utf8 path"),
        ])
        .output()
        .expect("run polar-tool game-patches overlay");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: BTreeMap<String, Value> =
        serde_json::from_slice(&out.stdout).expect("parse overlay json");
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed["0100999999999000"]["cuts"][0]["new"], "c0035fd6");
}

#[test]
fn hal_basil_timing_page_scratch_emits_cleanly() {
    use polar_nso_rewrite::asm;
    use polar_nso_rewrite::engine::patches_stubs_sys::{
        emit_hal_basil_init, HalBasilInit, HAL_BASIL_SCRATCH_BYTES,
    };
    use polar_nso_rewrite::patch_nso::emit::{PatchEmitter, StubCtx};
    use polar_nso_rewrite::patch_nso::RewriteTarget;
    use std::collections::{BTreeMap, BTreeSet};

    let add_fn = 0x1000usize;
    let execute_fn = 0x1200usize;
    let runner_fn = 0x1400usize;
    let create_master_fn = 0x1600usize;
    let onsetup_fn = 0x1800usize;
    let onsetup_call_off = 0x20usize;
    let onsetup_call = create_master_fn + onsetup_call_off;

    let mut img = vec![0u8; 0x4000];
    let add_p = 0xd100_83ffu32; // sub sp, sp, #0x20
    let exec_p = 0xa9bd_57f6u32; // stp x22, x21, [sp, #-0x30]!
    let run_p = 0xd101_c3ffu32; // sub sp, sp, #0x70
    let bl_w = asm::bl(onsetup_call as i64, onsetup_fn as i64).expect("bl");
    img[add_fn..add_fn + 4].copy_from_slice(&add_p.to_le_bytes());
    img[execute_fn..execute_fn + 4].copy_from_slice(&exec_p.to_le_bytes());
    img[runner_fn..runner_fn + 4].copy_from_slice(&run_p.to_le_bytes());
    img[onsetup_call..onsetup_call + 4].copy_from_slice(&bl_w.to_le_bytes());
    let orig_text = img.clone();

    let mut emitter = PatchEmitter::new(
        RewriteTarget::Android,
        0x1_0000,
        0,
        0x8000,
        false,
        None,
        &orig_text,
        &[],
        &[],
    );
    let kinds = BTreeMap::new();
    let windows = Vec::new();
    let mut cuts = Vec::new();
    let scratch_slot = 0xc000 + 0x100;
    let mut ctx = StubCtx {
        emitter: &mut emitter,
        img: &mut img,
        orig_text: &orig_text,
        kinds: &kinds,
        windows: &windows,
        cuts: &mut cuts,
        state_off: 0xc000,
        scratch: scratch_slot,
        render_scale: 0,
        step_max: 0,
        base: add_fn,
        capabilities: BTreeSet::new(),
        build_id: "00".repeat(16),
        oot_patches: 0,
        fps_ready: false,
    };
    let info = HalBasilInit {
        add_fn,
        execute_fn,
        runner_fn,
        create_master_fn,
        onsetup_fn,
        args_offset: 0x80,
        add_prologue: add_p,
        execute_prologue: exec_p,
        runner_prologue: run_p,
        onsetup_call_off,
    };
    assert_eq!(HAL_BASIL_SCRATCH_BYTES, 128);
    emit_hal_basil_init(&mut ctx, &info).expect("emit hal basil");
    assert_eq!(cuts.len(), 4);
    assert!(emitter.patch_front.len() > 256);
    // Verify the 4 patched sites branch into the patch area.
    for site in [add_fn, execute_fn, runner_fn, onsetup_call] {
        let w = u32::from_le_bytes([img[site], img[site + 1], img[site + 2], img[site + 3]]);
        assert!(
            (w & 0x7c00_0000) == 0x1400_0000,
            "site {site:#x} not branched: {w:#x}"
        );
    }
}
