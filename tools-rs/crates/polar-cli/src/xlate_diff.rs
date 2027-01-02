// SPDX-License-Identifier: MIT
//! Differential oracle harness (`polar-tool xlate-diff`) comparing reference C# `dmsh_xlate`
//! outputs against candidate (`polar-xlate`, another translator, or C# itself) across three gates:
//!
//! - **Tier 1 (Validity & Metadata):** matching per-shader exit status, `spirv-val` (`vulkan1.3`)
//!   zero errors on `.spv` (and `.reader.spv`), and 100% identical `res.json` (including `notes`).
//! - **Tier 2 (Post-`polar-spv` Equivalence):** full `polar-spv` + `polar-vk-build::reflect`
//!   pipeline producing identical variants (`base`, `uint`, `uint_mixed`, `dual`, `shuffle_lds`,
//!   `tf`), `dmsh_vk.lib` binding tables, capabilities, extensions, IO masks, and flags, with
//!   every post-`polar-spv` variant passing `spirv-val`.
//! - **Tier 3 (Bit-Exact SPIR-V):** byte-identical SHA-256 for `.spv` (and `.reader.spv`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use polar_core::{EnvOverlay, LogSink, PolarError, Result, EXIT_ERR, EXIT_OK};
use polar_spv as spv;
use polar_vk_build::{
    abi::{DmshAbi, VkAbi, KIND_IMG_POOL},
    borrowed::hex_lower,
    chain,
    ffi::{SpirvValidator, ValidatorHandle, XlateRunner},
    reflect::{
        classify, dim_byte, drv_reads, facts_of, place, ps_variants, storage_slots, BindingRecord,
    },
};
use polar_xlate::{
    translate_job_in_memory_profiled_with_scratch, translate_job_in_memory_with_scratch, XlateJob,
    XlatePhaseTimes, XlateScratch,
};
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

/// Environment variable pointing to the reference C# translator (`dmsh_xlate`, `dmsh_xlate.dll`,
/// or `libdmsh_xlate.so`) for differential oracle verification.
pub const ENV_XLATE_ORACLE: &str = "POLAR_XLATE_ORACLE";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CandidateMode {
    /// Run pure-Rust `polar-xlate` in-memory.
    Rust,
    /// Run the C# oracle a second time in an isolated temp dir (C# vs C# smoke test).
    Oracle,
    /// Run an external translator binary/DLL/shared library.
    Program(String),
    /// Compare against pre-computed files in a directory.
    Dir(PathBuf),
}

#[derive(Debug, Clone)]
pub struct XlateDiffArgs {
    pub jobs_path: PathBuf,
    pub oracle: Option<String>,
    pub oracle_dir: Option<PathBuf>,
    pub candidate: CandidateMode,
    pub out_dir: Option<PathBuf>,
    pub save_candidate_dir: Option<PathBuf>,
    pub strict_tier3: bool,
    pub no_val: bool,
    pub profile: bool,
    pub profile_out: Option<PathBuf>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct BindingSignature {
    pub set: u8,
    pub binding: u16,
    pub kind: String,
    pub desc: u32,
    pub count: u32,
    pub reg: Option<i32>,
    pub off: u32,
    pub skind: Option<String>,
    pub sreg: Option<i32>,
    pub soff: Option<u32>,
    pub flags: u8,
    pub dim_byte: u8,
    pub bytes: Option<u32>,
}

impl BindingSignature {
    fn from_record(rec: &BindingRecord, vk: &VkAbi) -> Self {
        Self {
            set: rec.set,
            binding: rec.binding,
            kind: rec.kind.clone(),
            desc: rec.desc,
            count: rec.count,
            reg: rec.reg,
            off: rec.off,
            skind: rec.skind.clone(),
            sreg: rec.sreg,
            soff: rec.soff,
            flags: rec.flags,
            dim_byte: dim_byte(rec.dim.as_ref(), vk),
            bytes: rec.bytes,
        }
    }
}

/// Complete post-`polar-spv` signature for Tier 2 equivalence checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tier2Signature {
    pub variants: Vec<u8>,
    pub flags: u16,
    pub uint_mask: u8,
    pub caps: Vec<String>,
    pub exts: Vec<String>,
    pub vin: Vec<(u32, u8)>,
    pub fout: Vec<(u32, u8)>,
    pub hmma_fns: Vec<String>,
    pub drv_reads: Vec<(String, Vec<u32>, bool)>,
    pub bindings: Vec<BindingSignature>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShaderDiffReport {
    pub key: String,
    pub stage: String,
    pub oracle_ok: bool,
    pub candidate_ok: bool,
    pub tier1_ok: bool,
    pub tier2_ok: bool,
    pub tier3_ok: bool,
    pub oracle_sha256: Option<String>,
    pub candidate_sha256: Option<String>,
    pub oracle_reader_sha256: Option<String>,
    pub candidate_reader_sha256: Option<String>,
    pub tier1_diffs: Vec<String>,
    pub tier2_diffs: Vec<String>,
    pub tier3_diffs: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiffSummary {
    pub total: usize,
    pub tier1_pass: usize,
    pub tier2_pass: usize,
    pub tier3_pass: usize,
    pub strict_tier3: bool,
    pub shaders: Vec<ShaderDiffReport>,
}

impl DiffSummary {
    pub fn passed(&self) -> bool {
        self.tier1_pass == self.total
            && self.tier2_pass == self.total
            && (!self.strict_tier3 || self.tier3_pass == self.total)
    }
}

#[derive(Debug)]
struct RunArtifacts {
    dir: PathBuf,
    _temp: Option<TempDir>,
    batch_rc: i32,
    per_key_err: BTreeMap<String, String>,
}

pub fn cmd_xlate_diff(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        print_usage(log)?;
        return Ok(EXIT_OK);
    }

    let parsed = parse_args(args, env)?;
    if parsed.profile && parsed.oracle.is_none() && parsed.oracle_dir.is_none() {
        return run_profile_mode(&parsed, log);
    }

    let summary = run_xlate_diff(&parsed, env, log)?;

    log.emit_line(&format!(
        "xlate-diff: {} shaders | tier1: {}/{} | tier2: {}/{} | tier3: {}/{} (strict_tier3={})",
        summary.total,
        summary.tier1_pass,
        summary.total,
        summary.tier2_pass,
        summary.total,
        summary.tier3_pass,
        summary.total,
        summary.strict_tier3
    ))?;

    for s in &summary.shaders {
        if !s.tier1_ok {
            log.emit_line(&format!(
                "  [TIER1 FAIL] {} ({}): {}",
                s.key,
                s.stage,
                s.tier1_diffs.join("; ")
            ))?;
        } else if !s.tier2_ok {
            log.emit_line(&format!(
                "  [TIER2 FAIL] {} ({}): {}",
                s.key,
                s.stage,
                s.tier2_diffs.join("; ")
            ))?;
        } else if !s.tier3_ok && parsed.strict_tier3 {
            log.emit_line(&format!(
                "  [TIER3 DIFF] {} ({}): {}",
                s.key,
                s.stage,
                s.tier3_diffs.join("; ")
            ))?;
        }
    }

    if let Some(ref out_dir) = parsed.out_dir {
        write_reports(out_dir, &summary)?;
    }

    if parsed.profile {
        let _ = run_profile_mode(&parsed, log)?;
    }

    Ok(if summary.passed() { EXIT_OK } else { EXIT_ERR })
}

fn print_usage(log: &LogSink) -> Result<()> {
    log.emit_line("Usage: polar-tool xlate-diff <jobs.json> [options]")?;
    log.emit_line("Options:")?;
    log.emit_line(
        "  --oracle <path>         Reference C# translator (default: env POLAR_XLATE_ORACLE)",
    )?;
    log.emit_line("  --oracle-dir <dir>      Pre-computed oracle output directory (<key>.spv + <key>.res.json)")?;
    log.emit_line("  --candidate <mode>      Candidate: rust (default) | oracle | <path>")?;
    log.emit_line("  --candidate-dir <dir>   Pre-computed candidate output directory")?;
    log.emit_line(
        "  --out <dir>             Write summary.json, diffs.tsv, and diverging .spv pairs",
    )?;
    log.emit_line(
        "  --strict-tier3          Fail with exit code 1 on any Tier 3 SHA-256 mismatch",
    )?;
    log.emit_line("  --no-val                Skip spirv-val checks")?;
    log.emit_line(
        "  --profile               Measure per-phase polar-xlate timings (oracle optional)",
    )?;
    log.emit_line("  --profile-out <file>    Write Markdown profile report to <file>")?;
    log.emit_line("  --limit <n>             Profile only the first <n> shaders")?;
    Ok(())
}

pub fn parse_args(args: &[String], env: &EnvOverlay) -> Result<XlateDiffArgs> {
    let mut jobs_path: Option<PathBuf> = None;
    let mut oracle: Option<String> = None;
    let mut oracle_dir: Option<PathBuf> = None;
    let mut candidate: Option<CandidateMode> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut save_candidate_dir: Option<PathBuf> = None;
    let mut strict_tier3 = false;
    let mut no_val = false;
    let mut profile = false;
    let mut profile_out: Option<PathBuf> = None;
    let mut limit: Option<usize> = None;

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--oracle" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| {
                    PolarError::InvalidInput("--oracle requires a path".to_owned())
                })?;
                oracle = Some(v.clone());
            }
            "--oracle-dir" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| {
                    PolarError::InvalidInput("--oracle-dir requires a directory".to_owned())
                })?;
                oracle_dir = Some(PathBuf::from(v));
            }
            "--candidate" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| {
                    PolarError::InvalidInput("--candidate requires rust|oracle|<path>".to_owned())
                })?;
                candidate = Some(match v.as_str() {
                    "rust" => CandidateMode::Rust,
                    "oracle" => CandidateMode::Oracle,
                    other => CandidateMode::Program(other.to_owned()),
                });
            }
            "--candidate-dir" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| {
                    PolarError::InvalidInput("--candidate-dir requires a directory".to_owned())
                })?;
                candidate = Some(CandidateMode::Dir(PathBuf::from(v)));
            }
            "--out" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| {
                    PolarError::InvalidInput("--out requires a directory".to_owned())
                })?;
                out_dir = Some(PathBuf::from(v));
            }
            "--save-candidate" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| {
                    PolarError::InvalidInput("--save-candidate requires a directory".to_owned())
                })?;
                save_candidate_dir = Some(PathBuf::from(v));
            }
            "--strict-tier3" => strict_tier3 = true,
            "--no-val" => no_val = true,
            "--profile" => profile = true,
            "--profile-out" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| {
                    PolarError::InvalidInput("--profile-out requires a file path".to_owned())
                })?;
                profile_out = Some(PathBuf::from(v));
                profile = true;
            }
            "--limit" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| {
                    PolarError::InvalidInput("--limit requires a positive integer".to_owned())
                })?;
                let n = v
                    .parse::<usize>()
                    .map_err(|e| PolarError::InvalidInput(format!("invalid --limit {v:?}: {e}")))?;
                limit = Some(n);
            }
            flag if flag.starts_with('-') => {
                return Err(PolarError::InvalidInput(format!(
                    "xlate-diff: unknown option {flag:?}"
                )));
            }
            pos => {
                if jobs_path.is_some() {
                    return Err(PolarError::InvalidInput(format!(
                        "xlate-diff: unexpected positional argument {pos:?}"
                    )));
                }
                jobs_path = Some(PathBuf::from(pos));
            }
        }
        i += 1;
    }

    let jobs_path = jobs_path.ok_or_else(|| {
        PolarError::InvalidInput("xlate-diff: missing <jobs.json> argument".to_owned())
    })?;

    if oracle.is_none() && oracle_dir.is_none() && !profile {
        oracle = env.get_non_empty(ENV_XLATE_ORACLE).map(str::to_owned);
    }

    let candidate = candidate.unwrap_or(CandidateMode::Rust);

    if oracle_dir.is_none() && oracle.is_none() && !profile {
        return Err(PolarError::InvalidInput(format!(
            "xlate-diff: no oracle configured; set {ENV_XLATE_ORACLE}, pass --oracle <path>, or pass --oracle-dir <dir>"
        )));
    }

    if matches!(candidate, CandidateMode::Oracle) && oracle.is_none() {
        return Err(PolarError::InvalidInput(format!(
            "xlate-diff: --candidate oracle requires --oracle <path> or {ENV_XLATE_ORACLE}"
        )));
    }

    Ok(XlateDiffArgs {
        jobs_path,
        oracle,
        oracle_dir,
        candidate,
        out_dir,
        save_candidate_dir,
        strict_tier3,
        no_val,
        profile,
        profile_out,
        limit,
    })
}

