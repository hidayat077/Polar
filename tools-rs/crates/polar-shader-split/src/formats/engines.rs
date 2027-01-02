//! Engine-specific archive & shader extractors:
//! Koei Tecmo (`IDRK`/`PDRK`, `SPKG`, `LINKDATA`, Gust GZ), Capcom (`KPKA`/`SDF`/`OCIO`, `MTARC`/`MTSPK`),
//! Hello Games (`HGPAK`/`NVB`), PlatinumGames (`PKZ`/`PGDAT`/`PGSO`), Game Freak (`GFPAK`, `ONEPACK`/Trinity),
//! Silicon Studio (`TFXO`), Retro Studios (`RFRM`/`SNVN`/LZSS8), Next Level Games (`NLG` rev 1 `HSOG` & rev 4 `.dict`/`.patch`).

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};

use memchr::memmem;
use polar_core::romfs::{ReadAt, RomFs};
use polar_core::{PolarError, Result};

use crate::formats::glslc::glslc_shaders;
use crate::formats::{
    lz4_decompress_block, raw_deflate_decompress, zlib_decompress, zlib_decompress_one, zlib_peek,
    zstd_decompress, zstd_peek, ScanContext,
};
use crate::key::{
    be_u32, be_u64, check, field_u16, field_u32, field_u64, glslc_stage, le_i32, le_u16, le_u32,
    le_u64, nvn2_ctl, nvn2_stage, span, sph_stage, ShaderItem, Shaders, CS_MAGIC, CTL_MAGIC,
    GFX_MAGIC, GLSLC_MAGIC,
};
use crate::scanner::scan_blob;

// ============================================================================
// Koei Tecmo (IDRK / PDRK / KTGL / SPKG / LINKDATA / Gust GZ)
// ============================================================================

pub const IDRK: &[u8; 8] = b"IDRK0000";
pub const PDRK: &[u8; 8] = b"PDRK0000";
pub const G2S: &[u8; 8] = b"_S2G3000";
pub const SPKG: &[u8; 4] = b"SPKG";

/// One entry in a Koei Tecmo RDB/FDATA file: `(data_start, data_end, flags, raw_size)`.
#[derive(Debug, Clone, Copy)]
pub struct IdrkEntry {
    pub start: u64,
    pub end: u64,
    pub flags: u32,
    pub raw_size: u64,
}

/// Iterate `IDRK0000` entries across `reader` using chunked scanning (safe for 3.8 GiB RDB files).
pub fn idrk_entries(reader: &dyn ReadAt) -> Result<Vec<IdrkEntry>> {
    let total = reader.len();
    let mut out = Vec::new();
    let mut o = 0u64;
    let finder = memmem::Finder::new(IDRK);
    while o + 0x30 <= total {
        let hdr = reader.read_range(o, 0x30)?;
        if &hdr[..8] != IDRK {
            // Search forward in chunks for the next IDRK0000 marker.
            let mut found = None;
            let mut cur = o;
            while cur < total {
                let win_len = ((total - cur).min(4 << 20)) as usize;
                let buf = reader.read_range(cur, win_len)?;
                if let Some(rel) = finder.find(&buf) {
                    found = Some(cur + rel as u64);
                    break;
                }
                if cur + (win_len as u64) >= total {
                    break;
                }
                cur += (win_len - 7) as u64;
            }
            let Some(next_o) = found else {
                break;
            };
            o = next_o;
            continue;
        }
        let esz = le_u64(&hdr, 8).unwrap_or(0);
        let csz = le_u64(&hdr, 16).unwrap_or(0);
        let raw_size = le_u64(&hdr, 0x18).unwrap_or(0);
        let flags = le_u32(&hdr, 0x2c).unwrap_or(0);
        if esz < 0x30 || csz > esz || o.checked_add(esz).is_none_or(|e| e > total) {
            break;
        }
        out.push(IdrkEntry {
            start: o + esz - csz,
            end: o + esz,
            flags,
            raw_size,
        });
        o += esz;
    }
    Ok(out)
}

/// Decode an `IDRK` entry's payload, optionally peeking only `head` bytes or streaming into `sink`.
pub fn idrk_data(
    reader: &dyn ReadAt,
    entry: IdrkEntry,
    head: Option<usize>,
    mut sink: Option<&mut dyn Write>,
) -> Result<Vec<u8>> {
    let new_fmt = (entry.flags & 0x40_0000) != 0;
    let lz4b = (entry.flags & 0x50_0000) == 0x50_0000;
    if (entry.flags & 0x50_0000) == 0 {
        let len = (entry.end - entry.start) as usize;
        let want = head.map_or(len, |h| len.min(h));
        let data = reader.read_range(entry.start, want)?;
        if let Some(ref mut w) = sink {
            w.write_all(&data)
                .map_err(|e| PolarError::io("IDRK spool write", e))?;
            return Ok(Vec::new());
        }
        return Ok(data);
    }

    let mut a = entry.start;
    let b = entry.end;
    let mut out = Vec::new();
    while a + 4 <= b {
        let cs = if new_fmt {
            if a + 10 > b {
                break;
            }
            let h = reader.read_range(a, 10)?;
            a += 10;
            le_u16(&h, 0).unwrap_or(0) as usize
        } else {
            let h = reader.read_range(a, 4)?;
            a += 4;
            le_u32(&h, 0).unwrap_or(0) as usize
        };
        if cs == 0 || a + cs as u64 > b {
            break;
        }
        let chunk_bytes = if let Some(h) = head {
            if lz4b {
                let raw = reader.read_range(a, cs)?;
                let dec = lz4_decompress_block(&raw, 0x4000, None, "IDRK LZ4")?;
                return Ok(dec[..dec.len().min(h)].to_vec());
            }
            let raw = reader.read_range(a, cs.min(1024))?;
            return Ok(zlib_peek(&raw, h).unwrap_or_default());
        } else if lz4b {
            let raw = reader.read_range(a, cs)?;
            lz4_decompress_block(&raw, 0x4000, None, "IDRK LZ4")?
        } else {
            let raw = reader.read_range(a, cs)?;
            zlib_decompress(&raw, "IDRK zlib")?
        };
        if let Some(ref mut w) = sink {
            w.write_all(&chunk_bytes)
                .map_err(|e| PolarError::io("IDRK spool write", e))?;
        } else {
            out.extend_from_slice(&chunk_bytes);
        }
        a += cs as u64;
    }
    Ok(out)
}

/// Scan an `IDRK`/`PDRK` file for `_S2G` and `_DOK` containers holding GLSLC outputs,
/// spooling entries larger than `ctx.spool_bytes` through a temporary file.
pub fn idrk_shaders(
    ctx: &ScanContext,
    reader: &dyn ReadAt,
    label: &str,
    out: &mut Shaders,
) -> Result<()> {
    for entry in idrk_entries(reader)? {
        ctx.cancel.check()?;
        let head = idrk_data(reader, entry, Some(4), None)?;
        if head.as_slice() != b"_S2G" && head.as_slice() != b"_DOK" {
            continue;
        }
        let where_s = format!("{label}#IDRK@{:#x}", entry.start);
        if entry.raw_size > ctx.spool_bytes as u64 && (entry.flags & 0x50_0000) != 0 {
            let mut tmp =
                tempfile::tempfile().map_err(|e| PolarError::io("IDRK spool tempfile", e))?;
            idrk_data(reader, entry, None, Some(&mut tmp))?;
            tmp.flush()
                .map_err(|e| PolarError::io("IDRK spool flush", e))?;
            let len = tmp
                .seek(SeekFrom::End(0))
                .map_err(|e| PolarError::io("IDRK spool seek", e))? as usize;
            if len > 0 {
                tmp.seek(SeekFrom::Start(0))
                    .map_err(|e| PolarError::io("IDRK spool seek", e))?;
                let mut buf = Vec::with_capacity(len);
                tmp.read_to_end(&mut buf)
                    .map_err(|e| PolarError::io("IDRK spool read", e))?;
                let items = glslc_shaders(&buf, &where_s, false, &[], None, None)?;
                out.extend_items(items)?;
            }
        } else {
            let data = idrk_data(reader, entry, None, None)?;
            let items = glslc_shaders(&data, &where_s, false, &[], None, None)?;
            out.extend_items(items)?;
        }
    }
    Ok(())
}

/// Koei Tecmo's older chunked zlib (`Fire Emblem: Three Houses`, `Pokopia`).
pub fn kt_gz(d: &[u8]) -> Option<Vec<u8>> {
    if d.len() < 16 {
        return None;
    }
    let cs = le_u32(d, 0)? as usize;
    let n = le_u32(d, 4)? as usize;
    let tot = le_u32(d, 8)? as usize;
    if cs < 0x10000
        || (cs & (cs - 1)) != 0
        || n == 0
        || n != tot.div_ceil(cs)
        || 12usize.checked_add(4 * n)? > d.len()
    {
        return None;
    }
    let mut o = (12 + 4 * n + 0x7f) & !0x7f;
    let mut out = Vec::with_capacity(tot.min(64 << 20));
    for i in 0..n {
        let s = le_u32(d, 12 + 4 * i)? as usize;
        if o.checked_add(s)? > d.len() {
            return None;
        }
        let want = cs.min(tot.saturating_sub(i * cs));
        if s == want {
            out.extend_from_slice(&d[o..o + s]);
        } else {
            let ln = le_u32(d, o)? as usize;
            let raw = d.get(o + 4..o + 4 + ln)?;
            let dec = zlib_decompress(raw, "kt_gz").ok()?;
            out.extend_from_slice(&dec);
        }
        o = (o + s + 0x7f) & !0x7f;
    }
    Some(out)
}

