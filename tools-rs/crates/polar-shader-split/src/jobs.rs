//! Archive job planners and worker dispatch for all 19 indexed/chunked container formats
//! plus loose RomFS files (port of `shader_split.py::scan_jobs` and `scan_file_in`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use memchr::memmem;
use polar_containers::cpk::{self, CpkEntry};
use polar_containers::cra::{self, CraEntry, CraIndex};
use polar_containers::forge::{self, ForgeEntry};
use polar_containers::frostbite;
use polar_containers::kit;
use polar_containers::lspk::{self, LspkEntry};
use polar_containers::smash_arc::{self, SmashArcEntry};
use polar_containers::ttdat::{self, TtDatEntry};
use polar_containers::uepak::{self, KeyStore, Pak, Toc};
use polar_core::romfs::{ReadAt, RomFs};
use polar_core::{PolarError, Result};

use crate::formats::archives::{
    arh_entries, arh_shaders, bdt_shaders, bhd5_entries, bshd_shaders, monolith_shaders,
    pdat_shaders, pk_shaders, pkh_entries, ttdat_programs, ue_inline_shaders, zip_entries,
    zip_shaders, PkhEntry, ZipEntry, PDAT, VZIP_MAGIC, ZIP_MAGIC,
};
use crate::formats::engines::{
    fb_field, fb_refs, fb_root, fb_vec, hgpak_shaders, kpka_entries, kpka_shaders, linkdata_index,
    linkdata_shaders, pkz_entries, pkz_shaders, trinity_shaders, HGPAK, ONEPACK,
};
use crate::formats::glslc::{glslc_shaders, gpu_codeonly_shaders, phyre_shaders};
use crate::formats::ScanContext;
use crate::key::{
    check, glslc_stage, le_u32, le_u64, var_pairs, PairKind, Shaders, GLSLC_MAGIC, GPUCODEONLY,
};
use crate::resume::{CachedExtra, CachedResult};
use crate::scanner::{scan_blob, scan_single_file_labeled, FileScanExtra};

const CRA_MAGIC: &[u8; 4] = b"CRA.";
const CPK_MAGIC: &[u8; 4] = b"CPK ";

/// Unique file identity across multiple RomFS roots (base, updates, DLC).
pub type FileKey = (usize, String);

/// One file discovered while walking a RomFS root (version 0, later version, or DLC).
#[derive(Clone)]
pub struct RomFileEntry {
    pub root_idx: usize,
    pub romfs: Arc<RomFs>,
    /// Path relative to `romfs` (used with `romfs.open_file`).
    pub rel_in_romfs: String,
    /// Output relative path including any version (`v327680/...`) or DLC (`aoc/...`) prefix.
    pub rel: String,
    pub size: u64,
    /// Full path / virtual path string for diagnostics and digest stat lookup.
    pub full_path: String,
}

impl RomFileEntry {
    pub fn key(&self) -> FileKey {
        (self.root_idx, self.rel_in_romfs.clone())
    }
}

/// One schedulable unit of work produced by `plan_scan_jobs`.
#[derive(Clone)]
pub enum ScanJob {
    Linkdata {
        file: RomFileEntry,
        lo: usize,
        hi: usize,
    },
    Kpka {
        file: RomFileEntry,
        entries: Vec<crate::formats::engines::KpkaEntry>,
    },
    Hgpak {
        file: RomFileEntry,
    },
    Trpfs {
        file: RomFileEntry,
        packs: Vec<(usize, String)>,
    },
    UeLegacy {
        file: RomFileEntry,
        names: Vec<String>,
        key: Option<[u8; 32]>,
    },
    UeIo {
        file: RomFileEntry,
        chunks: Vec<usize>,
        key: Option<[u8; 32]>,
    },
    Bdt {
        file: RomFileEntry,
        entries: Vec<(u32, u64, usize)>,
    },
    Pkh {
        file: RomFileEntry,
        entries: Vec<PkhEntry>,
    },
    SmashArc {
        file: RomFileEntry,
        entries: Vec<SmashArcEntry>,
    },
    Pkz {
        file: RomFileEntry,
        entries: Vec<crate::formats::engines::PkzEntry>,
    },
    Cpk {
        file: RomFileEntry,
        entries: Vec<CpkEntry>,
    },
    Cra {
        file: RomFileEntry,
        entries: Vec<CraEntry>,
    },
    Zip {
        file: RomFileEntry,
        entries: Vec<ZipEntry>,
    },
    Arh {
        file: RomFileEntry,
        entries: Vec<(String, u64, usize)>,
    },
    Frostbite {
        file: RomFileEntry,
        entries: Vec<(u64, u64, u64, String)>,
    },
    Pdat {
        file: RomFileEntry,
        start: u64,
        end: u64,
    },
    Ttdat {
        file: RomFileEntry,
        entries: std::result::Result<Vec<TtDatEntry>, String>,
    },
    Forge {
        file: RomFileEntry,
        entries: std::result::Result<Vec<ForgeEntry>, String>,
    },
    Lspk {
        file: RomFileEntry,
        entries: std::result::Result<Vec<LspkEntry>, String>,
    },
    Kit {
        file: RomFileEntry,
        entries: Vec<(u64, usize, usize)>,
    },
    Loose(RomFileEntry),
}

impl ScanJob {
    pub fn rel(&self) -> &str {
        match self {
            Self::Linkdata { file, .. }
            | Self::Kpka { file, .. }
            | Self::Hgpak { file }
            | Self::Trpfs { file, .. }
            | Self::UeLegacy { file, .. }
            | Self::UeIo { file, .. }
            | Self::Bdt { file, .. }
            | Self::Pkh { file, .. }
            | Self::SmashArc { file, .. }
            | Self::Pkz { file, .. }
            | Self::Cpk { file, .. }
            | Self::Cra { file, .. }
            | Self::Zip { file, .. }
            | Self::Arh { file, .. }
            | Self::Frostbite { file, .. }
            | Self::Pdat { file, .. }
            | Self::Ttdat { file, .. }
            | Self::Forge { file, .. }
            | Self::Lspk { file, .. }
            | Self::Kit { file, .. }
            | Self::Loose(file) => &file.rel,
        }
    }

    pub fn file(&self) -> &RomFileEntry {
        match self {
            Self::Linkdata { file, .. }
            | Self::Kpka { file, .. }
            | Self::Hgpak { file }
            | Self::Trpfs { file, .. }
            | Self::UeLegacy { file, .. }
            | Self::UeIo { file, .. }
            | Self::Bdt { file, .. }
            | Self::Pkh { file, .. }
            | Self::SmashArc { file, .. }
            | Self::Pkz { file, .. }
            | Self::Cpk { file, .. }
            | Self::Cra { file, .. }
            | Self::Zip { file, .. }
            | Self::Arh { file, .. }
            | Self::Frostbite { file, .. }
            | Self::Pdat { file, .. }
            | Self::Ttdat { file, .. }
            | Self::Forge { file, .. }
            | Self::Lspk { file, .. }
            | Self::Kit { file, .. }
            | Self::Loose(file) => file,
        }
    }

    /// Approximate working-set byte cost for the bounded memory-budget semaphore.
    pub fn estimated_bytes(&self) -> usize {
        let cap = 64usize << 20;
        let raw = match self {
            Self::Loose(f) => f.size.min(cap as u64) as usize,
            Self::Pdat { start, end, .. } => end.saturating_sub(*start).min(cap as u64) as usize,
            Self::Linkdata { .. }
            | Self::Kpka { .. }
            | Self::Hgpak { .. }
            | Self::Trpfs { .. }
            | Self::UeLegacy { .. }
            | Self::UeIo { .. }
            | Self::Bdt { .. }
            | Self::Pkh { .. }
            | Self::SmashArc { .. }
            | Self::Pkz { .. }
            | Self::Cpk { .. }
            | Self::Cra { .. }
            | Self::Zip { .. }
            | Self::Arh { .. }
            | Self::Frostbite { .. }
            | Self::Ttdat { .. }
            | Self::Forge { .. }
            | Self::Lspk { .. }
            | Self::Kit { .. } => 16 << 20,
        };
        raw.max(64 * 1024)
    }

