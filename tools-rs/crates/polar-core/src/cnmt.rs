//! Content Meta (`.cnmt`) parser (port of `dm/tools/cnmt.py`).

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{PolarError, Result};

pub const APPLICATION: u8 = 0x80;
pub const PATCH: u8 = 0x81;
pub const ADDON: u8 = 0x82;
pub const DELTA: u8 = 0x83;
pub const DATA_PATCH: u8 = 0x84;

/// Return the display name for a CNMT `ContentMetaType`.
pub fn type_name(typ: u8) -> Option<&'static str> {
    match typ {
        APPLICATION => Some("Application"),
        PATCH => Some("Patch"),
        ADDON => Some("AddOnContent"),
        DELTA => Some("Delta"),
        DATA_PATCH => Some("DataPatch"),
        _ => None,
    }
}

/// Return the display name for a CNMT `ContentType`.
pub fn content_type_name(content_type: u8) -> Option<&'static str> {
    match content_type {
        0 => Some("Meta"),
        1 => Some("Program"),
        2 => Some("Data"),
        3 => Some("Control"),
        4 => Some("HtmlDocument"),
        5 => Some("LegalInformation"),
        6 => Some("DeltaFragment"),
        _ => None,
    }
}

/// One packaged content entry from a `.cnmt` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentEntry {
    pub content_type: u8,
    pub id_offset: u8,
    pub size: u64,
}

/// Parsed `.cnmt` content meta record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub id: u64,
    pub version: u32,
    pub kind: u8,
    pub application_id: Option<u64>,
    pub patch_id: Option<u64>,
    pub data_patch_id: Option<u64>,
    pub data_id: Option<u64>,
    pub required_version: u32,
    pub contents: Vec<ContentEntry>,
}

impl fmt::Display for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut links = Vec::new();
        if let Some(v) = self.application_id {
            links.push(format!("application={v:016X}"));
        }
        if let Some(v) = self.patch_id {
            links.push(format!("patch={v:016X}"));
        }
        if let Some(v) = self.data_patch_id {
            links.push(format!("data_patch={v:016X}"));
        }
        if let Some(v) = self.data_id {
            links.push(format!("data={v:016X}"));
        }
        let kind_str = match type_name(self.kind) {
            Some(name) => name.to_owned(),
            None => format!("{:#x}", self.kind),
        };
        write!(
            f,
            "<{kind_str} {:016X} v{} {} requires v{}>",
            self.id,
            self.version,
            links.join(" "),
            self.required_version
        )
    }
}