/// Gust's chunked zlib (`Atelier Ryza DX`: `u32 stored_len + zlib stream`, terminated by `0`).
pub fn gust_gz(d: &[u8]) -> Option<Vec<u8>> {
    let mut o = 0usize;
    let mut out = Vec::new();
    while o + 4 <= d.len() {
        let n = le_u32(d, o)? as usize;
        o += 4;
        if n == 0 {
            return if !out.is_empty() && o == d.len() {
                Some(out)
            } else {
                None
            };
        }
        if o.checked_add(n)? > d.len() || d[o] != 0x78 {
            return None;
        }
        let (dec, consumed) = zlib_decompress_one(&d[o..o + n], 64 << 20)?;
        if consumed != n {
            return None;
        }
        out.extend_from_slice(&dec);
        o += n;
    }
    None
}

/// Scan a Koei Tecmo `SPKG` or `LINKDATA` entry for GLSLC outputs and SARC/BNSH blobs.
pub fn kt_shaders(ctx: &ScanContext, d: &[u8], label: &str, out: &mut Shaders) -> Result<()> {
    let owned;
    let buf: &[u8] = if let Some(z) = kt_gz(d) {
        owned = z;
        &owned
    } else {
        d
    };
    if memmem::find(buf, &GLSLC_MAGIC).is_some() {
        out.extend_items(glslc_shaders(buf, label, false, &[], None, None)?)?;
    }
    if buf.get(..4) == Some(b"SARC") || memmem::find(buf, b"BNSH\0\0\0\0").is_some() {
        scan_blob(ctx, buf, label, out, 0, None, None)?;
    }
    Ok(())
}

/// Resolve the `.IDX` / `DATA0.bin` index path beside a `LINKDATA` archive inside `romfs`.
pub fn linkdata_index(romfs: &RomFs, rel: &str) -> Option<String> {
    let (dir, name) = match rel.rsplit_once('/') {
        Some((d, n)) => (Some(d), n),
        None => (None, rel),
    };
    let idx_name = if name == "DATA1.bin" {
        "DATA0.bin".to_owned()
    } else {
        let mid = name
            .strip_prefix("LD_")
            .and_then(|s| s.strip_suffix(".BIN"))?;
        format!("LI_{mid}.IDX")
    };
    let idx_rel = match dir {
        Some(d) => format!("{d}/{idx_name}"),
        None => idx_name,
    };
    if romfs.exists(&idx_rel) {
        Some(idx_rel)
    } else {
        None
    }
}

/// Scan a range `[lo, hi)` of `LINKDATA` entries.
pub fn linkdata_shaders(
    ctx: &ScanContext,
    romfs: &RomFs,
    rel: &str,
    lo: usize,
    hi: usize,
    out: &mut Shaders,
) -> Result<()> {
    let idx_rel = linkdata_index(romfs, rel).ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "{rel}: the LINKDATA index its scan jobs were planned from is gone"
        ))
    })?;
    let idx = romfs.read_bytes(&idx_rel)?;
    let fh = romfs.open_file(rel)?;
    for i in lo..hi {
        ctx.cancel.check()?;
        let base = i * 32;
        let off = field_u64(&idx, base, rel)?;
        let n = field_u64(&idx, base + 8, rel)? as usize;
        let stored = field_u64(&idx, base + 16, rel)? as usize;
        let comp = field_u64(&idx, base + 24, rel)?;
        if n > 0 {
            let take = if comp != 0 { stored } else { n };
            let slice = fh.read_range(off, take)?;
            kt_shaders(ctx, &slice, &format!("/{rel}#{i}"), out)?;
        }
    }
    Ok(())
}

// ============================================================================
// Capcom RE Engine (KPKA / SDF / OCIO) & MT Framework (MTARC / MTSPK)
// ============================================================================

pub const KPKA: &[u8; 4] = b"KPKA";
pub const OCIO: &[u8; 4] = b"OCIO";
pub const KPKA_BLOCKS: u16 = 0x20;
pub const KPKA_IN_BLOCKS: u64 = 0x100_0000;
const SDF_STAGES: [&str; 6] = ["vs", "hs", "ds", "gs", "ps", "cs"];
const SDF_LAYOUTS: [(usize, usize, usize, usize); 3] = [
    (0x10, 0x108, 0, 8),
    (0x18, 0x110, 8, 0x58),
    (0x18, 0x110, 8, 0x60),
];

#[derive(Debug, Clone, Copy)]
pub struct KpkaEntry {
    pub path_hash: u64,
    pub offset: u64,
    pub stored_size: usize,
    pub size: usize,
    pub attr: u64,
}

#[derive(Debug, Clone)]
pub struct KpkaBlockTable {
    pub block_len: usize,
    pub blocks: Vec<(u64, usize)>,
}

pub fn kpka_entries(reader: &dyn ReadAt) -> Result<Option<Vec<KpkaEntry>>> {
    if reader.len() < 16 {
        return Ok(None);
    }
    let h = reader.read_range(0, 16)?;
    if &h[..4] != KPKA {
        return Ok(None);
    }
    let ver = h[4];
    let feat = le_u16(&h, 6).unwrap_or(0);
    let n = le_u32(&h, 8).unwrap_or(0) as usize;
    if ver != 4 || (feat & !KPKA_BLOCKS) != 0 {
        return Err(PolarError::InvalidInput(format!(
            "{}: PAK version {ver}, features {feat:#x}: only version 4 with a plain entry table, or with a block table (0x20), is known",
            reader.label()
        )));
    }
    let t = reader.read_range(16, 0x30 * n)?;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let o = 0x30 * i;
        out.push(KpkaEntry {
            path_hash: le_u64(&t, o).unwrap_or(0),
            offset: le_u64(&t, o + 8).unwrap_or(0),
            stored_size: le_u64(&t, o + 16).unwrap_or(0) as usize,
            size: le_u64(&t, o + 24).unwrap_or(0) as usize,
            attr: le_u64(&t, o + 32).unwrap_or(0),
        });
    }
    Ok(Some(out))
}

pub fn kpka_blocks(reader: &dyn ReadAt) -> Result<Option<KpkaBlockTable>> {
    if reader.len() < 16 {
        return Ok(None);
    }
    let h = reader.read_range(0, 16)?;
    if &h[..4] != KPKA || (le_u16(&h, 6).unwrap_or(0) & KPKA_BLOCKS) == 0 {
        return Ok(None);
    }
    let n = le_u32(&h, 8).unwrap_or(0) as u64;
    let tbl_off = 16 + 0x30 * n;
    let bh = reader.read_range(tbl_off, 8)?;
    let bl = le_u32(&bh, 0).unwrap_or(0) as usize;
    let nb = le_u32(&bh, 4).unwrap_or(0) as usize;
    let raw = reader.read_range(tbl_off + 8, 8 * nb)?;
    let mut blocks = Vec::with_capacity(nb);
    for i in 0..nb {
        let b = le_u64(&raw, 8 * i).unwrap_or(0);
        blocks.push((b & ((1u64 << 42) - 1), (b >> 42) as usize));
    }
    Ok(Some(KpkaBlockTable {
        block_len: bl,
        blocks,
    }))
}

pub fn kpka_data(
    reader: &dyn ReadAt,
    e: KpkaEntry,
    head: Option<usize>,
    blocks: Option<&KpkaBlockTable>,
) -> Result<Vec<u8>> {
    if (e.attr & KPKA_IN_BLOCKS) != 0 {
        let bt = blocks.ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "PAK entry {:016x}: its data is in blocks, but its PAK has no block table",
                e.path_hash
            ))
        })?;
        if (e.attr & 0xf) != 0 {
            return Err(PolarError::InvalidInput(format!(
                "PAK entry {:016x}: compression {} inside blocks is not known",
                e.path_hash,
                e.attr & 0xf
            )));
        }
        let want = head.map_or(e.size, |h| h.min(e.size));
        let mut out = Vec::with_capacity(want);
        let mut i = e.offset as usize;
        while out.len() < want {
            let &(off, n) = bt.blocks.get(i).ok_or_else(|| {
                PolarError::InvalidInput(format!(
                    "PAK entry {:016x}: block {i} is past the block table ({} blocks)",
                    e.path_hash,
                    bt.blocks.len()
                ))
            })?;
            let raw = reader.read_range(off, n)?;
            if n == bt.block_len {
                out.extend_from_slice(&raw);
            } else {
                out.extend_from_slice(&zstd_decompress(&raw, "KPKA block")?);
            }
            i += 1;
        }
        out.truncate(want);
        return Ok(out);
    }

    let raw = reader.read_range(e.offset, e.stored_size)?;
    match e.attr & 0xf {
        0 => Ok(match head {
            Some(h) => raw[..raw.len().min(h)].to_vec(),
            None => raw,
        }),
        1 => raw_deflate_decompress(&raw, head, &format!("PAK entry {:016x}", e.path_hash)),
        2 => match head {
            Some(h) => Ok(zstd_peek(&raw, h).unwrap_or_default()),
            None => zstd_decompress(&raw, &format!("PAK entry {:016x}", e.path_hash)),
        },
        other => Err(PolarError::InvalidInput(format!(
            "PAK entry {:016x}: compression {other} is not known",
            e.path_hash
        ))),
    }
}

