//! Core recursive blob scanner (`scan_blob`), streaming large-file prefilter (`scan_generic_hits`),
//! single-file dispatch (`scan_single_file`, `scan_whole`), and `main` NSO scanner
//! (port of `dm/gfx/tools/shader_split.py` core scanning engine).

use std::collections::{BTreeSet, HashSet};

use memchr::memmem;
use polar_containers::{cra, uepak, unityfs, vbf, vfs3};
use polar_core::romfs::{ReadAt, RomFs};
use polar_core::{PolarError, Result};

use crate::formats::archives::{
    bnd2_shaders, bsa_entries, bsa_shaders, cpck_shaders, fzlc_shaders, heaps_pak_files,
    heaps_shaders, iga_shaders, ipk_entries, ipk_shaders, mgfx_shaders, monolith_shaders,
    rdhs_shaders, slct_shaders, snowdrop_shaders, ue3_body, ue3_package, ue3_shaders,
    ue_modern_pack, unity_shaders, vfs2_shaders, viper_shader, xnb_decompress, BND2, CPCK, FZLC,
    HEAPS_CACHE, IGA, MGFX, RDHS, SLCT_MAGIC, UE3_TAG, VFS2,
};
use crate::formats::engines::{
    gfpak_members, gust_gz, hgpak_shaders, idrk_shaders, kt_shaders, mtarc_shaders, nlg_shaders,
    pg_shader, pg_sized_shader, pg_stage, pgdat_members, retro_main_forms, rfrm_shaders,
    tfxo_shaders, tfxo_streams, GFPAK, HGPAK, IDRK, MTARC, NLG_DICT, PDRK, PGDAT, RFRM, SPKG, TFXO,
};
use crate::formats::glslc::{
    civbsf_shaders, glslc_shaders, gpu_codeonly_shaders, mshd_shaders, needle_shaders, pacx4_parts,
    phyre_shaders, raw_shaders, rfx_shaders, sumo_members, sumo_shaders, CIVBSF, NEEDLE, NVNSH,
    PACX4, SUMO_MUX, SUMO_NX,
};
use crate::formats::nintendo::{
    bahs_shaders, bea_members, bnsh_shaders, ndsr_shaders, ndve_shaders, sarc_members,
    sead_prim_shaders, shn_shaders, ungzip, unsized_frame, unzs_bytes, yaz0,
};
use crate::formats::{ScanContext, LZ4_FRAME_MAGIC, ZSTD_MAGIC};
use crate::key::{
    be_u32, le_u32, var_pairs, PairKind, ShaderItem, Shaders, CTL_MAGIC, GFX_MAGIC, GLSLC_MAGIC,
    GPUCODEONLY,
};

pub const NEST: usize = 16;
pub const GENERIC_READ_MAX: u64 = 16 << 20;
pub const SCAN_CHUNK: usize = 16 << 20;

/// Dual nesting expansion budget matching `shader_split.py::scan_blob`'s `left = [NEST * len(d)] * 2`.
#[derive(Debug, Clone, Copy)]
pub struct ScanBudget {
    pub members: i64,
    pub yaz0: i64,
}

impl ScanBudget {
    pub fn for_len(len: usize) -> Self {
        let b = (NEST as i64).saturating_mul(len as i64);
        Self {
            members: b,
            yaz0: b,
        }
    }
}

/// Candidate magic offsets collected in one streaming pass over a >16 MiB raw file.
#[derive(Debug, Default)]
pub struct GenericHits {
    pub slct: Vec<usize>,
    pub bnsh: Vec<usize>,
    pub needle: Vec<usize>,
    pub sumo_nx: Vec<usize>,
    pub nvnsh: Vec<usize>,
    pub glslc: Vec<usize>,
    pub mgfx: Vec<usize>,
    pub has_ctl: bool,
    pub has_mgfx: bool,
}

fn stream_contains(reader: &dyn ReadAt, needle: &[u8]) -> Result<bool> {
    if needle.is_empty() {
        return Ok(true);
    }
    let total = reader.len();
    let finder = memmem::Finder::new(needle);
    let overlap = needle.len() - 1;
    let mut tail: Vec<u8> = Vec::new();
    let mut buf: Vec<u8> = Vec::new();
    let mut at = 0u64;
    while at < total {
        let take = (total - at).min(SCAN_CHUNK as u64) as usize;
        let block = reader.read_range(at, take)?;
        if block.is_empty() {
            break;
        }
        buf.clear();
        buf.extend_from_slice(&tail);
        buf.extend_from_slice(&block);
        if finder.find(&buf).is_some() {
            return Ok(true);
        }
        let keep = buf.len().min(overlap);
        tail.clear();
        tail.extend_from_slice(&buf[buf.len() - keep..]);
        at += block.len() as u64;
    }
    Ok(false)
}

