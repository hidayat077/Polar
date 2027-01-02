//! Shader key hashing (`skey`), NVN/NVN2 control & code validation, binary `BTCDBTCD`
//! record serialization, deduplication (`Shaders`), and pairing/facts helpers
//! (port of `dm/gfx/tools/shader_split.py` core key and table logic).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use memchr::memmem;
use polar_core::{PolarError, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const CTL_MAGIC: [u8; 4] = [0x34, 0x12, 0x76, 0x98];
pub const GFX_MAGIC: [u8; 4] = [0x78, 0x56, 0x34, 0x12];
pub const CS_MAGIC: [u8; 4] = [0x79, 0x56, 0x34, 0x12];
pub const GLSLC_MAGIC: [u8; 4] = [0x91, 0x68, 0x86, 0x19];
pub const GPUCODEONLY: &[u8; 12] = b"GPUCODEONLY\0";
pub const REC_SEP: &[u8; 8] = b"BTCDBTCD";
pub const NVN2_KEY_CTL: usize = 0x48;

pub const STAGES: [&str; 6] = ["vs", "hs", "ds", "gs", "ps", "cs"];
pub const NV_STAGES: [&str; 6] = ["vs", "ps", "gs", "hs", "ds", "cs"];

pub const EMPTY_RECORD: [u8; 0x38] = {
    let mut rec = [0u8; 0x38];
    rec[0] = b'B';
    rec[1] = b'T';
    rec[2] = b'C';
    rec[3] = b'D';
    rec[4] = b'B';
    rec[5] = b'T';
    rec[6] = b'C';
    rec[7] = b'D';
    rec
};

/// Sources whose every shader is a program of one stage (paired via `separable_pairs`).
pub const SINGLE_STAGE: &[&str] = &[
    "#GLSLC@",
    "#VIPER",
    "#CIVBSF@",
    "#UE",
    "#MTSPK@",
    "#MGFX@",
    "#NLG",
    "#PGSO",
    "#RAW@",
    "#TFXO@",
    "#NEEDLE@",
    "#SNOWDROP@",
    "#PHYRE@",
    "#SUMO@",
    "#NVNSH@",
    "#CPCK",
    "#FXP@",
];

/// Control byte range masked to zero during key hashing (`shader_key_skip` in `game.tsv`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeySkip {
    pub offset: usize,
    pub len: usize,
}

impl KeySkip {
    /// Parse `"<offset>+<len>"` (hex `0x..` or decimal) as stored in `game.tsv`.
    pub fn parse(spec: &str) -> Result<Self> {
        let mut parts = spec.split('+');
        let a = parts.next().ok_or_else(|| {
            PolarError::InvalidInput(format!("invalid shader_key_skip spec: {spec:?}"))
        })?;
        let b = parts.next().ok_or_else(|| {
            PolarError::InvalidInput(format!("invalid shader_key_skip spec: {spec:?}"))
        })?;
        if parts.next().is_some() {
            return Err(PolarError::InvalidInput(format!(
                "invalid shader_key_skip spec: {spec:?}"
            )));
        }
        Ok(Self {
            offset: parse_int_auto(a)?,
            len: parse_int_auto(b)?,
        })
    }
}

fn parse_int_auto(s: &str) -> Result<usize> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        usize::from_str_radix(hex, 16)
            .map_err(|e| PolarError::InvalidInput(format!("invalid hex integer {s:?}: {e}")))
    } else {
        s.parse::<usize>()
            .map_err(|e| PolarError::InvalidInput(format!("invalid integer {s:?}: {e}")))
    }
}

#[inline]
pub fn le_u16(d: &[u8], o: usize) -> Option<u16> {
    let s = d.get(o..o + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
pub fn le_u32(d: &[u8], o: usize) -> Option<u32> {
    let s = d.get(o..o + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
pub fn le_i32(d: &[u8], o: usize) -> Option<i32> {
    le_u32(d, o).map(|v| v as i32)
}

#[inline]
pub fn le_u64(d: &[u8], o: usize) -> Option<u64> {
    let s = d.get(o..o + 8)?;
    Some(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

#[inline]
pub fn be_u32(d: &[u8], o: usize) -> Option<u32> {
    let s = d.get(o..o + 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
pub fn be_u64(d: &[u8], o: usize) -> Option<u64> {
    let s = d.get(o..o + 8)?;
    Some(u64::from_be_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

pub fn field_u16(d: &[u8], at: usize, where_label: &str) -> Result<u16> {
    le_u16(d, at).ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "{where_label}: 0x2 bytes at {at:#x} lie outside the {:#x} bytes there are",
            d.len()
        ))
    })
}

pub fn field_u32(d: &[u8], at: usize, where_label: &str) -> Result<u32> {
    le_u32(d, at).ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "{where_label}: 0x4 bytes at {at:#x} lie outside the {:#x} bytes there are",
            d.len()
        ))
    })
}

pub fn field_u64(d: &[u8], at: usize, where_label: &str) -> Result<u64> {
    le_u64(d, at).ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "{where_label}: 0x8 bytes at {at:#x} lie outside the {:#x} bytes there are",
            d.len()
        ))
    })
}

