//! Frostbite superbundle `.toc`, DbObject, bundle manifest, CAS block, and `VNVN` shader reader
//! (port of `dm/gfx/tools/frostbite.py`).

use std::collections::BTreeMap;

use polar_core::romfs::{ReadAt, RomFile, RomFs};
use polar_core::{PolarError, Result};

pub const TOC_MAGIC: [u8; 4] = [0x00, 0xd1, 0xce, 0x01];
pub const TOC_BODY: usize = 0x22c;
pub const BUNDLE_MAGIC: u32 = 0x9d79_8ed6;

/// Frostbite djb2-xor type name hash over lowercase ASCII.
pub fn name_hash(name: &str) -> u32 {
    let mut h: u32 = 5381;
    for b in name.to_ascii_lowercase().bytes() {
        h = h.wrapping_mul(33) ^ u32::from(b);
    }
    h
}

pub const COMPILED_BYTECODE: u32 = 0x0e2b_02f7;

/// Check whether `romfs` contains a Frostbite `Data/layout.toc`.
pub fn is_frostbite(romfs: &RomFs) -> bool {
    romfs
        .read_prefix("Data/layout.toc", 4)
        .is_ok_and(|b| b.as_slice() == TOC_MAGIC)
}

/// Minimal DbObject value representation for `layout.toc`.
#[derive(Debug, Clone)]
pub enum DbValue {
    List(Vec<DbValue>),
    Object(BTreeMap<String, DbValue>),
    Bool(bool),
    Str(String),
    I32(i32),
    I64(i64),
    F32(f32),
    F64(f64),
    Bytes(Vec<u8>),
}

