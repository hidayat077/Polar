//! TT Games CC4 v2 `.dat` index & `.nnx_shaders` member reader (port of `dm/gfx/tools/ttdat.py`).

use std::collections::BTreeMap;
use std::io::Read;

use flate2::read::DeflateDecoder;
use polar_core::romfs::ReadAt;
use polar_core::{PolarError, Result};

pub const MAGIC: &[u8; 8] = b".CC40TAD";
const MAX_TABLE: usize = 64 << 20;
const MAX_MEMBER: usize = 64 << 20;

/// One `.nnx_shaders` member inside a TT Games CC4 v2 `.dat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtDatEntry {
    pub name: String,
    pub offset: u64,
    pub stored_size: usize,
    pub raw_size: usize,
}

fn check_range(offset: u64, size: u64, end: u64, what: &str) -> Result<()> {
    if offset > end || size > end - offset {
        return Err(PolarError::InvalidInput(format!(
            "{what}: range {offset:#x}+{size:#x} exceeds {end:#x} bytes"
        )));
    }
    Ok(())
}

fn be_u16(d: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([d[o], d[o + 1]])
}

fn be_u32(d: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

fn be_i32(d: &[u8], o: usize) -> i32 {
    be_u32(d, o) as i32
}

fn be_u64(d: &[u8], o: usize) -> u64 {
    u64::from_be_bytes([
        d[o],
        d[o + 1],
        d[o + 2],
        d[o + 3],
        d[o + 4],
        d[o + 5],
        d[o + 6],
        d[o + 7],
    ])
}

/// FNV-1a 64-bit hash over uppercased backslash-normalized path.
pub fn name_hash(name: &str) -> u64 {
    let norm = name.replace('/', "\\");
    let trimmed = norm.trim_start_matches('\\').to_ascii_uppercase();
    let mut value: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in trimmed.as_bytes() {
        value = (value ^ u64::from(*byte)).wrapping_mul(1_099_511_628_211);
    }
    value
}

fn index_header<R: ReadAt + ?Sized>(reader: &R) -> Result<Option<(u64, usize, Vec<u8>)>> {
    let size = reader.len();
    if size < 8 {
        return Ok(None);
    }
    let h = reader.read_range(0, 8)?;
    let mut offset = u64::from(u32::from_le_bytes([h[0], h[1], h[2], h[3]]));
    let length = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as usize;
    if (offset & 0x8000_0000) != 0 {
        offset = ((offset ^ 0xffff_ffff) + 1) << 8;
    }
    if offset < 8 || offset + 12 > size {
        return Ok(None);
    }
    let header = reader.read_prefix_at(offset, 32)?;
    if header.get(4..12) != Some(MAGIC.as_slice()) {
        return Ok(None);
    }
    if header.len() < 32 {
        return Err(PolarError::InvalidInput(
            "CC4 index: truncated header".to_owned(),
        ));
    }
    check_range(offset, length as u64, size, "CC4 index")?;
    if !(32..=MAX_TABLE).contains(&length) {
        return Err(PolarError::InvalidInput(format!(
            "CC4 index: invalid length {length}"
        )));
    }
    Ok(Some((offset, length, header)))
}

/// Parse `.nnx_shaders` entries from a CC4 v2 `.dat`, or `Ok(None)` if not a CC4 DAT.
pub fn entries<R: ReadAt + ?Sized>(reader: &R) -> Result<Option<Vec<TtDatEntry>>> {
    let Some((offset, length, h)) = index_header(reader)? else {
        return Ok(None);
    };
    let label = reader.label();
    let hlen = be_u32(&h, 0) as usize;
    let kind = be_i32(&h, 12);
    let version = be_u32(&h, 16);
    let count = be_u32(&h, 20) as usize;
    let names = be_u32(&h, 24) as usize;
    let strings = be_u32(&h, 28) as usize;

    if version != 2 || kind != -13 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: unsupported CC4 version {version}, layout {kind}"
        )));
    }
    if hlen + 4 != length {
        return Err(PolarError::InvalidInput(format!(
            "{label}: CC4 index length disagrees with its header"
        )));
    }
    let names_at = 32usize
        .checked_add(strings)
        .and_then(|v| v.checked_add(4))
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: CC4 overflow")))?;
    let files_at = names
        .checked_mul(12)
        .and_then(|n| names_at.checked_add(n))
        .and_then(|v| v.checked_add(8))
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: CC4 overflow")))?;
    let hashes_at = count
        .checked_mul(16)
        .and_then(|n| files_at.checked_add(n))
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: CC4 overflow")))?;

    check_range(32, strings as u64, length as u64, "CC4 name strings")?;
    check_range(
        names_at as u64,
        (12 * names + 8) as u64,
        length as u64,
        "CC4 name records",
    )?;
    check_range(
        files_at as u64,
        (24 * count) as u64,
        length as u64,
        "CC4 files and hashes",
    )?;
    let data = reader.read_range(offset, length)?;
    if be_i32(&data, files_at - 8) != kind || be_u32(&data, files_at - 4) as usize != count {
        return Err(PolarError::InvalidInput(format!(
            "{label}: CC4 file counts disagree"
        )));
    }
    let mut hashes = BTreeMap::new();
    for i in 0..count {
        let key = be_u64(&data, hashes_at + 8 * i);
        if hashes.insert(key, i).is_some() {
            return Err(PolarError::InvalidInput(format!(
                "{label}: duplicate CC4 file hash"
            )));
        }
    }
    let mut folders: BTreeMap<usize, String> = BTreeMap::new();
    folders.insert(0, String::new());
    let mut out = Vec::new();
    for i in 0..names {
        let rec = names_at + 12 * i;
        let no = be_u32(&data, rec);
        let parent = usize::from(be_u16(&data, rec + 4));
        let file_id = be_u16(&data, rec + 10);
        if no == 0xffff_ffff {
            continue;
        }
        let no_u = no as usize;
        check_range(no_u as u64, 1, strings as u64, "CC4 name")?;
        let str_slice = &data[32 + no_u..32 + strings];
        let rel_end = memchr::memchr(0, str_slice)
            .ok_or_else(|| PolarError::InvalidInput(format!("{label}: unterminated CC4 name")))?;
        let parent_path = folders.get(&parent).ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "{label}: CC4 name {i} has an unknown parent {parent}"
            ))
        })?;
        let name = std::str::from_utf8(&str_slice[..rel_end]).map_err(|_| {
            PolarError::InvalidInput(format!("{label}: CC4 name {i} invalid UTF-8"))
        })?;
        let full = format!("{parent_path}{name}");
        if full.len() > 4096 {
            return Err(PolarError::InvalidInput(format!(
                "{label}: CC4 path exceeds 4096 characters"
            )));
        }
        if file_id == 0 && i != names - 1 {
            folders.insert(i, format!("{full}/"));
            continue;
        }
        if !full.to_ascii_lowercase().ends_with(".nnx_shaders") {
            continue;
        }
        let key = name_hash(&full);
        let &fidx = hashes.get(&key).ok_or_else(|| {
            PolarError::InvalidInput(format!("{label}/{full}: no matching CC4 file hash"))
        })?;
        let foff = files_at + 16 * fidx;
        let encoded = be_u64(&data, foff);
        let stored = be_u32(&data, foff + 8) as usize;
        let raw = (be_u32(&data, foff + 12) & 0x7fff_ffff) as usize;
        let at = encoded & 0x00ff_ffff_ffff_ffff;
        check_range(at, stored as u64, offset, &format!("{label}/{full}"))?;
        if raw == 0 || raw > MAX_MEMBER {
            return Err(PolarError::InvalidInput(format!(
                "{label}/{full}: invalid shader member length {raw}"
            )));
        }
        if stored == 0 || stored > MAX_MEMBER * 2 {
            return Err(PolarError::InvalidInput(format!(
                "{label}/{full}: invalid stored shader length {stored}"
            )));
        }
        out.push(TtDatEntry {
            name: full,
            offset: at,
            stored_size: stored,
            raw_size: raw,
        });
    }
    Ok(Some(out))
}

