//! Ubisoft Anvil scimitar (`.forge`) archive & THFIRE Oodle block reader
//! (port of `dm/gfx/tools/forge.py`).

use memchr::memmem;
use polar_core::romfs::ReadAt;
use polar_core::{PolarError, Result};

pub const SCIMITAR_MAGIC: &[u8; 9] = b"scimitar\x00";
pub const THFIRE_MAGIC: [u8; 8] = [0x33, 0xaa, 0xfb, 0x57, 0x99, 0xfa, 0x04, 0x10];
const MAX_ENTRIES: usize = 1_000_000;
const MAX_MEMBER: usize = 256 << 20;

/// One indexed entry inside a scimitar `.forge` archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForgeEntry {
    pub offset: u64,
    pub file_data_id: u64,
    pub stored_size: usize,
}

fn check_range(offset: u64, size: u64, end: u64, what: &str) -> Result<()> {
    if offset > end || size > end - offset {
        return Err(PolarError::InvalidInput(format!(
            "{what}: range {offset:#x}+{size:#x} exceeds {end:#x} bytes"
        )));
    }
    Ok(())
}

fn le_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn le_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn le_u64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes([
        b[o],
        b[o + 1],
        b[o + 2],
        b[o + 3],
        b[o + 4],
        b[o + 5],
        b[o + 6],
        b[o + 7],
    ])
}

/// Parse scimitar `.forge` entries sorted by offset, or `Ok(None)` if not a scimitar archive.
pub fn entries<R: ReadAt + ?Sized>(reader: &R) -> Result<Option<Vec<ForgeEntry>>> {
    let size = reader.len();
    if size < 0x20 {
        return Ok(None);
    }
    let head = reader.read_range(0, 0x20)?;
    if &head[..9] != SCIMITAR_MAGIC {
        return Ok(None);
    }
    let label = reader.label();
    let ver = le_u32(&head, 9);
    let hdr_off = le_u64(&head, 0x0d);
    if ver != 0x1c {
        return Err(PolarError::InvalidInput(format!(
            "{label}: unsupported scimitar .forge version {ver:#x}"
        )));
    }
    check_range(hdr_off, 0x40, size, &format!("{label}: scimitar header"))?;
    let hdr = reader.read_range(hdr_off, 0x40)?;
    let count = le_u32(&hdr, 0) as usize;
    if count > MAX_ENTRIES {
        return Err(PolarError::InvalidInput(format!(
            "{label}: invalid scimitar entry count {count}"
        )));
    }
    if count == 0 {
        return Ok(Some(Vec::new()));
    }
    let table_off = le_u64(&hdr, 0x34);
    let table_bytes = (count as u64) * 20;
    check_range(
        table_off,
        table_bytes,
        size,
        &format!("{label}: scimitar index table"),
    )?;
    let table = reader.read_range(table_off, table_bytes as usize)?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = i * 20;
        let off = le_u64(&table, base);
        let fid = le_u64(&table, base + 8);
        let stored = le_u32(&table, base + 16) as usize;
        if off == 0 || stored < 0x13 {
            continue;
        }
        check_range(
            off,
            stored as u64,
            size,
            &format!("{label}: entry {fid:#x}"),
        )?;
        if stored > MAX_MEMBER {
            return Err(PolarError::InvalidInput(format!(
                "{label}: entry {fid:#x} exceeds max size ({stored} bytes)"
            )));
        }
        out.push(ForgeEntry {
            offset: off,
            file_data_id: fid,
            stored_size: stored,
        });
    }
    out.sort_by_key(|e| (e.offset, e.file_data_id, e.stored_size));
    Ok(Some(out))
}