/// One streaming chunked pass over a large raw file for every embedded signature `scan_whole`
/// and `scan_blob` inspect. Returns `Ok(None)` when no generic needle appears.
pub fn scan_generic_hits(reader: &dyn ReadAt) -> Result<Option<GenericHits>> {
    let total = reader.len();
    let overlap = 15usize; // max(len(SUMO_NX)=16, ...) - 1
    let mut hits = GenericHits::default();
    let mut has_needle = false;

    let f_slct = memmem::Finder::new(SLCT_MAGIC);
    let f_bnsh = memmem::Finder::new(b"BNSH\0\0\0\0");
    let f_needle = memmem::Finder::new(NEEDLE);
    let f_sumo = memmem::Finder::new(SUMO_NX);
    let f_nvnsh = memmem::Finder::new(NVNSH);
    let f_glslc = memmem::Finder::new(&GLSLC_MAGIC);
    let f_mgfx = memmem::Finder::new(MGFX);
    let f_bahs = memmem::Finder::new(b"BAHS");
    let f_ctl = memmem::Finder::new(&CTL_MAGIC);

    let mut tail: Vec<u8> = Vec::new();
    let mut at = 0u64;
    let mut chunk_buf: Vec<u8> = Vec::new();

    while at < total {
        let take = (total - at).min(SCAN_CHUNK as u64) as usize;
        let block = reader.read_range(at, take)?;
        let cut = tail.len();
        let base = (at as usize) - cut;

        chunk_buf.clear();
        chunk_buf.extend_from_slice(&tail);
        chunk_buf.extend_from_slice(&block);
        let chunk = chunk_buf.as_slice();
        let ln = chunk.len();

        let scan_one = |finder: &memmem::Finder<'_>, mlen: usize, out: &mut Vec<usize>| {
            let mut pos = 0usize;
            while let Some(rel) = finder.find(&chunk[pos..]) {
                let p = pos + rel;
                if p + mlen > cut {
                    out.push(base + p);
                }
                pos = p + mlen;
            }
        };

        scan_one(&f_slct, SLCT_MAGIC.len(), &mut hits.slct);
        scan_one(&f_bnsh, 8, &mut hits.bnsh);
        scan_one(&f_needle, NEEDLE.len(), &mut hits.needle);
        scan_one(&f_sumo, SUMO_NX.len(), &mut hits.sumo_nx);
        scan_one(&f_nvnsh, NVNSH.len(), &mut hits.nvnsh);
        scan_one(&f_glslc, GLSLC_MAGIC.len(), &mut hits.glslc);

        if let Some(first_m) = f_mgfx.find(chunk) {
            has_needle = true;
            hits.has_mgfx = true;
            let mut pos = first_m;
            loop {
                if pos + 5 <= ln && pos + 5 > cut && matches!(chunk[pos + 4], 5 | 8 | 10) {
                    hits.mgfx.push(base + pos);
                }
                let next_from = pos + 4;
                if next_from >= ln {
                    break;
                }
                match f_mgfx.find(&chunk[next_from..]) {
                    Some(rel) => pos = next_from + rel,
                    None => break,
                }
            }
        }
        if !has_needle && f_bahs.find(chunk).is_some() {
            has_needle = true;
        }
        if !hits.has_ctl && f_ctl.find(chunk).is_some() {
            hits.has_ctl = true;
        }

        tail.clear();
        let keep_from = ln.saturating_sub(overlap);
        tail.extend_from_slice(&chunk[keep_from..]);
        at += take as u64;
    }

    if !has_needle
        && !hits.has_ctl
        && hits.slct.is_empty()
        && hits.bnsh.is_empty()
        && hits.glslc.is_empty()
        && hits.needle.is_empty()
        && hits.sumo_nx.is_empty()
        && hits.nvnsh.is_empty()
    {
        return Ok(None);
    }
    Ok(Some(hits))
}

fn has_any_generic_needle(d: &[u8]) -> bool {
    memmem::find(d, b"BNSH\0\0\0\0").is_some()
        || memmem::find(d, b"BAHS").is_some()
        || memmem::find(d, &GLSLC_MAGIC).is_some()
        || memmem::find(d, MGFX).is_some()
        || memmem::find(d, NEEDLE).is_some()
        || memmem::find(d, SUMO_NX).is_some()
        || memmem::find(d, NVNSH).is_some()
}