    /// Stable string descriptor used in `scan_digest`.
    pub fn digest_descriptor(&self) -> (String, String, u64) {
        let f = self.file();
        let desc = match self {
            Self::Linkdata { lo, hi, .. } => format!("linkdata:{}:{lo}:{hi}", f.rel),
            Self::Kpka { entries, .. } => format!("kpka:{}:{}", f.rel, entries.len()),
            Self::Hgpak { .. } => format!("hgpak:{}", f.rel),
            Self::Trpfs { packs, .. } => format!("trpfs:{}:{}", f.rel, packs.len()),
            Self::UeLegacy { names, .. } => format!("ue_legacy:{}:{}", f.rel, names.len()),
            Self::UeIo { chunks, .. } => format!("ue_io:{}:{}", f.rel, chunks.len()),
            Self::Bdt { entries, .. } => format!("bdt:{}:{}", f.rel, entries.len()),
            Self::Pkh { entries, .. } => format!("pkh:{}:{}", f.rel, entries.len()),
            Self::SmashArc { entries, .. } => format!("smash_arc:{}:{}", f.rel, entries.len()),
            Self::Pkz { entries, .. } => format!("pkz:{}:{}", f.rel, entries.len()),
            Self::Cpk { entries, .. } => format!("cpk:{}:{}", f.rel, entries.len()),
            Self::Cra { entries, .. } => format!("cra:{}:{}", f.rel, entries.len()),
            Self::Zip { entries, .. } => format!("zip:{}:{}", f.rel, entries.len()),
            Self::Arh { entries, .. } => format!("arh:{}:{}", f.rel, entries.len()),
            Self::Frostbite { entries, .. } => format!("frostbite:{}:{}", f.rel, entries.len()),
            Self::Pdat { start, end, .. } => format!("pdat:{}:{start}:{end}", f.rel),
            Self::Ttdat { .. } => format!("ttdat:{}", f.rel),
            Self::Forge { .. } => format!("forge:{}", f.rel),
            Self::Lspk { .. } => format!("lspk:{}", f.rel),
            Self::Kit { entries, .. } => format!("kit:{}:{}", f.rel, entries.len()),
            Self::Loose(_) => format!("loose:{}", f.rel),
        };
        (f.full_path.clone(), desc, f.size)
    }
}

/// Read the first 4 bytes of every file in `files` once (shared across `cra_jobs`, `zip_jobs`, `pdat_jobs`),
/// emitting `progress: i/N` on large scans (`>= 1000` files) at most twice per second.
fn read_heads(files: &[&RomFileEntry], ctx: &ScanContext) -> Result<HashMap<FileKey, Vec<u8>>> {
    let mut heads = HashMap::with_capacity(files.len());
    let mut shown = Instant::now();
    for (i, f) in files.iter().enumerate() {
        ctx.cancel.check()?;
        if files.len() >= 1000 && shown.elapsed() >= Duration::from_millis(500) {
            let _ = ctx.log.emit_line(&format!("progress: {i}/{}", files.len()));
            shown = Instant::now();
        }
        let k = f.key();
        if let std::collections::hash_map::Entry::Vacant(e) = heads.entry(k) {
            let fh = f.romfs.open_file(&f.rel_in_romfs)?;
            e.insert(fh.read_prefix_at(0, 4)?);
        }
    }
    Ok(heads)
}

/// Plan archive range jobs and remaining loose file jobs in exact `shader_split.py::scan_jobs` order.
pub fn plan_scan_jobs(
    files: &[RomFileEntry],
    want: Option<&HashSet<String>>,
    mains: &[String],
    nros: &[(String, Vec<u8>)],
    ctx: &ScanContext,
) -> Result<(Vec<ScanJob>, Vec<ScanJob>)> {
    plan_scan_jobs_with_ue_inner(files, want, None, mains, nros, ctx)
}

/// Like [`plan_scan_jobs`], additionally restricting UE inline `.pak` / `.utoc` scans to the
/// inner entries recorded in `ue_inner` for targeted splits.
pub fn plan_scan_jobs_with_ue_inner(
    files: &[RomFileEntry],
    want: Option<&HashSet<String>>,
    ue_inner: Option<&HashMap<String, HashSet<String>>>,
    mains: &[String],
    nros: &[(String, Vec<u8>)],
    ctx: &ScanContext,
) -> Result<(Vec<ScanJob>, Vec<ScanJob>)> {
    plan_scan_jobs_with_inner(files, want, ue_inner, None, mains, nros, ctx)
}

/// Like [`plan_scan_jobs`], additionally restricting UE inline `.pak` / `.utoc` and FromSoftware
/// `.bdt` scans to the inner entries recorded in `shader_map.tsv` for targeted splits.
pub fn plan_scan_jobs_with_inner(
    files: &[RomFileEntry],
    want: Option<&HashSet<String>>,
    ue_inner: Option<&HashMap<String, HashSet<String>>>,
    bdt_inner: Option<&HashMap<String, HashSet<u32>>>,
    mains: &[String],
    nros: &[(String, Vec<u8>)],
    ctx: &ScanContext,
) -> Result<(Vec<ScanJob>, Vec<ScanJob>)> {
    let mut big: Vec<ScanJob> = Vec::new();
    let mut taken: HashSet<FileKey> = HashSet::new();

    // 1. LINKDATA
    for f in files {
        if let Some(js) = linkdata_jobs(f, 64)? {
            big.extend(js);
            taken.insert(f.key());
        }
    }

    // 2. KPKA (RE Engine)
    let (js, t) = kpka_jobs(files, 64)?;
    big.extend(js);
    taken.extend(t);

    // 3. HGPAK (Hello Games)
    let (js, t) = hgpak_jobs(files);
    big.extend(js);
    taken.extend(t);

    // 4. TRPFS (Trinity / Game Freak)
    let (js, t) = trpfs_jobs(files, 64)?;
    big.extend(js);
    taken.extend(t);

    // 5. UE legacy / inline .pak + IoStore .utoc
    let (js, t) = ue_legacy_jobs(files, 64, mains, ctx, ue_inner)?;
    big.extend(js);
    taken.extend(t);

    // 6. BDT / BHD5 (FromSoftware)
    let (js, t) = bdt_jobs(files, 64, ctx, bdt_inner)?;
    big.extend(js);
    taken.extend(t);

    // 7. PK / PKH (Shift/Marvelous)
    let (js, t) = pk_jobs(files, 64)?;
    big.extend(js);
    taken.extend(t);

    // 8. data.arc (Super Smash Bros. Ultimate)
    let (js, t) = smash_arc_jobs(files, 128)?;
    big.extend(js);
    taken.extend(t);

    // 9. PKZ (PlatinumGames)
    let (js, t) = pkz_jobs(files, 64)?;
    big.extend(js);
    taken.extend(t);

    // 10. CPK (CRI)
    let (js, t) = cpk_jobs(files, 64, ctx);
    big.extend(js);
    taken.extend(t);

    // 11..13, 16: Head-probed archives (`cra`, `zip`, `pdat`, and `forge` filtered by `want`)
    let by_head: Vec<&RomFileEntry> = match want {
        None => files.iter().collect(),
        Some(w) => files.iter().filter(|f| w.contains(&f.rel)).collect(),
    };
    let heads = read_heads(&by_head, ctx)?;

    let (js, t) = cra_jobs(&by_head, 64, nros, &heads, ctx)?;
    big.extend(js);
    taken.extend(t);

    let (js, t) = zip_jobs(&by_head, 64, &heads, ctx);
    big.extend(js);
    taken.extend(t);

    // 14. ARH / ARD (Monolith)
    let (js, t) = arh_jobs(files, 64)?;
    big.extend(js);
    taken.extend(t);

    // 15. Frostbite
    let (js, t) = frostbite_jobs(files, 64)?;
    big.extend(js);
    taken.extend(t);

    // 16. PDAT (phx)
    let (js, t) = pdat_jobs(&by_head, 64, &heads);
    big.extend(js);
    taken.extend(t);

    // 17. TTDAT (TT Games)
    let (js, t) = ttdat_jobs(files, 64);
    big.extend(js);
    taken.extend(t);

    // 18. FORGE (Ubisoft Anvil)
    let (js, t) = forge_jobs(&by_head, 64);
    big.extend(js);
    taken.extend(t);

    // 19. LSPK (Larian)
    let (js, t) = lspk_jobs(files, 64);
    big.extend(js);
    taken.extend(t);

    // 20. KIT (PhyreEngine)
    let (js, t) = kit_jobs(files, 64, ctx);
    big.extend(js);
    taken.extend(t);

    let mut loose: Vec<ScanJob> = files
        .iter()
        .filter(|f| !taken.contains(&f.key()))
        .cloned()
        .map(ScanJob::Loose)
        .collect();

    if let Some(w) = want {
        big.retain(|j| w.contains(j.rel()));
        loose.retain(|j| w.contains(j.rel()));
    }

    Ok((big, loose))
}

fn linkdata_jobs(f: &RomFileEntry, parts: usize) -> Result<Option<Vec<ScanJob>>> {
    let Some(idx_rel) = linkdata_index(&f.romfs, &f.rel_in_romfs) else {
        return Ok(None);
    };
    let idx_bytes = f.romfs.read_bytes(&idx_rel)?;
    let n = idx_bytes.len() / 32;
    let step = (f.size as f64) / (parts as f64);
    let mut jobs = Vec::new();
    let mut lo = 0usize;
    for i in 1..=n {
        let off = if i < n {
            le_u64(&idx_bytes, i * 32).unwrap_or(0) as f64
        } else {
            f64::INFINITY
        };
        if i == n || off >= ((jobs.len() + 1) as f64) * step {
            jobs.push(ScanJob::Linkdata {
                file: f.clone(),
                lo,
                hi: i,
            });
            lo = i;
        }
    }
    Ok(Some(jobs))
}