/// Probe whether any entry contains compressed THFIRE Oodle (codec 10) chunks.
pub fn needs_oodle<R: ReadAt + ?Sized>(reader: &R) -> bool {
    let Ok(Some(ents)) = entries(reader) else {
        return false;
    };
    for e in ents {
        if e.stored_size < 27 {
            continue;
        }
        let Ok(buf) = reader.read_range(e.offset, e.stored_size.min(0x100)) else {
            continue;
        };
        let mut pos = 0usize;
        while pos < buf.len() {
            let Some(rel) = memmem::find(&buf[pos..], &THFIRE_MAGIC) else {
                break;
            };
            let p = pos + rel;
            if p + 19 > buf.len() {
                break;
            }
            let ver = le_u16(&buf, p + 8);
            let comp = buf[p + 10];
            let n = le_u32(&buf, p + 15) as usize;
            let cur = p + 19;
            if ver == 3 && (1..=100_000).contains(&n) && cur + n * 8 <= buf.len() {
                let mut skip = n * 8;
                for i in 0..n {
                    let u = le_u32(&buf, cur + i * 8);
                    let c = le_u32(&buf, cur + i * 8 + 4);
                    if u != c && comp == 10 {
                        return true;
                    }
                    skip = skip.saturating_add(c as usize + 4);
                }
                pos = cur.saturating_add(skip);
            } else {
                pos = p + 8;
            }
        }
    }
    false
}

/// Decode raw or THFIRE-framed blocks from one scimitar entry buffer.
pub fn decode_blocks<F>(data: &[u8], mut decode: Option<F>, label: &str) -> Result<Vec<Vec<u8>>>
where
    F: FnMut(&[u8], usize) -> Result<Vec<u8>>,
{
    if !data.starts_with(&THFIRE_MAGIC) {
        return Ok(vec![data.to_vec()]);
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let Some(rel) = memmem::find(&data[pos..], &THFIRE_MAGIC) else {
            break;
        };
        let p = pos + rel;
        if p + 19 > data.len() {
            return Err(PolarError::InvalidInput(format!(
                "{label}: truncated THFIRE header at {p:#x}"
            )));
        }
        let ver = le_u16(data, p + 8);
        let comp = data[p + 10];
        let n = le_u32(data, p + 15) as usize;
        if ver != 3 || !(1..=100_000).contains(&n) {
            return Err(PolarError::InvalidInput(format!(
                "{label}: unsupported THFIRE header (version {ver}, chunks {n}) at {p:#x}"
            )));
        }
        let mut cur = p + 19;
        if cur + n * 8 > data.len() {
            return Err(PolarError::InvalidInput(format!(
                "{label}: truncated THFIRE chunk table at {p:#x}"
            )));
        }
        let mut chunks = Vec::with_capacity(n);
        for i in 0..n {
            let raw_len = le_u32(data, cur + i * 8) as usize;
            let packed_len = le_u32(data, cur + i * 8 + 4) as usize;
            chunks.push((raw_len, packed_len));
        }
        cur += n * 8;
        let mut buf = Vec::new();
        for (raw_len, packed_len) in chunks {
            if cur + 4 + packed_len > data.len() {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: truncated THFIRE chunk at {cur:#x}"
                )));
            }
            cur += 4;
            let raw = &data[cur..cur + packed_len];
            cur += packed_len;
            if packed_len == raw_len {
                buf.extend_from_slice(raw);
            } else if comp == 10 {
                let dec_fn = decode.as_mut().ok_or_else(|| {
                    PolarError::InvalidInput(format!(
                        "{label}: Oodle decoder required for compressed THFIRE chunk"
                    ))
                })?;
                let dec = dec_fn(raw, raw_len)?;
                if dec.len() != raw_len {
                    return Err(PolarError::InvalidInput(format!(
                        "{label}: Oodle decoded {} bytes, expected {raw_len}",
                        dec.len()
                    )));
                }
                buf.extend_from_slice(&dec);
            } else {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: unsupported THFIRE codec {comp}"
                )));
            }
        }
        out.push(buf);
        pos = cur;
    }
    Ok(out)
}

/// Read and decode one `.forge` entry via `ReadAt`.
pub fn read_entry<R, F>(
    reader: &R,
    entry: ForgeEntry,
    decode: Option<F>,
    label: &str,
) -> Result<Vec<Vec<u8>>>
where
    R: ReadAt + ?Sized,
    F: FnMut(&[u8], usize) -> Result<Vec<u8>>,
{
    let data = reader.read_range(entry.offset, entry.stored_size)?;
    let full_label = format!("{label}#{:x}", entry.file_data_id);
    decode_blocks(&data, decode, &full_label)
}
