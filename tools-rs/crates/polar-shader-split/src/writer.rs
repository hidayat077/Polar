//! Deterministic table assembly (`shader_map.tsv`, `shader_facts.tsv`, `shader_pairs.tsv`,
//! `pso_pairs.tsv`, `shader_files.tsv`) and streaming binary `pkg/<stage>_<group>.bin` writer
//! (port of `shader_split.py::split_tables` tail and `write_outputs`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use polar_core::cnmt::format_commas;
use polar_core::game::Game;
use polar_core::log::LogSink;
use polar_core::{PolarError, Result};
use serde_json::{json, Map, Value};

use crate::key::{
    le_u32, mesh_facts, nvn2_ctl, package_record, separable_pairs, stage_name, PairKind,
    ShaderEntry, EMPTY_RECORD,
};
use crate::resume::{CachedExtra, CachedResult};

/// One row of `shader_map.tsv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapRow {
    pub package: String,
    pub index: usize,
    pub stage_full: &'static str,
    pub key: String,
    pub source: String,
}

/// Complete deterministic outputs assembled from scan results before writing to disk.
pub struct SplitTables {
    pub keys: HashMap<String, ShaderEntry>,
    pub order: Vec<String>,
    pub rows: Vec<MapRow>,
    pub map: String,
    pub facts: String,
    pub pairs: String,
    pub pso: String,
    pub files: String,
    pub npairs: usize,
    pub bad: Vec<String>,
    pub summary: String,
}

/// Resolve the source group (second half of `pkg/<stage>_<group>.bin`) from a shader label.
pub fn group_of<'a>(label: &str, groups: &'a [(String, String)]) -> &'a str {
    if label.starts_with("main") {
        return "main";
    }
    for (pat, grp) in groups {
        if label.contains(pat.as_str()) {
            return grp.as_str();
        }
    }
    "other"
}

/// Canonical compact JSON serialization with recursively sorted object keys
/// (matching Python's `json.dumps(v, sort_keys=True, separators=(',', ':'))`).
pub fn canonical_json(v: &Value) -> String {
    let sorted = sort_json_value(v);
    serde_json::to_string(&sorted).unwrap_or_else(|_| "{}".to_owned())
}

fn sort_json_value(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                if let Some(val) = m.get(k) {
                    out.insert(k.clone(), sort_json_value(val));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sort_json_value).collect()),
        other => other.clone(),
    }
}