pub fn span<'a>(d: &'a [u8], at: usize, n: usize, where_label: &str) -> Result<&'a [u8]> {
    let end = at.checked_add(n).ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "{where_label}: {n:#x} bytes at {at:#x} lie outside the {:#x} bytes there are",
            d.len()
        ))
    })?;
    d.get(at..end).ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "{where_label}: {n:#x} bytes at {at:#x} lie outside the {:#x} bytes there are",
            d.len()
        ))
    })
}

/// True when `ctl` is an NVN2 (Switch 2, version `0xc9`) control section.
#[inline]
pub fn nvn2_ctl(ctl: &[u8]) -> bool {
    ctl.len() >= NVN2_KEY_CTL && ctl[..4] == CTL_MAGIC && ctl[4..8] == [0xc9, 0, 0, 0]
}

/// Number of control bytes included in the shader key.
#[inline]
pub fn ctl_len(ctl: &[u8]) -> usize {
    if nvn2_ctl(ctl) {
        return NVN2_KEY_CTL;
    }
    let n = le_u32(ctl, 0x20).unwrap_or(0) as usize;
    if (0x760..0x880).contains(&n) {
        n
    } else {
        0x880
    }
}

/// The control bytes hashed into `skey`, with NVN2 `+0x30` or `shader_key_skip` masked to zeros.
pub fn key_ctl(ctl: &[u8], skip: KeySkip) -> Cow<'_, [u8]> {
    let clen = ctl_len(ctl).min(ctl.len());
    let c = &ctl[..clen];
    if nvn2_ctl(ctl) {
        let mut owned = c.to_vec();
        if owned.len() >= 0x34 {
            owned[0x30..0x34].fill(0);
        }
        return Cow::Owned(owned);
    }
    if skip.len > 0
        && skip
            .offset
            .checked_add(skip.len)
            .is_some_and(|e| e <= c.len())
    {
        let mut owned = c.to_vec();
        owned[skip.offset..skip.offset + skip.len].fill(0);
        return Cow::Owned(owned);
    }
    Cow::Borrowed(c)
}

/// 16-hex-character shader key: `sha256(key_ctl(ctl) || code)[:16]`.
pub fn skey(ctl: &[u8], code: &[u8], skip: KeySkip) -> String {
    let mut h = Sha256::new();
    h.update(key_ctl(ctl, skip).as_ref());
    h.update(code);
    let digest = h.finalize();
    let mut out = String::with_capacity(16);
    for &b in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Content digest equivalent to `same_shader(a, b)` for deduplication even when body bytes are dropped.
pub fn shader_sig(ctl: &[u8], code: &[u8], skip: KeySkip) -> [u8; 32] {
    let mut h = Sha256::new();
    if nvn2_ctl(ctl) {
        let kc = key_ctl(ctl, skip);
        let c_len = (1 + kc.len()) as u64;
        h.update((code.len() as u64).to_le_bytes());
        h.update(c_len.to_le_bytes());
        h.update(code);
        h.update(b"N");
        h.update(kc.as_ref());
    } else {
        let raw_n = if ctl.len() >= 0x24 {
            le_u32(ctl, 0x20).unwrap_or(ctl.len() as u32) as usize
        } else {
            ctl.len()
        };
        let n = if (0x760..=ctl.len()).contains(&raw_n) {
            raw_n
        } else {
            ctl.len()
        };
        if skip.len > 0 && skip.offset.checked_add(skip.len).is_some_and(|e| e <= n) {
            let c_len = (1 + n - skip.len) as u64;
            h.update((code.len() as u64).to_le_bytes());
            h.update(c_len.to_le_bytes());
            h.update(code);
            h.update(b"C");
            h.update(&ctl[..skip.offset]);
            h.update(&ctl[skip.offset + skip.len..n]);
        } else {
            let c_len = (1 + n) as u64;
            h.update((code.len() as u64).to_le_bytes());
            h.update(c_len.to_le_bytes());
            h.update(code);
            h.update(b"C");
            h.update(&ctl[..n]);
        }
    }
    let digest = h.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Two copies of one key hold the same shader.
pub fn same_shader(
    ctl_a: &[u8],
    code_a: &[u8],
    ctl_b: &[u8],
    code_b: &[u8],
    skip: KeySkip,
) -> bool {
    if code_a != code_b {
        return false;
    }
    if nvn2_ctl(ctl_a) {
        return nvn2_ctl(ctl_b) && key_ctl(ctl_a, skip) == key_ctl(ctl_b, skip);
    }
    let raw_n = if ctl_a.len() >= 0x24 {
        le_u32(ctl_a, 0x20).unwrap_or(ctl_a.len() as u32) as usize
    } else {
        ctl_a.len()
    };
    let n = if raw_n >= 0x760 && raw_n <= ctl_a.len().min(ctl_b.len()) {
        raw_n
    } else {
        ctl_a.len().max(ctl_b.len())
    };
    if n > ctl_a.len() || n > ctl_b.len() {
        return false;
    }
    if skip.len > 0 && skip.offset.checked_add(skip.len).is_some_and(|e| e <= n) {
        ctl_a[..skip.offset] == ctl_b[..skip.offset]
            && ctl_a[skip.offset + skip.len..n] == ctl_b[skip.offset + skip.len..n]
    } else {
        ctl_a[..n] == ctl_b[..n]
    }
}

/// Graphics stage from Maxwell/Ampere SPH word 0 at `code + 0x30`.
#[inline]
pub fn sph_stage_word(w: u32) -> Option<&'static str> {
    let st = (w >> 10) & 0xf;
    if st == 0 && (w & 0x1f) == 1 {
        return Some("vs");
    }
    match st {
        1 => Some("vs"),
        2 => Some("hs"),
        3 => Some("ds"),
        4 => Some("gs"),
        5 => Some("ps"),
        _ => None,
    }
}

#[inline]
pub fn sph_stage(code: &[u8]) -> Option<&'static str> {
    let w = le_u32(code, 0x30)?;
    sph_stage_word(w)
}