impl DbValue {
    pub fn as_obj(&self) -> Option<&BTreeMap<String, DbValue>> {
        match self {
            Self::Object(m) => Some(m),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[DbValue]> {
        match self {
            Self::List(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Self::I32(v) => Some(i64::from(v)),
            Self::I64(v) => Some(v),
            _ => None,
        }
    }
}

fn leb128(d: &[u8], mut p: usize) -> Result<(usize, usize)> {
    let mut v = 0usize;
    let mut s = 0u32;
    loop {
        let b = *d.get(p).ok_or_else(|| {
            PolarError::InvalidInput("DbObject: a length runs past the end".to_owned())
        })?;
        p += 1;
        v |= usize::from(b & 0x7f) << s;
        s += 7;
        if (b & 0x80) == 0 {
            return Ok((v, p));
        }
    }
}

/// Decode one DbObject value at `p`, returning `((optional_name, value), next_offset)`.
pub fn dbobject(d: &[u8], mut p: usize) -> Result<((Option<String>, DbValue), usize)> {
    let t = *d
        .get(p)
        .ok_or_else(|| PolarError::InvalidInput("DbObject: unexpected EOF".to_owned()))?;
    p += 1;
    let name = if (t & 0x80) == 0 {
        let rel = memchr::memchr(0, &d[p..])
            .ok_or_else(|| PolarError::InvalidInput("DbObject: unterminated name".to_owned()))?;
        let s = String::from_utf8_lossy(&d[p..p + rel]).into_owned();
        p += rel + 1;
        Some(s)
    } else {
        None
    };
    let k = t & 0x1f;
    match k {
        1 | 2 => {
            let (n, mut cur) = leb128(d, p)?;
            let end = cur.checked_add(n).ok_or_else(|| {
                PolarError::InvalidInput("DbObject: container length overflow".to_owned())
            })?;
            if end > d.len() {
                return Err(PolarError::InvalidInput(
                    "DbObject: container runs past EOF".to_owned(),
                ));
            }
            if k == 2 {
                let mut map = BTreeMap::new();
                while cur < end && d[cur] != 0 {
                    let ((kn, val), nxt) = dbobject(d, cur)?;
                    if let Some(key) = kn {
                        map.insert(key, val);
                    }
                    cur = nxt;
                }
                Ok(((name, DbValue::Object(map)), end))
            } else {
                let mut list = Vec::new();
                while cur < end && d[cur] != 0 {
                    let ((_, val), nxt) = dbobject(d, cur)?;
                    list.push(val);
                    cur = nxt;
                }
                Ok(((name, DbValue::List(list)), end))
            }
        }
        7 => {
            let (n, cur) = leb128(d, p)?;
            if n == 0 || cur + n > d.len() {
                return Err(PolarError::InvalidInput(
                    "DbObject: string runs past EOF".to_owned(),
                ));
            }
            let s = String::from_utf8_lossy(&d[cur..cur + n - 1]).into_owned();
            Ok(((name, DbValue::Str(s)), cur + n))
        }
        19 => {
            let (n, cur) = leb128(d, p)?;
            let end = cur + n;
            let slice = d.get(cur..end).ok_or_else(|| {
                PolarError::InvalidInput("DbObject: blob runs past EOF".to_owned())
            })?;
            Ok(((name, DbValue::Bytes(slice.to_vec())), end))
        }
        6 => {
            let v = *d
                .get(p)
                .ok_or_else(|| PolarError::InvalidInput("DbObject EOF".to_owned()))?;
            Ok(((name, DbValue::Bool(v != 0)), p + 1))
        }
        8 => {
            let s = d
                .get(p..p + 4)
                .ok_or_else(|| PolarError::InvalidInput("DbObject EOF".to_owned()))?;
            Ok((
                (
                    name,
                    DbValue::I32(i32::from_le_bytes([s[0], s[1], s[2], s[3]])),
                ),
                p + 4,
            ))
        }
        9 => {
            let s = d
                .get(p..p + 8)
                .ok_or_else(|| PolarError::InvalidInput("DbObject EOF".to_owned()))?;
            Ok((
                (
                    name,
                    DbValue::I64(i64::from_le_bytes([
                        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
                    ])),
                ),
                p + 8,
            ))
        }
        0xb => {
            let s = d
                .get(p..p + 4)
                .ok_or_else(|| PolarError::InvalidInput("DbObject EOF".to_owned()))?;
            Ok((
                (
                    name,
                    DbValue::F32(f32::from_le_bytes([s[0], s[1], s[2], s[3]])),
                ),
                p + 4,
            ))
        }
        0xc => {
            let s = d
                .get(p..p + 8)
                .ok_or_else(|| PolarError::InvalidInput("DbObject EOF".to_owned()))?;
            Ok((
                (
                    name,
                    DbValue::F64(f64::from_le_bytes([
                        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
                    ])),
                ),
                p + 8,
            ))
        }
        0xf | 0x10 => {
            let n = if k == 0xf { 16 } else { 20 };
            let slice = d
                .get(p..p + n)
                .ok_or_else(|| PolarError::InvalidInput("DbObject EOF".to_owned()))?;
            Ok(((name, DbValue::Bytes(slice.to_vec())), p + n))
        }
        _ => Err(PolarError::InvalidInput(format!(
            "DbObject: type {t:#x} at {:#x} is not known",
            p - 1
        ))),
    }
}

/// Read `{persistentIndex: folder_name}` from `Data/layout.toc`.
pub fn install_chunks(romfs: &RomFs) -> Result<BTreeMap<u32, String>> {
    let d = romfs.read_bytes("Data/layout.toc")?;
    let ((_, lay), _) = dbobject(&d, TOC_BODY)?;
    let chunks = lay
        .as_obj()
        .and_then(|o| o.get("installManifest"))
        .and_then(DbValue::as_obj)
        .and_then(|m| m.get("installChunks"))
        .and_then(DbValue::as_list)
        .ok_or_else(|| {
            PolarError::InvalidInput("Data/layout.toc: no installManifest".to_owned())
        })?;
    let mut out = BTreeMap::new();
    for c in chunks {
        if let Some(obj) = c.as_obj() {
            if let (Some(pi), Some(name)) = (
                obj.get("persistentIndex").and_then(DbValue::as_i64),
                obj.get("name").and_then(DbValue::as_str),
            ) {
                out.insert(pi as u32, name.to_owned());
            }
        }
    }
    Ok(out)
}

fn be_u32(d: &[u8], o: usize) -> Result<u32> {
    let s = d
        .get(o..o + 4)
        .ok_or_else(|| PolarError::InvalidInput("Frostbite truncated u32".to_owned()))?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be_u64(d: &[u8], o: usize) -> Result<u64> {
    let s = d
        .get(o..o + 8)
        .ok_or_else(|| PolarError::InvalidInput("Frostbite truncated u64".to_owned()))?;
    Ok(u64::from_be_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn le_u16(d: &[u8], o: usize) -> Result<u16> {
    let s = d
        .get(o..o + 2)
        .ok_or_else(|| PolarError::InvalidInput("Frostbite truncated u16".to_owned()))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn le_u32(d: &[u8], o: usize) -> Result<u32> {
    let s = d
        .get(o..o + 4)
        .ok_or_else(|| PolarError::InvalidInput("Frostbite truncated u32".to_owned()))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// One bundle entry inside a superbundle `.toc`: `(cas_id, offset, stored_size)`.
pub type TocEntry = ([u8; 8], u32, u32);

/// Parse bundle entries from a superbundle `.toc`.
pub fn toc_bundles(d: &[u8], what: &str) -> Result<Vec<Vec<TocEntry>>> {
    if d.len() < 4 || d[..4] != TOC_MAGIC {
        return Err(PolarError::InvalidInput(format!(
            "{what}: not a Frostbite toc"
        )));
    }
    if d.len() < TOC_BODY + 0x20 {
        return Ok(Vec::new());
    }
    let bo = be_u32(d, TOC_BODY + 4)? as usize;
    let nb = be_u32(d, TOC_BODY + 8)? as usize;
    let mut out = Vec::with_capacity(nb);
    for i in 0..nb {
        let rec = TOC_BODY + bo + 16 * i;
        let sz = be_u32(d, rec + 4)? as usize;
        let off = be_u64(d, rec + 8)? as usize;
        let s = TOC_BODY + off;
        let end = s + (sz & 0xff_ffff);
        if end > d.len() {
            return Err(PolarError::InvalidInput(format!(
                "{what}: bundle {i}'s data runs past the end"
            )));
        }
        let fo = s + be_u32(d, s + 8)? as usize;
        let n = be_u32(d, s + 12)? as usize;
        let mut p = s + be_u32(d, s + 16)? as usize;
        if fo + n > end {
            return Err(PolarError::InvalidInput(format!(
                "{what}: bundle {i}'s flags run past its data"
            )));
        }
        let mut cas: Option<[u8; 8]> = None;
        let mut ents = Vec::with_capacity(n);
        for k in 0..n {
            if (d[fo + k] & 0x80) != 0 || cas.is_none() {
                let slice = d.get(p..p + 8).ok_or_else(|| {
                    PolarError::InvalidInput(format!("{what}: bundle {i} truncated cas id"))
                })?;
                let mut cid = [0u8; 8];
                cid.copy_from_slice(slice);
                cas = Some(cid);
                p += 8;
            }
            let eoff = be_u32(d, p)?;
            let esz = be_u32(d, p + 4)?;
            p += 8;
            let cid = cas.ok_or_else(|| {
                PolarError::InvalidInput(format!("{what}: bundle {i} missing cas id"))
            })?;
            ents.push((cid, eoff, esz));
        }
        if p != fo {
            return Err(PolarError::InvalidInput(format!(
                "{what}: bundle {i}'s entries end at {:#x}, its flags start at {:#x}",
                p - s,
                fo - s
            )));
        }
        out.push(ents);
    }
    Ok(out)
}

/// Resolve a CAS id to its relative path inside the Frostbite RomFS.
pub fn cas_rel_path(cid: [u8; 8], chunks: &BTreeMap<u32, String>) -> Result<String> {
    let pi = u32::from_be_bytes([cid[2], cid[3], cid[4], cid[5]]);
    let n = u16::from_be_bytes([cid[6], cid[7]]);
    let folder = chunks.get(&pi).ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "cas id: no install chunk has persistentIndex {pi:#x}"
        ))
    })?;
    let top = if cid[1] != 0 { "Patch" } else { "Data" };
    let clean = folder.trim_matches('/');
    if clean.is_empty() {
        Ok(format!("{top}/NX/cas_{n:02}.cas"))
    } else {
        Ok(format!("{top}/NX/{clean}/cas_{n:02}.cas"))
    }
}

/// Parsed bundle manifest entry counts and `res` items `(name, size, type_hash)`.
pub struct BundleManifest {
    pub total_len: usize,
    pub ebx_count: usize,
    pub res: Vec<(String, u32, u32)>,
    pub chunk_count: usize,
}

/// Parse a Frostbite bundle manifest from `reader` at `off`.
pub fn parse_manifest<R: ReadAt + ?Sized>(reader: &R, off: u64) -> Result<BundleManifest> {
    let hdr = reader.read_range(off, 4)?;
    let hl = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
    let body = reader.read_range(off + 4, hl)?;
    let magic = le_u32(&body, 0)?;
    let tot = le_u32(&body, 4)? as usize;
    let ne = le_u32(&body, 8)? as usize;
    let nr = le_u32(&body, 12)? as usize;
    let nc = le_u32(&body, 16)? as usize;
    let so = le_u32(&body, 20)? as usize;
    if magic != BUNDLE_MAGIC {
        return Err(PolarError::InvalidInput(format!(
            "no bundle manifest at {off:#x} (magic {magic:#x})"
        )));
    }
    if ne + nr + nc != tot {
        return Err(PolarError::InvalidInput(format!(
            "bundle manifest at {off:#x}: {ne} + {nr} + {nc} items, not the {tot} it counts"
        )));
    }
    let mut p = 0x20 + 20 * tot + 8 * ne;
    let mut res_meta = Vec::with_capacity(nr);
    for i in 0..nr {
        let name_off = le_u32(&body, p + 8 * i)? as usize;
        let sz = le_u32(&body, p + 8 * i + 4)?;
        res_meta.push((name_off, sz));
    }
    p += 8 * nr;
    let mut res = Vec::with_capacity(nr);
    for (i, (name_off, sz)) in res_meta.into_iter().enumerate() {
        let ty = le_u32(&body, p + 4 * i)?;
        let a = so + name_off;
        let slice = body.get(a..).ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "bundle manifest at {off:#x}: name offset out of bounds"
            ))
        })?;
        let rel = memchr::memchr(0, slice).ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "bundle manifest at {off:#x}: a name at {a:#x} runs past the manifest"
            ))
        })?;
        let nm = String::from_utf8_lossy(&slice[..rel]).into_owned();
        res.push((nm, sz, ty));
    }
    Ok(BundleManifest {
        total_len: hl + 4,
        ebx_count: ne,
        res,
        chunk_count: nc,
    })
}