/// Assemble deterministic tables from ordered scan results (main first, then jobs, then `nvn_shdump`).
pub fn build_split_tables(
    game: &Game,
    results: Vec<CachedResult>,
    scanned_rels: &HashSet<String>,
    log: &LogSink,
) -> Result<SplitTables> {
    let groups = game.pairs("shader_groups")?;
    let note = game.get("shader_note")?;

    let mut bad: Vec<String> = Vec::new();
    let mut holding: Vec<String> = Vec::new();
    let mut holding_seen: HashSet<String> = HashSet::new();

    for r in &results {
        if let CachedExtra::Unreadable(why, count) = &r.extra {
            for _ in 0..*count {
                bad.push(why.clone());
            }
        }
        if (!r.uniq.is_empty() || !r.pairs.is_empty())
            && scanned_rels.contains(&r.rel)
            && holding_seen.insert(r.rel.clone())
        {
            holding.push(r.rel.clone());
        }
    }

    let mut keys: HashMap<String, ShaderEntry> = HashMap::new();
    let mut per_src: HashMap<String, usize> = HashMap::new();
    // Preserve first-appearance insertion order of groups for Python Counter.most_common() tie-break!
    let mut src_order: Vec<String> = Vec::new();
    let mut pairs_all: BTreeSet<PairKind> = BTreeSet::new();

    for r in results {
        pairs_all.extend(r.pairs);
        // Sort keys within each file result only as tie-breaker? Actually in Python a dict preserves
        // insertion order, and keys across jobs are unique per job; iterating r.uniq doesn't change
        // per_src totals or keys values, EXCEPT src_order if multiple groups appear in one file.
        // Sorting by where_label keeps src_order 100% deterministic across HashMap random seeds!
        let mut entries: Vec<(String, ShaderEntry)> = r.uniq.into_iter().collect();
        entries.sort_by(|a, b| a.1.where_label.cmp(&b.1.where_label).then(a.0.cmp(&b.0)));

        for (key, v) in entries {
            if let Some(old) = keys.get(&key) {
                if old.sig != v.sig {
                    return Err(PolarError::InvalidInput(format!(
                        "key {key} is the same but the control section or code area differs ({} / {})",
                        v.where_label, old.where_label
                    )));
                }
                if old.where_label.starts_with("/aoc/") && !v.where_label.starts_with("/aoc/") {
                    let old_g = group_of(&old.where_label, &groups).to_owned();
                    if let Some(c) = per_src.get_mut(&old_g) {
                        *c = c.saturating_sub(1);
                    }
                    let new_g = group_of(&v.where_label, &groups).to_owned();
                    if !per_src.contains_key(&new_g) {
                        src_order.push(new_g.clone());
                    }
                    *per_src.entry(new_g).or_insert(0) += 1;
                    keys.insert(key, v);
                }
                continue;
            }
            let g = group_of(&v.where_label, &groups).to_owned();
            if !per_src.contains_key(&g) {
                src_order.push(g.clone());
            }
            *per_src.entry(g).or_insert(0) += 1;
            keys.insert(key, v);
        }
    }

    let mut normal_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    let mut prog_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    let mut mesh_pairs: BTreeSet<PairKind> = BTreeSet::new();

    for pk in pairs_all {
        match pk {
            PairKind::Normal(a, b) => {
                normal_pairs.insert((a, b));
            }
            PairKind::Prog(a, b) => {
                prog_pairs.insert((a, b));
            }
            PairKind::Mesh(_, _) | PairKind::Task(_, _) => {
                mesh_pairs.insert(pk);
            }
        }
    }

    let (sp, cover) = separable_pairs(&keys);
    if !cover.is_empty() {
        let vs_cnt: HashSet<&str> = sp.iter().map(|(v, _)| v.as_str()).collect();
        let _ = log.emit_line(&format!(
            "single-stage programs: {} vertex shaders are paired with a cover of {} pixel shader(s) ({})",
            format_commas(vs_cnt.len() as u64),
            cover.len(),
            cover.join(" ")
        ));
    }
    normal_pairs.extend(sp);

    let mut order: Vec<String> = keys.keys().cloned().collect();
    order.sort_by(|ka, kb| {
        let ea = &keys[ka];
        let eb = &keys[kb];
        let ga = group_of(&ea.where_label, &groups);
        let gb = group_of(&eb.where_label, &groups);
        (ga, ea.where_label.as_str(), ka.as_str()).cmp(&(gb, eb.where_label.as_str(), kb.as_str()))
    });

    for key in &order {
        if let Some(prob) = keys[key].problem {
            return Err(PolarError::InvalidInput(format!("key {key}: {prob}")));
        }
    }

    let mut recs: HashMap<String, usize> = HashMap::new();
    let mut rows: Vec<MapRow> = Vec::with_capacity(order.len());
    let mut facts: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut stat: BTreeMap<&'static str, usize> = BTreeMap::new();

    for key in &order {
        let ent = &keys[key];
        let name = format!("{}_{}.bin", ent.stage, group_of(&ent.where_label, &groups));
        let idx = *recs.get(&name).unwrap_or(&0);
        recs.insert(name.clone(), idx + 1);
        *stat.entry(ent.stage).or_insert(0) += 1;
        rows.push(MapRow {
            package: name,
            index: idx,
            stage_full: stage_name(ent.stage),
            key: key.clone(),
            source: ent.where_label.clone(),
        });

        if ent.stage == "cs" {
            let (at_tg, at_sh) = if nvn2_ctl(&ent.ctl) {
                (0x58usize, 0x64usize)
            } else {
                (0x748usize, 0x754usize)
            };
            let x = le_u32(&ent.ctl, at_tg).unwrap_or(0);
            let y = le_u32(&ent.ctl, at_tg + 4).unwrap_or(0);
            let z = le_u32(&ent.ctl, at_tg + 8).unwrap_or(0);
            let sh = le_u32(&ent.ctl, at_sh).unwrap_or(0);
            if x == 0 || y == 0 || z == 0 {
                return Err(PolarError::InvalidInput(format!(
                    "compute shader {key}: control +{at_tg:#x} thread group is 0 ({})",
                    ent.where_label
                )));
            }
            let shared_aligned = (sh.saturating_add(15) / 16) * 16;
            let mut obj = Map::new();
            obj.insert("local".to_owned(), json!([x, y, z]));
            obj.insert("shared".to_owned(), json!(shared_aligned));
            facts.insert(key.clone(), obj);
        }
        if ent.stage == "ts" || ent.stage == "ms" {
            let (mf, warnings) =
                mesh_facts(key, ent.stage, &ent.ctl, &ent.code, &keys, &mesh_pairs);
            for w in warnings {
                let _ = log.emit_red(&w);
            }
            if let Value::Object(obj) = mf {
                facts.insert(key.clone(), obj);
            }
        }
    }

    let kinds_checks: [(&str, bool); 14] = [
        (
            "BNSH / BAHS",
            rows.iter()
                .any(|r| r.source.contains("#BNSH@") || r.source.contains("#BAHS@")),
        ),
        (
            "Unity Shader",
            rows.iter().any(|r| {
                r.source.contains("#var")
                    && !r.source.contains("#RFX#")
                    && !r.source.contains("#PMAP@")
                    && !r.source.contains("#BNSH@")
                    && !r.source.contains("#MSHD#")
                    && !r.source.contains("#SDF#")
                    && !r.source.contains("#GLSLC@")
                    && !r.source.contains("#SNVN@")
                    && !r.source.contains("#BSHD#")
            }),
        ),
        (
            "Larian BSHD",
            rows.iter().any(|r| r.source.contains("#BSHD#")),
        ),
        (
            "Remedy RFX",
            rows.iter().any(|r| r.source.contains("#RFX#")),
        ),
        (
            "Retro Studios SNVN",
            rows.iter().any(|r| r.source.contains("#SNVN@")),
        ),
        ("phx PMAP", rows.iter().any(|r| r.source.contains("#PMAP@"))),
        ("MSHD", rows.iter().any(|r| r.source.contains("#MSHD#"))),
        ("GLSLC", rows.iter().any(|r| r.source.contains("#GLSLC@"))),
        (
            "RE Engine SDF",
            rows.iter().any(|r| r.source.contains("#SDF#")),
        ),
        (
            "MT Framework SPK",
            rows.iter().any(|r| r.source.contains("#MTSPK@")),
        ),
        (
            "MonoGame MGFX",
            rows.iter().any(|r| r.source.contains("#MGFX@")),
        ),
        (
            "PlatinumGames shader objects",
            rows.iter().any(|r| r.source.contains("#PGSO")),
        ),
        (
            "Snowdrop shader objects",
            rows.iter().any(|r| r.source.contains("#SNOWDROP@")),
        ),
        ("Needle", rows.iter().any(|r| r.source.contains("#NEEDLE@"))),
    ];
    let mut kinds_list: Vec<&str> = kinds_checks
        .iter()
        .filter_map(|&(label, hit)| hit.then_some(label))
        .collect();
    if rows.iter().any(|r| r.source.contains("#UE")) {
        kinds_list.push("Unreal Engine shader code archives");
    }
    let kinds = kinds_list.join(" / ");

    let mut tmap = format!(
        "# kind: evidence  {note} ({kinds} in RomFS + main) → control section + code area keys (dm/gfx/tools/shader_split.py)\n\
         # column 5 records where each key first appears; no PC shader pairing supplied\n\
         package\tindex\tstage\tdm_ctl_sha16\tsource\n"
    );
    for r in &rows {
        use std::fmt::Write as _;
        let _ = writeln!(
            tmap,
            "{}\t{}\t{}\t{}\t{}",
            r.package, r.index, r.stage_full, r.key, r.source
        );
    }

    // Merge hand-written manual facts (`shader_facts_manual.tsv`) over generated facts.
    let manual_path = game.table("shader_facts_manual.tsv");
    if manual_path.is_file() {
        let manual_text = fs::read_to_string(&manual_path)
            .map_err(|e| PolarError::io(format!("reading {}", manual_path.display()), e))?;
        for ln in manual_text.lines() {
            if !ln.trim().is_empty() && !ln.starts_with('#') {
                if let Some((k, v_str)) = ln.split_once('\t') {
                    let parsed: Value = serde_json::from_str(v_str).map_err(|e| {
                        PolarError::InvalidInput(format!(
                            "{}: invalid JSON for {k}: {e}",
                            manual_path.display()
                        ))
                    })?;
                    if let Value::Object(m) = parsed {
                        let slot = facts.entry(k.to_owned()).or_default();
                        for (mk, mv) in m {
                            slot.insert(mk, mv);
                        }
                    }
                }
            }
        }
    }

    let mut tfacts = "# Answer table for translation queries (generated by dm/gfx/tools/shader_split.py, do not edit): key <TAB> fact JSON. No PC shader pairing supplied: only the thread group / shared memory of compute shaders (taken from the control section); other queries get the translator defaults\n".to_owned();
    for (k, obj) in &facts {
        tfacts.push_str(k);
        tfacts.push('\t');
        tfacts.push_str(&canonical_json(&Value::Object(obj.clone())));
        tfacts.push('\n');
    }

    let mut tpairs = "# kind: evidence  vertex / pixel shader pairs within BNSH variations (generated by dm/gfx/tools/shader_split.py, do not edit): vertex key <TAB> pixel key\n".to_owned();
    for (a, b) in &normal_pairs {
        tpairs.push_str(a);
        tpairs.push('\t');
        tpairs.push_str(b);
        tpairs.push('\n');
    }

    let mut tpso = "# kind: evidence  supplemental vertex / pixel shader pairs (BAHS program variations and legacy Unity pass-input covers) for vertex output padding and the pipeline prebuild (generated by dm/gfx/tools/shader_split.py, do not edit): vertex key <TAB> pixel key\n".to_owned();
    for (a, b) in prog_pairs.difference(&normal_pairs) {
        tpso.push_str(a);
        tpso.push('\t');
        tpso.push_str(b);
        tpso.push('\n');
    }

    let mut tfiles = "# kind: evidence  the RomFS files the split found shaders in, first appearances or not (generated by dm/gfx/tools/shader_split.py with DM_SPLIT_FILES, do not edit): the targeted split reads these and the files shader_map.tsv names\n".to_owned();
    for rel in &holding {
        tfiles.push_str(rel);
        tfiles.push('\n');
    }

    let stage_summary = stat
        .iter()
        .map(|(&s, &n)| format!("{} {n}", stage_name(s)))
        .collect::<Vec<_>>()
        .join(", ");
    let mut src_counts: Vec<(String, usize, usize)> = src_order
        .into_iter()
        .enumerate()
        .map(|(ord, g)| {
            let n = *per_src.get(&g).unwrap_or(&0);
            (g, n, ord)
        })
        .collect();
    src_counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.2.cmp(&b.2)));
    let src_summary = src_counts
        .into_iter()
        .map(|(g, n, _)| format!("{g} {n}"))
        .collect::<Vec<_>>()
        .join(", ");

    let summary = format!(
        "shaders: {} ({stage_summary}); sources {src_summary}; compute shader answers {} rows",
        rows.len(),
        facts.len()
    );

    Ok(SplitTables {
        keys,
        order,
        rows,
        map: tmap,
        facts: tfacts,
        pairs: tpairs,
        pso: tpso,
        files: tfiles,
        npairs: normal_pairs.len(),
        bad,
        summary,
    })
}