fn kpka_jobs(files: &[RomFileEntry], parts: usize) -> Result<(Vec<ScanJob>, HashSet<FileKey>)> {
    let mut paks: Vec<(&RomFileEntry, Vec<crate::formats::engines::KpkaEntry>)> = Vec::new();
    for f in files {
        if !f.rel_in_romfs.ends_with(".pak") {
            continue;
        }
        let Ok(fh) = f.romfs.open_file(&f.rel_in_romfs) else {
            continue;
        };
        if let Ok(Some(ents)) = kpka_entries(&fh) {
            paks.push((f, ents));
        }
    }
    if paks.is_empty() {
        return Ok((Vec::new(), HashSet::new()));
    }
    paks.sort_by(|a, b| a.0.rel.cmp(&b.0.rel));
    let taken: HashSet<FileKey> = paks.iter().map(|(f, _)| f.key()).collect();
    let mut view: HashMap<u64, (&RomFileEntry, crate::formats::engines::KpkaEntry)> =
        HashMap::new();
    for (f, ents) in &paks {
        for &e in ents {
            view.insert(e.path_hash, (*f, e));
        }
    }
    let total: u64 = view.values().map(|(_, e)| e.stored_size as u64).sum();
    let step = (total as f64) / (parts as f64);
    let mut ordered: Vec<(&RomFileEntry, crate::formats::engines::KpkaEntry)> =
        view.into_values().collect();
    ordered.sort_by(|a, b| a.0.rel.cmp(&b.0.rel).then(a.1.offset.cmp(&b.1.offset)));

    let mut jobs = Vec::new();
    let mut cur: BTreeMap<String, (&RomFileEntry, Vec<crate::formats::engines::KpkaEntry>)> =
        BTreeMap::new();
    let mut size = 0u64;
    for (f, e) in ordered {
        cur.entry(f.rel.clone())
            .or_insert_with(|| (f, Vec::new()))
            .1
            .push(e);
        size += e.stored_size as u64;
        if (size as f64) >= step {
            for (_, (fp, es)) in std::mem::take(&mut cur) {
                jobs.push(ScanJob::Kpka {
                    file: fp.clone(),
                    entries: es,
                });
            }
            size = 0;
        }
    }
    for (_, (fp, es)) in cur {
        jobs.push(ScanJob::Kpka {
            file: fp.clone(),
            entries: es,
        });
    }
    Ok((jobs, taken))
}

fn hgpak_jobs(files: &[RomFileEntry]) -> (Vec<ScanJob>, HashSet<FileKey>) {
    let mut jobs = Vec::new();
    let mut taken = HashSet::new();
    for f in files {
        if !f.rel_in_romfs.ends_with(".pak") {
            continue;
        }
        let Ok(fh) = f.romfs.open_file(&f.rel_in_romfs) else {
            continue;
        };
        let Ok(h) = fh.read_prefix_at(0, 0x30) else {
            continue;
        };
        if h.len() < 0x30 || &h[..8] != HGPAK {
            continue;
        }
        let ver = le_u64(&h, 8).unwrap_or(0);
        let nfiles = le_u64(&h, 16).unwrap_or(0);
        let nchunks = le_u64(&h, 24).unwrap_or(0);
        let compressed = h[32] != 0;
        let dataoff = le_u64(&h, 40).unwrap_or(0);
        let min_off = 0x30u64
            .saturating_add(0x20u64.saturating_mul(nfiles))
            .saturating_add(if compressed {
                8u64.saturating_mul(nchunks)
            } else {
                0
            });
        if ver != 2 || nfiles == 0 || dataoff < min_off || dataoff > f.size {
            continue;
        }
        jobs.push(ScanJob::Hgpak { file: f.clone() });
        taken.insert(f.key());
    }
    (jobs, taken)
}

fn trpfs_jobs(files: &[RomFileEntry], parts: usize) -> Result<(Vec<ScanJob>, HashSet<FileKey>)> {
    let mut jobs = Vec::new();
    let mut taken = HashSet::new();
    for f in files {
        if !f.rel_in_romfs.ends_with(".trpfs") {
            continue;
        }
        let trpfd_rel = format!("{}d", &f.rel_in_romfs[..f.rel_in_romfs.len() - 1]);
        if !f.romfs.exists(&trpfd_rel) {
            continue;
        }
        let fh = f.romfs.open_file(&f.rel_in_romfs)?;
        if fh.read_prefix_at(0, 8)? != ONEPACK {
            continue;
        }
        let fd = f.romfs.read_bytes(&trpfd_rel)?;
        let fr = fb_root(&fd, 0)
            .ok_or_else(|| PolarError::InvalidInput(format!("{}: invalid trpfd root", f.rel)))?;
        let (h_st, h_cnt) = fb_vec(&fd, fr, 0);
        let mut hashes = Vec::with_capacity(h_cnt);
        for k in 0..h_cnt {
            hashes.push(le_u64(&fd, h_st + 8 * k).unwrap_or(0));
        }
        let name_refs = fb_refs(&fd, fr, 1);
        let mut names = Vec::with_capacity(name_refs.len());
        for s in name_refs {
            let slen = le_u32(&fd, s).unwrap_or(0) as usize;
            let bytes = fd.get(s + 4..s + 4 + slen).unwrap_or(&[]);
            names.push(String::from_utf8_lossy(bytes).into_owned());
        }
        let info_refs = fb_refs(&fd, fr, 2);
        let mut pack_of: HashMap<u64, usize> = HashMap::with_capacity(hashes.len());
        for (h, t) in hashes.into_iter().zip(info_refs) {
            let idx = fb_field(&fd, t, 0)
                .and_then(|o| le_u64(&fd, o))
                .unwrap_or(0) as usize;
            pack_of.insert(h, idx);
        }
        let pack_info_refs = fb_refs(&fd, fr, 3);
        let mut sizes: Vec<u64> = Vec::with_capacity(pack_info_refs.len());
        for t in pack_info_refs {
            let sz = fb_field(&fd, t, 0)
                .and_then(|o| le_u64(&fd, o))
                .unwrap_or(0);
            sizes.push(sz);
        }

        let d = fh.read_all()?;
        let root_off = le_u64(&d, 8).unwrap_or(0) as usize;
        let sr = fb_root(&d, root_off)
            .ok_or_else(|| PolarError::InvalidInput(format!("{}: invalid trpfs root", f.rel)))?;
        let (st, n) = fb_vec(&d, sr, 1);
        let mut packs: Vec<(usize, String, u64)> = Vec::with_capacity(n);
        for k in 0..n {
            let off = le_u64(&d, st + 8 * k).unwrap_or(0) as usize;
            let pr = fb_root(&d, off).ok_or_else(|| {
                PolarError::InvalidInput(format!("{}: invalid trpfs pack at {off:#x}", f.rel))
            })?;
            let (h0_st, h0_cnt) = fb_vec(&d, pr, 0);
            let first_h = if h0_cnt > 0 { le_u64(&d, h0_st) } else { None };
            let Some(&pi) = first_h.and_then(|h| pack_of.get(&h)) else {
                return Err(PolarError::InvalidInput(format!(
                    "{}: the pack at {off:#x} has no file the descriptor lists",
                    f.rel
                )));
            };
            let name = names.get(pi).cloned().unwrap_or_default();
            let sz = *sizes.get(pi).unwrap_or(&0);
            packs.push((off, name, sz));
        }
        packs.sort_by_key(|(off, _, _)| *off);
        let total: u64 = packs.iter().map(|(_, _, s)| *s).sum();
        let step = (total as f64) / (parts as f64);
        let mut cur: Vec<(usize, String)> = Vec::new();
        let mut size = 0u64;
        for (off, name, s) in packs {
            cur.push((off, name));
            size += s;
            if (size as f64) >= step {
                jobs.push(ScanJob::Trpfs {
                    file: f.clone(),
                    packs: std::mem::take(&mut cur),
                });
                size = 0;
            }
        }
        if !cur.is_empty() {
            jobs.push(ScanJob::Trpfs {
                file: f.clone(),
                packs: cur,
            });
        }
        taken.insert(f.key());
        taken.insert((f.root_idx, trpfd_rel));
    }
    Ok((jobs, taken))
}

fn dir_prefix(rel: &str) -> &str {
    match rel.rfind('/') {
        Some(pos) => &rel[..pos],
        None => "",
    }
}