fn load_jobs(jobs_path: &Path) -> Result<Vec<Map<String, Value>>> {
    let jobs_text = fs::read_to_string(jobs_path)
        .map_err(|e| PolarError::io(format!("reading {}", jobs_path.display()), e))?;
    let jobs_val: Value = serde_json::from_str(&jobs_text)
        .map_err(|e| PolarError::InvalidInput(format!("parsing {}: {e}", jobs_path.display())))?;
    let jobs = jobs_val
        .as_array()
        .ok_or_else(|| PolarError::InvalidInput("jobs.json must be a JSON array".to_owned()))?;

    let mut parsed_jobs: Vec<Map<String, Value>> = Vec::with_capacity(jobs.len());
    for (idx, item) in jobs.iter().enumerate() {
        let obj = item.as_object().ok_or_else(|| {
            PolarError::InvalidInput(format!("jobs.json[{idx}] must be a JSON object"))
        })?;
        if !obj
            .get("key")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            return Err(PolarError::InvalidInput(format!(
                "jobs.json[{idx}] missing non-empty string 'key'"
            )));
        }
        if !obj
            .get("stage")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            return Err(PolarError::InvalidInput(format!(
                "jobs.json[{idx}] missing non-empty string 'stage'"
            )));
        }
        parsed_jobs.push(obj.clone());
    }
    Ok(parsed_jobs)
}

#[derive(Debug, Default, Clone, Serialize)]
struct StageProfile {
    count: u64,
    total_ns: u64,
    decode_cfg_ns: u64,
    emit_ir_ns: u64,
    ssa_ns: u64,
    opt_transforms_ns: u64,
    structuring_ast_opt_ns: u64,
    spv_codegen_ns: u64,
    res_json_build_ns: u64,
    spv_words: u64,
}

#[derive(Debug, Clone, Serialize)]
struct SlowShaderEntry {
    key: String,
    stage: String,
    code_bytes: usize,
    spv_words: usize,
    total_ms: f64,
    dominant_phase: String,
    dominant_pct: f64,
    pass2: bool,
    softfloat64: bool,
}

#[derive(Debug, Serialize)]
struct XlateProfileReport {
    jobs_path: String,
    shaders_total: usize,
    shaders_ok: usize,
    shaders_err: usize,
    wall_ms: f64,
    xlate_total_ms: f64,
    io_read_ms: f64,
    job_parse_ms: f64,
    res_json_ser_ms: f64,
    peak_rss_kib: Option<u64>,
    pass2_count: u64,
    softfloat64_count: u64,
    reader_count: u64,
    total_spv_words: u64,
    phases: BTreeMap<String, f64>,
    sub_phases: BTreeMap<String, f64>,
    by_stage: BTreeMap<String, StageProfile>,
    slowest: Vec<SlowShaderEntry>,
    errors: Vec<(String, String)>,
}

fn read_peak_rss_kib() -> Option<u64> {
    let text = fs::read_to_string("/proc/self/status").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            return rest.split_whitespace().next()?.parse::<u64>().ok();
        }
    }
    None
}

fn dominant_phase(t: &XlatePhaseTimes) -> (&'static str, f64) {
    let phases = [
        ("decode_cfg", t.decode_cfg_ns),
        ("emit_ir", t.emit_ir_ns),
        ("ssa", t.ssa_ns),
        ("opt_transforms", t.opt_transforms_ns),
        ("structuring_ast_opt", t.structuring_ast_opt_ns),
        ("spv_codegen", t.spv_codegen_ns),
        ("res_json_build", t.res_json_build_ns),
        ("post_pass", t.post_pass_ns),
    ];
    let (name, ns) = phases
        .into_iter()
        .max_by_key(|&(_, v)| v)
        .unwrap_or(("unknown", 0));
    let denom = t.total_ns.max(1) as f64;
    (name, (ns as f64) * 100.0 / denom)
}

fn ms(ns: u64) -> f64 {
    ns as f64 / 1_000_000.0
}

fn pct(part: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        (part as f64) * 100.0 / (total as f64)
    }
}

