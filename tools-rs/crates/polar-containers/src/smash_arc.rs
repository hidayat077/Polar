//! Super Smash Bros. Ultimate `data.arc` reader (port of `dm/gfx/tools/smash_arc.py`).

use std::collections::BTreeSet;

use polar_core::romfs::ReadAt;
use polar_core::{PolarError, Result};

pub const MAGIC: [u8; 8] = 0xabcd_ef98_7654_3210u64.to_le_bytes();
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// One file entry in `data.arc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmashArcEntry {
    pub path_hash40: u64,
    pub offset: u64,
    pub stored_size: usize,
    pub size: usize,
    pub ext_hash40: u64,
}

/// Compute Hash40 `(crc32(s) | (len << 32))`.
pub fn hash40(s: &str) -> u64 {
    u64::from(crc32fast::hash(s.as_bytes())) | ((s.len() as u64) << 32)
}

fn le_u32(d: &[u8], o: usize) -> Result<u32> {
    let s = d
        .get(o..o + 4)
        .ok_or_else(|| PolarError::InvalidInput("data.arc truncated u32".to_owned()))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn le_u64(d: &[u8], o: usize) -> Result<u64> {
    let s = d
        .get(o..o + 8)
        .ok_or_else(|| PolarError::InvalidInput("data.arc truncated u64".to_owned()))?;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

/// Parse current files in `data.arc` sorted by absolute offset, or `Ok(None)` if not `data.arc`.
pub fn files<R: ReadAt + ?Sized>(reader: &R, regions: bool) -> Result<Option<Vec<SmashArcEntry>>> {
    let label = reader.label();
    if reader.len() < 0x38 {
        return Ok(None);
    }
    let h = reader.read_range(0, 0x38)?;
    if h[..8] != MAGIC {
        return Ok(None);
    }
    let file_off = le_u64(&h, 0x10)?;
    let fs_off = le_u64(&h, 0x20)?;
    let fsh = reader.read_range(fs_off, 16)?;
    let size = le_u32(&fsh, 4)? as usize;
    let stored = le_u32(&fsh, 8)? as usize;
    let comp = reader.read_range(fs_off + 16, stored)?;
    let fs = zstd::stream::decode_all(comp.as_slice()).map_err(|e| {
        PolarError::InvalidInput(format!(
            "{label}: file system table zstd decode failed: {e}"
        ))
    })?;
    if fs.len() != size {
        return Err(PolarError::InvalidInput(format!(
            "{label}: file system table inflates to {:#x} bytes, its header says {size:#x}",
            fs.len()
        )));
    }
    let tsize = le_u32(&fs, 0)? as usize;
    let n_paths = le_u32(&fs, 4)? as usize;
    let n_idx = le_u32(&fs, 8)? as usize;
    let n_dirs = le_u32(&fs, 12)? as usize;
    let n_off1 = le_u32(&fs, 16)? as usize;
    let n_hfold = le_u32(&fs, 20)? as usize;
    let n_info = le_u32(&fs, 24)? as usize;
    let n_sub = le_u32(&fs, 28)? as usize;
    let n_data = le_u32(&fs, 32)? as usize;
    let n_off2 = le_u32(&fs, 36)? as usize;
    let n_data2 = le_u32(&fs, 40)? as usize;

    let region_count = usize::from(*fs.get(0x38).ok_or_else(|| {
        PolarError::InvalidInput(format!("{label}: truncated file system header"))
    })?);
    let version = le_u32(&fs, 0x3c)?;
    let extra_dirs = le_u32(&fs, 0x40)? as usize;
    let extra_files = le_u32(&fs, 0x44)? as usize;
    let extra_f2d = le_u32(&fs, 0x50)? as usize;

    let mut o = 0x58 + region_count * 12;
    let qd = le_u32(&fs, o)? as usize;
    let sh = le_u32(&fs, o + 4)? as usize;
    let sfi = le_u32(&fs, o + 8)? as usize;
    let soe = le_u32(&fs, o + 12)? as usize;
    o += 16 + qd * 12 + sh * 20 + sfi * 4 + soe * 16;
    let groups = le_u32(&fs, o)? as usize;
    let buckets = le_u32(&fs, o + 4)? as usize;
    o += 8 + buckets * 8 + groups * 8;
    let p_off = o;
    o += n_paths * 32;
    let idx_off = o;
    o += n_idx * 8 + n_dirs * (8 + 0x34);
    let do_off = o;
    let n_do = n_off1 + n_off2 + extra_dirs;
    o += n_do * 0x1c + n_hfold * 8;
    let fi_off = o;
    let n_fi = n_info + n_data2 + extra_files;
    o += n_fi * 16;
    let f2d_off = o;
    let n_f2d = n_sub + n_data2 + extra_f2d;
    o += n_f2d * 12;
    let fd_off = o;
    let n_fd = n_data + n_data2 + extra_files;
    o += n_fd * 16;

    if o > tsize {
        return Err(PolarError::InvalidInput(format!(
            "{label}: version {version:#x}: the file system table does not have the layout this reader knows (it would end at {o:#x} of {tsize:#x})"
        )));
    }

    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for i in 0..n_paths {
        let c = le_u32(&fs, p_off + 32 * i)?;
        let w = le_u32(&fs, p_off + 32 * i + 4)?;
        let k = (w >> 8) as usize;
        if k >= n_idx {
            continue;
        }
        let fii = le_u32(&fs, idx_off + 8 * k + 4)? as usize;
        if fii >= n_fi {
            continue;
        }
        let f2d0 = le_u32(&fs, fi_off + 16 * fii + 8)? as usize;
        let flags = le_u32(&fs, fi_off + 16 * fii + 12)?;
        let count = if regions && (flags & 0x8000) != 0 {
            region_count
        } else {
            1
        };
        for f2di in f2d0..(f2d0 + count) {
            if f2di >= n_f2d {
                break;
            }
            let doi = le_u32(&fs, f2d_off + 12 * f2di)? as usize;
            let fdi = le_u32(&fs, f2d_off + 12 * f2di + 4)? as usize;
            if doi >= n_do || fdi >= n_fd {
                continue;
            }
            let off_in = le_u32(&fs, fd_off + 16 * fdi)?;
            let csz = le_u32(&fs, fd_off + 16 * fdi + 4)? as usize;
            let usz = le_u32(&fs, fd_off + 16 * fdi + 8)? as usize;
            let dir_off = le_u64(&fs, do_off + 0x1c * doi)?;
            let at = file_off + dir_off + 4 * u64::from(off_in);
            if csz == 0 || !seen.insert(at) {
                continue;
            }
            let ec = le_u32(&fs, p_off + 32 * i + 8)?;
            let ew = le_u32(&fs, p_off + 32 * i + 12)?;
            out.push(SmashArcEntry {
                path_hash40: u64::from(c) | (u64::from(w & 0xff) << 32),
                offset: at,
                stored_size: csz,
                size: usz,
                ext_hash40: u64::from(ec) | (u64::from(ew & 0xff) << 32),
            });
        }
    }
    out.sort_by_key(|e| e.offset);
    Ok(Some(out))
}

/// Read and (if zstd-framed) decompress one entry from `data.arc`.
pub fn read_entry<R: ReadAt + ?Sized>(reader: &R, e: SmashArcEntry) -> Result<Vec<u8>> {
    let d = reader.read_range(e.offset, e.stored_size)?;
    if d.starts_with(&ZSTD_MAGIC) {
        zstd::stream::decode_all(d.as_slice()).map_err(|err| {
            PolarError::InvalidInput(format!("{}: zstd decode failed: {err}", reader.label()))
        })
    } else {
        let end = e.size.min(d.len());
        Ok(d[..end].to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash40_nro_matches() {
        let h = hash40("nro");
        assert_eq!(h >> 32, 3);
        assert_eq!(h & 0xffff_ffff, u64::from(crc32fast::hash(b"nro")));
    }
}
