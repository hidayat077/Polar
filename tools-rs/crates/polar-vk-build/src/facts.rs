//! Translation query answer table (`shader_facts.tsv`) loader and formatter
//! (port of `dm/gfx/tools/dmsh_facts.py`).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use polar_core::{PolarError, Result};
use serde_json::Value;

/// Load `shader_facts.tsv` (`key -> JSON object`). Returns an empty map if the file does not exist.
pub fn load(path: impl AsRef<Path>) -> Result<BTreeMap<String, Value>> {
    let p = path.as_ref();
    if !p.exists() {
        return Ok(BTreeMap::new());
    }
    let text =
        fs::read_to_string(p).map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
    let mut out = BTreeMap::new();
    for line in text.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('\t') else {
            return Err(PolarError::InvalidInput(format!(
                "{}: malformed shader_facts.tsv line: {line:?}",
                p.display()
            )));
        };
        let parsed: Value = serde_json::from_str(v).map_err(|e| {
            PolarError::InvalidInput(format!("{}: invalid JSON for key {k}: {e}", p.display()))
        })?;
        out.insert(k.to_owned(), parsed);
    }
    Ok(out)
}

/// Format one `shader_facts.tsv` row (sorted keys, compact JSON, matching `dmsh_facts.py::row`).
pub fn format_row(key: &str, facts: &Value) -> Result<String> {
    let json = serde_json::to_string(facts)
        .map_err(|e| PolarError::InvalidInput(format!("serializing facts for {key}: {e}")))?;
    Ok(format!("{key}\t{json}\n"))
}
