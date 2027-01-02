//! `polar-tool spv-pass` helper for SPIR-V transformation, reflection, parity testing, and micro-benchmarking.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::Instant;

use polar_core::{LogSink, PolarError, Result, EXIT_OK};
use polar_spv::{
    alpha_test, block_rows, buffer_textures_split, cache_raw_loads, capability_names,
    const_written_outputs, dual_source, formatless_storage_caps, gl_depth, hmma_lds, init_outputs,
    int_outputs, integer_only_inputs, integer_only_inputs_bytes, loop_pool_search,
    lower_image_offsets, lower_sample_offsets, nonuniform_arrays, per_primitive_inputs,
    precise_minmax, prepass_bytes, private_viewport_index, private_viewport_mask, promote_locals,
    promote_pool_storage, query_image_loads, resources, retype_outputs, safe_inversesqrt,
    scale_identity, shuffle_lds, simplify_helpers, strip_unused_caps, subgroup_used, tess_mode,
    tf_capture, txq_extra_components, workgroup_bytes, SpvModule, SpvScratch, TfStream,
    SPV_NEED_LOWER_IMG_OFF, SPV_NEED_PROMOTE, SPV_NEED_PROMOTED_IN_C, SPV_NEED_SIMPLIFY_HELPER,
};
use serde_json::{json, Map, Value};

fn parse_u32_list(s: &str) -> Result<Vec<u32>> {
    if s.trim().is_empty() {
        return Ok(Vec::new());
    }
    s.split(',')
        .map(|part| {
            part.trim()
                .parse::<u32>()
                .map_err(|e| PolarError::InvalidInput(format!("invalid u32 '{part}': {e}")))
        })
        .collect()
}

fn parse_tf_streams(raw_json: &str) -> Result<Vec<Option<TfStream>>> {
    let val: Value = serde_json::from_str(raw_json)
        .map_err(|e| PolarError::InvalidInput(format!("invalid tf json: {e}")))?;
    let arr = val
        .as_array()
        .ok_or_else(|| PolarError::InvalidInput("tf json must be an array".to_owned()))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if item.is_null() || item.as_array().is_some_and(Vec::is_empty) {
            out.push(None);
            continue;
        }
        let obj = item
            .as_object()
            .ok_or_else(|| PolarError::InvalidInput("tf entry must be object or []".to_owned()))?;
        let stride = obj
            .get("stride")
            .and_then(Value::as_u64)
            .ok_or_else(|| PolarError::InvalidInput("tf entry missing stride".to_owned()))?
            as u32;
        let outs_arr = obj
            .get("outputs")
            .and_then(Value::as_array)
            .ok_or_else(|| PolarError::InvalidInput("tf entry missing outputs".to_owned()))?;
        let mut outputs = Vec::with_capacity(outs_arr.len());
        for pair in outs_arr {
            let p = pair.as_array().ok_or_else(|| {
                PolarError::InvalidInput("tf output entry must be [loc, comps]".to_owned())
            })?;
            if p.len() != 2 {
                return Err(PolarError::InvalidInput(
                    "tf output entry must have 2 elements".to_owned(),
                ));
            }
            let loc = p[0]
                .as_u64()
                .ok_or_else(|| PolarError::InvalidInput("invalid tf loc".to_owned()))?
                as u32;
            let comps = p[1]
                .as_u64()
                .ok_or_else(|| PolarError::InvalidInput("invalid tf comps".to_owned()))?
                as u32;
            outputs.push((loc, comps));
        }
        out.push(Some(TfStream { stride, outputs }));
    }
    Ok(out)
}

