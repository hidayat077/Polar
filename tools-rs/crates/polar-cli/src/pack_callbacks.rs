//! Full [`PackCallbacks`] wiring `polar-shader-split` and `polar-vk-build` into `pack_android`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use polar_core::game::Game;
use polar_core::romfs::{ReadAt, RomFs};
use polar_core::{CancelToken, EnvOverlay, LogSink, PolarError, Result};
use polar_nso_rewrite::pack_android::assets::map_keys;
use polar_nso_rewrite::pack_android::keys::{
    hex_lower, pack_nros, part, write_lf_atomic, NRO_TOOLS,
};
use polar_nso_rewrite::pack_android::PackCallbacks;
use polar_shader_split::nro_collect;
use polar_shader_split::pipeline::{run_split, SplitArgs, LIST_SEP};
use polar_shader_split::targeted::{build_id, may_lack, version_for_main_build};
use polar_vk_build::abi::VkAbi;
use polar_vk_build::chain;
use polar_vk_build::delta::{not_built_there, parse_manifest, selection, VkLibrary};
use sha2::{Digest, Sha256};

pub struct FullPackCallbacks;

fn nrr_files(romfs_spec: &str, env: &EnvOverlay) -> Result<Vec<(String, Vec<u8>)>> {
    let rfs = RomFs::open(romfs_spec, env)?;
    let mut out = Vec::new();
    for wf in rfs.walk_files()? {
        if wf.rel_path.ends_with(".nrr") {
            let bytes = rfs.read_bytes(&wf.rel_path)?;
            out.push((wf.rel_path, bytes));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn nro_key(
    repo: &Path,
    exe_spec: &str,
    romfs_spec: &str,
    nrrs: &[(String, Vec<u8>)],
    env: &EnvOverlay,
) -> Result<String> {
    let mut h = Sha256::new();
    for f in NRO_TOOLS {
        let p = repo.join(f);
        if p.is_file() {
            let b = fs::read(&p).map_err(|e| PolarError::io(p.display().to_string(), e))?;
            part(&mut h, f, &b);
        }
    }
    for (name, b) in nrrs {
        part(&mut h, name, b);
    }
    let exe_rfs = RomFs::open(exe_spec, env)?;
    let mut exe_files: Vec<String> = exe_rfs
        .list_dir("")?
        .into_iter()
        .filter(|(_, is_dir)| !*is_dir)
        .map(|(n, _)| n)
        .collect();
    exe_files.sort();
    for n in exe_files {
        let prefix = exe_rfs.read_prefix(&n, 0x100)?;
        let sz = exe_rfs.open_file(&n)?.len();
        let mut buf = prefix;
        buf.extend_from_slice(sz.to_string().as_bytes());
        part(&mut h, &n, &buf);
    }
    let rfs = RomFs::open(romfs_spec, env)?;
    let mut files = rfs.walk_files()?;
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    for wf in files {
        part(&mut h, &wf.rel_path, wf.size.to_string().as_bytes());
    }
    Ok(hex_lower(&h.finalize()))
}

fn allowed_absent_keys(g: &Game, main_spec: Option<&str>, env: &EnvOverlay) -> BTreeSet<String> {
    let ver = main_spec
        .and_then(|ms| build_id(ms, env))
        .and_then(|bid| version_for_main_build(g, &bid));
    may_lack(g, ver.as_deref()).into_iter().collect()
}

fn absent_optional(g: &Game, pkg_dir: &Path, env: &EnvOverlay) -> BTreeSet<String> {
    let mut allowed = allowed_absent_keys(g, None, env);
    let listed = polar_shader_split::targeted::shader_versions(g);
    for v in &listed {
        allowed.extend(polar_shader_split::targeted::other_version_keys(g, Some(v)));
    }
    if allowed.is_empty() {
        return BTreeSet::new();
    }
    let absent_file = pkg_dir.join("_absent.tsv");
    if absent_file.is_file() {
        let Ok(text) = fs::read_to_string(&absent_file) else {
            return BTreeSet::new();
        };
        let keys: BTreeSet<String> = text
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_owned)
            .collect();
        return if !keys.is_empty() && keys.is_subset(&allowed) {
            keys
        } else {
            BTreeSet::new()
        };
    }
    let split_map = pkg_dir.parent().map(|p| p.join("shader_map.tsv"));
    let profile_map = g.dir.join("shader_map.tsv");
    if let (Some(sm), true) = (split_map.filter(|p| p.is_file()), profile_map.is_file()) {
        if let (Ok(want), Ok(have)) = (map_keys(&profile_map), map_keys(&sm)) {
            let keys: BTreeSet<String> = want.difference(&have).cloned().collect();
            if !keys.is_empty() && keys.is_subset(&allowed) {
                return keys;
            }
        }
    }
    BTreeSet::new()
}

fn selected_keys(profile_dir: &Path) -> Result<Option<Vec<String>>> {
    let seen = profile_dir.join("shader_seen.tsv");
    if !seen.is_file() {
        return Ok(None);
    }
    let map = profile_dir.join("shader_map.tsv");
    if !map.is_file() {
        return Ok(None);
    }
    let map_text =
        fs::read_to_string(&map).map_err(|e| PolarError::io(map.display().to_string(), e))?;
    let keys: BTreeSet<String> = map_text
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("package\t"))
        .filter_map(|l| l.split('\t').nth(3).map(str::to_owned))
        .collect();
    let seen_text =
        fs::read_to_string(&seen).map_err(|e| PolarError::io(seen.display().to_string(), e))?;
    Ok(Some(selection(&seen_text, &keys)))
}

impl PackCallbacks for FullPackCallbacks {
    fn collect_nros(
        &self,
        exe_spec: &str,
        romfs_spec: &str,
        work: &Path,
        in_process: bool,
        env: &EnvOverlay,
        log: &LogSink,
        cancel: &CancelToken,
    ) -> Result<BTreeMap<String, PathBuf>> {
        let coll = work.join("android-nro");
        let kf = work.join("android-nro.key");
        let nrrs = nrr_files(romfs_spec, env)?;
        if nrrs.is_empty() {
            let _ = fs::remove_file(&kf);
            let _ = fs::remove_dir_all(&coll);
            return Ok(BTreeMap::new());
        }
        let repo = chain::default_repo_root();
        let key = nro_key(&repo, exe_spec, romfs_spec, &nrrs, env)?;
        let have_ok = coll.join("nro.tsv").is_file()
            && kf.is_file()
            && fs::read_to_string(&kf).is_ok_and(|s| s.trim() == key);
        if !have_ok {
            fs::create_dir_all(work).map_err(|e| PolarError::io(work.display().to_string(), e))?;
            let _ = fs::remove_file(&kf);
            let _ = fs::remove_dir_all(&coll);
            fs::create_dir_all(&coll).map_err(|e| PolarError::io(coll.display().to_string(), e))?;
            let _ = log.emit_stage(&format!(
                "finding the NROs {} NRR file{} register{}",
                nrrs.len(),
                if nrrs.len() != 1 { "s" } else { "" },
                if nrrs.len() != 1 { "" } else { "s" }
            ));
            let mut nro_env = env.clone();
            if in_process {
                nro_env.set("DM_NRO_COLLECT_J", "1");
            }
            nro_collect::collect_nros(
                romfs_spec,
                &coll,
                None,
                Some(exe_spec),
                &nro_env,
                log,
                cancel,
            )?;
            write_lf_atomic(&kf, &format!("{key}\n"))?;
        }
        let mut got = BTreeMap::new();
        for n in pack_nros(&coll) {
            got.insert(n.clone(), coll.join(format!("{n}.nro")));
        }
        let _ = log.emit_line(&format!("  NROs: {} the game loads at run time", got.len()));
        Ok(got)
    }

    fn vk_chain(&self, repo: &Path, env: &EnvOverlay) -> Result<String> {
        chain::vk_version(&repo.join("dm/gfx"), env)
    }

    fn game_inputs(&self, g: &Game) -> Result<String> {
        chain::game_inputs(g)
    }

    fn library_keys(&self, lib_path: &Path) -> Result<(String, BTreeSet<String>)> {
        let abi_vk = chain::default_gfx_dir().join("nvn/dmsh_abi_vk.h");
        let vk = VkAbi::load(&abi_vk)?;
        let lib = VkLibrary::open(lib_path, &vk)?;
        let ver = lib.version.clone();
        let keys = lib.index.keys().cloned().collect();
        Ok((ver, keys))
    }

    fn split_shaders(
        &self,
        romfs_spec: &str,
        main_spec: &str,
        pkg_dir: &Path,
        g: &Game,
        aoc: &[String],
        nros: Option<&Path>,
        env: &EnvOverlay,
        log: &LogSink,
        cancel: &CancelToken,
    ) -> Result<()> {
        let tmp = pkg_dir.with_file_name(format!(
            "{}.tmp",
            pkg_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("pkg")
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).map_err(|e| PolarError::io(tmp.display().to_string(), e))?;
        let mut senv = env.clone();
        senv.set("DM_GAME", &g.id);
        senv.set("DM_SPLIT_TARGETED", "1");
        if let Some(ooz) = senv.get_non_empty("DM_OODLE_OOZ").map(str::to_owned) {
            if !g.dir.join("shader_map.tsv").is_file() {
                return Err(PolarError::InvalidInput(format!(
                    "DM_OODLE_OOZ is set ({ooz}), and the profile {} has no shader_map.tsv to check the ooz decoder's output against: this game's shaders are not decoded with it",
                    g.id
                )));
            }
            if senv.get_non_empty("DM_UE_DECODE").is_none() {
                if let Some(parent) = pkg_dir.parent() {
                    senv.set(
                        "DM_UE_DECODE",
                        parent.join("ue_shaders").display().to_string(),
                    );
                }
            }
            if senv.get_non_empty("DM_LZ5_DECODER").is_none() {
                let exe = if cfg!(windows) {
                    "lz5unoodle.exe"
                } else {
                    "lz5unoodle"
                };
                let beside = pkg_dir
                    .parent()
                    .and_then(Path::parent)
                    .map(|work| work.join("tools").join(exe))
                    .filter(|p| p.is_file());
                let found = beside.or_else(|| {
                    let path_var = senv.get_non_empty("PATH")?;
                    std::env::split_paths(path_var)
                        .map(|d| d.join(exe))
                        .find(|p| p.is_file())
                });
                if let Some(lz5) = found {
                    senv.set("DM_LZ5_DECODER", lz5.display().to_string());
                }
            }
        }
        if senv.get("DM_SPLIT_SELECTED").is_none()
            && selected_keys(&g.dir)?.is_some_and(|k| !k.is_empty())
        {
            senv.set("DM_SPLIT_SELECTED", "1");
        }
        if let Some(nd) = nros {
            senv.set("DM_NRO_DIR", nd.display().to_string());
        }
        let split_args = SplitArgs {
            romfs_list: romfs_spec.to_owned(),
            main_list: main_spec.to_owned(),
            pkg_dir: tmp.join("pkg"),
            map_out: tmp.join("shader_map.tsv"),
            facts_out: tmp.join("shader_facts.tsv"),
            pairs_out: Some(tmp.join("shader_pairs.tsv")),
            pso_out: Some(tmp.join("pso_pairs.tsv")),
            dlc_list: (!aoc.is_empty()).then(|| aoc.join(&LIST_SEP.to_string())),
        };
        run_split(&split_args, &senv, log, cancel)?;
        let profile_map = g.dir.join("shader_map.tsv");
        let split_map = tmp.join("shader_map.tsv");
        if profile_map.is_file() && split_map.is_file() {
            let want = map_keys(&profile_map)?;
            let have = map_keys(&split_map)?;
            let absent: BTreeSet<String> = want.difference(&have).cloned().collect();
            if !absent.is_empty() {
                let opt = allowed_absent_keys(g, Some(main_spec), &senv);
                if absent.is_subset(&opt) {
                    let mut text = String::new();
                    for k in &absent {
                        text.push_str(k);
                        text.push('\n');
                    }
                    write_lf_atomic(&tmp.join("pkg/_absent.tsv"), &text)?;
                    let _ = log.emit_line(&format!(
                        "shaders: {} of the profile's shaders are not in this build of the game (shader_optional.tsv): listed in {}/_absent.tsv",
                        absent.len(),
                        pkg_dir
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("pkg")
                    ));
                }
            }
        }
        let _ = fs::remove_dir_all(pkg_dir);
        fs::rename(tmp.join("pkg"), pkg_dir)
            .map_err(|e| PolarError::io(pkg_dir.display().to_string(), e))?;
        for f in [
            "shader_map.tsv",
            "shader_facts.tsv",
            "shader_pairs.tsv",
            "pso_pairs.tsv",
        ] {
            let src = tmp.join(f);
            if src.is_file() {
                if let Some(parent) = pkg_dir.parent() {
                    let _ = fs::rename(&src, parent.join(f));
                }
            }
        }
        let _ = fs::remove_dir_all(&tmp);
        Ok(())
    }

    fn vk_build(
        &self,
        pkg_dir: &Path,
        cache_dir: &Path,
        swork_dir: &Path,
        g: &Game,
        xlate_jobs: usize,
        env: &EnvOverlay,
        log: &LogSink,
        cancel: &CancelToken,
    ) -> Result<()> {
        let mut benv = env.clone();
        benv.set("DM_GAME", &g.id);
        benv.set("J", xlate_jobs.to_string());
        benv.set("WORK", swork_dir.display().to_string());
        let mut args = vec![
            "--target".to_owned(),
            "vulkan".to_owned(),
            pkg_dir.display().to_string(),
            cache_dir.display().to_string(),
        ];
        let absent = absent_optional(g, pkg_dir, &benv);
        if !absent.is_empty() {
            let _ = log.emit_line(&format!(
                "shaders: {} of the profile's shaders are not in this build of the game (shader_optional.tsv); the library leaves them out (the [RED] \"not in the package\" line below counts them)",
                absent.len()
            ));
            benv.set("DMSH_VK_REQUIRE_ALL", "0");
        }
        if let Some(mut keys) = selected_keys(&g.dir)? {
            if !absent.is_empty() {
                keys.retain(|k| !absent.contains(k));
            }
            args.extend(keys);
        }
        let rc = polar_vk_build::run_cli(&args, &benv, log, cancel)?;
        if rc != 0 {
            return Err(PolarError::InvalidInput(format!(
                "vk_android_build.py exit code {rc}"
            )));
        }
        Ok(())
    }

    fn warn_ondevice_failures(&self, g: &Game, lib_dir: &Path, version: &str, log: &LogSink) {
        let summary = lib_dir.join("_vk_build.json");
        let Ok(text) = fs::read_to_string(&summary) else {
            return;
        };
        let Ok(rows) = serde_json::from_str::<Vec<serde_json::Value>>(&text) else {
            return;
        };
        let failed: Vec<String> = rows
            .iter()
            .filter(|r| r.get("st").and_then(|v| v.as_str()) != Some("ok"))
            .filter_map(|r| r.get("key").and_then(|v| v.as_str()).map(str::to_owned))
            .collect();
        if failed.is_empty() {
            return;
        }
        let mf = g.dir.join("vk_delta.tsv");
        let excused = fs::read_to_string(&mf)
            .ok()
            .and_then(|t| parse_manifest(&t).ok())
            .filter(|m| m.version == version)
            .map(|m| not_built_there(Some(&m), &failed))
            .unwrap_or_default();
        let bad_count = failed.iter().filter(|k| !excused.contains(*k)).count();
        if bad_count > 0 {
            let _ = log.emit_red(&format!(
                "on-device warning: {bad_count} of {} shader(s) failed and are not excused in vk_delta.tsv",
                rows.len()
            ));
        }
    }
}
