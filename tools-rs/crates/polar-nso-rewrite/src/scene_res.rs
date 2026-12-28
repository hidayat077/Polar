//! Scene resolution overlays for `gsys` / `agl` games (`dm/tools/scene_res.py` port).
//!
//! Rewrites `ResolutionReduceScale` floats inside a BYML (`.bgyml`) member of a
//! zstd-dictionary-compressed SARC archive, preserving frame header flags, dictionary ID,
//! checksum flag, content size, and exact member offsets.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use polar_core::game::Game;
use polar_core::romfs::RomFs;
use polar_core::{EnvOverlay, PolarError, Result};
use sha2::{Digest, Sha256};

pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
pub const DICT_MAGIC: [u8; 4] = [0x37, 0xa4, 0x30, 0xec];
pub const ZSDIC_PATH: &str = "Pack/ZsDic.pack.zs";
pub const LEVEL: i32 = 19;
pub const MANIFEST: &str = "scene_res.tsv";
pub const PATH_KEYS: [Option<&str>; 6] = [
    Some("DynamicResolutionParam"),
    Some("LevelPaletteDict"),
    None,
    Some("DynamicResolutionLevelParamList"),
    None,
    Some("ResolutionReduceScale"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleMode {
    Fixed,
    Floor,
}

impl ScaleMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Floor => "floor",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "fixed" => Ok(Self::Fixed),
            "floor" => Ok(Self::Floor),
            _ => Err(PolarError::InvalidInput(format!(
                "mode {s}: fixed or floor"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameHeader {
    pub dict_id: u32,
    pub content_size: Option<u64>,
    pub checksum: bool,
    pub single: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SarcMember {
    pub name: String,
    pub start: usize,
    pub end: usize,
}

/// Format a float compactly similar to Python's `f'{v:.6g}'` / `f'{v:g}'`.
pub fn fmt_g(v: f32) -> String {
    let s = format!("{v:.6}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    }
}

fn read_u16_le(d: &[u8], off: usize) -> Result<u16> {
    let b: [u8; 2] = d
        .get(off..off + 2)
        .ok_or_else(|| PolarError::InvalidInput(format!("u16 oob at {off:#x}")))?
        .try_into()
        .map_err(|_| PolarError::InvalidInput(format!("u16 oob at {off:#x}")))?;
    Ok(u16::from_le_bytes(b))
}

fn read_u32_le(d: &[u8], off: usize) -> Result<u32> {
    let b: [u8; 4] = d
        .get(off..off + 4)
        .ok_or_else(|| PolarError::InvalidInput(format!("u32 oob at {off:#x}")))?
        .try_into()
        .map_err(|_| PolarError::InvalidInput(format!("u32 oob at {off:#x}")))?;
    Ok(u32::from_le_bytes(b))
}

fn read_f32_le(d: &[u8], off: usize) -> Result<f32> {
    Ok(f32::from_bits(read_u32_le(d, off)?))
}

fn read_le_uint(d: &[u8], off: usize, n: usize) -> Result<u64> {
    let slice = d
        .get(off..off + n)
        .ok_or_else(|| PolarError::InvalidInput(format!("uint({n}) oob at {off:#x}")))?;
    let mut v = 0u64;
    for (i, &b) in slice.iter().enumerate() {
        v |= u64::from(b) << (8 * i);
    }
    Ok(v)
}

/// Parse a zstd frame header (`frame_header` in `scene_res.py`).
pub fn frame_header(d: &[u8]) -> Result<FrameHeader> {
    if d.len() < 6 || d[..4] != ZSTD_MAGIC {
        return Err(PolarError::InvalidInput("not a zstd frame".to_owned()));
    }
    let fhd = d[4];
    let single = ((fhd >> 5) & 1) != 0;
    let did_n = [0usize, 1, 2, 4][(fhd & 3) as usize];
    let fcs_n = [usize::from(single), 2, 4, 8][(fhd >> 6) as usize];
    let mut o = 5 + usize::from(!single);
    let dict_id = read_le_uint(d, o, did_n)? as u32;
    o += did_n;
    let content_size = if fcs_n > 0 {
        let mut fcs = read_le_uint(d, o, fcs_n)?;
        if fcs_n == 2 {
            fcs += 256;
        }
        Some(fcs)
    } else {
        None
    };
    Ok(FrameHeader {
        dict_id,
        content_size,
        checksum: ((fhd >> 2) & 1) != 0,
        single,
    })
}

/// Parse SARC archive members (`sarc_members` in `scene_res.py`).
pub fn sarc_members(d: &[u8], label: &str) -> Result<Vec<SarcMember>> {
    if d.len() < 0x14 || &d[..4] != b"SARC" {
        return Err(PolarError::InvalidInput(format!("{label}: not a SARC")));
    }
    let hl = usize::from(read_u16_le(d, 4)?);
    let bom = read_u16_le(d, 6)?;
    let size = read_u32_le(d, 8)? as usize;
    let doff = read_u32_le(d, 12)? as usize;
    if bom != 0xFEFF {
        return Err(PolarError::InvalidInput(format!(
            "{label}: a big-endian SARC"
        )));
    }
    if size != d.len() {
        return Err(PolarError::InvalidInput(format!(
            "{label}: the SARC says {size} bytes, it has {}",
            d.len()
        )));
    }
    if d.get(hl..hl + 4) != Some(b"SFAT") {
        return Err(PolarError::InvalidInput(format!("{label}: no SFAT")));
    }
    let n = usize::from(read_u16_le(d, hl + 6)?);
    let names = hl + 12 + 16 * n;
    if d.get(names..names + 4) != Some(b"SFNT") {
        return Err(PolarError::InvalidInput(format!("{label}: no SFNT")));
    }
    let names = names + 8;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let eoff = hl + 12 + 16 * i;
        let attr = read_u32_le(d, eoff + 4)?;
        let s = read_u32_le(d, eoff + 8)? as usize;
        let e = read_u32_le(d, eoff + 12)? as usize;
        if !(s <= e && e <= d.len().saturating_sub(doff)) {
            return Err(PolarError::InvalidInput(format!(
                "{label}: member {i} lies outside the data"
            )));
        }
        let name = if (attr >> 24) != 0 {
            let o = names + ((attr & 0x00ff_ffff) as usize) * 4;
            let z = memchr::memchr(0, d.get(o..).unwrap_or(&[]))
                .map(|r| o + r)
                .unwrap_or(d.len());
            String::from_utf8_lossy(d.get(o..z).unwrap_or(&[])).into_owned()
        } else {
            String::new()
        };
        out.push(SarcMember {
            name,
            start: doff + s,
            end: doff + e,
        });
    }
    Ok(out)
}

type BymlChild<'a> = (Option<&'a str>, u8, u32, usize);
pub type MadeOverlay = (String, f32, ScaleMode, String, Vec<f32>);

/// Minimal little-endian BYML reader (versions 2..=7) matching `Byml` in `scene_res.py`.
pub struct Byml<'a> {
    b: &'a [u8],
    label: String,
    pub version: u16,
    keys: Vec<String>,
    pub root: usize,
}

impl<'a> Byml<'a> {
    pub fn parse(b: &'a [u8], label: &str) -> Result<Self> {
        if b.len() < 16 || &b[..2] != b"YB" {
            return Err(PolarError::InvalidInput(format!(
                "{label}: not a little-endian BYML"
            )));
        }
        let version = read_u16_le(b, 2)?;
        let kt = read_u32_le(b, 4)? as usize;
        let root = read_u32_le(b, 12)? as usize;
        if !(2..=7).contains(&version) {
            return Err(PolarError::InvalidInput(format!(
                "{label}: BYML version {version}"
            )));
        }
        let keys = if kt != 0 {
            Self::read_strings(b, kt, label)?
        } else {
            Vec::new()
        };
        Ok(Self {
            b,
            label: label.to_owned(),
            version,
            keys,
            root,
        })
    }

    fn read_strings(b: &[u8], off: usize, label: &str) -> Result<Vec<String>> {
        if b.get(off).copied() != Some(0xC2) {
            return Err(PolarError::InvalidInput(format!(
                "{label}: no string table at {off:#x}"
            )));
        }
        let n = (read_u32_le(b, off)? >> 8) as usize;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let so = read_u32_le(b, off + 4 + 4 * i)? as usize;
            let start = off + so;
            let z = memchr::memchr(0, b.get(start..).unwrap_or(&[]))
                .ok_or_else(|| PolarError::InvalidInput(format!("{label}: unterminated key")))?;
            out.push(String::from_utf8_lossy(&b[start..start + z]).into_owned());
        }
        Ok(out)
    }

    fn children(&self, off: usize) -> Result<Vec<BymlChild<'_>>> {
        let b = self.b;
        let t = *b.get(off).ok_or_else(|| {
            PolarError::InvalidInput(format!("{}: node oob {off:#x}", self.label))
        })?;
        let n = (read_u32_le(b, off)? >> 8) as usize;
        let mut out = Vec::with_capacity(n);
        match t {
            0xC1 => {
                for i in 0..n {
                    let e = off + 4 + 8 * i;
                    let k_bytes = b.get(e..e + 3).ok_or_else(|| {
                        PolarError::InvalidInput(format!("{}: dict entry oob", self.label))
                    })?;
                    let k = usize::from(k_bytes[0])
                        | (usize::from(k_bytes[1]) << 8)
                        | (usize::from(k_bytes[2]) << 16);
                    let ty = b[e + 3];
                    let v = read_u32_le(b, e + 4)?;
                    let name = self.keys.get(k).map(String::as_str);
                    out.push((name, ty, v, e + 4));
                }
            }
            0xC0 => {
                let vo = off + 4 + ((n + 3) & !3);
                for i in 0..n {
                    let ty = *b.get(off + 4 + i).ok_or_else(|| {
                        PolarError::InvalidInput(format!("{}: array type oob", self.label))
                    })?;
                    let at = vo + 4 * i;
                    let v = read_u32_le(b, at)?;
                    out.push((None, ty, v, at));
                }
            }
            0x20 => {
                for i in 0..n {
                    let ty = *b.get(off + 4 + 8 * n + i).ok_or_else(|| {
                        PolarError::InvalidInput(format!("{}: hash dict type oob", self.label))
                    })?;
                    let at = off + 8 + 8 * i;
                    let v = read_u32_le(b, at)?;
                    out.push((None, ty, v, at));
                }
            }
            _ => {
                return Err(PolarError::InvalidInput(format!(
                    "{}: node type {t:#x} at {off:#x} is not a container",
                    self.label
                )));
            }
        }
        Ok(out)
    }

    /// Collect `(offset, value)` of every float word under `path` (`None` = every child).
    pub fn floats(&self, path: &[Option<&str>]) -> Result<Vec<(usize, f32)>> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        self.walk_floats(self.root, path, 0, &mut seen, &mut out)?;
        Ok(out)
    }

    fn walk_floats(
        &self,
        off: usize,
        path: &[Option<&str>],
        i: usize,
        seen: &mut BTreeSet<usize>,
        out: &mut Vec<(usize, f32)>,
    ) -> Result<()> {
        for (k, t, v, at) in self.children(off)? {
            if let Some(want) = path[i] {
                if k != Some(want) {
                    continue;
                }
            }
            if i == path.len() - 1 {
                if t != 0xD2 {
                    return Err(PolarError::InvalidInput(format!(
                        "{}: {:?} at {at:#x} is of type {t:#x}, not a float",
                        self.label, path[i]
                    )));
                }
                if seen.insert(at) {
                    out.push((at, read_f32_le(self.b, at)?));
                }
            } else if matches!(t, 0xC0 | 0xC1 | 0x20) {
                self.walk_floats(v as usize, path, i + 1, seen, out)?;
            } else if path[i].is_some() {
                return Err(PolarError::InvalidInput(format!(
                    "{}: {:?} at {at:#x} is of type {t:#x}, not a container",
                    self.label, path[i]
                )));
            }
        }
        Ok(())
    }
}

fn zstd_decompress_raw(
    raw: &[u8],
    dict: Option<&[u8]>,
    expected: Option<usize>,
) -> Result<Vec<u8>> {
    let mut dec = match dict {
        Some(d) => zstd::bulk::Decompressor::with_dictionary(d)
            .map_err(|e| PolarError::InvalidInput(format!("zstd dict init: {e}")))?,
        None => zstd::bulk::Decompressor::new()
            .map_err(|e| PolarError::InvalidInput(format!("zstd dec init: {e}")))?,
    };
    let cap = expected.unwrap_or_else(|| raw.len().saturating_mul(16).max(64 * 1024));
    let mut limit = cap;
    loop {
        match dec.decompress(raw, limit) {
            Ok(out) => return Ok(out),
            Err(e) if expected.is_none() && limit < 256 * 1024 * 1024 => {
                let msg = e.to_string();
                if msg.contains("Destination buffer is too small") {
                    limit *= 2;
                    continue;
                }
                return Err(PolarError::InvalidInput(format!("zstd decompress: {e}")));
            }
            Err(e) => return Err(PolarError::InvalidInput(format!("zstd decompress: {e}"))),
        }
    }
}

fn zstd_compress_like(data: &[u8], head: &FrameHeader, dict: Option<&[u8]>) -> Result<Vec<u8>> {
    let mut cmp = match dict {
        Some(d) => zstd::bulk::Compressor::with_dictionary(LEVEL, d)
            .map_err(|e| PolarError::InvalidInput(format!("zstd dict comp init: {e}")))?,
        None => zstd::bulk::Compressor::new(LEVEL)
            .map_err(|e| PolarError::InvalidInput(format!("zstd comp init: {e}")))?,
    };
    cmp.set_parameter(zstd::zstd_safe::CParameter::ContentSizeFlag(
        head.content_size.is_some(),
    ))
    .map_err(|e| PolarError::InvalidInput(format!("zstd contentsize flag: {e}")))?;
    cmp.set_parameter(zstd::zstd_safe::CParameter::ChecksumFlag(head.checksum))
        .map_err(|e| PolarError::InvalidInput(format!("zstd checksum flag: {e}")))?;
    cmp.set_parameter(zstd::zstd_safe::CParameter::DictIdFlag(head.dict_id != 0))
        .map_err(|e| PolarError::InvalidInput(format!("zstd dictid flag: {e}")))?;
    cmp.compress(data)
        .map_err(|e| PolarError::InvalidInput(format!("zstd compress: {e}")))
}

/// Load `{dict_id: dict_bytes}` from `Pack/ZsDic.pack.zs` in `root`.
pub fn dictionaries(root: &RomFs) -> Result<BTreeMap<u32, Vec<u8>>> {
    if !root.exists(ZSDIC_PATH) {
        return Ok(BTreeMap::new());
    }
    let raw = root.read_bytes(ZSDIC_PATH)?;
    let head = frame_header(&raw)?;
    let dec = zstd_decompress_raw(&raw, None, head.content_size.map(|v| v as usize))?;
    let mut out = BTreeMap::new();
    for m in sarc_members(&dec, ZSDIC_PATH)? {
        if dec.get(m.start..m.start + 4) == Some(&DICT_MAGIC) {
            let id = read_u32_le(&dec, m.start + 4)?;
            out.insert(id, dec[m.start..m.end].to_vec());
        }
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct PaletteRow {
    pub path: String,
    pub part: String,
    pub expected: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct PresetSpec {
    pub name: String,
    pub scale: f32,
    pub mode: ScaleMode,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct Palette {
    pub path: String,
    pub part: String,
    pub expected: Vec<f32>,
    pub raw: Vec<u8>,
    pub head: FrameHeader,
    pub dict: Option<Vec<u8>>,
    pub sarc: Vec<u8>,
    pub member: String,
    pub start: usize,
    pub end: usize,
    pub words: Vec<(usize, f32)>,
}

impl Palette {
    pub fn open(root: &RomFs, row: &PaletteRow, dict_root: Option<&RomFs>) -> Result<Self> {
        if !root.exists(&row.path) {
            return Err(PolarError::InvalidInput(format!(
                "{}: missing (the profile's scene_scale_palette names it)",
                row.path
            )));
        }
        let raw = root.read_bytes(&row.path)?;
        let head = frame_header(&raw)?;
        let dict = if head.dict_id != 0 {
            let dicts = dictionaries(dict_root.unwrap_or(root))?;
            let Some(d) = dicts.get(&head.dict_id) else {
                return Err(PolarError::InvalidInput(format!(
                    "{}: its frame needs zstd dictionary {}, which {ZSDIC_PATH} does not have",
                    row.path, head.dict_id
                )));
            };
            Some(d.clone())
        } else {
            None
        };
        let sarc =
            zstd_decompress_raw(&raw, dict.as_deref(), head.content_size.map(|v| v as usize))?;
        if let Some(cs) = head.content_size {
            if cs as usize != sarc.len() {
                return Err(PolarError::InvalidInput(format!(
                    "{}: the frame says {cs} bytes, it gives {}",
                    row.path,
                    sarc.len()
                )));
            }
        }
        let members = sarc_members(&sarc, &row.path)?;
        let hits: Vec<SarcMember> = members
            .into_iter()
            .filter(|m| m.name.contains(&row.part))
            .collect();
        if hits.len() != 1 {
            let names = if hits.is_empty() {
                "none".to_owned()
            } else {
                hits.iter()
                    .map(|m| m.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            return Err(PolarError::InvalidInput(format!(
                "{}: {} members are named *{}*, the profile needs exactly one: {names}",
                row.path,
                hits.len(),
                row.part
            )));
        }
        let m = &hits[0];
        let label = format!("{}/{}", row.path, m.name);
        let byml = Byml::parse(&sarc[m.start..m.end], &label)?;
        let words = byml.floats(&PATH_KEYS)?;
        if words.is_empty() {
            return Err(PolarError::InvalidInput(format!(
                "{label}: no DynamicResolutionParam/LevelPaletteDict/*/DynamicResolutionLevelParamList/*/ResolutionReduceScale"
            )));
        }
        Ok(Self {
            path: row.path.clone(),
            part: row.part.clone(),
            expected: row.expected.clone(),
            raw,
            head,
            dict,
            sarc,
            member: m.name.clone(),
            start: m.start,
            end: m.end,
            words,
        })
    }

    pub fn scales(&self) -> Vec<f32> {
        self.words.iter().map(|&(_, v)| v).collect()
    }

    pub fn matches(&self) -> bool {
        self.words.len() == self.expected.len()
            && self
                .words
                .iter()
                .zip(&self.expected)
                .all(|(&(_, v), &e)| v.to_bits() == e.to_bits())
    }

    pub fn rewrite(&self, scale: f32, mode: ScaleMode) -> Result<(Vec<u8>, Vec<f32>)> {
        let mut new = self.sarc.clone();
        let mut out = Vec::with_capacity(self.words.len());
        for &(at, v) in &self.words {
            let w = if mode == ScaleMode::Fixed || v < scale {
                scale
            } else {
                v
            };
            let pos = self.start + at;
            new[pos..pos + 4].copy_from_slice(&w.to_le_bytes());
            out.push(w);
        }
        let packed = zstd_compress_like(&new, &self.head, self.dict.as_deref())?;
        self.check(&packed, &new)?;
        Ok((packed, out))
    }

    fn check(&self, packed: &[u8], new: &[u8]) -> Result<()> {
        let h = frame_header(packed)?;
        if h.dict_id != self.head.dict_id {
            return Err(PolarError::InvalidInput(format!(
                "{}: the new frame's dict_id is {}, the original's {}",
                self.path, h.dict_id, self.head.dict_id
            )));
        }
        if h.checksum != self.head.checksum {
            return Err(PolarError::InvalidInput(format!(
                "{}: the new frame's checksum is {}, the original's {}",
                self.path, h.checksum as u8, self.head.checksum as u8
            )));
        }
        if h.content_size.is_some() != self.head.content_size.is_some()
            || h.content_size
                .is_some_and(|cs| cs as usize != self.sarc.len())
        {
            return Err(PolarError::InvalidInput(format!(
                "{}: the new frame records content size {:?}, the original {:?}",
                self.path, h.content_size, self.head.content_size
            )));
        }
        let d = zstd_decompress_raw(packed, self.dict.as_deref(), Some(self.sarc.len()))?;
        if d.len() != self.sarc.len() {
            return Err(PolarError::InvalidInput(format!(
                "{}: the new pack decompresses to {} bytes, the original to {}",
                self.path,
                d.len(),
                self.sarc.len()
            )));
        }
        if d != new {
            return Err(PolarError::InvalidInput(format!(
                "{}: the new pack does not decompress to the rewritten bytes",
                self.path
            )));
        }
        let mut back = d.clone();
        for &(at, _) in &self.words {
            let pos = self.start + at;
            back[pos..pos + 4].copy_from_slice(&self.sarc[pos..pos + 4]);
        }
        if back != self.sarc {
            let first = back
                .iter()
                .zip(&self.sarc)
                .position(|(a, b)| a != b)
                .unwrap_or(0);
            return Err(PolarError::InvalidInput(format!(
                "{}: the new pack differs outside the scale words, first at {first:#x}",
                self.path
            )));
        }
        let m_new = sarc_members(&d, &self.path)?;
        let m_old = sarc_members(&self.sarc, &self.path)?;
        if m_new != m_old {
            return Err(PolarError::InvalidInput(format!(
                "{}: the new SARC's members moved",
                self.path
            )));
        }
        Ok(())
    }
}

pub fn palette_rows(g: &Game) -> Result<Vec<PaletteRow>> {
    let mut out = Vec::new();
    for v in g.values("scene_scale_palette") {
        if v.len() < 3 {
            return Err(PolarError::InvalidInput(format!(
                "{}: scene_scale_palette takes <RomFS path> <member name part> <expected scales, comma-separated>: {v:?}",
                g.id
            )));
        }
        let mut expected = Vec::new();
        for s in v[2].split(',') {
            let val: f32 = s.parse().map_err(|_| {
                PolarError::InvalidInput(format!(
                    "{}: scene_scale_palette expected scales are not numbers: {}",
                    g.id, v[2]
                ))
            })?;
            expected.push(val);
        }
        out.push(PaletteRow {
            path: v[0].trim_start_matches('/').to_owned(),
            part: v[1].clone(),
            expected,
        });
    }
    Ok(out)
}

fn check_name(g: &Game, key: &str, name: &str) -> Result<String> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(PolarError::InvalidInput(format!(
            "{}: {key} name {name:?}: letters, digits, - and _ only (it names a folder)",
            g.id
        )));
    }
    Ok(name.to_owned())
}

fn parse_size(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.split_once('x')?;
    let w: u32 = w.parse().ok()?;
    let h: u32 = h.parse().ok()?;
    if w > 0 && h > 0 {
        Some((w, h))
    } else {
        None
    }
}

pub fn scene_scale_rows(g: &Game) -> Result<Vec<PresetSpec>> {
    let mut out = Vec::new();
    for v in g.values("scene_scale") {
        if v.len() < 3 {
            return Err(PolarError::InvalidInput(format!(
                "{}: scene_scale takes <name> <scale> <fixed|floor> <label>: {v:?}",
                g.id
            )));
        }
        let mode = ScaleMode::parse(&v[2])?;
        let s: f32 = v[1].parse().map_err(|_| {
            PolarError::InvalidInput(format!(
                "{}: scene_scale {}: {} is not a number",
                g.id, v[0], v[1]
            ))
        })?;
        if !(0.05..=1.0).contains(&s) {
            return Err(PolarError::InvalidInput(format!(
                "{}: scene_scale {}: {s} is outside 0.05..1",
                g.id, v[0]
            )));
        }
        let name = check_name(g, "scene_scale", &v[0])?;
        let label = if v.len() > 3 {
            v[3..].join(" ")
        } else {
            name.clone()
        };
        out.push(PresetSpec {
            name,
            scale: s,
            mode,
            label,
        });
    }
    Ok(out)
}

pub fn outputs(g: &Game) -> Result<BTreeMap<String, (u32, u32, bool)>> {
    let choices: BTreeSet<String> = g
        .values("graphics_scale")
        .into_iter()
        .filter_map(|v| v.first().cloned())
        .collect();
    let mut out = BTreeMap::new();
    for v in g.values("scene_output") {
        if v.len() < 3
            || parse_size(&v[1]).is_none()
            || !matches!(v[2].as_str(), "measured" | "open")
        {
            return Err(PolarError::InvalidInput(format!(
                "{}: scene_output takes <window choice> <WxH> <measured|open>: {v:?}",
                g.id
            )));
        }
        if !choices.is_empty() && !choices.contains(&v[0]) {
            return Err(PolarError::InvalidInput(format!(
                "{}: scene_output {}: not a graphics_scale choice",
                g.id, v[0]
            )));
        }
        if out.contains_key(&v[0]) {
            return Err(PolarError::InvalidInput(format!(
                "{}: scene_output {} repeats",
                g.id, v[0]
            )));
        }
        if let Some((w, h)) = parse_size(&v[1]) {
            out.insert(v[0].clone(), (w, h, v[2] == "measured"));
        }
    }
    Ok(out)
}

pub struct ResPreset {
    pub id: String,
    pub window: String,
    pub mode: String,
    pub height: u32,
    pub scale: Option<f32>,
    pub label: String,
}

pub fn res_presets(g: &Game) -> Result<Vec<ResPreset>> {
    let choices: BTreeSet<String> = g
        .values("graphics_scale")
        .into_iter()
        .filter_map(|v| v.first().cloned())
        .collect();
    let outs = if g.values("scene_output").is_empty() {
        BTreeMap::new()
    } else {
        outputs(g)?
    };
    let mut out = Vec::new();
    let mut seen_ids = BTreeSet::new();
    for v in g.values("res_preset") {
        if v.len() < 3 {
            return Err(PolarError::InvalidInput(format!(
                "{}: res_preset takes <id> <window choice> <default|floor:H|fixed:H> <label>: {v:?}",
                g.id
            )));
        }
        let pid = check_name(g, "res_preset", &v[0])?;
        let win = v[1].clone();
        if !choices.is_empty() && !choices.contains(&win) {
            return Err(PolarError::InvalidInput(format!(
                "{}: res_preset {pid}: window {win} is not a graphics_scale choice",
                g.id
            )));
        }
        let (mode, h) = if v[2] == "default" {
            ("default".to_owned(), 0u32)
        } else if let Some((m, hs)) = v[2].split_once(':') {
            let _ = ScaleMode::parse(m)?;
            let h: u32 = hs.parse().map_err(|_| {
                PolarError::InvalidInput(format!("{}: invalid res_preset height {}", g.id, v[2]))
            })?;
            if h == 0 {
                return Err(PolarError::InvalidInput(format!(
                    "{}: invalid res_preset height 0",
                    g.id
                )));
            }
            (m.to_owned(), h)
        } else {
            return Err(PolarError::InvalidInput(format!(
                "{}: invalid res_preset target {}",
                g.id, v[2]
            )));
        };
        let scale = if mode != "default" {
            if g.values("scene_scale_palette").is_empty() {
                return Err(PolarError::InvalidInput(format!(
                    "{}: res_preset {pid}: a {mode} scene needs a scene_scale_palette row",
                    g.id
                )));
            }
            let Some(&(_, out_h, _)) = outs.get(&win) else {
                return Err(PolarError::InvalidInput(format!(
                    "{}: res_preset {pid}: no scene_output row for window {win}",
                    g.id
                )));
            };
            let sc = (h as f32) / (out_h as f32);
            if !(0.05..=1.0).contains(&sc) {
                return Err(PolarError::InvalidInput(format!(
                    "{}: res_preset {pid}: {h} lines at a {out_h}-line output is scale {sc:.4}, outside 0.05..1",
                    g.id
                )));
            }
            Some(sc)
        } else {
            None
        };
        if !seen_ids.insert(pid.clone()) {
            return Err(PolarError::InvalidInput(format!(
                "{}: res_preset ids repeat",
                g.id
            )));
        }
        let label = if v.len() > 3 {
            v[3..].join(" ")
        } else {
            pid.clone()
        };
        out.push(ResPreset {
            id: pid,
            window: win,
            mode,
            height: h,
            scale,
            label,
        });
    }
    Ok(out)
}

pub fn presets(g: &Game) -> Result<Vec<PresetSpec>> {
    let mut out = scene_scale_rows(g)?;
    for p in res_presets(g)? {
        if let Some(scale) = p.scale {
            out.push(PresetSpec {
                name: p.id,
                scale,
                mode: ScaleMode::parse(&p.mode)?,
                label: p.label,
            });
        }
    }
    let uniq: BTreeSet<&str> = out.iter().map(|p| p.name.as_str()).collect();
    if uniq.len() != out.len() {
        return Err(PolarError::InvalidInput(format!(
            "{}: scene_scale names and res_preset ids repeat",
            g.id
        )));
    }
    Ok(out)
}

pub fn find(root: &RomFs, g: &Game) -> Result<Palette> {
    let rows = palette_rows(g)?;
    if rows.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "{}: the profile has no scene_scale_palette row",
            g.id
        )));
    }
    let mut seen = Vec::new();
    for row in &rows {
        match Palette::open(root, row, None) {
            Ok(p) if p.matches() => return Ok(p),
            Ok(p) => {
                let got = p
                    .scales()
                    .into_iter()
                    .map(fmt_g)
                    .collect::<Vec<_>>()
                    .join(",");
                let exp = p
                    .expected
                    .iter()
                    .copied()
                    .map(fmt_g)
                    .collect::<Vec<_>>()
                    .join(",");
                seen.push(format!(
                    "{}/{}: scales {got}, the profile expects {exp}",
                    p.path, p.member
                ));
            }
            Err(e) => seen.push(e.to_string()),
        }
    }
    Err(PolarError::InvalidInput(format!(
        "no scene_scale_palette row of the profile matches this RomFS (another build?): {}",
        seen.join("; ")
    )))
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| PolarError::io(parent.display().to_string(), e))?;
    }
    let tmp = path.with_file_name(format!(
        "{}.partial",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("tmp")
    ));
    fs::write(&tmp, data).map_err(|e| PolarError::io(tmp.display().to_string(), e))?;
    fs::rename(&tmp, path).map_err(|e| PolarError::io(path.display().to_string(), e))?;
    Ok(())
}

