//! Level-5 and Falcom VFS3 archive readers, plus legacy zstd v0.4 FFI (`libzstdlegacy.so`)
//! for early VFS3 `.pac` assets (port of `dm/gfx/tools/vfs3.py` and `shader_split.py::vfs_pack`).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::process::{Command, Stdio};

use polar_core::romfs::ReadAt;
use polar_core::{PolarError, Result};

pub const HEADER: &[u8; 12] = b"VFS3\x10\0\0\0\x01\0\0\0";
const FILE_REC_SIZE: usize = 40;
const SHADER_EXTENSIONS: [&[u8]; 4] = [b".vfxo", b".pfxo", b".gfxo", b".cfxo"];
const MAX_SHADER: usize = 16 << 20;
const MAX_BLOCK: usize = 128 << 10;

fn take_u32(d: &[u8], at: usize) -> Option<u32> {
    let s = d.get(at..at + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn take_i32(d: &[u8], at: usize) -> Option<i32> {
    take_u32(d, at).map(|v| v as i32)
}

fn take_i16(d: &[u8], at: usize) -> Option<i16> {
    let s = d.get(at..at + 2)?;
    Some(i16::from_le_bytes([s[0], s[1]]))
}

fn take_u64(d: &[u8], at: usize) -> Option<u64> {
    let s = d.get(at..at + 8)?;
    Some(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn field_u32(d: &[u8], at: usize, where_label: &str) -> Result<u32> {
    take_u32(d, at).ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "{where_label}: 0x4 bytes at {at:#x} lie outside the {:#x} bytes there are",
            d.len()
        ))
    })
}

fn field_u64(d: &[u8], at: usize, where_label: &str) -> Result<u64> {
    take_u64(d, at).ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "{where_label}: 0x8 bytes at {at:#x} lie outside the {:#x} bytes there are",
            d.len()
        ))
    })
}

fn build_stripped_zstd_frame(
    data: &[u8],
    mut at: usize,
    decoded: usize,
    sizes: &[i32],
    where_label: &str,
) -> Result<Vec<u8>> {
    let mut frame = Vec::with_capacity(9 + sizes.len() * 3 + decoded.min(MAX_SHADER));
    frame.extend_from_slice(&[0x28, 0xb5, 0x2f, 0xfd, 0xa0]);
    frame.extend_from_slice(&(decoded as u32).to_le_bytes());
    let total = sizes.len();
    for (idx, &sz) in sizes.iter().enumerate() {
        let n = sz.unsigned_abs() as usize;
        if n == 0 || n > MAX_BLOCK {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: invalid zstd block lengths"
            )));
        }
        let is_last = usize::from(idx + 1 == total);
        let block_type = if sz > 0 { 4 } else { 0 };
        let hdr = ((n as u32) << 3) | block_type | (is_last as u32);
        let hb = hdr.to_le_bytes();
        frame.extend_from_slice(&hb[..3]);
        let end = at.checked_add(n).ok_or_else(|| {
            PolarError::InvalidInput(format!("{where_label}: zstd block overflow"))
        })?;
        let slice = data.get(at..end).ok_or_else(|| {
            PolarError::InvalidInput(format!("{where_label}: truncated zstd block"))
        })?;
        frame.extend_from_slice(slice);
        at = end;
    }
    Ok(frame)
}

fn decode_zstd_exact(
    frame: &[u8],
    dict: Option<&[u8]>,
    decoded: usize,
    where_label: &str,
) -> Result<Vec<u8>> {
    let body = if let Some(d) = dict {
        let mut dec = zstd::stream::read::Decoder::with_dictionary(frame, d).map_err(|e| {
            PolarError::InvalidInput(format!("{where_label}: invalid zstd data: {e}"))
        })?;
        let mut out = Vec::with_capacity(decoded);
        let mut limited = (&mut dec).take((decoded + 1) as u64);
        limited.read_to_end(&mut out).map_err(|e| {
            PolarError::InvalidInput(format!("{where_label}: invalid zstd data: {e}"))
        })?;
        out
    } else {
        let mut dec = zstd::stream::read::Decoder::new(frame).map_err(|e| {
            PolarError::InvalidInput(format!("{where_label}: invalid zstd data: {e}"))
        })?;
        let mut out = Vec::with_capacity(decoded);
        let mut limited = (&mut dec).take((decoded + 1) as u64);
        limited.read_to_end(&mut out).map_err(|e| {
            PolarError::InvalidInput(format!("{where_label}: invalid zstd data: {e}"))
        })?;
        out
    };
    if body.len() != decoded {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: zstd output does not match the declared size {decoded}"
        )));
    }
    Ok(body)
}