fn run_bench_dir(dir: &Path, iters: usize, log: &LogSink) -> Result<i32> {
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    for entry in
        fs::read_dir(dir).map_err(|e| PolarError::io(format!("reading {}", dir.display()), e))?
    {
        let entry = entry.map_err(|e| PolarError::io("reading dir entry", e))?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("spv") {
            files.push(path);
        }
    }
    files.sort();
    let blobs: Vec<Vec<u8>> = files
        .iter()
        .map(|p| fs::read(p).map_err(|e| PolarError::io(format!("reading {}", p.display()), e)))
        .collect::<Result<Vec<_>>>()?;

    let mut scratch = SpvScratch::new();
    let t0 = Instant::now();
    let mut total_bytes = 0usize;
    let mut total_mods = 0usize;

    for _ in 0..iters {
        for raw in &blobs {
            let mut m = if let Some(pre) = prepass_bytes(raw, true, &mut scratch) {
                let mut m = SpvModule::from_bytes(&pre.bytes)?;
                m.needs = Some(pre.needs);
                let _ = formatless_storage_caps(&mut m);
                let hmma = m.model() == Some("cs") && hmma_lds(&mut m, None, &mut scratch)? > 0;
                if !hmma
                    && (pre.needs & SPV_NEED_PROMOTED_IN_C) == 0
                    && (pre.needs
                        & (SPV_NEED_LOWER_IMG_OFF | SPV_NEED_SIMPLIFY_HELPER | SPV_NEED_PROMOTE))
                        != 0
                {
                    promote_locals(&mut m, &mut scratch)?;
                }
                m
            } else {
                let mut m = SpvModule::from_bytes(raw)?;
                if m.model() == Some("gs") {
                    let _ = private_viewport_mask(&mut m)?;
                    let _ = private_viewport_index(&mut m)?;
                }
                let _ = strip_unused_caps(&mut m);
                let _ = formatless_storage_caps(&mut m);
                let _ = precise_minmax(&mut m);
                let _ = safe_inversesqrt(&mut m);
                let _ = txq_extra_components(&mut m);
                let hmma = m.model() == Some("cs") && hmma_lds(&mut m, None, &mut scratch)? > 0;
                if !hmma {
                    promote_locals(&mut m, &mut scratch)?;
                }
                m
            };
            let _ = scale_identity(&mut m)?;
            let _ = loop_pool_search(&mut m)?;
            let _ = buffer_textures_split(&mut m);
            let _ = query_image_loads(&mut m);
            let _ = nonuniform_arrays(&mut m);
            let _ = resources(&m)?;
            let emitted = m.to_bytes();
            total_bytes += emitted.len();
            total_mods += 1;
        }
    }

    let elapsed = t0.elapsed();
    let ms = elapsed.as_secs_f64() * 1000.0;
    let per_iter_ms = ms / (iters.max(1) as f64);
    log.emit_line(&format!(
        "spv-bench: {} modules x {} iters = {:.2} ms total ({:.2} ms/iter, {} emitted bytes)",
        blobs.len(),
        iters,
        ms,
        per_iter_ms,
        total_bytes
    ))?;
    let _ = total_mods;
    Ok(EXIT_OK)
}