#[inline]
pub fn nvn2_ctl_stage_byte(b: u8) -> Option<&'static str> {
    match b {
        5 => Some("cs"),
        6 => Some("ts"),
        7 => Some("ms"),
        _ => None,
    }
}

/// Stage of an NVN2 shader from control `+0x56` or SPH at `code + 0`.
#[inline]
pub fn nvn2_stage(ctl: &[u8], code: &[u8]) -> Option<&'static str> {
    if let Some(&b) = ctl.get(0x56) {
        if let Some(st) = nvn2_ctl_stage_byte(b) {
            return Some(st);
        }
    }
    le_u32(code, 0).and_then(sph_stage_word)
}

/// Stage of a GLSLC output from its code header, NVN2 control, or headerless compute thread group.
pub fn glslc_stage(ctl: &[u8], code: &[u8]) -> Option<&'static str> {
    if nvn2_ctl(ctl) {
        return nvn2_stage(ctl, code);
    }
    let magic = code.get(..4);
    let headerless_cs = magic != Some(&CS_MAGIC)
        && magic != Some(&GFX_MAGIC)
        && ctl.len() >= 0x754
        && le_u32(ctl, 0x748).unwrap_or(0) != 0
        && le_u32(ctl, 0x74c).unwrap_or(0) != 0
        && le_u32(ctl, 0x750).unwrap_or(0) != 0;
    if magic == Some(&CS_MAGIC) || headerless_cs {
        Some("cs")
    } else if magic == Some(&GFX_MAGIC) && code.len() >= 0x34 {
        sph_stage(code)
    } else {
        None
    }
}

/// Map short stage tag (`vs`, `ps`, ...) to `shader_map.tsv` column 3 name.
pub fn stage_name(st: &str) -> &'static str {
    match st {
        "vs" => "vertex",
        "hs" => "hull",
        "ds" => "domain",
        "gs" => "geometry",
        "ps" => "pixel",
        "cs" => "compute",
        "ts" => "task",
        "ms" => "mesh",
        "rt" => "raytracing",
        _ => "unknown",
    }
}

/// Validate consistency between stage, control section, and code area.
/// Returns `None` when valid, or an error description string.
pub fn check(st: &str, ctl: &[u8], code: &[u8]) -> Option<&'static str> {
    if ctl.get(..4) != Some(&CTL_MAGIC) || ctl.len() < 0x24 || ctl.len() < ctl_len(ctl) {
        return Some("bad control section");
    }
    if nvn2_ctl(ctl) {
        return if le_u32(ctl, 0x44).is_some_and(|n| n as usize == code.len()) {
            None
        } else {
            Some("control +0x44 does not match the code area length")
        };
    }
    let magic = code.get(..4);
    if (st == "cs"
        && (magic == Some(&CS_MAGIC) || magic == Some(&GFX_MAGIC))
        && magic != Some(&CS_MAGIC))
        || (st != "cs" && magic != Some(&GFX_MAGIC))
    {
        return Some("code area header magic does not match the stage");
    }
    if le_u32(ctl, 0x704).is_none_or(|n| n as usize != code.len()) {
        return Some("control +0x704 does not match the code area length");
    }
    None
}

