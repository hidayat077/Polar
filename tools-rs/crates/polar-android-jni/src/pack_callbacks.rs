//! Full [`PackCallbacks`] for Android in-process `libnxpack.so` routing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use polar_core::game::Game;
use polar_core::romfs::{ReadAt, RomFs};
use polar_core::{CancelToken, EnvOverlay, LogSink, PolarError, Result};
use polar_nso_rewrite::pack_android::keys::{
    hex_lower, pack_nros, part, write_lf_atomic, NRO_TOOLS,
};
use polar_nso_rewrite::pack_android::PackCallbacks;
use polar_shader_split::nro_collect;
use polar_vk_build::chain;
use sha2::{Digest, Sha256};

pub struct AndroidPackCallbacks;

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

impl PackCallbacks for AndroidPackCallbacks {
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
        let vk = polar_vk_build::abi::VkAbi::load(&abi_vk)?;
        let lib = polar_vk_build::delta::VkLibrary::open(lib_path, &vk)?;
        let ver = lib.version.clone();
        let keys = lib.index.keys().cloned().collect();
        Ok((ver, keys))
    }
}