/// Recursively scan an in-memory blob for nested containers and embedded shaders
/// (port of `shader_split.py::scan_blob`).
pub fn scan_blob(
    ctx: &ScanContext,
    d: &[u8],
    label: &str,
    out: &mut Shaders,
    depth: usize,
    budget: Option<&mut ScanBudget>,
    hits: Option<&GenericHits>,
) -> Result<()> {
    ctx.cancel.check()?;
    if depth > NEST {
        return Err(PolarError::InvalidInput(format!(
            "{label}: archives nested more than {NEST} deep"
        )));
    }
    if d.get(..12) == Some(GPUCODEONLY) {
        out.extend_items(gpu_codeonly_shaders(d, label))?;
        return Ok(());
    }
    if d.get(..4) == Some(CPCK) {
        out.extend_items(cpck_shaders(d, label)?)?;
        return Ok(());
    }
    if d.get(..4) == Some(b"SHN!") {
        out.extend_items(shn_shaders(d, label)?)?;
        return Ok(());
    }
    if d.get(..8) == Some(CIVBSF) {
        out.extend_items(civbsf_shaders(d, label)?)?;
        return Ok(());
    }
    if d.get(..8) == Some(SUMO_MUX) {
        let members = sumo_members(d, label)?;
        let mut local_budget;
        let b = match budget {
            Some(existing) => existing,
            None => {
                let sum_len: usize = members.iter().map(|(_, m)| m.len()).sum();
                local_budget = ScanBudget::for_len(sum_len);
                &mut local_budget
            }
        };
        for (nm, member) in members {
            scan_blob(
                ctx,
                &member,
                &format!("{label}{nm}"),
                out,
                depth + 1,
                Some(b),
                None,
            )?;
        }
        return Ok(());
    }
    if matches!(d.get(..4), Some(b"HCPS" | b"xbc1" | b"DRSM")) || d.get(..8) == Some(b"cmp\0zlib") {
        monolith_shaders(d, label, out)?;
        return Ok(());
    }
    if d.get(..8) == Some(PACX4) {
        let parts = pacx4_parts(d, label)?;
        let mut local_budget;
        let b = match budget {
            Some(existing) => existing,
            None => {
                let sum_len: usize = parts.iter().map(|(_, p)| p.len()).sum();
                local_budget = ScanBudget::for_len(d.len().max(sum_len));
                &mut local_budget
            }
        };
        for (nm, p) in parts {
            scan_blob(
                ctx,
                &p,
                &format!("{label}/{nm}"),
                out,
                depth + 1,
                Some(b),
                None,
            )?;
        }
        return Ok(());
    }

    // Standalone Monolith SLCT embedded in main / loose files
    match hits {
        Some(h) => {
            for &at in &h.slct {
                out.extend_items(slct_shaders(d, at, label)?)?;
            }
        }
        None => {
            for at in memmem::find_iter(d, SLCT_MAGIC) {
                out.extend_items(slct_shaders(d, at, label)?)?;
            }
        }
    }

    let stored = d.len() as i64;
    let mut local_budget;
    let owned_yaz0;
    let (data, active_budget): (&[u8], &mut ScanBudget) = if d.get(..4) == Some(b"Yaz0") {
        if let Some(existing) = budget {
            let expanded = be_u32(d, 4).unwrap_or(0) as i64;
            existing.yaz0 -= expanded;
            if existing.yaz0 < 0 {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: the Yaz0 archive members expand to more than {NEST} times the file"
                )));
            }
            owned_yaz0 = yaz0(d, label)?;
            existing.members -= stored;
            if existing.members < 0 {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: the archive members add up to more than {NEST} times the file (members that overlap)"
                )));
            }
            (&owned_yaz0, existing)
        } else {
            owned_yaz0 = yaz0(d, label)?;
            local_budget = ScanBudget::for_len(owned_yaz0.len());
            (&owned_yaz0, &mut local_budget)
        }
    } else if let Some(existing) = budget {
        existing.members -= stored;
        if existing.members < 0 {
            return Err(PolarError::InvalidInput(format!(
                "{label}: the archive members add up to more than {NEST} times the file (members that overlap)"
            )));
        }
        (d, existing)
    } else {
        local_budget = ScanBudget::for_len(d.len());
        (d, &mut local_budget)
    };

    if data.get(..4) == Some(b"SARC") {
        for (nm, m) in sarc_members(data, label)? {
            scan_blob(
                ctx,
                m,
                &format!("{label}/{nm}"),
                out,
                depth + 1,
                Some(active_budget),
                None,
            )?;
        }
        return Ok(());
    }
    if data.get(..4) == Some(b"NARC") {
        for (i, m) in cra::narc_members(data, label)?.into_iter().enumerate() {
            let un = cra::undo(m)?;
            scan_blob(
                ctx,
                &un,
                &format!("{label}/{i}"),
                out,
                depth + 1,
                None,
                None,
            )?;
        }
        return Ok(());
    }
    if data.get(..4) == Some(b"BAHS") {
        let items = bahs_shaders(data, label, &mut out.bahs_var)?;
        out.extend_items(items)?;
        return Ok(());
    }
    if data.get(..4) == Some(b"NDSR") {
        let items = ndsr_shaders(data, label, &mut out.bahs_var);
        out.extend_items(items)?;
        return Ok(());
    }
    if data.get(..4) == Some(b"NDVE") {
        out.extend_items(ndve_shaders(data, label))?;
        return Ok(());
    }
    let sead = sead_prim_shaders(data, label);
    if !sead.is_empty() {
        out.extend_items(sead)?;
        return Ok(());
    }
    if data.starts_with(TFXO) {
        out.extend_items(tfxo_shaders(data, label)?)?;
        return Ok(());
    }
    if data.get(..4) == Some(b"MSHD") {
        out.extend_items(mshd_shaders(data, label)?)?;
        return Ok(());
    }
    if data.get(..4) == Some(PGDAT) && data.len() >= 0x1c {
        if let Some(mem) = pgdat_members(data) {
            for (nm, m) in mem {
                scan_blob(
                    ctx,
                    m,
                    &format!("{label}/{nm}"),
                    out,
                    depth + 1,
                    Some(active_budget),
                    None,
                )?;
            }
            return Ok(());
        }
    }
    if data.len() >= 0x18 && pg_stage(&data[..4]).is_some() {
        let octl = le_u32(data, 0xc).unwrap_or(0) as usize;
        if data.get(octl..octl + 4) == Some(&CTL_MAGIC) {
            out.extend_items(pg_shader(data, label)?)?;
            return Ok(());
        }
    }
    let pgs = pg_sized_shader(data, label)?;
    if !pgs.is_empty() {
        out.extend_items(pgs)?;
        return Ok(());
    }
    if let Some(vs) = viper_shader(data, label)? {
        out.extend_items(vs)?;
        return Ok(());
    }
    if data.get(..4) == Some(b"VIPR") {
        for pos in memmem::find_iter(data, b"NDSR") {
            if pos + 0x20 <= data.len() && data.get(pos + 4..pos + 6) == Some(&[0x00, 0x01]) {
                let items = ndsr_shaders(
                    &data[pos..],
                    &format!("{label}#NDSR@{pos:#x}"),
                    &mut out.bahs_var,
                );
                out.extend_items(items)?;
            }
        }
        return Ok(());
    }

    // Embedded BNSH blocks
    let bnsh_iter_owned;
    let bnsh_offs: &[usize] = match hits {
        Some(h) => &h.bnsh,
        None => {
            bnsh_iter_owned = memmem::find_iter(data, b"BNSH\0\0\0\0").collect::<Vec<usize>>();
            &bnsh_iter_owned
        }
    };
    for &at in bnsh_offs {
        if at + 0x20 > data.len() {
            continue;
        }
        let size = le_u32(data, at + 0x1c).unwrap_or(0) as usize;
        if at.checked_add(size).is_some_and(|e| e <= data.len())
            && data.get(at + 0x60..at + 0x64) == Some(b"grsc")
        {
            out.extend_items(bnsh_shaders(data, at, label)?)?;
        }
    }

    match hits {
        None => {
            if memmem::find(data, MGFX).is_some() {
                out.extend_items(mgfx_shaders(data, label, None)?)?;
            }
            if memmem::find(data, NEEDLE).is_some() {
                out.extend_items(needle_shaders(data, label, None)?)?;
            }
            if memmem::find(data, SUMO_NX).is_some() || memmem::find(data, NVNSH).is_some() {
                out.extend_items(sumo_shaders(data, label, None, None)?)?;
            }
        }
        Some(h) => {
            if h.has_mgfx {
                out.extend_items(mgfx_shaders(data, label, Some(&h.mgfx))?)?;
            }
            if !h.needle.is_empty() {
                out.extend_items(needle_shaders(data, label, Some(&h.needle))?)?;
            }
            if !h.sumo_nx.is_empty() || !h.nvnsh.is_empty() {
                out.extend_items(sumo_shaders(data, label, Some(&h.sumo_nx), Some(&h.nvnsh))?)?;
            }
        }
    }
    Ok(())
}

/// Outcome of scanning a single file (mirrors `shader_split.py::scan_file`'s `extra` field).
#[derive(Debug)]
pub enum FileScanExtra {
    Trees(unityfs::TypeTreeMap),
    DeferUnity,
    Unreadable(String),
    UnreadableMany(String, usize),
}

/// Result of scanning a single RomFS file.
pub struct FileScanResult {
    pub rel: String,
    pub shaders: Shaders,
    pub pairs: BTreeSet<PairKind>,
    pub extra: FileScanExtra,
}

