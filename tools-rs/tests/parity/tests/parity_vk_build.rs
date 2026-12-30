//! Rust vs Python parity tests for `polar-vk-build` (Phase 3 WU-3.2):
//! - `dmsh_chain` / `vk_android_build` (`--version`, `--digest`, `--abi`)
//! - `xlate_tree` (`sha`, `embedded`, `--check-lib`)
//! - `vk_android_delta` (`abi_digest`, `library_hashes`, `entry_hash`, `stamp_only`,
//!   `restamped_header`, `format_manifest`, `parse_manifest`, committed `vk_delta.tsv` manifests)
//! - `<results>/<key>.r` cross-format read/write parity (`Rust <-> Python`) + cut detection
//! - End-to-end `polar-tool vk-build` vs `vk_android_win.py` / `vk_android_build.py` producing
//!   0-byte-diff `dmsh_vk.lib`, `index.json`, `_vk_build.json`, `vk_delta.tsv`, `inputs.tsv`,
//!   plus resume, delta reuse (`DMSH_VK_DELTA_FROM`), `--publish-delta`, `--check`, and
//!   live `DMSH_VK_WORKERS_FILE`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use polar_core::{EnvOverlay, LogSink};
use polar_vk_build::{
    abi::{DmshAbi, VkAbi},
    chain,
    delta::{self, sha256_file},
    results, xlate_tree,
};
use tempfile::TempDir;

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