/// Build all overlays into `out/<name>/<pack path>` and write `out/scene_res.tsv`.
pub fn make(
    romfs_spec: &str,
    out_dir: &Path,
    g: &Game,
    chosen: Option<Vec<PresetSpec>>,
    env: &EnvOverlay,
) -> Result<Vec<MadeOverlay>> {
    let root = RomFs::open(romfs_spec, env)?;
    let p = find(&root, g)?;
    let ps = match chosen {
        Some(c) => c,
        None => presets(g)?,
    };
    if ps.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "{}: the profile has no scene_scale row and no res_preset row with a floor or fixed scene",
            g.id
        )));
    }
    let _ = fs::remove_file(out_dir.join(MANIFEST));
    let mut made = Vec::with_capacity(ps.len());
    for spec in ps {
        let (packed, scales) = p.rewrite(spec.scale, spec.mode)?;
        write_atomic(&out_dir.join(&spec.name).join(&p.path), &packed)?;
        made.push((spec.name, spec.scale, spec.mode, spec.label, scales));
    }
    let sha = format!("{:x}", Sha256::digest(&p.raw));
    let mut rows = format!(
        "source\t{}\t{}\t{}\t{sha}\noriginal\t{}\n",
        p.path,
        p.member,
        p.raw.len(),
        p.scales()
            .into_iter()
            .map(fmt_g)
            .collect::<Vec<_>>()
            .join(",")
    );
    for (n, s, m, lb, sc) in &made {
        let scs = sc.iter().copied().map(fmt_g).collect::<Vec<_>>().join(",");
        rows.push_str(&format!(
            "preset\t{n}\t{}\t{}\t{scs}\t{lb}\n",
            fmt_g(*s),
            m.as_str()
        ));
    }
    write_atomic(&out_dir.join(MANIFEST), rows.as_bytes())?;
    Ok(made)
}
