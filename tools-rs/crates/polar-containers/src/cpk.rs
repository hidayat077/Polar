//! CRI CPK archive reader and CRILAYLA decompressor (port of `dm/gfx/tools/cpk.py`).

use std::collections::BTreeMap;

use polar_core::romfs::ReadAt;
use polar_core::{PolarError, Result};

/// One file entry inside a CRI CPK archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpkEntry {
    pub name: String,
    pub offset: u64,
    pub stored_size: usize,
    pub extract_size: usize,
}

#[derive(Debug, Clone)]
enum UtfVal {
    U64(u64),
    I64(i64),
    Other,
    Str(String),
    Null,
}

impl UtfVal {
    fn as_u64(&self) -> Option<u64> {
        match *self {
            Self::U64(v) => Some(v),
            Self::I64(v) if v >= 0 => Some(v as u64),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }
}

/// Unmask a masked CRI `@UTF` table (Unicorn Overlord).
pub fn unmask(b: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; b.len()];
    let mut m: u16 = 0x655f;
    for (slot, &x) in out.iter_mut().zip(b.iter()) {
        *slot = x ^ (m as u8);
        m = m.wrapping_mul(0x4115);
    }
    out
}

fn utf_at(d: &[u8], o: usize, n: usize) -> Result<Vec<u8>> {
    let end = o
        .checked_add(n)
        .ok_or_else(|| PolarError::InvalidInput("CPK @UTF range overflow".to_owned()))?;
    let t = d
        .get(o..end)
        .ok_or_else(|| PolarError::InvalidInput("CPK @UTF range out of bounds".to_owned()))?;
    if t.starts_with(b"@UTF") {
        Ok(t.to_vec())
    } else {
        Ok(unmask(t))
    }
}

fn be_u16(d: &[u8], o: usize) -> Result<u16> {
    let s = d
        .get(o..o + 2)
        .ok_or_else(|| PolarError::InvalidInput("CPK truncated u16".to_owned()))?;
    Ok(u16::from_be_bytes([s[0], s[1]]))
}