fn scan_whole(
    ctx: &ScanContext,
    reader: &dyn ReadAt,
    rel: &str,
    head: &[u8],
    out: &mut Shaders,
) -> Result<(BTreeSet<PairKind>, FileScanExtra)> {
    let label = format!("/{rel}");
    let is_zstd = head.get(..4) == Some(&ZSTD_MAGIC);
    let mut big_streaming = false;
    let mut data: Vec<u8> = if is_zstd {
        let raw = reader.read_all()?;
        unzs_bytes(ctx, &raw, &label)?
    } else if reader.len() > GENERIC_READ_MAX {
        big_streaming = true;
        Vec::new()
    } else {
        reader.read_all()?
    };

    let mut cur_head = if big_streaming {
        head.to_vec()
    } else {
        data[..data.len().min(16)].to_vec()
    };

    let ensure_whole = |data: &mut Vec<u8>, big: &mut bool| -> Result<()> {
        if *big {
            *data = reader.read_all()?;
            *big = false;
        }
        Ok(())
    };

    if cur_head.get(..4) == Some(b"SHN!") || cur_head.get(..4) == Some(CPCK) {
        ensure_whole(&mut data, &mut big_streaming)?;
        scan_blob(ctx, &data, &label, out, 0, None, None)?;
        let pairs = var_pairs(&out.seen, &out.bahs_var);
        return Ok((pairs, FileScanExtra::Trees(unityfs::TypeTreeMap::new())));
    }
    if cur_head.get(..4) == Some(b"RFX ") {
        ensure_whole(&mut data, &mut big_streaming)?;
        out.extend_items(rfx_shaders(&data, &label))?;
        let pairs = var_pairs(&out.seen, &out.bahs_var);
        return Ok((pairs, FileScanExtra::Trees(unityfs::TypeTreeMap::new())));
    }
    if cur_head.get(..3) == Some(&[0x1f, 0x8b, 0x08]) {
        ensure_whole(&mut data, &mut big_streaming)?;
        data = ungzip(&data, &label)?;
        cur_head = data[..data.len().min(16)].to_vec();
    }
    if cur_head.get(4) == Some(&0x78) && rel.ends_with(".gz") {
        ensure_whole(&mut data, &mut big_streaming)?;
        if let Some(z) = gust_gz(&data) {
            data = z;
            cur_head = data[..data.len().min(16)].to_vec();
        }
    }
    if matches!(cur_head.get(..4), Some(b"HCPS" | b"xbc1" | b"DRSM"))
        || cur_head.get(..8) == Some(b"cmp\0zlib")
    {
        ensure_whole(&mut data, &mut big_streaming)?;
        scan_blob(ctx, &data, &label, out, 0, None, None)?;
        let pairs = var_pairs(&out.seen, &out.bahs_var);
        return Ok((pairs, FileScanExtra::Trees(unityfs::TypeTreeMap::new())));
    }
    if cur_head.get(..4) == Some(b"RYHP") || cur_head.get(8..12) == Some(&GFX_MAGIC) {
        ensure_whole(&mut data, &mut big_streaming)?;
        out.extend_items(phyre_shaders(&data, &label))?;
        let pairs = var_pairs(&out.seen, &out.bahs_var);
        return Ok((pairs, FileScanExtra::Trees(unityfs::TypeTreeMap::new())));
    }
    if !is_zstd
        && matches!(
            cur_head.get(4..8),
            Some(m) if m == ZSTD_MAGIC || m == LZ4_FRAME_MAGIC
        )
    {
        ensure_whole(&mut data, &mut big_streaming)?;
        data = unsized_frame(ctx, &data, &label);
        cur_head = data[..data.len().min(16)].to_vec();
    }
    if cur_head.get(..4) == Some(b"Yaz0") {
        ensure_whole(&mut data, &mut big_streaming)?;
        data = yaz0(&data, &label)?;
        cur_head = data[..data.len().min(16)].to_vec();
    }
    if cur_head.get(..3) == Some(b"XNB")
        && cur_head.get(4) == Some(&5)
        && cur_head.get(5).is_some_and(|&f| (f & 0xc0) != 0)
        && (reader.len() > 14 || data.len() > 14)
    {
        ensure_whole(&mut data, &mut big_streaming)?;
        if (data[5] & 0x80) != 0 {
            let head_d = xnb_decompress(&data, true)?;
            if memmem::find(&head_d, b"EffectReader").is_none() {
                return Ok((
                    BTreeSet::new(),
                    FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
                ));
            }
            let dec_sz = le_u32(&data, 10).unwrap_or(0) as usize;
            data = if head_d.len() >= dec_sz {
                head_d
            } else {
                xnb_decompress(&data, false)?
            };
        } else {
            data = xnb_decompress(&data, false)?;
        }
        cur_head = data[..data.len().min(16)].to_vec();
    }

    let is_unity = cur_head.get(..8) == Some(b"UnityFS\0")
        || (cur_head.get(8..11) == Some(&[0, 0, 0]) && {
            if big_streaming {
                let probe = reader.read_prefix_at(0, 64)?;
                unityfs::is_serialized_with_len(&probe, reader.len())
            } else {
                unityfs::is_serialized(&data)
            }
        });
    if is_unity {
        ensure_whole(&mut data, &mut big_streaming)?;
        let mut trees = if ctx.unity_trees.is_empty() {
            unityfs::TypeTreeMap::new()
        } else {
            ctx.unity_trees.clone()
        };
        match unity_shaders(ctx, &data, &label, out, &mut trees) {
            Ok(legacy_pairs) => {
                let mut pairs = var_pairs(&out.seen, &out.bahs_var);
                for (a, b) in legacy_pairs {
                    pairs.insert(PairKind::Prog(a, b));
                }
                return Ok((pairs, FileScanExtra::Trees(trees)));
            }
            Err(e) if unityfs::is_no_tree_error(&e) => {
                return Ok((BTreeSet::new(), FileScanExtra::DeferUnity));
            }
            Err(e) => return Err(e),
        }
    }

    let is_container = matches!(
        cur_head.get(..4),
        Some(b"MSHD" | b"NDSR" | b"NARC" | b"NDVE")
    ) || matches!(cur_head.get(..8), Some(m) if m == PACX4 || m == SUMO_MUX || m == CIVBSF)
        || (cur_head.get(..4) == Some(b"SARC")
            && if big_streaming {
                stream_contains(reader, b"Yaz0")?
            } else {
                memmem::find(&data, b"Yaz0").is_some()
            });

    if is_container {
        ensure_whole(&mut data, &mut big_streaming)?;
        scan_blob(ctx, &data, &label, out, 0, None, None)?;
        if out.is_empty()
            && data.get(..4) != Some(b"MSHD")
            && memmem::find(&data, &GLSLC_MAGIC).is_some()
        {
            out.extend_items(glslc_shaders(&data, &label, false, &[], None, None)?)?;
        }
    } else if big_streaming {
        let Some(hits) = scan_generic_hits(reader)? else {
            return Ok((
                BTreeSet::new(),
                FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
            ));
        };
        ensure_whole(&mut data, &mut big_streaming)?;
        scan_blob(ctx, &data, &label, out, 0, None, Some(&hits))?;
        if out.is_empty() && data.get(..4) != Some(b"MSHD") && !hits.glslc.is_empty() {
            out.extend_items(glslc_shaders(
                &data,
                &label,
                false,
                &[],
                Some(&hits.glslc),
                None,
            )?)?;
        }
    } else {
        if !has_any_generic_needle(&data) {
            return Ok((
                BTreeSet::new(),
                FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
            ));
        }
        scan_blob(ctx, &data, &label, out, 0, None, None)?;
        if out.is_empty()
            && data.get(..4) != Some(b"MSHD")
            && memmem::find(&data, &GLSLC_MAGIC).is_some()
        {
            out.extend_items(glslc_shaders(&data, &label, false, &[], None, None)?)?;
        }
    }

    let pairs = var_pairs(&out.seen, &out.bahs_var);
    Ok((pairs, FileScanExtra::Trees(unityfs::TypeTreeMap::new())))
}