/// Level-5 VFS3 shader members: returns `(member_name, shader_bytes)`.
pub fn shader_members(data: &[u8], label: &str) -> Result<Vec<(String, Vec<u8>)>> {
    let where_label = format!("{label} VFS3");
    let nfolders = field_u32(data, 12, &where_label)? as usize;
    let mut files_at = 16usize
        .checked_add(nfolders.checked_mul(28).ok_or_else(|| {
            PolarError::InvalidInput(format!("{where_label}: invalid folder count"))
        })?)
        .ok_or_else(|| PolarError::InvalidInput(format!("{where_label}: invalid folder offset")))?;
    let nfiles = field_u32(data, files_at, &where_label)? as usize;
    files_at += 4;
    let files_end = files_at
        .checked_add(nfiles.checked_mul(FILE_REC_SIZE).ok_or_else(|| {
            PolarError::InvalidInput(format!("{where_label}: invalid file count"))
        })?)
        .ok_or_else(|| PolarError::InvalidInput(format!("{where_label}: invalid file table")))?;

    let chunks_at = field_u64(data, files_end, &where_label)? as usize;
    let dicts_at = field_u64(data, files_end + 8, &where_label)? as usize;
    let names_at = field_u64(data, files_end + 16, &where_label)? as usize;
    let payload = (files_end + 24 + 15) & !15;
    if !(payload <= chunks_at
        && chunks_at < dicts_at
        && dicts_at < names_at
        && names_at < data.len())
    {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: invalid table offsets"
        )));
    }

    let count = field_u32(data, names_at, &where_label)? as usize;
    if count != nfiles || count > (data.len() - names_at - 4) / 4 {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: invalid file name count {count}"
        )));
    }
    let mut names: BTreeMap<usize, String> = BTreeMap::new();
    let mut pos = names_at + 4;
    for index in 0..nfiles {
        let length = field_u32(data, pos, &where_label)? as usize;
        pos += 4;
        if length > data.len() - pos {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: file name {index} exceeds the name table"
            )));
        }
        if length >= 5 && SHADER_EXTENSIONS.contains(&&data[pos + length - 5..pos + length]) {
            names.insert(
                index,
                String::from_utf8_lossy(&data[pos..pos + length]).into_owned(),
            );
        }
        pos += length;
    }
    if names.is_empty() {
        return Ok(Vec::new());
    }

    let chunk_bytes = field_u32(data, chunks_at, &where_label)? as usize;
    if chunks_at + 4 + chunk_bytes != dicts_at {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: chunk table does not end at the dictionary table"
        )));
    }
    let mut chunks: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
    pos = chunks_at + 4;
    for index in 0..nfiles {
        let length = field_u32(data, pos, &where_label)? as usize;
        pos += 4;
        if !length.is_multiple_of(4) || length > dicts_at.saturating_sub(pos) {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: invalid chunk list for file {index}"
            )));
        }
        if let Some(nm) = names.get(&index) {
            if length > MAX_SHADER {
                return Err(PolarError::InvalidInput(format!(
                    "{where_label}: chunk list for {nm} is too large"
                )));
            }
            chunks.insert(index, (pos, length));
        }
        pos += length;
    }
    if pos != dicts_at {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: wrong number of chunk lists"
        )));
    }

    let ndicts = field_u32(data, dicts_at, &where_label)? as usize;
    let dict_bytes = field_u32(data, dicts_at + 4, &where_label)? as usize;
    pos = dicts_at + 8;
    if pos + dict_bytes != names_at || ndicts > dict_bytes / 4 {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: invalid dictionary table size"
        )));
    }
    let mut dictionaries: Vec<(usize, usize)> = Vec::with_capacity(ndicts);
    for index in 0..ndicts {
        let length = field_u32(data, pos, &where_label)? as usize;
        pos += 4;
        if length > (names_at - pos).min(MAX_SHADER) {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: invalid size of dictionary {index}"
            )));
        }
        dictionaries.push((pos, length));
        pos += length;
    }
    if pos != names_at {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: wrong number of dictionaries"
        )));
    }

    let mut out = Vec::new();
    for rec_i in 0..nfiles {
        let record = files_at + rec_i * FILE_REC_SIZE;
        let off = field_u64(data, record, &where_label)? as usize;
        let stored = field_u64(data, record + 8, &where_label)? as usize;
        let decoded = field_u64(data, record + 16, &where_label)? as usize;
        let index = field_u32(data, record + 28, &where_label)? as usize;
        let folder = field_u32(data, record + 32, &where_label)? as usize;
        let method = take_i16(data, record + 36).unwrap_or(0);
        let dictionary = take_i16(data, record + 38).unwrap_or(-1);
        if index >= nfiles || folder >= nfolders {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: invalid file or directory index at {record:#x}"
            )));
        }
        let Some(raw_name) = names.remove(&index) else {
            continue;
        };
        let name = format!("#{index}/{raw_name}");
        let member_where = format!("{where_label}{name}");
        let at = payload.checked_add(off).ok_or_else(|| {
            PolarError::InvalidInput(format!("{member_where}: invalid shader asset range"))
        })?;
        if stored == 0
            || stored > decoded
            || decoded > MAX_SHADER
            || at > chunks_at
            || stored > chunks_at - at
        {
            return Err(PolarError::InvalidInput(format!(
                "{member_where}: invalid shader asset range"
            )));
        }
        if stored == decoded {
            out.push((name, data[at..at + stored].to_vec()));
            continue;
        }
        if method != 3 || dictionary < -1 || (dictionary >= 0 && (dictionary as usize) >= ndicts) {
            return Err(PolarError::InvalidInput(format!(
                "{member_where}: unsupported compression method or dictionary"
            )));
        }
        let &(cpos, clen) = chunks.get(&index).ok_or_else(|| {
            PolarError::InvalidInput(format!("{member_where}: missing chunk list"))
        })?;
        let mut sizes = Vec::with_capacity(clen / 4);
        let mut sum_abs = 0usize;
        for j in 0..(clen / 4) {
            let s = take_i32(data, cpos + j * 4).unwrap_or(0);
            sum_abs = sum_abs.saturating_add(s.unsigned_abs() as usize);
            sizes.push(s);
        }
        if sum_abs != stored {
            return Err(PolarError::InvalidInput(format!(
                "{member_where}: invalid zstd block lengths"
            )));
        }
        let frame = build_stripped_zstd_frame(data, at, decoded, &sizes, &member_where)?;
        let dict_slice = if dictionary >= 0 {
            let (dp, dl) = dictionaries[dictionary as usize];
            Some(&data[dp..dp + dl])
        } else {
            None
        };
        let body = decode_zstd_exact(&frame, dict_slice, decoded, &member_where)?;
        out.push((name, body));
    }
    if !names.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: missing records for {} shader assets",
            names.len()
        )));
    }
    Ok(out)
}