fn format_profile_markdown(report: &XlateProfileReport, totals: &XlatePhaseTimes) -> String {
    let mut out = String::new();
    let total_ns = totals.total_ns.max(1);
    let primary_ns = totals.primary_sum_ns();
    let unaccounted_ns = total_ns.saturating_sub(primary_ns + totals.reader_spv_ns);

    out.push_str("# `polar-xlate` Per-Phase Profile Report\n\n");
    out.push_str(&format!("- **Jobs:** `{}`\n", report.jobs_path));
    out.push_str(&format!(
        "- **Shaders:** {} ok / {} err / {} total\n",
        report.shaders_ok, report.shaders_err, report.shaders_total
    ));
    out.push_str(&format!(
        "- **Wall clock:** {:.2} ms ({:.2} s)\n",
        report.wall_ms,
        report.wall_ms / 1000.0
    ));
    out.push_str(&format!(
        "- **Inside `run_job_profiled`:** {:.2} ms ({:.2} s, avg {:.3} ms/shader)\n",
        report.xlate_total_ms,
        report.xlate_total_ms / 1000.0,
        if report.shaders_ok > 0 {
            report.xlate_total_ms / report.shaders_ok as f64
        } else {
            0.0
        }
    ));
    out.push_str(&format!(
        "- **Host overhead (outside `run_job_profiled`):** code read {:.2} ms | job parse {:.2} ms | `res_json` serde `to_vec` {:.2} ms\n",
        report.io_read_ms, report.job_parse_ms, report.res_json_ser_ms
    ));
    out.push_str(&format!(
        "- **Special passes:** pass2={} ({:.2} ms) | softfloat64_retry={} ({:.2} ms) | reader_spv={} ({:.2} ms)\n",
        totals.pass2_count,
        ms(totals.pass2_ns),
        totals.softfloat64_count,
        ms(totals.softfloat64_retry_ns),
        totals.reader_count,
        ms(totals.reader_spv_ns),
    ));
    if let Some(rss) = report.peak_rss_kib {
        out.push_str(&format!(
            "- **Peak RSS (`VmHWM`):** {:.1} MiB ({rss} KiB)\n",
            rss as f64 / 1024.0
        ));
    }
    out.push_str(&format!(
        "- **Total SPIR-V words:** {}\n\n",
        report.total_spv_words
    ));

    out.push_str("## Primary Phases (inclusive of Pass 2 & softfloat64 retries)\n\n");
    out.push_str("| Phase | Time (ms) | % of `run_job` | Avg (µs/shader) |\n");
    out.push_str("|---|---:|---:|---:|\n");
    let denom_cnt = report.shaders_ok.max(1) as f64;
    let rows = [
        ("1. Decode CFG", totals.decode_cfg_ns),
        ("2. Emit IR", totals.emit_ir_ns),
        ("3. SSA Construction", totals.ssa_ns),
        ("4. Opt + Transforms + Fence", totals.opt_transforms_ns),
        (
            "5. Structuring + AstOptimizer",
            totals.structuring_ast_opt_ns,
        ),
        ("6. SPIR-V CodeGen / ModuleBuilder", totals.spv_codegen_ns),
        ("7a. `res_json` build (`Value`)", totals.res_json_build_ns),
        ("7b. Post-pass (`uses_float64`/TotK)", totals.post_pass_ns),
        ("Companion `.reader.spv`", totals.reader_spv_ns),
        ("Unaccounted / timer overhead", unaccounted_ns),
    ];
    for (name, ns) in rows {
        out.push_str(&format!(
            "| {name} | {:.2} | {:.2}% | {:.1} |\n",
            ms(ns),
            pct(ns, total_ns),
            (ns as f64 / 1000.0) / denom_cnt
        ));
    }
    out.push_str(&format!(
        "| **Total `run_job`** | **{:.2}** | **100.00%** | **{:.1}** |\n\n",
        ms(totals.total_ns),
        (totals.total_ns as f64 / 1000.0) / denom_cnt
    ));

    out.push_str("## Sub-Phase Breakdown\n\n");
    out.push_str("| Parent | Sub-Phase | Time (ms) | % of `run_job` | % of Parent |\n");
    out.push_str("|---|---|---:|---:|---:|\n");
    let subs = [
        (
            "SSA",
            "CFG create + reg usage",
            totals.cfg_create_ns,
            totals.ssa_ns,
        ),
        (
            "SSA",
            "Dominators + frontiers",
            totals.dominators_ns,
            totals.ssa_ns,
        ),
        ("SSA", "SSA rename", totals.rename_ssa_ns, totals.ssa_ns),
        (
            "Opt+Transforms",
            "Fixpoint (`xmad`/`cbe`/`dce`/`fold`/`simplify`)",
            totals.opt_fixpoint_ns,
            totals.opt_transforms_ns,
        ),
        (
            "Opt+Transforms",
            "`GlobalToStorage`",
            totals.global_to_storage_ns,
            totals.opt_transforms_ns,
        ),
        (
            "Opt+Transforms",
            "`Bindless` + `fp64`",
            totals.bindless_ns,
            totals.opt_transforms_ns,
        ),
        (
            "Opt+Transforms",
            "Transforms (`TransformPasses`)",
            totals.transforms_ns,
            totals.opt_transforms_ns,
        ),
        (
            "Opt+Transforms",
            "`SharedMemoryFence`",
            totals.shared_fence_ns,
            totals.opt_transforms_ns,
        ),
        (
            "Structuring",
            "Build AST (`phi_remove` + lowering)",
            totals.structuring_build_ns,
            totals.structuring_ast_opt_ns,
        ),
        (
            "Structuring",
            "`goto_elim`",
            totals.goto_elim_ns,
            totals.structuring_ast_opt_ns,
        ),
        (
            "Structuring",
            "`loop_cohort`",
            totals.loop_cohort_ns,
            totals.structuring_ast_opt_ns,
        ),
        (
            "Structuring",
            "`ast_opt`",
            totals.ast_opt_ns,
            totals.structuring_ast_opt_ns,
        ),
        (
            "SPIR-V CodeGen",
            "`decl::declare_all` + fwd decl",
            totals.spv_decl_ns,
            totals.spv_codegen_ns,
        ),
        (
            "SPIR-V CodeGen",
            "`generate_function` + mesh",
            totals.spv_funcs_ns,
            totals.spv_codegen_ns,
        ),
        (
            "SPIR-V CodeGen",
            "`ModuleBuilder::generate_words`",
            totals.spv_serialize_ns,
            totals.spv_codegen_ns,
        ),
    ];
    for (parent, sub, ns, parent_ns) in subs {
        out.push_str(&format!(
            "| {parent} | {sub} | {:.2} | {:.2}% | {:.2}% |\n",
            ms(ns),
            pct(ns, total_ns),
            pct(ns, parent_ns)
        ));
    }
    out.push('\n');

    out.push_str("## By Stage\n\n");
    out.push_str("| Stage | Count | Total (ms) | Avg (ms) | Decode% | Emit% | SSA% | Opt% | Struct% | SPV% | Res% |\n");
    out.push_str("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n");
    for (stage, sp) in &report.by_stage {
        let st = sp.total_ns.max(1);
        out.push_str(&format!(
            "| `{stage}` | {} | {:.2} | {:.3} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} |\n",
            sp.count,
            ms(sp.total_ns),
            ms(sp.total_ns) / sp.count.max(1) as f64,
            pct(sp.decode_cfg_ns, st),
            pct(sp.emit_ir_ns, st),
            pct(sp.ssa_ns, st),
            pct(sp.opt_transforms_ns, st),
            pct(sp.structuring_ast_opt_ns, st),
            pct(sp.spv_codegen_ns, st),
            pct(sp.res_json_build_ns, st),
        ));
    }
    out.push('\n');

    out.push_str("## Top 15 Slowest Shaders\n\n");
    out.push_str(
        "| Key | Stage | Code (B) | SPV words | Time (ms) | Dominant Phase | Pass2 | FP64 |\n",
    );
    out.push_str("|---|---|---:|---:|---:|---|:-:|:-:|\n");
    for s in &report.slowest {
        out.push_str(&format!(
            "| `{}` | `{}` | {} | {} | {:.2} | `{}` ({:.1}%) | {} | {} |\n",
            s.key,
            s.stage,
            s.code_bytes,
            s.spv_words,
            s.total_ms,
            s.dominant_phase,
            s.dominant_pct,
            if s.pass2 { "yes" } else { "-" },
            if s.softfloat64 { "yes" } else { "-" },
        ));
    }

    if !report.errors.is_empty() {
        out.push_str("\n## Errors (first 20)\n\n");
        for (k, e) in report.errors.iter().take(20) {
            out.push_str(&format!("- `{k}`: {e}\n"));
        }
    }

    out
}

