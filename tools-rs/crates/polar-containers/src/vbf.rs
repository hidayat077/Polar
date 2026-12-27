//! Virtuos `SRYK` (`.vbf`) archive reader (port of `dm/gfx/tools/vbf.py`).

use std::io::Read;

use flate2::read::ZlibDecoder;
use polar_core::romfs::ReadAt;
use polar_core::{PolarError, Result};

/// One entry in a Virtuos `SRYK` archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VbfEntry {
    pub name: String,
    pub size: usize,
    pub offset: u64,
    pub lengths: Vec<u16>,
}

fn le_u16(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}

fn le_u32(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

fn le_u64(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes([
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

/// Parse all present file entries from an `SRYK` VBF archive.
pub fn entries<R: ReadAt + ?Sized>(reader: &R) -> Result<Vec<VbfEntry>> {
    if reader.len() < 16 {
        return Err(PolarError::InvalidInput("not a VBF archive".to_owned()));
    }
    let head0 = reader.read_range(0, 16)?;
    if &head0[..4] != b"SRYK" {
        return Err(PolarError::InvalidInput("not a VBF archive".to_owned()));
    }
    let hlen = le_u32(&head0, 4) as usize;
    let count = le_u64(&head0, 8) as usize;
    let min_hlen = count
        .checked_mul(64)
        .and_then(|v| v.checked_add(20))
        .ok_or_else(|| PolarError::InvalidInput("invalid VBF header length".to_owned()))?;
    if hlen < min_hlen || hlen > (256 << 20) {
        return Err(PolarError::InvalidInput(
            "invalid VBF header length".to_owned(),
        ));
    }
    let head = reader.read_range(0, hlen)?;
    let strings = 16 + count * 64;
    let slen = le_u32(&head, strings) as usize;
    let blocks = strings
        .checked_add(slen)
        .ok_or_else(|| PolarError::InvalidInput("invalid VBF string table".to_owned()))?;
    if slen < 4 || blocks > hlen {
        return Err(PolarError::InvalidInput(
            "invalid VBF string table".to_owned(),
        ));
    }
    let mut out = Vec::new();
    for i in 0..count {
        let rec = 16 + count * 32 + i * 32;
        let bi = le_u32(&head, rec) as usize;
        let size = le_u64(&head, rec + 8) as usize;
        let offset = le_u64(&head, rec + 16);
        let name_off = le_u64(&head, rec + 24) as usize;
        if offset == u64::MAX {
            continue;
        }
        let start = strings + 4 + name_off;
        if start < strings + 4 || start >= blocks {
            return Err(PolarError::InvalidInput(
                "invalid VBF name offset".to_owned(),
            ));
        }
        let rel_end = memchr::memchr(0, &head[start..blocks])
            .ok_or_else(|| PolarError::InvalidInput("unterminated VBF name".to_owned()))?;
        let name = std::str::from_utf8(&head[start..start + rel_end])
            .map_err(|_| PolarError::InvalidInput("invalid UTF-8 VBF name".to_owned()))?
            .to_owned();
        let n = size.div_ceil(65536);
        if blocks + (bi + n) * 2 > hlen || offset < hlen as u64 {
            return Err(PolarError::InvalidInput(
                "invalid VBF block range".to_owned(),
            ));
        }
        let mut lengths = Vec::with_capacity(n);
        for k in 0..n {
            lengths.push(le_u16(&head, blocks + (bi + k) * 2));
        }
        out.push(VbfEntry {
            name,
            size,
            offset,
            lengths,
        });
    }
    Ok(out)
}

/// Read and decompress one `SRYK` VBF entry.
pub fn read_entry<R: ReadAt + ?Sized>(reader: &R, entry: &VbfEntry) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(entry.size);
    let mut pos = entry.offset;
    let mut rem = entry.size;
    for &raw_len in &entry.lengths {
        let n = rem.min(65536);
        let length = if raw_len == 0 {
            65536
        } else {
            usize::from(raw_len)
        };
        let data = reader.read_range(pos, length)?;
        pos += length as u64;
        if length != n {
            let mut dec = ZlibDecoder::new(data.as_slice());
            let mut buf = Vec::with_capacity(n);
            let mut limited = (&mut dec).take((n + 1) as u64);
            limited.read_to_end(&mut buf).map_err(|_| {
                PolarError::InvalidInput(format!("{}: invalid VBF compressed block", entry.name))
            })?;
            if buf.len() != n || (dec.total_in() as usize) != data.len() {
                return Err(PolarError::InvalidInput(format!(
                    "{}: invalid VBF compressed block",
                    entry.name
                )));
            }
            out.extend_from_slice(&buf);
        } else {
            out.extend_from_slice(&data);
        }
        rem -= n;
    }
    Ok(out)
}