fn level5_offsets(data: &[u8]) -> Option<(usize, usize, usize, usize)> {
    let nfolders = take_u32(data, 12)? as usize;
    let files_at = 16usize.checked_add(nfolders.checked_mul(28)?)?;
    let nfiles = take_u32(data, files_at)? as usize;
    let chunks_at = take_u64(data, files_at + 4)? as usize;
    let dicts_at = take_u64(data, files_at + 12)? as usize;
    let names_at = take_u64(data, files_at + 20)? as usize;
    let payload = (files_at
        .checked_add(4)?
        .checked_add(nfiles.checked_mul(40)?)?
        .checked_add(24)?
        + 15)
        & !15;
    let chunk_bytes = take_u32(data, chunks_at)? as usize;
    if !(payload <= chunks_at
        && chunks_at < dicts_at
        && dicts_at < names_at
        && names_at <= data.len())
    {
        return None;
    }
    if chunks_at.checked_add(4)?.checked_add(chunk_bytes)? == dicts_at {
        Some((payload, chunks_at, dicts_at, names_at))
    } else {
        None
    }
}

struct FalcomTables {
    payload: usize,
    files: BTreeMap<usize, (u64, u64, u64)>,
    chunks: BTreeMap<usize, Vec<i32>>,
    names: Vec<String>,
}