fn ue_legacy_jobs(
    files: &[RomFileEntry],
    parts: usize,
    mains: &[String],
    ctx: &ScanContext,
    ue_inner: Option<&HashMap<String, HashSet<String>>>,
) -> Result<(Vec<ScanJob>, HashSet<FileKey>)> {
    let mut key_store = KeyStore::new(mains.to_vec(), ctx.env.clone());
    let mut paks: Vec<&RomFileEntry> = Vec::new();
    for f in files {
        if !f.rel_in_romfs.ends_with(".pak") {
            continue;
        }
        let Ok(fh) = f.romfs.open_file(&f.rel_in_romfs) else {
            continue;
        };
        let key = key_store.key_for_pak(&fh).ok().flatten();
        if uepak::inline_shaders(&f.romfs, &f.rel_in_romfs, key.as_ref())
            .ok()
            .flatten()
            == Some(true)
        {
            paks.push(f);
        }
    }
    if paks.is_empty() {
        return Ok((Vec::new(), HashSet::new()));
    }
    paks.sort_by(|a, b| {
        (a.rel.ends_with("_P.pak"), a.rel.as_str())
            .cmp(&(b.rel.ends_with("_P.pak"), b.rel.as_str()))
    });

    let mut view: HashMap<(usize, String, String), (&RomFileEntry, String, u64)> = HashMap::new();
    let mut pak_keys: HashMap<FileKey, [u8; 32]> = HashMap::new();
    let mut taken: HashSet<FileKey> = HashSet::new();
    let mut folders: HashSet<(usize, String)> = HashSet::new();

    for f in &paks {
        taken.insert(f.key());
        folders.insert((f.root_idx, dir_prefix(&f.rel_in_romfs).to_owned()));
        let res = (|| -> Result<()> {
            let fh = f.romfs.open_file(&f.rel_in_romfs)?;
            let k = key_store.key_for_pak(&fh)?;
            if let Some(kv) = k {
                pak_keys.insert(f.key(), kv);
            }
            let pk = Pak::open(fh, k)?;
            let dir = dir_prefix(&f.rel_in_romfs).to_owned();
            for name in pk.file_names() {
                let ent = pk.entry(&name)?;
                let norm = uepak::posix_normpath(&format!("{}{name}", pk.mount));
                view.insert((f.root_idx, dir.clone(), norm), (*f, name, ent.raw as u64));
            }
            Ok(())
        })();
        if let Err(e) = res {
            let _ = ctx.log.emit_red(&format!(
                "/{}: the pak cannot be read ({e}); its shaders are left out",
                f.rel
            ));
        }
    }

    let mut utocs: Vec<&RomFileEntry> = files
        .iter()
        .filter(|f| {
            f.rel_in_romfs.ends_with(".utoc")
                && folders.contains(&(f.root_idx, dir_prefix(&f.rel_in_romfs).to_owned()))
        })
        .collect();
    utocs.sort_by_key(|a| uepak::mount_order(&a.rel));

    type IoChunkKey = (usize, String, [u8; 12]);
    type IoChunkVal<'a> = (&'a RomFileEntry, usize, u64);
    let mut chunks: HashMap<IoChunkKey, IoChunkVal<'_>> = HashMap::new();
    for f in utocs {
        let toc = match Toc::open(&f.romfs, &f.rel_in_romfs, None) {
            Ok(t) => t,
            Err(e) => {
                let _ = ctx.log.emit_red(&format!(
                    "/{}: the container cannot be read ({e}); its shaders are left out",
                    f.rel
                ));
                continue;
            }
        };
        let bundles = toc.export_bundles();
        if bundles.is_empty() {
            continue;
        }
        if toc.encrypted {
            let beside_rel = format!(
                "{}.pak",
                &f.rel_in_romfs[..f.rel_in_romfs.len() - ".utoc".len()]
            );
            let beside_key = if f.romfs.exists(&beside_rel) {
                f.romfs
                    .open_file(&beside_rel)
                    .ok()
                    .and_then(|fh| key_store.key_for_pak(&fh).ok().flatten())
            } else {
                None
            };
            let found_key = beside_key.or_else(|| key_store.found.first().copied());
            let Some(kv) = found_key else {
                let _ = ctx.log.emit_red(&format!(
                    "/{}: the container is encrypted and no key of the game opens the pak beside it; its shaders are left out",
                    f.rel
                ));
                continue;
            };
            pak_keys.insert(f.key(), kv);
        }
        taken.insert(f.key());
        for ucas in toc.ucas_rel_paths() {
            taken.insert((f.root_idx, ucas));
        }
        let dir = dir_prefix(&f.rel_in_romfs).to_owned();
        for i in bundles {
            if let (Some(&cid), Some(&(_, raw_sz))) = (toc.ids.get(i), toc.ranges.get(i)) {
                chunks.insert((f.root_idx, dir.clone(), cid), (f, i, raw_sz));
            }
        }
    }

    let mut jobs = Vec::new();
    // Legacy pak jobs (apply targeted inner-entry filter after patch-pak overrides)
    {
        let mut items: Vec<(&RomFileEntry, String, u64)> = if let Some(inner_map) = ue_inner {
            let mut by_rel: BTreeMap<String, Vec<(String, &RomFileEntry, String, u64)>> =
                BTreeMap::new();
            for ((_, _, norm), (f, name, raw)) in view {
                by_rel
                    .entry(f.rel.clone())
                    .or_default()
                    .push((norm, f, name, raw));
            }
            let mut filtered = Vec::new();
            for (rel, entries) in by_rel {
                if let Some(wanted) = inner_map.get(&rel) {
                    let matched: Vec<(&RomFileEntry, String, u64)> = entries
                        .iter()
                        .filter(|(norm, _, _, _)| {
                            wanted.contains(&uepak::strip_leading_dotdot(norm))
                        })
                        .map(|(_, f, name, raw)| (*f, name.clone(), *raw))
                        .collect();
                    if !matched.is_empty() {
                        let _ = ctx.log.emit_line(&format!(
                            "targeted split: /{rel}: scanning {} of {} pak entries",
                            matched.len(),
                            entries.len()
                        ));
                        filtered.extend(matched);
                        continue;
                    }
                }
                filtered.extend(entries.into_iter().map(|(_, f, name, raw)| (f, name, raw)));
            }
            filtered
        } else {
            view.into_values().collect()
        };
        items.sort_by(|a, b| a.0.rel.cmp(&b.0.rel).then(a.1.cmp(&b.1)));
        let total: u64 = items.iter().map(|x| x.2).sum();
        let step = (total as f64) / (parts as f64);
        let mut cur: BTreeMap<String, (&RomFileEntry, Vec<String>)> = BTreeMap::new();
        let mut size = 0u64;
        for (f, name, raw) in items {
            cur.entry(f.rel.clone())
                .or_insert_with(|| (f, Vec::new()))
                .1
                .push(name);
            size += raw;
            if (size as f64) >= step {
                for (_, (fp, ns)) in std::mem::take(&mut cur) {
                    jobs.push(ScanJob::UeLegacy {
                        key: pak_keys.get(&fp.key()).copied(),
                        file: fp.clone(),
                        names: ns,
                    });
                }
                size = 0;
            }
        }
        for (_, (fp, ns)) in cur {
            jobs.push(ScanJob::UeLegacy {
                key: pak_keys.get(&fp.key()).copied(),
                file: fp.clone(),
                names: ns,
            });
        }
    }
    // IoStore chunk jobs (apply targeted inner-entry filter after patch-container overrides)
    {
        let mut items: Vec<(&RomFileEntry, usize, u64)> = if let Some(inner_map) = ue_inner {
            type IoFilterEntry<'a> = ([u8; 12], &'a RomFileEntry, usize, u64);
            let mut by_rel: BTreeMap<String, Vec<IoFilterEntry<'_>>> = BTreeMap::new();
            for ((_, _, cid), (f, idx, raw)) in chunks {
                by_rel
                    .entry(f.rel.clone())
                    .or_default()
                    .push((cid, f, idx, raw));
            }
            let mut filtered = Vec::new();
            for (rel, entries) in by_rel {
                if let Some(wanted) = inner_map.get(&rel) {
                    if let Some((_, first_f, _, _)) = entries.first() {
                        let key = pak_keys.get(&first_f.key()).copied();
                        let names_map = Toc::open(&first_f.romfs, &first_f.rel_in_romfs, key)
                            .ok()
                            .and_then(|t| t.names().ok())
                            .unwrap_or_default();
                        let matched: Vec<(&RomFileEntry, usize, u64)> = entries
                            .iter()
                            .filter(|(cid, _, idx, _)| {
                                if let Some(nm) = names_map.get(idx) {
                                    if wanted.contains(nm.as_str()) {
                                        return true;
                                    }
                                }
                                let mut hex = String::with_capacity(24);
                                for b in cid {
                                    use std::fmt::Write as _;
                                    let _ = write!(hex, "{b:02x}");
                                }
                                wanted.contains(&hex)
                            })
                            .map(|(_, f, idx, raw)| (*f, *idx, *raw))
                            .collect();
                        if !matched.is_empty() {
                            let _ = ctx.log.emit_line(&format!(
                                "targeted split: /{rel}: scanning {} of {} container chunks",
                                matched.len(),
                                entries.len()
                            ));
                            filtered.extend(matched);
                            continue;
                        }
                    }
                }
                filtered.extend(entries.into_iter().map(|(_, f, idx, raw)| (f, idx, raw)));
            }
            filtered
        } else {
            chunks.into_values().collect()
        };
        items.sort_by(|a, b| a.0.rel.cmp(&b.0.rel).then(a.1.cmp(&b.1)));
        let total: u64 = items.iter().map(|x| x.2).sum();
        let step = (total as f64) / (parts as f64);
        let mut cur: BTreeMap<String, (&RomFileEntry, Vec<usize>)> = BTreeMap::new();
        let mut size = 0u64;
        for (f, idx, raw) in items {
            cur.entry(f.rel.clone())
                .or_insert_with(|| (f, Vec::new()))
                .1
                .push(idx);
            size += raw;
            if (size as f64) >= step {
                for (_, (fp, cs)) in std::mem::take(&mut cur) {
                    jobs.push(ScanJob::UeIo {
                        key: pak_keys.get(&fp.key()).copied(),
                        file: fp.clone(),
                        chunks: cs,
                    });
                }
                size = 0;
            }
        }
        for (_, (fp, cs)) in cur {
            jobs.push(ScanJob::UeIo {
                key: pak_keys.get(&fp.key()).copied(),
                file: fp.clone(),
                chunks: cs,
            });
        }
    }

    Ok((jobs, taken))
}

