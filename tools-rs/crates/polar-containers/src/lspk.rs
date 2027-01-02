//! Larian LSPK v13 package & BSHD v1 shader record reader (port of `dm/gfx/tools/lspk.py`).

use std::io::Read;

use flate2::read::ZlibDecoder;
use polar_core::romfs::{ReadAt, RomFs};
use polar_core::{PolarError, Result};

pub const MAGIC: &[u8; 4] = b"LSPK";
const ENTRY_SIZE: usize = 280;
const MAX_TABLE: usize = 256 << 20;
const MAX_MEMBER: usize = 256 << 20;

/// One member inside an LSPK v13 package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspkEntry {
    pub name: String,
    pub part_rel: String,
    pub offset: u64,
    pub stored_size: usize,
    pub raw_size: usize,
    pub method: u8,
}

fn check_range(offset: u64, size: u64, end: u64, what: &str) -> Result<()> {
    if offset > end || size > end - offset {
        return Err(PolarError::InvalidInput(format!(
            "{what}: range {offset:#x}+{size:#x} exceeds {end:#x} bytes"
        )));
    }
    Ok(())
}

fn decode_payload(data: &[u8], size: usize, method: u8, what: &str) -> Result<Vec<u8>> {
    if size > MAX_MEMBER {
        return Err(PolarError::InvalidInput(format!(
            "{what}: decoded size exceeds {MAX_MEMBER} bytes"
        )));
    }
    let out = match method {
        0 => data.to_vec(),
        1 => {
            let mut dec = ZlibDecoder::new(data);
            let mut buf = Vec::with_capacity(size.min(MAX_MEMBER));
            let mut limited = (&mut dec).take((size + 1) as u64);
            limited.read_to_end(&mut buf).map_err(|e| {
                PolarError::InvalidInput(format!("{what}: damaged zlib stream: {e}"))
            })?;
            if buf.len() != size || (dec.total_in() as usize) != data.len() {
                return Err(PolarError::InvalidInput(format!(
                    "{what}: incomplete or oversized zlib stream"
                )));
            }
            buf
        }
        2 => lz4_flex::block::decompress(data, size)
            .map_err(|e| PolarError::InvalidInput(format!("{what}: damaged LZ4 block: {e}")))?,
        _ => {
            return Err(PolarError::InvalidInput(format!(
                "{what}: unsupported compression {method}"
            )));
        }
    };
    if out.len() != size {
        return Err(PolarError::InvalidInput(format!(
            "{what}: decoded size {} differs from {size}",
            out.len()
        )));
    }
    Ok(out)
}

fn split_ext(rel: &str) -> (&str, &str) {
    let fname_start = rel.rfind('/').map(|i| i + 1).unwrap_or(0);
    if let Some(dot) = rel[fname_start..].rfind('.') {
        let idx = fname_start + dot;
        (&rel[..idx], &rel[idx..])
    } else {
        (rel, "")
    }
}