fn falcom_tables(data: &[u8]) -> Option<FalcomTables> {
    let nfolders = take_u32(data, 12)? as usize;
    let folders_at = 16usize;
    let files_at = folders_at.checked_add(nfolders.checked_mul(28)?)?;
    if files_at.checked_add(4)? > data.len() {
        return None;
    }
    for i in 0..nfolders {
        let idx = take_u32(data, folders_at + 28 * i + 4)? as usize;
        if idx != i {
            return None;
        }
    }
    let nfiles = take_u32(data, files_at)? as usize;
    let files_end = files_at
        .checked_add(4)?
        .checked_add(nfiles.checked_mul(FILE_REC_SIZE)?)?;
    let chunks_at = take_u64(data, files_end)? as usize;
    let names_at = take_u64(data, files_end + 8)? as usize;
    let payload = (files_end.checked_add(16)? + 15) & !15;
    if !(payload <= chunks_at && chunks_at < names_at && names_at <= data.len()) {
        return None;
    }
    let mut files = BTreeMap::new();
    for i in 0..nfiles {
        let rec = files_at + 4 + FILE_REC_SIZE * i;
        let off = take_u64(data, rec)?;
        let stored = take_u64(data, rec + 8)?;
        let decoded = take_u64(data, rec + 16)?;
        let name_idx = take_u32(data, rec + 28)? as usize;
        let folder = take_u32(data, rec + 36)? as usize;
        if name_idx >= nfiles || folder >= nfolders || files.contains_key(&name_idx) {
            return None;
        }
        files.insert(name_idx, (off, stored, decoded));
    }
    if files.len() != nfiles {
        return None;
    }
    let total = take_u32(data, chunks_at)? as usize;
    if chunks_at.checked_add(4)?.checked_add(total)? != names_at {
        return None;
    }
    let mut chunks = BTreeMap::new();
    let mut pos = chunks_at + 4;
    for name_idx in 0..nfiles {
        let length = take_u32(data, pos)? as usize;
        pos += 4;
        if !length.is_multiple_of(4) || pos.checked_add(length)? > names_at {
            return None;
        }
        let mut sizes = Vec::with_capacity(length / 4);
        let mut sum_abs = 0u64;
        for j in 0..(length / 4) {
            let s = take_i32(data, pos + j * 4)?;
            sum_abs = sum_abs.checked_add(u64::from(s.unsigned_abs()))?;
            sizes.push(s);
        }
        if sum_abs != files.get(&name_idx)?.1 {
            return None;
        }
        chunks.insert(name_idx, sizes);
        pos += length;
    }
    if pos != names_at {
        return None;
    }
    let count = take_u32(data, names_at)? as usize;
    if count != nfiles {
        return None;
    }
    let mut names = Vec::with_capacity(nfiles);
    pos = names_at + 4;
    for _ in 0..nfiles {
        let length = take_u32(data, pos)? as usize;
        pos += 4;
        if length > data.len().checked_sub(pos)? {
            return None;
        }
        names.push(String::from_utf8_lossy(&data[pos..pos + length]).into_owned());
        pos += length;
    }
    let dir_count = take_u32(data, pos)? as usize;
    if dir_count != nfolders {
        return None;
    }
    pos += 4;
    for _ in 0..nfolders {
        let length = take_u32(data, pos)? as usize;
        pos += 4;
        if length > data.len().checked_sub(pos)? {
            return None;
        }
        pos += length;
    }
    if pos != data.len() {
        return None;
    }
    Some(FalcomTables {
        payload,
        files,
        chunks,
        names,
    })
}

/// True when `data` is a Falcom VFS3 archive rather than Level-5's layout.
pub fn is_falcom(data: &[u8]) -> bool {
    falcom_tables(data).is_some() && level5_offsets(data).is_none()
}

/// Falcom VFS3 `.shd` shader members.
pub fn falcom_shader_members(data: &[u8], label: &str) -> Result<Vec<(String, Vec<u8>)>> {
    let where_label = format!("{label} VFS3");
    let tables = falcom_tables(data)
        .ok_or_else(|| PolarError::InvalidInput(format!("{where_label}: invalid table offsets")))?;
    let mut out = Vec::new();
    for (name_idx, name) in tables.names.iter().enumerate() {
        if !name.to_ascii_lowercase().ends_with(".shd") {
            continue;
        }
        let &(off, stored, decoded) = tables.files.get(&name_idx).ok_or_else(|| {
            PolarError::InvalidInput(format!("{where_label}: missing file entry {name_idx}"))
        })?;
        let off = off as usize;
        let stored = stored as usize;
        let decoded = decoded as usize;
        let at = tables.payload.checked_add(off).ok_or_else(|| {
            PolarError::InvalidInput(format!("{where_label}#{name_idx}/{name}: offset overflow"))
        })?;
        let member = format!("#{name_idx}/{name}");
        let member_where = format!("{where_label}{member}");
        if stored == 0 || stored > decoded || decoded > MAX_SHADER || at + stored > data.len() {
            return Err(PolarError::InvalidInput(format!(
                "{member_where}: invalid shader asset range"
            )));
        }
        if stored == decoded {
            out.push((member, data[at..at + stored].to_vec()));
            continue;
        }
        let sizes = tables.chunks.get(&name_idx).ok_or_else(|| {
            PolarError::InvalidInput(format!("{member_where}: missing chunk list"))
        })?;
        let sum_abs: usize = sizes.iter().map(|s| s.unsigned_abs() as usize).sum();
        if sum_abs != stored {
            return Err(PolarError::InvalidInput(format!(
                "{member_where}: invalid zstd block lengths"
            )));
        }
        let frame = build_stripped_zstd_frame(data, at, decoded, sizes, &member_where)?;
        let body = decode_zstd_exact(&frame, None, decoded, &member_where)?;
        out.push((member, body));
    }
    Ok(out)
}