/// Key identifying one stored Frostbite CAS item: `(cas_rel_path, offset, stored_size)`.
pub type CasResourceKey = (String, u64, u32);
/// Value for one stored Frostbite CAS item: `(raw_size, resource_name)`.
pub type CasResourceVal = (u32, String);
/// Map of all collected Frostbite resources of a given type hash.
pub type ResourceMap = BTreeMap<CasResourceKey, CasResourceVal>;

/// Collect all resources of type `rtype` across `Data/NX` and `Patch/NX` superbundle `.toc` files.
/// Returns `BTreeMap<(cas_rel_path, offset, stored_size), (raw_size, resource_name)>`.
pub fn resources(romfs: &RomFs, rtype: u32) -> Result<ResourceMap> {
    let chunks = install_chunks(romfs)?;
    let mut cas_cache: BTreeMap<String, RomFile> = BTreeMap::new();
    let mut out = BTreeMap::new();

    let mut toc_paths = Vec::new();
    for top in ["Data", "Patch"] {
        let nx_dir = format!("{top}/NX");
        if !romfs.is_dir(&nx_dir) {
            continue;
        }
        let mut stack = vec![nx_dir];
        while let Some(dir) = stack.pop() {
            let kids = romfs.list_dir(&dir)?;
            let mut subdirs = Vec::new();
            for (name, is_dir) in kids {
                let rel = format!("{dir}/{name}");
                if is_dir {
                    subdirs.push(rel);
                } else if name.ends_with(".toc") {
                    toc_paths.push(rel);
                }
            }
            for s in subdirs.into_iter().rev() {
                stack.push(s);
            }
        }
    }

    for t in toc_paths {
        let data = romfs.read_bytes(&t)?;
        for ents in toc_bundles(&data, &t)? {
            if ents.is_empty() {
                continue;
            }
            let (cid, off, size) = ents[0];
            let cpath = cas_rel_path(cid, &chunks)?;
            if !cas_cache.contains_key(&cpath) {
                let fh = romfs.open_file(&cpath)?;
                cas_cache.insert(cpath.clone(), fh);
            }
            let manifest = parse_manifest(&cas_cache[&cpath], u64::from(off))?;
            if manifest.total_len != size as usize {
                return Err(PolarError::InvalidInput(format!(
                    "{t}: a bundle manifest of {:#x} bytes, the toc says {size:#x}",
                    manifest.total_len
                )));
            }
            let expected_items = manifest.ebx_count + manifest.res.len() + manifest.chunk_count;
            if expected_items != ents.len() - 1 {
                return Err(PolarError::InvalidInput(format!(
                    "{t}: a bundle of {expected_items} items with {} entries",
                    ents.len() - 1
                )));
            }
            for ((nm, sz, ty), &(c, o, s)) in manifest
                .res
                .into_iter()
                .zip(ents.iter().skip(1 + manifest.ebx_count))
            {
                if ty == rtype {
                    let target_cas = cas_rel_path(c, &chunks)?;
                    out.insert((target_cas, u64::from(o), s), (sz, nm));
                }
            }
        }
    }
    Ok(out)
}