/// Serialize one shader into the binary `BTCDBTCD` package record format.
pub fn package_record(ctl: &[u8], code: &[u8]) -> Vec<u8> {
    let mut rec = Vec::with_capacity(0x38 + code.len() + ctl.len());
    rec.extend_from_slice(&EMPTY_RECORD);
    rec[0x28..0x2c].copy_from_slice(&(ctl.len() as u32).to_le_bytes());
    rec[0x2c..0x30].copy_from_slice(&(code.len() as u32).to_le_bytes());
    rec.extend_from_slice(code);
    rec.extend_from_slice(ctl);
    rec
}

/// Check whether `package_record(ctl, code)` would fail to parse back cleanly in `dmsh_build`.
pub fn record_problem(ctl: &[u8], code: &[u8]) -> Option<&'static str> {
    let mut lens = [0u8; 8];
    lens[..4].copy_from_slice(&(ctl.len() as u32).to_le_bytes());
    lens[4..8].copy_from_slice(&(code.len() as u32).to_le_bytes());
    if memmem::find(&lens, &CTL_MAGIC).is_some()
        || memmem::find(code, &CTL_MAGIC).is_some()
        || ctl.get(..4) != Some(&CTL_MAGIC)
    {
        return Some(
            "the control magic appears in the code area, dmsh_build would split the record wrongly",
        );
    }
    let boundary_sep = if !code.is_empty() && !ctl.is_empty() {
        let mut join = [0u8; 14];
        let a = &code[code.len().saturating_sub(7)..];
        let b = &ctl[..ctl.len().min(7)];
        join[..a.len()].copy_from_slice(a);
        join[a.len()..a.len() + b.len()].copy_from_slice(b);
        memmem::find(&join[..a.len() + b.len()], REC_SEP).is_some()
    } else {
        false
    };
    if memmem::find(&lens, REC_SEP).is_some()
        || memmem::find(code, REC_SEP).is_some()
        || memmem::find(ctl, REC_SEP).is_some()
        || boundary_sep
    {
        return Some("the record separator appears inside the record");
    }
    None
}

/// Raw shader emitted by a format reader prior to deduplication.
#[derive(Debug, Clone)]
pub struct ShaderItem {
    pub where_label: String,
    pub stage: &'static str,
    pub ctl: Vec<u8>,
    pub code: Vec<u8>,
}

/// Deduplicated shader entry stored per key in `Shaders`.
#[derive(Debug, Clone)]
pub struct ShaderEntry {
    pub where_label: String,
    pub stage: &'static str,
    pub ctl: Vec<u8>,
    pub code: Vec<u8>,
    pub sig: [u8; 32],
    pub problem: Option<&'static str>,
    pub kept: bool,
}

impl ShaderEntry {
    pub fn from_raw(
        where_label: String,
        stage: &'static str,
        ctl: Vec<u8>,
        code: Vec<u8>,
        key: &str,
        skip: KeySkip,
        keep: Option<&HashSet<String>>,
    ) -> Self {
        let sig = shader_sig(&ctl, &code, skip);
        let problem = record_problem(&ctl, &code);
        if let Some(keep_set) = keep {
            if !keep_set.contains(key) && stage != "ts" && stage != "ms" {
                let ctl_cap = if stage == "cs" { 0x760 } else { 0x80 };
                let ctl_trunc = ctl[..ctl.len().min(ctl_cap)].to_vec();
                let code_trunc = code[..code.len().min(0x80)].to_vec();
                return Self {
                    where_label,
                    stage,
                    ctl: ctl_trunc,
                    code: code_trunc,
                    sig,
                    problem,
                    kept: false,
                };
            }
        }
        Self {
            where_label,
            stage,
            ctl,
            code,
            sig,
            problem,
            kept: true,
        }
    }
}