/// Extracted shader member `(member_label, decoded_bytes)` pairs.
pub type ShaderMembers = Vec<(String, Vec<u8>)>;

/// Stream shader members from a VFS3 archive via [`ReadAt`] without loading its payload into RAM.
/// Supports both Falcom VFS3 (`.shd`) and Level-5 VFS3 (`.vfxo`/`.pfxo`/`.gfxo`/`.cfxo`).
/// Returns `Ok(None)` when the archive does not match either layout (e.g. early VFS3).
pub fn shader_members_read_at(reader: &dyn ReadAt, label: &str) -> Result<Option<ShaderMembers>> {
    let read_vec = |off: u64, len: usize| -> Result<Vec<u8>> {
        let mut buf = vec![0u8; len];
        reader.read_exact_at(off, &mut buf)?;
        Ok(buf)
    };
    let total_len = reader.len() as usize;
    let where_label = format!("{label} VFS3");
    if total_len < 16 {
        return Ok(None);
    }
    let hdr = read_vec(0, 16)?;
    if hdr.get(..12) != Some(HEADER) {
        return Ok(None);
    }
    let Some(nfolders) = take_u32(&hdr, 12).map(|v| v as usize) else {
        return Ok(None);
    };
    let Some(files_at) = nfolders
        .checked_mul(28)
        .and_then(|n| 16usize.checked_add(n))
    else {
        return Ok(None);
    };
    let Some(nfiles_end) = files_at.checked_add(4) else {
        return Ok(None);
    };
    if nfiles_end > total_len {
        return Ok(None);
    }
    let folders_and_count = read_vec(16, nfiles_end - 16)?;
    let Some(nfiles) = take_u32(&folders_and_count, nfiles_end - 20).map(|v| v as usize) else {
        return Ok(None);
    };
    let Some(files_end) = nfiles
        .checked_mul(FILE_REC_SIZE)
        .and_then(|n| nfiles_end.checked_add(n))
    else {
        return Ok(None);
    };
    let meta_ptrs_end = files_end.saturating_add(24).min(total_len);
    if meta_ptrs_end < files_end.saturating_add(16) || meta_ptrs_end > total_len {
        return Ok(None);
    }
    let rec_buf = read_vec(nfiles_end as u64, meta_ptrs_end - nfiles_end)?;
    let ptrs_off = files_end - nfiles_end;

    // 1. Try Falcom VFS3 layout.
    let falcom_ok = (|| -> Option<(usize, usize, usize)> {
        for i in 0..nfolders {
            let idx = take_u32(&folders_and_count, 28 * i + 4)? as usize;
            if idx != i {
                return None;
            }
        }
        let chunks_at = take_u64(&rec_buf, ptrs_off)? as usize;
        let names_at = take_u64(&rec_buf, ptrs_off + 8)? as usize;
        let payload = (files_end.checked_add(16)? + 15) & !15;
        if payload <= chunks_at && chunks_at < names_at && names_at <= total_len {
            Some((payload, chunks_at, names_at))
        } else {
            None
        }
    })();

    if let Some((payload, chunks_at, names_at)) = falcom_ok {
        let tail = read_vec(chunks_at as u64, total_len - chunks_at)?;
        let c_rel = |abs: usize| abs.checked_sub(chunks_at);
        type FalcomMeta = (
            BTreeMap<usize, (u64, u64, u64)>,
            BTreeMap<usize, Vec<i32>>,
            Vec<String>,
        );
        let parsed = (|| -> Option<FalcomMeta> {
            let mut files = BTreeMap::new();
            for i in 0..nfiles {
                let rec = FILE_REC_SIZE * i;
                let off = take_u64(&rec_buf, rec)?;
                let stored = take_u64(&rec_buf, rec + 8)?;
                let decoded = take_u64(&rec_buf, rec + 16)?;
                let name_idx = take_u32(&rec_buf, rec + 28)? as usize;
                let folder = take_u32(&rec_buf, rec + 36)? as usize;
                if name_idx >= nfiles || folder >= nfolders || files.contains_key(&name_idx) {
                    return None;
                }
                files.insert(name_idx, (off, stored, decoded));
            }
            if files.len() != nfiles {
                return None;
            }
            let total = take_u32(&tail, 0)? as usize;
            let names_rel = c_rel(names_at)?;
            if 4usize.checked_add(total)? != names_rel {
                return None;
            }
            let mut chunks = BTreeMap::new();
            let mut pos = 4usize;
            for name_idx in 0..nfiles {
                let length = take_u32(&tail, pos)? as usize;
                pos += 4;
                if !length.is_multiple_of(4) || pos.checked_add(length)? > names_rel {
                    return None;
                }
                let mut sizes = Vec::with_capacity(length / 4);
                let mut sum_abs = 0u64;
                for j in 0..(length / 4) {
                    let s = take_i32(&tail, pos + j * 4)?;
                    sum_abs = sum_abs.checked_add(u64::from(s.unsigned_abs()))?;
                    sizes.push(s);
                }
                if sum_abs != files.get(&name_idx)?.1 {
                    return None;
                }
                chunks.insert(name_idx, sizes);
                pos += length;
            }
            if pos != names_rel {
                return None;
            }
            let count = take_u32(&tail, names_rel)? as usize;
            if count != nfiles {
                return None;
            }
            let mut names = Vec::with_capacity(nfiles);
            pos = names_rel + 4;
            for _ in 0..nfiles {
                let length = take_u32(&tail, pos)? as usize;
                pos += 4;
                if length > tail.len().checked_sub(pos)? {
                    return None;
                }
                names.push(String::from_utf8_lossy(&tail[pos..pos + length]).into_owned());
                pos += length;
            }
            let dir_count = take_u32(&tail, pos)? as usize;
            if dir_count != nfolders {
                return None;
            }
            pos += 4;
            for _ in 0..nfolders {
                let length = take_u32(&tail, pos)? as usize;
                pos += 4;
                if length > tail.len().checked_sub(pos)? {
                    return None;
                }
                pos += length;
            }
            if pos != tail.len() {
                return None;
            }
            Some((files, chunks, names))
        })();

        if let Some((files, chunks, names)) = parsed {
            let mut out = Vec::new();
            for (name_idx, name) in names.iter().enumerate() {
                if !name.to_ascii_lowercase().ends_with(".shd") {
                    continue;
                }
                let &(off, stored, decoded) = files.get(&name_idx).ok_or_else(|| {
                    PolarError::InvalidInput(format!(
                        "{where_label}: missing file entry {name_idx}"
                    ))
                })?;
                let off = off as usize;
                let stored = stored as usize;
                let decoded = decoded as usize;
                let at = payload.checked_add(off).ok_or_else(|| {
                    PolarError::InvalidInput(format!(
                        "{where_label}#{name_idx}/{name}: offset overflow"
                    ))
                })?;
                let member = format!("#{name_idx}/{name}");
                let member_where = format!("{where_label}{member}");
                if stored == 0
                    || stored > decoded
                    || decoded > MAX_SHADER
                    || at > total_len
                    || stored > total_len - at
                {
                    return Err(PolarError::InvalidInput(format!(
                        "{member_where}: invalid shader asset range"
                    )));
                }
                let raw = read_vec(at as u64, stored)?;
                if stored == decoded {
                    out.push((member, raw));
                    continue;
                }
                let sizes = chunks.get(&name_idx).ok_or_else(|| {
                    PolarError::InvalidInput(format!("{member_where}: missing chunk list"))
                })?;
                let frame = build_stripped_zstd_frame(&raw, 0, decoded, sizes, &member_where)?;
                let body = decode_zstd_exact(&frame, None, decoded, &member_where)?;
                out.push((member, body));
            }
            return Ok(Some(out));
        }
    }

    // 2. Try Level-5 VFS3 layout.
    if meta_ptrs_end < files_end + 24 {
        return Ok(None);
    }
    let Some(chunks_at) = take_u64(&rec_buf, ptrs_off).map(|v| v as usize) else {
        return Ok(None);
    };
    let Some(dicts_at) = take_u64(&rec_buf, ptrs_off + 8).map(|v| v as usize) else {
        return Ok(None);
    };
    let Some(names_at) = take_u64(&rec_buf, ptrs_off + 16).map(|v| v as usize) else {
        return Ok(None);
    };
    let payload = (files_end + 24 + 15) & !15;
    if !(payload <= chunks_at
        && chunks_at < dicts_at
        && dicts_at < names_at
        && names_at < total_len)
    {
        return Ok(None);
    }
    let tail = read_vec(chunks_at as u64, total_len - chunks_at)?;
    let Some(chunk_bytes) = take_u32(&tail, 0).map(|v| v as usize) else {
        return Ok(None);
    };
    let dicts_rel = dicts_at - chunks_at;
    let names_rel = names_at - chunks_at;
    if 4usize.checked_add(chunk_bytes) != Some(dicts_rel) {
        return Ok(None);
    }

    let count = field_u32(&tail, names_rel, &where_label)? as usize;
    if count != nfiles || count > (tail.len() - names_rel - 4) / 4 {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: invalid file name count {count}"
        )));
    }
    let mut names: BTreeMap<usize, String> = BTreeMap::new();
    let mut pos = names_rel + 4;
    for index in 0..nfiles {
        let length = field_u32(&tail, pos, &where_label)? as usize;
        pos += 4;
        if length > tail.len() - pos {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: file name {index} exceeds the name table"
            )));
        }
        if length >= 5 && SHADER_EXTENSIONS.contains(&&tail[pos + length - 5..pos + length]) {
            names.insert(
                index,
                String::from_utf8_lossy(&tail[pos..pos + length]).into_owned(),
            );
        }
        pos += length;
    }
    if names.is_empty() {
        return Ok(Some(Vec::new()));
    }

    let mut chunks: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
    pos = 4;
    for index in 0..nfiles {
        let length = field_u32(&tail, pos, &where_label)? as usize;
        pos += 4;
        if !length.is_multiple_of(4) || length > dicts_rel.saturating_sub(pos) {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: invalid chunk list for file {index}"
            )));
        }
        if let Some(nm) = names.get(&index) {
            if length > MAX_SHADER {
                return Err(PolarError::InvalidInput(format!(
                    "{where_label}: chunk list for {nm} is too large"
                )));
            }
            chunks.insert(index, (pos, length));
        }
        pos += length;
    }
    if pos != dicts_rel {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: wrong number of chunk lists"
        )));
    }

    let ndicts = field_u32(&tail, dicts_rel, &where_label)? as usize;
    let dict_bytes = field_u32(&tail, dicts_rel + 4, &where_label)? as usize;
    pos = dicts_rel + 8;
    if pos + dict_bytes != names_rel || ndicts > dict_bytes / 4 {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: invalid dictionary table size"
        )));
    }
    let mut dictionaries: Vec<(usize, usize)> = Vec::with_capacity(ndicts);
    for index in 0..ndicts {
        let length = field_u32(&tail, pos, &where_label)? as usize;
        pos += 4;
        if length > (names_rel - pos).min(MAX_SHADER) {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: invalid size of dictionary {index}"
            )));
        }
        dictionaries.push((pos, length));
        pos += length;
    }
    if pos != names_rel {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: wrong number of dictionaries"
        )));
    }

    let mut out = Vec::new();
    for rec_i in 0..nfiles {
        let record = rec_i * FILE_REC_SIZE;
        let off = field_u64(&rec_buf, record, &where_label)? as usize;
        let stored = field_u64(&rec_buf, record + 8, &where_label)? as usize;
        let decoded = field_u64(&rec_buf, record + 16, &where_label)? as usize;
        let index = field_u32(&rec_buf, record + 28, &where_label)? as usize;
        let folder = field_u32(&rec_buf, record + 32, &where_label)? as usize;
        let method = take_i16(&rec_buf, record + 36).unwrap_or(0);
        let dictionary = take_i16(&rec_buf, record + 38).unwrap_or(-1);
        if index >= nfiles || folder >= nfolders {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: invalid file or directory index at {record:#x}"
            )));
        }
        let Some(raw_name) = names.remove(&index) else {
            continue;
        };
        let name = format!("#{index}/{raw_name}");
        let member_where = format!("{where_label}{name}");
        let at = payload.checked_add(off).ok_or_else(|| {
            PolarError::InvalidInput(format!("{member_where}: invalid shader asset range"))
        })?;
        if stored == 0
            || stored > decoded
            || decoded > MAX_SHADER
            || at > chunks_at
            || stored > chunks_at - at
        {
            return Err(PolarError::InvalidInput(format!(
                "{member_where}: invalid shader asset range"
            )));
        }
        let raw = read_vec(at as u64, stored)?;
        if stored == decoded {
            out.push((name, raw));
            continue;
        }
        if method != 3 || dictionary < -1 || (dictionary >= 0 && (dictionary as usize) >= ndicts) {
            return Err(PolarError::InvalidInput(format!(
                "{member_where}: unsupported compression method or dictionary"
            )));
        }
        let &(cpos, clen) = chunks.get(&index).ok_or_else(|| {
            PolarError::InvalidInput(format!("{member_where}: missing chunk list"))
        })?;
        let mut sizes = Vec::with_capacity(clen / 4);
        let mut sum_abs = 0usize;
        for j in 0..(clen / 4) {
            let s = take_i32(&tail, cpos + j * 4).unwrap_or(0);
            sum_abs = sum_abs.saturating_add(s.unsigned_abs() as usize);
            sizes.push(s);
        }
        if sum_abs != stored {
            return Err(PolarError::InvalidInput(format!(
                "{member_where}: invalid zstd block lengths"
            )));
        }
        let frame = build_stripped_zstd_frame(&raw, 0, decoded, &sizes, &member_where)?;
        let dict_slice = if dictionary >= 0 {
            let (dp, dl) = dictionaries[dictionary as usize];
            Some(&tail[dp..dp + dl])
        } else {
            None
        };
        let body = decode_zstd_exact(&frame, dict_slice, decoded, &member_where)?;
        out.push((name, body));
    }
    if !names.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: missing records for {} shader assets",
            names.len()
        )));
    }
    Ok(Some(out))
}