fn bdt_jobs(
    files: &[RomFileEntry],
    parts: usize,
    ctx: &ScanContext,
    bdt_inner: Option<&HashMap<String, HashSet<u32>>>,
) -> Result<(Vec<ScanJob>, HashSet<FileKey>)> {
    let mut jobs = Vec::new();
    let mut taken = HashSet::new();
    for f in files {
        let Some(mut ents) = bhd5_entries(&f.romfs, &f.rel_in_romfs)? else {
            continue;
        };
        taken.insert(f.key());
        if let Some(wanted) = bdt_inner.and_then(|m| m.get(&f.rel)) {
            let all_len = ents.len();
            let matched: Vec<_> = ents
                .iter()
                .copied()
                .filter(|e| wanted.contains(&e.0))
                .collect();
            if !matched.is_empty() {
                let _ = ctx.log.emit_line(&format!(
                    "targeted split: /{}: scanning {} of {} bdt entries",
                    f.rel,
                    matched.len(),
                    all_len
                ));
                ents = matched;
            }
        }
        ents.sort_by_key(|e| e.1);
        let total: usize = ents.iter().map(|e| e.2).sum();
        let step = ((total as f64) / (parts as f64)).max(1.0);
        let mut cur = Vec::new();
        let mut size = 0usize;
        for e in ents {
            cur.push(e);
            size += e.2;
            if (size as f64) >= step {
                jobs.push(ScanJob::Bdt {
                    file: f.clone(),
                    entries: std::mem::take(&mut cur),
                });
                size = 0;
            }
        }
        if !cur.is_empty() {
            jobs.push(ScanJob::Bdt {
                file: f.clone(),
                entries: cur,
            });
        }
    }
    Ok((jobs, taken))
}

fn pk_jobs(files: &[RomFileEntry], parts: usize) -> Result<(Vec<ScanJob>, HashSet<FileKey>)> {
    let mut jobs = Vec::new();
    let mut taken = HashSet::new();
    for f in files {
        let Some(mut ents) = pkh_entries(&f.romfs, &f.rel_in_romfs)? else {
            continue;
        };
        taken.insert(f.key());
        ents.sort_by_key(|e| e.1);
        let total: usize = ents.iter().map(|e| if e.3 != 0 { e.3 } else { e.2 }).sum();
        let step = ((total as f64) / (parts as f64)).max(1.0);
        let mut cur = Vec::new();
        let mut size = 0usize;
        for e in ents {
            size += if e.3 != 0 { e.3 } else { e.2 };
            cur.push(e);
            if (size as f64) >= step {
                jobs.push(ScanJob::Pkh {
                    file: f.clone(),
                    entries: std::mem::take(&mut cur),
                });
                size = 0;
            }
        }
        if !cur.is_empty() {
            jobs.push(ScanJob::Pkh {
                file: f.clone(),
                entries: cur,
            });
        }
    }
    Ok((jobs, taken))
}

fn smash_arc_jobs(
    files: &[RomFileEntry],
    parts: usize,
) -> Result<(Vec<ScanJob>, HashSet<FileKey>)> {
    let mut jobs = Vec::new();
    let mut taken = HashSet::new();
    for f in files {
        if !f.rel_in_romfs.ends_with(".arc") {
            continue;
        }
        let fh = f.romfs.open_file(&f.rel_in_romfs)?;
        if fh.read_prefix_at(0, 8)? != smash_arc::MAGIC {
            continue;
        }
        let Some(ents) = smash_arc::files(&fh, true)? else {
            continue;
        };
        taken.insert(f.key());
        let total: usize = ents.iter().map(|e| e.stored_size).sum();
        let step = (total as f64) / (parts as f64);
        let mut cur = Vec::new();
        let mut size = 0usize;
        for e in ents {
            size += e.stored_size;
            cur.push(e);
            if (size as f64) >= step {
                jobs.push(ScanJob::SmashArc {
                    file: f.clone(),
                    entries: std::mem::take(&mut cur),
                });
                size = 0;
            }
        }
        if !cur.is_empty() {
            jobs.push(ScanJob::SmashArc {
                file: f.clone(),
                entries: cur,
            });
        }
    }
    Ok((jobs, taken))
}

fn pkz_jobs(files: &[RomFileEntry], parts: usize) -> Result<(Vec<ScanJob>, HashSet<FileKey>)> {
    let mut pk = Vec::new();
    for f in files {
        if !f.rel_in_romfs.ends_with(".pkz") {
            continue;
        }
        let fh = f.romfs.open_file(&f.rel_in_romfs)?;
        if let Some(ents) = pkz_entries(&fh)? {
            pk.push((f, ents));
        }
    }
    let taken: HashSet<FileKey> = pk.iter().map(|(f, _)| f.key()).collect();
    let total: u64 = pk
        .iter()
        .flat_map(|(_, es)| es.iter())
        .map(|e| e.stored_size as u64)
        .sum();
    let step = (total as f64) / (parts as f64);
    let mut jobs = Vec::new();
    for (f, es) in pk {
        let mut cur = Vec::new();
        let mut size = 0u64;
        for e in es {
            size += e.stored_size as u64;
            cur.push(e);
            if (size as f64) >= step {
                jobs.push(ScanJob::Pkz {
                    file: f.clone(),
                    entries: std::mem::take(&mut cur),
                });
                size = 0;
            }
        }
        if !cur.is_empty() {
            jobs.push(ScanJob::Pkz {
                file: f.clone(),
                entries: cur,
            });
        }
    }
    Ok((jobs, taken))
}

fn cpk_jobs(
    files: &[RomFileEntry],
    parts: usize,
    ctx: &ScanContext,
) -> (Vec<ScanJob>, HashSet<FileKey>) {
    let mut with_head = Vec::new();
    for f in files {
        if !f.rel_in_romfs.to_ascii_lowercase().ends_with(".cpk") {
            continue;
        }
        let Ok(fh) = f.romfs.open_file(&f.rel_in_romfs) else {
            continue;
        };
        if fh.read_prefix_at(0, 4).ok().as_deref() != Some(CPK_MAGIC.as_slice()) {
            continue;
        }
        match cpk::files(&fh) {
            Ok(ents) => with_head.push((f, ents)),
            Err(e) => {
                let _ = ctx.log.emit_red(&format!(
                    "/{}: the CPK cannot be read ({e}); scanned as one file",
                    f.rel
                ));
            }
        }
    }
    let taken: HashSet<FileKey> = with_head.iter().map(|(f, _)| f.key()).collect();
    let total: usize = with_head
        .iter()
        .flat_map(|(_, es)| es.iter())
        .map(|e| e.extract_size)
        .sum();
    let step = (total as f64) / (parts as f64);
    let mut jobs = Vec::new();
    for (f, es) in with_head {
        let mut cur = Vec::new();
        let mut size = 0usize;
        for e in es {
            size += e.extract_size;
            cur.push(e);
            if (size as f64) >= step {
                jobs.push(ScanJob::Cpk {
                    file: f.clone(),
                    entries: std::mem::take(&mut cur),
                });
                size = 0;
            }
        }
        if !cur.is_empty() {
            jobs.push(ScanJob::Cpk {
                file: f.clone(),
                entries: cur,
            });
        }
    }
    (jobs, taken)
}

fn cra_jobs(
    files: &[&RomFileEntry],
    parts: usize,
    nros: &[(String, Vec<u8>)],
    heads: &HashMap<FileKey, Vec<u8>>,
    ctx: &ScanContext,
) -> Result<(Vec<ScanJob>, HashSet<FileKey>)> {
    let mut jobs = Vec::new();
    let mut arcs = HashSet::new();
    for f in files {
        if heads.get(&f.key()).map(Vec::as_slice) != Some(CRA_MAGIC.as_slice()) {
            continue;
        }
        let mut idx: Option<CraIndex<'_>> = None;
        for (_, body) in nros {
            if let Ok(found) = CraIndex::open_modern(body) {
                idx = Some(found);
                break;
            }
        }
        let Some(index) = idx else {
            return Err(PolarError::InvalidInput(format!(
                "/{}: a CRA archive, and none of the game's {} NROs (DM_NRO_DIR {:?}, else those a boot stub packs into main) holds its file table",
                f.rel,
                nros.len(),
                ctx.env.get("DM_NRO_DIR")
            )));
        };
        let es = index.files()?;
        let total: usize = es.iter().map(|e| e.size).sum();
        let step = (total as f64) / (parts as f64);
        let mut cur = Vec::new();
        let mut size = 0usize;
        for e in es {
            size += e.size;
            cur.push(e);
            if (size as f64) >= step {
                jobs.push(ScanJob::Cra {
                    file: (*f).clone(),
                    entries: std::mem::take(&mut cur),
                });
                size = 0;
            }
        }
        if !cur.is_empty() {
            jobs.push(ScanJob::Cra {
                file: (*f).clone(),
                entries: cur,
            });
        }
        arcs.insert(f.key());
    }
    Ok((jobs, arcs))
}

