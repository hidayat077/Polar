//! Android pack orchestrator (`scripts/pack_android.py` port).
//!
//! Reads a dumped game folder or `.nup` archive (including non-owning `DM_NUP_FD`),
//! dispatches AArch64 and ARM32 module rewrites through `polar-nso-rewrite`
//! (`DefaultPatchHooks` + `GamePatchRegistry`), builds optional `scene_res` overlays,
//! copies cheats and `game.tsv`, stages shaders via [`PackCallbacks`], and writes
//! `pack.tsv` format 1 byte-identical to Python.

pub mod assets;
pub mod keys;
pub mod rewrite;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use polar_core::game::{self, Game};
use polar_core::{nup, pack_dump, CancelToken, EnvOverlay, LogSink, PolarError, Result, EXIT_OK};
use sha2::{Digest, Sha256};

use crate::pack_android::assets::{
    pack_shaders, packer_commit, place_cheats, scene_overlays, verified_guest_bank, work_dir,
};
use crate::pack_android::keys::{
    dlc_required_version, dump_modules, hex_lower, is_arm32_profile, module_ready, nso_build_id,
    nso_zbic, pack_nros, program_dir, read_spec_prefix, rel_path, split_addons, unregistered,
    upgrade_keys, write_lf_atomic, ARM32_OUTPUT_EXTS, FORMAT,
};
use crate::pack_android::rewrite::{
    place_nros, rewrite_modules, rewrite_variants, unfinished_nros,
};

/// Parsed arguments for `pack_android`.
#[derive(Debug, Clone)]
pub struct PackOptions {
    pub game: PathBuf,
    pub version: Option<u32>,
    pub program: u32,
    pub out: Option<PathBuf>,
    pub jobs: usize,
    pub shader_cache: Option<PathBuf>,
    pub shader_pkg: Option<PathBuf>,
    pub shader_python: Option<String>,
    pub xlate_jobs: usize,
    pub no_shaders: bool,
    pub optional_shaders: bool,
    pub code_only: bool,
    pub keep_code: bool,
    pub made_by: Option<String>,
    pub in_process: bool,
    pub exefs_patches: Vec<PathBuf>,
    pub repo_root: PathBuf,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self {
            game: PathBuf::new(),
            version: None,
            program: 0,
            out: None,
            jobs: 2,
            shader_cache: None,
            shader_pkg: None,
            shader_python: None,
            xlate_jobs: 8,
            no_shaders: false,
            optional_shaders: false,
            code_only: false,
            keep_code: false,
            made_by: None,
            in_process: false,
            exefs_patches: Vec::new(),
            repo_root: default_repo_root(),
        }
    }
}

/// Optional integration hooks implemented by `polar-cli` and `polar-android-jni`
/// so `polar-nso-rewrite` does not depend on `polar-shader-split` or `polar-vk-build`.
pub trait PackCallbacks {
    /// Collect NROs registered by NRRs in `romfs_spec`.
    #[allow(clippy::too_many_arguments)]
    fn collect_nros(
        &self,
        _exe_spec: &str,
        _romfs_spec: &str,
        _work: &Path,
        _in_process: bool,
        _env: &EnvOverlay,
        _log: &LogSink,
        _cancel: &CancelToken,
    ) -> Result<BTreeMap<String, PathBuf>> {
        Ok(BTreeMap::new())
    }