fn py_stdout(script_rel: &str, args: &[&str], env_pairs: &[(&str, &str)]) -> (i32, String, String) {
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

fn rust_cli(args: &[&str], env_pairs: &[(&str, &str)]) -> (i32, String, String) {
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

#[test]
fn chain_version_digest_abi_and_xlate_tree_match_python_exactly() {
    for (py_script, py_args, rs_args) in [
        ("dm/gfx/tools/dmsh_chain.py", vec![], vec!["dmsh-chain"]),
        (
            "dm/gfx/tools/vk_android_build.py",
            vec!["--version"],
            vec!["vk-build", "--version"],
        ),
        (
            "dm/gfx/tools/vk_android_build.py",
            vec!["--digest"],
            vec!["vk-build", "--digest"],
        ),
        (
            "dm/gfx/tools/vk_android_build.py",
            vec!["--abi"],
            vec!["vk-build", "--abi"],
        ),
        ("dm/gfx/tools/xlate_tree.py", vec![], vec!["xlate-tree"]),
    ] {
        let (pc, po, pe) = py_stdout(py_script, &py_args, &[]);
        let (rc, ro, re) = rust_cli(&rs_args, &[]);
        assert_eq!(pc, 0, "python {py_script} {py_args:?} failed: {pe}");
        assert_eq!(rc, 0, "rust {rs_args:?} failed: {re}");
        assert_eq!(
            ro.trim(),
            po.trim(),
            "mismatch for {py_script} {py_args:?} vs {rs_args:?}"
        );
    }

    // Also verify --inputs on Octopath Traveler 0 profile
    let (pc, po, pe) = py_stdout(
        "dm/gfx/tools/dmsh_chain.py",
        &["--inputs"],
        &[("DM_GAME", "01005270232F2000")],
    );
    let (rc, ro, re) = rust_cli(
        &["dmsh-chain", "--inputs"],
        &[("DM_GAME", "01005270232F2000")],
    );
    assert_eq!(pc, 0, "py inputs failed: {pe}");
    assert_eq!(rc, 0, "rs inputs failed: {re}");
    assert_eq!(ro.trim(), po.trim());
}

#[test]
fn xlate_tree_check_lib_matches_python() {
    let repo = repo_root();
    let tools = repo.join("dm/gfx/tools");
    let prog = fs::read(tools.join("dmsh_xlate/Program.cs")).expect("Program.cs");
    let csproj = fs::read(tools.join("dmsh_xlate/dmsh_xlate.csproj")).expect("csproj");
    let tree_sha = xlate_tree::sha(&repo).expect("tree sha");

    let tmp = TempDir::new().expect("tempdir");
    let make_so = |name: &str, tree: Option<&str>, prog_bytes: &[u8]| -> PathBuf {
        let mut data = Vec::new();
        data.extend_from_slice(b"\x7fELF");
        data.resize(68, 0);
        data.extend_from_slice(b"neutral, PublicKeyToken=b77a5c561934e089\x0b\x08");
        data.extend_from_slice(&[0u8; 32]);
        data.extend_from_slice(prog_bytes);
        data.extend_from_slice(&csproj);
        if let Some(t) = tree {
            data.extend_from_slice(t.as_bytes());
            data.push(b'\n');
        }
        data.extend_from_slice(b"\0\x02\x13");
        let p = tmp.path().join(name);
        fs::write(&p, data).expect("write");
        p
    };

    let good = make_so("good.so", Some(&tree_sha), &prog);
    let stale = make_so("stale.so", Some("0295868e4589b4fa"), &prog);
    let no_tree = make_so("notree.so", None, &prog);
    let mut bad_prog = prog.clone();
    bad_prog[0] ^= 0xff;
    let bad_src = make_so("badsrc.so", Some(&tree_sha), &bad_prog);

    for (p, expect_ok) in [
        (&good, true),
        (&stale, false),
        (&no_tree, false),
        (&bad_src, false),
    ] {
        let ps = p.to_str().expect("utf8");
        let (pc, po, _) = py_stdout("dm/gfx/tools/xlate_tree.py", &["--check-lib", ps], &[]);
        let (rc, ro, _) = rust_cli(&["xlate-tree", "--check-lib", ps], &[]);
        assert_eq!(pc == 0, expect_ok, "python unexpected for {ps}");
        assert_eq!(rc, pc, "exit mismatch for {ps}");
        if expect_ok {
            assert_eq!(ro.trim(), po.trim());
        } else {
            assert!(ro.contains("[RED] stale translator library:"));
        }
    }
}

#[test]
fn delta_manifest_and_library_hashes_match_python_and_committed_profiles() {
    let repo = repo_root();
    let vk = VkAbi::load(repo.join("dm/gfx/nvn/dmsh_abi_vk.h")).expect("vk abi");

    // 1. Validate every committed dm/games/*/vk_delta.tsv passes Rust manifest_problems == []
    let mut checked = 0usize;
    for ent in fs::read_dir(repo.join("dm/games")).expect("dm/games") {
        let p = ent.expect("ent").path().join("vk_delta.tsv");
        if p.is_file() {
            let text = fs::read_to_string(&p).expect("read manifest");
            assert_eq!(
                delta::manifest_problems(&text),
                Vec::<String>::new(),
                "manifest_problems failed on {}",
                p.display()
            );
            let parsed = delta::parse_manifest(&text).expect("parse manifest");
            assert_eq!(
                parsed.game,
                p.parent()
                    .and_then(|d| d.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
            );
            checked += 1;
        }
    }
    assert!(checked > 0, "expected at least one committed vk_delta.tsv");

    // 2. Build two synthetic libraries via Python vk_android_delta, verify Rust library_hashes,
    // stamp_only, restamped_header, and format_manifest match Python byte-for-byte.
    let tmp = TempDir::new().expect("tempdir");
    let py_code = r#"
import json, os, struct, sys
from pathlib import Path
sys.path.insert(0, os.path.join(sys.argv[1], 'dm/gfx/tools'))
import vk_android_delta as delta
try: from compression import zstd
except ImportError: from backports import zstd

out = Path(sys.argv[2])
VK = delta.VK
GAME = '040074A01BF12000'
def spirv(n, seed):
    return struct.pack('<5I', 0x07230203, 0x00010300, 0, 8, 0) + bytes((seed * 7 + i) & 0xff for i in range(4 * n - 20))
def write_lib(path, version, abi, shaders, codec=1):
    entries, binds, mods, blob = bytearray(), bytearray(), bytearray(), bytearray()
    nb = nm = 0
    def put(b):
        nonlocal blob
        blob += b'\0' * (-len(blob) % 16); o = len(blob); blob += b; return o
    for key, ms, c1 in sorted(shaders):
        c1o = put(c1) if c1 else 0; m0, b0 = nm, nb
        for v, s in enumerate(ms):
            st = zstd.compress(s, level=1) if codec == 1 else s
            mods += delta.MOD.pack(put(st), len(s), len(st), v, codec, 0); nm += 1
        binds += struct.pack('<BBHBBHhHBBhHHI', 1, 6, 4 * 64, 0, 0, 1, 0, 0, 0, 0, -1, 0xFFFF, 0, 0); nb += 1
        entries += delta.ENTRY.pack(int(key, 16), 0, 4, len(ms), 0x40, m0, b0, 1, 0, 1, 1, 1, 1, 0, 0, c1o, len(c1), 0)
    eo = 128; bo = eo + len(entries); mo = bo + len(binds); blo = (mo + len(mods) + 15) // 16 * 16
    pad = lambda s: s.encode().ljust(16, b'\0')
    head = delta.HEAD.pack(VK['LIB_MAGIC'], VK['LIB_VERSION'], pad('a139922bad5c'), pad(version), pad(GAME), pad('5dd843bed8d1'), len(shaders), eo, nb, bo, nm, mo, blo, len(blob), 64, 64, abi.encode().ljust(12, b'\0'))
    data = head + entries + binds + mods + b'\0' * (blo - (mo + len(mods))) + blob
    path.write_bytes(data)

sh = [('00000000000000aa', [spirv(40, 1)], b'\x01' * 16), ('00000000000000bb', [spirv(60, 2), spirv(60, 3)], b'')]
write_lib(out / 'a.lib', '111111111111', '', sh, codec=1)
write_lib(out / 'b.lib', '222222222222', '0123456789ab', sh, codec=1)
_, ha = delta.library_hashes(str(out / 'a.lib'), zstd, 2)
man = delta.format_manifest('222222222222', GAME, '5dd843bed8d1', ha, [('111111111111', 0)], [('111111111111', delta.sha256_file(out / 'a.lib'), delta.sha256_file(out / 'b.lib'))])
(out / 'py_manifest.tsv').write_text(man)
(out / 'py_hashes.json').write_text(json.dumps(ha, sort_keys=True))
"#;
    let status = Command::new("python3")
        .arg("-c")
        .arg(py_code)
        .arg(&repo)
        .arg(tmp.path())
        .status()
        .expect("run py delta helper");
    assert!(status.success());

    let a_lib = tmp.path().join("a.lib");
    let b_lib = tmp.path().join("b.lib");
    let (la, ha) = delta::library_hashes(&a_lib, &vk, 2).expect("rust library_hashes a");
    let (lb, hb) = delta::library_hashes(&b_lib, &vk, 2).expect("rust library_hashes b");
    assert_eq!(la.version, "111111111111");
    assert_eq!(la.abi, "");
    assert_eq!(lb.version, "222222222222");
    assert_eq!(lb.abi, "0123456789ab");
    assert_eq!(ha, hb);

    let py_hashes: BTreeMap<String, String> =
        serde_json::from_str(&fs::read_to_string(tmp.path().join("py_hashes.json")).expect("json"))
            .expect("parse");
    assert_eq!(ha, py_hashes);

    assert!(delta::stamp_only(&a_lib, &b_lib).expect("stamp_only"));
    let a_head = &fs::read(&a_lib).expect("read a")[..128];
    let b_head = &fs::read(&b_lib).expect("read b")[..128];
    assert_eq!(
        delta::restamped_header(a_head, "222222222222", "0123456789ab"),
        b_head
    );

    let rs_man = delta::format_manifest(
        "222222222222",
        "040074A01BF12000",
        "5dd843bed8d1",
        &ha,
        &[("111111111111".to_owned(), 0)],
        &[(
            "111111111111".to_owned(),
            delta::sha256_file(&a_lib).expect("sha a"),
            delta::sha256_file(&b_lib).expect("sha b"),
        )],
    )
    .expect("format_manifest");
    let py_man = fs::read_to_string(tmp.path().join("py_manifest.tsv")).expect("py_man");
    assert_eq!(rs_man, py_man, "vk_delta.tsv manifest must be 0-byte-diff");
}

#[test]
fn results_files_are_cross_compatible_between_rust_and_python() {
    let repo = repo_root();
    let vk = VkAbi::load(repo.join("dm/gfx/nvn/dmsh_abi_vk.h")).expect("vk abi");
    let tmp = TempDir::new().expect("tempdir");

    // Rust writes a result file (with precomputed entry_hash); Python reads and verifies it identically.
    let key = "00000000000000aa";
    let spv0 = [0x03u8, 0x02, 0x23, 0x07].repeat(10);
    results::write_result_with_hash(
        tmp.path(),
        "vk0",
        "in0",
        false,
        "val0",
        key,
        "ps",
        "ok",
        "",
        Some("{\"stage\":\"ps\"}"),
        None,
        &[(0, spv0.len() as u32, &spv0, 0)],
        Some(&[1, 3]),
        Some("0123456789abcdef"),
        true,
    )
    .expect("rust write_result_with_hash");

    let py_check = r#"
import ast, json, os, struct, sys
from pathlib import Path
src = (Path(sys.argv[1]) / 'dm/gfx/tools/vk_android_build.py').read_text()
names = ('ResultCut', 'Stored', 'stored_bytes', 'result_path', 'result_file', 'result_head', 'write_result', 'read_result')
keep = [n for n in ast.parse(src).body if isinstance(n, (ast.FunctionDef, ast.ClassDef)) and n.name in names
        or isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id == 'RESULT_MAGIC' for t in n.targets)]
ns = {'os': os, 'sys': sys, 'json': json, 'struct': struct, 'RES': sys.argv[2], 'TOOLS': 'vk0', 'INPUTS': 'in0', 'RAW': False, 'VAL_ID': 'val0',
      'STAGE_OF': {'00000000000000aa': 'ps', '00000000000000bb': 'vs'}, 'VK': {'CODEC_ZSTD': 1}, 'zstd': None}
exec(compile(ast.Module(body=keep, type_ignores=[]), 'vk_android_build.py', 'exec'), ns)
h, cut = ns['result_file'](os.path.join(sys.argv[2], '00000000000000aa.r'))
assert not cut and h is not None and h['ps_inputs'] == [1, 3], (h, cut)
k, st, err, (refl, mods) = ns['read_result']('00000000000000aa')
assert (k, st, err, refl) == ('00000000000000aa', 'ok', '', {'stage': 'ps'})
assert ns['stored_bytes'](mods[0][2]) == b'\x03\x02\x23\x07' * 10
# Now Python writes a result file for Rust to read
ns['write_result']('00000000000000bb', 'ok', '', ({'stage': 'vs'}, [(0, 16, b'\x03\x02\x23\x07' * 4, 0, None)]), None, sync=True)
"#;
    let out = Command::new("python3")
        .arg("-c")
        .arg(py_check)
        .arg(&repo)
        .arg(tmp.path())
        .output()
        .expect("run py results check");
    assert!(
        out.status.success(),
        "python check failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let p_bb = results::result_path(tmp.path(), "00000000000000bb");
    let (h_bb, cut_bb) = results::result_file(&p_bb, "vk0", "in0", false, "val0");
    assert!(!cut_bb && h_bb.is_some());
    let r_bb = results::read_result(tmp.path(), "00000000000000bb", false, &vk).expect("read bb");
    assert_eq!(r_bb.st, "ok");
    assert_eq!(
        r_bb.modules[0].stored.read_bytes().expect("bytes"),
        [0x03u8, 0x02, 0x23, 0x07].repeat(4)
    );
}

/// Build a self-contained valid Vulkan 1.3 SPIR-V module for a given stage (`ps`, `vs`, `cs`)
/// with descriptors, outputs, and inputs so the full `vk_android_build` pipeline runs end-to-end.
fn build_valid_spv_words(stage: &str) -> Vec<u8> {
    use polar_spv as spv;
    let mut w: Vec<u32> = vec![spv::MAGIC, 0x0001_0300, 0, 40, 0];
    let mut emit = |op: u32, ops: &[u32]| {
        w.push(spv::op_word(1 + ops.len(), op));
        w.extend_from_slice(ops);
    };

    emit(spv::OP_CAPABILITY, &[1]); // Shader
    emit(spv::OP_MEMORY_MODEL, &[0, 1]); // Logical GLSL450

    let main_s = spv::lit_string("main");
    match stage {
        "ps" => {
            // Entry point Fragment %1 "main" %10 (in loc 2) %11 (out loc 0)
            let mut ep = vec![4, 1];
            ep.extend_from_slice(&main_s);
            ep.extend_from_slice(&[10, 11]);
            emit(spv::OP_ENTRY_POINT, &ep);
            emit(spv::OP_EXECUTION_MODE, &[1, 7]); // OriginUpperLeft
                                                   // Decorations: %10 Location 2, %11 Location 0, %20 Block + Offset 0, %22 Set 0 Binding 1
            emit(
                spv::OP_NAME,
                &[
                    22,
                    u32::from_le_bytes(*b"fp_c"),
                    u32::from_le_bytes(*b"3\0\0\0"),
                ],
            );
            emit(spv::OP_DECORATE, &[10, spv::DEC_LOCATION, 2]);
            emit(spv::OP_DECORATE, &[11, spv::DEC_LOCATION, 0]);
            emit(spv::OP_DECORATE, &[20, 2]); // Block
            emit(spv::OP_MEMBER_DECORATE, &[20, 0, 35, 0]); // Offset 0
            emit(spv::OP_DECORATE, &[22, spv::DEC_SET, 0]);
            emit(spv::OP_DECORATE, &[22, spv::DEC_BINDING, 1]);
            // Types
            emit(spv::OP_TYPE_VOID, &[2]);
            emit(spv::OP_TYPE_FUNCTION, &[3, 2]);
            emit(spv::OP_TYPE_FLOAT, &[4, 32]);
            emit(spv::OP_TYPE_VECTOR, &[5, 4, 4]); // vec4
            emit(spv::OP_TYPE_POINTER, &[6, spv::SC_INPUT, 5]);
            emit(spv::OP_TYPE_POINTER, &[7, spv::SC_OUTPUT, 5]);
            emit(spv::OP_VARIABLE, &[6, 10, spv::SC_INPUT]);
            emit(spv::OP_VARIABLE, &[7, 11, spv::SC_OUTPUT]);
            emit(spv::OP_TYPE_STRUCT, &[20, 5]);
            emit(spv::OP_TYPE_POINTER, &[21, spv::SC_UNIFORM, 20]);
            emit(spv::OP_VARIABLE, &[21, 22, spv::SC_UNIFORM]);
            // Function main
            emit(spv::OP_FUNCTION, &[2, 1, 0, 3]);
            emit(spv::OP_LABEL, &[12]);
            emit(spv::OP_LOAD, &[5, 13, 10]);
            emit(spv::OP_STORE, &[11, 13]);
            emit(spv::OP_RETURN, &[]);
            emit(spv::OP_FUNCTION_END, &[]);
        }
        "vs" => {
            // Entry point Vertex %1 "main" %10 (in loc 0) %11 (out BuiltIn Position)
            // Paired with ps reading loc 2 -> vs_pad will synthesize out loc 2!
            let mut ep = vec![0, 1];
            ep.extend_from_slice(&main_s);
            ep.extend_from_slice(&[10, 11]);
            emit(spv::OP_ENTRY_POINT, &ep);
            emit(spv::OP_DECORATE, &[10, spv::DEC_LOCATION, 0]);
            emit(spv::OP_DECORATE, &[11, spv::DEC_BUILTIN, 0]); // BuiltIn Position
            emit(spv::OP_TYPE_VOID, &[2]);
            emit(spv::OP_TYPE_FUNCTION, &[3, 2]);
            emit(spv::OP_TYPE_FLOAT, &[4, 32]);
            emit(spv::OP_TYPE_VECTOR, &[5, 4, 4]);
            emit(spv::OP_TYPE_POINTER, &[6, spv::SC_INPUT, 5]);
            emit(spv::OP_TYPE_POINTER, &[7, spv::SC_OUTPUT, 5]);
            emit(spv::OP_VARIABLE, &[6, 10, spv::SC_INPUT]);
            emit(spv::OP_VARIABLE, &[7, 11, spv::SC_OUTPUT]);
            emit(spv::OP_FUNCTION, &[2, 1, 0, 3]);
            emit(spv::OP_LABEL, &[12]);
            emit(spv::OP_LOAD, &[5, 13, 10]);
            emit(spv::OP_STORE, &[11, 13]);
            emit(spv::OP_RETURN, &[]);
            emit(spv::OP_FUNCTION_END, &[]);
        }
        _ => {
            // Compute shader
            let mut ep = vec![5, 1];
            ep.extend_from_slice(&main_s);
            emit(spv::OP_ENTRY_POINT, &ep);
            emit(spv::OP_EXECUTION_MODE, &[1, 17, 1, 1, 1]); // LocalSize 1,1,1
            emit(spv::OP_TYPE_VOID, &[2]);
            emit(spv::OP_TYPE_FUNCTION, &[3, 2]);
            emit(spv::OP_FUNCTION, &[2, 1, 0, 3]);
            emit(spv::OP_LABEL, &[12]);
            emit(spv::OP_RETURN, &[]);
            emit(spv::OP_FUNCTION_END, &[]);
        }
    }
    let mut bytes = Vec::with_capacity(w.len() * 4);
    for word in w {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes
}

fn make_nvn2_pkg_record(tag: &[u8]) -> (Vec<u8>, String) {
    let mut code = vec![0u8; 0x80];
    code[0..4].copy_from_slice(&[0x78, 0x56, 0x34, 0x12]);
    let n = tag.len().min(0x20);
    code[0x40..0x40 + n].copy_from_slice(&tag[..n]);
    let mut ctl = vec![0u8; 0xc0];
    ctl[0..4].copy_from_slice(&[0x34, 0x12, 0x76, 0x98]);
    ctl[4..8].copy_from_slice(&[0xc9, 0, 0, 0]);
    ctl[0x38..0x3c].copy_from_slice(&(0x60u32).to_le_bytes());
    ctl[0x40..0x44].copy_from_slice(&(0x60u32).to_le_bytes());
    ctl[0x44..0x48].copy_from_slice(&(0x80u32).to_le_bytes());
    ctl[0x50..0x50 + n].copy_from_slice(&tag[..n]);
    let mut rec = vec![0u8; 0x38 + code.len() + ctl.len()];
    rec[0..8].copy_from_slice(b"BTCDBTCD");
    rec[0x28..0x2c].copy_from_slice(&(ctl.len() as u32).to_le_bytes());
    rec[0x2c..0x30].copy_from_slice(&(code.len() as u32).to_le_bytes());
    rec[0x38..0x38 + code.len()].copy_from_slice(&code);
    rec[0x38 + code.len()..].copy_from_slice(&ctl);
    let key =
        polar_vk_build::borrowed::record_key(&rec, polar_shader_split::key::KeySkip::default())
            .expect("record key");
    (rec, key)
}

#[test]
fn end_to_end_vk_build_0_byte_diff_vs_python_with_resume_delta_check_and_workers() {
    let repo = repo_root();
    let tools = repo.join("dm/gfx/tools");
    let src_sha = chain::xlate_source_sha(&tools).expect("src sha");
    let vkv = chain::vk_version(&repo.join("dm/gfx"), &EnvOverlay::empty()).expect("vkv");

    // Check we have a SPIR-V validator available (either libSPIRV-Tools-shared.so or spirv-val)
    if polar_vk_build::ffi::SpirvValidator::resolve(&EnvOverlay::from_process()).is_err() {
        eprintln!("skipping end_to_end_vk_build parity test: no spirv-val / libSPIRV-Tools-shared");
        return;
    }

    let tmp = TempDir::new().expect("tempdir");
    let game_id = "0400999900001000";
    let games_dir = tmp.path().join("games");
    let prof_dir = games_dir.join(game_id);
    let pkg_dir = tmp.path().join("pkg");
    fs::create_dir_all(&prof_dir).expect("mkdir prof");
    fs::create_dir_all(&pkg_dir).expect("mkdir pkg");

    // Create 3 shaders: PS (reads loc 2), VS (paired with PS -> gets padded with loc 2 + gl_depth), CS
    let (ps_rec, ps_key) = make_nvn2_pkg_record(b"ps_test_0");
    let (vs_rec, vs_key) = make_nvn2_pkg_record(b"vs_test_0");
    let (cs_rec, cs_key) = make_nvn2_pkg_record(b"cs_test_0");
    fs::write(pkg_dir.join("ps_game.bin"), &ps_rec).expect("ps.bin");
    fs::write(pkg_dir.join("vs_game.bin"), &vs_rec).expect("vs.bin");
    fs::write(pkg_dir.join("cs_game.bin"), &cs_rec).expect("cs.bin");

    fs::write(
        prof_dir.join("game.tsv"),
        format!("title_id\t{game_id}\nname\tSynthetic Parity Game\nmodules\tmain\n"),
    )
    .expect("game.tsv");
    fs::write(
        prof_dir.join("shader_map.tsv"),
        format!(
            "# map\n\
             ps_game.bin\t0\tpixel\t{ps_key}\t-\n\
             vs_game.bin\t0\tvertex\t{vs_key}\t-\n\
             cs_game.bin\t0\tcompute\t{cs_key}\t-\n"
        ),
    )
    .expect("shader_map.tsv");
    fs::write(
        prof_dir.join("shader_pairs.tsv"),
        format!("{vs_key}\t{ps_key}\n"),
    )
    .expect("shader_pairs.tsv");
    fs::write(
        prof_dir.join("shader_facts.tsv"),
        format!("{cs_key}\t{{\"local\":[8,1,1],\"shared\":0}}\n"),
    )
    .expect("shader_facts.tsv");

    // Prepare mock translator + DOTNET_ROOT + symlinked locked dlls so both Python (vk_android_win.py)
    // and Rust (polar-tool vk-build) pass tool_lock verification without needing .NET 10 in CI.
    let xlate_dir = tmp.path().join("xlate");
    let dotnet_dir = tmp.path().join("dotnet_root");
    let fixtures_dir = tmp.path().join("spv_fixtures");
    fs::create_dir_all(&xlate_dir).expect("xlate_dir");
    fs::create_dir_all(&dotnet_dir).expect("dotnet_dir");
    fs::create_dir_all(&fixtures_dir).expect("fixtures_dir");
    for dll in [
        "dmsh_xlate.dll",
        "Ryujinx.Graphics.Shader.dll",
        "Ryujinx.Common.dll",
    ] {
        std::os::unix::fs::symlink(tools.join("dmsh_xlate_bin").join(dll), xlate_dir.join(dll))
            .expect("symlink dll");
    }
    fs::write(fixtures_dir.join("ps.spv"), build_valid_spv_words("ps")).expect("ps.spv");
    fs::write(fixtures_dir.join("vs.spv"), build_valid_spv_words("vs")).expect("vs.spv");
    fs::write(fixtures_dir.join("cs.spv"), build_valid_spv_words("cs")).expect("cs.spv");

    let fake_dotnet = dotnet_dir.join("dotnet");
    let fake_dotnet_body = format!(
        concat!(
            "#!/usr/bin/env python3\n",
            "import json, os, shutil, sys\n",
            "args = sys.argv[2:]\n",
            "if args == ['--source-sha']:\n",
            "    print('{src_sha}')\n",
            "    sys.exit(0)\n",
            "jp, out_dir = args[0], args[1]\n",
            "jobs = json.load(open(jp))\n",
            "fix = '{fix}'\n",
            "for j in jobs:\n",
            "    k, st = j['key'], j['stage']\n",
            "    shutil.copy(os.path.join(fix, st + '.spv'), os.path.join(out_dir, k + '.spv'))\n",
            "    json.dump({{'notes': [], 'sbufs': []}}, open(os.path.join(out_dir, k + '.res.json'), 'w'))\n",
        ),
        src_sha = src_sha,
        fix = fixtures_dir.display()
    );
    fs::write(&fake_dotnet, fake_dotnet_body).expect("write fake dotnet");
    fs::set_permissions(&fake_dotnet, fs::Permissions::from_mode(0o755)).expect("chmod");

    let xlate_bin = xlate_dir.join("dmsh_xlate");
    let py_cache = tmp.path().join("py_cache");
    let rs_cache = tmp.path().join("rs_cache");
    let workers_file = tmp.path().join("workers.txt");
    fs::write(&workers_file, "2\n").expect("workers.txt");

    let games_dir_s = games_dir.to_string_lossy().into_owned();
    let xlate_s = xlate_bin.to_string_lossy().into_owned();
    let dotnet_s = dotnet_dir.to_string_lossy().into_owned();
    let pkg_s = pkg_dir.to_string_lossy().into_owned();
    let py_cache_s = py_cache.to_string_lossy().into_owned();
    let rs_cache_s = rs_cache.to_string_lossy().into_owned();
    let wf_s = workers_file.to_string_lossy().into_owned();

    let common_env = [
        ("DM_GAMES_DIR", games_dir_s.as_str()),
        ("DM_GAME", game_id),
        ("XLATE", xlate_s.as_str()),
        ("DOTNET_ROOT", dotnet_s.as_str()),
        ("DMSH_VK_XLATE_BACKEND", "csharp"),
        ("DMSH_VK_ZSTD_LEVEL", "1"),
        ("DMSH_VK_BATCH", "2"),
        ("J", "2"),
        ("DMSH_VK_PROCS", "1"),
        ("DMSH_VK_WORKERS_FILE", wf_s.as_str()),
    ];

    // 1. Run Python vk_android_win.py (handles Linux dotnet launch)
    let (pc, po, pe) = py_stdout(
        "dm/gfx/tools/vk_android_win.py",
        &["--target", "vulkan", &pkg_s, &py_cache_s],
        &common_env,
    );
    assert_eq!(
        pc, 0,
        "python vk_android_build failed:\nSTDOUT:\n{po}\nSTDERR:\n{pe}"
    );

    // 2. Run Rust polar-tool vk-build
    let (rc, ro, re) = rust_cli(
        &["vk-build", "--target", "vulkan", &pkg_s, &rs_cache_s],
        &common_env,
    );
    assert_eq!(rc, 0, "rust vk-build failed:\nSTDOUT:\n{ro}\nSTDERR:\n{re}");

    // 3. Assert 0-byte-diff on every output artifact!
    let py_v = py_cache.join(format!("v-{vkv}"));
    let rs_v = rs_cache.join(format!("v-{vkv}"));
    for fname in [
        "dmsh_vk.lib",
        "index.json",
        "_vk_build.json",
        "vk_delta.tsv",
        "inputs.tsv",
    ] {
        let pf = py_v.join(fname);
        let rf = rs_v.join(fname);
        let ph = sha256_file(&pf).expect("py sha");
        let rh = sha256_file(&rf).expect("rs sha");
        if ph != rh {
            let pd = fs::read_to_string(&pf)
                .unwrap_or_else(|_| format!("<binary {} B>", fs::metadata(&pf).unwrap().len()));
            let rd = fs::read_to_string(&rf)
                .unwrap_or_else(|_| format!("<binary {} B>", fs::metadata(&rf).unwrap().len()));
            panic!("0-byte-diff mismatch on {fname}!\nPython ({ph}):\n{pd}\nRust ({rh}):\n{rd}");
        }
    }

    // 4. Verify --check passes on Rust library
    let rs_lib_s = rs_v.join("dmsh_vk.lib").to_string_lossy().into_owned();
    let (cc, co, ce) = rust_cli(&["vk-build", "--check", &rs_lib_s], &common_env);
    assert_eq!(cc, 0, "vk-build --check failed:\n{co}\n{ce}");
    assert!(co.contains("every module decompresses and passes spirv-val --target-env vulkan1.3"));

    // 5. Verify resume (second run hits result cache -> 0 shaders translated, still 0-byte-diff)
    let (rc2, ro2, re2) = rust_cli(
        &["vk-build", "--target", "vulkan", &pkg_s, &rs_cache_s],
        &common_env,
    );
    assert_eq!(rc2, 0, "rust resume failed:\n{ro2}\n{re2}");
    assert!(
        ro2.contains("translating 0 shaders of 3"),
        "expected full cache hit on resume, got:\n{ro2}"
    );
    assert_eq!(
        sha256_file(&py_v.join("dmsh_vk.lib")).expect("py"),
        sha256_file(&rs_v.join("dmsh_vk.lib")).expect("rs")
    );

    // 6. Verify --publish-delta + delta reuse from an older library
    let rs_v_s = rs_v.to_string_lossy().into_owned();
    let (pdc, pdo, pde) = rust_cli(&["vk-build", "--publish-delta", &rs_v_s], &common_env);
    assert_eq!(pdc, 0, "--publish-delta failed:\n{pdo}\n{pde}");
    assert!(prof_dir.join("vk_delta.tsv").is_file());

    // Create an older library copy with a different version stamp in a delta_from folder
    let older_root = tmp.path().join("older_libs");
    let older_dir = older_root.join("v-111111111111");
    fs::create_dir_all(&older_dir).expect("mkdir older");
    let mut old_lib_bytes = fs::read(rs_v.join("dmsh_vk.lib")).expect("read lib");
    let restamped = delta::restamped_header(&old_lib_bytes[..128], "111111111111", "000000000000");
    old_lib_bytes[..128].copy_from_slice(&restamped);
    fs::write(older_dir.join("dmsh_vk.lib"), &old_lib_bytes).expect("write old lib");

    // Run a fresh Rust build pointing DMSH_VK_DELTA_FROM at older_root -> keeps all 3 shaders!
    let delta_cache = tmp.path().join("delta_cache");
    let delta_cache_s = delta_cache.to_string_lossy().into_owned();
    let older_s = older_root.to_string_lossy().into_owned();
    let mut delta_env = common_env.to_vec();
    delta_env.push(("DMSH_VK_DELTA_FROM", older_s.as_str()));
    let (dc, do_, de) = rust_cli(
        &["vk-build", "--target", "vulkan", &pkg_s, &delta_cache_s],
        &delta_env,
    );
    assert_eq!(dc, 0, "delta build failed:\n{do_}\n{de}");
    assert!(
        do_.contains("delta: 3 of 3 shaders kept"),
        "expected all 3 shaders kept by delta, got:\n{do_}"
    );
    assert!(
        do_.contains("delta check: 3 of 3 shaders as the manifest has them"),
        "expected clean delta check, got:\n{do_}"
    );
    assert_eq!(
        sha256_file(&py_v.join("dmsh_vk.lib")).expect("py"),
        sha256_file(&delta_cache.join(format!("v-{vkv}/dmsh_vk.lib"))).expect("delta rs"),
        "delta-built dmsh_vk.lib must be 0-byte-diff vs full build"
    );

    // 7. Re-publish delta with older library passed -> records `from` and `stamp` rows!
    let older_dir_s = older_dir.to_string_lossy().into_owned();
    let (pdc2, pdo2, pde2) = rust_cli(
        &["vk-build", "--publish-delta", &rs_v_s, &older_dir_s],
        &common_env,
    );
    assert_eq!(pdc2, 0, "--publish-delta with old failed:\n{pdo2}\n{pde2}");
    let man_after =
        delta::parse_manifest(&fs::read_to_string(prof_dir.join("vk_delta.tsv")).expect("read"))
            .expect("parse");
    assert_eq!(man_after.from.get("111111111111"), Some(&0));
    assert!(man_after.stamp.contains_key("111111111111"));

    // Verify DmshAbi loads cleanly too
    let _abi = DmshAbi::load(repo.join("dm/gfx/nvn/dmsh_abi.h")).expect("abi");
    let _sink = LogSink::in_memory();
}