fn read_u16_le(b: &[u8], off: usize) -> Result<u16> {
    let slice = b
        .get(off..off + 2)
        .ok_or_else(|| PolarError::InvalidInput("truncated u16 in cnmt".to_owned()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(b: &[u8], off: usize) -> Result<u32> {
    let slice = b
        .get(off..off + 4)
        .ok_or_else(|| PolarError::InvalidInput("truncated u32 in cnmt".to_owned()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64_le(b: &[u8], off: usize) -> Result<u64> {
    let slice = b
        .get(off..off + 8)
        .ok_or_else(|| PolarError::InvalidInput("truncated u64 in cnmt".to_owned()))?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn read_u40_le(b: &[u8], off: usize) -> Result<u64> {
    let slice = b
        .get(off..off + 5)
        .ok_or_else(|| PolarError::InvalidInput("truncated u40 in cnmt".to_owned()))?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], 0, 0, 0,
    ]))
}

/// Parse a `.cnmt` record from raw bytes.
pub fn parse(bytes: &[u8], name: &str) -> Result<Record> {
    if bytes.len() < 0x20 {
        return Err(PolarError::InvalidInput(format!(
            "{name}: {} bytes, shorter than a content meta header",
            bytes.len()
        )));
    }
    let rid = read_u64_le(bytes, 0x00)?;
    let ver = read_u32_le(bytes, 0x08)?;
    let typ = bytes[0x0C];
    let exs = usize::from(read_u16_le(bytes, 0x0E)?);
    let cc = usize::from(read_u16_le(bytes, 0x10)?);
    let cmc = usize::from(read_u16_le(bytes, 0x12)?);

    let end = 0x20usize
        .checked_add(exs)
        .and_then(|v| v.checked_add(0x38usize.checked_mul(cc)?))
        .and_then(|v| v.checked_add(0x10usize.checked_mul(cmc)?))
        .and_then(|v| v.checked_add(0x20))
        .ok_or_else(|| PolarError::InvalidInput(format!("{name}: content meta header overflow")))?;

    if bytes.len() < end {
        return Err(PolarError::InvalidInput(format!(
            "{name}: {} bytes, its header names {end} or more",
            bytes.len()
        )));
    }

    let mut rec = Record {
        id: rid,
        version: ver,
        kind: typ,
        application_id: None,
        patch_id: None,
        data_patch_id: None,
        data_id: None,
        required_version: 0,
        contents: Vec::with_capacity(cc),
    };

    let ext = &bytes[0x20..0x20 + exs];
    if typ == APPLICATION && exs >= 0x10 {
        rec.patch_id = Some(read_u64_le(ext, 0x00)?);
        rec.required_version = read_u32_le(ext, 0x0C)?;
    } else if typ == PATCH && exs >= 0x08 {
        rec.application_id = Some(read_u64_le(ext, 0x00)?);
    } else if typ == ADDON && exs >= 0x0C {
        rec.application_id = Some(read_u64_le(ext, 0x00)?);
        rec.required_version = read_u32_le(ext, 0x08)?;
        if exs >= 0x18 {
            let dp = read_u64_le(ext, 0x10)?;
            rec.data_patch_id = if dp != 0 { Some(dp) } else { None };
        }
    } else if typ == DATA_PATCH && exs >= 0x14 {
        rec.data_id = Some(read_u64_le(ext, 0x00)?);
        rec.application_id = Some(read_u64_le(ext, 0x08)?);
        rec.required_version = read_u32_le(ext, 0x10)?;
    }

    for i in 0..cc {
        let o = 0x20 + exs + 0x38 * i;
        let size = read_u40_le(bytes, o + 0x30)?;
        rec.contents.push(ContentEntry {
            content_type: bytes[o + 0x36],
            id_offset: bytes[o + 0x37],
            size,
        });
    }

    Ok(rec)
}

/// Read and parse a `.cnmt` file from disk.
pub fn read(path: impl AsRef<Path>) -> Result<Record> {
    let p = path.as_ref();
    let bytes = fs::read(p).map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
    parse(&bytes, &p.display().to_string())
}

/// Read all `.cnmt` records under `<package>/program/*/meta/*.cnmt` and
/// `<package>/program/*/*/meta/*.cnmt` in sorted order.
pub fn records(package: impl AsRef<Path>) -> Result<Vec<Record>> {
    let pkg = package.as_ref();
    let prog_dir = pkg.join("program");
    if !prog_dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut level1 = Vec::<PathBuf>::new();
    let mut level2 = Vec::<PathBuf>::new();

    for entry in fs::read_dir(&prog_dir)
        .map_err(|e| PolarError::io(format!("reading {}", prog_dir.display()), e))?
    {
        let entry =
            entry.map_err(|e| PolarError::io(format!("iterating {}", prog_dir.display()), e))?;
        let idx_path = entry.path();
        if !idx_path.is_dir() {
            continue;
        }
        collect_cnmts_in(&idx_path.join("meta"), &mut level1)?;
        for sub in fs::read_dir(&idx_path)
            .map_err(|e| PolarError::io(format!("reading {}", idx_path.display()), e))?
        {
            let sub =
                sub.map_err(|e| PolarError::io(format!("iterating {}", idx_path.display()), e))?;
            let sub_path = sub.path();
            if sub_path.is_dir() {
                collect_cnmts_in(&sub_path.join("meta"), &mut level2)?;
            }
        }
    }

    level1.sort();
    level2.sort();
    level1.extend(level2);

    level1.into_iter().map(read).collect()
}

fn collect_cnmts_in(meta_dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if !meta_dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(meta_dir)
        .map_err(|e| PolarError::io(format!("reading {}", meta_dir.display()), e))?
    {
        let entry =
            entry.map_err(|e| PolarError::io(format!("iterating {}", meta_dir.display()), e))?;
        let p = entry.path();
        if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("cnmt") {
            out.push(p);
        }
    }
    Ok(())
}

/// Format an integer with comma thousands separators (matching Python `{size:,}`).
pub fn format_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_cnmt(typ: u8, id: u64, ver: u32, ext: &[u8], contents: &[(u8, u8, u64)]) -> Vec<u8> {
        let mut buf = vec![0u8; 0x20];
        buf[0x00..0x08].copy_from_slice(&id.to_le_bytes());
        buf[0x08..0x0C].copy_from_slice(&ver.to_le_bytes());
        buf[0x0C] = typ;
        buf[0x0E..0x10].copy_from_slice(&(ext.len() as u16).to_le_bytes());
        buf[0x10..0x12].copy_from_slice(&(contents.len() as u16).to_le_bytes());
        buf.extend_from_slice(ext);
        for &(ctyp, id_off, size) in contents {
            let mut ent = [0u8; 0x38];
            let sz = size.to_le_bytes();
            ent[0x30..0x35].copy_from_slice(&sz[..5]);
            ent[0x36] = ctyp;
            ent[0x37] = id_off;
            buf.extend_from_slice(&ent);
        }
        buf.extend_from_slice(&[0u8; 0x20]); // trailing digest
        buf
    }

    #[test]
    fn parses_application_and_addon_cnmt() {
        let mut ext = vec![0u8; 0x10];
        ext[0..8].copy_from_slice(&0x0100_5270_232F_2800u64.to_le_bytes());
        ext[12..16].copy_from_slice(&65536u32.to_le_bytes());
        let raw = make_cnmt(
            APPLICATION,
            0x0100_5270_232F_2000,
            327680,
            &ext,
            &[(1, 0, 1_234_567), (3, 0, 4096)],
        );
        let rec = parse(&raw, "app.cnmt").unwrap();
        assert_eq!(rec.id, 0x0100_5270_232F_2000);
        assert_eq!(rec.version, 327680);
        assert_eq!(rec.patch_id, Some(0x0100_5270_232F_2800));
        assert_eq!(rec.required_version, 65536);
        assert_eq!(rec.contents.len(), 2);
        assert_eq!(rec.contents[0].size, 1_234_567);
        assert_eq!(
            rec.to_string(),
            "<Application 01005270232F2000 v327680 patch=01005270232F2800 requires v65536>"
        );
        assert_eq!(format_commas(1_234_567), "1,234,567");
    }

    #[test]
    fn rejects_truncated_cnmt() {
        assert!(parse(&[0u8; 0x10], "short").is_err());
        let mut bad = vec![0u8; 0x20];
        bad[0x10..0x12].copy_from_slice(&1u16.to_le_bytes());
        assert!(parse(&bad, "trunc").is_err());
    }
}