pub fn sdf_layout(d: &[u8], n: usize, label: &str) -> Result<(usize, usize, usize, usize)> {
    let fits = |lay: (usize, usize, usize, usize)| -> bool {
        let (base, size, _lens, at) = lay;
        if base
            .checked_add(size.saturating_mul(n))
            .is_none_or(|e| e > d.len())
        {
            return false;
        }
        let mut any_off = false;
        for i in 0..n {
            for s in 0..6usize {
                let Some(o) = le_u64(d, base + size * i + 0x10 + 8 * s).map(|v| v as usize) else {
                    return false;
                };
                if o == 0 {
                    continue;
                }
                any_off = true;
                if d.get(o.saturating_add(at)..o.saturating_add(at).saturating_add(4))
                    != Some(&CTL_MAGIC)
                {
                    return false;
                }
            }
        }
        any_off
    };
    let matching: Vec<_> = SDF_LAYOUTS.into_iter().filter(|&l| fits(l)).collect();
    if matching.len() != 1 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: the SDF entries fit {} of the {} known layouts",
            matching.len(),
            SDF_LAYOUTS.len()
        )));
    }
    Ok(matching[0])
}

pub fn sdf_shaders(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let ver = field_u16(d, 4, &format!("{label} SDF header"))?;
    let n = field_u16(d, 6, &format!("{label} SDF header"))? as usize;
    let mut out = Vec::new();
    if ver == 0 && n == 0 {
        return Ok(out);
    }
    if ver != 1 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: SDF version {ver}"
        )));
    }
    if n == 0 {
        return Ok(out);
    }
    let (base, size, lens, at) = sdf_layout(d, n, label)?;
    for i in 0..n {
        for (si, &stage_slot) in SDF_STAGES.iter().enumerate() {
            let o = field_u64(
                d,
                base + size * i + 0x10 + 8 * si,
                &format!("{label} SDF entry {i}"),
            )? as usize;
            if o == 0 {
                continue;
            }
            let w = format!("{label} SDF entry {i} {stage_slot}");
            let nctl = field_u32(d, o + lens, &w)? as usize;
            let ncode = field_u32(d, o + lens + 4, &w)? as usize;
            let b = span(d, o + at, nctl + ncode, &w)?;
            let ctl = &b[..nctl];
            let code = &b[nctl..];
            let mut st = stage_slot;
            let mut why = check(st, ctl, code).map(str::to_owned);
            if why.is_none() && nvn2_ctl(ctl) {
                let got = nvn2_stage(ctl, code);
                if got == Some(st) || (st == "hs" && got == Some("ms")) {
                    if let Some(g) = got {
                        st = g;
                    }
                } else {
                    why = Some(format!("the stage ({got:?}) does not match the entry slot"));
                }
            } else if why.is_none() && st != "cs" && sph_stage(code) != Some(st) {
                why = Some("the SPH stage does not match the entry slot".to_owned());
            }
            if let Some(w_msg) = why {
                return Err(PolarError::InvalidInput(format!(
                    "{label} SDF entry {i} {st}: {w_msg}"
                )));
            }
            out.push(ShaderItem {
                where_label: format!("{label}#SDF#var{i}"),
                stage: st,
                ctl: ctl.to_vec(),
                code: code.to_vec(),
            });
        }
    }
    Ok(out)
}

pub fn ocio_shaders(ctx: &ScanContext, d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    let mut other = 0usize;
    for c in memmem::find_iter(d, &CTL_MAGIC) {
        let mut matched = None;
        for hl in [0x58usize, 0x60usize] {
            if c < hl {
                continue;
            }
            let nctl = le_u32(d, c - hl + 8).unwrap_or(0) as usize;
            let ncode = le_u32(d, c - hl + 12).unwrap_or(0) as usize;
            if nctl == 0 {
                continue;
            }
            let Some(ctl) = d.get(c..c.saturating_add(nctl)) else {
                continue;
            };
            let Some(code) = d.get(c + nctl..c + nctl + ncode) else {
                continue;
            };
            if !nvn2_ctl(ctl) || le_u32(ctl, 0x44).map(|v| v as usize) == Some(ncode) {
                matched = Some((hl, ctl, code));
                break;
            }
        }
        let Some((hl, ctl, code)) = matched else {
            continue;
        };
        if !nvn2_ctl(ctl) {
            other += 1;
            continue;
        }
        let st = nvn2_stage(ctl, code).ok_or_else(|| {
            PolarError::InvalidInput(format!("{label} OCIO record @{:#x}: unknown stage", c - hl))
        })?;
        if let Some(why) = check(st, ctl, code) {
            return Err(PolarError::InvalidInput(format!(
                "{label} OCIO record @{:#x} {st}: {why}",
                c - hl
            )));
        }
        out.push(ShaderItem {
            where_label: format!("{label}#OCIO@{:x}", c - hl),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
    }
    if other > 0 {
        let _ = ctx.log.emit_red(&format!(
            "{label}: {other} control sections of a GPU other than NVN2 in an OCIO file are left out (no such file has been read yet)"
        ));
    }
    Ok(out)
}

pub fn kpka_shaders(
    ctx: &ScanContext,
    reader: &dyn ReadAt,
    rel: &str,
    ents: &[KpkaEntry],
    out: &mut Shaders,
) -> Result<()> {
    let blocks = kpka_blocks(reader)?;
    for &e in ents {
        ctx.cancel.check()?;
        if e.size < 0x10 {
            continue;
        }
        let head = kpka_data(reader, e, Some(4), blocks.as_ref())?;
        if head.as_slice() == b"SDF\0" {
            let full = kpka_data(reader, e, None, blocks.as_ref())?;
            out.extend_items(sdf_shaders(&full, &format!("/{rel}#{:016x}", e.path_hash))?)?;
        } else if head.as_slice() == OCIO {
            let full = kpka_data(reader, e, None, blocks.as_ref())?;
            out.extend_items(ocio_shaders(
                ctx,
                &full,
                &format!("/{rel}#{:016x}", e.path_hash),
            )?)?;
        }
    }
    Ok(())
}

pub const MTARC: &[u8; 4] = b"ARC\0";
pub const MTSPK: &[u8; 4] = b"SPK\0";

pub fn mtarc_members(d: &[u8], label: &str) -> Result<Vec<(String, Vec<u8>)>> {
    let ver = field_u16(d, 4, label)?;
    let n = field_u16(d, 6, label)? as usize;
    if ver != 7 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: ARC version {ver}: only version 7 is known"
        )));
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let o = 8 + 0x90 * i;
        let name_raw = span(d, o, 0x80, label)?;
        let nul = memchr::memchr(0, name_raw).unwrap_or(name_raw.len());
        let path: String = name_raw[..nul]
            .iter()
            .map(|&b| if b == b'\\' { '/' } else { char::from(b) })
            .collect();
        let csz = field_u32(d, o + 0x84, label)? as usize;
        let usz = (field_u32(d, o + 0x88, label)? & 0x1fff_ffff) as usize;
        let off = field_u32(d, o + 0x8c, label)? as usize;
        let raw = span(d, off, csz, &format!("{label}#{path}"))?;
        let data = if csz == usz {
            raw.to_vec()
        } else {
            zlib_decompress(raw, &format!("{label}#{path}"))?
        };
        if data.len() != usz {
            return Err(PolarError::InvalidInput(format!(
                "{label}#{path}: {:#x} bytes, the entry says {usz:#x}",
                data.len()
            )));
        }
        out.push((path, data));
    }
    Ok(out)
}