fn run_profile_mode(args: &XlateDiffArgs, log: &LogSink) -> Result<i32> {
    let mut jobs = load_jobs(&args.jobs_path)?;
    if let Some(lim) = args.limit {
        jobs.truncate(lim);
    }

    let t_wall = Instant::now();
    let mut totals = XlatePhaseTimes::default();
    let mut io_read_ns = 0u64;
    let mut job_parse_ns = 0u64;
    let mut res_json_ser_ns = 0u64;
    let mut total_spv_words = 0u64;
    let mut ok = 0usize;
    let mut errors: Vec<(String, String)> = Vec::new();
    let mut by_stage: BTreeMap<String, StageProfile> = BTreeMap::new();
    let mut slowest: Vec<SlowShaderEntry> = Vec::new();
    let mut scratch = XlateScratch::new();

    for job in &jobs {
        let key = job
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let stage = job
            .get("stage")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let Some(code_path) = job.get("code").and_then(Value::as_str) else {
            errors.push((key, "job missing 'code' path".to_owned()));
            continue;
        };

        let t_io = Instant::now();
        let code = match fs::read(code_path) {
            Ok(b) => b,
            Err(e) => {
                errors.push((key, format!("reading {code_path}: {e}")));
                continue;
            }
        };
        io_read_ns += t_io.elapsed().as_nanos() as u64;

        let t_parse = Instant::now();
        let xlate_job = match XlateJob::from_json_object(job) {
            Ok(j) => j,
            Err(e) => {
                errors.push((key, e.to_string()));
                continue;
            }
        };
        job_parse_ns += t_parse.elapsed().as_nanos() as u64;

        let mut sample = XlatePhaseTimes::default();
        match translate_job_in_memory_profiled_with_scratch(
            &code,
            &xlate_job,
            &mut scratch,
            &mut sample,
        ) {
            Ok(out) => {
                ok += 1;
                let t_ser = Instant::now();
                let _ = serde_json::to_vec(&out.res_json);
                res_json_ser_ns += t_ser.elapsed().as_nanos() as u64;

                let words = out.spirv_words.len() as u64;
                total_spv_words += words;
                totals.add_from(&sample);

                let sp = by_stage.entry(stage.clone()).or_default();
                sp.count += 1;
                sp.total_ns += sample.total_ns;
                sp.decode_cfg_ns += sample.decode_cfg_ns;
                sp.emit_ir_ns += sample.emit_ir_ns;
                sp.ssa_ns += sample.ssa_ns;
                sp.opt_transforms_ns += sample.opt_transforms_ns;
                sp.structuring_ast_opt_ns += sample.structuring_ast_opt_ns;
                sp.spv_codegen_ns += sample.spv_codegen_ns;
                sp.res_json_build_ns += sample.res_json_build_ns;
                sp.spv_words += words;

                let (dom_name, dom_pct) = dominant_phase(&sample);
                slowest.push(SlowShaderEntry {
                    key,
                    stage,
                    code_bytes: code.len(),
                    spv_words: out.spirv_words.len(),
                    total_ms: ms(sample.total_ns),
                    dominant_phase: dom_name.to_owned(),
                    dominant_pct: dom_pct,
                    pass2: sample.pass2_count > 0,
                    softfloat64: sample.softfloat64_count > 0,
                });
            }
            Err(err) => {
                errors.push((key, err.to_string()));
            }
        }
    }

    let wall_ms = ms(t_wall.elapsed().as_nanos() as u64);
    slowest.sort_by(|a, b| b.total_ms.total_cmp(&a.total_ms));
    slowest.truncate(15);

    let mut phases = BTreeMap::new();
    phases.insert("decode_cfg_ms".to_owned(), ms(totals.decode_cfg_ns));
    phases.insert("emit_ir_ms".to_owned(), ms(totals.emit_ir_ns));
    phases.insert("ssa_ms".to_owned(), ms(totals.ssa_ns));
    phases.insert("opt_transforms_ms".to_owned(), ms(totals.opt_transforms_ns));
    phases.insert(
        "structuring_ast_opt_ms".to_owned(),
        ms(totals.structuring_ast_opt_ns),
    );
    phases.insert("spv_codegen_ms".to_owned(), ms(totals.spv_codegen_ns));
    phases.insert("res_json_build_ms".to_owned(), ms(totals.res_json_build_ns));
    phases.insert("post_pass_ms".to_owned(), ms(totals.post_pass_ns));
    phases.insert("reader_spv_ms".to_owned(), ms(totals.reader_spv_ns));

    let mut sub_phases = BTreeMap::new();
    sub_phases.insert("cfg_create_ms".to_owned(), ms(totals.cfg_create_ns));
    sub_phases.insert("dominators_ms".to_owned(), ms(totals.dominators_ns));
    sub_phases.insert("rename_ssa_ms".to_owned(), ms(totals.rename_ssa_ns));
    sub_phases.insert("opt_fixpoint_ms".to_owned(), ms(totals.opt_fixpoint_ns));
    sub_phases.insert(
        "global_to_storage_ms".to_owned(),
        ms(totals.global_to_storage_ns),
    );
    sub_phases.insert("bindless_ms".to_owned(), ms(totals.bindless_ns));
    sub_phases.insert("transforms_ms".to_owned(), ms(totals.transforms_ns));
    sub_phases.insert("shared_fence_ms".to_owned(), ms(totals.shared_fence_ns));
    sub_phases.insert(
        "structuring_build_ms".to_owned(),
        ms(totals.structuring_build_ns),
    );
    sub_phases.insert("goto_elim_ms".to_owned(), ms(totals.goto_elim_ns));
    sub_phases.insert("loop_cohort_ms".to_owned(), ms(totals.loop_cohort_ns));
    sub_phases.insert("ast_opt_ms".to_owned(), ms(totals.ast_opt_ns));
    sub_phases.insert("spv_decl_ms".to_owned(), ms(totals.spv_decl_ns));
    sub_phases.insert("spv_funcs_ms".to_owned(), ms(totals.spv_funcs_ns));
    sub_phases.insert("spv_serialize_ms".to_owned(), ms(totals.spv_serialize_ns));

    let report = XlateProfileReport {
        jobs_path: args.jobs_path.display().to_string(),
        shaders_total: jobs.len(),
        shaders_ok: ok,
        shaders_err: errors.len(),
        wall_ms,
        xlate_total_ms: ms(totals.total_ns),
        io_read_ms: ms(io_read_ns),
        job_parse_ms: ms(job_parse_ns),
        res_json_ser_ms: ms(res_json_ser_ns),
        peak_rss_kib: read_peak_rss_kib(),
        pass2_count: totals.pass2_count,
        softfloat64_count: totals.softfloat64_count,
        reader_count: totals.reader_count,
        total_spv_words,
        phases,
        sub_phases,
        by_stage,
        slowest,
        errors,
    };

    let md = format_profile_markdown(&report, &totals);
    if let Some(ref p_out) = args.profile_out {
        if let Some(parent) = p_out.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| PolarError::io(format!("creating {}", parent.display()), e))?;
            }
        }
        fs::write(p_out, &md)
            .map_err(|e| PolarError::io(format!("writing {}", p_out.display()), e))?;
    }
    if let Some(ref out_dir) = args.out_dir {
        fs::create_dir_all(out_dir)
            .map_err(|e| PolarError::io(format!("creating {}", out_dir.display()), e))?;
        fs::write(out_dir.join("profile.md"), &md)
            .map_err(|e| PolarError::io("writing profile.md", e))?;
        let json_text = serde_json::to_string_pretty(&report)
            .map_err(|e| PolarError::InvalidInput(format!("serializing profile.json: {e}")))?;
        fs::write(out_dir.join("profile.json"), json_text)
            .map_err(|e| PolarError::io("writing profile.json", e))?;
    }

    log.emit_line(&md)?;
    Ok(if report.shaders_err == 0 {
        EXIT_OK
    } else {
        EXIT_ERR
    })
}

pub fn run_xlate_diff(
    args: &XlateDiffArgs,
    env: &EnvOverlay,
    _log: &LogSink,
) -> Result<DiffSummary> {
    let parsed_jobs = load_jobs(&args.jobs_path)?;

    let oracle_run = run_oracle(args, env)?;
    let cand_run = run_candidate(args, &parsed_jobs, env)?;

    let repo = chain::default_repo_root();
    let abi = DmshAbi::load(repo.join("dm/gfx/nvn/dmsh_abi.h"))?;
    let vk = VkAbi::load(repo.join("dm/gfx/nvn/dmsh_abi_vk.h"))?;

    let mut validator = if args.no_val {
        None
    } else {
        Some(SpirvValidator::resolve(env)?.handle()?)
    };

    let mut scratch = spv::SpvScratch::new();
    let mut shader_reports = Vec::with_capacity(parsed_jobs.len());
    let mut tier1_pass = 0usize;
    let mut tier2_pass = 0usize;
    let mut tier3_pass = 0usize;

    for job in &parsed_jobs {
        let key = job
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let stage = job
            .get("stage")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();

        let report = compare_one_shader(
            &key,
            &stage,
            job,
            &oracle_run,
            &cand_run,
            &abi,
            &vk,
            &mut scratch,
            validator.as_mut(),
            args.out_dir.as_deref(),
        )?;

        if report.tier1_ok {
            tier1_pass += 1;
        }
        if report.tier2_ok {
            tier2_pass += 1;
        }
        if report.tier3_ok {
            tier3_pass += 1;
        }
        shader_reports.push(report);
    }

    Ok(DiffSummary {
        total: parsed_jobs.len(),
        tier1_pass,
        tier2_pass,
        tier3_pass,
        strict_tier3: args.strict_tier3,
        shaders: shader_reports,
    })
}

fn run_oracle(args: &XlateDiffArgs, env: &EnvOverlay) -> Result<RunArtifacts> {
    if let Some(ref dir) = args.oracle_dir {
        if !dir.is_dir() {
            return Err(PolarError::InvalidInput(format!(
                "oracle directory does not exist: {}",
                dir.display()
            )));
        }
        return Ok(RunArtifacts {
            dir: dir.clone(),
            _temp: None,
            batch_rc: 0,
            per_key_err: BTreeMap::new(),
        });
    }

    let oracle_path = args.oracle.as_deref().ok_or_else(|| {
        PolarError::InvalidInput(format!("missing oracle path ({ENV_XLATE_ORACLE})"))
    })?;
    run_external_translator(oracle_path, &args.jobs_path, "oracle", env)
}

fn run_candidate(
    args: &XlateDiffArgs,
    jobs: &[Map<String, Value>],
    env: &EnvOverlay,
) -> Result<RunArtifacts> {
    match &args.candidate {
        CandidateMode::Dir(dir) => {
            if !dir.is_dir() {
                return Err(PolarError::InvalidInput(format!(
                    "candidate directory does not exist: {}",
                    dir.display()
                )));
            }
            Ok(RunArtifacts {
                dir: dir.clone(),
                _temp: None,
                batch_rc: 0,
                per_key_err: BTreeMap::new(),
            })
        }
        CandidateMode::Oracle => {
            let oracle_path = args.oracle.as_deref().ok_or_else(|| {
                PolarError::InvalidInput(format!("missing oracle path ({ENV_XLATE_ORACLE})"))
            })?;
            run_external_translator(oracle_path, &args.jobs_path, "candidate_oracle", env)
        }
        CandidateMode::Program(path) => {
            run_external_translator(path, &args.jobs_path, "candidate_prog", env)
        }
        CandidateMode::Rust => run_rust_candidate(jobs, args.save_candidate_dir.as_deref()),
    }
}

fn run_external_translator(
    xlate_path: &str,
    jobs_path: &Path,
    tag: &str,
    env: &EnvOverlay,
) -> Result<RunArtifacts> {
    let temp = TempDir::with_prefix(format!("polar_xlate_diff_{tag}_"))
        .map_err(|e| PolarError::io("creating xlate-diff temp dir", e))?;
    let out_dir = temp.path().join("out");
    fs::create_dir_all(&out_dir)
        .map_err(|e| PolarError::io(format!("creating {}", out_dir.display()), e))?;
    let log_path = temp.path().join("xlate.log");

    let runner = XlateRunner::open(xlate_path, env)?;
    let done = runner.translate(jobs_path, &out_dir, &log_path)?;
    let per_key_err = parse_red_errors(&done.stderr);

    Ok(RunArtifacts {
        dir: out_dir,
        _temp: Some(temp),
        batch_rc: done.returncode,
        per_key_err,
    })
}

