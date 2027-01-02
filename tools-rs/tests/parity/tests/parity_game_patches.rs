//! Full 55/55 parity tests for `polar-nso-rewrite::game_patches` (Phase 5 — WU-5C.2).
//!
//! Verifies:
//! 1. All 45 TOML files (38 pure declarative + 7 hybrid declarative halves) match
//!    `dm/games/<id>/patches.py` 0-diff (CUTS, OBS, CAPABILITIES, VARIANT_CUTS, MATCH_CUTS).
//! 2. Exact 55/55 title coverage across declarative TOMLs + procedural Rust hooks.
//! 3. `docs.rs` summary parity against every `dm/games/*/patches.py` file.
//! 4. Runtime `DM_GAMES_DIR/<title_id>/patches.toml` overlay support.
//! 5. Build-ID gating no-op behavior and procedural emitter execution on synthetic buffers.
//! 6. HAL Basil `TIMING_PAGE` 128 B scratch slot emission.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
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

const PY_DUMP_ALL_SCRIPT: &str = r#"
import glob, importlib.util, json, sys
sys.path.insert(0, "dm/tools")
sys.path.insert(0, "dm/gfx/tools")

def check_name(fn):
    if fn is None:
        return None
    if fn.__name__ == "check_lets_go_period_table":
        return "lets_go_period_table"
    raise ValueError(f"Unknown check callable: {fn!r}")

decl_out = {}
summary_out = {}
for path in sorted(glob.glob("dm/games/*/patches.py")):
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
    if cuts or obs or caps or vcuts or mcuts:
        decl_out[tid] = {
            "title_id": tid,
            "cuts": cuts,
            "obs": obs,
            "capabilities": caps,
            "variant_cuts": vcuts,
            "match_cuts": mcuts,
        }
    fs = getattr(mod, "FRAME_STEP", {})
    st = getattr(mod, "STUBS", {})
    mfs = sum(len(v) for v in getattr(mod, "MATCH_FRAME_STEP", {}).values())
    mst = sum(len(v) for v in getattr(mod, "MATCH_STUBS", {}).values())
    bids = sorted(
        {c["build_id"] for c in cuts}
        | {o["build_id"] for o in obs}
        | {c["build_id"] for c in caps}
        | {v["build_id"] for v in vcuts}
        | set(fs.keys())
        | set(st.keys())
    )
    summary_out[tid] = {
        "title_id": tid,
        "cuts": len(cuts),
        "obs": len(obs),
        "capabilities": len(caps),
        "variant_cuts": len(vcuts),
        "match_cuts": len(mcuts),
        "frame_steps": len(fs),
        "stubs": len(st),
        "match_frame_steps": mfs,
        "match_stubs": mst,
        "build_ids": bids,
        "has_procedural": bool(fs or st or mfs or mst),
    }

print(json.dumps({"declarative": decl_out, "summaries": summary_out}, sort_keys=True))
"#;

