//! TT Games CC4 v2 and legacy v-7 `.dat` index & `.nnx_shaders` member reader (port of `dm/gfx/tools/ttdat.py`).

use std::collections::{BTreeMap, HashSet};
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

fn le_u32(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

fn le_i16(d: &[u8], o: usize) -> i16 {
    i16::from_le_bytes([d[o], d[o + 1]])
}

fn le_i32(d: &[u8], o: usize) -> i32 {
    le_u32(d, o) as i32
}

fn index_header<R: ReadAt + ?Sized>(reader: &R) -> Result<Option<(u64, usize, Vec<u8>)>> {
    let size = reader.len();
    if size < 8 {
        return Ok(None);
    }
    let h = reader.read_range(0, 8)?;
    let mut offset = u64::from(le_u32(&h, 0));
    let length = le_u32(&h, 4) as usize;
    if (offset & 0x8000_0000) != 0 {
        offset = ((offset ^ 0xffff_ffff) + 1) << 8;
    }
    if offset < 8 || offset + 12 > size {
        return Ok(None);
    }
    let header = reader.read_prefix_at(offset, 32)?;
    let is_cc4 = header.get(4..12) == Some(MAGIC.as_slice());
    let is_v7 = header.len() >= 8 && le_i32(&header, 0) == -7;
    if !is_cc4 && !is_v7 {
        return Ok(None);
    }
    let what = if is_cc4 { "CC4 index" } else { "DAT v-7 index" };
    if header.len() < 32 {
        return Err(PolarError::InvalidInput(format!(
            "{what}: truncated header"
        )));
    }
    check_range(offset, length as u64, size, what)?;
    if !(32..=MAX_TABLE).contains(&length) {
        return Err(PolarError::InvalidInput(format!(
            "{what}: invalid length {length}"
        )));
    }
    Ok(Some((offset, length, header)))
}

fn entries_v7<R: ReadAt + ?Sized>(
    reader: &R,
    offset: u64,
    length: usize,
    h: &[u8],
) -> Result<Vec<TtDatEntry>> {
    let label = reader.label();
    let ver = le_i32(h, 0);
    let count = le_u32(h, 4) as usize;
    if ver != -7 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: unsupported TT Games DAT version {ver}"
        )));
    }
    let names_at = count
        .checked_mul(16)
        .and_then(|n| 8usize.checked_add(n))
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: DAT v-7 overflow")))?;
    let files_table_len = count
        .checked_mul(16)
        .and_then(|n| n.checked_add(4))
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: DAT v-7 overflow")))?;
    check_range(
        8,
        files_table_len as u64,
        length as u64,
        "DAT v-7 file records",
    )?;
    let data = reader.read_range(offset, length)?;
    let names = le_u32(&data, names_at) as usize;
    let rows_at = names_at
        .checked_add(4)
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: DAT v-7 overflow")))?;
    let rows_bytes = names
        .checked_mul(12)
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: DAT v-7 overflow")))?;
    let strings_at = rows_at
        .checked_add(rows_bytes)
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: DAT v-7 overflow")))?;
    let rows_table_len = rows_bytes
        .checked_add(4)
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: DAT v-7 overflow")))?;
    check_range(
        rows_at as u64,
        rows_table_len as u64,
        length as u64,
        "DAT v-7 name records",
    )?;
    let strings = le_u32(&data, strings_at) as usize;
    let str_base = strings_at
        .checked_add(4)
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: DAT v-7 overflow")))?;
    check_range(
        str_base as u64,
        strings as u64,
        length as u64,
        "DAT v-7 name strings",
    )?;

    let mut rows = Vec::with_capacity(names);
    for i in 0..names {
        let r = rows_at + 12 * i;
        let nxt = le_i16(&data, r);
        let str_off = le_u32(&data, r + 4) as usize;
        let parent = le_u32(&data, r + 8) as usize;
        rows.push((nxt, str_off, parent));
    }
    let mut parents = HashSet::new();
    for &(_, _, par) in rows.iter().skip(1) {
        if par >= names {
            return Err(PolarError::InvalidInput(format!(
                "{label}: DAT v-7 parent {par} out of bounds"
            )));
        }
        parents.insert(par);
    }

    let mut path_cache: BTreeMap<usize, String> = BTreeMap::new();
    path_cache.insert(0, String::new());
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for i in 1..names {
        if parents.contains(&i) {
            continue;
        }
        let nxt = rows[i].0;
        if nxt > 0 {
            return Err(PolarError::InvalidInput(format!(
                "{label}: DAT v-7 leaf {i} has positive file link {nxt}"
            )));
        }
        let fid = -(i32::from(nxt)) as usize;
        if fid >= count {
            return Err(PolarError::InvalidInput(format!(
                "{label}: DAT v-7 file index {fid} out of bounds"
            )));
        }
        if !seen.insert(fid) {
            return Err(PolarError::InvalidInput(format!(
                "{label}: duplicate DAT v-7 file index {fid}"
            )));
        }
        let full = if let Some(cached) = path_cache.get(&i) {
            cached.clone()
        } else {
            let mut parts: Vec<&str> = Vec::new();
            let mut cur = i;
            let mut steps = 0usize;
            while cur > 0 {
                if steps >= names || cur >= names {
                    return Err(PolarError::InvalidInput(format!(
                        "{label}: invalid DAT v-7 parent chain at {i}"
                    )));
                }
                let (_, soff, par) = rows[cur];
                check_range(soff as u64, 1, strings as u64, "DAT v-7 name")?;
                let str_slice = &data[str_base + soff..str_base + strings];
                let rel_end = memchr::memchr(0, str_slice).ok_or_else(|| {
                    PolarError::InvalidInput(format!("{label}: unterminated DAT v-7 name"))
                })?;
                let seg = std::str::from_utf8(&str_slice[..rel_end]).map_err(|_| {
                    PolarError::InvalidInput(format!("{label}: DAT v-7 name invalid UTF-8"))
                })?;
                parts.push(seg);
                if par == cur {
                    return Err(PolarError::InvalidInput(format!(
                        "{label}: cyclic DAT v-7 parent at {cur}"
                    )));
                }
                cur = par;
                steps += 1;
            }
            parts.reverse();
            let joined = parts.join("/");
            if joined.len() > 4096 {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: DAT v-7 path exceeds 4096 characters"
                )));
            }
            path_cache.insert(i, joined.clone());
            joined
        };
        if !full.to_ascii_lowercase().ends_with(".nnx_shaders") {
            continue;
        }
        let foff = 8 + 16 * fid;
        let packed_off = u64::from(le_u32(&data, foff));
        let stored = le_u32(&data, foff + 4) as usize;
        let raw = le_u32(&data, foff + 8) as usize;
        let flags = u64::from(le_u32(&data, foff + 12));
        let at = (packed_off << 8) | (flags >> 24);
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
    Ok(out)
}