fn run_rust_candidate(
    jobs: &[Map<String, Value>],
    save_dir: Option<&Path>,
) -> Result<RunArtifacts> {
    let (temp, out_dir) = if let Some(dir) = save_dir {
        fs::create_dir_all(dir)
            .map_err(|e| PolarError::io(format!("creating {}", dir.display()), e))?;
        (None, dir.to_path_buf())
    } else {
        let temp = TempDir::with_prefix("polar_xlate_diff_rust_")
            .map_err(|e| PolarError::io("creating xlate-diff rust temp dir", e))?;
        let out_dir = temp.path().join("out");
        fs::create_dir_all(&out_dir)
            .map_err(|e| PolarError::io(format!("creating {}", out_dir.display()), e))?;
        (Some(temp), out_dir)
    };

    let mut per_key_err = BTreeMap::new();
    let mut bad = 0usize;
    let mut scratch = XlateScratch::new();

    for job in jobs {
        let key = job
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let code_path = match job.get("code").and_then(Value::as_str) {
            Some(p) => p,
            None => {
                bad += 1;
                per_key_err.insert(key, "job missing 'code' path".to_owned());
                continue;
            }
        };
        let code = match fs::read(code_path) {
            Ok(bytes) => bytes,
            Err(e) => {
                bad += 1;
                per_key_err.insert(key, format!("reading {code_path}: {e}"));
                continue;
            }
        };
        let xlate_job = match XlateJob::from_json_object(job) {
            Ok(j) => j,
            Err(e) => {
                bad += 1;
                per_key_err.insert(key, e.to_string());
                continue;
            }
        };
        match translate_job_in_memory_with_scratch(&code, &xlate_job, &mut scratch) {
            Ok(out) => {
                let spv_bytes: Vec<u8> = out
                    .spirv_words
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .collect();
                fs::write(out_dir.join(format!("{key}.spv")), spv_bytes)
                    .map_err(|e| PolarError::io(format!("writing {key}.spv"), e))?;
                if let Some(reader) = out.reader_spirv_words {
                    let reader_bytes: Vec<u8> =
                        reader.iter().flat_map(|w| w.to_le_bytes()).collect();
                    fs::write(out_dir.join(format!("{key}.reader.spv")), reader_bytes)
                        .map_err(|e| PolarError::io(format!("writing {key}.reader.spv"), e))?;
                }
                let res_text = serde_json::to_string_pretty(&out.res_json).map_err(|e| {
                    PolarError::InvalidInput(format!("serializing {key}.res.json: {e}"))
                })?;
                fs::write(out_dir.join(format!("{key}.res.json")), res_text)
                    .map_err(|e| PolarError::io(format!("writing {key}.res.json"), e))?;
            }
            Err(err) => {
                bad += 1;
                per_key_err.insert(key, err.to_string());
            }
        }
    }

    Ok(RunArtifacts {
        dir: out_dir,
        _temp: temp,
        batch_rc: if bad == 0 { 0 } else { 1 },
        per_key_err,
    })
}