/// Probe whether any `.nnx_shaders` member uses `OODL` framing.
pub fn needs_oodle<R: ReadAt + ?Sized>(reader: &R) -> bool {
    let Ok(Some(shaders)) = entries(reader) else {
        return false;
    };
    for e in shaders {
        if e.stored_size >= 4
            && reader
                .read_range(e.offset, 4)
                .is_ok_and(|b| b.as_slice() == b"OODL")
        {
            return true;
        }
    }
    false
}

fn inflate_dflt(data: &[u8], size: usize, name: &str) -> Result<Vec<u8>> {
    if data.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "{name}: empty DFLT stream"
        )));
    }
    let header = data[0] & 7;
    let patched: Vec<u8>;
    let src = if header == 1 {
        let mut v = data.to_vec();
        v[0] |= 4;
        patched = v;
        patched.as_slice()
    } else if header == 3 {
        data
    } else {
        return Err(PolarError::InvalidInput(format!(
            "{name}: unsupported DFLT block header {header:#x}"
        )));
    };
    let mut dec = DeflateDecoder::new(src);
    let mut out = Vec::with_capacity(size);
    let mut limited = (&mut dec).take((size + 1) as u64);
    limited
        .read_to_end(&mut out)
        .map_err(|_| PolarError::InvalidInput(format!("{name}: invalid DFLT stream")))?;
    if out.len() != size || (dec.total_in() as usize) != src.len() {
        return Err(PolarError::InvalidInput(format!(
            "{name}: DFLT stream disagrees with its chunk length"
        )));
    }
    Ok(out)
}