pub fn mtspk_shaders(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    let mut end: Option<usize> = None;
    let mut scan_from = 0usize;
    while let Some(rel) = memmem::find(&d[scan_from..], &CTL_MAGIC) {
        let c = scan_from + rel;
        let nctl = field_u32(d, c + 0x20, &format!("{label} SPK"))? as usize;
        let ncode = field_u32(d, c + 0x704, &format!("{label} SPK"))? as usize;
        if ncode > c {
            return Err(PolarError::InvalidInput(format!(
                "{label} SPK control section @{c:#x}: its code area does not end right before it"
            )));
        }
        let a = c - ncode;
        if d.get(a..a + 4) != Some(&GFX_MAGIC) || end.is_some_and(|e| a != e) {
            return Err(PolarError::InvalidInput(format!(
                "{label} SPK control section @{c:#x}: its code area does not end right before it"
            )));
        }
        let ctl = span(d, c, nctl, &format!("{label} SPK"))?;
        let code = &d[a..c];
        let st = sph_stage(code).ok_or_else(|| {
            PolarError::InvalidInput(format!("{label} SPK @{a:#x}: no stage in the SPH"))
        })?;
        if let Some(why) = check(st, ctl, code) {
            return Err(PolarError::InvalidInput(format!(
                "{label} SPK @{a:#x}: {why}"
            )));
        }
        out.push(ShaderItem {
            where_label: format!("{label}#MTSPK@{a:#x}"),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
        let next_end = c + nctl;
        end = Some(next_end);
        scan_from = next_end;
    }
    if end != Some(d.len()) {
        return Err(PolarError::InvalidInput(format!(
            "{label} SPK: the last shader ends at {end:?}, not at the end of the package ({:#x})",
            d.len()
        )));
    }
    Ok(out)
}

pub fn mtarc_shaders(d: &[u8], label: &str, out: &mut Shaders) -> Result<()> {
    for (path, m) in mtarc_members(d, label)? {
        if m.get(..4) == Some(MTSPK) {
            out.extend_items(mtspk_shaders(&m, &format!("{label}#{path}"))?)?;
        }
    }
    Ok(())
}

// ============================================================================
// Hello Games HGPAK / NVB (No Man's Sky)
// ============================================================================

pub const HGPAK: &[u8; 8] = b"HGPAK\0\0\0";
pub const HGPAK_CHUNK: usize = 0x20000;

pub fn nvb_shaders(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    for c in memmem::find_iter(d, &CTL_MAGIC) {
        if c + 0x708 > d.len() {
            continue;
        }
        let nctl = le_u32(d, c + 0x20).unwrap_or(0) as usize;
        let ncode = le_u32(d, c + 0x704).unwrap_or(0) as usize;
        if !(0x760..=0x880).contains(&nctl) || ncode == 0 || c + nctl > d.len() {
            continue;
        }
        let tail = &d[c + nctl..];
        let g1 = memmem::find(tail, &GFX_MAGIC);
        let g2 = memmem::find(tail, &CS_MAGIC);
        let rel_k = match (g1, g2) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let Some(rel_k) = rel_k else {
            continue;
        };
        let k = c + nctl + rel_k;
        if k.checked_add(ncode).is_none_or(|e| e > d.len()) {
            continue;
        }
        let ctl = &d[c..c + nctl];
        let code = &d[k..k + ncode];
        let st = glslc_stage(ctl, code).ok_or_else(|| {
            PolarError::InvalidInput(format!("{label}: control section @{c:#x}: unknown stage"))
        })?;
        if let Some(why) = check(st, ctl, code) {
            return Err(PolarError::InvalidInput(format!(
                "{label}: control section @{c:#x}: {why}"
            )));
        }
        out.push(ShaderItem {
            where_label: format!("{label}#NVB@{c:#x}"),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
    }
    Ok(out)
}

pub fn hgpak_shaders(
    ctx: &ScanContext,
    reader: &dyn ReadAt,
    rel: &str,
    out: &mut Shaders,
) -> Result<()> {
    if reader.len() < 0x30 {
        return Ok(());
    }
    let h = reader.read_range(0, 0x30)?;
    if &h[..8] != HGPAK {
        return Ok(());
    }
    let ver = le_u64(&h, 8).unwrap_or(0);
    let nfiles = le_u64(&h, 16).unwrap_or(0) as usize;
    let nchunks = le_u64(&h, 24).unwrap_or(0) as usize;
    let compressed = h[32] != 0;
    let dataoff = le_u64(&h, 40).unwrap_or(0);
    if ver != 2 {
        return Err(PolarError::InvalidInput(format!(
            "/{rel}: HGPAK version {ver}"
        )));
    }
    let tab = reader.read_range(0, dataoff as usize)?;
    let mut ents = Vec::with_capacity(nfiles);
    for i in 0..nfiles {
        let base = 0x30 + 0x20 * i;
        let off = field_u64(&tab, base + 16, rel)?;
        let sz = field_u64(&tab, base + 24, rel)?;
        ents.push((off, sz));
    }
    if ents.is_empty() || ents[0].1 < 2 {
        return Ok(());
    }
    let moff = ents[0].0.saturating_sub(dataoff);
    let msize = ents[0].1 as usize;

    let mut chunk_where: Vec<(u64, usize)> = Vec::new();
    let mut decoded_chunks: HashMap<usize, Vec<u8>> = HashMap::new();
    if compressed {
        let mut at = dataoff;
        for i in 0..nchunks {
            let s = field_u64(&tab, 0x30 + 0x20 * nfiles + 8 * i, rel)? as usize;
            chunk_where.push((at, s));
            at += ((s + 15) & !15) as u64;
        }
    }

    let mut read_part = |off: u64, n: usize| -> Result<Vec<u8>> {
        if !compressed {
            return reader.read_range(dataoff + off, n);
        }
        if n == 0 {
            return Ok(Vec::new());
        }
        let first = (off as usize) / HGPAK_CHUNK;
        let last = ((off as usize) + n - 1) / HGPAK_CHUNK;
        let mut buf = Vec::with_capacity(n);
        for ci in first..=last {
            if let std::collections::hash_map::Entry::Vacant(e) = decoded_chunks.entry(ci) {
                let &(pos, csz) = chunk_where.get(ci).ok_or_else(|| {
                    PolarError::InvalidInput(format!("/{rel}: HGPAK chunk {ci} out of bounds"))
                })?;
                let comp = reader.read_range(pos, csz)?;
                let dec = if comp.len() == HGPAK_CHUNK {
                    comp
                } else {
                    ctx.oodle.decode(&comp, HGPAK_CHUNK)?
                };
                e.insert(dec);
            }
            if let Some(chunk) = decoded_chunks.get(&ci) {
                let lo = if ci == first {
                    (off as usize) - ci * HGPAK_CHUNK
                } else {
                    0
                };
                let hi = if ci == last {
                    (off as usize) + n - ci * HGPAK_CHUNK
                } else {
                    HGPAK_CHUNK
                };
                buf.extend_from_slice(&chunk[lo..hi]);
            }
        }
        Ok(buf)
    };

    let manifest = read_part(moff, msize)?;
    let trimmed = manifest
        .strip_suffix(b"\r\n")
        .or_else(|| manifest.strip_suffix(b"\n"))
        .unwrap_or(&manifest);
    let names: Vec<&[u8]> = trimmed
        .split(|&b| b == b'\n')
        .map(|s| s.strip_suffix(b"\r").unwrap_or(s))
        .collect();
    let max_data = if compressed {
        (nchunks * HGPAK_CHUNK) as u64
    } else {
        reader.len().saturating_sub(dataoff)
    };
    for (i, name_b) in names.iter().enumerate() {
        if !name_b.ends_with(b".nvb") {
            continue;
        }
        ctx.cancel.check()?;
        let name = String::from_utf8_lossy(name_b);
        let Some(&(abs_off, size)) = ents.get(i + 1) else {
            return Err(PolarError::InvalidInput(format!(
                "/{rel}/{name}: a file outside the pak data"
            )));
        };
        let off = abs_off.saturating_sub(dataoff);
        if off == 0 || size == 0 || off.saturating_add(size) > max_data {
            return Err(PolarError::InvalidInput(format!(
                "/{rel}/{name}: a file outside the pak data"
            )));
        }
        let d = read_part(off, size as usize)?;
        out.extend_items(nvb_shaders(&d, &format!("/{rel}/{name}"))?)?;
    }
    Ok(())
}

// ============================================================================
// PlatinumGames (PKZ / PGDAT / PGSO / pg_sized_shader)
// ============================================================================

pub const PKZL: &[u8; 4] = b"pkzl";
pub const PGDAT: &[u8; 4] = b"DAT\0";

#[derive(Debug, Clone)]
pub struct PkzEntry {
    pub name: String,
    pub compression: String,
    pub offset: u64,
    pub stored_size: usize,
    pub size: usize,
}

pub fn pkz_entries(reader: &dyn ReadAt) -> Result<Option<Vec<PkzEntry>>> {
    if reader.len() < 0x20 {
        return Ok(None);
    }
    let h = reader.read_range(0, 0x20)?;
    if &h[..4] != PKZL {
        return Ok(None);
    }
    let ver = le_u32(&h, 4).unwrap_or(0);
    let n = le_u32(&h, 16).unwrap_or(0) as usize;
    let eo = le_u32(&h, 20).unwrap_or(0) as u64;
    let nl = le_u32(&h, 24).unwrap_or(0) as usize;
    if ver != 0x10000 && ver != 0x20000 {
        return Err(PolarError::InvalidInput(format!(
            "{}: PKZ version {ver:#x}: only 0x10000 and 0x20000 are known",
            reader.label()
        )));
    }
    let t = reader.read_range(eo, 0x20 * n + nl)?;
    let read_name = |o: usize| -> String {
        let s = t.get(0x20 * n + o..).unwrap_or(&[]);
        let z = memchr::memchr(0, s).unwrap_or(s.len());
        String::from_utf8_lossy(&s[..z]).into_owned()
    };
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let base = 0x20 * i;
        let a = le_u32(&t, base).unwrap_or(0) as usize;
        let c = le_u32(&t, base + 4).unwrap_or(0) as usize;
        let usz = le_u64(&t, base + 8).unwrap_or(0) as usize;
        let off = le_u64(&t, base + 16).unwrap_or(0);
        let csz = le_u64(&t, base + 24).unwrap_or(0) as usize;
        out.push(PkzEntry {
            name: read_name(a),
            compression: read_name(c),
            offset: off,
            stored_size: csz,
            size: usz,
        });
    }
    Ok(Some(out))
}

pub fn pkz_shaders(
    ctx: &ScanContext,
    reader: &dyn ReadAt,
    rel: &str,
    ents: &[PkzEntry],
    out: &mut Shaders,
) -> Result<()> {
    for e in ents {
        ctx.cancel.check()?;
        let c = reader.read_range(e.offset, e.stored_size)?;
        let d = match e.compression.as_str() {
            "None" => c,
            "OodleKraken" => ctx.oodle.decode(&c, e.size)?,
            "ZStandard" => zstd_decompress(&c, &format!("/{rel}/{}", e.name))?,
            other => {
                return Err(PolarError::InvalidInput(format!(
                    "/{rel}/{}: compression {other:?} is not known",
                    e.name
                )))
            }
        };
        if d.len() != e.size {
            return Err(PolarError::InvalidInput(format!(
                "/{rel}/{}: {} bytes decoded, the entry says {}",
                e.name,
                d.len(),
                e.size
            )));
        }
        scan_blob(ctx, &d, &format!("/{rel}/{}", e.name), out, 0, None, None)?;
    }
    Ok(())
}

pub fn pgdat_members(d: &[u8]) -> Option<Vec<(String, &[u8])>> {
    if d.len() < 0x1c || &d[..4] != PGDAT {
        return None;
    }
    let n = le_u32(d, 4)? as usize;
    let ot = le_u32(d, 8)? as usize;
    let nt = le_u32(d, 16)? as usize;
    let st = le_u32(d, 20)? as usize;
    if n == 0 {
        return Some(Vec::new());
    }
    if ot.checked_add(4 * n)? > d.len()
        || st.checked_add(4 * n)? > d.len()
        || nt.checked_add(4)? > d.len()
    {
        return None;
    }
    let w = le_u32(d, nt)? as usize;
    if nt.checked_add(4)?.checked_add(w.checked_mul(n)?)? > d.len() {
        return None;
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let o = le_u32(d, ot + 4 * i)? as usize;
        let s = le_u32(d, st + 4 * i)? as usize;
        let slice = d.get(o..o.checked_add(s)?)?;
        let raw_nm = &d[nt + 4 + w * i..nt + 4 + w * (i + 1)];
        let z = memchr::memchr(0, raw_nm).unwrap_or(raw_nm.len());
        let nm = String::from_utf8_lossy(&raw_nm[..z]).into_owned();
        out.push((nm, slice));
    }
    Some(out)
}

pub fn pg_stage(magic: &[u8]) -> Option<&'static str> {
    match magic {
        b"VSO\0" => Some("vs"),
        b"HSO\0" => Some("hs"),
        b"DSO\0" => Some("ds"),
        b"GSO\0" => Some("gs"),
        b"PSO\0" => Some("ps"),
        b"CSO\0" => Some("cs"),
        _ => None,
    }
}

pub fn pg_shader(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let st = pg_stage(d.get(..4).unwrap_or(&[])).ok_or_else(|| {
        PolarError::InvalidInput(format!("{label}: not a PlatinumGames shader object"))
    })?;
    let nctl = field_u32(d, 8, label)? as usize;
    let octl = field_u32(d, 12, label)? as usize;
    let ncode = field_u32(d, 16, label)? as usize;
    let ocode = field_u32(d, 20, label)? as usize;
    let ctl = span(d, octl, nctl, &format!("{label}: shader object sections"))?;
    let code = span(d, ocode, ncode, &format!("{label}: shader object sections"))?;
    let mut why = check(st, ctl, code).map(str::to_owned);
    if why.is_none() && st != "cs" && sph_stage(code) != Some(st) {
        why = Some(format!(
            "the SPH stage {:?} does not match the object's magic",
            sph_stage(code)
        ));
    }
    if let Some(w) = why {
        return Err(PolarError::InvalidInput(format!("{label} ({st}): {w}")));
    }
    Ok(vec![ShaderItem {
        where_label: format!("{label}#PGSO"),
        stage: st,
        ctl: ctl.to_vec(),
        code: code.to_vec(),
    }])
}

pub fn pg_sized_shader(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    if d.len() < 12 {
        return Ok(Vec::new());
    }
    let prefix = le_u32(d, 0).unwrap_or(0) as usize;
    if prefix < 4 || (prefix & 3) != 0 || prefix + 8 > d.len() {
        return Ok(Vec::new());
    }
    let ncode = le_u32(d, prefix).unwrap_or(0) as usize;
    let codeoff = prefix + 4;
    let Some(ctlsize) = codeoff.checked_add(ncode) else {
        return Ok(Vec::new());
    };
    if ncode < 0x80
        || ctlsize + 4 > d.len()
        || !matches!(d.get(codeoff..codeoff + 4), Some(m) if m == GFX_MAGIC || m == CS_MAGIC)
    {
        return Ok(Vec::new());
    }
    let nctl = le_u32(d, ctlsize).unwrap_or(0) as usize;
    let ctloff = ctlsize + 4;
    if nctl < 0x760
        || ctloff.checked_add(nctl) != Some(d.len())
        || d.get(ctloff..ctloff + 4) != Some(&CTL_MAGIC)
    {
        return Ok(Vec::new());
    }
    let ctl = &d[ctloff..];
    let code = &d[codeoff..ctlsize];
    let st = if code.get(..4) == Some(&CS_MAGIC) {
        Some("cs")
    } else {
        sph_stage(code)
    }
    .ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "{label}: binding-table shader has an unknown SPH stage"
        ))
    })?;
    if let Some(why) = check(st, ctl, code) {
        return Err(PolarError::InvalidInput(format!("{label} ({st}): {why}")));
    }
    Ok(vec![ShaderItem {
        where_label: format!("{label}#PGSO"),
        stage: st,
        ctl: ctl.to_vec(),
        code: code.to_vec(),
    }])
}