/// Inspect an LSPK v13 package inside `romfs`, returning `Ok(None)` if not an LSPK archive,
/// else `Ok(Some((part_rel_paths, entries)))`.
pub fn package(romfs: &RomFs, rel: &str) -> Result<Option<(Vec<String>, Vec<LspkEntry>)>> {
    let f = romfs.open_file(rel)?;
    let size = f.len();
    if size < 8 {
        return Ok(None);
    }
    let tail = f.read_range(size - 8, 8)?;
    let hsize = u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]) as u64;
    if &tail[4..8] != MAGIC {
        return Ok(None);
    }
    if hsize != 40 || size < hsize {
        return Err(PolarError::InvalidInput(format!(
            "{rel}: invalid LSPK header size {hsize}"
        )));
    }
    let header = size - hsize;
    let hdr = f.read_range(header, 16)?;
    let version = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let offset = u64::from(u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]));
    let stored = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;
    let parts = usize::from(u16::from_le_bytes([hdr[12], hdr[13]]));
    let flags = hdr[14];
    if version != 13 {
        return Err(PolarError::InvalidInput(format!(
            "{rel}: unsupported LSPK version {version}"
        )));
    }
    if parts == 0 || (flags & 4) != 0 {
        return Err(PolarError::InvalidInput(format!(
            "{rel}: invalid part count or unsupported solid LSPK"
        )));
    }
    check_range(
        offset,
        stored as u64,
        header,
        &format!("{rel}: LSPK file table"),
    )?;
    if !(4..=MAX_TABLE).contains(&stored) {
        return Err(PolarError::InvalidInput(format!(
            "{rel}: invalid LSPK table size {stored}"
        )));
    }
    let cnt_bytes = f.read_range(offset, 4)?;
    let count =
        u32::from_le_bytes([cnt_bytes[0], cnt_bytes[1], cnt_bytes[2], cnt_bytes[3]]) as usize;
    if count > MAX_TABLE / ENTRY_SIZE {
        return Err(PolarError::InvalidInput(format!(
            "{rel}: LSPK file count {count} is too large"
        )));
    }
    let comp_table = f.read_range(offset + 4, stored - 4)?;
    let table = decode_payload(
        &comp_table,
        count * ENTRY_SIZE,
        2,
        &format!("{rel}: LSPK file table"),
    )?;

    let (stem, ext) = split_ext(rel);
    let mut paths = Vec::with_capacity(parts);
    let mut lengths = Vec::with_capacity(parts);
    paths.push(rel.to_owned());
    lengths.push(offset);
    for i in 1..parts {
        let p = format!("{stem}_{i}{ext}");
        let sz = romfs.stat(&p)?.size;
        paths.push(p);
        lengths.push(sz);
    }

    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let row = &table[i * ENTRY_SIZE..(i + 1) * ENTRY_SIZE];
        let end = memchr::memchr(0, &row[..256]).unwrap_or(0);
        if end == 0 {
            return Err(PolarError::InvalidInput(format!(
                "{rel}: LSPK member {i} has an invalid name"
            )));
        }
        let name = std::str::from_utf8(&row[..end])
            .map_err(|_| {
                PolarError::InvalidInput(format!("{rel}: LSPK member {i} invalid UTF-8 name"))
            })?
            .to_owned();
        let at = u64::from(u32::from_le_bytes([row[256], row[257], row[258], row[259]]));
        let n = u32::from_le_bytes([row[260], row[261], row[262], row[263]]) as usize;
        let raw = u32::from_le_bytes([row[264], row[265], row[266], row[267]]) as usize;
        let part = u32::from_le_bytes([row[268], row[269], row[270], row[271]]) as usize;
        let comp = (u32::from_le_bytes([row[272], row[273], row[274], row[275]]) & 15) as u8;
        if part >= parts {
            return Err(PolarError::InvalidInput(format!(
                "{rel}/{name}: invalid LSPK part {part}"
            )));
        }
        check_range(at, n as u64, lengths[part], &format!("{rel}/{name}"))?;
        out.push(LspkEntry {
            name,
            part_rel: paths[part].clone(),
            offset: at,
            stored_size: n,
            raw_size: if comp != 0 { raw } else { n },
            method: comp,
        });
    }
    Ok(Some((paths, out)))
}

/// Read and decode one LSPK member from `romfs`.
pub fn read_entry(romfs: &RomFs, entry: &LspkEntry) -> Result<Vec<u8>> {
    if entry.stored_size > MAX_MEMBER {
        return Err(PolarError::InvalidInput(format!(
            "{}: stored size exceeds {MAX_MEMBER} bytes",
            entry.name
        )));
    }
    let f = romfs.open_file(&entry.part_rel)?;
    let data = f.read_range(entry.offset, entry.stored_size)?;
    decode_payload(&data, entry.raw_size, entry.method, &entry.name)
}

/// Parse a Larian `BSHD` v1 shader record into `[(engine_stage, compiled_program)]`.
pub fn bshd_sections(data: &[u8], label: &str) -> Result<Vec<(u8, Vec<u8>)>> {
    if data.len() < 4 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: truncated BSHD length"
        )));
    }
    let word = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    let raw_size = (word & 0x7fff_ffff) as usize;
    let method = if (word >> 31) != 0 { 1 } else { 0 };
    let body = decode_payload(&data[4..], raw_size, method, label)?;
    if body.len() < 6 || &body[..5] != b"\xff\xff\xff\xff\x01" {
        return Err(PolarError::InvalidInput(format!(
            "{label}: unsupported BSHD header"
        )));
    }
    let count = usize::from(body[5]);
    let start = 6 + 9 * count;
    if count == 0 || start > body.len() {
        return Err(PolarError::InvalidInput(format!(
            "{label}: truncated BSHD stage table"
        )));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let o = 6 + i * 9;
        let stage = body[o];
        let offset =
            u32::from_le_bytes([body[o + 1], body[o + 2], body[o + 3], body[o + 4]]) as usize;
        let size =
            u32::from_le_bytes([body[o + 5], body[o + 6], body[o + 7], body[o + 8]]) as usize;
        if offset < start || size == 0 {
            return Err(PolarError::InvalidInput(format!(
                "{label}: invalid BSHD stage {i} range"
            )));
        }
        check_range(
            offset as u64,
            size as u64,
            body.len() as u64,
            &format!("{label}: BSHD stage {i}"),
        )?;
        out.push((stage, body[offset..offset + size].to_vec()));
    }
    Ok(out)
}