    /// Return the current `DMSH_VK_CHAIN` 12-hex string.
    fn vk_chain(&self, repo: &Path, _env: &EnvOverlay) -> Result<String> {
        let hdr = repo.join("dm/gfx/nvn/dmsh_chain_vk.h");
        let text =
            fs::read_to_string(&hdr).map_err(|e| PolarError::io(hdr.display().to_string(), e))?;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("#define DMSH_VK_CHAIN \"") {
                if let Some(v) = rest.strip_suffix('"') {
                    return Ok(v.to_owned());
                }
            }
        }
        Err(PolarError::InvalidInput(
            "dm/gfx/nvn/dmsh_chain_vk.h has no DMSH_VK_CHAIN".to_owned(),
        ))
    }

    /// Compute the profile's shader inputs digest (`dmsh_chain.inputs(g)`).
    fn game_inputs(&self, g: &Game) -> Result<String> {
        let mut h = Sha256::new();
        let gt = g.dir.join("game.tsv");
        let b = fs::read(&gt).map_err(|e| PolarError::io(gt.display().to_string(), e))?;
        h.update(b);
        Ok(hex_lower(&h.finalize())[..16].to_owned())
    }

    /// Read `(version, keys)` from a `dmsh_vk.lib`.
    fn library_keys(&self, _lib_path: &Path) -> Result<(String, BTreeSet<String>)> {
        Err(PolarError::InvalidInput(
            "library_keys callback not wired".to_owned(),
        ))
    }

    /// Run `shader_split` into `pkg_dir`.
    #[allow(clippy::too_many_arguments)]
    fn split_shaders(
        &self,
        _romfs_spec: &str,
        _main_spec: &str,
        _pkg_dir: &Path,
        _g: &Game,
        _aoc: &[String],
        _nros: Option<&Path>,
        _env: &EnvOverlay,
        _log: &LogSink,
        _cancel: &CancelToken,
    ) -> Result<()> {
        Err(PolarError::InvalidInput(
            "shader_split callback not wired; pass --no-shaders or use polar-tool pack-android"
                .to_owned(),
        ))
    }

    /// Run `vk_android_build` into `cache_dir`.
    #[allow(clippy::too_many_arguments)]
    fn vk_build(
        &self,
        _pkg_dir: &Path,
        _cache_dir: &Path,
        _swork_dir: &Path,
        _g: &Game,
        _xlate_jobs: usize,
        _env: &EnvOverlay,
        _log: &LogSink,
        _cancel: &CancelToken,
    ) -> Result<()> {
        Err(PolarError::InvalidInput(
            "vk_android_build callback not wired; pass --no-shaders or use polar-tool pack-android"
                .to_owned(),
        ))
    }

    /// Non-blocking post-build warning check for unexcused failures in `_vk_build.json`.
    fn warn_ondevice_failures(&self, _g: &Game, _lib_dir: &Path, _version: &str, _log: &LogSink) {}
}

/// Default callbacks suitable for standalone library callers that pass `--no-shaders`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopCallbacks;

impl PackCallbacks for NoopCallbacks {}

pub fn default_repo_root() -> PathBuf {
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors() {
            if anc.join("dm/gfx/nvn/dmsh_chain_vk.h").is_file()
                || anc.join("dm/games/game.py").is_file()
                || anc.join("dm/gfx/tools/dmsh_chain.py").is_file()
            {
                return anc.to_path_buf();
            }
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from("."))
}

/// Parse `scripts/pack_android.py`-compatible CLI arguments.
pub fn parse_cli_args(args: &[String]) -> Result<PackOptions> {
    let mut opts = PackOptions::default();
    let mut pos: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--version" => {
                let v = args.get(i + 1).ok_or_else(|| {
                    PolarError::InvalidInput("--version requires an integer".to_owned())
                })?;
                opts.version =
                    Some(v.parse::<u32>().map_err(|_| {
                        PolarError::InvalidInput(format!("invalid --version: {v}"))
                    })?);
                i += 2;
            }
            "--program" => {
                let v = args.get(i + 1).ok_or_else(|| {
                    PolarError::InvalidInput("--program requires an integer".to_owned())
                })?;
                opts.program = v
                    .parse::<u32>()
                    .map_err(|_| PolarError::InvalidInput(format!("invalid --program: {v}")))?;
                i += 2;
            }
            "--out" => {
                let v = args.get(i + 1).ok_or_else(|| {
                    PolarError::InvalidInput("--out requires a directory".to_owned())
                })?;
                opts.out = Some(PathBuf::from(v));
                i += 2;
            }
            "-j" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| PolarError::InvalidInput("-j requires an integer".to_owned()))?;
                opts.jobs = v
                    .parse::<usize>()
                    .map_err(|_| PolarError::InvalidInput(format!("invalid -j: {v}")))?
                    .max(1);
                i += 2;
            }
            "-J" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| PolarError::InvalidInput("-J requires an integer".to_owned()))?;
                opts.xlate_jobs = v
                    .parse::<usize>()
                    .map_err(|_| PolarError::InvalidInput(format!("invalid -J: {v}")))?
                    .max(1);
                i += 2;
            }
            "--shader-cache" => {
                let v = args.get(i + 1).ok_or_else(|| {
                    PolarError::InvalidInput("--shader-cache requires a directory".to_owned())
                })?;
                opts.shader_cache = Some(PathBuf::from(v));
                i += 2;
            }
            "--shader-pkg" => {
                let v = args.get(i + 1).ok_or_else(|| {
                    PolarError::InvalidInput("--shader-pkg requires a directory".to_owned())
                })?;
                opts.shader_pkg = Some(PathBuf::from(v));
                i += 2;
            }
            "--shader-python" => {
                let v = args.get(i + 1).ok_or_else(|| {
                    PolarError::InvalidInput("--shader-python requires a path".to_owned())
                })?;
                opts.shader_python = Some(v.clone());
                i += 2;
            }
            "--no-shaders" => {
                opts.no_shaders = true;
                i += 1;
            }
            "--optional-shaders" => {
                opts.optional_shaders = true;
                i += 1;
            }
            "--code-only" => {
                opts.code_only = true;
                i += 1;
            }
            "--keep-code" => {
                opts.keep_code = true;
                i += 1;
            }
            "--made-by" => {
                let v = args.get(i + 1).ok_or_else(|| {
                    PolarError::InvalidInput("--made-by requires text".to_owned())
                })?;
                opts.made_by = Some(v.clone());
                i += 2;
            }
            "--in-process" => {
                opts.in_process = true;
                i += 1;
            }
            "--exefs-patches" => {
                let v = args.get(i + 1).ok_or_else(|| {
                    PolarError::InvalidInput("--exefs-patches requires a directory".to_owned())
                })?;
                opts.exefs_patches.push(PathBuf::from(v));
                i += 2;
            }
            flag if flag.starts_with('-') => {
                return Err(PolarError::InvalidInput(format!("unknown option: {flag}")));
            }
            _ => {
                pos.push(a);
                i += 1;
            }
        }
    }
    if pos.len() != 1 {
        return Err(PolarError::InvalidInput(
            "usage: pack-android <game folder | .nup file> [--version N] [--program N] [--out DIR] [-j N] [--shader-cache DIR] [--shader-pkg DIR] [--shader-python PY] [-J N] [--no-shaders | --optional-shaders] [--code-only | --keep-code] [--made-by TEXT] [--in-process] [--exefs-patches DIR]"
                .to_owned(),
        ));
    }
    opts.game = PathBuf::from(pos[0]);
    Ok(opts)
}