fn be_u32(d: &[u8], o: usize) -> Result<u32> {
    let s = d
        .get(o..o + 4)
        .ok_or_else(|| PolarError::InvalidInput("CPK truncated u32".to_owned()))?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be_u64(d: &[u8], o: usize) -> Result<u64> {
    let s = d
        .get(o..o + 8)
        .ok_or_else(|| PolarError::InvalidInput("CPK truncated u64".to_owned()))?;
    Ok(u64::from_be_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn parse_utf(d: &[u8], o: usize) -> Result<(String, Vec<BTreeMap<String, UtfVal>>)> {
    if d.get(o..o + 4) != Some(b"@UTF") {
        return Err(PolarError::InvalidInput(format!("no @UTF table at {o:#x}")));
    }
    let ro = usize::from(be_u16(d, o + 10)?);
    let so = be_u32(d, o + 12)? as usize;
    let doff = be_u32(d, o + 16)? as usize;
    let tn = be_u32(d, o + 20)? as usize;
    let nc = usize::from(be_u16(d, o + 24)?);
    let rw = usize::from(be_u16(d, o + 26)?);
    let nr = be_u32(d, o + 28)? as usize;
    let b = o + 8;

    let read_sz = |off: usize| -> Result<String> {
        let start = b
            .checked_add(so)
            .and_then(|v| v.checked_add(off))
            .ok_or_else(|| PolarError::InvalidInput("@UTF string offset overflow".to_owned()))?;
        let slice = d.get(start..).ok_or_else(|| {
            PolarError::InvalidInput("@UTF string offset out of bounds".to_owned())
        })?;
        let end = memchr::memchr(0, slice)
            .ok_or_else(|| PolarError::InvalidInput("@UTF unterminated string".to_owned()))?;
        Ok(String::from_utf8_lossy(&slice[..end]).into_owned())
    };

    let read_val = |t: u8, p: usize| -> Result<(UtfVal, usize)> {
        match t {
            0 => Ok((
                UtfVal::U64(u64::from(
                    *d.get(p)
                        .ok_or_else(|| PolarError::InvalidInput("@UTF EOF".to_owned()))?,
                )),
                1,
            )),
            1 => Ok((
                UtfVal::I64(i64::from(
                    *d.get(p)
                        .ok_or_else(|| PolarError::InvalidInput("@UTF EOF".to_owned()))?
                        as i8,
                )),
                1,
            )),
            2 => Ok((UtfVal::U64(u64::from(be_u16(d, p)?)), 2)),
            3 => Ok((UtfVal::I64(i64::from(be_u16(d, p)? as i16)), 2)),
            4 => Ok((UtfVal::U64(u64::from(be_u32(d, p)?)), 4)),
            5 => Ok((UtfVal::I64(i64::from(be_u32(d, p)? as i32)), 4)),
            6 => Ok((UtfVal::U64(be_u64(d, p)?), 8)),
            7 => Ok((UtfVal::I64(be_u64(d, p)? as i64), 8)),
            8 => {
                let _ = be_u32(d, p)?;
                Ok((UtfVal::Other, 4))
            }
            0xa => Ok((UtfVal::Str(read_sz(be_u32(d, p)? as usize)?), 4)),
            0xb => {
                let a = be_u32(d, p)? as usize;
                let n = be_u32(d, p + 4)? as usize;
                let start = b
                    .checked_add(doff)
                    .and_then(|v| v.checked_add(a))
                    .ok_or_else(|| {
                        PolarError::InvalidInput("@UTF data offset overflow".to_owned())
                    })?;
                let end = start
                    .checked_add(n)
                    .ok_or_else(|| PolarError::InvalidInput("@UTF data end overflow".to_owned()))?;
                if end > d.len() {
                    return Err(PolarError::InvalidInput(
                        "@UTF data out of bounds".to_owned(),
                    ));
                }
                Ok((UtfVal::Other, 8))
            }
            _ => Err(PolarError::InvalidInput(format!("@UTF column type {t:#x}"))),
        }
    };

    enum ColKind {
        Const(UtfVal),
        Row(u8),
        Zero,
    }
    let mut cols = Vec::with_capacity(nc);
    let mut p = o + 0x20;
    for _ in 0..nc {
        let fl = *d
            .get(p)
            .ok_or_else(|| PolarError::InvalidInput("@UTF truncated column".to_owned()))?;
        let name = read_sz(be_u32(d, p + 1)? as usize)?;
        p += 5;
        let st = fl & 0xf0;
        let t = fl & 0x0f;
        match st {
            0x30 => {
                let (v, n) = read_val(t, p)?;
                p += n;
                cols.push((name, ColKind::Const(v)));
            }
            0x50 => cols.push((name, ColKind::Row(t))),
            _ => cols.push((name, ColKind::Zero)),
        }
    }

    let mut rows = Vec::with_capacity(nr);
    for i in 0..nr {
        let mut rp = b
            .checked_add(ro)
            .and_then(|v| v.checked_add(i.checked_mul(rw)?))
            .ok_or_else(|| PolarError::InvalidInput("@UTF row offset overflow".to_owned()))?;
        let mut row = BTreeMap::new();
        for (name, kind) in &cols {
            match kind {
                ColKind::Row(t) => {
                    let (v, n) = read_val(*t, rp)?;
                    rp += n;
                    row.insert(name.clone(), v);
                }
                ColKind::Const(v) => {
                    row.insert(name.clone(), v.clone());
                }
                ColKind::Zero => {
                    row.insert(name.clone(), UtfVal::Null);
                }
            }
        }
        rows.push(row);
    }

    Ok((read_sz(tn)?, rows))
}

/// Read all file entries from a CRI CPK archive's TOC.
pub fn files<R: ReadAt + ?Sized>(reader: &R) -> Result<Vec<CpkEntry>> {
    let label = reader.label();
    let mut h = reader.read_prefix_at(0, 0x800)?;
    if h.len() < 0x10 || &h[..4] != b"CPK " {
        return Err(PolarError::InvalidInput(format!("{label}: not a CPK")));
    }
    let n = u32::from_le_bytes([h[8], h[9], h[10], h[11]]) as usize;
    if 0x10 + n > h.len() {
        h = reader.read_range(0, 0x10 + n)?;
    }
    let (_, hd_rows) = parse_utf(&utf_at(&h, 0x10, n)?, 0)?;
    let hd = hd_rows
        .first()
        .ok_or_else(|| PolarError::InvalidInput(format!("{label}: empty CPK header")))?;
    let toc = hd.get("TocOffset").and_then(UtfVal::as_u64).unwrap_or(0);
    let ctt = hd
        .get("ContentOffset")
        .and_then(UtfVal::as_u64)
        .unwrap_or(0);
    if toc == 0 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: no TOC (ITOC only is not read)"
        )));
    }
    let t_hdr = reader.read_range(toc, 0x10)?;
    if &t_hdr[..4] != b"TOC " {
        return Err(PolarError::InvalidInput(format!(
            "{label}: no TOC at {toc:#x}"
        )));
    }
    let tn = u32::from_le_bytes([t_hdr[8], t_hdr[9], t_hdr[10], t_hdr[11]]) as usize;
    let t_raw = reader.read_range(toc + 0x10, tn)?;
    let t = utf_at(&t_raw, 0, tn)?;
    let (_, rows) = parse_utf(&t, 0)?;
    let base = if ctt != 0 { toc.min(ctt) } else { toc };
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let dir = r.get("DirName").and_then(UtfVal::as_str).unwrap_or("");
        let fname = r.get("FileName").and_then(UtfVal::as_str).ok_or_else(|| {
            PolarError::InvalidInput(format!("{label}: TOC row missing FileName"))
        })?;
        let name = if dir.is_empty() {
            fname.to_owned()
        } else {
            format!("{dir}/{fname}")
        };
        let foff = r
            .get("FileOffset")
            .and_then(UtfVal::as_u64)
            .ok_or_else(|| PolarError::InvalidInput(format!("{label}: missing FileOffset")))?;
        let fsz = r
            .get("FileSize")
            .and_then(UtfVal::as_u64)
            .ok_or_else(|| PolarError::InvalidInput(format!("{label}: missing FileSize")))?
            as usize;
        let esz = r
            .get("ExtractSize")
            .and_then(UtfVal::as_u64)
            .map(|v| v as usize)
            .unwrap_or(fsz);
        out.push(CpkEntry {
            name,
            offset: base.saturating_add(foff),
            stored_size: fsz,
            extract_size: esz,
        });
    }
    Ok(out)
}