pub fn cmd_spv_pass(args: &[String], log: &LogSink) -> Result<i32> {
    if args.first().map(String::as_str) == Some("--bench-dir") {
        let Some(dir) = args.get(1) else {
            return Err(PolarError::InvalidInput(
                "usage: polar-tool spv-pass --bench-dir <dir> [--iters <N>]".to_owned(),
            ));
        };
        let mut iters = 1usize;
        if args.get(2).map(String::as_str) == Some("--iters") {
            if let Some(n_str) = args.get(3) {
                iters = n_str
                    .parse::<usize>()
                    .map_err(|e| PolarError::InvalidInput(format!("invalid --iters: {e}")))?;
            }
        }
        return run_bench_dir(Path::new(dir), iters.max(1), log);
    }

    if args.len() < 2 {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool spv-pass <in.spv> <out.spv> [--meta <meta.json>] <pass>..."
                .to_owned(),
        ));
    }

    let in_path = Path::new(&args[0]);
    let out_path = Path::new(&args[1]);
    let mut meta_path: Option<&Path> = None;
    let mut ops: Vec<&str> = Vec::new();

    let mut i = 2usize;
    while i < args.len() {
        if args[i] == "--meta" {
            i += 1;
            let Some(p) = args.get(i) else {
                return Err(PolarError::InvalidInput(
                    "spv-pass: --meta requires a file path".to_owned(),
                ));
            };
            meta_path = Some(Path::new(p));
        } else {
            ops.push(args[i].as_str());
        }
        i += 1;
    }

    let raw = fs::read(in_path)
        .map_err(|e| PolarError::io(format!("reading {}", in_path.display()), e))?;
    let mut scratch = SpvScratch::new();
    let mut meta = Map::new();
    let mut results = Vec::<Value>::new();

    // Handle leading prepass or integer-only-inputs-bytes directly on raw bytes.
    let mut op_idx = 0usize;
    let mut m: SpvModule = if let Some(&first_op) = ops.first() {
        if first_op == "prepass" || first_op == "prepass-no-promote" {
            let do_promote = first_op == "prepass";
            op_idx = 1;
            if let Some(pre) = prepass_bytes(&raw, do_promote, &mut scratch) {
                meta.insert(
                    "prepass".to_owned(),
                    json!({
                        "used_fast": true,
                        "dropped_caps": pre.dropped_caps,
                        "n_precise": pre.n_precise,
                        "needs": pre.needs,
                    }),
                );
                results.push(json!({
                    "op": first_op,
                    "dropped_caps": meta["prepass"]["dropped_caps"],
                    "n_precise": pre.n_precise,
                    "needs": pre.needs,
                }));
                let mut m = SpvModule::from_bytes(&pre.bytes)?;
                m.needs = Some(pre.needs);
                m
            } else {
                meta.insert("prepass".to_owned(), json!({ "used_fast": false }));
                results.push(json!({ "op": first_op, "used_fast": false }));
                SpvModule::from_bytes(&raw)?
            }
        } else {
            SpvModule::from_bytes(&raw)?
        }
    } else {
        SpvModule::from_bytes(&raw)?
    };

    for &op in &ops[op_idx..] {
        let (name, arg) = match op.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (op, None),
        };
        let rval = match name {
            "strip-unused-caps" => json!(strip_unused_caps(&mut m)),
            "formatless-storage-caps" => json!(formatless_storage_caps(&mut m)),
            "precise-minmax" => json!(precise_minmax(&mut m)),
            "safe-inversesqrt" => json!(safe_inversesqrt(&mut m)),
            "txq-extra-components" => json!(txq_extra_components(&mut m)),
            "promote-locals" => {
                promote_locals(&mut m, &mut scratch)?;
                json!(true)
            }
            "simplify-helpers" => json!(simplify_helpers(&mut m)?),
            "scale-identity" => json!(scale_identity(&mut m)?),
            "loop-pool-search" => json!(loop_pool_search(&mut m)?),
            "lower-image-offsets" => json!(lower_image_offsets(&mut m)?),
            "lower-sample-offsets" => json!(lower_sample_offsets(&mut m)?),
            "buffer-textures-split" => json!(buffer_textures_split(&mut m)),
            "query-image-loads" => json!(query_image_loads(&mut m)),
            "nonuniform-arrays" => json!(nonuniform_arrays(&mut m)),
            "promote-pool-storage" => {
                let vids = parse_u32_list(arg.unwrap_or(""))?;
                json!(promote_pool_storage(&mut m, &vids))
            }
            "set-binding" => {
                let parts: Vec<&str> = arg.unwrap_or("").split(':').collect();
                if parts.len() != 3 {
                    return Err(PolarError::InvalidInput(
                        "set-binding expects vid:set:binding".to_owned(),
                    ));
                }
                let vid = parts[0]
                    .parse::<u32>()
                    .map_err(|e| PolarError::InvalidInput(format!("bad vid: {e}")))?;
                let s = parts[1]
                    .parse::<u32>()
                    .map_err(|e| PolarError::InvalidInput(format!("bad set: {e}")))?;
                let b = parts[2]
                    .parse::<u32>()
                    .map_err(|e| PolarError::InvalidInput(format!("bad binding: {e}")))?;
                m.set_binding(vid, s, b);
                json!(true)
            }
            "cache-raw-loads" => {
                let tables: HashSet<u32> = parse_u32_list(arg.unwrap_or(""))?.into_iter().collect();
                json!(cache_raw_loads(&mut m, &tables)?)
            }
            "init-outputs" => {
                let extra = parse_u32_list(arg.unwrap_or(""))?;
                json!(init_outputs(&mut m, &extra)?)
            }
            "per-primitive-inputs" => {
                let locs = parse_u32_list(arg.unwrap_or(""))?;
                json!(per_primitive_inputs(&mut m, &locs)?)
            }
            "gl-depth" => {
                let spec_id = arg
                    .unwrap_or("0")
                    .parse::<u32>()
                    .map_err(|e| PolarError::InvalidInput(format!("bad spec_id: {e}")))?;
                json!(gl_depth(&mut m, spec_id)?)
            }
            "alpha-test" => {
                let spec_id = arg
                    .unwrap_or("1")
                    .parse::<u32>()
                    .map_err(|e| PolarError::InvalidInput(format!("bad spec_id: {e}")))?;
                json!(alpha_test(&mut m, spec_id)?)
            }
            "tess-mode" => {
                let parts: Vec<&str> = arg.unwrap_or("").split(':').collect();
                if parts.len() != 4 {
                    return Err(PolarError::InvalidInput(
                        "tess-mode expects prim:spacing:cw:point".to_owned(),
                    ));
                }
                let cw = parts[2] == "1" || parts[2] == "true";
                let point = parts[3] == "1" || parts[3] == "true";
                json!(tess_mode(&mut m, parts[0], parts[1], cw, point)?)
            }
            "retype-outputs" => {
                let locs = parse_u32_list(arg.unwrap_or(""))?;
                json!(retype_outputs(&mut m, &locs)?)
            }
            "dual-source" => json!(dual_source(&mut m)),
            "private-viewport-mask" => json!(private_viewport_mask(&mut m)?),
            "private-viewport-index" => json!(private_viewport_index(&mut m)?),
            "shuffle-lds" => {
                let shared_max = arg
                    .unwrap_or("32768")
                    .parse::<usize>()
                    .map_err(|e| PolarError::InvalidInput(format!("bad shared_max: {e}")))?;
                json!(shuffle_lds(&mut m, shared_max)?)
            }
            "hmma-lds" => {
                let keep = match arg {
                    Some(s) if !s.is_empty() => Some(
                        s.parse::<usize>()
                            .map_err(|e| PolarError::InvalidInput(format!("bad keep: {e}")))?,
                    ),
                    _ => None,
                };
                json!(hmma_lds(&mut m, keep, &mut scratch)?)
            }
            "tf-capture" => {
                let streams = parse_tf_streams(arg.unwrap_or("[]"))?;
                json!(tf_capture(&mut m, &streams)?)
            }
            "integer-only-inputs" => {
                let locs = integer_only_inputs(&m);
                let mut map = Map::new();
                for l in locs {
                    map.insert(l.to_string(), json!("uint"));
                }
                Value::Object(map)
            }
            "integer-only-inputs-bytes" => {
                let cur = m.to_bytes();
                match integer_only_inputs_bytes(&cur, &mut scratch) {
                    Some(locs) => {
                        let mut map = Map::new();
                        for l in locs {
                            map.insert(l.to_string(), json!("uint"));
                        }
                        Value::Object(map)
                    }
                    None => Value::Null,
                }
            }
            "block-rows" => {
                let vid = arg
                    .unwrap_or("0")
                    .parse::<u32>()
                    .map_err(|e| PolarError::InvalidInput(format!("bad vid: {e}")))?;
                let (rows, dyn_idx) = block_rows(&m, vid);
                json!({ "offsets": rows, "dynamic": dyn_idx })
            }
            "reflect" => {
                let res = resources(&m)?;
                let caps = capability_names(&m);
                let mut exts = m.exts.clone();
                exts.sort();
                exts.dedup();
                let iout: Vec<u32> = int_outputs(&m).into_iter().collect();
                let cout: Vec<u32> = const_written_outputs(&m).into_iter().collect();
                json!({
                    "model": m.model(),
                    "caps": caps,
                    "exts": exts,
                    "subgroup_used": subgroup_used(&m),
                    "workgroup_bytes": workgroup_bytes(&m),
                    "int_outputs": iout,
                    "const_written_outputs": cout,
                    "resources": res,
                })
            }
            other => {
                return Err(PolarError::InvalidInput(format!(
                    "spv-pass: unknown operation '{other}'"
                )));
            }
        };
        results.push(json!({ "op": name, "result": rval }));
    }

    let out_bytes = m.to_bytes();
    fs::write(out_path, &out_bytes)
        .map_err(|e| PolarError::io(format!("writing {}", out_path.display()), e))?;

    if let Some(mp) = meta_path {
        meta.insert("results".to_owned(), Value::Array(results));
        let json_str = serde_json::to_string_pretty(&Value::Object(meta))
            .map_err(|e| PolarError::InvalidInput(format!("serializing meta: {e}")))?;
        fs::write(mp, json_str)
            .map_err(|e| PolarError::io(format!("writing {}", mp.display()), e))?;
    }

    let _ = log;
    Ok(EXIT_OK)
}
