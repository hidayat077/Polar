//! Android shader library capability & readiness summary (port of `dm/tools/library_caps.py`).

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use polar_core::{LogSink, PolarError, Result, EXIT_OK};
use serde_json::Value;

/// SPIR-V capability -> Vulkan readiness feature/note mapping (`library_caps.py::FEATURE`).
pub const FEATURES: &[(&str, &str)] = &[
    ("Geometry", "feature.geometryShader"),
    ("Tessellation", "feature.tessellationShader"),
    ("DrawParameters", "feature.shaderDrawParameters"),
    (
        "StorageImageWriteWithoutFormat",
        "feature.shaderStorageImageWriteWithoutFormat",
    ),
    (
        "StorageImageReadWithoutFormat",
        "feature.shaderStorageImageReadWithoutFormat",
    ),
    ("Int64", "feature.shaderInt64"),
    (
        "PhysicalStorageBufferAddresses",
        "feature.bufferDeviceAddress",
    ),
    ("Float64", "feature.shaderFloat64"),
    (
        "GroupNonUniformBallot",
        "subgroup ballot (not a feature row)",
    ),
    (
        "GroupNonUniformShuffle",
        "subgroup shuffle (not a feature row)",
    ),
    ("GroupNonUniformVote", "subgroup vote (not a feature row)"),
];

fn feature_desc(cap: &str) -> Option<&'static str> {
    FEATURES.iter().find(|&&(k, _)| k == cap).map(|&(_, v)| v)
}

/// Ordered counter preserving first-insertion order (matches Python `collections.Counter` dict formatting).
struct OrderedCounter<K: Eq + std::hash::Hash + Clone> {
    order: Vec<K>,
    counts: HashMap<K, usize>,
}

impl<K: Eq + std::hash::Hash + Clone> OrderedCounter<K> {
    fn new() -> Self {
        Self {
            order: Vec::new(),
            counts: HashMap::new(),
        }
    }

    fn inc(&mut self, key: K) {
        if let Some(c) = self.counts.get_mut(&key) {
            *c += 1;
        } else {
            self.order.push(key.clone());
            self.counts.insert(key, 1);
        }
    }

    fn iter(&self) -> impl Iterator<Item = (&K, usize)> {
        self.order
            .iter()
            .filter_map(|k| self.counts.get(k).map(|&c| (k, c)))
    }
}

fn py_str_opt(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => "None".to_owned(),
        Some(other) => other.to_string(),
    }
}

fn format_py_stage_key(v: &Option<String>) -> String {
    match v {
        Some(s) => format!("'{s}'"),
        None => "None".to_owned(),
    }
}

/// Compute the capability summary lines for `<folder>/index.json` matching `library_caps.py` verbatim.
pub fn summarize_folder(folder: &Path) -> Result<Vec<String>> {
    let idx_path = folder.join("index.json");
    let text = fs::read_to_string(&idx_path)
        .map_err(|e| PolarError::io(format!("reading {}", idx_path.display()), e))?;
    let root: Value = serde_json::from_str(&text)
        .map_err(|e| PolarError::InvalidInput(format!("parsing {}: {e}", idx_path.display())))?;
    let mods = root
        .get("shaders")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            PolarError::InvalidInput(format!("{}: missing 'shaders' object", idx_path.display()))
        })?;

    // Note: serde_json::Map without preserve_order is BTreeMap-backed, which sorts shader keys;
    // Python's index.json is written with sorted keys (from `vk_android_build.py`), so iteration order matches!
    let mut caps: OrderedCounter<String> = OrderedCounter::new();
    let mut stages: OrderedCounter<Option<String>> = OrderedCounter::new();
    let mut shared: OrderedCounter<u64> = OrderedCounter::new();
    let mut mesh = 0usize;

    for m in mods.values() {
        let st = m.get("stage").and_then(Value::as_str).map(str::to_owned);
        stages.inc(st);
        if let Some(arr) = m.get("caps").and_then(Value::as_array) {
            for c in arr.iter().filter_map(Value::as_str) {
                if feature_desc(c).is_some() {
                    caps.inc(c.to_owned());
                }
            }
        }
        let s = m.get("shared").and_then(Value::as_u64).unwrap_or(0);
        if s > 16384 {
            shared.inc(s);
        }
        let is_mesh = match m.get("mesh") {
            Some(Value::Bool(b)) => *b,
            Some(Value::Number(n)) => n.as_u64().unwrap_or(0) != 0,
            Some(Value::Object(o)) => !o.is_empty(),
            Some(Value::Array(a)) => !a.is_empty(),
            Some(Value::String(s)) => !s.is_empty(),
            _ => false,
        };
        if is_mesh {
            mesh += 1;
        }
    }

    let stages_fmt = {
        let items: Vec<String> = stages
            .iter()
            .map(|(k, v)| format!("{}: {v}", format_py_stage_key(k)))
            .collect();
        format!("{{{}}}", items.join(", "))
    };
    let vk_chain = py_str_opt(root.get("vk_chain"));
    let game_id = py_str_opt(root.get("game"));

    let mut lines = Vec::new();
    lines.push(format!(
        "{} modules; stages {stages_fmt}; library {vk_chain}, game {game_id}",
        mods.len()
    ));

    // Python: `sorted(caps.items(), key=lambda x: -x[1])` (stable sort preserving insertion order on ties)
    let mut cap_vec: Vec<(String, usize)> = caps.iter().map(|(k, v)| (k.clone(), v)).collect();
    cap_vec.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (c, n) in cap_vec {
        if let Some(desc) = feature_desc(&c) {
            lines.push(format!("  {n:6}  {c:34} -> {desc}"));
        }
    }

    let shared_fmt = if shared.order.is_empty() {
        "none".to_owned()
    } else {
        let items: Vec<String> = shared.iter().map(|(k, v)| format!("{k}: {v}")).collect();
        format!("{{{}}}", items.join(", "))
    };
    lines.push(format!(
        "  max shared memory over Vulkan's minimum of 16384: {shared_fmt}; mesh / task programs: {mesh}"
    ));
    Ok(lines)
}

/// CLI entrypoint compatible with `dm/tools/library_caps.py`.
pub fn run_cli(args: &[String], log: &LogSink) -> Result<i32> {
    if args.len() != 1 {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool library-caps <library folder v-<VK chain>>".to_owned(),
        ));
    }
    for line in summarize_folder(Path::new(&args[0]))? {
        log.emit_line(&line)?;
    }
    Ok(EXIT_OK)
}