/// Decompress a `CRILAYLA` payload using a direct backward bit reader (no string expansion).
pub fn crilayla(c: &[u8]) -> Result<Vec<u8>> {
    if c.len() < 0x10 || &c[..8] != b"CRILAYLA" {
        return Err(PolarError::InvalidInput("not CRILAYLA".to_owned()));
    }
    let usz = u32::from_le_bytes([c[8], c[9], c[10], c[11]]) as usize;
    let csz = u32::from_le_bytes([c[12], c[13], c[14], c[15]]) as usize;
    let raw_head_off = 0x10usize
        .checked_add(csz)
        .ok_or_else(|| PolarError::InvalidInput("CRILAYLA size overflow".to_owned()))?;
    if raw_head_off + 0x100 > c.len() {
        return Err(PolarError::InvalidInput(
            "CRILAYLA buffer truncated".to_owned(),
        ));
    }
    let out_len = usz
        .checked_add(0x100)
        .ok_or_else(|| PolarError::InvalidInput("CRILAYLA output overflow".to_owned()))?;
    let mut out = vec![0u8; out_len];
    out[..0x100].copy_from_slice(&c[raw_head_off..raw_head_off + 0x100]);

    let comp = &c[0x10..raw_head_off];
    let mut byte_pos = comp.len(); // reads backwards from comp[len - 1] down to comp[0]
    let mut bit_buf: u32 = 0;
    let mut bit_cnt: u32 = 0;

    let read_bits =
        |n: u32, byte_pos: &mut usize, bit_buf: &mut u32, bit_cnt: &mut u32| -> Result<u32> {
            while *bit_cnt < n {
                if *byte_pos == 0 {
                    return Err(PolarError::InvalidInput(
                        "CRILAYLA bitstream underflow".to_owned(),
                    ));
                }
                *byte_pos -= 1;
                *bit_buf = (*bit_buf << 8) | u32::from(comp[*byte_pos]);
                *bit_cnt += 8;
            }
            *bit_cnt -= n;
            let val = (*bit_buf >> *bit_cnt) & ((1u32 << n) - 1);
            Ok(val)
        };

    let mut w = out_len;
    while w > 0x100 {
        let flag = read_bits(1, &mut byte_pos, &mut bit_buf, &mut bit_cnt)?;
        if flag == 1 {
            let back = (read_bits(13, &mut byte_pos, &mut bit_buf, &mut bit_cnt)? as usize) + 3;
            let mut v = read_bits(2, &mut byte_pos, &mut bit_buf, &mut bit_cnt)? as usize;
            let mut ln = 3 + v;
            if v == 3 {
                v = read_bits(3, &mut byte_pos, &mut bit_buf, &mut bit_cnt)? as usize;
                ln += v;
                if v == 7 {
                    v = read_bits(5, &mut byte_pos, &mut bit_buf, &mut bit_cnt)? as usize;
                    ln += v;
                    if v == 31 {
                        loop {
                            v = read_bits(8, &mut byte_pos, &mut bit_buf, &mut bit_cnt)? as usize;
                            ln += v;
                            if v != 255 {
                                break;
                            }
                        }
                    }
                }
            }
            if w < 0x100 + ln || w - 1 + back >= out_len {
                return Err(PolarError::InvalidInput(
                    "CRILAYLA match out of bounds".to_owned(),
                ));
            }
            for _ in 0..ln {
                w -= 1;
                out[w] = out[w + back];
            }
        } else {
            let lit = read_bits(8, &mut byte_pos, &mut bit_buf, &mut bit_cnt)? as u8;
            w -= 1;
            out[w] = lit;
        }
    }
    Ok(out)
}

/// Read and (if CRILAYLA-compressed) decompress one CPK entry.
pub fn read_entry<R: ReadAt + ?Sized>(reader: &R, ent: &CpkEntry) -> Result<Vec<u8>> {
    let raw = reader.read_range(ent.offset, ent.stored_size)?;
    let data = if ent.stored_size != ent.extract_size || raw.starts_with(b"CRILAYLA") {
        crilayla(&raw)?
    } else {
        raw
    };
    if data.len() != ent.extract_size {
        return Err(PolarError::InvalidInput(format!(
            "{}#{}: {} bytes, the TOC says {}",
            reader.label(),
            ent.name,
            data.len(),
            ent.extract_size
        )));
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unmask_is_involution() {
        let plain = b"@UTF\x00\x00\x01\x23hello world";
        let masked = unmask(plain);
        assert_ne!(&masked, plain);
        assert_eq!(unmask(&masked), plain);
    }
}