// ============================================================================
// Game Freak (GFPAK, Trinity ONEPACK) & Silicon Studio (TFXO)
// ============================================================================

pub const GFPAK: &[u8; 8] = b"GFLXPACK";
pub const TFXO: &[u8; 11] = b".tfxo file\0";
pub const ONEPACK: &[u8; 8] = b"ONEPACK\0";

pub fn gfpak_members(ctx: &ScanContext, d: &[u8], label: &str) -> Result<Vec<(String, Vec<u8>)>> {
    if d.get(8..12) != Some(&[0, 0x10, 0, 0]) {
        return Err(PolarError::InvalidInput(format!(
            "{label}: GFPAK version is not 0x1000"
        )));
    }
    let n = field_u32(d, 0x10, label)? as usize;
    let files = field_u64(d, 0x18, label)? as usize;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let base = files + 0x18 * i;
        let ct = field_u16(d, base + 2, label)?;
        let usz = field_u32(d, base + 4, label)? as usize;
        let csz = field_u32(d, base + 8, label)? as usize;
        let off = field_u64(d, base + 16, label)? as usize;
        let raw = span(d, off, csz, &format!("{label}#{i}"))?;
        let data = match ct {
            0 => raw.to_vec(),
            1 => zlib_decompress(raw, &format!("{label}#{i}"))?,
            2 => lz4_decompress_block(raw, usz, None, &format!("{label}#{i}"))?,
            3 => ctx.oodle.decode(raw, usz)?,
            other => {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: entry {i} has compression {other}, which this reader does not decode"
                )))
            }
        };
        if data.len() != usz {
            return Err(PolarError::InvalidInput(format!(
                "{label}#{i}: {:#x} bytes, the entry says {usz:#x}",
                data.len()
            )));
        }
        out.push((format!("#{i}"), data));
    }
    Ok(out)
}

pub fn tfxo_shaders(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    for a in memmem::find_iter(d, &CTL_MAGIC) {
        if a + 0x24 > d.len() {
            continue;
        }
        let n = le_u32(d, a + 0x20).unwrap_or(0) as usize;
        if !(0x760..=0x880).contains(&n) {
            continue;
        }
        let ctl = span(d, a, n, &format!("{label}: the control section at {a:#x}"))?;
        let ncode = field_u32(ctl, 0x704, label)? as usize;
        let code = d.get(a + n..a + n + ncode).unwrap_or(&[]);
        let st = if code.get(..4) == Some(&CS_MAGIC) {
            Some("cs")
        } else if code.get(..4) == Some(&GFX_MAGIC) {
            sph_stage(code)
        } else {
            None
        }
        .ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "{label}: the control section at {a:#x} is not followed by a code area"
            ))
        })?;
        if let Some(why) = check(st, ctl, code) {
            return Err(PolarError::InvalidInput(format!(
                "{label}: shader at {a:#x}: {why}"
            )));
        }
        out.push(ShaderItem {
            where_label: format!("{label}#TFXO@{a:#x}"),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
    }
    Ok(out)
}

/// Find `.tfxo file\0` zlib streams embedded inside a module image (`shader_split.py::tfxo_streams`).
pub fn tfxo_streams(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    for pos in memchr::memchr_iter(0x78, d) {
        let Some(&next) = d.get(pos + 1) else {
            break;
        };
        if !matches!(next, 0x01 | 0x5e | 0x9c | 0xda) {
            continue;
        }
        let probe = &d[pos..d.len().min(pos + 4096)];
        let Some(head) = zlib_peek(probe, TFXO.len()) else {
            continue;
        };
        if head.as_slice() != TFXO {
            continue;
        }
        if let Some((x, _)) = zlib_decompress_one(&d[pos..], 128 << 20) {
            out.extend(tfxo_shaders(&x, &format!("{label}@{pos:#x}"))?);
        }
    }
    Ok(out)
}

// FlatBuffers low-level helpers for Trinity (.trpfd / .trpfs)
pub fn fb_root(d: &[u8], at: usize) -> Option<usize> {
    at.checked_add(le_u32(d, at)? as usize)
}

pub fn fb_field(d: &[u8], t: usize, i: usize) -> Option<usize> {
    let rel = le_i32(d, t)?;
    let vt = usize::try_from(t as i64 - i64::from(rel)).ok()?;
    let vlen = le_u16(d, vt)? as usize;
    if 4 + 2 * i >= vlen {
        return None;
    }
    let off = le_u16(d, vt + 4 + 2 * i)? as usize;
    if off == 0 {
        None
    } else {
        t.checked_add(off)
    }
}

pub fn fb_vec(d: &[u8], t: usize, i: usize) -> (usize, usize) {
    let Some(p) = fb_field(d, t, i) else {
        return (0, 0);
    };
    let Some(rel) = le_u32(d, p).map(|v| v as usize) else {
        return (0, 0);
    };
    let Some(vp) = p.checked_add(rel) else {
        return (0, 0);
    };
    let Some(cnt) = le_u32(d, vp).map(|v| v as usize) else {
        return (0, 0);
    };
    (vp + 4, cnt)
}

pub fn fb_refs(d: &[u8], t: usize, i: usize) -> Vec<usize> {
    let (st, n) = fb_vec(d, t, i);
    let mut out = Vec::with_capacity(n);
    for k in 0..n {
        let pos = st + 4 * k;
        if let Some(rel) = le_u32(d, pos).map(|v| v as usize) {
            out.push(pos + rel);
        }
    }
    out
}

