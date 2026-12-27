//! Byte-for-byte parity tests: `polar-spv` (`polar-tool spv-pass`) vs Python
//! `dm/gfx/tools/vk_android_spv.py` (+ `spirv-val --target-env vulkan1.3` when available).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use polar_spv::{
    lit_string, op_word, prepass_bytes, promote_locals, strip_unused_caps, SpvModule, SpvScratch,
    CAP_FLOAT64, CAP_GROUP_NON_UNIFORM, DEC_LOCATION, MAGIC, OP_BITCAST, OP_BRANCH,
    OP_BRANCH_CONDITIONAL, OP_CAPABILITY, OP_COMPOSITE_EXTRACT, OP_CONSTANT, OP_CONSTANT_TRUE,
    OP_DECORATE, OP_ENTRY_POINT, OP_EXECUTION_MODE, OP_EXT_INST, OP_EXT_INST_IMPORT, OP_FADD,
    OP_FUNCTION, OP_FUNCTION_END, OP_IADD, OP_IMAGE_QUERY_SIZE, OP_LABEL, OP_LOAD, OP_MEMORY_MODEL,
    OP_RETURN, OP_STORE, OP_TYPE_BOOL, OP_TYPE_FLOAT, OP_TYPE_FUNCTION, OP_TYPE_IMAGE, OP_TYPE_INT,
    OP_TYPE_POINTER, OP_TYPE_SAMPLED_IMAGE, OP_TYPE_VECTOR, OP_TYPE_VOID, OP_VARIABLE, SC_FUNCTION,
    SC_INPUT, SC_UNIFORM_CONSTANT, SPV_MAX_BOUND, SPV_MAX_FAST_BOUND,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("workspace inside Polar repo")
        .to_path_buf()
}

fn polar_tool_bin() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ws_root = manifest_dir.parent().unwrap().parent().unwrap();
    let bin = ws_root.join("target/debug/polar-tool");
    if bin.exists() {
        return bin;
    }
    let status = Command::new("cargo")
        .args([
            "build",
            "--manifest-path",
            ws_root.join("Cargo.toml").to_str().unwrap(),
            "--bin",
            "polar-tool",
        ])
        .env("CARGO_BUILD_JOBS", "2")
        .status()
        .expect("cargo build polar-tool");
    assert!(status.success(), "failed to build polar-tool");
    bin
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    format!("{:x}", h.finalize())
}