#[test]
fn parity_all_55_game_patches_and_docs_summaries_match_python() {
    let root = repo_root();
    let py = Command::new("python3")
        .arg("-c")
        .arg(PY_DUMP_ALL_SCRIPT)
        .current_dir(&root)
        .output()
        .expect("run python3 parity dump");
    assert!(
        py.status.success(),
        "python dump failed: {}",
        String::from_utf8_lossy(&py.stderr)
    );
    let py_all: Value = serde_json::from_slice(&py.stdout).expect("parse python json");
    let py_decl: BTreeMap<String, Value> =
        serde_json::from_value(py_all["declarative"].clone()).expect("decl map");
    let py_sum: BTreeMap<String, Value> =
        serde_json::from_value(py_all["summaries"].clone()).expect("sum map");
    assert_eq!(py_sum.len(), 59, "expected 59 Python patches.py files");

    // 1. Declarative tables (45 TOML files covering 38 declarative + 7 hybrid titles).
    let rs_decl_out = Command::new(polar_tool_bin())
        .args(["game-patches", "--dump"])
        .current_dir(&root)
        .output()
        .expect("run polar-tool game-patches --dump");
    assert!(
        rs_decl_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&rs_decl_out.stderr)
    );
    let rs_decl: BTreeMap<String, Value> =
        serde_json::from_slice(&rs_decl_out.stdout).expect("parse rust decl json");
    assert_eq!(
        rs_decl.len(),
        py_decl.len(),
        "declarative TOML count mismatch"
    );
    for (tid, py_val) in &py_decl {
        let rs_val = rs_decl.get(tid).expect("missing title in rust dump");
        assert_eq!(rs_val, py_val, "declarative mismatch for {tid}");
    }

    // 2. Full 55/55 docs-json summaries (declarative + procedural + build IDs).
    let rs_docs_out = Command::new(polar_tool_bin())
        .args(["game-patches", "--docs-json"])
        .current_dir(&root)
        .output()
        .expect("run polar-tool game-patches --docs-json");
    assert!(
        rs_docs_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&rs_docs_out.stderr)
    );
    let rs_rows: Vec<Value> =
        serde_json::from_slice(&rs_docs_out.stdout).expect("parse rust docs json");
    assert_eq!(rs_rows.len(), 59, "expected 59/59 docs summaries");
    let mut rs_sum: BTreeMap<String, Value> = BTreeMap::new();
    for row in rs_rows {
        let tid = row["title_id"].as_str().expect("title_id").to_owned();
        rs_sum.insert(tid, row);
    }
    assert_eq!(
        rs_sum.keys().collect::<Vec<_>>(),
        py_sum.keys().collect::<Vec<_>>(),
        "59/59 title ID set mismatch"
    );
    for (tid, py_val) in &py_sum {
        assert_eq!(&rs_sum[tid], py_val, "docs summary mismatch for {tid}");
    }

    // 3. Markdown docs output includes all 55 title IDs.
    let rs_md_out = Command::new(polar_tool_bin())
        .args(["game-patches", "--docs"])
        .current_dir(&root)
        .output()
        .expect("run polar-tool game-patches --docs");
    assert!(rs_md_out.status.success());
    let md = String::from_utf8_lossy(&rs_md_out.stdout);
    for tid in py_sum.keys() {
        assert!(md.contains(tid), "docs markdown missing title {tid}");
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
fn procedural_hooks_gate_by_build_id_and_emit_valid_branches() {
    use polar_nso_rewrite::game_patches::procedural::{frame_step_for, stub_for};
    use polar_nso_rewrite::patch_nso::emit::{PatchEmitter, StubCtx};
    use polar_nso_rewrite::patch_nso::RewriteTarget;

    // Non-matching build ID must be a no-op.
    assert!(frame_step_for("00000000000000000000000000000000").is_none());
    assert!(stub_for("00000000000000000000000000000000").is_none());

    // Metroid Dread FRAME_STEP synthetic buffer check.
    let dread_bid = "646761f643afebb379edd5e6a5151af2";
    let fs_entry = frame_step_for(dread_bid).expect("Metroid Dread frame step");
    let mut img = vec![0u8; 0x120_0000];
    let site = 0x119_a320usize;
    img[site..site + 4].copy_from_slice(&0xd105_03ffu32.to_le_bytes());
    let orig_text = img.clone();
    let mut emitter = PatchEmitter::new(
        RewriteTarget::Android,
        0x120_0000,
        0,
        0x11f_8000,
        false,
        None,
        &orig_text,
        &[],
        &[],
    );
    let kinds = BTreeMap::new();
    let windows = Vec::new();
    let mut cuts = Vec::new();
    let mut ctx = StubCtx {
        emitter: &mut emitter,
        img: &mut img,
        orig_text: &orig_text,
        kinds: &kinds,
        windows: &windows,
        cuts: &mut cuts,
        state_off: 0x11f_c000,
        scratch: 0,
        render_scale: 0,
        step_max: 0,
        base: 0,
        others: BTreeMap::new(),
        capabilities: BTreeSet::new(),
        build_id: format!("{dread_bid}00000000000000000000000000000000"),
        oot_patches: 0,
        la_patches: 0,
        eow_patches: 0,
        tr1_patches: 0,
        tr2_patches: 0,
        totk_patches: 0,
        fps_ready: false,
    };
    (fs_entry.emit)(&mut ctx).expect("emit Metroid Dread stub");
    assert_eq!(cuts.len(), 1);
    let w = u32::from_le_bytes([img[site], img[site + 1], img[site + 2], img[site + 3]]);
    assert_eq!(w & 0xfc00_0000, 0x1400_0000, "site must branch to stub");
    assert_eq!(emitter.patch_front.len(), 9 * 4);
}

#[test]
fn hal_basil_timing_page_scratch_emits_cleanly() {
    use polar_nso_rewrite::asm;
    use polar_nso_rewrite::engine::patches_stubs_sys::{
        emit_hal_basil_init, HalBasilInit, HAL_BASIL_SCRATCH_BYTES,
    };
    use polar_nso_rewrite::patch_nso::emit::{PatchEmitter, StubCtx};
    use polar_nso_rewrite::patch_nso::RewriteTarget;

    let add_fn = 0x1000usize;
    let execute_fn = 0x1200usize;
    let runner_fn = 0x1400usize;
    let create_master_fn = 0x1600usize;
    let onsetup_fn = 0x1800usize;
    let onsetup_call_off = 0x20usize;
    let onsetup_call = create_master_fn + onsetup_call_off;

    let mut img = vec![0u8; 0x4000];
    let add_p = 0xd100_83ffu32;
    let exec_p = 0xa9bd_57f6u32;
    let run_p = 0xd101_c3ffu32;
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
    let mut ctx = StubCtx {
        emitter: &mut emitter,
        img: &mut img,
        orig_text: &orig_text,
        kinds: &kinds,
        windows: &windows,
        cuts: &mut cuts,
        state_off: 0xc000,
        scratch: 0xc100,
        render_scale: 0,
        step_max: 0,
        base: add_fn,
        others: BTreeMap::new(),
        capabilities: BTreeSet::new(),
        build_id: "00".repeat(16),
        oot_patches: 0,
        la_patches: 0,
        eow_patches: 0,
        tr1_patches: 0,
        tr2_patches: 0,
        totk_patches: 0,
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
    for site in [add_fn, execute_fn, runner_fn, onsetup_call] {
        let w = u32::from_le_bytes([img[site], img[site + 1], img[site + 2], img[site + 3]]);
        assert!(
            (w & 0x7c00_0000) == 0x1400_0000,
            "site {site:#x} not branched: {w:#x}"
        );
    }
}

#[test]
fn skyrim_render_scale_frame_step_emits_cleanly() {
    use polar_nso_rewrite::game_patches::procedural;
    use polar_nso_rewrite::patch_nso::emit::{PatchEmitter, StubCtx};
    use polar_nso_rewrite::patch_nso::RewriteTarget;

    let bid = "0c0cac3fcf0f0beb9dcf79cb68e30739";
    let fs_entry = procedural::frame_step_for(bid).expect("Skyrim FRAME_STEP missing");
    assert_eq!(fs_entry.title_id, "01000A10041EA000");

    let site = 0xbe_1704usize;
    let mut img = vec![0u8; 0xc0_0000];
    img[site..site + 4].copy_from_slice(&0xb901_1009u32.to_le_bytes());
    let orig_text = img.clone();

    let mut emitter = PatchEmitter::new(
        RewriteTarget::Android,
        0xc0_0000,
        0,
        0x1_0000,
        false,
        None,
        &orig_text,
        &[],
        &[],
    );
    let kinds = BTreeMap::new();
    let windows = Vec::new();
    let mut cuts = Vec::new();
    let mut ctx = StubCtx {
        emitter: &mut emitter,
        img: &mut img,
        orig_text: &orig_text,
        kinds: &kinds,
        windows: &windows,
        cuts: &mut cuts,
        state_off: 0xbf_c000,
        scratch: 0,
        render_scale: 0,
        step_max: 0,
        base: 0,
        others: BTreeMap::new(),
        capabilities: BTreeSet::new(),
        build_id: format!("{bid}00000000000000000000000000000000"),
        oot_patches: 0,
        la_patches: 0,
        eow_patches: 0,
        tr1_patches: 0,
        tr2_patches: 0,
        totk_patches: 0,
        fps_ready: false,
    };
    (fs_entry.emit)(&mut ctx).expect("emit Skyrim render scale stub");
    assert_eq!(ctx.render_scale, 1);
    assert!(ctx.capabilities.contains("NO_FSTEP"));
    assert_eq!(cuts.len(), 1);
    let w = u32::from_le_bytes([img[site], img[site + 1], img[site + 2], img[site + 3]]);
    assert_eq!(w & 0xfc00_0000, 0x1400_0000, "site must branch to stub");
    assert_eq!(emitter.patch_front.len(), 40 * 4);
}

#[test]
fn skyrim_shadow_fade_zero_stub_emits_cleanly() {
    use polar_nso_rewrite::game_patches::procedural;
    use polar_nso_rewrite::patch_nso::emit::{PatchEmitter, StubCtx};
    use polar_nso_rewrite::patch_nso::RewriteTarget;

    let bid = "0c0cac3fcf0f0beb9dcf79cb68e30739";
    let stub_entry = procedural::stub_for(bid).expect("Skyrim STUBS entry missing");
    assert_eq!(stub_entry.title_id, "01000A10041EA000");

    let site = 0xda_bfd8usize;
    let mut img = vec![0u8; 0xdc_0000];
    img[site..site + 4].copy_from_slice(&0xf000_9f29u32.to_le_bytes());
    let orig_text = img.clone();

    let mut emitter = PatchEmitter::new(
        RewriteTarget::Android,
        0xdc_0000,
        0,
        0x1_0000,
        false,
        None,
        &orig_text,
        &[],
        &[],
    );
    let kinds = BTreeMap::new();
    let windows = Vec::new();
    let mut cuts = Vec::new();
    let mut ctx = StubCtx {
        emitter: &mut emitter,
        img: &mut img,
        orig_text: &orig_text,
        kinds: &kinds,
        windows: &windows,
        cuts: &mut cuts,
        state_off: 0xdb_c000,
        scratch: 0,
        render_scale: 0,
        step_max: 0,
        base: 0,
        others: BTreeMap::new(),
        capabilities: BTreeSet::new(),
        build_id: format!("{bid}00000000000000000000000000000000"),
        oot_patches: 0,
        la_patches: 0,
        eow_patches: 0,
        tr1_patches: 0,
        tr2_patches: 0,
        totk_patches: 0,
        fps_ready: false,
    };
    (stub_entry.emit)(&mut ctx).expect("emit Skyrim shadow fade zero stub");
    assert_eq!(cuts.len(), 1);
    let w = u32::from_le_bytes([img[site], img[site + 1], img[site + 2], img[site + 3]]);
    assert_eq!(w & 0xfc00_0000, 0x1400_0000, "site must branch to stub");
    assert_eq!(emitter.patch_front.len(), 21 * 4);
}

#[test]
fn eow_per_effect_frame_step_emits_cleanly() {
    use polar_nso_rewrite::game_patches::procedural;
    use polar_nso_rewrite::patch_nso::emit::{PatchEmitter, StubCtx};
    use polar_nso_rewrite::patch_nso::RewriteTarget;

    let bid = "9f221e1afa65ba5443e955158ab97da8";
    let fs_entry = procedural::frame_step_for(bid).expect("EoW FRAME_STEP missing");
    assert_eq!(fs_entry.title_id, "01008CF01BAAC000");

    let text_end = 0x283_6550usize;
    let mut img = vec![0u8; 0x350_0000usize];
    let sites = [
        (0x277_4870usize, 0xd101_83ffu32), // apply_resolution
        (0x27d_bac0usize, 0x7100_d51fu32), // PostProcessPass::render
        (0x27b_b310usize, 0xd103_c3ffu32), // PostProcessDepthOfField::render
        (0x27c_1b5cusize, 0x3960_62a8u32), // PostProcessSsao::render
        (0x27c_3abcusize, 0x3952_02a8u32), // PostProcessSsr::render
    ];
    for (site, word) in sites {
        img[site..site + 4].copy_from_slice(&word.to_le_bytes());
    }
    let orig_text = img[..text_end].to_vec();
    let mut emitter = PatchEmitter::new(
        RewriteTarget::Android,
        0x34e_0000,
        0,
        0x1_0000,
        false,
        None,
        &orig_text,
        &[],
        &[],
    );
    let kinds = BTreeMap::new();
    let windows = Vec::new();
    let mut cuts = Vec::new();
    let mut ctx = StubCtx {
        emitter: &mut emitter,
        img: &mut img,
        orig_text: &orig_text,
        kinds: &kinds,
        windows: &windows,
        cuts: &mut cuts,
        state_off: 0x34d_8000,
        scratch: 0,
        render_scale: 0,
        step_max: 0,
        base: 0,
        others: BTreeMap::new(),
        capabilities: BTreeSet::new(),
        build_id: format!("{bid}00000000000000000000000000000000"),
        oot_patches: 0,
        la_patches: 0,
        eow_patches: 0,
        tr1_patches: 0,
        tr2_patches: 0,
        totk_patches: 0,
        fps_ready: false,
    };
    (fs_entry.emit)(&mut ctx).expect("emit EoW render scale + per-effect stubs");
    assert_eq!(ctx.render_scale, 1);
    assert_eq!(ctx.eow_patches, 1);
    assert_eq!(cuts.len(), 5);
    for (site, _) in sites {
        let w = u32::from_le_bytes([img[site], img[site + 1], img[site + 2], img[site + 3]]);
        assert_eq!(
            w & 0xfc00_0000,
            0x1400_0000,
            "site {site:#x} must branch to stub"
        );
    }
    // 30 (render scale) + 15 (PostProcessPass) + 6 (DoF) + 6 (SSAO) + 6 (SSR) = 63 insns
    assert_eq!(emitter.patch_front.len(), 63 * 4);
}

#[test]
fn trails_2nd_chapter_render_scale_frame_step_emits_cleanly() {
    use polar_nso_rewrite::game_patches::procedural;
    use polar_nso_rewrite::patch_nso::emit::{PatchEmitter, StubCtx};
    use polar_nso_rewrite::patch_nso::RewriteTarget;

    let bid = "8e4e0e0b4d5d763c5c18efb5a6310fe4";
    let fs_entry = procedural::frame_step_for(bid).expect("Trails 2nd FRAME_STEP missing");
    assert_eq!(fs_entry.title_id, "01007A2027548000");

    let text_end = 0x73_0120usize;
    let mut img = vec![0u8; 0x8a_0000usize];
    let sites = [
        (0x9728usize, 0x2940_2109u32),    // res_site
        (0x94f0usize, 0x1e21_1800u32),    // drs_site
        (0x36_8460usize, 0x3710_01a8u32), // SSAO
        (0x36_8730usize, 0xb400_2068u32), // SSR
        (0x36_93d0usize, 0x5400_0201u32), // DoF
        (0x36_95f0usize, 0x3658_05c8u32), // Glow
        (0x36_96a8usize, 0x3678_03e8u32), // GodRay
        (0x36_972cusize, 0x3400_02c9u32), // MotionBlur
        (0x36_7840usize, 0x36a8_0148u32), // Fog
        (0x36_9b10usize, 0x36b8_0188u32), // SMAA
        (0x36_9b44usize, 0x3680_01c8u32), // FXAA
    ];
    for (site, word) in sites {
        img[site..site + 4].copy_from_slice(&word.to_le_bytes());
    }
    let orig_text = img[..text_end].to_vec();
    let mut emitter = PatchEmitter::new(
        RewriteTarget::Android,
        0x89_0000,
        0,
        0x1_0000,
        false,
        None,
        &orig_text,
        &[],
        &[],
    );
    let kinds = BTreeMap::new();
    let windows = Vec::new();
    let mut cuts = Vec::new();
    let mut ctx = StubCtx {
        emitter: &mut emitter,
        img: &mut img,
        orig_text: &orig_text,
        kinds: &kinds,
        windows: &windows,
        cuts: &mut cuts,
        state_off: 0x88_8000,
        scratch: 0,
        render_scale: 0,
        step_max: 0,
        base: 0,
        others: BTreeMap::new(),
        capabilities: BTreeSet::new(),
        build_id: format!("{bid}00000000000000000000000000000000"),
        oot_patches: 0,
        la_patches: 0,
        eow_patches: 0,
        tr1_patches: 0,
        tr2_patches: 0,
        totk_patches: 0,
        fps_ready: false,
    };
    (fs_entry.emit)(&mut ctx).expect("emit Trails 2nd render scale + per-effect stubs");
    assert_eq!(ctx.render_scale, 1);
    assert_eq!(ctx.tr2_patches, 1);
    assert!(ctx.capabilities.contains("NO_FSTEP"));
    assert_eq!(cuts.len(), 11);
    for (site, _) in sites {
        let w = u32::from_le_bytes([img[site], img[site + 1], img[site + 2], img[site + 3]]);
        assert_eq!(
            w & 0xfc00_0000,
            0x1400_0000,
            "site {site:#x} must branch to stub"
        );
    }
    // 23 (res_site) + 20 (drs_site) + 9 * 7 (postfx bit stubs) = 106 insns
    assert_eq!(emitter.patch_front.len(), 106 * 4);
}