fn parse_red_errors(stderr: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in stderr.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("[RED] ") {
            if let Some((key, msg)) = rest.split_once(':') {
                out.insert(key.trim().to_owned(), msg.trim().to_owned());
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn compare_one_shader(
    key: &str,
    stage: &str,
    job: &Map<String, Value>,
    oracle: &RunArtifacts,
    cand: &RunArtifacts,
    abi: &DmshAbi,
    vk: &VkAbi,
    scratch: &mut spv::SpvScratch,
    mut validator: Option<&mut ValidatorHandle>,
    out_dir: Option<&Path>,
) -> Result<ShaderDiffReport> {
    let o_spv_path = oracle.dir.join(format!("{key}.spv"));
    let o_res_path = oracle.dir.join(format!("{key}.res.json"));
    let o_reader_path = oracle.dir.join(format!("{key}.reader.spv"));

    let c_spv_path = cand.dir.join(format!("{key}.spv"));
    let c_res_path = cand.dir.join(format!("{key}.res.json"));
    let c_reader_path = cand.dir.join(format!("{key}.reader.spv"));

    let oracle_ok = o_spv_path.is_file() && o_res_path.is_file();
    let candidate_ok = c_spv_path.is_file() && c_res_path.is_file();

    let mut tier1_diffs = Vec::new();
    let mut tier2_diffs = Vec::new();
    let mut tier3_diffs = Vec::new();

    if !oracle_ok && !candidate_ok {
        return Ok(ShaderDiffReport {
            key: key.to_owned(),
            stage: stage.to_owned(),
            oracle_ok: false,
            candidate_ok: false,
            tier1_ok: true,
            tier2_ok: true,
            tier3_ok: true,
            oracle_sha256: None,
            candidate_sha256: None,
            oracle_reader_sha256: None,
            candidate_reader_sha256: None,
            tier1_diffs,
            tier2_diffs,
            tier3_diffs,
        });
    }

    if oracle_ok != candidate_ok {
        let o_err = oracle
            .per_key_err
            .get(key)
            .cloned()
            .unwrap_or_else(|| format!("batch_rc={}", oracle.batch_rc));
        let c_err = cand
            .per_key_err
            .get(key)
            .cloned()
            .unwrap_or_else(|| format!("batch_rc={}", cand.batch_rc));
        tier1_diffs.push(format!(
            "exit/output mismatch (oracle_ok={oracle_ok} [{o_err}], candidate_ok={candidate_ok} [{c_err}])"
        ));
        return Ok(ShaderDiffReport {
            key: key.to_owned(),
            stage: stage.to_owned(),
            oracle_ok,
            candidate_ok,
            tier1_ok: false,
            tier2_ok: false,
            tier3_ok: false,
            oracle_sha256: fs::read(&o_spv_path).ok().map(|b| sha256_hex(&b)),
            candidate_sha256: fs::read(&c_spv_path).ok().map(|b| sha256_hex(&b)),
            oracle_reader_sha256: fs::read(&o_reader_path).ok().map(|b| sha256_hex(&b)),
            candidate_reader_sha256: fs::read(&c_reader_path).ok().map(|b| sha256_hex(&b)),
            tier1_diffs,
            tier2_diffs,
            tier3_diffs,
        });
    }

    let o_spv = fs::read(&o_spv_path)
        .map_err(|e| PolarError::io(format!("reading {}", o_spv_path.display()), e))?;
    let c_spv = fs::read(&c_spv_path)
        .map_err(|e| PolarError::io(format!("reading {}", c_spv_path.display()), e))?;
    let o_res_bytes = fs::read(&o_res_path)
        .map_err(|e| PolarError::io(format!("reading {}", o_res_path.display()), e))?;
    let c_res_bytes = fs::read(&c_res_path)
        .map_err(|e| PolarError::io(format!("reading {}", c_res_path.display()), e))?;

    let o_reader = if o_reader_path.is_file() {
        Some(
            fs::read(&o_reader_path)
                .map_err(|e| PolarError::io(format!("reading {}", o_reader_path.display()), e))?,
        )
    } else {
        None
    };
    let c_reader = if c_reader_path.is_file() {
        Some(
            fs::read(&c_reader_path)
                .map_err(|e| PolarError::io(format!("reading {}", c_reader_path.display()), e))?,
        )
    } else {
        None
    };

    // ---- Tier 1: SPIR-V parseability + raw spirv-val parity + res.json equality + reader presence ----
    if let Err(e) = spv::SpvModule::from_bytes(&o_spv) {
        tier1_diffs.push(format!("oracle .spv is not valid SPIR-V binary: {e}"));
    }
    if let Err(e) = spv::SpvModule::from_bytes(&c_spv) {
        tier1_diffs.push(format!("candidate .spv is not valid SPIR-V binary: {e}"));
    }
    if let Some(vh) = validator.as_deref_mut() {
        // Note: Ryujinx emits formatless storage image ops before `polar-spv::formatless_storage_caps`
        // adds `StorageImage{Read,Write}WithoutFormat`. Full `vulkan1.3` validation is enforced
        // unconditionally in Tier 2 on every post-`polar-spv` variant; here in Tier 1 we require
        // candidate raw `.spv` to pass `spirv-val` whenever oracle raw `.spv` passes it.
        let o_val = vh.validate(&o_spv);
        let c_val = vh.validate(&c_spv);
        if o_val.is_none() {
            if let Some(err) = c_val {
                tier1_diffs.push(format!("candidate .spv spirv-val failed: {err}"));
            }
        }
        if let (Some(ref ob), Some(ref cb)) = (&o_reader, &c_reader) {
            let o_rval = vh.validate(ob);
            let c_rval = vh.validate(cb);
            if o_rval.is_none() {
                if let Some(err) = c_rval {
                    tier1_diffs.push(format!("candidate .reader.spv spirv-val failed: {err}"));
                }
            }
        }
    }

    if o_reader.is_some() != c_reader.is_some() {
        tier1_diffs.push(format!(
            ".reader.spv presence mismatch (oracle={}, candidate={})",
            o_reader.is_some(),
            c_reader.is_some()
        ));
    }

    let o_res: Value = serde_json::from_slice(&o_res_bytes)
        .map_err(|e| PolarError::InvalidInput(format!("parsing oracle {key}.res.json: {e}")))?;
    let c_res: Value = serde_json::from_slice(&c_res_bytes)
        .map_err(|e| PolarError::InvalidInput(format!("parsing candidate {key}.res.json: {e}")))?;

    if o_res != c_res {
        diff_json_objects(&o_res, &c_res, &mut tier1_diffs);
    }

    let tier1_ok = tier1_diffs.is_empty();

    // ---- Tier 2: Full post-polar-spv + reflect equivalence ----
    let o_t2 = compute_tier2_signature(
        key,
        stage,
        job,
        &o_spv,
        &o_res,
        abi,
        vk,
        scratch,
        validator.as_deref_mut(),
    );
    let c_t2 =
        compute_tier2_signature(key, stage, job, &c_spv, &c_res, abi, vk, scratch, validator);

    match (o_t2, c_t2) {
        (Ok(osig), Ok(csig)) => {
            diff_tier2(&osig, &csig, &mut tier2_diffs);
        }
        (Err(e), Ok(_)) => {
            tier2_diffs.push(format!("oracle post-polar-spv failed: {e}"));
        }
        (Ok(_), Err(e)) => {
            tier2_diffs.push(format!("candidate post-polar-spv failed: {e}"));
        }
        (Err(oe), Err(ce)) => {
            if oe != ce {
                tier2_diffs.push(format!(
                    "post-polar-spv error mismatch (oracle={oe}, candidate={ce})"
                ));
            }
        }
    }
    let tier2_ok = tier2_diffs.is_empty();

    // ---- Tier 3: Bit-exact SPIR-V SHA-256 ----
    let o_sha = sha256_hex(&o_spv);
    let c_sha = sha256_hex(&c_spv);
    if o_sha != c_sha {
        tier3_diffs.push(format!(
            ".spv sha256 mismatch (oracle={o_sha}, candidate={c_sha})"
        ));
    }
    let o_reader_sha = o_reader.as_deref().map(sha256_hex);
    let c_reader_sha = c_reader.as_deref().map(sha256_hex);
    if o_reader_sha != c_reader_sha {
        tier3_diffs.push(format!(
            ".reader.spv sha256 mismatch (oracle={o_reader_sha:?}, candidate={c_reader_sha:?})"
        ));
    }
    let tier3_ok = tier3_diffs.is_empty();

    if let Some(out) = out_dir {
        if !tier1_ok || !tier2_ok || !tier3_ok {
            let dump = out.join("diffs");
            fs::create_dir_all(&dump)
                .map_err(|e| PolarError::io(format!("creating {}", dump.display()), e))?;
            fs::write(dump.join(format!("{key}.oracle.spv")), &o_spv)
                .map_err(|e| PolarError::io("writing oracle diff spv", e))?;
            fs::write(dump.join(format!("{key}.candidate.spv")), &c_spv)
                .map_err(|e| PolarError::io("writing candidate diff spv", e))?;
        }
    }

    Ok(ShaderDiffReport {
        key: key.to_owned(),
        stage: stage.to_owned(),
        oracle_ok,
        candidate_ok,
        tier1_ok,
        tier2_ok,
        tier3_ok,
        oracle_sha256: Some(o_sha),
        candidate_sha256: Some(c_sha),
        oracle_reader_sha256: o_reader_sha,
        candidate_reader_sha256: c_reader_sha,
        tier1_diffs,
        tier2_diffs,
        tier3_diffs,
    })
}

#[allow(clippy::too_many_arguments)]
fn compute_tier2_signature(
    key: &str,
    stage: &str,
    job: &Map<String, Value>,
    raw_spv: &[u8],
    res_val: &Value,
    abi: &DmshAbi,
    vk: &VkAbi,
    scratch: &mut spv::SpvScratch,
    validator: Option<&mut ValidatorHandle>,
) -> std::result::Result<Tier2Signature, String> {
    let res = res_val
        .as_object()
        .ok_or_else(|| "res.json is not a JSON object".to_owned())?;

    let pre = if stage != "gs" {
        spv::prepass_bytes(raw_spv, true, scratch)
    } else {
        None
    };

    let (mut m, vcull, hmma_active) = if let Some(p) = pre {
        let mut m = spv::SpvModule::from_bytes(&p.bytes).map_err(|e| format!("parse spv: {e}"))?;
        m.needs = Some(p.needs);
        let _ = spv::formatless_storage_caps(&mut m);
        let hmma_n = if stage == "cs" {
            spv::hmma_lds(&mut m, None, scratch).map_err(|e| format!("hmma_lds: {e}"))?
        } else {
            0
        };
        if hmma_n == 0
            && (p.needs & spv::SPV_NEED_PROMOTED_IN_C) == 0
            && (p.needs
                & (spv::SPV_NEED_LOWER_IMG_OFF
                    | spv::SPV_NEED_SIMPLIFY_HELPER
                    | spv::SPV_NEED_PROMOTE))
                != 0
        {
            spv::promote_locals(&mut m, scratch).map_err(|e| format!("promote_locals: {e}"))?;
        }
        (m, false, hmma_n > 0)
    } else {
        let mut m = spv::SpvModule::from_bytes(raw_spv).map_err(|e| format!("parse spv: {e}"))?;
        let vcull = if stage == "gs" {
            let v = spv::private_viewport_mask(&mut m)
                .map_err(|e| format!("private_viewport_mask: {e}"))?;
            let _ = spv::private_viewport_index(&mut m)
                .map_err(|e| format!("private_viewport_index: {e}"))?;
            v
        } else {
            false
        };
        let _ = spv::strip_unused_caps(&mut m);
        let _ = spv::formatless_storage_caps(&mut m);
        let _ = spv::precise_minmax(&mut m);
        let _ = spv::safe_inversesqrt(&mut m);
        let _ = spv::txq_extra_components(&mut m);
        let hmma_n = if stage == "cs" {
            spv::hmma_lds(&mut m, None, scratch).map_err(|e| format!("hmma_lds: {e}"))?
        } else {
            0
        };
        if hmma_n == 0 {
            spv::promote_locals(&mut m, scratch).map_err(|e| format!("promote_locals: {e}"))?;
        }
        (m, vcull, hmma_n > 0)
    };

    let _ = spv::scale_identity(&mut m).map_err(|e| format!("scale_identity: {e}"))?;
    if !hmma_active {
        let _ = spv::loop_pool_search(&mut m).map_err(|e| format!("loop_pool_search: {e}"))?;
    }
    let _ = spv::buffer_textures_split(&mut m);
    let _ = spv::query_image_loads(&mut m);
    let _ = spv::nonuniform_arrays(&mut m);

    let resources = spv::resources(&m).map_err(|e| format!("resources: {e}"))?;
    let mut binds: Vec<BindingRecord> = resources
        .iter()
        .map(|r| classify(r, res, abi, vk))
        .collect();
    storage_slots(stage, &mut binds, res, abi, vk);
    let pool32: Vec<u32> = binds
        .iter()
        .filter(|e| e.kind == KIND_IMG_POOL && e.count == 32)
        .map(|e| e.id)
        .collect();
    place(stage, &mut binds, &mut m, abi, vk).map_err(|e| format!("place: {e}"))?;
    if !pool32.is_empty() {
        let _ = spv::promote_pool_storage(&mut m, &pool32);
    }
    if !hmma_active {
        let gmem_ids: HashSet<u32> = binds
            .iter()
            .filter(|e| e.kind == abi.kind_gmem_map)
            .map(|e| e.id)
            .collect();
        let _ =
            spv::cache_raw_loads(&mut m, &gmem_ids).map_err(|e| format!("cache_raw_loads: {e}"))?;
    }

    if stage == "vs" {
        let _ = spv::init_outputs(&mut m, &[]).map_err(|e| format!("init_outputs: {e}"))?;
    }

    let gl = if matches!(stage, "vs" | "ds" | "gs") {
        spv::gl_depth(&mut m, vk.spec_gl_depth).map_err(|e| format!("gl_depth: {e}"))?
    } else if stage == "ms" {
        m.decos
            .values()
            .any(|d| d.get(&spv::DEC_SPEC_ID).map(Vec::as_slice) == Some(&[vk.spec_gl_depth]))
    } else {
        false
    };

    let alpha = if stage == "ps" {
        spv::alpha_test(&mut m, vk.spec_alpha_func).map_err(|e| format!("alpha_test: {e}"))?
    } else {
        false
    };

    let mut mods: Vec<(u8, Vec<u8>)> = vec![(vk.mod_base, m.to_bytes())];
    let mut uint_mask: u8 = 0;
    let mut iout_opt: Option<BTreeSet<u32>> = None;

    if stage == "ps" {
        let empty_dual = HashSet::new();
        let (extra_mods, um, iout) =
            ps_variants(key, &m, &empty_dual, vk).map_err(|e| format!("ps_variants: {e}"))?;
        mods.extend(extra_mods);
        uint_mask = um;
        iout_opt = Some(iout);
    }
    if stage == "cs" {
        let mut x = m.clone();
        if spv::shuffle_lds(&mut x, vk.shared_max as usize)
            .map_err(|e| format!("shuffle_lds: {e}"))?
            > 0
        {
            mods.push((vk.mod_shuffle_lds, x.to_bytes()));
        }
    }

    if let Some(vh) = validator {
        for (var_id, data) in &mods {
            if let Some(err) = vh.validate(data) {
                return Err(format!("post-polar-spv variant {var_id} spirv-val: {err}"));
            }
        }
    }

    let mut fa = facts_of(stage, &m, job, res, iout_opt.as_ref(), vk);
    if hmma_active {
        fa.flags |= vk.f_hmma;
        fa.hmma_fns = vec![spv::HMMA_NAME.to_owned()];
    }
    if gl {
        fa.flags |= vk.f_gl_depth;
    }
    if alpha {
        fa.flags |= vk.f_alpha_test;
    }
    if vcull {
        fa.flags |= vk.f_viewport_cull;
    }
    let ms_prim = stage == "ms"
        && res
            .get("mesh")
            .and_then(Value::as_object)
            .and_then(|mo| mo.get("primitive_locations"))
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
    if ms_prim {
        fa.flags |= vk.f_mesh_prim;
    }
    fa.uint_mask = uint_mask;
    fa.variants = mods.iter().map(|(v, _)| *v).collect();

    let sp_obj = res.get("shared_spill").and_then(Value::as_object);
    for e in &mut binds {
        if e.kind == abi.kind_shared_spill {
            match sp_obj {
                None => e.kind = abi.kind_unknown.clone(),
                Some(sp) => {
                    e.bytes = Some(sp.get("bytes").and_then(Value::as_u64).unwrap_or(0) as u32);
                }
            }
        }
    }

    let drv = drv_reads(&binds, &m, abi);
    let mut bindings: Vec<BindingSignature> = binds
        .iter()
        .map(|b| BindingSignature::from_record(b, vk))
        .collect();
    bindings.sort();
    let mut vin = fa.vin;
    vin.sort();
    let mut fout = fa.fout;
    fout.sort();

    Ok(Tier2Signature {
        variants: fa.variants,
        flags: fa.flags,
        uint_mask: fa.uint_mask,
        caps: fa.caps,
        exts: fa.exts,
        vin,
        fout,
        hmma_fns: fa.hmma_fns,
        drv_reads: drv,
        bindings,
    })
}

fn diff_json_objects(oracle: &Value, cand: &Value, diffs: &mut Vec<String>) {
    match (oracle.as_object(), cand.as_object()) {
        (Some(o), Some(c)) => {
            let mut keys: BTreeSet<&str> = BTreeSet::new();
            for k in o.keys() {
                keys.insert(k.as_str());
            }
            for k in c.keys() {
                keys.insert(k.as_str());
            }
            for k in keys {
                match (o.get(k), c.get(k)) {
                    (Some(ov), Some(cv)) if ov != cv => {
                        diffs.push(format!(
                            "res.json[{k}] differs (oracle={ov}, candidate={cv})"
                        ));
                    }
                    (Some(_), None) => {
                        diffs.push(format!("res.json[{k}] missing in candidate"));
                    }
                    (None, Some(_)) => {
                        diffs.push(format!("res.json[{k}] extra in candidate"));
                    }
                    _ => {}
                }
            }
        }
        _ => diffs.push(format!(
            "res.json differs (oracle={oracle}, candidate={cand})"
        )),
    }
}

fn diff_tier2(o: &Tier2Signature, c: &Tier2Signature, diffs: &mut Vec<String>) {
    if o.variants != c.variants {
        diffs.push(format!(
            "variants mismatch (oracle={:?}, candidate={:?})",
            o.variants, c.variants
        ));
    }
    if o.flags != c.flags {
        diffs.push(format!(
            "flags mismatch (oracle=0x{:04x}, candidate=0x{:04x})",
            o.flags, c.flags
        ));
    }
    if o.uint_mask != c.uint_mask {
        diffs.push(format!(
            "uint_mask mismatch (oracle=0x{:02x}, candidate=0x{:02x})",
            o.uint_mask, c.uint_mask
        ));
    }
    if o.caps != c.caps {
        diffs.push(format!(
            "capabilities mismatch (oracle={:?}, candidate={:?})",
            o.caps, c.caps
        ));
    }
    if o.exts != c.exts {
        diffs.push(format!(
            "extensions mismatch (oracle={:?}, candidate={:?})",
            o.exts, c.exts
        ));
    }
    if o.vin != c.vin {
        diffs.push(format!(
            "vin mismatch (oracle={:?}, candidate={:?})",
            o.vin, c.vin
        ));
    }
    if o.fout != c.fout {
        diffs.push(format!(
            "fout mismatch (oracle={:?}, candidate={:?})",
            o.fout, c.fout
        ));
    }
    if o.hmma_fns != c.hmma_fns {
        diffs.push(format!(
            "hmma_fns mismatch (oracle={:?}, candidate={:?})",
            o.hmma_fns, c.hmma_fns
        ));
    }
    if o.drv_reads != c.drv_reads {
        diffs.push(format!(
            "drv_reads mismatch (oracle={:?}, candidate={:?})",
            o.drv_reads, c.drv_reads
        ));
    }
    if o.bindings != c.bindings {
        diffs.push(format!(
            "bindings mismatch (oracle {} entries vs candidate {} entries)",
            o.bindings.len(),
            c.bindings.len()
        ));
    }
}

fn write_reports(out_dir: &Path, summary: &DiffSummary) -> Result<()> {
    fs::create_dir_all(out_dir)
        .map_err(|e| PolarError::io(format!("creating {}", out_dir.display()), e))?;

    let json = serde_json::to_string_pretty(summary)
        .map_err(|e| PolarError::InvalidInput(format!("serializing summary.json: {e}")))?;
    fs::write(out_dir.join("summary.json"), format!("{json}\n"))
        .map_err(|e| PolarError::io("writing summary.json", e))?;

    let mut tsv =
        String::from("key\tstage\ttier1\ttier2\ttier3\toracle_sha256\tcandidate_sha256\tdetail\n");
    for s in &summary.shaders {
        let detail = if !s.tier1_ok {
            s.tier1_diffs.join("; ")
        } else if !s.tier2_ok {
            s.tier2_diffs.join("; ")
        } else if !s.tier3_ok {
            s.tier3_diffs.join("; ")
        } else {
            "ok".to_owned()
        };
        let detail_clean = detail.replace(['\t', '\n', '\r'], " ");
        tsv.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            s.key,
            s.stage,
            if s.tier1_ok { "PASS" } else { "FAIL" },
            if s.tier2_ok { "PASS" } else { "FAIL" },
            if s.tier3_ok { "EXACT" } else { "DIFF" },
            s.oracle_sha256.as_deref().unwrap_or("-"),
            s.candidate_sha256.as_deref().unwrap_or("-"),
            detail_clean
        ));
    }
    fs::write(out_dir.join("diffs.tsv"), tsv)
        .map_err(|e| PolarError::io("writing diffs.tsv", e))?;
    Ok(())
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    hex_lower(&digest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use polar_spv::{lit_string, op_word};
    use polar_xlate::{translate_job_in_memory, translate_job_in_memory_profiled};

    /// Construct a valid minimal Vulkan 1.3 compute SPIR-V module (`OpExecutionMode LocalSize 1 1 1`).
    fn minimal_compute_spv(generator_magic: u32, extra_cap: Option<u32>) -> Vec<u8> {
        let main_s = lit_string("main");
        let mut ep = vec![op_word(3 + main_s.len(), spv::OP_ENTRY_POINT), 5, 1];
        ep.extend_from_slice(&main_s);

        let mut words = vec![spv::MAGIC, 0x0001_0300, generator_magic, 6, 0];
        words.extend_from_slice(&[op_word(2, spv::OP_CAPABILITY), 1]); // Shader
        if let Some(cap) = extra_cap {
            words.extend_from_slice(&[op_word(2, spv::OP_CAPABILITY), cap]);
        }
        words.extend_from_slice(&[op_word(3, spv::OP_MEMORY_MODEL), 0, 1]); // Logical GLSL450
        words.extend_from_slice(&ep);
        words.extend_from_slice(&[op_word(6, spv::OP_EXECUTION_MODE), 1, 17, 1, 1, 1]); // LocalSize 1 1 1
        words.extend_from_slice(&[op_word(2, spv::OP_TYPE_VOID), 2]);
        words.extend_from_slice(&[op_word(3, spv::OP_TYPE_FUNCTION), 3, 2]);
        words.extend_from_slice(&[op_word(5, spv::OP_FUNCTION), 2, 1, 0, 3]);
        words.extend_from_slice(&[op_word(2, spv::OP_LABEL), 4]);
        words.extend_from_slice(&[op_word(1, spv::OP_RETURN)]);
        words.extend_from_slice(&[op_word(1, spv::OP_FUNCTION_END)]);

        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    fn sample_res_json(key: &str, notes: &[&str]) -> String {
        serde_json::json!({
            "key": key,
            "stage": "cs",
            "notes": notes,
            "cbufs": [],
            "sbufs": [],
            "textures": [],
            "images": [],
            "geometry_stride": 0,
            "uses_frag_coord": false,
            "frag_out_map": 0
        })
        .to_string()
    }

    fn write_fixture_job(dir: &Path, key: &str) -> PathBuf {
        let jobs = dir.join("jobs.json");
        let body = serde_json::json!([{
            "key": key,
            "stage": "cs",
            "code": dir.join("dummy.bin"),
            "local": [1, 1, 1],
            "subgroup_size": 64,
            "ssbo_align": 64,
            "gs_passthrough": false,
            "debug": true
        }]);
        fs::write(&jobs, body.to_string()).expect("write jobs.json");
        jobs
    }

    #[test]
    fn parse_args_enforces_oracle_gating() {
        let empty_env = EnvOverlay::empty();
        let err = parse_args(&["jobs.json".to_owned()], &empty_env);
        assert!(err.is_err());

        let env = EnvOverlay::from_pairs([format!("{ENV_XLATE_ORACLE}=/opt/dmsh_xlate")]);
        let parsed = parse_args(
            &[
                "jobs.json".to_owned(),
                "--candidate".to_owned(),
                "oracle".to_owned(),
                "--strict-tier3".to_owned(),
            ],
            &env,
        )
        .expect("parsed");
        assert_eq!(parsed.oracle.as_deref(), Some("/opt/dmsh_xlate"));
        assert_eq!(parsed.candidate, CandidateMode::Oracle);
        assert!(parsed.strict_tier3);
        assert!(!parsed.profile);
    }

    #[test]
    fn parse_args_allows_standalone_profile_mode() {
        let empty_env = EnvOverlay::empty();
        let parsed = parse_args(
            &[
                "jobs.json".to_owned(),
                "--profile".to_owned(),
                "--limit".to_owned(),
                "10".to_owned(),
                "--profile-out".to_owned(),
                "prof.md".to_owned(),
            ],
            &empty_env,
        )
        .expect("standalone profile should not require oracle");
        assert!(parsed.profile);
        assert_eq!(parsed.limit, Some(10));
        assert!(parsed.oracle.is_none());
        assert_eq!(parsed.profile_out, Some(PathBuf::from("prof.md")));
    }

    #[test]
    fn profile_mode_reports_all_phases_on_minimal_shader() {
        let tmp = TempDir::new().expect("tempdir");
        // Minimal Maxwell fragment shader: R0=0.25, R1=0.5, R0+=R1, R2=R0, R3=R2+0.25, EXIT.
        let mut code = vec![0u8; 0x50];
        let w0: u32 = 5 << 10;
        code[0..4].copy_from_slice(&w0.to_le_bytes());
        code[0x48..0x4c].copy_from_slice(&0x0000_000f_u32.to_le_bytes());
        let pt = 7u64 << 16;
        let mov32i = |rd: u64, val: f32| -> u64 {
            0x0100_0000_0000_0000_u64 | pt | rd | (0xf_u64 << 12) | (u64::from(val.to_bits()) << 20)
        };
        let fadd_r = |rd: u64, ra: u64, rb: u64| -> u64 {
            0x5c58_0000_0000_0000_u64 | pt | rd | (ra << 8) | (rb << 20)
        };
        let mov_r = |rd: u64, ra: u64| -> u64 {
            0x5c98_0000_0000_0000_u64 | pt | rd | (ra << 20) | (0xf_u64 << 39)
        };
        let fadd32i = |rd: u64, ra: u64, val: f32| -> u64 {
            0x0800_0000_0000_0000_u64 | pt | rd | (ra << 8) | (u64::from(val.to_bits()) << 20)
        };
        let exit = 0xe300_0000_0007_000f_u64;
        for word in [
            0u64,
            mov32i(0, 0.25),
            mov32i(1, 0.5),
            fadd_r(0, 0, 1),
            0u64,
            mov_r(2, 0),
            fadd32i(3, 2, 0.25),
            exit,
        ] {
            code.extend_from_slice(&word.to_le_bytes());
        }
        let job_obj = serde_json::json!({
            "key": "micro_ps",
            "stage": "ps",
        });
        let xlate_job = XlateJob::from_json_object(job_obj.as_object().expect("obj")).expect("job");
        let baseline = translate_job_in_memory(&code, &xlate_job).expect("baseline");
        let mut times = XlatePhaseTimes::default();
        let profiled =
            translate_job_in_memory_profiled(&code, &xlate_job, &mut times).expect("profiled");
        assert_eq!(baseline, profiled);
        assert_eq!(times.shader_count, 1);

        let code_path = tmp.path().join("micro.bin");
        fs::write(&code_path, &code).expect("write code");
        let jobs_path = tmp.path().join("jobs.json");
        let jobs = serde_json::json!([{
            "key": "micro_ps",
            "stage": "ps",
            "code": code_path.to_string_lossy(),
        }]);
        fs::write(&jobs_path, serde_json::to_string(&jobs).expect("json")).expect("write jobs");
        let out_dir = tmp.path().join("prof_out");
        let args = parse_args(
            &[
                jobs_path.to_string_lossy().into_owned(),
                "--profile".to_owned(),
                "--out".to_owned(),
                out_dir.to_string_lossy().into_owned(),
            ],
            &EnvOverlay::empty(),
        )
        .expect("parse");
        let rc = run_profile_mode(&args, &LogSink::stdout()).expect("run_profile_mode");
        assert_eq!(rc, EXIT_OK);
        let md = fs::read_to_string(out_dir.join("profile.md")).expect("read profile.md");
        assert!(md.contains("1. Decode CFG"));
        assert!(md.contains("6. SPIR-V CodeGen"));
        let json_val: Value =
            serde_json::from_str(&fs::read_to_string(out_dir.join("profile.json")).expect("json"))
                .expect("parse profile.json");
        assert_eq!(json_val["shaders_ok"], 1);
    }

    #[test]
    fn dir_mode_matches_all_three_tiers_and_catches_regressions() {
        let tmp = TempDir::new().expect("tempdir");
        let key = "0000000000000001";
        let jobs = write_fixture_job(tmp.path(), key);
        let oracle_dir = tmp.path().join("oracle");
        let cand_dir = tmp.path().join("cand");
        let out_dir = tmp.path().join("report");
        fs::create_dir_all(&oracle_dir).expect("mkdir oracle");
        fs::create_dir_all(&cand_dir).expect("mkdir cand");

        let spv_a = minimal_compute_spv(0, None);
        let res_a = sample_res_json(key, &[]);
        fs::write(oracle_dir.join(format!("{key}.spv")), &spv_a).expect("write o spv");
        fs::write(oracle_dir.join(format!("{key}.res.json")), &res_a).expect("write o res");
        fs::write(cand_dir.join(format!("{key}.spv")), &spv_a).expect("write c spv");
        fs::write(cand_dir.join(format!("{key}.res.json")), &res_a).expect("write c res");

        let env = EnvOverlay::from_process();
        let log = LogSink::in_memory();
        let no_val = SpirvValidator::resolve(&env).is_err();

        // 1. Exact match across Tier 1, Tier 2, Tier 3.
        let args = XlateDiffArgs {
            jobs_path: jobs.clone(),
            oracle: None,
            oracle_dir: Some(oracle_dir.clone()),
            candidate: CandidateMode::Dir(cand_dir.clone()),
            out_dir: Some(out_dir.clone()),
            save_candidate_dir: None,
            strict_tier3: true,
            no_val,
            profile: false,
            profile_out: None,
            limit: None,
        };
        let summary = run_xlate_diff(&args, &env, &log).expect("diff exact");
        assert!(summary.passed());
        assert_eq!(summary.tier1_pass, 1);
        assert_eq!(summary.tier2_pass, 1);
        assert_eq!(summary.tier3_pass, 1);
        write_reports(&out_dir, &summary).expect("write reports");
        assert!(out_dir.join("summary.json").is_file());
        assert!(out_dir.join("diffs.tsv").is_file());

        // 2. Non-semantic header generator word change -> Tier 1 & Tier 2 pass, Tier 3 diffs.
        let spv_b = minimal_compute_spv(0x1234_5678, None);
        fs::write(cand_dir.join(format!("{key}.spv")), &spv_b).expect("write c spv b");
        let args_non_strict = XlateDiffArgs {
            strict_tier3: false,
            ..args.clone()
        };
        let summary_b = run_xlate_diff(&args_non_strict, &env, &log).expect("diff t3");
        assert!(summary_b.passed());
        assert_eq!(summary_b.tier1_pass, 1);
        assert_eq!(summary_b.tier2_pass, 1);
        assert_eq!(summary_b.tier3_pass, 0);

        let summary_b_strict = run_xlate_diff(&args, &env, &log).expect("diff t3 strict");
        assert!(!summary_b_strict.passed());

        // 3. res.json note drift -> Tier 1 fails.
        let res_drift = sample_res_json(key, &["FP64 lowered to FP32 (DoubleToFloat)"]);
        fs::write(cand_dir.join(format!("{key}.spv")), &spv_a).expect("restore c spv");
        fs::write(cand_dir.join(format!("{key}.res.json")), &res_drift).expect("write c res drift");
        let summary_c = run_xlate_diff(&args_non_strict, &env, &log).expect("diff t1");
        assert!(!summary_c.passed());
        assert_eq!(summary_c.tier1_pass, 0);
        assert!(summary_c.shaders[0]
            .tier1_diffs
            .iter()
            .any(|d| d.contains("res.json[notes]")));

        // 4. Duplicate Shader capability (1) -> deduplicated by Tier 2, detected by Tier 3.
        let spv_dup_cap = minimal_compute_spv(0, Some(1));
        fs::write(cand_dir.join(format!("{key}.spv")), &spv_dup_cap).expect("write spv_dup_cap");
        fs::write(cand_dir.join(format!("{key}.res.json")), &res_a).expect("restore c res");
        let summary_d = run_xlate_diff(&args_non_strict, &env, &log).expect("diff dup cap");
        assert_eq!(summary_d.tier2_pass, 1); // deduplicated cap stays Tier 2 equivalent
        assert_eq!(summary_d.tier3_pass, 0); // raw bytes differ

        // 5. Extra extension/capability (Int64 is stripped when unused; Matrix=0 stays in caps) -> Tier 2 fails.
        let spv_extra_cap = minimal_compute_spv(0, Some(0)); // Matrix capability (0)
        fs::write(cand_dir.join(format!("{key}.spv")), &spv_extra_cap)
            .expect("write spv_extra_cap");
        let summary_e = run_xlate_diff(&args_non_strict, &env, &log).expect("diff t2 cap");
        assert!(!summary_e.passed());
        assert_eq!(summary_e.tier2_pass, 0);
        assert!(summary_e.shaders[0]
            .tier2_diffs
            .iter()
            .any(|d| d.contains("capabilities mismatch")));
    }

    #[test]
    fn gated_csharp_vs_csharp_smoke_test() {
        let env = EnvOverlay::from_process();
        let Some(oracle) = env.get_non_empty(ENV_XLATE_ORACLE).map(str::to_owned) else {
            // Gated by POLAR_XLATE_ORACLE so `cargo test --workspace` stays green without .NET.
            return;
        };

        let tmp = TempDir::new().expect("tempdir");
        let key = "000000000000c500";
        let code_path = tmp.path().join(format!("{key}.bin"));
        // Minimal synthetic Maxwell compute shader:
        //   scheduling control word (0x0) + EXIT.ALWAYS (0xe300_0000_0007_000f).
        let mut code = Vec::with_capacity(16);
        code.extend_from_slice(&0u64.to_le_bytes());
        code.extend_from_slice(&0xe300_0000_0007_000fu64.to_le_bytes());
        fs::write(&code_path, &code).expect("write synthetic maxwell shader");

        let jobs_path = tmp.path().join("jobs.json");
        let jobs = serde_json::json!([{
            "key": key,
            "stage": "cs",
            "code": code_path,
            "tex": {},
            "img": {},
            "local": [1, 1, 1],
            "subgroup_size": 64,
            "ssbo_align": 64,
            "gs_passthrough": false,
            "debug": true
        }]);
        fs::write(&jobs_path, jobs.to_string()).expect("write jobs.json");

        let args = XlateDiffArgs {
            jobs_path,
            oracle: Some(oracle),
            oracle_dir: None,
            candidate: CandidateMode::Oracle,
            out_dir: Some(tmp.path().join("report")),
            save_candidate_dir: None,
            strict_tier3: true,
            no_val: false,
            profile: false,
            profile_out: None,
            limit: None,
        };
        let log = LogSink::in_memory();
        let summary = run_xlate_diff(&args, &env, &log).expect("run C# vs C# smoke");
        assert!(summary.passed(), "C# vs C# diff failed: {summary:?}");
        assert_eq!(summary.total, 1);
        assert_eq!(summary.tier1_pass, 1);
        assert_eq!(summary.tier2_pass, 1);
        assert_eq!(summary.tier3_pass, 1);
    }
}