fn has_tool(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn spirv_validate(path: &Path) {
    if !has_tool("spirv-val") {
        return;
    }
    let out = Command::new("spirv-val")
        .args(["--target-env", "vulkan1.3", path.to_str().unwrap()])
        .output()
        .expect("run spirv-val");
    assert!(
        out.status.success(),
        "spirv-val failed on {}:\n{}{}",
        path.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn assemble_spv(dir: &Path, name: &str, env: &str, text: &str) -> PathBuf {
    let asm = dir.join(format!("{name}.spvasm"));
    let spv = dir.join(format!("{name}.spv"));
    fs::write(&asm, text).unwrap();
    let out = Command::new("spirv-as")
        .args([
            "--target-env",
            env,
            asm.to_str().unwrap(),
            "-o",
            spv.to_str().unwrap(),
        ])
        .output()
        .expect("run spirv-as");
    assert!(
        out.status.success(),
        "spirv-as failed for {name}:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    spv
}

fn compile_glsl_comp(dir: &Path, name: &str, env: &str, src: &str) -> PathBuf {
    let comp = dir.join(format!("{name}.comp"));
    let spv = dir.join(format!("{name}.spv"));
    fs::write(&comp, src).unwrap();
    let out = Command::new("glslangValidator")
        .args([
            "-V",
            "--target-env",
            env,
            comp.to_str().unwrap(),
            "-o",
            spv.to_str().unwrap(),
        ])
        .output()
        .expect("run glslangValidator");
    assert!(
        out.status.success(),
        "glslangValidator failed for {name}:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    spv
}

/// Run the exact same sequence of pass specs in both Python (`vk_android_spv.py`) and Rust
/// (`polar-tool spv-pass`), assert 100% byte-identical `.spv` output + identical metadata,
/// and optionally validate with `spirv-val --target-env vulkan1.3`.
fn assert_spv_parity(in_spv: &Path, ops: &[&str], validate: bool) -> (Vec<u8>, Value) {
    let td = TempDir::new().unwrap();
    let py_out = td.path().join("py.spv");
    let py_meta = td.path().join("py.json");
    let rs_out = td.path().join("rs.spv");
    let rs_meta = td.path().join("rs.json");

    let py_driver = r#"
import json, sys
from pathlib import Path

repo = Path(sys.argv[1])
in_path = Path(sys.argv[2])
out_path = Path(sys.argv[3])
meta_path = Path(sys.argv[4])
ops = sys.argv[5:]

sys.path.insert(0, str(repo / 'dm/gfx/tools'))
import vk_android_spv as spv

# Disable optional libdmsh_spv.so so reference is always pure canonical Python vk_android_spv.py
spv._C_PROMOTE_LOCALS = None
spv._C_INT_INPUTS = None
spv._C_PREPASS = None

raw = in_path.read_bytes()
meta = {}
results = []
op_idx = 0

if ops and ops[0] in ('prepass', 'prepass-no-promote'):
    do_prom = ops[0] == 'prepass'
    m = spv.Module(raw)
    dropped = spv.strip_unused_caps(m)
    n_prec = spv.precise_minmax(m)
    spv.safe_inversesqrt(m)
    spv.txq_extra_components(m)
    if do_prom:
        spv.promote_locals(m)
    meta['prepass'] = {'dropped_caps': dropped, 'n_precise': n_prec}
    results.append({'op': ops[0], 'dropped_caps': dropped, 'n_precise': n_prec})
    op_idx = 1
else:
    m = spv.Module(raw)

def parse_u32_list(s):
    if not s or not s.strip():
        return []
    return [int(p.strip()) for p in s.split(',')]

for op in ops[op_idx:]:
    if '=' in op:
        name, arg = op.split('=', 1)
    else:
        name, arg = op, None
    if name == 'strip-unused-caps':
        r = spv.strip_unused_caps(m)
    elif name == 'formatless-storage-caps':
        r = spv.formatless_storage_caps(m)
    elif name == 'precise-minmax':
        r = spv.precise_minmax(m)
    elif name == 'safe-inversesqrt':
        r = spv.safe_inversesqrt(m)
    elif name == 'txq-extra-components':
        r = spv.txq_extra_components(m)
    elif name == 'promote-locals':
        spv.promote_locals(m)
        r = True
    elif name == 'simplify-helpers':
        r = spv.simplify_helpers(m)
    elif name == 'scale-identity':
        r = spv.scale_identity(m)
    elif name == 'loop-pool-search':
        r = spv.loop_pool_search(m)
    elif name == 'lower-image-offsets':
        r = spv.lower_image_offsets(m)
    elif name == 'lower-sample-offsets':
        r = spv.lower_sample_offsets(m)
    elif name == 'buffer-textures-split':
        r = spv.buffer_textures_split(m)
    elif name == 'query-image-loads':
        r = spv.query_image_loads(m)
    elif name == 'nonuniform-arrays':
        r = spv.nonuniform_arrays(m)
    elif name == 'promote-pool-storage':
        r = spv.promote_pool_storage(m, parse_u32_list(arg or ''))
    elif name == 'set-binding':
        vid, s, b = [int(x) for x in arg.split(':')]
        m.set_binding(vid, s, b)
        r = True
    elif name == 'cache-raw-loads':
        r = spv.cache_raw_loads(m, set(parse_u32_list(arg or '')))
    elif name == 'init-outputs':
        r = spv.init_outputs(m, parse_u32_list(arg or ''))
    elif name == 'per-primitive-inputs':
        r = spv.per_primitive_inputs(m, set(parse_u32_list(arg or '')))
    elif name == 'gl-depth':
        r = spv.gl_depth(m, int(arg or '0'))
    elif name == 'alpha-test':
        r = spv.alpha_test(m, int(arg or '1'))
    elif name == 'tess-mode':
        prim, spac, cw, pt = arg.split(':')
        r = spv.tess_mode(m, prim, spac, cw in ('1', 'true'), pt in ('1', 'true'))
    elif name == 'retype-outputs':
        r = spv.retype_outputs(m, set(parse_u32_list(arg or '')))
    elif name == 'dual-source':
        r = spv.dual_source(m)
    elif name == 'private-viewport-mask':
        r = spv.private_viewport_mask(m)
    elif name == 'private-viewport-index':
        r = spv.private_viewport_index(m)
    elif name == 'shuffle-lds':
        r = spv.shuffle_lds(m, int(arg or '32768'))
    elif name == 'hmma-lds':
        keep = int(arg) if arg else None
        r = spv.hmma_lds(m, keep)
    elif name == 'tf-capture':
        r = spv.tf_capture(m, json.loads(arg or '[]'))
    elif name in ('integer-only-inputs', 'integer-only-inputs-bytes'):
        r = spv.integer_only_inputs(m)
    elif name == 'block-rows':
        rows, dyn = spv.block_rows(m, int(arg or '0'))
        r = {'offsets': rows, 'dynamic': dyn}
    elif name == 'reflect':
        caps = sorted(spv.CAPS.get(c, str(c)) for c in set(m.caps))
        exts = sorted(set(m.exts))
        res = m.resources()
        for e in res:
            if e['dim'] is not None and e['dim']['type'] is not None:
                e['dim']['type'] = list(e['dim']['type'])
        r = {
            'model': m.model,
            'caps': caps,
            'exts': exts,
            'subgroup_used': spv.subgroup_used(m),
            'workgroup_bytes': spv.workgroup_bytes(m),
            'int_outputs': sorted(spv.int_outputs(m)),
            'const_written_outputs': sorted(spv.const_written_outputs(m)),
            'resources': res,
        }
    else:
        raise ValueError(f'unknown op {name}')
    results.append({'op': name, 'result': r})

out_path.write_bytes(m.data())
meta['results'] = results
meta_path.write_text(json.dumps(meta, indent=2))
"#;

    let py_res = Command::new("python3")
        .arg("-c")
        .arg(py_driver)
        .arg(repo_root())
        .arg(in_spv)
        .arg(&py_out)
        .arg(&py_meta)
        .args(ops)
        .output()
        .expect("run python spv driver");
    assert!(
        py_res.status.success(),
        "python spv driver failed for ops {ops:?}:\n{}{}",
        String::from_utf8_lossy(&py_res.stdout),
        String::from_utf8_lossy(&py_res.stderr)
    );

    let rs_res = Command::new(polar_tool_bin())
        .arg("spv-pass")
        .arg(in_spv)
        .arg(&rs_out)
        .arg("--meta")
        .arg(&rs_meta)
        .args(ops)
        .output()
        .expect("run polar-tool spv-pass");
    assert!(
        rs_res.status.success(),
        "polar-tool spv-pass failed for ops {ops:?}:\n{}{}",
        String::from_utf8_lossy(&rs_res.stdout),
        String::from_utf8_lossy(&rs_res.stderr)
    );

    let py_bytes = fs::read(&py_out).unwrap();
    let rs_bytes = fs::read(&rs_out).unwrap();
    if py_bytes != rs_bytes {
        // Produce helpful word-level diff on mismatch.
        let py_w: Vec<u32> = py_bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| u32::from_le_bytes(c))
            .collect();
        let rs_w: Vec<u32> = rs_bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| u32::from_le_bytes(c))
            .collect();
        let first_diff = py_w
            .iter()
            .zip(rs_w.iter())
            .position(|(a, b)| a != b)
            .unwrap_or(py_w.len().min(rs_w.len()));
        panic!(
            "SPIR-V byte mismatch for ops {ops:?}!\n  py len={} sha256={}\n  rs len={} sha256={}\n  first word diff at word {first_diff}: py={:?} rs={:?}",
            py_bytes.len(),
            sha256_hex(&py_bytes),
            rs_bytes.len(),
            sha256_hex(&rs_bytes),
            py_w.get(first_diff..py_w.len().min(first_diff + 8)),
            rs_w.get(first_diff..rs_w.len().min(first_diff + 8)),
        );
    }

    let py_json: Value = serde_json::from_str(&fs::read_to_string(&py_meta).unwrap()).unwrap();
    let rs_json: Value = serde_json::from_str(&fs::read_to_string(&rs_meta).unwrap()).unwrap();

    // Compare result entries (for prepass, compare dropped_caps + n_precise, ignoring extra `needs` key).
    let py_results = py_json["results"].as_array().unwrap();
    let rs_results = rs_json["results"].as_array().unwrap();
    assert_eq!(py_results.len(), rs_results.len());
    for (p, r) in py_results.iter().zip(rs_results.iter()) {
        assert_eq!(p["op"], r["op"]);
        if p["op"] == "prepass" || p["op"] == "prepass-no-promote" {
            assert_eq!(
                p["dropped_caps"], r["dropped_caps"],
                "dropped_caps mismatch"
            );
            assert_eq!(p["n_precise"], r["n_precise"], "n_precise mismatch");
        } else {
            assert_eq!(
                p["result"], r["result"],
                "metadata mismatch for op {}",
                p["op"]
            );
        }
    }

    if validate {
        spirv_validate(&rs_out);
    }
    (rs_bytes, rs_json)
}

fn pack_spv(bound: u32, ins: &[Vec<u32>]) -> Vec<u8> {
    let mut words = vec![MAGIC, 0x0001_0300, 0, bound, 0];
    for x in ins {
        words.extend_from_slice(x);
    }
    let mut out = Vec::with_capacity(words.len() * 4);
    for w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

#[test]
fn parity_prepass_promote_and_integer_only_inputs_binary() {
    let td = TempDir::new().unwrap();

    // 1. Prepass: unused Float64 + GroupNonUniform, FMin -> NMin, InverseSqrt -> NMax(tiny)+RSQ, out-of-bounds TXQ extract.
    let glsl = lit_string("GLSL.std.450");
    let main_s = lit_string("main");
    let mut glsl_ins = vec![op_word(2 + glsl.len(), OP_EXT_INST_IMPORT), 20];
    glsl_ins.extend_from_slice(&glsl);
    let mut ep_ins = vec![op_word(3 + main_s.len(), OP_ENTRY_POINT), 4, 1];
    ep_ins.extend_from_slice(&main_s);

    let pre_raw = pack_spv(
        21,
        &[
            vec![op_word(2, OP_CAPABILITY), 1],
            vec![op_word(2, OP_CAPABILITY), CAP_FLOAT64],
            vec![op_word(2, OP_CAPABILITY), CAP_GROUP_NON_UNIFORM],
            glsl_ins,
            vec![op_word(3, OP_MEMORY_MODEL), 0, 1],
            ep_ins,
            vec![op_word(2, OP_TYPE_VOID), 2],
            vec![op_word(3, OP_TYPE_FUNCTION), 3, 2],
            vec![op_word(3, OP_TYPE_FLOAT), 4, 32],
            vec![op_word(4, OP_TYPE_INT), 5, 32, 1],
            vec![op_word(4, OP_TYPE_VECTOR), 6, 5, 2],
            vec![op_word(4, OP_CONSTANT), 4, 7, 0x3f80_0000],
            vec![op_word(5, OP_FUNCTION), 2, 1, 0, 3],
            vec![op_word(2, OP_LABEL), 10],
            vec![op_word(7, OP_EXT_INST), 4, 11, 20, 37, 7, 7],
            vec![op_word(6, OP_EXT_INST), 4, 12, 20, 32, 11],
            vec![op_word(4, OP_IMAGE_QUERY_SIZE), 6, 13, 14],
            vec![op_word(5, OP_COMPOSITE_EXTRACT), 5, 15, 13, 2],
            vec![op_word(1, OP_RETURN)],
            vec![op_word(1, OP_FUNCTION_END)],
        ],
    );
    let pre_path = td.path().join("pre.spv");
    fs::write(&pre_path, &pre_raw).unwrap();
    assert_spv_parity(&pre_path, &["prepass", "reflect"], false);

    // 2. promote_locals non-root dominator (exact test_dmsh_spv.py regression case).
    let mut ep_cs = vec![op_word(3 + main_s.len(), OP_ENTRY_POINT), 5, 1];
    ep_cs.extend_from_slice(&main_s);
    let prom_raw = pack_spv(
        26,
        &[
            vec![op_word(2, OP_CAPABILITY), 1],
            vec![op_word(3, OP_MEMORY_MODEL), 0, 1],
            ep_cs,
            vec![op_word(2, OP_TYPE_VOID), 2],
            vec![op_word(3, OP_TYPE_FUNCTION), 3, 2],
            vec![op_word(4, OP_TYPE_INT), 4, 32, 0],
            vec![op_word(2, OP_TYPE_BOOL), 5],
            vec![op_word(4, OP_TYPE_POINTER), 6, SC_FUNCTION, 4],
            vec![op_word(4, OP_CONSTANT), 4, 7, 42],
            vec![op_word(4, OP_CONSTANT), 4, 8, 1],
            vec![op_word(3, OP_CONSTANT_TRUE), 5, 9],
            vec![op_word(5, OP_FUNCTION), 2, 1, 0, 3],
            vec![op_word(2, OP_LABEL), 10],
            vec![op_word(4, OP_VARIABLE), 6, 11, SC_FUNCTION],
            vec![op_word(2, OP_BRANCH), 12],
            vec![op_word(2, OP_LABEL), 12],
            vec![op_word(3, OP_STORE), 11, 7],
            vec![op_word(4, OP_BRANCH_CONDITIONAL), 9, 13, 14],
            vec![op_word(2, OP_LABEL), 13],
            vec![op_word(4, OP_LOAD), 4, 15, 11],
            vec![op_word(5, OP_IADD), 4, 16, 15, 8],
            vec![op_word(2, OP_BRANCH), 25],
            vec![op_word(2, OP_LABEL), 14],
            vec![op_word(4, OP_LOAD), 4, 17, 11],
            vec![op_word(5, OP_IADD), 4, 18, 17, 8],
            vec![op_word(2, OP_BRANCH), 25],
            vec![op_word(2, OP_LABEL), 25],
            vec![op_word(1, OP_RETURN)],
            vec![op_word(1, OP_FUNCTION_END)],
        ],
    );
    let prom_path = td.path().join("prom.spv");
    fs::write(&prom_path, &prom_raw).unwrap();
    assert_spv_parity(&prom_path, &["promote-locals"], false);
    assert_spv_parity(&prom_path, &["prepass"], false);

    // 3. integer_only_inputs (both flat fast path & SpvModule path).
    let mut ep_vs = vec![op_word(5 + main_s.len(), OP_ENTRY_POINT), 0, 1];
    ep_vs.extend_from_slice(&main_s);
    ep_vs.extend_from_slice(&[10, 11]);
    let int_in_raw = pack_spv(
        17,
        &[
            vec![op_word(2, OP_CAPABILITY), 1],
            vec![op_word(3, OP_MEMORY_MODEL), 0, 1],
            ep_vs,
            vec![op_word(4, OP_DECORATE), 10, DEC_LOCATION, 0],
            vec![op_word(4, OP_DECORATE), 11, DEC_LOCATION, 1],
            vec![op_word(2, OP_TYPE_VOID), 2],
            vec![op_word(3, OP_TYPE_FUNCTION), 3, 2],
            vec![op_word(3, OP_TYPE_FLOAT), 4, 32],
            vec![op_word(4, OP_TYPE_INT), 5, 32, 0],
            vec![op_word(4, OP_TYPE_POINTER), 6, SC_INPUT, 4],
            vec![op_word(4, OP_VARIABLE), 6, 10, SC_INPUT],
            vec![op_word(4, OP_VARIABLE), 6, 11, SC_INPUT],
            vec![op_word(5, OP_FUNCTION), 2, 1, 0, 3],
            vec![op_word(2, OP_LABEL), 12],
            vec![op_word(4, OP_LOAD), 4, 13, 10],
            vec![op_word(4, OP_BITCAST), 5, 14, 13],
            vec![op_word(4, OP_LOAD), 4, 15, 11],
            vec![op_word(5, OP_FADD), 4, 16, 15, 15],
            vec![op_word(1, OP_RETURN)],
            vec![op_word(1, OP_FUNCTION_END)],
        ],
    );
    let int_in_path = td.path().join("int_in.spv");
    fs::write(&int_in_path, &int_in_raw).unwrap();
    let (_, meta) = assert_spv_parity(
        &int_in_path,
        &["integer-only-inputs", "integer-only-inputs-bytes"],
        false,
    );
    assert_eq!(meta["results"][0]["result"], meta["results"][1]["result"]);
}

#[test]
fn parity_nonuniform_tess_and_formatless_binary() {
    let td = TempDir::new().unwrap();
    let main_s = lit_string("main");

    // 1. nonuniform_arrays (exact test_vk_android_nonuniform.py module).
    let mut ep = vec![op_word(4 + main_s.len(), OP_ENTRY_POINT), 4, 17];
    ep.extend_from_slice(&main_s);
    ep.push(15);
    let nu_raw = pack_spv(
        24,
        &[
            vec![op_word(2, OP_CAPABILITY), 1],
            vec![op_word(3, OP_MEMORY_MODEL), 0, 1],
            ep,
            vec![op_word(3, OP_EXECUTION_MODE), 17, 7],
            vec![op_word(4, OP_DECORATE), 10, 34, 0],
            vec![op_word(4, OP_DECORATE), 10, 33, 1],
            vec![op_word(2, OP_TYPE_VOID), 1],
            vec![op_word(3, OP_TYPE_FUNCTION), 2, 1],
            vec![op_word(3, OP_TYPE_FLOAT), 3, 32],
            vec![op_word(9, OP_TYPE_IMAGE), 4, 3, 1, 0, 0, 0, 1, 0],
            vec![op_word(3, OP_TYPE_SAMPLED_IMAGE), 5, 4],
            vec![op_word(4, OP_TYPE_INT), 6, 32, 0],
            vec![op_word(4, OP_CONSTANT), 6, 7, 4],
            vec![op_word(4, 28), 8, 5, 7],
            vec![op_word(4, OP_TYPE_POINTER), 9, SC_UNIFORM_CONSTANT, 8],
            vec![op_word(4, OP_VARIABLE), 9, 10, SC_UNIFORM_CONSTANT],
            vec![op_word(4, OP_TYPE_POINTER), 11, SC_UNIFORM_CONSTANT, 5],
            vec![op_word(4, OP_TYPE_POINTER), 14, SC_INPUT, 6],
            vec![op_word(4, OP_VARIABLE), 14, 15, SC_INPUT],
            vec![op_word(4, OP_CONSTANT), 6, 16, 0],
            vec![op_word(5, OP_FUNCTION), 1, 17, 0, 2],
            vec![op_word(2, OP_LABEL), 18],
            vec![op_word(4, OP_LOAD), 6, 19, 15],
            vec![op_word(5, 65), 11, 20, 10, 19],
            vec![op_word(4, OP_LOAD), 5, 21, 20],
            vec![op_word(5, 65), 11, 22, 10, 16],
            vec![op_word(4, OP_LOAD), 5, 23, 22],
            vec![op_word(1, OP_RETURN)],
            vec![op_word(1, OP_FUNCTION_END)],
        ],
    );
    let nu_path = td.path().join("nu.spv");
    fs::write(&nu_path, &nu_raw).unwrap();
    assert_spv_parity(
        &nu_path,
        &[
            "nonuniform-arrays",
            "nonuniform-arrays",
            "set-binding=10:1:7",
            "reflect",
        ],
        false,
    );

    // 2. tess_mode (exact test_vk_android_tess_mode.py module).
    let mut ep_tes = vec![op_word(3 + main_s.len(), OP_ENTRY_POINT), 2, 4];
    ep_tes.extend_from_slice(&main_s);
    let mut tes_raw = pack_spv(
        6,
        &[
            vec![op_word(2, OP_CAPABILITY), 3],
            vec![op_word(3, OP_MEMORY_MODEL), 0, 1],
            ep_tes,
            vec![op_word(3, OP_EXECUTION_MODE), 4, 22],
            vec![op_word(3, OP_EXECUTION_MODE), 4, 1],
            vec![op_word(3, OP_EXECUTION_MODE), 4, 4],
            vec![op_word(2, OP_TYPE_VOID), 1],
            vec![op_word(3, OP_TYPE_FUNCTION), 2, 1],
            vec![op_word(5, OP_FUNCTION), 1, 4, 0, 2],
            vec![op_word(2, OP_LABEL), 5],
            vec![op_word(1, OP_RETURN)],
            vec![op_word(1, OP_FUNCTION_END)],
        ],
    );
    // SPIR-V 1.5 header version like test_vk_android_tess_mode.py
    tes_raw[4..8].copy_from_slice(&0x0001_0500u32.to_le_bytes());
    let tes_path = td.path().join("tes.spv");
    fs::write(&tes_path, &tes_raw).unwrap();
    assert_spv_parity(
        &tes_path,
        &[
            "tess-mode=quads:fractional_even:1:0",
            "tess-mode=quads:fractional_even:1:0",
            "tess-mode=isolines:fractional_odd:0:1",
            "tess-mode=isolines:fractional_odd:0:0",
        ],
        true,
    );
}

#[test]
fn parity_edge_cases_large_bound_noop_and_corrupt() {
    let td = TempDir::new().unwrap();
    let main_s = lit_string("main");
    let mut ep = vec![op_word(3 + main_s.len(), OP_ENTRY_POINT), 5, 1];
    ep.extend_from_slice(&main_s);

    // 1. Large bound > SPV_MAX_FAST_BOUND (must match Python fallback byte-for-byte).
    let large_raw = pack_spv(
        SPV_MAX_FAST_BOUND + 50,
        &[
            vec![op_word(2, OP_CAPABILITY), 1],
            vec![op_word(2, OP_CAPABILITY), CAP_FLOAT64],
            vec![op_word(3, OP_MEMORY_MODEL), 0, 1],
            ep.clone(),
            vec![op_word(2, OP_TYPE_VOID), 2],
            vec![op_word(3, OP_TYPE_FUNCTION), 3, 2],
            vec![op_word(5, OP_FUNCTION), 2, 1, 0, 3],
            vec![op_word(2, OP_LABEL), 4],
            vec![op_word(1, OP_RETURN)],
            vec![op_word(1, OP_FUNCTION_END)],
        ],
    );
    let large_path = td.path().join("large.spv");
    fs::write(&large_path, &large_raw).unwrap();
    assert_spv_parity(&large_path, &["strip-unused-caps", "promote-locals"], false);

    // 2. Huge bound > SPV_MAX_BOUND (triggers sparse promote_locals fallback).
    let huge_raw = pack_spv(
        SPV_MAX_BOUND + 10,
        &[
            vec![op_word(2, OP_CAPABILITY), 1],
            vec![op_word(3, OP_MEMORY_MODEL), 0, 1],
            ep.clone(),
            vec![op_word(2, OP_TYPE_VOID), 2],
            vec![op_word(3, OP_TYPE_FUNCTION), 3, 2],
            vec![op_word(4, OP_TYPE_INT), 4, 32, 0],
            vec![op_word(4, OP_TYPE_POINTER), 5, SC_FUNCTION, 4],
            vec![op_word(5, OP_FUNCTION), 2, 1, 0, 3],
            vec![op_word(2, OP_LABEL), 6],
            vec![op_word(4, OP_VARIABLE), 5, 7, SC_FUNCTION],
            vec![op_word(1, OP_RETURN)],
            vec![op_word(1, OP_FUNCTION_END)],
        ],
    );
    let huge_path = td.path().join("huge.spv");
    fs::write(&huge_path, &huge_raw).unwrap();
    assert_spv_parity(&huge_path, &["promote-locals"], false);

    // 3. No-op module: prepass skips everything and output is 100% identical to input.
    let noop_raw = pack_spv(
        5,
        &[
            vec![op_word(2, OP_CAPABILITY), 1],
            vec![op_word(3, OP_MEMORY_MODEL), 0, 1],
            ep,
            vec![op_word(2, OP_TYPE_VOID), 2],
            vec![op_word(3, OP_TYPE_FUNCTION), 3, 2],
            vec![op_word(5, OP_FUNCTION), 2, 1, 0, 3],
            vec![op_word(2, OP_LABEL), 4],
            vec![op_word(1, OP_RETURN)],
            vec![op_word(1, OP_FUNCTION_END)],
        ],
    );
    let mut scratch = SpvScratch::new();
    let pre = prepass_bytes(&noop_raw, true, &mut scratch).expect("prepass succeeds");
    assert_eq!(pre.bytes, noop_raw);
    assert!(pre.dropped_caps.is_empty());
    assert_eq!(pre.n_precise, 0);
    assert_eq!(pre.needs, 0);

    // 4. Corrupt / truncated module returns Err via CLI with non-zero exit and zero panic.
    let bad_path = td.path().join("corrupt.spv");
    let bad_out = td.path().join("corrupt_out.spv");
    fs::write(&bad_path, b"not-a-valid-spirv-module").unwrap();
    let res = Command::new(polar_tool_bin())
        .args([
            "spv-pass",
            bad_path.to_str().unwrap(),
            bad_out.to_str().unwrap(),
            "promote-locals",
        ])
        .output()
        .expect("run polar-tool on corrupt input");
    assert!(!res.status.success());
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert!(!stderr.contains("panicked"), "must never panic: {stderr}");

    // Ensure direct API also returns Err on truncated input (cut mid-instruction or unaligned).
    assert!(SpvModule::from_bytes(&noop_raw[..noop_raw.len() - 2]).is_err());
    assert!(SpvModule::from_bytes(&noop_raw[..24]).is_err());
    let mut m = SpvModule::from_bytes(&large_raw).unwrap();
    assert_eq!(strip_unused_caps(&mut m), vec!["Float64"]);
    promote_locals(&mut m, &mut scratch).unwrap();
}

#[test]
fn parity_spirv_as_abi_textures_tf_and_image_ops() {
    if !has_tool("spirv-as") {
        return;
    }
    let td = TempDir::new().unwrap();

    // 1. Vertex rewrites: strip_unused_caps, init_outputs, gl_depth, precise_minmax, tf_capture.
    let vs_asm = r#"OpCapability Shader
OpCapability Float64
%glsl = OpExtInstImport "GLSL.std.450"
OpMemoryModel Logical GLSL450
OpEntryPoint Vertex %main "main" %pv %o1 %i0
OpDecorate %blk Block
OpMemberDecorate %blk 0 BuiltIn Position
OpDecorate %o1 Location 1
OpDecorate %i0 Location 0
%void = OpTypeVoid
%fn = OpTypeFunction %void
%f32 = OpTypeFloat 32
%v4 = OpTypeVector %f32 4
%blk = OpTypeStruct %v4
%pblk = OpTypePointer Output %blk
%pv = OpVariable %pblk Output
%pv4 = OpTypePointer Output %v4
%o1 = OpVariable %pv4 Output
%pi4 = OpTypePointer Input %v4
%i0 = OpVariable %pi4 Input
%int = OpTypeInt 32 1
%c0 = OpConstant %int 0
%main = OpFunction %void None %fn
%l = OpLabel
%x = OpLoad %v4 %i0
%y = OpExtInst %v4 %glsl FMax %x %x
%p = OpAccessChain %pv4 %pv %c0
OpStore %p %y
OpReturn
OpFunctionEnd
"#;
    let vs = assemble_spv(td.path(), "vs", "spv1.3", vs_asm);
    assert_spv_parity(
        &vs,
        &["prepass", "init-outputs=1,3", "gl-depth=0", "reflect"],
        true,
    );

    // TF capture (standard + 9xvec4 36-word XC2 case + empty no-op).
    let tf_vs_asm = r#"OpCapability Shader
OpMemoryModel Logical GLSL450
OpEntryPoint Vertex %main "main" %pos %out0 %vid
OpDecorate %pos BuiltIn Position
OpDecorate %out0 Location 0
OpDecorate %vid BuiltIn VertexIndex
%void = OpTypeVoid
%fn = OpTypeFunction %void
%f32 = OpTypeFloat 32
%v4 = OpTypeVector %f32 4
%pv4 = OpTypePointer Output %v4
%i32 = OpTypeInt 32 1
%pi = OpTypePointer Input %i32
%pos = OpVariable %pv4 Output
%out0 = OpVariable %pv4 Output
%vid = OpVariable %pi Input
%one = OpConstant %f32 1
%c = OpConstantComposite %v4 %one %one %one %one
%main = OpFunction %void None %fn
%l = OpLabel
OpStore %pos %c
OpStore %out0 %c
OpReturn
OpFunctionEnd
"#;
    let tf_vs = assemble_spv(td.path(), "tf_vs", "vulkan1.1", tf_vs_asm);
    assert_spv_parity(
        &tf_vs,
        &[r#"tf-capture=[{"stride":24,"outputs":[[0,4],[5,2]]},[],[],[]]"#],
        true,
    );
    assert_spv_parity(
        &tf_vs,
        &[
            r#"tf-capture=[{"stride":144,"outputs":[[0,4],[1,4],[2,4],[3,4],[4,4],[5,4],[6,4],[7,4],[8,4]]},[],[],[]]"#,
        ],
        true,
    );
    assert_spv_parity(&tf_vs, &["tf-capture=[[],[],[],[]]"], true);

    // 2. Fragment variants: alpha_test, retype_outputs (full & mixed), dual_source, reflect.
    let fs_asm = r#"OpCapability Shader
OpMemoryModel Logical GLSL450
OpEntryPoint Fragment %main "main" %o0 %o1
OpExecutionMode %main OriginUpperLeft
OpName %sb "support_buffer"
OpDecorate %sbt Block
OpMemberDecorate %sbt 0 Offset 0
OpMemberDecorate %sbt 1 Offset 16
OpDecorate %sb DescriptorSet 0
OpDecorate %sb Binding 0
OpDecorate %o0 Location 0
OpDecorate %o1 Location 1
%void = OpTypeVoid
%fn = OpTypeFunction %void
%f32 = OpTypeFloat 32
%u32 = OpTypeInt 32 0
%int = OpTypeInt 32 1
%v4 = OpTypeVector %f32 4
%sbt = OpTypeStruct %u32 %v4
%psb = OpTypePointer Uniform %sbt
%sb = OpVariable %psb Uniform
%pv4 = OpTypePointer Output %v4
%pf = OpTypePointer Output %f32
%o0 = OpVariable %pv4 Output
%o1 = OpVariable %pv4 Output
%c0 = OpConstant %int 0
%u7 = OpConstant %u32 7
%f1 = OpConstant %f32 1
%one = OpConstantComposite %v4 %f1 %f1 %f1 %f1
%main = OpFunction %void None %fn
%l = OpLabel
OpStore %o0 %one
%bits = OpBitcast %f32 %u7
%p = OpAccessChain %pf %o1 %c0
OpStore %p %bits
%back = OpLoad %f32 %p
OpStore %p %back
OpReturn
OpFunctionEnd
"#;
    let fs = assemble_spv(td.path(), "fs", "spv1.3", fs_asm);
    assert_spv_parity(&fs, &["alpha-test=1", "reflect"], true);
    assert_spv_parity(&fs, &["alpha-test=1", "retype-outputs=0,1"], true);
    assert_spv_parity(&fs, &["alpha-test=1", "retype-outputs=1"], true);
    assert_spv_parity(&fs, &["alpha-test=1", "dual-source"], true);

    // 3. Mesh per_primitive_inputs (SPIR-V 1.3 -> 1.4 + buffer_block_to_storage).
    let mesh_fs_asm = r#"OpCapability Shader
OpMemoryModel Logical GLSL450
OpEntryPoint Fragment %main "main" %i0 %i1 %o0
OpExecutionMode %main OriginUpperLeft
OpDecorate %i0 Location 0
OpDecorate %i0 Flat
OpDecorate %i1 Location 1
OpDecorate %o0 Location 0
OpDecorate %ra ArrayStride 4
OpDecorate %sbt BufferBlock
OpMemberDecorate %sbt 0 Offset 0
OpDecorate %sb DescriptorSet 0
OpDecorate %sb Binding 0
%void = OpTypeVoid
%fn = OpTypeFunction %void
%f32 = OpTypeFloat 32
%int = OpTypeInt 32 1
%v4 = OpTypeVector %f32 4
%ra = OpTypeRuntimeArray %f32
%sbt = OpTypeStruct %ra
%psb = OpTypePointer Uniform %sbt
%pf = OpTypePointer Uniform %f32
%sb = OpVariable %psb Uniform
%pin = OpTypePointer Input %v4
%pout = OpTypePointer Output %v4
%i0 = OpVariable %pin Input
%i1 = OpVariable %pin Input
%o0 = OpVariable %pout Output
%c0 = OpConstant %int 0
%main = OpFunction %void None %fn
%l = OpLabel
%a = OpLoad %v4 %i0
%b = OpLoad %v4 %i1
%p = OpAccessChain %pf %sb %c0 %c0
%s = OpLoad %f32 %p
%ab = OpFAdd %v4 %a %b
%v = OpVectorTimesScalar %v4 %ab %s
OpStore %o0 %v
OpReturn
OpFunctionEnd
"#;
    let mesh_fs = assemble_spv(td.path(), "mesh_fs", "spv1.3", mesh_fs_asm);
    assert_spv_parity(&mesh_fs, &["per-primitive-inputs=0,5", "reflect"], true);

    // 4. Geometry shader private_viewport_mask & private_viewport_index.
    let gs_mask_asm = r#"OpCapability Geometry
OpCapability ShaderViewportMaskNV
OpExtension "SPV_NV_viewport_array2"
OpMemoryModel Logical GLSL450
OpEntryPoint Geometry %main "main" %vm
OpExecutionMode %main Triangles
OpExecutionMode %main Invocations 1
OpExecutionMode %main OutputTriangleStrip
OpExecutionMode %main OutputVertices 3
OpDecorate %vm BuiltIn ViewportMaskNV
%void = OpTypeVoid
%fn = OpTypeFunction %void
%int = OpTypeInt 32 1
%u32 = OpTypeInt 32 0
%bool = OpTypeBool
%u1 = OpConstant %u32 1
%arr = OpTypeArray %int %u1
%parr = OpTypePointer Output %arr
%pi = OpTypePointer Output %int
%vm = OpVariable %parr Output
%c0 = OpConstant %int 0
%m1 = OpConstant %int -1
%main = OpFunction %void None %fn
%l = OpLabel
%p = OpAccessChain %pi %vm %c0
OpStore %p %m1
%v = OpLoad %int %p
%z = OpIEqual %bool %v %c0
OpSelectionMerge %end None
OpBranchConditional %z %end %emit
%emit = OpLabel
OpEmitVertex
OpBranch %end
%end = OpLabel
OpReturn
OpFunctionEnd
"#;
    let gs_mask = assemble_spv(td.path(), "gs_mask", "spv1.3", gs_mask_asm);
    assert_spv_parity(&gs_mask, &["private-viewport-mask", "reflect"], true);

    let gs_vi_asm = r#"OpCapability Geometry
OpCapability Shader
OpMemoryModel Logical GLSL450
OpEntryPoint Geometry %main "main" %vi
OpExecutionMode %main Triangles
OpExecutionMode %main Invocations 1
OpExecutionMode %main OutputTriangleStrip
OpExecutionMode %main OutputVertices 3
OpDecorate %vi BuiltIn ViewportIndex
%void = OpTypeVoid
%fn = OpTypeFunction %void
%int = OpTypeInt 32 1
%pvi = OpTypePointer Output %int
%vi = OpVariable %pvi Output
%c1 = OpConstant %int 1
%main = OpFunction %void None %fn
%l = OpLabel
OpStore %vi %c1
OpEmitVertex
OpReturn
OpFunctionEnd
"#;
    let gs_vi = assemble_spv(td.path(), "gs_vi", "spv1.3", gs_vi_asm);
    assert_spv_parity(
        &gs_vi,
        &["private-viewport-index", "private-viewport-index"],
        true,
    );

    // 5. scale_identity.
    let scale_cs_asm = r#"OpCapability Shader
%glsl = OpExtInstImport "GLSL.std.450"
OpMemoryModel Logical GLSL450
OpEntryPoint GLCompute %main "main"
OpExecutionMode %main LocalSize 1 1 1
OpName %sup "support_buffer"
OpDecorate %arr ArrayStride 16
OpMemberDecorate %SB 0 Offset 0
OpMemberDecorate %SB 1 Offset 16
OpMemberDecorate %SB 2 Offset 32
OpMemberDecorate %SB 3 Offset 48
OpMemberDecorate %SB 4 Offset 64
OpMemberDecorate %SB 5 Offset 80
OpDecorate %SB Block
OpDecorate %sup DescriptorSet 0
OpDecorate %sup Binding 0
%void = OpTypeVoid
%fv = OpTypeFunction %void
%int = OpTypeInt 32 1
%float = OpTypeFloat 32
%bool = OpTypeBool
%v4f = OpTypeVector %float 4
%int_73 = OpConstant %int 73
%arr = OpTypeArray %v4f %int_73
%SB = OpTypeStruct %v4f %v4f %v4f %v4f %v4f %arr
%ptr_SB = OpTypePointer Uniform %SB
%sup = OpVariable %ptr_SB Uniform
%ptr_f = OpTypePointer Uniform %float
%fi2 = OpTypeFunction %int %int %int
%int_0 = OpConstant %int 0
%int_1 = OpConstant %int 1
%int_4 = OpConstant %int 4
%int_5 = OpConstant %int 5
%int_7 = OpConstant %int 7
%float_1 = OpConstant %float 1
%main = OpFunction %void None %fv
%m0 = OpLabel
%a = OpFunctionCall %int %fetch %int_7 %int_0
%b = OpFunctionCall %int %fetch %a %int_1
%c = OpFunctionCall %int %unscale %b %int_0
%d = OpFunctionCall %int %other %c %int_0
OpReturn
OpFunctionEnd
%fetch = OpFunction %int None %fi2
%fx = OpFunctionParameter %int
%fs = OpFunctionParameter %int
%f0 = OpLabel
%fidx = OpIAdd %int %int_1 %fs
%fp = OpAccessChain %ptr_f %sup %int_5 %fidx %int_0
%fsc = OpLoad %float %fp
%fone = OpFOrdEqual %bool %fsc %float_1
OpSelectionMerge %f2 None
OpBranchConditional %fone %f1 %f2
%f1 = OpLabel
OpReturnValue %fx
%f2 = OpLabel
%fcv = OpConvertSToF %float %fx
%fmul = OpFMul %float %fcv %fsc
%fr = OpConvertFToS %int %fmul
OpReturnValue %fr
OpFunctionEnd
%unscale = OpFunction %int None %fi2
%ux = OpFunctionParameter %int
%us = OpFunctionParameter %int
%u0 = OpLabel
%uidx = OpIAdd %int %int_1 %us
%up = OpAccessChain %ptr_f %sup %int_5 %uidx %int_0
%ul = OpLoad %float %up
%usc = OpExtInst %float %glsl FAbs %ul
%uone = OpFOrdEqual %bool %usc %float_1
OpSelectionMerge %u2 None
OpBranchConditional %uone %u1 %u2
%u1 = OpLabel
OpReturnValue %ux
%u2 = OpLabel
%ucv = OpConvertSToF %float %ux
%udiv = OpFDiv %float %ucv %usc
%ur = OpConvertFToS %int %udiv
OpReturnValue %ur
OpFunctionEnd
%other = OpFunction %int None %fi2
%ox = OpFunctionParameter %int
%os = OpFunctionParameter %int
%o0 = OpLabel
%op = OpAccessChain %ptr_f %sup %int_4 %int_0
%osc = OpLoad %float %op
%oone = OpFOrdEqual %bool %osc %float_1
OpSelectionMerge %o2 None
OpBranchConditional %oone %o1 %o2
%o1 = OpLabel
OpReturnValue %ox
%o2 = OpLabel
OpReturnValue %os
OpFunctionEnd
"#;
    let scale_cs = assemble_spv(td.path(), "scale_cs", "spv1.3", scale_cs_asm);
    assert_spv_parity(&scale_cs, &["scale-identity", "scale-identity"], true);

    // 6. buffer_textures_split (combined + dynamic join + bad).
    let buf_good_asm = r#"OpCapability Shader
OpCapability SampledBuffer
OpCapability ImageQuery
OpMemoryModel Logical GLSL450
OpEntryPoint GLCompute %main "main" %tb
OpExecutionMode %main LocalSize 1 1 1
OpDecorate %tb DescriptorSet 0
OpDecorate %tb Binding 3
%void = OpTypeVoid
%fn = OpTypeFunction %void
%float = OpTypeFloat 32
%int = OpTypeInt 32 1
%v4f = OpTypeVector %float 4
%img = OpTypeImage %float Buffer 0 0 0 1 Unknown
%si = OpTypeSampledImage %img
%psi = OpTypePointer UniformConstant %si
%c0 = OpConstant %int 0
%tb = OpVariable %psi UniformConstant
%main = OpFunction %void None %fn
%l = OpLabel
%s = OpLoad %si %tb
%i = OpImage %img %s
%t = OpImageFetch %v4f %i %c0
%sz = OpImageQuerySize %int %i
OpReturn
OpFunctionEnd
"#;
    let buf_good = assemble_spv(td.path(), "buf_good", "vulkan1.3", buf_good_asm);
    assert_spv_parity(
        &buf_good,
        &["buffer-textures-split", "buffer-textures-split", "reflect"],
        true,
    );

    // 7. query_image_loads.
    let qil_asm = r#"OpCapability Shader
OpCapability ImageQuery
OpMemoryModel Logical GLSL450
OpEntryPoint GLCompute %main "main" %arr
OpExecutionMode %main LocalSize 1 1 1
OpDecorate %arr DescriptorSet 0
OpDecorate %arr Binding 3
%void = OpTypeVoid
%fn = OpTypeFunction %void
%float = OpTypeFloat 32
%int = OpTypeInt 32 1
%uint = OpTypeInt 32 0
%v2int = OpTypeVector %int 2
%img = OpTypeImage %float 2D 0 0 0 1 Unknown
%si = OpTypeSampledImage %img
%pimg = OpTypePointer UniformConstant %img
%c0 = OpConstant %int 0
%c4 = OpConstant %uint 4
%arr_t = OpTypeArray %img %c4
%parr = OpTypePointer UniformConstant %arr_t
%arr = OpVariable %parr UniformConstant
%main = OpFunction %void None %fn
%l = OpLabel
%p = OpAccessChain %pimg %arr %c0
%s = OpLoad %si %p
%i = OpImage %img %s
%sz = OpImageQuerySizeLod %v2int %i %c0
%x = OpCompositeExtract %int %sz 0
OpReturn
OpFunctionEnd
"#;
    let qil = assemble_spv(td.path(), "qil", "vulkan1.3", qil_asm);
    assert_spv_parity(&qil, &["query-image-loads", "query-image-loads"], true);

    // 8. promote_pool_storage (+ formatless_storage_caps).
    let pool_asm = r#"OpCapability Shader
OpCapability ShaderNonUniform
OpCapability StorageImageArrayNonUniformIndexing
%glsl = OpExtInstImport "GLSL.std.450"
OpMemoryModel Logical GLSL450
OpEntryPoint GLCompute %main "main" %imgarr %other %h
OpExecutionMode %main LocalSize 1 1 1
OpName %imgarr "cp_i2d_cb0_40000000_"
OpName %other "cp_t2d_other"
OpDecorate %imgarr DescriptorSet 0
OpDecorate %imgarr Binding 3
OpDecorate %other DescriptorSet 0
OpDecorate %other Binding 4
OpDecorate %h DescriptorSet 0
OpDecorate %h Binding 5
OpMemberDecorate %st 0 Offset 0
OpDecorate %st Block
OpDecorate %rt ArrayStride 4
%void = OpTypeVoid
%fn = OpTypeFunction %void
%float = OpTypeFloat 32
%int = OpTypeInt 32 1
%uint = OpTypeInt 32 0
%v2i = OpTypeVector %int 2
%v4f = OpTypeVector %float 4
%im_t = OpTypeImage %float 2D 0 0 0 2 Unknown
%sim_t = OpTypeImage %float 2D 0 0 0 1 Unknown
%uint_32 = OpConstant %uint 32
%f0 = OpConstant %float 0
%arr_s = OpTypeArray %im_t %uint_32
%arr_o = OpTypeArray %sim_t %uint_32
%ptr_s = OpTypePointer UniformConstant %arr_s
%ptr_o = OpTypePointer UniformConstant %arr_o
%ptr_i = OpTypePointer UniformConstant %im_t
%ptr_si = OpTypePointer UniformConstant %sim_t
%rt = OpTypeRuntimeArray %uint
%st = OpTypeStruct %rt
%pst = OpTypePointer StorageBuffer %st
%pu = OpTypePointer StorageBuffer %uint
%uint_0 = OpConstant %uint 0
%uint_31 = OpConstant %uint 31
%uint_1048575 = OpConstant %uint 1048575
%int_0 = OpConstant %int 0
%c = OpConstantComposite %v2i %int_0 %int_0
%v = OpConstantComposite %v4f %f0 %f0 %f0 %f0
%imgarr = OpVariable %ptr_s UniformConstant
%other = OpVariable %ptr_o UniformConstant
%h = OpVariable %pst StorageBuffer
%main = OpFunction %void None %fn
%l = OpLabel
%hp = OpAccessChain %pu %h %int_0 %int_0
%hv = OpLoad %uint %hp
%hm = OpBitwiseAnd %uint %hv %uint_1048575
%idx = OpExtInst %uint %glsl UMin %hm %uint_31
%ic = OpBitcast %int %idx
%p = OpAccessChain %ptr_i %imgarr %ic
%im = OpLoad %im_t %p
%po = OpAccessChain %ptr_si %other %int_0
%so = OpLoad %sim_t %po
OpImageWrite %im %c %v None
%dummy = OpImageFetch %v4f %so %c
OpReturn
OpFunctionEnd
"#;
    let pool = assemble_spv(td.path(), "pool", "vulkan1.3", pool_asm);
    let m_pool = SpvModule::from_bytes(&fs::read(&pool).unwrap()).unwrap();
    let imgarr_id = polar_spv::resources(&m_pool)
        .unwrap()
        .into_iter()
        .find(|r| r.name == "cp_i2d_cb0_40000000_")
        .unwrap()
        .id;
    let prom_arg = format!("promote-pool-storage={imgarr_id}");
    assert_spv_parity(
        &pool,
        &[
            "formatless-storage-caps",
            "nonuniform-arrays",
            &prom_arg,
            &prom_arg,
            "reflect",
        ],
        true,
    );

    // 9. lower_sample_offsets + txq_extra_components + promote_locals on OpImageWrite.
    let sample_off_asm = r#"OpCapability Shader
OpCapability ImageGatherExtended
OpMemoryModel Logical GLSL450
OpEntryPoint Fragment %main "main" %uv %o %out %t2 %ta %ts
OpExecutionMode %main OriginUpperLeft
OpDecorate %uv Location 0
OpDecorate %o Flat
OpDecorate %o Location 1
OpDecorate %out Location 0
OpDecorate %t2 DescriptorSet 0
OpDecorate %t2 Binding 0
OpDecorate %ta DescriptorSet 0
OpDecorate %ta Binding 1
OpDecorate %ts DescriptorSet 0
OpDecorate %ts Binding 2
%void = OpTypeVoid
%fn = OpTypeFunction %void
%float = OpTypeFloat 32
%int = OpTypeInt 32 1
%v2f = OpTypeVector %float 2
%v3f = OpTypeVector %float 3
%v4f = OpTypeVector %float 4
%v2i = OpTypeVector %int 2
%img = OpTypeImage %float 2D 0 0 0 1 Unknown
%imga = OpTypeImage %float 2D 0 1 0 1 Unknown
%imgs = OpTypeImage %float 2D 1 0 0 1 Unknown
%si = OpTypeSampledImage %img
%sia = OpTypeSampledImage %imga
%sis = OpTypeSampledImage %imgs
%psi = OpTypePointer UniformConstant %si
%psia = OpTypePointer UniformConstant %sia
%psis = OpTypePointer UniformConstant %sis
%pv2f = OpTypePointer Input %v2f
%pv2i = OpTypePointer Input %v2i
%pv4f = OpTypePointer Output %v4f
%f2 = OpConstant %float 2
%half = OpConstant %float 0.5
%t2 = OpVariable %psi UniformConstant
%ta = OpVariable %psia UniformConstant
%ts = OpVariable %psis UniformConstant
%uv = OpVariable %pv2f Input
%o = OpVariable %pv2i Input
%out = OpVariable %pv4f Output
%main = OpFunction %void None %fn
%l = OpLabel
%c = OpLoad %v2f %uv
%off = OpLoad %v2i %o
%s = OpLoad %si %t2
%a = OpImageSampleImplicitLod %v4f %s %c Bias|Offset %half %off
%sa = OpLoad %sia %ta
%c3 = OpCompositeConstruct %v3f %c %f2
%b = OpImageSampleExplicitLod %v4f %sa %c3 Lod|Offset %f2 %off
%ss = OpLoad %sis %ts
%d = OpImageSampleDrefImplicitLod %float %ss %c %half Offset %off
%ab = OpFAdd %v4f %a %b
%r = OpVectorTimesScalar %v4f %ab %d
OpStore %out %r
OpReturn
OpFunctionEnd
"#;
    let sample_off = assemble_spv(td.path(), "sample_off", "vulkan1.3", sample_off_asm);
    assert_spv_parity(
        &sample_off,
        &["lower-image-offsets", "lower-image-offsets"],
        true,
    );

    let prom_img_write_asm = r#"OpCapability Shader
OpCapability ImageBuffer
OpCapability StorageImageWriteWithoutFormat
OpMemoryModel Logical GLSL450
OpEntryPoint GLCompute %main "main" %buf %ix
OpExecutionMode %main LocalSize 1 1 1
OpDecorate %buf DescriptorSet 0
OpDecorate %buf Binding 0
OpDecorate %buf NonReadable
OpDecorate %ix BuiltIn LocalInvocationIndex
%void = OpTypeVoid
%fn = OpTypeFunction %void
%float = OpTypeFloat 32
%uint = OpTypeInt 32 0
%int = OpTypeInt 32 1
%v4f = OpTypeVector %float 4
%img = OpTypeImage %float Buffer 0 0 0 2 Unknown
%pimg = OpTypePointer UniformConstant %img
%pfint = OpTypePointer Function %int
%puin = OpTypePointer Input %uint
%f1 = OpConstant %float 1
%buf = OpVariable %pimg UniformConstant
%ix = OpVariable %puin Input
%main = OpFunction %void None %fn
%l = OpLabel
%coord = OpVariable %pfint Function
%u = OpLoad %uint %ix
%c = OpBitcast %int %u
OpStore %coord %c
%i = OpLoad %img %buf
%cl = OpLoad %int %coord
%v = OpCompositeConstruct %v4f %f1 %f1 %f1 %f1
OpImageWrite %i %cl %v
OpReturn
OpFunctionEnd
"#;
    let prom_iw = assemble_spv(td.path(), "prom_iw", "vulkan1.3", prom_img_write_asm);
    assert_spv_parity(&prom_iw, &["promote-locals"], true);
}

#[test]
fn parity_glsl_subgroups_hmma_and_gmem_pipelines() {
    if !has_tool("glslangValidator") {
        return;
    }
    let td = TempDir::new().unwrap();

    // 1. shuffle_lds (exact shader from dm/gfx/tests/test_vk_shuffle_lds.py).
    let shuffle_src = r#"#version 450
#extension GL_KHR_shader_subgroup_basic : require
#extension GL_KHR_shader_subgroup_shuffle : require
layout(local_size_x = 128) in;
layout(set = 0, binding = 0, std430) readonly buffer In { uint w[]; } src;
layout(set = 0, binding = 1, std430) writeonly buffer Out { uint w[]; } dst;
shared uint other[256];
uint seg() { return gl_SubgroupInvocationID & ~31u; }
uint movm(uint v) {
    uint l = gl_SubgroupInvocationID & 31u, r = l >> 2, t = l & 3u, h0, h1;
    h0 = bitfieldExtract(subgroupShuffle(v, seg() | ((t * 2u) * 4u + (r >> 1))), int((r & 1u) * 16u), 16);
    h1 = bitfieldExtract(subgroupShuffle(v, seg() | ((t * 2u + 1u) * 4u + (r >> 1))), int((r & 1u) * 16u), 16);
    return h0 | (h1 << 16);
}
void main() {
    uint gid = gl_GlobalInvocationID.x, l = gl_SubgroupInvocationID & 31u, g = l >> 2;
    uint a = src.w[gid * 4u], b = src.w[gid * 4u + 1u], c = src.w[gid * 4u + 2u];
    float f = uintBitsToFloat(src.w[gid * 4u + 3u]);
    other[gl_LocalInvocationIndex] = a ^ c;
    barrier();
    uint acc = 0u;
    for (uint m = 0u; m < 4u; m++) acc += subgroupShuffle(a, seg() | (g + 8u * m)) * (m + 1u);
    uint ld0 = subgroupShuffle(a, seg() | g), ld1 = subgroupShuffle(a, seg() | (g + 8u)), ld2 = subgroupShuffle(a, seg() | (g + 16u)), ld3 = subgroupShuffle(a, seg() | (g + 24u));
    uint x = subgroupShuffle(b, seg() | (31u - l)) ^ subgroupShuffle(c, seg() | ((l + 5u) & 31u)) ^ subgroupShuffle(b, seg() | (l ^ 3u));
    float y = subgroupShuffle(f, seg() | ((l * 7u) & 31u));
    uint z = movm(b) + movm(c);
    if ((a & 1u) == 0u) x += subgroupShuffle(c, seg() | l);
    uint w = ld0 ^ subgroupShuffle(a, seg() | ((l + 1u) & 31u));
    for (uint i = 0u; i < (gl_WorkGroupID.x & 3u) + 1u; i++) w += subgroupShuffle(w, seg() | ((l + i) & 31u));
    dst.w[gid * 4u] = acc ^ ld1 ^ ld2 ^ ld3; dst.w[gid * 4u + 1u] = x + other[(gl_LocalInvocationIndex + 1u) & 127u];
    dst.w[gid * 4u + 2u] = floatBitsToUint(y) ^ z; dst.w[gid * 4u + 3u] = w;
}
"#;
    let shuf_spv = compile_glsl_comp(td.path(), "shuf", "vulkan1.1", shuffle_src);
    assert_spv_parity(&shuf_spv, &["shuffle-lds=32768", "reflect"], true);
    assert_spv_parity(&shuf_spv, &["shuffle-lds=1024"], true); // over shared_max -> no-op

    // 2. hmma_lds: generate the FOUR shader via Python's test_vk_hmma_lds helper, then compare Rust vs Python.
    let hmma_spv = td.path().join("hmma_four.spv");
    let py_gen = Command::new("python3")
        .arg("-c")
        .arg(
            r#"
import sys
from pathlib import Path
repo = Path(sys.argv[1])
out_spv = Path(sys.argv[2])
sys.path.insert(0, str(repo / 'dm/gfx/tests'))
import test_vk_hmma_lds as th
m = th.compile_module(out_spv.parent, th.FOUR, 'four')
out_spv.write_bytes(m.data())
"#,
        )
        .arg(repo_root())
        .arg(&hmma_spv)
        .output()
        .expect("build hmma_four.spv");
    assert!(
        py_gen.status.success(),
        "hmma fixture generation failed:\n{}{}",
        String::from_utf8_lossy(&py_gen.stdout),
        String::from_utf8_lossy(&py_gen.stderr)
    );
    assert_spv_parity(&hmma_spv, &["hmma-lds"], true);
    assert_spv_parity(&hmma_spv, &["hmma-lds=0"], true);
    assert_spv_parity(&hmma_spv, &["hmma-lds=1"], true);
    assert_spv_parity(&hmma_spv, &["hmma-lds=4"], true);

    // 3. GMEM helpers (OLD + NEW + XSHADER loop_pool_search + cache_raw_loads).
    let gmem_dir = td.path().join("gmem");
    fs::create_dir_all(&gmem_dir).unwrap();
    let py_gmem = Command::new("python3")
        .arg("-c")
        .arg(r#"
import subprocess, sys
from pathlib import Path
repo = Path(sys.argv[1])
d = Path(sys.argv[2])
sys.path.insert(0, str(repo / 'dm/gfx/tests'))
import test_vk_gmem_helpers as gh
import test_vk_gmem_cache as gc
for name, src in [('old', gh.OLD + gh.TAIL), ('new', gh.NEW + gh.TAIL), ('xshader', gh.XSHADER), ('cache', gc.SHADER)]:
    (d / f'{name}.comp').write_text(src)
    subprocess.run(['glslangValidator', '-V', '--target-env', 'vulkan1.2', str(d / f'{name}.comp'), '-o', str(d / f'{name}.spv')], check=True, capture_output=True)
"#)
        .arg(repo_root())
        .arg(&gmem_dir)
        .output()
        .expect("build gmem fixtures");
    assert!(
        py_gmem.status.success(),
        "gmem fixture generation failed:\n{}{}",
        String::from_utf8_lossy(&py_gmem.stdout),
        String::from_utf8_lossy(&py_gmem.stderr)
    );

    assert_spv_parity(&gmem_dir.join("old.spv"), &["promote-locals"], true);
    assert_spv_parity(&gmem_dir.join("new.spv"), &["promote-locals"], true);
    assert_spv_parity(
        &gmem_dir.join("xshader.spv"),
        &["promote-locals", "loop-pool-search", "loop-pool-search"],
        true,
    );

    let cache_spv = gmem_dir.join("cache.spv");
    let m_cache = SpvModule::from_bytes(&fs::read(&cache_spv).unwrap()).unwrap();
    let map_id = polar_spv::resources(&m_cache)
        .unwrap()
        .into_iter()
        .find(|r| r.binding == 0)
        .unwrap()
        .id;
    let cache_arg = format!("cache-raw-loads={map_id}");
    assert_spv_parity(
        &cache_spv,
        &["promote-locals", "loop-pool-search", &cache_arg, "reflect"],
        true,
    );
}

#[test]
fn parity_additional_fetch_offset_dyn_buffer_txq_rsq_and_block_rows() {
    if !has_tool("spirv-as") {
        return;
    }
    let td = TempDir::new().unwrap();

    // 1. Dynamic Offset on OpImageFetch (lower_image_offsets fetch path).
    let fetch_off_asm = r#"OpCapability Shader
OpMemoryModel Logical GLSL450
OpEntryPoint GLCompute %main "main" %tex
OpExecutionMode %main LocalSize 1 1 1
OpDecorate %tex DescriptorSet 0
OpDecorate %tex Binding 0
%void = OpTypeVoid
%fn = OpTypeFunction %void
%float = OpTypeFloat 32
%int = OpTypeInt 32 1
%v2i = OpTypeVector %int 2
%v4f = OpTypeVector %float 4
%img = OpTypeImage %float 2D 0 0 0 1 Unknown
%pimg = OpTypePointer UniformConstant %img
%c0 = OpConstant %int 0
%c1 = OpConstant %int 1
%coord = OpConstantComposite %v2i %c0 %c0
%off = OpConstantComposite %v2i %c1 %c1
%tex = OpVariable %pimg UniformConstant
%main = OpFunction %void None %fn
%l = OpLabel
%im = OpLoad %img %tex
%v = OpImageFetch %v4f %im %coord Lod|Offset %c0 %off
OpReturn
OpFunctionEnd
"#;
    let fetch_off = assemble_spv(td.path(), "fetch_off", "vulkan1.3", fetch_off_asm);
    assert_spv_parity(
        &fetch_off,
        &["lower-image-offsets", "lower-image-offsets"],
        true,
    );

    // 2. buffer_textures_split DYN (OpSampledImage join -> OpCopyObject).
    let dyn_buf_asm = r#"OpCapability Shader
OpCapability SampledBuffer
OpMemoryModel Logical GLSL450
OpEntryPoint GLCompute %main "main" %tb %sp
OpExecutionMode %main LocalSize 1 1 1
OpDecorate %tb DescriptorSet 0
OpDecorate %tb Binding 3
OpDecorate %sp DescriptorSet 0
OpDecorate %sp Binding 4
%void = OpTypeVoid
%fn = OpTypeFunction %void
%float = OpTypeFloat 32
%int = OpTypeInt 32 1
%uint = OpTypeInt 32 0
%v4f = OpTypeVector %float 4
%img = OpTypeImage %float Buffer 0 0 0 1 Unknown
%si = OpTypeSampledImage %img
%c0 = OpConstant %int 0
%c4 = OpConstant %uint 4
%arr = OpTypeArray %img %c4
%parr = OpTypePointer UniformConstant %arr
%pimg = OpTypePointer UniformConstant %img
%smp = OpTypeSampler
%psmp = OpTypePointer UniformConstant %smp
%tb = OpVariable %parr UniformConstant
%sp = OpVariable %psmp UniformConstant
%main = OpFunction %void None %fn
%l = OpLabel
%p = OpAccessChain %pimg %tb %c0
%a = OpLoad %img %p
%q = OpLoad %smp %sp
%s = OpSampledImage %si %a %q
%i = OpImage %img %s
%t = OpImageFetch %v4f %i %c0
OpReturn
OpFunctionEnd
"#;
    let dyn_buf = assemble_spv(td.path(), "dyn_buf", "vulkan1.3", dyn_buf_asm);
    assert_spv_parity(&dyn_buf, &["buffer-textures-split", "reflect"], true);

    // 3. safe_inversesqrt standalone + txq_extra_components standalone.
    let rsq_asm = r#"OpCapability Shader
%glsl = OpExtInstImport "GLSL.std.450"
OpMemoryModel Logical GLSL450
OpEntryPoint GLCompute %main "main"
OpExecutionMode %main LocalSize 1 1 1
%void = OpTypeVoid
%fn = OpTypeFunction %void
%float = OpTypeFloat 32
%c0 = OpConstant %float 0
%c1 = OpConstant %float 1
%main = OpFunction %void None %fn
%l = OpLabel
%r = OpExtInst %float %glsl InverseSqrt %c0
%o = OpFAdd %float %r %c1
OpReturn
OpFunctionEnd
"#;
    let rsq = assemble_spv(td.path(), "rsq", "vulkan1.3", rsq_asm);
    assert_spv_parity(&rsq, &["safe-inversesqrt"], true);

    let txq_asm = r#"OpCapability Shader
OpCapability ImageQuery
OpMemoryModel Logical GLSL450
OpEntryPoint Vertex %main "main" %out %t2
OpDecorate %out Location 0
OpDecorate %t2 DescriptorSet 0
OpDecorate %t2 Binding 0
%void = OpTypeVoid
%fn = OpTypeFunction %void
%float = OpTypeFloat 32
%int = OpTypeInt 32 1
%v2i = OpTypeVector %int 2
%v3i = OpTypeVector %int 3
%img = OpTypeImage %float 2D 0 0 0 1 Unknown
%si = OpTypeSampledImage %img
%psi = OpTypePointer UniformConstant %si
%pv3i = OpTypePointer Output %v3i
%c0 = OpConstant %int 0
%t2 = OpVariable %psi UniformConstant
%out = OpVariable %pv3i Output
%main = OpFunction %void None %fn
%l = OpLabel
%s = OpLoad %si %t2
%i = OpImage %img %s
%sz = OpImageQuerySizeLod %v2i %i %c0
%x = OpCompositeExtract %int %sz 0
%y = OpCompositeExtract %int %sz 1
%z = OpCompositeExtract %int %sz 2
%r = OpCompositeConstruct %v3i %x %y %z
OpStore %out %r
OpReturn
OpFunctionEnd
"#;
    let txq = assemble_spv(td.path(), "txq", "vulkan1.3", txq_asm);
    assert_spv_parity(
        &txq,
        &["txq-extra-components", "txq-extra-components"],
        true,
    );

    // 4. block_rows (constant rows + component offset) & const_written_outputs.
    let cb_asm = r#"OpCapability Shader
OpMemoryModel Logical GLSL450
OpEntryPoint Fragment %main "main" %o0 %o1 %u0
OpExecutionMode %main OriginUpperLeft
OpDecorate %arr ArrayStride 16
OpMemberDecorate %cb 0 Offset 0
OpDecorate %cb Block
OpDecorate %u0 DescriptorSet 0
OpDecorate %u0 Binding 0
OpDecorate %o0 Location 0
OpDecorate %o1 Location 1
%void = OpTypeVoid
%fn = OpTypeFunction %void
%float = OpTypeFloat 32
%int = OpTypeInt 32 1
%v4f = OpTypeVector %float 4
%c0 = OpConstant %int 0
%c2 = OpConstant %int 2
%c3 = OpConstant %int 3
%c4 = OpConstant %int 4
%f1 = OpConstant %float 1
%one = OpConstantComposite %v4f %f1 %f1 %f1 %f1
%arr = OpTypeArray %v4f %c4
%cb = OpTypeStruct %arr
%pcb = OpTypePointer Uniform %cb
%pf = OpTypePointer Uniform %float
%pv4 = OpTypePointer Uniform %v4f
%pout = OpTypePointer Output %v4f
%u0 = OpVariable %pcb Uniform
%o0 = OpVariable %pout Output
%o1 = OpVariable %pout Output
%main = OpFunction %void None %fn
%l = OpLabel
%p1 = OpAccessChain %pf %u0 %c0 %c2 %c3
%v1 = OpLoad %float %p1
%p2 = OpAccessChain %pv4 %u0 %c0 %c0
%v2 = OpLoad %v4f %p2
OpStore %o0 %one
OpStore %o1 %one
OpReturn
OpFunctionEnd
"#;
    let cb = assemble_spv(td.path(), "cb", "vulkan1.3", cb_asm);
    let m_cb = SpvModule::from_bytes(&fs::read(&cb).unwrap()).unwrap();
    let u0_id = polar_spv::resources(&m_cb).unwrap()[0].id;
    let br_arg = format!("block-rows={u0_id}");
    let (_, meta) = assert_spv_parity(&cb, &[&br_arg, "reflect"], true);
    assert_eq!(
        meta["results"][0]["result"]["offsets"],
        serde_json::json!([0, 44])
    );
    assert_eq!(
        meta["results"][0]["result"]["dynamic"],
        serde_json::json!(false)
    );
    assert_eq!(
        meta["results"][1]["result"]["const_written_outputs"],
        serde_json::json!([0, 1])
    );
}