/// Read and decode one TT Games `.nnx_shaders` member (`stored`, `DFLT`, or `OODL`).
pub fn read_entry<R, F>(reader: &R, entry: &TtDatEntry, mut decode: F) -> Result<Vec<u8>>
where
    R: ReadAt + ?Sized,
    F: FnMut(&[u8], usize) -> Result<Vec<u8>>,
{
    let raw_all = reader.read_range(entry.offset, entry.stored_size)?;
    let tag = raw_all.get(..4).unwrap_or(&[]);
    if tag != b"OODL" && tag != b"DFLT" {
        if entry.stored_size != entry.raw_size {
            return Err(PolarError::InvalidInput(format!(
                "{}: unsupported TT Games compression {tag:?}",
                entry.name
            )));
        }
        return Ok(raw_all);
    }
    let codec = std::str::from_utf8(tag).unwrap_or("????");
    let mut pos = 0usize;
    let mut out = Vec::with_capacity(entry.raw_size);
    while pos < raw_all.len() {
        let remaining = raw_all.len() - pos;
        if remaining < 12 {
            return Err(PolarError::InvalidInput(format!(
                "{}: truncated {codec} header",
                entry.name
            )));
        }
        let magic = &raw_all[pos..pos + 4];
        let packed = u32::from_le_bytes([
            raw_all[pos + 4],
            raw_all[pos + 5],
            raw_all[pos + 6],
            raw_all[pos + 7],
        ]) as usize;
        let raw = u32::from_le_bytes([
            raw_all[pos + 8],
            raw_all[pos + 9],
            raw_all[pos + 10],
            raw_all[pos + 11],
        ]) as usize;
        if magic != tag
            || packed == 0
            || raw == 0
            || packed > (remaining - 12).min(MAX_MEMBER)
            || raw > entry.raw_size - out.len()
        {
            return Err(PolarError::InvalidInput(format!(
                "{}: invalid {codec} chunk header",
                entry.name
            )));
        }
        let payload = &raw_all[pos + 12..pos + 12 + packed];
        pos += 12 + packed;
        let chunk = if packed == raw {
            payload.to_vec()
        } else if tag == b"DFLT" {
            inflate_dflt(payload, raw, &entry.name)?
        } else {
            decode(payload, raw)?
        };
        if chunk.len() != raw {
            return Err(PolarError::InvalidInput(format!(
                "{}: Oodle returned the wrong length",
                entry.name
            )));
        }
        out.extend_from_slice(&chunk);
    }
    if out.len() != entry.raw_size {
        return Err(PolarError::InvalidInput(format!(
            "{}: {codec} decoded length disagrees with the index",
            entry.name
        )));
    }
    Ok(out)
}