pub fn trinity_shaders(
    ctx: &ScanContext,
    d: &[u8],
    rel: &str,
    packs: &[(usize, String)],
    out: &mut Shaders,
) -> Result<()> {
    for (off, name) in packs {
        ctx.cancel.check()?;
        let pr = fb_root(d, *off).ok_or_else(|| {
            PolarError::InvalidInput(format!("/{rel}#{name}: invalid Trinity pack root"))
        })?;
        let hs = fb_vec(d, pr, 0);
        for (k, t) in fb_refs(d, pr, 1).into_iter().enumerate() {
            let comp = fb_field(d, t, 1)
                .and_then(|c| d.get(c).map(|&b| b as i8))
                .unwrap_or(0);
            let n = fb_field(d, t, 3).and_then(|ln| le_u64(d, ln)).unwrap_or(0) as usize;
            let (st, sz) = fb_vec(d, t, 4);
            let raw = span(d, st, sz, &format!("/{rel}#{name}"))?;
            let data = if comp == 3 {
                ctx.oodle.decode(raw, n)?
            } else if sz == n {
                raw.to_vec()
            } else {
                return Err(PolarError::InvalidInput(format!(
                    "/{rel}#{name}: file {k} has compression {comp} ({sz} -> {n} bytes), which is not known"
                )));
            };
            let fh = le_u64(d, hs.0 + 8 * k).unwrap_or(0);
            scan_blob(
                ctx,
                &data,
                &format!("/{rel}#{name}#{fh:016x}"),
                out,
                0,
                None,
                None,
            )?;
        }
    }
    Ok(())
}

// ============================================================================
// Retro Studios (RFRM / SNVN / retro_lzss8)
// ============================================================================

pub const RFRM: &[u8; 4] = b"RFRM";
pub const SNVN: &[u8; 4] = b"SNVN";

pub fn rfrm_is_le(d: &[u8], o: usize) -> bool {
    let le = le_u64(d, o + 4).unwrap_or(u64::MAX);
    let be = be_u64(d, o + 4).unwrap_or(u64::MAX);
    le < be
}

fn rfrm_u32(d: &[u8], o: usize, is_le: bool) -> Option<u32> {
    if is_le {
        le_u32(d, o)
    } else {
        be_u32(d, o)
    }
}

fn rfrm_u64(d: &[u8], o: usize, is_le: bool) -> Option<u64> {
    if is_le {
        le_u64(d, o)
    } else {
        be_u64(d, o)
    }
}

pub fn rfrm_chunk(d: &[u8], o: usize) -> Option<(&[u8], usize, usize, bool)> {
    let is_le = rfrm_is_le(d, o);
    let len = rfrm_u64(d, o + 4, is_le)? as usize;
    let start = o.checked_add(0x18)?;
    let end = start.checked_add(len)?;
    Some((d.get(o..o + 4)?, start, end, is_le))
}

pub type SnvnStagePair = (Vec<u8>, Vec<u8>);
pub type SnvnRecord = (usize, Vec<SnvnStagePair>);

pub fn snvn_records(
    d: &[u8],
    a: usize,
    b: usize,
    label: &str,
    is_le: bool,
) -> Result<Vec<SnvnRecord>> {
    let mut out = Vec::new();
    let end = b.min(d.len());
    let mut i = a.saturating_add(13);
    while i < end {
        let Some(rel) = memchr::memchr(0x78, &d[i..end]) else {
            break;
        };
        i += rel;
        let ncode = rfrm_u32(d, i - 13, is_le).unwrap_or(0) as usize;
        let nctl = rfrm_u32(d, i - 9, is_le).unwrap_or(0) as usize;
        let nz = rfrm_u32(d, i - 4, is_le).unwrap_or(0) as usize;
        if nctl == 0
            || !nctl.is_multiple_of(0x40)
            || nctl >= (1 << 20)
            || ncode >= (1 << 24)
            || nz == 0
            || nz > end - i
        {
            i += 1;
            continue;
        }
        let Some((y, consumed)) = zlib_decompress_one(&d[i..i + nz], ncode + nctl) else {
            i += 1;
            continue;
        };
        if consumed != nz || y.len() != ncode + nctl {
            i += 1;
            continue;
        }
        let mut stages = Vec::new();
        let mut k = 0usize;
        let mut c = ncode;
        while c < y.len() {
            if y.get(c..c + 4) != Some(&CTL_MAGIC) {
                return Err(PolarError::InvalidInput(format!(
                    "{label} SNVN record @{i:#x}: no control section at {c:#x}"
                )));
            }
            let mut n = le_u32(&y, c + 0x20).unwrap_or(0) as usize;
            let nk = le_u32(&y, c + 0x704).unwrap_or(0) as usize;
            if let (Some(x), Some(xn)) = (le_u32(&y, c + 0x7e8), le_u32(&y, c + 0x7ec)) {
                let (x, xn) = (x as usize, xn as usize);
                if xn > 0 && x >= n {
                    n = x + xn;
                }
            }
            let ctl = span(&y, c, n, label)?;
            let code = span(&y, k, nk, label)?;
            stages.push((ctl.to_vec(), code.to_vec()));
            k += nk;
            c += n;
        }
        if k != ncode {
            return Err(PolarError::InvalidInput(format!(
                "{label} SNVN record @{i:#x}: the code areas end at {k:#x}, the control sections start at {ncode:#x}"
            )));
        }
        out.push((i, stages));
        i += nz;
    }
    Ok(out)
}

pub fn snvn_shaders(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    let mut scan_from = 0usize;
    while let Some(rel) = memmem::find(&d[scan_from..], SNVN) {
        let p = scan_from + rel;
        let Some((_, a, b, is_le)) = rfrm_chunk(d, p) else {
            break;
        };
        for (i, stages) in snvn_records(d, a, b, label, is_le)? {
            for (ctl, code) in stages {
                let st = glslc_stage(&ctl, &code).ok_or_else(|| {
                    PolarError::InvalidInput(format!(
                        "{label} SNVN record @{i:#x}: no stage in the code area"
                    ))
                })?;
                if let Some(why) = check(st, &ctl, &code) {
                    return Err(PolarError::InvalidInput(format!(
                        "{label} SNVN record @{i:#x}: {why}"
                    )));
                }
                out.push(ShaderItem {
                    where_label: format!("{label}#SNVN@{i:#x}#var"),
                    stage: st,
                    ctl,
                    code,
                });
            }
        }
        scan_from = b.max(p + 4);
        if scan_from >= d.len() {
            break;
        }
    }
    Ok(out)
}

pub fn retro_lzss8(s: &[u8], n: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(n.min(64 << 20));
    let mut i = 0usize;
    let mut flags = 0u8;
    let mut left = 0u8;
    while out.len() < n {
        if left == 0 {
            flags = *s.get(i)?;
            i += 1;
            left = 8;
        }
        if (flags & 0x80) != 0 {
            let b0 = *s.get(i)?;
            let b1 = *s.get(i + 1)?;
            i += 2;
            let ln = ((b0 >> 4) as usize) + 3;
            let dist = (((b0 & 0xf) as usize) << 8) | (b1 as usize);
            if dist == 0 || dist > out.len() {
                return None;
            }
            for _ in 0..ln {
                let byte = out[out.len() - dist];
                out.push(byte);
            }
        } else {
            out.push(*s.get(i)?);
            i += 1;
        }
        flags <<= 1;
        left -= 1;
    }
    out.truncate(n);
    Some(out)
}

pub fn retro_main_forms(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    for p in memmem::find_iter(d, RFRM) {
        if p < 5 || d[p - 5] != 1 || d[p - 4..p - 1] != [0, 0, 0] {
            continue;
        }
        let Some(head) = retro_lzss8(&d[p - 1..], 0x20) else {
            continue;
        };
        if head.get(..4) != Some(RFRM) || head.get(0x14..0x18) != Some(b"MTRL") {
            continue;
        }
        let is_le = rfrm_is_le(&head, 0);
        let body_len = rfrm_u64(&head, 4, is_le).unwrap_or(0) as usize;
        if let Some(x) = retro_lzss8(&d[p - 1..], 0x20usize.saturating_add(body_len)) {
            out.extend(snvn_shaders(&x, &format!("{label}@{:#x}", p - 5))?);
        }
    }
    Ok(out)
}