/// Write `pkg/*.bin`, optional `pkg/selected.txt`, and all requested `.tsv` tables.
#[allow(clippy::too_many_arguments)]
pub fn write_outputs(
    t: &SplitTables,
    pkg: &Path,
    map_out: &Path,
    facts_out: &Path,
    pairs_out: Option<&Path>,
    pso_out: Option<&Path>,
    files_out: Option<&Path>,
    keep: Option<&HashSet<String>>,
    log: &LogSink,
) -> Result<()> {
    if !t.bad.is_empty() {
        log.emit_red(&format!(
            "{} file(s) could not be read, their shaders are left out (first: {})",
            t.bad.len(),
            t.bad[0]
        ))?;
    }
    for why in &t.bad {
        log.emit_line(&format!("unreadable: {why}"))?;
    }

    fs::create_dir_all(pkg)
        .map_err(|e| PolarError::io(format!("creating {}", pkg.display()), e))?;
    for ent in
        fs::read_dir(pkg).map_err(|e| PolarError::io(format!("reading {}", pkg.display()), e))?
    {
        let ent = ent.map_err(|e| PolarError::io("reading pkg dir entry", e))?;
        let p = ent.path();
        if p.extension().and_then(|e| e.to_str()) == Some("bin") {
            fs::remove_file(&p)
                .map_err(|e| PolarError::io(format!("removing {}", p.display()), e))?;
        }
    }

    let mut outs: HashMap<String, BufWriter<File>> = HashMap::new();
    let mut kept_count: u64 = 0;
    for (row, key) in t.rows.iter().zip(t.order.iter()) {
        let ent = &t.keys[key];
        let writer = match outs.get_mut(&row.package) {
            Some(w) => w,
            None => {
                let p = pkg.join(&row.package);
                let f = File::create(&p)
                    .map_err(|e| PolarError::io(format!("creating {}", p.display()), e))?;
                outs.entry(row.package.clone())
                    .or_insert_with(|| BufWriter::with_capacity(256 * 1024, f))
            }
        };
        if ent.kept {
            let rec = package_record(&ent.ctl, &ent.code);
            writer
                .write_all(&rec)
                .map_err(|e| PolarError::io(format!("writing {}", row.package), e))?;
            kept_count += 1;
        } else {
            writer
                .write_all(&EMPTY_RECORD)
                .map_err(|e| PolarError::io(format!("writing {}", row.package), e))?;
        }
    }
    for (name, mut w) in outs {
        w.flush()
            .map_err(|e| PolarError::io(format!("flushing {name}"), e))?;
    }

    let sel = pkg.join("selected.txt");
    if let Some(ks) = keep {
        let mut sorted: Vec<&str> = ks.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        let mut body = String::with_capacity(sorted.len() * 17);
        for k in sorted {
            body.push_str(k);
            body.push('\n');
        }
        fs::write(&sel, body)
            .map_err(|e| PolarError::io(format!("writing {}", sel.display()), e))?;
        log.emit_line(&format!(
            "package: the code of {} of {} shaders (DM_SPLIT_SELECTED: the profile's shader_seen.tsv and their pixel shaders); the others are empty records",
            format_commas(kept_count),
            format_commas(t.rows.len() as u64)
        ))?;
    } else if sel.exists() {
        fs::remove_file(&sel)
            .map_err(|e| PolarError::io(format!("removing {}", sel.display()), e))?;
    }

    let tables_to_write: [(Option<&Path>, &str); 5] = [
        (Some(map_out), &t.map),
        (Some(facts_out), &t.facts),
        (pairs_out, &t.pairs),
        (pso_out, &t.pso),
        (files_out, &t.files),
    ];
    for (path_opt, text) in tables_to_write {
        if let Some(p) = path_opt {
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)
                        .map_err(|e| PolarError::io(format!("creating {}", parent.display()), e))?;
                }
            }
            fs::write(p, text.as_bytes())
                .map_err(|e| PolarError::io(format!("writing {}", p.display()), e))?;
        }
    }

    if pairs_out.is_some() {
        log.emit_line(&format!("{}; variation pairs {}", t.summary, t.npairs))?;
    } else {
        log.emit_line(&t.summary)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_json_sorts_keys_compact() {
        let v = json!({"shared": 64, "local": [32, 1, 1]});
        assert_eq!(canonical_json(&v), r#"{"local":[32,1,1],"shared":64}"#);
    }

    #[test]
    fn group_of_matches_first_rule_and_main() {
        let groups = vec![
            ("/Shader/".to_owned(), "shader".to_owned()),
            ("/".to_owned(), "all".to_owned()),
        ];
        assert_eq!(group_of("main", &groups), "main");
        assert_eq!(group_of("main@v327680", &groups), "main");
        assert_eq!(group_of("/Shader/a.bnsh", &groups), "shader");
        assert_eq!(group_of("/Model/a.bin", &groups), "all");
        assert_eq!(group_of("other", &groups), "other");
    }
}