type ZstdV04DecompressFn = unsafe extern "C" fn(*mut u8, usize, *const u8, usize) -> usize;

fn try_zstd_v04_ffi(src: &[u8], out_len: usize) -> Option<Result<Vec<u8>>> {
    let candidates = [
        "libzstdlegacy.so",
        "libzstd.so.1",
        "libzstd.so",
        "libzstd.dylib",
    ];
    for name in candidates {
        // SAFETY: Loading a well-known shared library name and resolving the standard
        // `ZSTDv04_decompress` C ABI symbol. The buffer pointers and lengths are valid.
        let loaded = unsafe { libloading::Library::new(name) };
        let Ok(lib) = loaded else {
            continue;
        };
        let sym: std::result::Result<libloading::Symbol<'_, ZstdV04DecompressFn>, _> =
            unsafe { lib.get(b"ZSTDv04_decompress\0") };
        let Ok(func) = sym else {
            continue;
        };
        let mut out = vec![0u8; out_len];
        let got = unsafe { func(out.as_mut_ptr(), out.len(), src.as_ptr(), src.len()) };
        if got == out_len {
            return Some(Ok(out));
        }
        return Some(Err(PolarError::InvalidInput(format!(
            "failed to decode {out_len} bytes of zstd v0.4"
        ))));
    }
    None
}