fn zip_jobs(
    files: &[&RomFileEntry],
    parts: usize,
    heads: &HashMap<FileKey, Vec<u8>>,
    ctx: &ScanContext,
) -> (Vec<ScanJob>, HashSet<FileKey>) {
    let mut zs = Vec::new();
    for f in files {
        let h = heads.get(&f.key()).map(Vec::as_slice);
        if h != Some(ZIP_MAGIC.as_slice()) && h != Some(VZIP_MAGIC.as_slice()) {
            continue;
        }
        let Ok(fh) = f.romfs.open_file(&f.rel_in_romfs) else {
            continue;
        };
        match zip_entries(&fh) {
            Ok(ents) => {
                let non_dirs: Vec<ZipEntry> = ents
                    .into_iter()
                    .filter(|e| !e.name.ends_with('/'))
                    .collect();
                zs.push((*f, non_dirs));
            }
            Err(e) => {
                let _ = ctx.log.emit_red(&format!(
                    "/{}: the zip cannot be read ({e}); scanned as one file",
                    f.rel
                ));
            }
        }
    }
    let taken: HashSet<FileKey> = zs.iter().map(|(f, _)| f.key()).collect();
    let total: u64 = zs
        .iter()
        .flat_map(|(_, es)| es.iter())
        .map(|e| e.file_size)
        .sum();
    let step = (total as f64) / (parts as f64);
    let mut jobs = Vec::new();
    for (f, es) in zs {
        let mut cur = Vec::new();
        let mut size = 0u64;
        for e in es {
            size += e.file_size;
            cur.push(e);
            if (size as f64) >= step {
                jobs.push(ScanJob::Zip {
                    file: f.clone(),
                    entries: std::mem::take(&mut cur),
                });
                size = 0;
            }
        }
        if !cur.is_empty() {
            jobs.push(ScanJob::Zip {
                file: f.clone(),
                entries: cur,
            });
        }
    }
    (jobs, taken)
}

fn arh_jobs(files: &[RomFileEntry], parts: usize) -> Result<(Vec<ScanJob>, HashSet<FileKey>)> {
    let by_key: HashMap<FileKey, &RomFileEntry> = files.iter().map(|f| (f.key(), f)).collect();
    let mut jobs = Vec::new();
    let mut used = HashSet::new();
    for f in files {
        if !f.rel_in_romfs.ends_with(".arh") {
            continue;
        }
        let d = f.romfs.read_bytes(&f.rel_in_romfs)?;
        if d.get(..4) != Some(b"arh1") && d.get(..4) != Some(b"arh2") {
            continue;
        }
        let ard_rel = format!("{}ard", &f.rel_in_romfs[..f.rel_in_romfs.len() - 3]);
        let Some(&ard_entry) = by_key.get(&(f.root_idx, ard_rel.clone())) else {
            return Err(PolarError::InvalidInput(format!(
                "{}: ARH index has no ARD data file",
                f.rel
            )));
        };
        let entries = arh_entries(&d)?;
        let length = ard_entry.size;
        if entries
            .iter()
            .any(|(_, o, n)| *o > length || (*n as u64) > length - *o)
        {
            return Err(PolarError::InvalidInput(format!(
                "{}: ARD entry out of bounds",
                f.rel
            )));
        }
        let step = entries.len().div_ceil(parts).max(1);
        for chunk in entries.chunks(step) {
            jobs.push(ScanJob::Arh {
                file: ard_entry.clone(),
                entries: chunk.to_vec(),
            });
        }
        used.insert(f.key());
        used.insert(ard_entry.key());
    }
    Ok((jobs, used))
}

fn frostbite_jobs(
    files: &[RomFileEntry],
    parts: usize,
) -> Result<(Vec<ScanJob>, HashSet<FileKey>)> {
    let mut jobs = Vec::new();
    let mut taken = HashSet::new();
    let mut roots_seen: BTreeSet<usize> = BTreeSet::new();
    let by_key: HashMap<FileKey, &RomFileEntry> = files.iter().map(|f| (f.key(), f)).collect();

    for f in files {
        if f.rel_in_romfs == "Data/layout.toc" {
            roots_seen.insert(f.root_idx);
        }
    }
    for root_idx in roots_seen {
        let Some(&layout) = by_key.get(&(root_idx, "Data/layout.toc".to_owned())) else {
            continue;
        };
        if !frostbite::is_frostbite(&layout.romfs) {
            continue;
        }
        let res = frostbite::resources(&layout.romfs, frostbite::COMPILED_BYTECODE)?;
        for f in files {
            if f.root_idx == root_idx
                && (f.rel_in_romfs.ends_with(".toc") || f.rel_in_romfs.ends_with(".cas"))
            {
                taken.insert(f.key());
            }
        }
        let mut by_cas: BTreeMap<String, Vec<(u64, u64, u64, String)>> = BTreeMap::new();
        let mut total_stored = 0u64;
        for ((cas, off, stored), (size, name)) in res {
            total_stored += u64::from(stored);
            by_cas
                .entry(cas)
                .or_default()
                .push((off, u64::from(stored), u64::from(size), name));
        }
        let step = (total_stored as f64) / (parts as f64);
        for (cas_rel, mut ents) in by_cas {
            let Some(&cas_file) = by_key.get(&(root_idx, cas_rel)) else {
                continue;
            };
            ents.sort();
            let mut cur = Vec::new();
            let mut size_acc = 0u64;
            for e in ents {
                size_acc += e.1;
                cur.push(e);
                if (size_acc as f64) >= step {
                    jobs.push(ScanJob::Frostbite {
                        file: cas_file.clone(),
                        entries: std::mem::take(&mut cur),
                    });
                    size_acc = 0;
                }
            }
            if !cur.is_empty() {
                jobs.push(ScanJob::Frostbite {
                    file: cas_file.clone(),
                    entries: cur,
                });
            }
        }
    }
    Ok((jobs, taken))
}

fn pdat_jobs(
    files: &[&RomFileEntry],
    parts: usize,
    heads: &HashMap<FileKey, Vec<u8>>,
) -> (Vec<ScanJob>, HashSet<FileKey>) {
    let mut ds = Vec::new();
    for f in files {
        if heads.get(&f.key()).map(Vec::as_slice) == Some(PDAT.as_slice()) {
            ds.push(*f);
        }
    }
    let taken: HashSet<FileKey> = ds.iter().map(|f| f.key()).collect();
    let total: u64 = ds.iter().map(|f| f.size).sum();
    let step = (total / (parts as u64)).max(1u64 << 24);
    let mut jobs = Vec::new();
    for f in ds {
        let mut a = 0u64;
        while a < f.size {
            let end = (a + step).min(f.size);
            jobs.push(ScanJob::Pdat {
                file: f.clone(),
                start: a,
                end,
            });
            a += step;
        }
    }
    (jobs, taken)
}

fn ttdat_jobs(files: &[RomFileEntry], parts: usize) -> (Vec<ScanJob>, HashSet<FileKey>) {
    let mut found = Vec::new();
    let mut consumed = HashSet::new();
    let mut jobs = Vec::new();
    for f in files {
        if !f.rel_in_romfs.to_ascii_lowercase().ends_with(".dat") {
            continue;
        }
        let Ok(fh) = f.romfs.open_file(&f.rel_in_romfs) else {
            continue;
        };
        match ttdat::entries(&fh) {
            Ok(Some(ents)) => {
                consumed.insert(f.key());
                found.push((f, ents));
            }
            Ok(None) => {}
            Err(e) => {
                consumed.insert(f.key());
                jobs.push(ScanJob::Ttdat {
                    file: f.clone(),
                    entries: Err(e.to_string()),
                });
            }
        }
    }
    let total: usize = found
        .iter()
        .flat_map(|(_, es)| es.iter())
        .map(|e| e.stored_size)
        .sum();
    let step = (total / parts).max(1);
    for (f, es) in found {
        let mut batch = Vec::new();
        let mut size = 0usize;
        for e in es {
            size += e.stored_size;
            batch.push(e);
            if size >= step {
                jobs.push(ScanJob::Ttdat {
                    file: f.clone(),
                    entries: Ok(std::mem::take(&mut batch)),
                });
                size = 0;
            }
        }
        if !batch.is_empty() {
            jobs.push(ScanJob::Ttdat {
                file: f.clone(),
                entries: Ok(batch),
            });
        }
    }
    (jobs, consumed)
}