pub fn rfrm_shaders(reader: &dyn ReadAt, label: &str) -> Result<Vec<ShaderItem>> {
    let head = reader.read_prefix_at(0, 0x20)?;
    if head.get(0x14..0x18) != Some(b"PACK") {
        let whole = reader.read_all()?;
        return snvn_shaders(&whole, label);
    }
    // Find ADIR chunk (near the front of the pack; read up to 32 MiB header area first).
    let search_len = (reader.len().min(32 << 20)) as usize;
    let prefix = reader.read_range(0, search_len)?;
    let a = memmem::find(&prefix[0x20..], b"ADIR")
        .map(|r| 0x20 + r)
        .ok_or_else(|| {
            PolarError::InvalidInput(format!("{label}: RFRM PACK without an ADIR chunk"))
        })?;
    let (_, _, end, is_le) = rfrm_chunk(&prefix, a)
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: invalid RFRM ADIR chunk")))?;
    let adir_slice = if end <= prefix.len() {
        prefix[a..end].to_vec()
    } else {
        reader.read_range(a as u64, end - a)?
    };
    let n = rfrm_u32(&adir_slice, 0x18, is_le).unwrap_or(0) as usize;
    let body_bytes = adir_slice.len().saturating_sub(0x1c);
    let size = body_bytes.checked_div(n).unwrap_or(36);
    if (size != 36 && size != 52) || n * size != body_bytes {
        return Err(PolarError::InvalidInput(format!(
            "{label}: ADIR of {n} entries in {body_bytes:#x} bytes, neither 36 nor 52 bytes each"
        )));
    }
    let mut out = Vec::new();
    for i in 0..n {
        let e = 0x1c + size * i;
        if &adir_slice[e..e + 4] != b"MTRL" {
            continue;
        }
        let guid_hex: String = adir_slice[e + 4..e + 20]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let off_at = if size == 52 { e + 28 } else { e + 20 };
        let off = rfrm_u64(&adir_slice, off_at, is_le).unwrap_or(0);
        let ln = rfrm_u64(&adir_slice, off_at + 8, is_le).unwrap_or(0) as usize;
        let stored = if size == 52 {
            rfrm_u64(&adir_slice, e + 44, is_le).unwrap_or(0) as usize
        } else {
            ln
        };
        if stored != ln {
            return Err(PolarError::InvalidInput(format!(
                "{label}: MTRL resource {guid_hex} is stored compressed ({stored:#x} of {ln:#x} bytes), which this reader does not decode"
            )));
        }
        let r = reader.read_range(off, ln)?;
        if r.get(..4) != Some(RFRM) {
            return Err(PolarError::InvalidInput(format!(
                "{label}: MTRL resource {guid_hex} is not an RFRM form"
            )));
        }
        let decoded = if r.get(0x20) == Some(&0x78) {
            zlib_decompress(&r[0x20..], &format!("{label}/{guid_hex}"))?
        } else {
            r
        };
        out.extend(snvn_shaders(&decoded, &format!("{label}/{guid_hex}"))?);
    }
    Ok(out)
}

// ============================================================================
// Next Level Games (Rev 1 HSOG: Luigi's Mansion 2 HD, Rev 4: Luigi's Mansion 3)
// ============================================================================

pub const NLG_DICT: [u8; 4] = [0x58, 0x24, 0xf3, 0xa9];

#[derive(Debug, Clone)]
pub struct NlgDict {
    pub compressed: u8,
    pub records: Vec<(u16, [u8; 16])>,
    pub chunks: Vec<(u32, u32, u32, u8)>,
    pub names: Vec<String>,
}

pub fn nlg_dict(d: &[u8], label: &str) -> Result<NlgDict> {
    let (nchunk, nrec) = if d.len() >= 0x10 {
        (d[0xc] as usize, d[0xd] as usize)
    } else {
        (0, 0)
    };
    let co = 0x10 + 0x18 * nrec;
    let bad_layout = d.len() < co + 0x10 * nchunk
        || nrec > nchunk
        || (0..nrec).any(|i| {
            d[0x18 + 0x18 * i..0x28 + 0x18 * i]
                .iter()
                .any(|&c| c as usize >= nchunk)
        });
    if bad_layout {
        return Err(PolarError::InvalidInput(format!(
            "{label}: the index ({:#x} bytes) is not in the layout of Luigi's Mansion 3's archives, the only one nlg_dict reads",
            d.len()
        )));
    }
    let compressed = d[6];
    let nname = d[0xe] as usize;
    let mut records = Vec::with_capacity(nrec);
    for i in 0..nrec {
        let top = le_u16(d, 0x14 + 0x18 * i).unwrap_or(0);
        let mut secs = [0u8; 16];
        secs.copy_from_slice(&d[0x18 + 0x18 * i..0x28 + 0x18 * i]);
        records.push((top, secs));
    }
    let mut chunks = Vec::with_capacity(nchunk);
    for i in 0..nchunk {
        let base = co + 0x10 * i;
        chunks.push((
            le_u32(d, base).unwrap_or(0),
            le_u32(d, base + 4).unwrap_or(0),
            le_u32(d, base + 8).unwrap_or(0),
            d[base + 14],
        ));
    }
    let names: Vec<String> = d[co + 0x10 * nchunk..]
        .split(|&b| b == 0)
        .take(nname)
        .map(|s| s.iter().map(|&b| char::from(b)).collect())
        .collect();
    Ok(NlgDict {
        compressed,
        records,
        chunks,
        names,
    })
}