/// Decode an early VFS3 PACK asset (mode 0 raw, or mode 3 length-prefixed zstd v0.4 frame).
pub fn vfs_pack_decode(data: &[u8], mode: u32, label: &str) -> Result<Vec<u8>> {
    if mode == 0 {
        return Ok(data.to_vec());
    }
    if mode != 3 || data.len() < 8 || &data[4..8] != b"\x24\xb5\x2f\xfd" {
        return Err(PolarError::InvalidInput(format!(
            "{label}: unsupported VFS pack encoding {mode}"
        )));
    }
    let size = field_u32(data, 0, label)? as usize;
    if size == 0 || size > (128 << 20) {
        return Err(PolarError::InvalidInput(format!(
            "{label}: invalid VFS pack length {size}"
        )));
    }
    let payload = &data[4..];
    if let Some(res) = try_zstd_v04_ffi(payload, size) {
        return res.map_err(|e| PolarError::InvalidInput(format!("{label}: {e}")));
    }
    // Fallback to system `zstd` CLI if built with legacy support.
    if let Ok(mut child) = Command::new("zstd")
        .args(["-d", "-c", "-q"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(payload);
        }
        if let Ok(output) = child.wait_with_output() {
            if output.status.success() && output.stdout.len() == size {
                return Ok(output.stdout);
            }
        }
    }
    Err(PolarError::InvalidInput(format!(
        "{label}: decoding zstd v0.4 needs a zstd with legacy support (libzstdlegacy.so or a zstd tool)"
    )))
}