fn forge_jobs(files: &[&RomFileEntry], parts: usize) -> (Vec<ScanJob>, HashSet<FileKey>) {
    let mut found = Vec::new();
    let mut consumed = HashSet::new();
    let mut jobs = Vec::new();
    for f in files {
        if !f.rel_in_romfs.to_ascii_lowercase().ends_with(".forge") {
            continue;
        }
        let Ok(fh) = f.romfs.open_file(&f.rel_in_romfs) else {
            continue;
        };
        match forge::entries(&fh) {
            Ok(Some(ents)) => {
                consumed.insert(f.key());
                found.push((*f, ents));
            }
            Ok(None) => {}
            Err(e) => {
                consumed.insert(f.key());
                jobs.push(ScanJob::Forge {
                    file: (*f).clone(),
                    entries: Err(e.to_string()),
                });
            }
        }
    }
    let total: usize = found
        .iter()
        .flat_map(|(_, es)| es.iter())
        .map(|e| e.stored_size)
        .sum();
    let step = (total / parts).max(1);
    for (f, es) in found {
        let mut batch = Vec::new();
        let mut size = 0usize;
        for e in es {
            size += e.stored_size;
            batch.push(e);
            if size >= step {
                jobs.push(ScanJob::Forge {
                    file: f.clone(),
                    entries: Ok(std::mem::take(&mut batch)),
                });
                size = 0;
            }
        }
        if !batch.is_empty() {
            jobs.push(ScanJob::Forge {
                file: f.clone(),
                entries: Ok(batch),
            });
        }
    }
    (jobs, consumed)
}

fn lspk_jobs(files: &[RomFileEntry], parts: usize) -> (Vec<ScanJob>, HashSet<FileKey>) {
    let mut found = Vec::new();
    let mut consumed = HashSet::new();
    let mut jobs = Vec::new();
    for f in files {
        if consumed.contains(&f.key()) || !f.rel_in_romfs.to_ascii_lowercase().ends_with(".pak") {
            continue;
        }
        match lspk::package(&f.romfs, &f.rel_in_romfs) {
            Ok(Some((part_rels, entries))) => {
                for pr in part_rels {
                    consumed.insert((f.root_idx, pr));
                }
                let bshds: Vec<LspkEntry> = entries
                    .into_iter()
                    .filter(|e| e.name.to_ascii_lowercase().ends_with(".bshd"))
                    .collect();
                found.push((f, bshds));
            }
            Ok(None) => {}
            Err(e) => {
                consumed.insert(f.key());
                jobs.push(ScanJob::Lspk {
                    file: f.clone(),
                    entries: Err(e.to_string()),
                });
            }
        }
    }
    let total: usize = found
        .iter()
        .flat_map(|(_, es)| es.iter())
        .map(|e| e.stored_size)
        .sum();
    let step = (total / parts).max(1);
    for (f, es) in found {
        let mut cur = Vec::new();
        let mut size = 0usize;
        for e in es {
            size += e.stored_size;
            cur.push(e);
            if size >= step {
                jobs.push(ScanJob::Lspk {
                    file: f.clone(),
                    entries: Ok(std::mem::take(&mut cur)),
                });
                size = 0;
            }
        }
        if !cur.is_empty() {
            jobs.push(ScanJob::Lspk {
                file: f.clone(),
                entries: Ok(cur),
            });
        }
    }
    (jobs, consumed)
}

fn kit_jobs(
    files: &[RomFileEntry],
    parts: usize,
    ctx: &ScanContext,
) -> (Vec<ScanJob>, HashSet<FileKey>) {
    let mut jobs = Vec::new();
    let mut taken = HashSet::new();
    let by_key: HashMap<FileKey, &RomFileEntry> = files.iter().map(|f| (f.key(), f)).collect();
    for f in files {
        if !f.rel_in_romfs.ends_with(".kit") {
            continue;
        }
        let Ok(fh) = f.romfs.open_file(&f.rel_in_romfs) else {
            continue;
        };
        if fh.read_prefix_at(0, 4).ok().as_deref() != Some(b"kit!".as_slice()) {
            continue;
        }
        let Ok(raw) = fh.read_all() else {
            continue;
        };
        let ents = match kit::entries(&raw) {
            Ok(e) => e,
            Err(e) => {
                let _ = ctx
                    .log
                    .emit_red(&format!("{}: kit index is not read ({e})", f.full_path));
                continue;
            }
        };
        taken.insert(f.key());
        let mut by_pak: BTreeMap<u16, Vec<(u64, usize, usize)>> = BTreeMap::new();
        let mut total_z = 0usize;
        for e in ents {
            total_z += e.stored_size;
            by_pak
                .entry(e.part)
                .or_default()
                .push((e.offset, e.stored_size, e.size));
        }
        let whole = (total_z / parts).max(1);
        for (pak, es) in by_pak {
            let prel_in = format!("{}.{pak}", f.rel_in_romfs);
            let prel_out = format!("{}.{pak}", f.rel);
            let Some(&part_file) = by_key.get(&(f.root_idx, prel_in)) else {
                let _ = ctx.log.emit_red(&format!(
                    "{prel_out}: a part of {} its kit index names is not in the RomFS (its {} entries are left out)",
                    f.rel,
                    es.len()
                ));
                continue;
            };
            taken.insert(part_file.key());
            let mut cur = Vec::new();
            let mut size = 0usize;
            for e in es {
                size += e.1;
                cur.push(e);
                if size >= whole {
                    jobs.push(ScanJob::Kit {
                        file: part_file.clone(),
                        entries: std::mem::take(&mut cur),
                    });
                    size = 0;
                }
            }
            if !cur.is_empty() {
                jobs.push(ScanJob::Kit {
                    file: part_file.clone(),
                    entries: cur,
                });
            }
        }
    }
    (jobs, taken)
}

/// Execute one planned `ScanJob`. Returns `Err(PolarError::Interrupted)` if cancelled;
/// all other format/IO errors are captured as `CachedExtra::Unreadable` so the split continues.
pub fn execute_job(
    ctx: &ScanContext,
    job: &ScanJob,
    large_lock: &Mutex<()>,
) -> Result<CachedResult> {
    ctx.cancel.check()?;
    let rel = job.rel().to_owned();
    match job {
        ScanJob::Loose(f) => {
            let is_large = f.size >= ctx.large_file_bytes as u64;
            let _guard = if is_large {
                Some(large_lock.lock().unwrap_or_else(|p| p.into_inner()))
            } else {
                None
            };
            let res = scan_single_file_labeled(ctx, &f.romfs, &f.rel_in_romfs, &f.rel);
            if ctx.cancel.is_cancelled() {
                return Err(PolarError::Interrupted);
            }
            if let FileScanExtra::Unreadable(ref why) = res.extra {
                if why == "__interrupted__" {
                    return Err(PolarError::Interrupted);
                }
            }
            Ok(CachedResult::from(res))
        }
        _ => match execute_archive_job(ctx, job) {
            Ok(r) => Ok(r),
            Err(e) if e.is_interrupted() => Err(PolarError::Interrupted),
            Err(e) => {
                let msg = e.to_string();
                let why = if msg
                    .trim_start_matches('/')
                    .starts_with(rel.trim_start_matches('/'))
                {
                    msg
                } else {
                    format!("{rel}: {msg}")
                };
                let _ = ctx
                    .log
                    .emit_red(&format!("{why} (its shaders are left out)"));
                Ok(CachedResult::from_raw(
                    rel,
                    HashMap::new(),
                    BTreeSet::new(),
                    CachedExtra::Unreadable(why, 1),
                ))
            }
        },
    }
}