fn nlg_walk(tab: &[u8], start: usize, count: usize, out: &mut Vec<usize>) {
    for i in start..start + count {
        let Some(w0) = le_u32(tab, 12 * i) else {
            break;
        };
        let w1 = le_u32(tab, 12 * i + 4).unwrap_or(0) as usize;
        let w2 = le_u32(tab, 12 * i + 8).unwrap_or(0) as usize;
        if (w0 >> 31) != 0 {
            nlg_walk(tab, w2, w1, out);
        } else {
            out.push(i);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn nlg_patch_section(
    tab: &mut [u8],
    order: &[usize],
    s: u32,
    old: &[u8],
    body: &[u8],
    cut: usize,
    end: usize,
    size: usize,
) -> Vec<u8> {
    let mut buf = vec![0u8; old.len().max(size)];
    buf[..old.len()].copy_from_slice(old);
    let keep = if end > 0 && cut <= end && end <= old.len() {
        old[cut..end].to_vec()
    } else {
        Vec::new()
    };
    let mut cur = 0usize;
    for &i in order {
        let w0 = le_u32(tab, 12 * i).unwrap_or(0);
        if ((w0 >> 27) & 0xf) != s {
            continue;
        }
        let n = le_u32(tab, 12 * i + 4).unwrap_or(0) as usize;
        let src = le_u32(tab, 12 * i + 8).unwrap_or(0) as usize;
        let al = if (w0 & 0x7c_00000) != 0 {
            1usize << ((w0 >> 22) & 0x1f)
        } else {
            1usize
        };
        cur = (cur + al - 1) & !(al - 1);
        if src >= old.len() {
            let bo = src - old.len();
            if bo + n <= body.len() && cur + n <= buf.len() {
                buf[cur..cur + n].copy_from_slice(&body[bo..bo + n]);
            }
        } else if end > 0 && cut <= src && src < end {
            let ko = src - cut;
            if ko + n <= keep.len() && cur + n <= buf.len() {
                buf[cur..cur + n].copy_from_slice(&keep[ko..ko + n]);
            }
        } else if src != cur && src + n <= buf.len() && cur + n <= buf.len() {
            buf.copy_within(src..src + n, cur);
        }
        tab[12 * i + 8..12 * i + 12].copy_from_slice(&(cur as u32).to_le_bytes());
        cur += n;
    }
    buf.truncate(size);
    buf
}

/// Extract shaders from one NLG rev 1 `HSOG` program record (Luigi's Mansion 2 HD).
pub fn nlg_hsog(data: &[u8], label: &str, out: &mut Shaders) -> Result<()> {
    if data.len() < 128 || &data[..4] != b"HSOG" {
        return Err(PolarError::InvalidInput(format!(
            "{label}: missing HSOG header"
        )));
    }
    let codes = le_u32(data, 8).unwrap_or(0) as usize;
    let controls = le_u32(data, 12).unwrap_or(0) as usize;
    let mut p = 128usize;
    let mut c = 128usize.saturating_add(codes);
    if controls == 0 || c.checked_add(controls) != Some(data.len()) {
        return Err(PolarError::InvalidInput(format!(
            "{label}: invalid HSOG lengths"
        )));
    }
    while c < data.len() {
        if c + 0x708 > data.len() || data[c..c + 4] != CTL_MAGIC {
            return Err(PolarError::InvalidInput(format!(
                "{label}: invalid HSOG control at {c:#x}"
            )));
        }
        let n = le_u32(data, c + 0x20).unwrap_or(0) as usize;
        let size = le_u32(data, c + 0x704).unwrap_or(0) as usize;
        if n < 0x708
            || c.checked_add(n).is_none_or(|e| e > data.len())
            || size == 0
            || p.checked_add(size).is_none_or(|e| e > 128 + codes)
        {
            return Err(PolarError::InvalidInput(format!(
                "{label}: invalid HSOG stage lengths"
            )));
        }
        let ctl = &data[c..c + n];
        let code = &data[p..p + size];
        let st = glslc_stage(ctl, code).ok_or_else(|| {
            PolarError::InvalidInput(format!("{label}: invalid HSOG stage at {c:#x}"))
        })?;
        if check(st, ctl, code).is_some() {
            return Err(PolarError::InvalidInput(format!(
                "{label}: invalid HSOG stage at {c:#x}"
            )));
        }
        out.push(format!("{label}#var"), st, ctl.to_vec(), code.to_vec())?;
        p += size;
        c += n;
    }
    if p != 128 + codes {
        return Err(PolarError::InvalidInput(format!(
            "{label}: unused HSOG code"
        )));
    }
    Ok(())
}

/// Revision 1 NLG `.dict`/`.data` archive (Luigi's Mansion 2 HD).
pub fn nlg1_shaders(
    d: &[u8],
    romfs: &RomFs,
    stem_rel: &str,
    label: &str,
    out: &mut Shaders,
) -> Result<()> {
    let bundles = field_u16(d, 16, label)? as usize;
    let variants = *d
        .get(18)
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: truncated header")))?
        as usize;
    let files = *d
        .get(19)
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: truncated header")))?
        as usize;
    let tables = 20 + 12 * variants;
    let start = tables + 4 * bundles * variants;
    let count = field_u32(d, 8, label)? as usize;
    let end = start + 16 * count;
    if end > d.len() {
        return Err(PolarError::InvalidInput(format!(
            "{label}: truncated NLG chunk table"
        )));
    }
    let data_rel = format!("{stem_rel}.data");
    if files == 0 || !d[end..].starts_with(b".data\0") || !romfs.exists(&data_rel) {
        return Ok(());
    }
    let mut chunks = Vec::with_capacity(count);
    for i in 0..count {
        let base = start + 16 * i;
        chunks.push((
            le_u32(d, base).unwrap_or(0) as u64,
            le_u32(d, base + 4).unwrap_or(0) as usize,
            le_u32(d, base + 8).unwrap_or(0) as usize,
            d[base + 14],
        ));
    }
    let fh = romfs.open_file(&data_rel)?;
    for i in 0..(bundles * variants) {
        let top = le_u16(d, tables + 4 * i).unwrap_or(0) as usize;
        let ci = le_u16(d, tables + 4 * i + 2).unwrap_or(0) as usize;
        let &(pos, length, stored, file) = chunks.get(ci).ok_or_else(|| {
            PolarError::InvalidInput(format!("{label}: invalid NLG table chunk {ci}"))
        })?;
        if file != 0 || stored != 0 {
            continue;
        }
        if top * 12 > length {
            return Err(PolarError::InvalidInput(format!(
                "{label}: truncated NLG entry table"
            )));
        }
        let table = fh.read_range(pos, top * 12)?;
        let mut programs = Vec::new();
        for t in 0..top {
            let kind = le_u32(&table, 12 * t).unwrap_or(0);
            if (kind & 0x803f_ffff) == 0x1b400 {
                let sz = le_u32(&table, 12 * t + 4).unwrap_or(0) as usize;
                let off = le_u32(&table, 12 * t + 8).unwrap_or(0) as usize;
                programs.push((sz, off));
            }
        }
        if programs.is_empty() {
            continue;
        }
        let extent = programs
            .iter()
            .map(|&(sz, off)| off.saturating_add(sz))
            .max()
            .unwrap_or(0);
        let mut found_chunk = false;
        for &(base, limit, stored_c, file_c) in &chunks {
            if file_c != 0 || stored_c != 0 || limit < extent {
                continue;
            }
            let magic = fh.read_prefix_at(base + programs[0].1 as u64, 4)?;
            if magic.as_slice() != b"HSOG" {
                continue;
            }
            for &(sz, off) in &programs {
                let prog = fh.read_range(base + off as u64, sz)?;
                nlg_hsog(&prog, &format!("{label}#HSOG{i}@{off:#x}"), out)?;
            }
            found_chunk = true;
            break;
        }
        if !found_chunk {
            return Err(PolarError::InvalidInput(format!(
                "{label}: missing HSOG program chunk"
            )));
        }
    }
    Ok(())
}

/// Extract shaders from a Next Level Games `.dict` archive (rev 1 or rev 4 + `.patch`).
pub fn nlg_shaders(romfs: &RomFs, rel: &str, label: &str, out: &mut Shaders) -> Result<()> {
    let d = romfs.read_bytes(rel)?;
    let stem_rel = rel.strip_suffix(".dict").unwrap_or(rel);
    if d.get(4..6) == Some(&[1, 1]) {
        return nlg1_shaders(&d, romfs, stem_rel, label, out);
    }
    let dict = nlg_dict(&d, label)?;
    let mut files: HashMap<u8, Vec<u8>> = HashMap::new();
    for (i, nm) in dict.names.iter().enumerate() {
        let p = format!("{stem_rel}{nm}");
        if romfs.exists(&p) {
            files.insert(i as u8, romfs.read_bytes(&p)?);
        }
    }
    let patch_rel = format!("{stem_rel}.patch");
    let patch: Option<Vec<u8>> = if romfs.exists(&patch_rel) {
        Some(romfs.read_bytes(&patch_rel)?)
    } else {
        None
    };

    let mut cache: HashMap<usize, Vec<u8>> = HashMap::new();
    let mut load_chunk = |ci: usize| -> Result<Vec<u8>> {
        if let Some(v) = cache.get(&ci) {
            return Ok(v.clone());
        }
        let (off, n, stored, fidx) = dict.chunks[ci];
        let fdata = files.get(&fidx).ok_or_else(|| {
            PolarError::InvalidInput(format!("{label}: missing NLG data file {fidx}"))
        })?;
        let take = if dict.compressed != 0 { stored } else { n } as usize;
        let raw = span(fdata, off as usize, take, label)?;
        let dec = if dict.compressed != 0 {
            zlib_decompress(raw, label)?
        } else {
            raw[..raw.len().min(n as usize)].to_vec()
        };
        if dec.len() != n as usize {
            return Err(PolarError::InvalidInput(format!(
                "{label}: chunk {ci} inflates to {:#x} bytes, the index says {n:#x}",
                dec.len()
            )));
        }
        cache.insert(ci, dec.clone());
        Ok(dec)
    };

    let (mask, body, bsec) = if let Some(ref p) = patch {
        let mask = field_u64(p, 0, label)?;
        let boff = field_u32(p, 8, label)? as usize;
        let bstored = field_u32(p, 12, label)? as usize;
        let bn = field_u32(p, 16, label)? as usize;
        let body = zlib_decompress(span(p, boff, bstored, label)?, label)?;
        if body.len() != bn {
            return Err(PolarError::InvalidInput(format!(
                "{label}: the patch body inflates to {:#x} bytes, its header says {bn:#x}",
                body.len()
            )));
        }
        let mut bsec = [0usize; 16];
        for (i, slot) in bsec.iter_mut().enumerate() {
            *slot = field_u32(&body, 4 * i, label)? as usize;
        }
        (mask, body, bsec)
    } else {
        (0u64, Vec::new(), [0usize; 16])
    };

    for (v, (_top, secs)) in dict.records.iter().enumerate() {
        let missing_file = !files.contains_key(&dict.chunks[v].3)
            || secs
                .iter()
                .any(|&c| c != 0 && !files.contains_key(&dict.chunks[c as usize].3));
        if missing_file {
            continue;
        }
        let mut sections: HashMap<usize, Vec<u8>> = HashMap::new();
        let mut live = Vec::new();
        if ((mask >> v) & 1) != 0 {
            let p = patch
                .as_ref()
                .ok_or_else(|| PolarError::InvalidInput(format!("{label}: missing patch data")))?;
            let before = (mask & ((1u64 << v) - 1)).count_ones() as usize;
            let rec_at = 0x18 + 0xd0 * before;
            let mut r = [0u32; 52];
            for (i, slot) in r.iter_mut().enumerate() {
                *slot = field_u32(p, rec_at + 4 * i, label)?;
            }
            let mut tab = zlib_decompress(span(p, r[0] as usize, r[1] as usize, label)?, label)?;
            if tab.len() != 12 * (r[2] as usize) {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: variant {v} patch table has {} bytes for {} entries",
                    tab.len(),
                    r[2]
                )));
            }
            let mut order = Vec::new();
            nlg_walk(&tab, 0, (r[3] & 0xffff) as usize, &mut order);
            for s in 0..16usize {
                if r[4 + s] != 0 {
                    live.push(s);
                    let old = if secs[s] != 0 {
                        load_chunk(secs[s] as usize)?
                    } else {
                        Vec::new()
                    };
                    let b_end = if s < 15 { bsec[s + 1] } else { body.len() };
                    let b_slice = body.get(bsec[s]..b_end).unwrap_or(&[]);
                    let rebuilt = nlg_patch_section(
                        &mut tab,
                        &order,
                        s as u32,
                        &old,
                        b_slice,
                        r[36 + s] as usize,
                        r[20 + s] as usize,
                        r[4 + s] as usize,
                    );
                    sections.insert(s, rebuilt);
                }
            }
        } else {
            for (s, &ci) in secs.iter().enumerate() {
                if ci != 0 {
                    live.push(s);
                    sections.insert(s, load_chunk(ci as usize)?);
                }
            }
        }

        let ctl_secs: Vec<usize> = live
            .iter()
            .copied()
            .filter(|s| {
                sections
                    .get(s)
                    .is_some_and(|b| b.get(..4) == Some(&CTL_MAGIC))
            })
            .collect();
        for c in ctl_secs {
            let ctls = match sections.get(&c) {
                Some(v) => v,
                None => continue,
            };
            let n = le_u32(ctls, 0x20).unwrap_or(0) as usize;
            if n == 0 {
                continue;
            }
            let mut matched_any = false;
            for &k in &live {
                if k == c {
                    continue;
                }
                let Some(code_sec) = sections.get(&k) else {
                    continue;
                };
                let mut found = Vec::new();
                let mut ok = true;
                let mut p = 0usize;
                let mut i = 0usize;
                while ctls.get(i * n..i * n + 4) == Some(&CTL_MAGIC) {
                    let Some(ctl) = ctls.get(i * n..(i + 1) * n) else {
                        ok = false;
                        break;
                    };
                    let ln = le_u32(ctl, 0x704).unwrap_or(0) as usize;
                    let Some(cd) = code_sec.get(p..p.saturating_add(ln)) else {
                        ok = false;
                        break;
                    };
                    let Some(st) = glslc_stage(ctl, cd) else {
                        ok = false;
                        break;
                    };
                    if check(st, ctl, cd).is_some() {
                        ok = false;
                        break;
                    }
                    found.push(ShaderItem {
                        where_label: format!("{label}#NLG{v}:{c}@{:#x}", i * n),
                        stage: st,
                        ctl: ctl.to_vec(),
                        code: cd.to_vec(),
                    });
                    p += ln;
                    i += 1;
                }
                if ok && !found.is_empty() {
                    out.extend_items(found)?;
                    matched_any = true;
                    break;
                }
            }
            if !matched_any {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: variant {v} section {c} holds control sections, but no section of the variant holds their code areas in order"
                )));
            }
        }
    }
    Ok(())
}