/// Streaming deduplicating shader collector (port of `shader_split.py::Shaders`).
/// Also carries per-scan `bahs_var` mappings (replacing Python's global `BAHS_VAR` dict).
#[derive(Debug, Default)]
pub struct Shaders {
    pub uniq: HashMap<String, ShaderEntry>,
    pub seen: Vec<(String, &'static str, String)>,
    pub bahs_var: HashMap<String, String>,
    pub raw_items: Option<Vec<ShaderItem>>,
    pub skip: KeySkip,
    keep: Option<HashSet<String>>,
}

impl Shaders {
    pub fn new(skip: KeySkip, keep: Option<HashSet<String>>) -> Self {
        Self {
            uniq: HashMap::new(),
            seen: Vec::new(),
            bahs_var: HashMap::new(),
            raw_items: None,
            skip,
            keep,
        }
    }

    /// Collector that records every emitted `ShaderItem` verbatim (matching Python's plain
    /// `found = []` list used for `main` / runtime NRO scans before `last_entries()`).
    pub fn new_raw(skip: KeySkip, keep: Option<HashSet<String>>) -> Self {
        Self {
            uniq: HashMap::new(),
            seen: Vec::new(),
            bahs_var: HashMap::new(),
            raw_items: Some(Vec::new()),
            skip,
            keep,
        }
    }

    pub fn len(&self) -> usize {
        self.seen.len()
    }

    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }

    pub fn push(
        &mut self,
        where_label: String,
        stage: &'static str,
        ctl: Vec<u8>,
        code: Vec<u8>,
    ) -> Result<()> {
        let key = skey(&ctl, &code, self.skip);
        self.seen.push((where_label.clone(), stage, key.clone()));
        if let Some(raw) = &mut self.raw_items {
            raw.push(ShaderItem {
                where_label,
                stage,
                ctl,
                code,
            });
            return Ok(());
        }
        if let Some(old) = self.uniq.get(&key) {
            if old.sig != shader_sig(&ctl, &code, self.skip) {
                return Err(PolarError::InvalidInput(format!(
                    "key {key} is the same but the control section or code area differs ({where_label})"
                )));
            }
        } else {
            let entry = ShaderEntry::from_raw(
                where_label,
                stage,
                ctl,
                code,
                &key,
                self.skip,
                self.keep.as_ref(),
            );
            self.uniq.insert(key, entry);
        }
        Ok(())
    }

    pub fn push_item(&mut self, item: ShaderItem) -> Result<()> {
        self.push(item.where_label, item.stage, item.ctl, item.code)
    }

    pub fn extend_items<I: IntoIterator<Item = ShaderItem>>(&mut self, items: I) -> Result<()> {
        for item in items {
            self.push_item(item)?;
        }
        Ok(())
    }
}

/// Bitmask of generic attributes `0..32` read by a Maxwell pixel shader (SPH words 6..13).
pub fn ps_inputs(code: &[u8]) -> u32 {
    let mut mask = 0u32;
    for i in 0..32usize {
        if let Some(word) = le_u32(code, 0x30 + 4 * (6 + (i >> 2))) {
            if ((word >> ((i & 3) * 8)) & 0xff) != 0 {
                mask |= 1u32 << i;
            }
        }
    }
    mask
}

/// Deterministic greedy set cover of pixel shader generic inputs; ties go to the smaller key.
pub fn pixel_input_cover(shaders: &BTreeMap<String, &[u8]>) -> Vec<String> {
    let ins: Vec<(&str, u32)> = shaders
        .iter()
        .map(|(k, code)| (k.as_str(), ps_inputs(code)))
        .collect();
    let mut left: u32 = ins.iter().fold(0u32, |acc, &(_, m)| acc | m);
    let mut cover = Vec::new();
    while left != 0 {
        let mut best: Option<(&str, u32, u32)> = None;
        for &(k, m) in &ins {
            let gain = (m & left).count_ones();
            let better = match best {
                None => true,
                Some((bk, bg, _)) => gain > bg || (gain == bg && k < bk),
            };
            if better {
                best = Some((k, gain, m));
            }
        }
        let Some((k, gain, m)) = best else {
            break;
        };
        if gain == 0 {
            break;
        }
        cover.push(k.to_owned());
        left &= !m;
    }
    cover
}

/// Pair category extracted from `var_pairs`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PairKind {
    Normal(String, String),
    Prog(String, String),
    Mesh(String, String),
    Task(String, String),
}