/// Parse `.nnx_shaders` entries from a CC4 v2 or legacy v-7 `.dat`, or `Ok(None)` if unrecognized.
pub fn entries<R: ReadAt + ?Sized>(reader: &R) -> Result<Option<Vec<TtDatEntry>>> {
    let Some((offset, length, h)) = index_header(reader)? else {
        return Ok(None);
    };
    if h.get(4..12) != Some(MAGIC.as_slice()) {
        return Ok(Some(entries_v7(reader, offset, length, &h)?));
    }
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

/// Decode TT Games' headerless RFPK bytecode within the enclosing chunk lengths.
pub fn inflate_rfpk(data: &[u8], size: usize, name: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(size);
    let mut pos = 0usize;
    while pos < data.len() {
        let op = data[pos];
        pos += 1;
        let (literal, match_len, distance) = if op < 0x80 {
            if pos >= data.len() {
                return Err(PolarError::InvalidInput(format!(
                    "{name}: truncated RFPK command"
                )));
            }
            let b1 = usize::from(data[pos]);
            pos += 1;
            (
                usize::from((op >> 2) & 3),
                usize::from((op >> 4) + 3),
                (usize::from(op & 3) << 8) + b1 + 1,
            )
        } else if op < 0xc0 {
            if pos + 2 > data.len() {
                return Err(PolarError::InvalidInput(format!(
                    "{name}: truncated RFPK command"
                )));
            }
            let hi = usize::from(data[pos]);
            let lo = usize::from(data[pos + 1]);
            pos += 2;
            (
                hi >> 6,
                usize::from((op & 63) + 4),
                ((hi & 63) << 8) + lo + 1,
            )
        } else if op < 0xe0 {
            if pos + 3 > data.len() {
                return Err(PolarError::InvalidInput(format!(
                    "{name}: truncated RFPK command"
                )));
            }
            let hi = usize::from(data[pos]);
            let lo = usize::from(data[pos + 1]);
            let extra = usize::from(data[pos + 2]);
            pos += 3;
            (
                usize::from((op >> 3) & 3),
                (usize::from(op & 7) << 7) + extra + 5,
                (hi << 8) + lo + 1,
            )
        } else if op < 0xfc {
            (4 * usize::from(op - 0xdf), 0, 0)
        } else {
            (usize::from(op & 3), 0, 0)
        };

        if pos + literal > data.len() {
            return Err(PolarError::InvalidInput(format!(
                "{name}: truncated RFPK literals"
            )));
        }
        if out.len().saturating_add(literal).saturating_add(match_len) > size {
            return Err(PolarError::InvalidInput(format!(
                "{name}: RFPK output exceeds chunk length"
            )));
        }
        out.extend_from_slice(&data[pos..pos + literal]);
        pos += literal;
        if match_len > 0 {
            let Some(start) = out.len().checked_sub(distance) else {
                return Err(PolarError::InvalidInput(format!(
                    "{name}: invalid RFPK backreference"
                )));
            };
            for i in 0..match_len {
                let b = out[start + i];
                out.push(b);
            }
        }
    }
    if out.len() != size {
        return Err(PolarError::InvalidInput(format!(
            "{name}: RFPK output disagrees with chunk length"
        )));
    }
    Ok(out)
}

/// Read and decode one TT Games `.nnx_shaders` member (`stored`, `DFLT`, `RFPK`, or `OODL`).
pub fn read_entry<R, F>(reader: &R, entry: &TtDatEntry, mut decode: F) -> Result<Vec<u8>>
where
    R: ReadAt + ?Sized,
    F: FnMut(&[u8], usize) -> Result<Vec<u8>>,
{
    let raw_all = reader.read_range(entry.offset, entry.stored_size)?;
    let tag = raw_all.get(..4).unwrap_or(&[]);
    if tag != b"OODL" && tag != b"DFLT" && tag != b"RFPK" {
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
        } else if tag == b"RFPK" {
            inflate_rfpk(payload, raw, &entry.name)?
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

#[cfg(test)]
mod tests {
    use super::*;

    struct MemReader {
        data: Vec<u8>,
    }

    impl ReadAt for MemReader {
        fn len(&self) -> u64 {
            self.data.len() as u64
        }

        fn label(&self) -> &str {
            "mem.dat"
        }

        fn read_exact_at(&self, offset: u64, dst: &mut [u8]) -> Result<()> {
            let start = offset as usize;
            let end = start + dst.len();
            if end > self.data.len() {
                return Err(PolarError::InvalidInput("oob".to_owned()));
            }
            dst.copy_from_slice(&self.data[start..end]);
            Ok(())
        }
    }

    fn build_v7(payload: &[u8], raw_len: usize, compact: bool) -> Vec<u8> {
        let mut names = Vec::new();
        names.extend_from_slice(b"shaders\0sample.nnx_shaders\0unrelated.bin\0");
        let mut rows = Vec::new();
        rows.extend_from_slice(&0i16.to_le_bytes()); // row 0 dummy
        rows.extend_from_slice(&0i16.to_le_bytes());
        rows.extend_from_slice(&0u32.to_le_bytes());
        rows.extend_from_slice(&0xffffu32.to_le_bytes());
        rows.extend_from_slice(&1i16.to_le_bytes()); // row 1 folder "shaders"
        rows.extend_from_slice(&0i16.to_le_bytes());
        rows.extend_from_slice(&0u32.to_le_bytes());
        rows.extend_from_slice(&0u32.to_le_bytes());
        rows.extend_from_slice(&(-1i16).to_le_bytes()); // row 2 leaf file_id 1
        rows.extend_from_slice(&0i16.to_le_bytes());
        rows.extend_from_slice(&8u32.to_le_bytes());
        rows.extend_from_slice(&1u32.to_le_bytes());
        rows.extend_from_slice(&0i16.to_le_bytes()); // row 3 leaf file_id 0
        rows.extend_from_slice(&0i16.to_le_bytes());
        rows.extend_from_slice(&27u32.to_le_bytes());
        rows.extend_from_slice(&0u32.to_le_bytes());

        let at = 0x105u32;
        let mut recs = Vec::new();
        // file 0: unrelated.bin at 0x08
        recs.extend_from_slice(&0u32.to_le_bytes());
        recs.extend_from_slice(&4u32.to_le_bytes());
        recs.extend_from_slice(&4u32.to_le_bytes());
        recs.extend_from_slice(&(8u32 << 24).to_le_bytes());
        // file 1: shaders/sample.nnx_shaders at 0x105 (low byte in flags >> 24)
        recs.extend_from_slice(&(at >> 8).to_le_bytes());
        recs.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        recs.extend_from_slice(&(raw_len as u32).to_le_bytes());
        recs.extend_from_slice((((at & 0xff) << 24) | 4).to_le_bytes().as_slice());

        let mut table = Vec::new();
        table.extend_from_slice(&(-7i32).to_le_bytes());
        table.extend_from_slice(&2u32.to_le_bytes());
        table.extend_from_slice(&recs);
        table.extend_from_slice(&4u32.to_le_bytes());
        table.extend_from_slice(&rows);
        table.extend_from_slice(&(names.len() as u32).to_le_bytes());
        table.extend_from_slice(&names);
        table.extend_from_slice(&[0u8; 16]);

        let off = ((at as usize) + payload.len() + 255) & !255;
        let ptr = if compact {
            0xffff_ffffu32 ^ ((off as u32 >> 8) - 1)
        } else {
            off as u32
        };
        let mut buf = vec![0u8; off];
        buf[0..4].copy_from_slice(&ptr.to_le_bytes());
        buf[4..8].copy_from_slice(&(table.len() as u32).to_le_bytes());
        buf[at as usize..at as usize + payload.len()].copy_from_slice(payload);
        buf.extend_from_slice(&table);
        buf
    }

    #[test]
    fn rfpk_overlapping_matches_and_bounds() {
        let packed = b"\xe0ABCD\x04\x00E\x80\x00\x03\xc0\x00\x00\x00\xfexy";
        let mut expected = b"ABCD".to_vec();
        expected.extend_from_slice(&[b'E'; 13]);
        expected.extend_from_slice(b"xy");
        assert_eq!(inflate_rfpk(packed, expected.len(), "t").unwrap(), expected);
        assert!(inflate_rfpk(b"\xc0\x00", 5, "t").is_err());
        assert!(inflate_rfpk(&packed[..packed.len() - 1], expected.len(), "t").is_err());
        assert!(inflate_rfpk(b"\x00\x00", 3, "t").is_err());
        assert!(inflate_rfpk(packed, expected.len() - 1, "t").is_err());
        assert!(inflate_rfpk(packed, expected.len() + 1, "t").is_err());
    }

    #[test]
    fn v7_entries_and_rfpk_member_decode() {
        let raw = b"ABCDeeeeeeeeeeeeexy";
        let packed = b"\xe0ABCD\x04\x00e\x80\x00\x03\xc0\x00\x00\x00\xfexy";
        let mut payload = Vec::new();
        payload.extend_from_slice(b"RFPK");
        payload.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        payload.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        payload.extend_from_slice(packed);
        for compact in [false, true] {
            let reader = MemReader {
                data: build_v7(&payload, raw.len(), compact),
            };
            let es = entries(&reader).unwrap().unwrap();
            assert_eq!(es.len(), 1);
            assert_eq!(es[0].name, "shaders/sample.nnx_shaders");
            assert_eq!(es[0].offset, 0x105);
            let out = read_entry(&reader, &es[0], |_, _| panic!("unexpected oodle")).unwrap();
            assert_eq!(out, raw);
        }
    }
}