fn execute_archive_job(ctx: &ScanContext, job: &ScanJob) -> Result<CachedResult> {
    let mut out = Shaders::new(ctx.key_skip, ctx.keep.clone());
    let rel = job.rel().to_owned();
    let mut extra = CachedExtra::Trees(Default::default());

    match job {
        ScanJob::Linkdata { file, lo, hi } => {
            linkdata_shaders(ctx, &file.romfs, &file.rel_in_romfs, *lo, *hi, &mut out)?;
        }
        ScanJob::Kpka { file, entries } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            kpka_shaders(ctx, &fh, &file.rel, entries, &mut out)?;
        }
        ScanJob::Hgpak { file } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            hgpak_shaders(ctx, &fh, &file.rel, &mut out)?;
        }
        ScanJob::Trpfs { file, packs } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            let d = fh.read_all()?;
            trinity_shaders(ctx, &d, &file.rel, packs, &mut out)?;
        }
        ScanJob::UeLegacy { file, names, key } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            let pk = Pak::open(fh, *key)?;
            let mut first = String::new();
            let mut lost = 0usize;
            for name in names {
                ctx.cancel.check()?;
                let norm = uepak::strip_leading_dotdot(&uepak::posix_normpath(&format!(
                    "{}{name}",
                    pk.mount
                )));
                let label = format!("/{}#{norm}", file.rel);
                let mut dec = |c: &[u8], raw: usize| ctx.oodle.decode(c, raw);
                let r = pk
                    .read_file(name, Some(&mut dec))
                    .and_then(|body| ue_inline_shaders(ctx, &body, &label, &mut out));
                if let Err(e) = r {
                    if e.is_interrupted() {
                        return Err(e);
                    }
                    let why = format_unreadable(&e.to_string(), &label);
                    if first.is_empty() {
                        first = why.clone();
                    }
                    lost += 1;
                    if lost <= 8 {
                        let _ = ctx
                            .log
                            .emit_red(&format!("{why} (its shaders are left out)"));
                    }
                }
            }
            if lost > 0 {
                extra = CachedExtra::Unreadable(first, lost);
            }
        }
        ScanJob::UeIo { file, chunks, key } => {
            let toc = Toc::open(&file.romfs, &file.rel_in_romfs, *key)?;
            let names_map = toc.names().unwrap_or_default();
            let mut ucas_cache = BTreeMap::new();
            let mut first = String::new();
            let mut lost = 0usize;
            for &ci in chunks {
                ctx.cancel.check()?;
                let nm = names_map.get(&ci).cloned().unwrap_or_else(|| {
                    let mut hex = String::with_capacity(24);
                    if let Some(id) = toc.ids.get(ci) {
                        for b in id {
                            use std::fmt::Write as _;
                            let _ = write!(hex, "{b:02x}");
                        }
                    }
                    hex
                });
                let label = format!("/{}#{nm}", file.rel);
                let mut dec = |c: &[u8], raw: usize| ctx.oodle.decode(c, raw);
                let r = toc
                    .read_chunk(&file.romfs, &mut ucas_cache, ci, Some(&mut dec))
                    .and_then(|body| ue_inline_shaders(ctx, &body, &label, &mut out));
                if let Err(e) = r {
                    if e.is_interrupted() {
                        return Err(e);
                    }
                    let why = format_unreadable(&e.to_string(), &label);
                    if first.is_empty() {
                        first = why.clone();
                    }
                    lost += 1;
                    if lost <= 8 {
                        let _ = ctx
                            .log
                            .emit_red(&format!("{why} (its shaders are left out)"));
                    }
                }
            }
            if lost > 0 {
                extra = CachedExtra::Unreadable(first, lost);
            }
        }
        ScanJob::Bdt { file, entries } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            bdt_shaders(ctx, &fh, &file.rel, entries, &mut out)?;
        }
        ScanJob::Pkh { file, entries } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            pk_shaders(ctx, &fh, &file.rel, entries, &mut out)?;
        }
        ScanJob::SmashArc { file, entries } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            for &e in entries {
                ctx.cancel.check()?;
                if e.size == 0 {
                    continue;
                }
                let b = smash_arc::read_entry(&fh, e)?;
                let kind_bytes: [u8; 4] = if b.get(..4) == Some(b"HBSS") && b.len() >= 0x14 {
                    [b[0x13], b[0x12], b[0x11], b[0x10]]
                } else if b.len() >= 4 {
                    [b[0], b[1], b[2], b[3]]
                } else {
                    [0; 4]
                };
                let kind_str = if kind_bytes.iter().all(|c| c.is_ascii_alphanumeric()) {
                    String::from_utf8_lossy(&kind_bytes).into_owned()
                } else {
                    "data".to_owned()
                };
                let label = format!("/{}/{kind_str}#{:010x}", file.rel, e.path_hash40);
                let before = out.len();
                scan_blob(ctx, &b, &label, &mut out, 0, None, None)?;
                if out.len() == before && memmem::find(&b, &GLSLC_MAGIC).is_some() {
                    out.extend_items(glslc_shaders(&b, &label, false, &[], None, None)?)?;
                }
            }
        }
        ScanJob::Pkz { file, entries } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            pkz_shaders(ctx, &fh, &file.rel, entries, &mut out)?;
        }
        ScanJob::Cpk { file, entries } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            for e in entries {
                ctx.cancel.check()?;
                match cpk::read_entry(&fh, e) {
                    Ok(d) => scan_blob(
                        ctx,
                        &d,
                        &format!("/{}/{}", file.rel, e.name),
                        &mut out,
                        0,
                        None,
                        None,
                    )?,
                    Err(x) => {
                        let _ = ctx
                            .log
                            .emit_red(&format!("/{}/{}: {x}; not scanned", file.rel, e.name));
                    }
                }
            }
        }
        ScanJob::Cra { file, entries } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            for e in entries {
                ctx.cancel.check()?;
                let hd = cra::head_entry(&fh, e)?;
                if hd.get(..4) == Some(b"FSTM") || hd.get(..4) == Some(&[0x1a, 0x45, 0xdf, 0xa3]) {
                    continue;
                }
                let raw = cra::read_entry(&fh, e)?;
                let body = cra::undo(&raw)?;
                scan_blob(
                    ctx,
                    &body,
                    &format!("/{}/{}", file.rel, e.path),
                    &mut out,
                    0,
                    None,
                    None,
                )?;
            }
        }
        ScanJob::Zip { file, entries } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            zip_shaders(ctx, &fh, &file.rel, entries, &mut out)?;
        }
        ScanJob::Arh { file, entries } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            arh_shaders(ctx, &fh, &file.rel, entries, &mut out)?;
        }
        ScanJob::Frostbite { file, entries } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            for (off, stored, size, name) in entries {
                ctx.cancel.check()?;
                let label = format!("/{}#{name}", file.rel);
                let dec = |c: &[u8], raw: usize| ctx.oodle.decode(c, raw);
                let body = frostbite::read_item(&fh, *off, *stored as usize, *size as usize, dec)?;
                let Some((code, ctl)) = frostbite::nvn_shader(&body)? else {
                    let _ = ctx.log.emit_red(&format!(
                        "{label}: a CompiledBytecode resource without a VNVN record; left out"
                    ));
                    continue;
                };
                let Some(st) = glslc_stage(&ctl, &code) else {
                    let _ = ctx.log.emit_red(&format!(
                        "{label}: no stage in the code area header; left out"
                    ));
                    continue;
                };
                if let Some(why) = check(st, &ctl, &code) {
                    let _ = ctx.log.emit_red(&format!("{label}: {why}; left out"));
                    continue;
                }
                out.push(label, st, ctl, code)?;
            }
        }
        ScanJob::Pdat { file, start, end } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            pdat_shaders(ctx, &fh, &file.rel, *start, *end, &mut out)?;
        }
        ScanJob::Ttdat { file, entries } => {
            let ents = entries
                .as_ref()
                .map_err(|e| PolarError::InvalidInput(e.clone()))?;
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            for e in ents {
                ctx.cancel.check()?;
                let label = format!("/{}/{}", file.rel, e.name);
                let dec = |c: &[u8], raw: usize| ctx.oodle.decode(c, raw);
                let data = ttdat::read_entry(&fh, e, dec)?;
                out.extend_items(ttdat_programs(&data, &label)?)?;
            }
        }
        ScanJob::Forge { file, entries } => {
            let ents = entries
                .as_ref()
                .map_err(|e| PolarError::InvalidInput(e.clone()))?;
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            let rel_lbl = format!("/{}", file.rel);
            for e in ents {
                ctx.cancel.check()?;
                let label = format!("/{}#{:x}", file.rel, e.file_data_id);
                let mut dec = |c: &[u8], raw: usize| ctx.oodle.decode(c, raw);
                for block in forge::read_entry(&fh, *e, Some(&mut dec), &rel_lbl)? {
                    if memmem::find(&block, GPUCODEONLY).is_some() {
                        out.extend_items(gpu_codeonly_shaders(&block, &label))?;
                    }
                }
            }
        }
        ScanJob::Lspk { file, entries } => {
            let ents = entries
                .as_ref()
                .map_err(|e| PolarError::InvalidInput(e.clone()))?;
            for e in ents {
                ctx.cancel.check()?;
                let data = lspk::read_entry(&file.romfs, e)?;
                out.extend_items(bshd_shaders(&data, &format!("/{}/{}", file.rel, e.name))?)?;
            }
        }
        ScanJob::Kit { file, entries } => {
            let fh = file.romfs.open_file(&file.rel_in_romfs)?;
            for &(off, zsize, size) in entries {
                ctx.cancel.check()?;
                let z = match fh.read_range(off, zsize) {
                    Ok(b) if b.len() == zsize => b,
                    _ => {
                        let _ = ctx.log.emit_red(&format!(
                            "/{}@{off:#x}: kit entry runs past the part file",
                            file.rel
                        ));
                        continue;
                    }
                };
                let data = if zsize == size {
                    z
                } else {
                    match kit::decompress(&z) {
                        Ok(d) => d,
                        Err(e) => {
                            let _ = ctx.log.emit_red(&format!("/{}@{off:#x}: {e}", file.rel));
                            continue;
                        }
                    }
                };
                if data.len() != size {
                    let _ = ctx.log.emit_red(&format!(
                        "/{}@{off:#x}: kit entry decompresses to {} of {size} bytes",
                        file.rel,
                        data.len()
                    ));
                    continue;
                }
                let lbl = format!("/{}@{off:#x}", file.rel);
                if data.get(..4) == Some(b"RYHP") {
                    out.extend_items(phyre_shaders(&data, &lbl))?;
                } else {
                    scan_blob(ctx, &data, &lbl, &mut out, 0, None, None)?;
                }
            }
        }
        ScanJob::Loose(_) => {
            // Handled in outer match
            let _ = monolith_shaders;
        }
    }

    let pairs: BTreeSet<PairKind> = var_pairs(&out.seen, &out.bahs_var);
    Ok(CachedResult::from_raw(rel, out.uniq, pairs, extra))
}

fn format_unreadable(msg: &str, name: &str) -> String {
    let trimmed = msg.strip_prefix("[RED] ").unwrap_or(msg);
    if trimmed
        .trim_start_matches('/')
        .starts_with(name.trim_start_matches('/'))
    {
        trimmed.to_owned()
    } else {
        format!("{name}: {trimmed}")
    }
}