/// Remove any leftover staging folders or `.tmp`/`.partial` files under `out`.
fn cleanup_interrupted(out: &Path) {
    let Ok(rd) = fs::read_dir(out) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with(".rewrite-") || name == ".nup-src" {
            let _ = fs::remove_dir_all(&p);
        } else if name.ends_with(".tmp") || name.ends_with(".partial") {
            let _ = fs::remove_file(&p);
        }
    }
}

/// Execute the full Android packing pipeline.
pub fn run_pack(
    opts: &PackOptions,
    cb: &dyn PackCallbacks,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<PathBuf> {
    let mut run_env = env.clone();
    if !opts.exefs_patches.is_empty() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let joined = opts
            .exefs_patches
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(sep);
        run_env.set("DM_EXEFS_PATCHES", &joined);
    }

    let folder = fs::canonicalize(&opts.game).unwrap_or_else(|_| opts.game.clone());
    let scan = pack_dump::scan(&folder, &run_env)?;
    let app0 = scan.title_id;
    let mut app = app0;
    let mut conorig: Option<String> = None;
    let ver: u32;
    let vdir: String;
    let exe: String;
    let romfs: String;

    if opts.program != 0 {
        if nup::is_nup(&folder, &run_env) {
            return Err(PolarError::InvalidInput(format!(
                "--program {}: {} is a .nup, which holds program 0 only; pack from the dump folder (updates/<version>/program/{}/)",
                opts.program,
                folder.display(),
                opts.program
            )));
        }
        let Some((pver, pvdir)) = program_dir(&folder, opts.program, &run_env) else {
            return Err(PolarError::InvalidInput(format!(
                "{}: no program/{}/exefs/main.npdm in updates/<version>/ or base/ (the console's layout, docs/agents/01-extract.md)",
                folder.display(),
                opts.program
            )));
        };
        ver = pver;
        let max_v = scan.versions.keys().next_back().copied().unwrap_or(0);
        conorig = Some(pack_dump::version_part(
            &folder,
            &scan.versions,
            max_v,
            "romfs",
            &run_env,
        )?);
        let npdm = pvdir.join("exefs/main.npdm");
        app = pack_dump::program_id(&npdm.display().to_string(), &run_env)?;
        if (app & 0xFFFF_FFFF_FFFF_E000 & !0xFF) != (app0 & 0xFFFF_FFFF_FFFF_E000)
            || (app & 0xFF) != u64::from(opts.program)
        {
            return Err(PolarError::InvalidInput(format!(
                "{}: program ID {app:016X} is not program {} of {app0:016X}",
                pvdir.display(),
                opts.program
            )));
        }
        vdir = pvdir.display().to_string();
        exe = pvdir.join("exefs").display().to_string();
        romfs = pvdir.join("romfs").display().to_string();
    } else {
        ver = match opts.version {
            Some(v) => v,
            None => scan.versions.keys().next_back().copied().unwrap_or(0),
        };
        if ver != 0 && !scan.versions.contains_key(&ver) {
            let have: Vec<String> = scan.versions.keys().map(u32::to_string).collect();
            return Err(PolarError::InvalidInput(format!(
                "no updates/{ver} (have: {})",
                if have.is_empty() {
                    "none".to_owned()
                } else {
                    have.join(", ")
                }
            )));
        }
        vdir = pack_dump::version_dir(&folder, &scan.versions, ver, &run_env)?;
        exe = pack_dump::version_part(&folder, &scan.versions, ver, "exefs", &run_env)?;
        romfs = pack_dump::version_part(&folder, &scan.versions, ver, "romfs", &run_env)?;
    }

    let games_dir = opts.repo_root.join("dm/games");
    let g = game::load(Some(&format!("{app:016X}")), &run_env, &games_dir).map_err(|_| {
        PolarError::InvalidInput(format!(
            "no profile dm/games/{app:016X}: the Android pack needs one"
        ))
    })?;

    for (&tid, p) in &scan.dlc {
        let need = dlc_required_version(p)?;
        if need > ver {
            let _ = log.emit_red(&format!(
                "DLC {tid:016X} needs game version {need} or later (its content meta record); this pack is version {ver}: the game may not use it"
            ));
        }
    }

    let npdm_spec = format!("{exe}/main.npdm");
    let pid = pack_dump::program_id(&npdm_spec, &run_env)?;
    if pid != app {
        return Err(PolarError::InvalidInput(format!(
            "{vdir}: program ID {pid:016X}, the base is {app:016X}"
        )));
    }
    let head = read_spec_prefix(&npdm_spec, 0x10, &run_env)?;
    let arm32 = is_arm32_profile(&g);
    if head.len() >= 0x0d && &head[..4] == b"META" && arm32 == ((head[0x0c] & 1) != 0) {
        return Err(PolarError::InvalidInput(format!(
            "{npdm_spec}: the profile selects arch {} but the NPDM 64-bit flag says {}",
            if arm32 { "32" } else { "64" },
            if (head[0x0c] & 1) != 0 { "64" } else { "32" }
        )));
    }

    let mods = dump_modules(&g, &exe, &run_env)?;
    let mut srcs: BTreeMap<String, String> = BTreeMap::new();
    let mut missing = Vec::new();
    let exe_rfs = polar_core::romfs::RomFs::open(&exe, &run_env)?;
    for m in &mods {
        if exe_rfs.is_file(m) {
            srcs.insert(m.clone(), format!("{exe}/{m}"));
        } else {
            missing.push(m.clone());
        }
    }
    if !missing.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "{exe}: no {} (the profile's modules are {})",
            missing.join(", "),
            mods.join(" ")
        )));
    }
    if !opts.keep_code {
        let zb: Vec<String> = srcs
            .iter()
            .filter(|(_, s)| nso_zbic(s, &run_env))
            .map(|(m, _)| m.clone())
            .collect();
        if !zb.is_empty() {
            let _ = log.emit_line(&format!(
                "  ZBIC-compressed module(s): {} (requires libzbicdec / DM_ZBIC_LIB)",
                zb.join(" ")
            ));
        }
    }

    let default_out = folder
        .parent()
        .unwrap_or(&folder)
        .join(format!("{app:016X}-work"))
        .join("android-pack");
    let raw_out = opts.out.clone().unwrap_or(default_out);
    let out = fs::canonicalize(&raw_out).unwrap_or(raw_out);
    let repo_canon = fs::canonicalize(&opts.repo_root).unwrap_or_else(|_| opts.repo_root.clone());
    if out.starts_with(&repo_canon) {
        return Err(PolarError::InvalidInput(format!(
            "{} is inside the repository: packs never go there",
            out.display()
        )));
    }
    fs::create_dir_all(&out).map_err(|e| PolarError::io(out.display().to_string(), e))?;
    let mut work = work_dir(&out, app);

    if (!opts.keep_code || !opts.no_shaders) && srcs.values().any(|s| nso_zbic(s, &run_env)) {
        rewrite::ensure_zbic_lib(&out, &opts.repo_root, &mut run_env, log)?;
    }

    let mut ids: BTreeMap<String, String> = BTreeMap::new();
    for m in &mods {
        let id = nso_build_id(&srcs[m], &run_env)?;
        ids.insert(m.clone(), id);
    }
    let _ = log.emit_line(&format!(
        "{app:016X} {} version {ver}: {vdir}",
        g.get_or("name", "?")
    ));
    for (m, known) in unregistered(&g, &ids) {
        let _ = log.emit_red(&format!(
            "{m} build {} is none of the profile's builds ({}): build-gated cuts do not apply",
            ids[&m],
            known.join(", ")
        ));
    }

    let res: Result<PathBuf> = (|| {
        cancel.check()?;
        if opts.keep_code {
            let _ = log.emit_stage("checking the rewritten code");
            let mut gaps = Vec::new();
            for m in &mods {
                let req: Vec<String> = if arm32 {
                    ARM32_OUTPUT_EXTS
                        .iter()
                        .map(|e| format!("{m}.{e}"))
                        .collect()
                } else {
                    vec![format!("{m}.patched.bin")]
                };
                let mut miss: Vec<String> =
                    req.into_iter().filter(|f| !out.join(f).is_file()).collect();
                let kf = format!("{m}.android.key");
                if !out.join(&kf).is_file() {
                    miss.push(kf);
                }
                if !module_ready(&out, m, arm32) || !miss.is_empty() {
                    gaps.push(format!("{m} ({} missing)", miss.join(" and ")));
                }
            }
            gaps.extend(unfinished_nros(&out));
            if !gaps.is_empty() {
                return Err(PolarError::InvalidInput(format!(
                    "--keep-code: the rewrite step has not finished for {} in {}: run the rewrite step again",
                    gaps.join(", "),
                    out.display()
                )));
            }
            let _ = log.emit_line("  modules kept as they are (--keep-code)");
        } else {
            work = folder
                .parent()
                .unwrap_or(&folder)
                .join(format!("{app:016X}-work"));
            let nros =
                cb.collect_nros(&exe, &romfs, &work, opts.in_process, &run_env, log, cancel)?;
            let mut all_srcs = srcs.clone();
            for (n, p) in &nros {
                all_srcs.insert(n.clone(), p.display().to_string());
            }
            let rw_res = rewrite_modules(
                &all_srcs,
                &out,
                &g,
                &opts.repo_root,
                opts.in_process,
                &run_env,
                log,
                cancel,
            )
            .and_then(|()| {
                rewrite_variants(
                    &srcs,
                    &out,
                    &g,
                    &opts.repo_root,
                    opts.in_process,
                    &run_env,
                    log,
                    cancel,
                )
            });
            let _ = fs::remove_dir_all(out.join(".nup-src"));
            rw_res?;
            let coll = work.join("android-nro");
            let coll_opt = (coll.join("nro.tsv").is_file()
                && work.join("android-nro.key").is_file())
            .then_some(coll.as_path());
            place_nros(coll_opt, &out)?;
        }

        if opts.code_only {
            let _ = log.emit_line(&format!(
                "done: the modules in {} (--code-only: pack.tsv and the shaders unchanged)",
                out.display()
            ));
            return Ok(out.clone());
        }

        if opts.keep_code {
            let kw = folder
                .parent()
                .unwrap_or(&folder)
                .join(format!("{app:016X}-work"));
            let coll = kw.join("android-nro");
            let has_coll = coll.join("nro.tsv").is_file() && kw.join("android-nro.key").is_file();
            let mut all = srcs.clone();
            if has_coll {
                for n in pack_nros(&out) {
                    let p = coll.join(format!("{n}.nro"));
                    if p.is_file() {
                        all.insert(n, p.display().to_string());
                    }
                }
            }
            upgrade_keys(&all, &out, &g, &opts.repo_root, &run_env, log)?;
        }

        let dst_game_tsv = out.join("game.tsv");
        fs::copy(g.dir.join("game.tsv"), &dst_game_tsv)
            .map_err(|e| PolarError::io(dst_game_tsv.display().to_string(), e))?;
        place_cheats(&g, &out, log)?;

        let guest_vk = verified_guest_bank(&g, &out, ids.get("main").map(String::as_str), log)?;
        let shaders = if guest_vk || opts.no_shaders {
            None
        } else {
            let split_romfs = conorig.as_deref().unwrap_or(romfs.as_str());
            let aoc = split_addons(app, &scan.dlc);
            let coll = work.join("android-nro");
            let coll_opt = (coll.join("nro.tsv").is_file()
                && work.join("android-nro.key").is_file())
            .then_some(coll.as_path());
            pack_shaders(
                opts,
                &g,
                &work,
                &out,
                split_romfs,
                &exe,
                &aoc,
                coll_opt,
                cb,
                &run_env,
                log,
                cancel,
            )?
        };

        let scenes = scene_overlays(&g, &romfs, &out, &run_env, log);
        let top = if nup::is_nup(&folder, &run_env) {
            folder.parent().unwrap_or(&folder)
        } else {
            folder.as_path()
        };

        let mut rows: Vec<(String, String)> = vec![
            ("format".to_owned(), FORMAT.to_string()),
            ("title_id".to_owned(), format!("{app:016X}")),
            ("name".to_owned(), g.get_or("name", "")),
            ("version".to_owned(), ver.to_string()),
            ("target".to_owned(), "android".to_owned()),
            ("modules".to_owned(), mods.join(" ")),
        ];
        for m in &mods {
            rows.push(("build".to_owned(), format!("{m}={}", ids[m])));
        }
        let romfs_rel = rel_path(&romfs, top)?;
        rows.push(("romfs".to_owned(), romfs_rel.clone()));
        for (&tid, p) in &scan.dlc {
            let idx = pack_dump::dlc_index(tid, app);
            rows.push(("aoc".to_owned(), format!("{idx}\t{}", rel_path(p, top)?)));
        }
        if opts.program != 0 {
            rows.push(("program".to_owned(), opts.program.to_string()));
            rows.push(("application".to_owned(), format!("{app0:016X}")));
            if let Some(ref cr) = conorig {
                rows.push((
                    "romfs_program".to_owned(),
                    format!("0\t{}", rel_path(cr, top)?),
                ));
            }
            rows.push((
                "romfs_program".to_owned(),
                format!("{}\t{romfs_rel}", opts.program),
            ));
        }
        if let Some(ref sh) = shaders {
            let srel = sh
                .strip_prefix(&out)
                .map_err(|_| PolarError::InvalidInput("shader library outside pack".to_owned()))?
                .to_string_lossy()
                .replace('\\', "/");
            rows.push(("shaders".to_owned(), srel));
        }
        for (n, p) in &scenes {
            rows.push(("scene_res".to_owned(), format!("{n}\t{p}")));
        }
        rows.push((
            "packer".to_owned(),
            packer_commit(&opts.repo_root, &run_env),
        ));
        if let Some(ref mb) = opts.made_by {
            rows.push(("made_by".to_owned(), mb.clone()));
        }

        let _ = log.emit_stage("writing the pack's list of files");
        let mut tsv = String::new();
        for (k, v) in rows {
            tsv.push_str(&k);
            tsv.push('\t');
            tsv.push_str(&v);
            tsv.push('\n');
        }
        write_lf_atomic(&out.join("pack.tsv"), &tsv)?;

        let size_bytes = dir_size(&out);
        let _ = log.emit_line(&format!(
            "done: {} ({:.1} MiB); RomFS {romfs_rel} and {} DLC stay in the game folder",
            out.display(),
            size_bytes as f64 / (1024.0 * 1024.0),
            scan.dlc.len()
        ));
        Ok(out.clone())
    })();

    if let Err(ref err) = res {
        if err.is_interrupted() {
            cleanup_interrupted(&out);
        }
    }
    res
}

fn dir_size(root: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(rd) = fs::read_dir(root) else {
        return 0;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total += dir_size(&p);
        } else if let Ok(m) = p.metadata() {
            total += m.len();
        }
    }
    total
}

/// CLI entrypoint with custom [`PackCallbacks`].
pub fn run_cli_with_callbacks(
    args: &[String],
    cb: &dyn PackCallbacks,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<i32> {
    let opts = parse_cli_args(args)?;
    run_pack(&opts, cb, env, log, cancel)?;
    Ok(EXIT_OK)
}

/// CLI entrypoint using [`NoopCallbacks`] (suitable for `--no-shaders` packs).
pub fn run_cli(
    args: &[String],
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<i32> {
    run_cli_with_callbacks(args, &NoopCallbacks, env, log, cancel)
}
