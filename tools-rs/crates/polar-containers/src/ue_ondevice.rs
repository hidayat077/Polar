//! On-device / Linux Unreal Engine shader archive decoder (port of `dm/gfx/tools/ue_ondevice.py`).

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use polar_core::env::EnvOverlay;
use polar_core::log::LogSink;
use polar_core::romfs::RomFs;
use polar_core::{PolarError, Result};

use crate::oodle_bridge::OodleBridge;
use crate::uepak;

/// Deterministic stamp of all `.pak` and `.utoc` files under `romfs` with their byte sizes.
pub fn stamp(romfs: &RomFs) -> Result<String> {
    let mut rows = Vec::new();
    for wf in romfs.walk_files()? {
        if wf.rel_path.ends_with(".pak") || wf.rel_path.ends_with(".utoc") {
            rows.push(format!("{}\t{}\n", wf.rel_path, wf.size));
        }
    }
    rows.sort();
    Ok(rows.concat())
}

fn rmtree(p: &Path) {
    if p.is_dir() {
        let _ = fs::remove_dir_all(p);
    }
}

/// Decode all Unreal Engine shader code archives under `romfs` into `out_dir`,
/// reusing an existing directory if its `stamp` matches.
pub fn decode(
    romfs: &RomFs,
    main_nso: &str,
    out_dir: &Path,
    bridge: &OodleBridge,
    env: &EnvOverlay,
    log: &LogSink,
) -> Result<PathBuf> {
    let st = stamp(romfs)?;
    let sf = out_dir.join("stamp");
    if sf.is_file() && fs::read_to_string(&sf).ok().as_deref() == Some(st.as_str()) {
        log.emit_line(&format!(
            "ue: reusing the decoded shader archives in {}",
            out_dir.display()
        ))?;
        return Ok(out_dir.to_path_buf());
    }

    let t0 = Instant::now();
    let work = PathBuf::from(format!("{}.job", out_dir.display()));
    let part = PathBuf::from(format!("{}.partial", out_dir.display()));
    rmtree(&work);
    rmtree(&part);

    let has_dec = bridge.has_ooz() || bridge.has_android_socket();
    let needs_iostore_dec = !uepak::io_shader_tocs(romfs)?.is_empty();
    if needs_iostore_dec && !has_dec {
        return Err(PolarError::InvalidInput(
            "IoStore shader libraries need the game's decoder (decode)".to_owned(),
        ));
    }
    let t_job = Instant::now();
    let (listing, n) = if has_dec {
        let mut dec = |c: &[u8], raw: usize| bridge.decode(c, raw);
        uepak::job(romfs, main_nso, &work, env, Some(&mut dec))?
    } else {
        uepak::job::<fn(&[u8], usize) -> Result<Vec<u8>>>(romfs, main_nso, &work, env, None)?
    };
    let dt_job = t_job.elapsed().as_secs_f64();

    if listing.is_empty() {
        return Err(PolarError::InvalidInput(
            "the RomFS has Unreal paks, but none holds a shader code archive".to_owned(),
        ));
    }

    let desc: Vec<String> = listing
        .iter()
        .map(|x| {
            if x.compression.is_empty() {
                format!("{} {} shaders", x.name, x.shaders)
            } else {
                format!("{} {} shaders ({})", x.name, x.shaders, x.compression)
            }
        })
        .collect();
    let tail = if n > 0 {
        format!("; decoding {n} with the decoder")
    } else {
        String::new()
    };
    log.emit_line(&format!(
        "ue: {}{tail} (job {dt_job:.1} s)",
        desc.join("; ")
    ))?;

    let mut dt_dec = 0.0f64;
    if n > 0 {
        let t_dec = Instant::now();
        let job_file = work.join("oodle.job");
        let batch_ok = if !bridge.has_ooz() && bridge.has_android_socket() {
            bridge.decode_file_job(&job_file.display().to_string())?
        } else {
            false
        };
        if batch_ok {
            dt_dec = t_dec.elapsed().as_secs_f64();
            log.emit_line(&format!(
                "ue: decoded all {n} shaders via batched file job in {dt_dec:.1} s"
            ))?;
        } else {
            let out_partial = work.join("oodle.job.out.partial");
            let mut rf = BufReader::new(
                File::open(&job_file).map_err(|e| PolarError::io("opening oodle.job", e))?,
            );
            let mut wf = BufWriter::new(
                File::create(&out_partial)
                    .map_err(|e| PolarError::io("creating oodle.job.out.partial", e))?,
            );
            let mut hdr = [0u8; 8];
            rf.read_exact(&mut hdr)
                .map_err(|e| PolarError::io("reading oodle.job header", e))?;
            let magic = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
            let count = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
            if magic != uepak::JOB_MAGIC || count != n {
                return Err(PolarError::InvalidInput(
                    "the Oodle job file does not match its listing".to_owned(),
                ));
            }
            wf.write_all(&uepak::OUT_MAGIC.to_le_bytes())
                .map_err(|e| PolarError::io("writing oodle.job.out magic", e))?;
            wf.write_all(&(n as u32).to_le_bytes())
                .map_err(|e| PolarError::io("writing oodle.job.out count", e))?;

            let mut comp_buf = Vec::new();
            for k in 0..n {
                let mut rh = [0u8; 8];
                rf.read_exact(&mut rh)
                    .map_err(|e| PolarError::io("reading oodle.job record header", e))?;
                let size = u32::from_le_bytes([rh[0], rh[1], rh[2], rh[3]]) as usize;
                let raw = u32::from_le_bytes([rh[4], rh[5], rh[6], rh[7]]) as usize;
                comp_buf.resize(size, 0);
                rf.read_exact(&mut comp_buf)
                    .map_err(|e| PolarError::io("reading oodle.job record payload", e))?;
                let d = bridge.decode(&comp_buf, raw)?;
                wf.write_all(&(d.len() as u32).to_le_bytes())
                    .map_err(|e| PolarError::io("writing oodle.job.out len", e))?;
                wf.write_all(&d)
                    .map_err(|e| PolarError::io("writing oodle.job.out data", e))?;
                if k % 2000 == 0 {
                    log.emit_line(&format!("ue: decoded {k} of {n}"))?;
                }
            }
            wf.flush()
                .map_err(|e| PolarError::io("flushing oodle.job.out.partial", e))?;
            fs::rename(&out_partial, work.join("oodle.job.out"))
                .map_err(|e| PolarError::io("renaming oodle.job.out", e))?;
            dt_dec = t_dec.elapsed().as_secs_f64();
        }
    }

    let t_fin = Instant::now();
    uepak::finish(&work, &part)?;
    let dt_fin = t_fin.elapsed().as_secs_f64();
    fs::write(part.join("stamp"), st).map_err(|e| PolarError::io("writing ue_shaders stamp", e))?;
    rmtree(out_dir);
    fs::rename(&part, out_dir)
        .map_err(|e| PolarError::io(format!("renaming {}", out_dir.display()), e))?;
    rmtree(&work);
    log.emit_line(&format!(
        "ue: {} archives decoded into {} in {:.1} s (job {dt_job:.1} s, decode {dt_dec:.1} s, finish {dt_fin:.1} s)",
        listing.len(),
        out_dir.display(),
        t0.elapsed().as_secs_f64()
    ))?;
    Ok(out_dir.to_path_buf())
}