/// Extract vertex/pixel, BAHS program, mesh/pixel, and task/mesh pairs from seen shaders.
pub fn var_pairs(
    seen: &[(String, &'static str, String)],
    bahs_var: &HashMap<String, String>,
) -> BTreeSet<PairKind> {
    let mut var: HashMap<&str, HashMap<&'static str, &str>> = HashMap::new();
    for (where_label, st, key) in seen {
        let g = if where_label.contains("#var") {
            Some(where_label.as_str())
        } else {
            bahs_var.get(where_label).map(String::as_str)
        };
        if let Some(group) = g {
            var.entry(group).or_default().insert(*st, key.as_str());
        }
    }
    let mut out = BTreeSet::new();
    for (g, v) in var {
        if let (Some(&vs), Some(&ps)) = (v.get("vs"), v.get("ps")) {
            if g.contains("#BAHS#prog") {
                out.insert(PairKind::Prog(vs.to_owned(), ps.to_owned()));
            } else {
                out.insert(PairKind::Normal(vs.to_owned(), ps.to_owned()));
            }
        }
        if let (Some(&ms), Some(&ps)) = (v.get("ms"), v.get("ps")) {
            out.insert(PairKind::Mesh(ms.to_owned(), ps.to_owned()));
        }
        if let (Some(&ts), Some(&ms)) = (v.get("ts"), v.get("ms")) {
            out.insert(PairKind::Task(ts.to_owned(), ms.to_owned()));
        }
    }
    out
}

/// Pair every single-stage vertex shader with the greedy pixel input cover.
pub fn separable_pairs(
    keys: &HashMap<String, ShaderEntry>,
) -> (BTreeSet<(String, String)>, Vec<String>) {
    let single: Vec<&str> = keys
        .iter()
        .filter(|(_, v)| {
            v.stage == "vs"
                && SINGLE_STAGE.iter().any(|s| v.where_label.contains(s))
                && !v.where_label.contains("#var")
        })
        .map(|(k, _)| k.as_str())
        .collect();
    if single.is_empty() {
        return (BTreeSet::new(), Vec::new());
    }
    let ps_map: BTreeMap<String, &[u8]> = keys
        .iter()
        .filter(|(_, v)| v.stage == "ps")
        .map(|(k, v)| (k.clone(), v.code.as_slice()))
        .collect();
    let cover = pixel_input_cover(&ps_map);
    let mut pairs = BTreeSet::new();
    for v in single {
        for p in &cover {
            pairs.insert((v.to_owned(), p.clone()));
        }
    }
    (pairs, cover)
}

/// Compute NVN2 task / mesh shader layout facts (port of `shader_split.py::mesh_facts`).
/// Warnings are returned alongside the JSON value instead of printing directly to stdout.
pub fn mesh_facts(
    key: &str,
    st: &str,
    ctl: &[u8],
    code: &[u8],
    keys: &HashMap<String, ShaderEntry>,
    mesh_pairs: &BTreeSet<PairKind>,
) -> (Value, Vec<String>) {
    let mut warnings = Vec::new();
    let threads = le_u16(ctl, 0x58).unwrap_or(0) as i64;
    let payload = le_u16(ctl, 0x5a).unwrap_or(0) as i64;
    let maxv = le_u16(ctl, 0x60).unwrap_or(0) as i64;
    let maxp = le_u16(ctl, 0x62).unwrap_or(0) as i64;

    let mut pairs: Vec<String> = mesh_pairs
        .iter()
        .filter_map(|p| match p {
            PairKind::Mesh(a, b) | PairKind::Task(a, b) if a == key => Some(b.clone()),
            _ => None,
        })
        .collect();
    pairs.sort();
    pairs.dedup();

    let warn_obj = |why: String, warnings: &mut Vec<String>, pairs: Vec<String>| -> Value {
        warnings.push(format!("{st} program {key}: {why}"));
        json!({
            "local": [threads.max(1), 1, 1],
            "shared": 0,
            "pair": pairs,
        })
    };

    if threads == 0 {
        let v = warn_obj(
            "control +0x58 thread count is 0".to_owned(),
            &mut warnings,
            pairs,
        );
        return (v, warnings);
    }
    if st == "ts" {
        return (
            json!({
                "local": [threads, 1, 1],
                "shared": 0,
                "mesh": [0, 0, payload],
                "pair": pairs,
            }),
            warnings,
        );
    }

    let bad_sph = code.len() < 0x50
        || code[0x30..0x35].iter().any(|&b| b != 0)
        || (code[0x35] & 0x07) != 0
        || code[0x46..0x50].iter().any(|&b| b != 0);
    if bad_sph {
        let v = warn_obj(
            "its SPH output map has outputs besides the point size, position and the generic vectors, whose planes are not known".to_owned(),
            &mut warnings,
            pairs,
        );
        return (v, warnings);
    }

    let topology = ctl.get(0x5f).copied().unwrap_or(0);
    if topology != 1 && topology != 3 {
        let v = warn_obj(
            format!(
                "control +0x5f output topology {topology} (vertices per primitive) is neither points (1) nor triangles (3)"
            ),
            &mut warnings,
            pairs,
        );
        return (v, warnings);
    }

    let mut planes: Vec<i64> = Vec::new();
    if ((code[0x35] >> 3) & 1) != 0 {
        planes.push(132);
    }
    for c in 0..4i64 {
        if ((code[0x35] >> (4 + c)) & 1) != 0 {
            planes.push(c);
        }
    }
    for i in 0..128usize {
        if ((code[0x36 + i / 8] >> (i % 8)) & 1) != 0 {
            planes.push(4 + i as i64);
        }
    }

    let mut layout = vec![maxv, maxp, payload];
    layout.extend_from_slice(&planes);

    let mut flats: BTreeSet<Vec<i64>> = BTreeSet::new();
    let mut reads: BTreeSet<i64> = BTreeSet::new();
    for ps in &pairs {
        if let Some(entry) = keys.get(ps) {
            let pcode = entry.code.as_slice();
            if pcode.len() < 0x38 {
                continue;
            }
            let mut flat_vec = Vec::new();
            for i in 0..128usize {
                let im = (pcode[0x18 + i / 4] >> ((i % 4) * 2)) & 3;
                if im == 1 && !planes.contains(&(4 + i as i64)) {
                    flat_vec.push(4 + i as i64);
                }
                if im != 0 {
                    reads.insert((i / 4) as i64);
                }
            }
            flats.insert(flat_vec);
        }
    }
    if flats.len() > 1 {
        warnings.push(format!(
            "mesh program {key}: its pixel shaders {pairs:?} differ in flat inputs, one per-primitive layout cannot serve them"
        ));
    }

    let second = le_u32(ctl, 0x64).unwrap_or(0) as usize;
    if second != 0 && code.len() < second.saturating_add(0x50) {
        let v = warn_obj(
            format!(
                "control +0x64 {second:#x} is past its code area ({:#x} bytes)",
                code.len()
            ),
            &mut warnings,
            pairs,
        );
        return (v, warnings);
    }
    let zero_hdr = [0u8; 0x50];
    let h = if second != 0 {
        &code[second..second + 0x50]
    } else {
        &zero_hdr[..]
    };
    if h[0x30..0x35].iter().any(|&b| b != 0)
        || (h[0x35] & 0x0e) != 0
        || h[0x46..0x50].iter().any(|&b| b != 0)
    {
        let v = warn_obj(
            "its per-primitive header has outputs besides primitive id, position and the generic vectors".to_owned(),
            &mut warnings,
            pairs,
        );
        return (v, warnings);
    }

    let mut prim: Vec<i64> = Vec::new();
    for c in 0..4i64 {
        if ((h[0x35] >> (4 + c)) & 1) != 0 {
            prim.push(c);
        }
    }
    for i in 0..128usize {
        if ((h[0x36 + i / 8] >> (i % 8)) & 1) != 0 {
            prim.push(4 + i as i64);
        }
    }
    if let Some(first_flat) = flats.iter().next() {
        if first_flat != &prim {
            warnings.push(format!(
                "mesh program {key}: per-primitive values {prim:?} (second header) are not the flat inputs {first_flat:?} of its pixel shaders {pairs:?}"
            ));
        }
    }
    let mut prim_vals = Vec::new();
    if (h[0x35] & 1) != 0 {
        prim_vals.push(-3);
    }
    prim_vals.extend_from_slice(&prim);
    if !prim_vals.is_empty() {
        layout.push(-1);
        layout.extend_from_slice(&prim_vals);
    }

    let have: BTreeSet<i64> = planes
        .iter()
        .chain(prim.iter())
        .filter(|&&c| (4..132).contains(&c))
        .map(|&c| (c - 4) / 4)
        .collect();
    let pad: Vec<i64> = reads.difference(&have).copied().collect();
    if !pad.is_empty() {
        layout.push(-2);
        layout.extend_from_slice(&pad);
    }

    let mut map = serde_json::Map::new();
    map.insert("local".to_owned(), json!([threads, 1, 1]));
    map.insert("shared".to_owned(), json!(0));
    map.insert("mesh".to_owned(), json!(layout));
    if topology != 3 {
        map.insert("mesh_topology".to_owned(), json!(topology));
    }
    map.insert("pair".to_owned(), json!(pairs));
    (Value::Object(map), warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_ctl(len: usize, code_len: usize) -> Vec<u8> {
        let mut ctl = vec![0u8; len];
        ctl[..4].copy_from_slice(&CTL_MAGIC);
        ctl[0x20..0x24].copy_from_slice(&(len as u32).to_le_bytes());
        ctl[0x704..0x708].copy_from_slice(&(code_len as u32).to_le_bytes());
        ctl
    }

    fn make_gfx_code(stage_bits: u32, len: usize) -> Vec<u8> {
        let mut code = vec![0u8; len];
        code[..4].copy_from_slice(&GFX_MAGIC);
        let sph0 = (stage_bits << 10) | 0x61;
        code[0x30..0x34].copy_from_slice(&sph0.to_le_bytes());
        code
    }

    #[test]
    fn skey_and_ctl_len_maxwell_and_nvn2() {
        let ctl = make_ctl(0x880, 0x100);
        let code = make_gfx_code(1, 0x100);
        assert!(!nvn2_ctl(&ctl));
        assert_eq!(ctl_len(&ctl), 0x880);
        assert_eq!(sph_stage(&code), Some("vs"));
        assert_eq!(check("vs", &ctl, &code), None);
        let k1 = skey(&ctl, &code, KeySkip::default());
        assert_eq!(k1.len(), 16);

        let mut ctl_skip = ctl.clone();
        ctl_skip[0x778] ^= 0xff;
        let skip = KeySkip::parse("0x770+0x78").unwrap();
        assert_eq!(skey(&ctl, &code, skip), skey(&ctl_skip, &code, skip));
        assert_eq!(
            shader_sig(&ctl, &code, skip),
            shader_sig(&ctl_skip, &code, skip)
        );
        assert!(same_shader(&ctl, &code, &ctl_skip, &code, skip));

        // NVN2 masks +0x30..+0x34
        let mut n2 = vec![0u8; 0xd8];
        n2[..4].copy_from_slice(&CTL_MAGIC);
        n2[4] = 0xc9;
        n2[0x30..0x34].copy_from_slice(&0xd8u32.to_le_bytes());
        n2[0x44..0x48].copy_from_slice(&0x80u32.to_le_bytes());
        n2[0x56] = 5;
        let mut n2b = n2.clone();
        n2b[0x30..0x34].copy_from_slice(&0u32.to_le_bytes());
        let c2 = vec![0u8; 0x80];
        assert!(nvn2_ctl(&n2));
        assert_eq!(ctl_len(&n2), NVN2_KEY_CTL);
        assert_eq!(nvn2_stage(&n2, &c2), Some("cs"));
        assert_eq!(
            skey(&n2, &c2, KeySkip::default()),
            skey(&n2b, &c2, KeySkip::default())
        );
    }

    #[test]
    fn package_record_and_problem_detection() {
        let ctl = make_ctl(0x880, 0x100);
        let code = make_gfx_code(5, 0x100);
        assert_eq!(record_problem(&ctl, &code), None);
        let rec = package_record(&ctl, &code);
        assert_eq!(&rec[..8], REC_SEP);
        assert_eq!(le_u32(&rec, 0x28), Some(0x880));
        assert_eq!(le_u32(&rec, 0x2c), Some(0x100));
        assert_eq!(rec.len(), 0x38 + 0x100 + 0x880);

        let mut bad_code = code.clone();
        bad_code[0x40..0x44].copy_from_slice(&CTL_MAGIC);
        assert!(record_problem(&ctl, &bad_code).is_some());
    }

    #[test]
    fn pixel_input_cover_is_deterministic() {
        let mut ps_a = make_gfx_code(5, 0x100);
        ps_a[0x30 + 24] = 1; // attr 0
        ps_a[0x30 + 25] = 1; // attr 1
        let mut ps_b = make_gfx_code(5, 0x100);
        ps_b[0x30 + 25] = 1; // attr 1
        ps_b[0x30 + 26] = 1; // attr 2
        let mut m = BTreeMap::new();
        m.insert("aaaa".to_owned(), ps_a.as_slice());
        m.insert("bbbb".to_owned(), ps_b.as_slice());
        assert_eq!(pixel_input_cover(&m), vec!["aaaa", "bbbb"]);
    }

    #[test]
    fn shaders_new_raw_keeps_duplicate_var_labels() {
        let ctl = make_ctl(0x880, 0x100);
        let code = make_gfx_code(1, 0x100);
        let mut sh = Shaders::new_raw(KeySkip::default(), None);
        sh.push(
            "main#BNSH@0x0#var0".to_owned(),
            "vs",
            ctl.clone(),
            code.clone(),
        )
        .unwrap();
        sh.push("main#BNSH@0x0#var2".to_owned(), "vs", ctl, code)
            .unwrap();
        let items = sh.raw_items.unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].where_label, "main#BNSH@0x0#var0");
        assert_eq!(items[1].where_label, "main#BNSH@0x0#var2");
        assert!(sh.uniq.is_empty());
    }
}