/// Dispatch one loose RomFS file by its header magic (port of `shader_split.py::scan_file`).
pub fn scan_single_file(ctx: &ScanContext, romfs: &RomFs, rel: &str) -> FileScanResult {
    scan_single_file_labeled(ctx, romfs, rel, rel)
}

/// Dispatch one loose RomFS file at `rel_in_romfs` inside `romfs`, recording labels and
/// results under `out_rel` (supports version `v327680/...` and DLC `aoc/...` prefixes).
pub fn scan_single_file_labeled(
    ctx: &ScanContext,
    romfs: &RomFs,
    rel_in_romfs: &str,
    out_rel: &str,
) -> FileScanResult {
    let mut out = Shaders::new(ctx.key_skip, ctx.keep.clone());
    match scan_single_file_inner(ctx, romfs, rel_in_romfs, out_rel, &mut out) {
        Ok((pairs, extra)) => FileScanResult {
            rel: out_rel.to_owned(),
            shaders: out,
            pairs,
            extra,
        },
        Err(e) => {
            if e.is_interrupted() {
                return FileScanResult {
                    rel: out_rel.to_owned(),
                    shaders: Shaders::new(ctx.key_skip, ctx.keep.clone()),
                    pairs: BTreeSet::new(),
                    extra: FileScanExtra::Unreadable("__interrupted__".to_owned()),
                };
            }
            let msg = e.to_string();
            let why = if msg
                .trim_start_matches('/')
                .starts_with(out_rel.trim_start_matches('/'))
            {
                msg
            } else {
                format!("{out_rel}: {msg}")
            };
            let _ = ctx
                .log
                .emit_red(&format!("{why} (its shaders are left out)"));
            FileScanResult {
                rel: out_rel.to_owned(),
                shaders: Shaders::new(ctx.key_skip, ctx.keep.clone()),
                pairs: BTreeSet::new(),
                extra: FileScanExtra::Unreadable(why),
            }
        }
    }
}