/// Read and decode one CAS item (stored codec 0 or Oodle codec 0x19).
pub fn read_item<R, F>(
    reader: &R,
    off: u64,
    stored: usize,
    size: usize,
    mut decode: F,
) -> Result<Vec<u8>>
where
    R: ReadAt + ?Sized,
    F: FnMut(&[u8], usize) -> Result<Vec<u8>>,
{
    let raw_item = reader.read_range(off, stored)?;
    let mut o = 0usize;
    let end = raw_item.len();
    let mut out = Vec::with_capacity(size);
    while o < end {
        if o + 8 > end {
            return Err(PolarError::InvalidInput(format!(
                "a block header at {:#x} runs past the item",
                off + o as u64
            )));
        }
        let n = (u32::from_be_bytes([
            raw_item[o],
            raw_item[o + 1],
            raw_item[o + 2],
            raw_item[o + 3],
        ]) & 0xff_ffff) as usize;
        let codec = raw_item[o + 4];
        let cs = raw_item[o + 5];
        let c = (usize::from(cs & 0x0f) << 16)
            | usize::from(u16::from_be_bytes([raw_item[o + 6], raw_item[o + 7]]));
        if (cs & 0xf0) != 0x70 || o + 8 + c > end {
            return Err(PolarError::InvalidInput(format!(
                "a damaged block at {:#x}",
                off + o as u64
            )));
        }
        let blk = &raw_item[o + 8..o + 8 + c];
        if codec == 0 {
            out.extend_from_slice(blk);
        } else if codec == 0x19 {
            out.extend_from_slice(&decode(blk, n)?);
        } else {
            return Err(PolarError::InvalidInput(format!(
                "block at {:#x}: codec {codec:#x} is not known",
                off + o as u64
            )));
        }
        o += 8 + c;
    }
    if out.len() != size {
        return Err(PolarError::InvalidInput(format!(
            "item at {off:#x}: {:#x} bytes decoded, not {size:#x}",
            out.len()
        )));
    }
    Ok(out)
}

/// Extract `(code_area, control_section)` from a Frostbite `CompiledBytecode` (`VNVN`) resource.
pub fn nvn_shader(b: &[u8]) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
    if b.len() < 0x24 || &b[0x20..0x24] != b"VNVN" {
        return Ok(None);
    }
    let r = 0x20usize;
    let v = le_u16(b, r + 8)?;
    let mut p = r + if v >= 3 { 0x11 } else { 0x10 };
    for _ in 0..4 {
        let cnt = usize::from(le_u16(b, p)?);
        p += 2 + 4 * cnt;
    }
    let cnt5 = usize::from(le_u16(b, p)?);
    p += 2 + 8 * cnt5;
    let co = le_u32(b, p)? as usize;
    let cl = le_u32(b, p + 4)? as usize;
    let ko = le_u32(b, p + 8)? as usize;
    let kl = le_u32(b, p + 12)? as usize;
    if r + co + cl > b.len() || r + ko + kl > b.len() {
        return Err(PolarError::InvalidInput(format!(
            "VNVN record: code {co:#x}+{cl:#x} or control {ko:#x}+{kl:#x} outside its {:#x} bytes",
            b.len() - r
        )));
    }
    Ok(Some((
        b[r + co..r + co + cl].to_vec(),
        b[r + ko..r + ko + kl].to_vec(),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_hash_matches_reference() {
        assert_eq!(name_hash("CompiledBytecode"), COMPILED_BYTECODE);
        assert_eq!(name_hash("Texture"), 0x6bde_20ba);
        assert_eq!(name_hash("MeshSet"), 0x49b1_56d4);
    }
}