fn scan_single_file_inner(
    ctx: &ScanContext,
    romfs: &RomFs,
    rel_in_romfs: &str,
    out_rel: &str,
    out: &mut Shaders,
) -> Result<(BTreeSet<PairKind>, FileScanExtra)> {
    // Skip NLG companion files handled via `.dict`
    for ext in [".data", ".patch", ".debug", ".nxpc"] {
        if let Some(stem) = rel_in_romfs.strip_suffix(ext) {
            if romfs.exists(&format!("{stem}.dict")) {
                return Ok((
                    BTreeSet::new(),
                    FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
                ));
            }
        }
    }

    let fh = romfs.open_file(rel_in_romfs)?;
    let head = fh.read_prefix_at(0, 16)?;
    let label = format!("/{out_rel}");
    let lower = out_rel.to_ascii_lowercase();

    if head.get(..12) == Some(GPUCODEONLY) {
        let d = fh.read_all()?;
        out.extend_items(gpu_codeonly_shaders(&d, &label))?;
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..4) == Some(&NLG_DICT) {
        nlg_shaders(romfs, rel_in_romfs, &label, out)?;
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..8) == Some(IDRK) || head.get(..8) == Some(PDRK) {
        idrk_shaders(ctx, &fh, &label, out)?;
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..8) == Some(HGPAK) {
        hgpak_shaders(ctx, &fh, out_rel, out)?;
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..4) == Some(BND2) {
        let d = fh.read_all()?;
        out.extend_items(bnd2_shaders(&d, &label)?)?;
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..4) == Some(IGA) {
        iga_shaders(ctx, &fh, out_rel, out)?;
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..3) == Some(b"PAK") {
        if let Some(members) = heaps_pak_files(&fh)? {
            let suffix = format!("/{HEAPS_CACHE}");
            for (nm, off, n) in members {
                if nm.ends_with(&suffix) {
                    let body = fh.read_range(off, n)?;
                    out.extend_items(heaps_shaders(&body, &format!("{label}{nm}"))?)?;
                }
            }
            return Ok((
                var_pairs(&out.seen, &out.bahs_var),
                FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
            ));
        }
    }
    if head.get(..4) == Some(SPKG)
        || (head.get(..4) == Some(&[0, 0, 1, 0]) && out_rel.ends_with(".gz"))
    {
        let d = fh.read_all()?;
        kt_shaders(ctx, &d, &label, out)?;
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..4) == Some(&UE3_TAG) && lower.ends_with(".tfc") {
        let _ = ctx.log.emit_line(&format!(
            "skipped /{out_rel}: {} bytes, an Unreal texture file cache (texture data, no shader code)",
            polar_core::cnmt::format_commas(fh.len())
        ));
        return Ok((
            BTreeSet::new(),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..4) == Some(FZLC) {
        out.extend_items(fzlc_shaders(&fh, &label)?)?;
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(8) == Some(&1) || lower.ends_with(".cache") {
        let sz = fh.len();
        let tail_start = sz.saturating_sub(48);
        let tail = fh.read_range(tail_start, (sz - tail_start) as usize)?;
        if lower.ends_with(".cache")
            && tail.len() >= 8
            && &tail[tail.len() - 8..tail.len() - 4] == b"HCXT"
        {
            return Ok((
                BTreeSet::new(),
                FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
            ));
        }
        let base_name = out_rel.rsplit('/').next().unwrap_or(out_rel);
        if tail.len() >= 8
            && &tail[tail.len() - 8..tail.len() - 4] == RDHS
            && (head.get(8) == Some(&1) || base_name == "shadernx.cache")
        {
            out.extend_items(rdhs_shaders(&fh, &label)?)?;
            return Ok((
                var_pairs(&out.seen, &out.bahs_var),
                FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
            ));
        }
    }
    if head.get(..4) == Some(b"BMSG") || ue3_package(&head) {
        let d = fh.read_all()?;
        let body = if d.get(..4) == Some(&UE3_TAG) {
            ue3_body(ctx, &d, &label)?
        } else {
            d
        };
        out.extend_items(ue3_shaders(&body, &label)?)?;
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..4) == Some(RFRM) {
        out.extend_items(rfrm_shaders(&fh, &label)?)?;
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..4) == Some(VFS2) || head.get(..4) == Some(b"VFS3") {
        let members = if head.get(..12) == Some(vfs3::HEADER) {
            vfs3::shader_members_read_at(&fh, &label)?
        } else {
            None
        };
        if let Some(members) = members {
            for (member, body) in members {
                out.extend_items(glslc_shaders(
                    &body,
                    &format!("{label}{member}"),
                    true,
                    &[],
                    None,
                    None,
                )?)?;
            }
        } else {
            let d = fh.read_all()?;
            out.extend_items(vfs2_shaders(&d, &label)?)?;
        }
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..4) == Some(b"BERG") {
        let d = fh.read_all()?;
        out.extend_items(snowdrop_shaders(&d, &label, true)?)?;
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..4) == Some(MTARC) {
        let d = fh.read_all()?;
        mtarc_shaders(&d, &label, out)?;
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..4) == Some(b"SCNE") {
        let d = fh.read_all()?;
        for (nm, m) in bea_members(&d, &label)? {
            scan_blob(ctx, &m, &format!("{label}/{nm}"), out, 0, None, None)?;
        }
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..8) == Some(GFPAK) {
        let d = fh.read_all()?;
        for (nm, m) in gfpak_members(ctx, &d, &label)? {
            scan_blob(ctx, &m, &format!("{label}{nm}"), out, 0, None, None)?;
        }
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if head.get(..4) == Some(b"SRYK") {
        for entry in vbf::entries(&fh)? {
            if entry.name.contains(".fx")
                || entry.name.contains("/shaders/")
                || entry.name.ends_with(".vs.bin")
                || entry.name.ends_with(".ps.bin")
                || entry.name.ends_with(".fs.bin")
            {
                let d = vbf::read_entry(&fh, &entry)?;
                out.extend_items(phyre_shaders(&d, &format!("{label}/{}", entry.name)))?;
            }
        }
        return Ok((
            var_pairs(&out.seen, &out.bahs_var),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if lower.ends_with(".ipk") {
        if let Some(entries) = ipk_entries(&fh)? {
            ipk_shaders(ctx, &fh, out_rel, &entries, out)?;
            return Ok((
                var_pairs(&out.seen, &out.bahs_var),
                FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
            ));
        }
    }
    if head.get(..4) == Some(b"BSA\0") {
        if let Some(entries) = bsa_entries(&fh)? {
            bsa_shaders(ctx, &fh, out_rel, &entries, out)?;
            return Ok((
                var_pairs(&out.seen, &out.bahs_var),
                FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
            ));
        }
    }
    if ue_modern_pack(romfs, rel_in_romfs) {
        let _ = ctx.log.emit_line(&format!(
            "skipped /{out_rel}: {} bytes, an Unreal modern pak or an IoStore container (the shaders are in the shader code archives)",
            polar_core::cnmt::format_commas(fh.len())
        ));
        return Ok((
            BTreeSet::new(),
            FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
        ));
    }
    if lower.ends_with(".pak") {
        match uepak::footer(&fh) {
            Ok(_) => {
                return Ok((
                    BTreeSet::new(),
                    FileScanExtra::Trees(unityfs::TypeTreeMap::new()),
                ));
            }
            Err(e) => {
                if uepak::magic_in_tail(&fh, 2048) {
                    return Err(PolarError::InvalidInput(format!(
                        "/{out_rel}: an Unreal pak whose footer this reader does not read ({e})"
                    )));
                }
            }
        }
    }

    scan_whole(ctx, &fh, out_rel, &head, out)
}

/// Scan a decompressed `main` NSO image (mirrors `shader_split.py::main()`'s program scan).
pub fn scan_main_image(ctx: &ScanContext, img: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut sh = Shaders::new_raw(ctx.key_skip, None);
    scan_blob(ctx, img, label, &mut sh, 0, None, None)?;
    // Preserve every item emitted by scan_blob in order (including duplicates with later
    // `#var` labels, so `last_entries()` and `var_pairs()` match Python's plain `found` list).
    let mut items = sh.raw_items.unwrap_or_default();
    items.extend(glslc_shaders(img, label, false, &[], None, None)?);
    items.extend(tfxo_streams(img, label)?);
    items.extend(retro_main_forms(img, label)?);

    let known: HashSet<Vec<u8>> = items
        .iter()
        .filter_map(|it| {
            let own = le_u32(&it.ctl, 0x20)? as usize;
            it.ctl.get(..own).map(|s| s.to_vec())
        })
        .collect();
    items.extend(raw_shaders(img, label, &known, &ctx.log));
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemReader(Vec<u8>);
    impl ReadAt for MemReader {
        fn len(&self) -> u64 {
            self.0.len() as u64
        }
        fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
            let start = offset as usize;
            let end = start + buf.len();
            if end > self.0.len() {
                return Err(PolarError::InvalidInput("eof".to_owned()));
            }
            buf.copy_from_slice(&self.0[start..end]);
            Ok(())
        }
        fn label(&self) -> &str {
            "mem"
        }
    }

    #[test]
    fn scan_generic_hits_keeps_slct_only_and_ctl_only() {
        let mut slct = vec![0u8; 64];
        slct[12..12 + SLCT_MAGIC.len()].copy_from_slice(SLCT_MAGIC);
        let hits = scan_generic_hits(&MemReader(slct)).ok().flatten();
        assert!(hits.is_some_and(|h| h.slct == vec![12]));

        let mut ctl = vec![0u8; 64];
        ctl[20..20 + CTL_MAGIC.len()].copy_from_slice(&CTL_MAGIC);
        let hits = scan_generic_hits(&MemReader(ctl)).ok().flatten();
        assert!(hits.is_some_and(|h| h.has_ctl));

        let empty = vec![0u8; 64];
        assert!(scan_generic_hits(&MemReader(empty))
            .ok()
            .flatten()
            .is_none());
    }

    fn glslc_stage_bytes(sph_type: u32, salt: u64) -> (Vec<u8>, Vec<u8>) {
        // A control section and code area pair, as in dm/tools/fuzz/fuzz_shader_split.py's stage().
        let mut code = Vec::new();
        code.extend_from_slice(&GFX_MAGIC);
        code.resize(0x30, 0);
        code.extend_from_slice(&sph_type.to_le_bytes());
        code.resize(0x30 + 4 + 0x4c, 0);
        for _ in 0..8 {
            code.extend_from_slice(&[0x0f, 0, 0, 0, 0, 0, 0, 0]);
        }
        let salt_word = (0x0f00 + salt).to_le_bytes();
        let n = code.len();
        code[n - 16..n - 8].copy_from_slice(&salt_word);
        let mut ctl = vec![0u8; 0x880];
        ctl[..4].copy_from_slice(&CTL_MAGIC);
        ctl[0x20..0x24].copy_from_slice(&0x880u32.to_le_bytes());
        ctl[0x704..0x708].copy_from_slice(&(code.len() as u32).to_le_bytes());
        (ctl, code)
    }

    fn glslc_program(salt: u64) -> Vec<u8> {
        // A GLSLC output of a vertex and a pixel stage, as in fuzz_shader_split.py's glslc().
        let stages = [
            glslc_stage_bytes(0x0461, salt),
            glslc_stage_bytes(0x1462, salt),
        ];
        let mut d = vec![0u8; 0x90 * (stages.len() + 1)];
        d[..4].copy_from_slice(&GLSLC_MAGIC);
        d[0x4c..0x50].copy_from_slice(&(stages.len() as u32).to_le_bytes());
        for (i, (ctl, code)) in stages.iter().enumerate() {
            let at = d.len();
            d.extend_from_slice(ctl);
            d.extend_from_slice(code);
            let h = 0x90 + 0x90 * i;
            d[h..h + 4].copy_from_slice(&((ctl.len() + code.len()) as u32).to_le_bytes());
            d[h + 4..h + 8].copy_from_slice(&(at as u32).to_le_bytes());
            d[h + 0x30..h + 0x34].copy_from_slice(&0u32.to_le_bytes());
            d[h + 0x34..h + 0x38].copy_from_slice(&(ctl.len() as u32).to_le_bytes());
            d[h + 0x38..h + 0x3c].copy_from_slice(&(code.len() as u32).to_le_bytes());
            d[h + 0x3c..h + 0x40].copy_from_slice(&(ctl.len() as u32).to_le_bytes());
        }
        let total = d.len() as u32;
        d[0x44..0x48].copy_from_slice(&total.to_le_bytes());
        d
    }

    fn ipk_archive(entries: &[(&str, Vec<u8>, bool)]) -> Vec<u8> {
        // A UbiArt IPK archive: the 48-byte header, the entries (36-byte record, directory and
        // name as big-endian u32 lengths), an 8-byte trailer, then the entries' data.
        use std::io::Write as _;
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        let mut records: Vec<(String, u32, u32, u64)> = Vec::new();
        for (name, raw, compress) in entries {
            let data = if *compress {
                let mut enc =
                    flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                enc.write_all(raw).unwrap();
                enc.finish().unwrap()
            } else {
                raw.clone()
            };
            records.push((
                (*name).to_owned(),
                raw.len() as u32,
                if *compress { data.len() as u32 } else { 0 },
                0,
            ));
            chunks.push(data);
        }
        let mut directory_len = 8usize;
        let mut at = 0u64;
        for (rec, chunk) in records.iter_mut().zip(chunks.iter()) {
            rec.3 = at;
            at += chunk.len() as u64;
            let cut = rec.0.rfind('/').map(|i| i + 1).unwrap_or(0);
            directory_len += 36 + 4 + cut + 4 + (rec.0.len() - cut);
        }
        let data_base = 48 + directory_len as u32;
        let mut out = Vec::new();
        for word in [
            0x50ec12ba_u32,
            7,
            10,
            data_base,
            records.len() as u32,
            0,
            1,
            1,
            0,
            0,
            0,
            0,
        ] {
            out.extend_from_slice(&word.to_be_bytes());
        }
        for (name, unc, comp, off) in &records {
            for word in [0x12345678_u32, 0, 1, *unc, *comp, 0x01d2b874, 0x297d39e4, 0] {
                out.extend_from_slice(&word.to_be_bytes());
            }
            out.extend_from_slice(&(*off as u32).to_be_bytes());
            let cut = name.rfind('/').map(|i| i + 1).unwrap_or(0);
            for part in [&name[..cut], &name[cut..]] {
                out.extend_from_slice(&(part.len() as u32).to_be_bytes());
                out.extend_from_slice(part.as_bytes());
            }
        }
        out.extend_from_slice(&[0u8; 8]);
        for chunk in &chunks {
            out.extend_from_slice(chunk);
        }
        out
    }

    #[test]
    fn ipk_compiled_fxb_entries_are_scanned() {
        use polar_core::cancel::CancelToken;
        use polar_core::env::EnvOverlay;
        use polar_core::log::LogSink;

        let fxb = |salt: u64| {
            let mut v = vec![0u8; 0x1c];
            v.extend_from_slice(&glslc_program(salt));
            v
        };
        let data = ipk_archive(&[
            (
                "enginedata/shaders/compiled/nx/afterfx.fx.fxb",
                fxb(1),
                true,
            ),
            ("enginedata/shaders/compiled/nx/font.fx.fxb", fxb(2), false),
            (
                "enginedata/shaders_dev/compiled/nx/afterfx.fx.fxb",
                fxb(3),
                true,
            ),
            (
                "cache/itf_cooked/some.tpl.ckd",
                b"not an effect file".to_vec(),
                false,
            ),
        ]);
        let reader = MemReader(data);
        let entries = ipk_entries(&reader).unwrap().expect("an IPK layout");
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "enginedata/shaders/compiled/nx/afterfx.fx.fxb",
                "enginedata/shaders/compiled/nx/font.fx.fxb",
                "enginedata/shaders_dev/compiled/nx/afterfx.fx.fxb",
                "cache/itf_cooked/some.tpl.ckd",
            ]
        );
        assert_eq!(entries[1].stored_size, 0); // stored raw

        let ctx = ScanContext::new(
            EnvOverlay::empty(),
            LogSink::in_memory(),
            CancelToken::new(),
        );
        let mut out = Shaders::new(ctx.key_skip, ctx.keep.clone());
        ipk_shaders(&ctx, &reader, "bundle_nn.ipk", &entries, &mut out).unwrap();
        // The zlib and the stored compiled .fxb, a vertex and a pixel stage each; the
        // shaders_dev copy is left out.
        assert_eq!(out.len(), 4);
        let mut stages: Vec<&str> = out.seen.iter().map(|(_, st, _)| *st).collect();
        stages.sort();
        assert_eq!(stages, ["ps", "ps", "vs", "vs"]);
        assert!(out.seen.iter().all(|(where_label, _, _)| where_label
            .starts_with("/bundle_nn.ipk/enginedata/shaders/compiled/nx/")));
    }

    #[test]
    fn ipk_layout_rejects_other_files() {
        assert!(ipk_entries(&MemReader(vec![0u8; 4096])).unwrap().is_none());
        let mut fxb = vec![0u8; 0x1c];
        fxb.extend_from_slice(&glslc_program(1));
        assert!(ipk_entries(&MemReader(fxb)).unwrap().is_none());
    }

    fn fxp_file(salt: u64) -> Vec<u8> {
        // A Bethesda .fxp shader package: a record header, then one single-stage shader per
        // record (a control section immediately followed by its code area).
        let mut v = vec![0u8; 0x38];
        for (sph, salt) in [(0x0461, salt), (0x1462, salt + 100)] {
            let (ctl, code) = glslc_stage_bytes(sph, salt);
            v.extend_from_slice(&ctl);
            v.extend_from_slice(&code);
        }
        v
    }

    type BsaTestFolders<'a> = &'a [(&'a str, &'a [(&'a str, Vec<u8>, bool)])];

    fn bsa_archive(folders: BsaTestFolders) -> Vec<u8> {
        // A BSA version 105 archive: the 36-byte header, the 24-byte folder records, the folder
        // data blocks (u8 name length, the folder name, then per file {hash, size, offset};
        // a compressed entry stores a u32 unpacked size then its zlib stream, with the
        // 0x4000_0000 bit in the size word), the file-name block, then the entries' data.
        use std::io::Write as _;
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        let mut names: Vec<&str> = Vec::new();
        for (_folder, members) in folders {
            for (name, raw, compress) in *members {
                let stored = if *compress {
                    let mut enc =
                        flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                    enc.write_all(raw).unwrap();
                    let mut stream = (raw.len() as u32).to_le_bytes().to_vec();
                    stream.extend_from_slice(&enc.finish().unwrap());
                    stream
                } else {
                    raw.clone()
                };
                chunks.push(stored);
                names.push(name);
            }
        }
        let names_block: Vec<u8> = names
            .iter()
            .flat_map(|n| n.bytes().chain(std::iter::once(0)))
            .collect();
        let total_folder_name: usize = folders.iter().map(|(f, _)| f.len() + 1).sum();
        let folder_data_len: usize = folders
            .iter()
            .map(|(f, m)| 1 + f.len() + 1 + 16 * m.len())
            .sum();
        let data_base = 36 + 24 * folders.len() + folder_data_len + names_block.len();
        let mut out = Vec::new();
        out.extend_from_slice(b"BSA\0");
        for word in [
            105,
            36,
            3,
            folders.len() as u32,
            chunks.len() as u32,
            total_folder_name as u32,
            names_block.len() as u32,
            0,
        ] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        // Folder records: hash, file count, area, offset (the offset counts the name block).
        let mut block_at = (36 + 24 * folders.len()) as u64;
        for (folder, members) in folders {
            out.extend_from_slice(&0x1122_3344_5566_7788_u64.to_le_bytes());
            out.extend_from_slice(&(members.len() as u32).to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(block_at + names_block.len() as u64).to_le_bytes());
            block_at += (1 + folder.len() + 1 + 16 * members.len()) as u64;
        }
        // Folder data, with each file's absolute data offset.
        let mut at = data_base as u32;
        let mut ci = 0usize;
        for (folder, members) in folders {
            out.push((folder.len() + 1) as u8);
            out.extend_from_slice(folder.as_bytes());
            out.push(0);
            for _ in *members {
                out.extend_from_slice(&0x1122_3344_5566_7788_u64.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes()); // size word, filled below
                out.extend_from_slice(&at.to_le_bytes());
                at += chunks[ci].len() as u32;
                ci += 1;
            }
        }
        out.extend_from_slice(&names_block);
        for chunk in &chunks {
            out.extend_from_slice(chunk);
        }
        // Fill the size words (the stored length, with the compression bit where compressed).
        let mut ci = 0usize;
        let mut p = 36 + 24 * folders.len();
        for (folder, members) in folders {
            p += 1 + folder.len() + 1;
            for (_, _, compress) in *members {
                let size_word = chunks[ci].len() as u32 | if *compress { 0x4000_0000 } else { 0 };
                out[p + 8..p + 12].copy_from_slice(&size_word.to_le_bytes());
                p += 16;
                ci += 1;
            }
        }
        out
    }

    #[test]
    fn bsa_fxp_entries_are_scanned() {
        use polar_core::cancel::CancelToken;
        use polar_core::env::EnvOverlay;
        use polar_core::log::LogSink;

        let data = bsa_archive(&[
            (
                "shadersfx",
                &[
                    ("shaders011.fxp", fxp_file(1), false),
                    ("notes.txt", b"not a shader package".to_vec(), false),
                ],
            ),
            ("more", &[("shaders012.fxp", fxp_file(2), true)]),
        ]);
        let reader = MemReader(data);
        let entries = bsa_entries(&reader).unwrap().expect("a BSA layout");
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "shadersfx/shaders011.fxp",
                "shadersfx/notes.txt",
                "more/shaders012.fxp"
            ]
        );
        assert!(entries[2].compressed);

        let ctx = ScanContext::new(
            EnvOverlay::empty(),
            LogSink::in_memory(),
            CancelToken::new(),
        );
        let mut out = Shaders::new(ctx.key_skip, ctx.keep.clone());
        bsa_shaders(&ctx, &reader, "Skyrim - Shaders.bsa", &entries, &mut out).unwrap();
        // The stored and the compressed .fxp, a vertex and a pixel stage each; the .txt member
        // is left out, and single-stage records pair with nothing.
        assert_eq!(out.len(), 4);
        let mut stages: Vec<&str> = out.seen.iter().map(|(_, st, _)| *st).collect();
        stages.sort();
        assert_eq!(stages, ["ps", "ps", "vs", "vs"]);
        assert!(out
            .seen
            .iter()
            .all(|(where_label, _, _)| where_label.contains("#FXP@")));
        assert!(var_pairs(&out.seen, &out.bahs_var).is_empty());
    }

    #[test]
    fn bsa_layout_rejects_other_files() {
        assert!(bsa_entries(&MemReader(vec![0u8; 4096])).unwrap().is_none());
        assert!(bsa_entries(&MemReader(fxp_file(1))).unwrap().is_none());
    }
}
