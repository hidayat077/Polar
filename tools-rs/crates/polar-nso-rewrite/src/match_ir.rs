//! Conservative unwind-function fingerprinting and anchor matching for opt-in patches
//! across game updates (port of `dm/tools/nso_match.py`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::capstone::Arm64Disasm;
use crate::code::fde_ranges;

/// Word some compilers emit after a noreturn call; decoded as `brk #0` while fingerprinted verbatim.
pub const TRAP_WORD: u32 = 0xE7FF_DEFE;
/// `brk #0`
pub const BRK: u32 = 0xD420_0000;

/// Match failure (corresponds to Python `nso_match.MatchError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchError(pub String);

impl std::fmt::Display for MatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MatchError {}

pub type MatchResult<T> = std::result::Result<T, MatchError>;

/// Validation error (corresponds to Python `ValueError` in `validate*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError(pub String);

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ValidationError {}

#[inline]
pub fn signed(n: u32, bits: u32) -> i64 {
    let val = i64::from(n);
    let sign = 1i64 << (bits - 1);
    if (val & sign) != 0 {
        val - (1i64 << bits)
    } else {
        val
    }
}

#[inline]
fn rd32(img: &[u8], off: usize) -> Option<u32> {
    let b: [u8; 4] = img.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(b))
}

#[inline]
fn rd64(img: &[u8], off: usize) -> Option<u64> {
    let b: [u8; 8] = img.get(off..off + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(b))
}

/// Decode `adrp xR, page; add xR, xR, #imm` at module offset `at`, or return `None`.
pub fn adrp_add_target(img: &[u8], at: usize) -> Option<u64> {
    let w0 = rd32(img, at)?;
    let w1 = rd32(img, at + 4)?;
    if (w0 & 0x9F00_0000) != 0x9000_0000 || (w1 & 0xFF80_0000) != 0x9100_0000 {
        return None;
    }
    let rd = w0 & 0x1F;
    if (w1 & 0x1F) != rd || ((w1 >> 5) & 0x1F) != rd {
        return None;
    }
    let imm = (((w0 >> 5) & 0x7FFFF) << 2) | ((w0 >> 29) & 3);
    let page = (at as i64 & !0xFFF) + (signed(imm, 21) << 12);
    let mut off = i64::from((w1 >> 10) & 0xFFF);
    if ((w1 >> 22) & 1) != 0 {
        off <<= 12;
    }
    Some((page + off) as u64)
}

/// `(immediate_bit_mask, signed_byte_displacement)` for direct branches.
pub fn relative_branch(w: u32) -> Option<(u32, i64)> {
    if (w & 0x7C00_0000) == 0x1400_0000 {
        return Some((0x03FF_FFFF, signed(w & 0x03FF_FFFF, 26) * 4));
    }
    if (w & 0xFF00_0010) == 0x5400_0000 || (w & 0x7E00_0000) == 0x3400_0000 {
        return Some((0x00FF_FFE0, signed((w >> 5) & 0x7FFFF, 19) * 4));
    }
    if (w & 0x7E00_0000) == 0x3600_0000 {
        return Some((0x0007_FFE0, signed((w >> 5) & 0x3FFF, 14) * 4));
    }
    None
}

/// True if `w` is PC-relative (branch, `adr`/`adrp`, or literal load).
pub fn is_pc_relative(w: u32) -> bool {
    relative_branch(w).is_some()
        || (w & 0x1F00_0000) == 0x1000_0000
        || (w & 0x3B00_0000) == 0x1800_0000
}

fn decode_hex(s: &str) -> std::result::Result<Vec<u8>, ValidationError> {
    if (s.len() & 1) != 0 {
        return Err(ValidationError("invalid hex bytes".to_owned()));
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let hi = (b[i] as char)
            .to_digit(16)
            .ok_or_else(|| ValidationError("invalid hex bytes".to_owned()))?;
        let lo = (b[i + 1] as char)
            .to_digit(16)
            .ok_or_else(|| ValidationError("invalid hex bytes".to_owned()))?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Ok(out)
}

/// One function-relative cut `(delta, old_hex, new_hex, reason)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelativeCut {
    pub delta: usize,
    pub old: String,
    pub new: String,
    pub reason: String,
}

/// One resolved module-offset cut `(offset, old_hex, new_hex, reason)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCut {
    pub offset: usize,
    pub old: String,
    pub new: String,
    pub reason: String,
}

/// Simple byte-replacement cut descriptor used by `sdk_patches` and `engine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cut {
    pub offset: usize,
    pub old_hex: String,
    pub new_hex: String,
    pub reason: String,
}

/// Unique caller specification for `called_by` rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalledBy {
    pub size: usize,
    pub fingerprints: Vec<String>,
    pub call: usize,
}

/// Callback checking a matched function before cuts are applied.
pub type CheckCutFn = Arc<dyn Fn(&mut MatchImage<'_>, usize) -> MatchResult<()> + Send + Sync>;

/// Callback finding relative cuts inside a function that calls named imports.
pub type FindCutFn = Arc<
    dyn Fn(&mut MatchImage<'_>, usize, &[usize]) -> MatchResult<Vec<RelativeCut>> + Send + Sync,
>;

/// Callback locating `(function_start, relative_cuts)` pairs across an image.
pub type LocateCutFn =
    Arc<dyn Fn(&mut MatchImage<'_>) -> MatchResult<Vec<(usize, Vec<RelativeCut>)>> + Send + Sync>;

/// One function specification inside a single- or multi-function cut rule.
#[derive(Clone)]
pub struct FunctionSpec {
    pub size: usize,
    pub fingerprints: Vec<String>,
    pub cuts: Vec<RelativeCut>,
    pub called_by: Option<CalledBy>,
    pub check: Option<CheckCutFn>,
}

/// Anchor kind of a `CutRule`.
#[derive(Clone)]
pub enum CutRuleKind {
    Single(FunctionSpec),
    Multi(Vec<FunctionSpec>),
    Calls {
        symbols: Vec<String>,
        find: FindCutFn,
    },
    Locate {
        locate: LocateCutFn,
    },
}

/// A function-match cut rule (mirroring `nso_match.py`).
#[derive(Clone)]
pub struct CutRule {
    pub name: String,
    pub alias_only: bool,
    pub fps_60: bool,
    pub kind: CutRuleKind,
}

/// Outcome recorded by `resolve()` for `<name>.match.tsv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CutOutcome {
    pub name: String,
    pub offsets: Option<Vec<usize>>,
    pub why: String,
}

/// Serializable recipe format identical to `nso_match.py`'s JSON output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonSingleRule {
    pub name: String,
    pub size: usize,
    pub fingerprints: Vec<String>,
    pub cuts: Vec<(usize, String, String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonFnPart {
    pub size: usize,
    pub fingerprints: Vec<String>,
    pub cuts: Vec<(usize, String, String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonMultiRule {
    pub name: String,
    pub functions: Vec<JsonFnPart>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum JsonRecipe {
    Single(JsonSingleRule),
    Multi(JsonMultiRule),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CalleeRef {
    Import(String),
    Svc(u32),
    Function(usize, String),
}

impl CalleeRef {
    fn to_json_value(&self) -> serde_json::Value {
        match self {
            Self::Import(name) => serde_json::json!(["import", name]),
            Self::Svc(n) => serde_json::json!(["svc", n]),
            Self::Function(sz, hash) => serde_json::json!(["function", sz, hash]),
        }
    }
}

/// Unwind-aware module image for conservative function fingerprinting and matching.
pub struct MatchImage<'a> {
    pub image: &'a [u8],
    pub text_end: usize,
    pub md: Arm64Disasm,
    pub functions: BTreeMap<usize, usize>,
    bodies: HashMap<usize, (String, Vec<(usize, usize)>)>,
    fingerprints: HashMap<usize, String>,
    imports: Option<HashMap<usize, String>>,
    plt_by_name: Option<HashMap<String, BTreeSet<usize>>>,
    plt_addr_to_name: Option<HashMap<usize, String>>,
    bl_index: Option<HashMap<String, BTreeMap<usize, Vec<usize>>>>,
}

impl<'a> MatchImage<'a> {
    pub fn new(image: &'a [u8], text_end: usize) -> MatchResult<Self> {
        let md = Arm64Disasm::new(true).map_err(|e| MatchError(e.to_string()))?;
        let ranges = fde_ranges(image)
            .map_err(|e| MatchError(format!("cannot read function boundaries: {e}")))?;
        let limit = text_end.min(image.len());
        let mut functions = BTreeMap::new();
        for (start, end) in ranges {
            if start >= end || end > limit || (start & 3) != 0 || (end & 3) != 0 {
                continue;
            }
            if let Some(&prev) = functions.get(&start) {
                if prev != end {
                    return Err(MatchError(format!(
                        "conflicting function boundaries at {start:#x}"
                    )));
                }
            }
            functions.insert(start, end);
        }
        Ok(Self {
            image,
            text_end,
            md,
            functions,
            bodies: HashMap::new(),
            fingerprints: HashMap::new(),
            imports: None,
            plt_by_name: None,
            plt_addr_to_name: None,
            bl_index: None,
        })
    }

    /// Look up the unwind function `(start, end)` containing `addr`.
    pub fn fn_of(&self, addr: usize) -> Option<(usize, usize)> {
        let (&start, &end) = self.functions.range(..=addr).next_back()?;
        if start <= addr && addr < end {
            Some((start, end))
        } else {
            None
        }
    }

    /// Find all 4-byte aligned occurrences of `pat_words` in `image[..text_end]`.
    pub fn scan_words(&self, pat_words: &[u32]) -> Vec<usize> {
        if pat_words.is_empty() {
            return Vec::new();
        }
        let pat: Vec<u8> = pat_words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let limit = self.text_end.min(self.image.len());
        let hay = &self.image[..limit];
        let mut hits = Vec::new();
        let finder = memchr::memmem::Finder::new(&pat);
        let mut pos = 0usize;
        while let Some(rel) = finder.find(&hay[pos..]) {
            let at = pos + rel;
            if (at & 3) == 0 {
                hits.push(at);
            }
            pos = at + 1;
        }
        hits
    }

    fn body(&mut self, start: usize) -> MatchResult<(String, Vec<(usize, usize)>)> {
        if let Some(cached) = self.bodies.get(&start) {
            return Ok(cached.clone());
        }
        let end = *self
            .functions
            .get(&start)
            .ok_or_else(|| MatchError(format!("unknown function at {start:#x}")))?;
        let code = &self.image[start..end];
        let nwords = code.len() / 4;
        let mut words = Vec::with_capacity(nwords);
        let mut decode_buf = Vec::with_capacity(code.len());
        for &c in code.as_chunks::<4>().0 {
            let w = u32::from_le_bytes(c);
            words.push(w);
            let dw = if w == TRAP_WORD { BRK } else { w };
            decode_buf.extend_from_slice(&dw.to_le_bytes());
        }
        let ins = self.md.disasm_strict(&decode_buf, start as u64);
        if ins.len() != nwords {
            return Err(MatchError(format!("undecodable function at {start:#x}")));
        }

        let mut normalized = words.clone();
        let mut branches = Vec::new();
        for (i, (&w, op)) in words.iter().zip(ins.iter()).enumerate() {
            if let Some((mask, delta)) = relative_branch(w) {
                let target = (op.address as i64 + delta) as isize;
                if target < start as isize || target >= end as isize {
                    normalized[i] &= !mask;
                    branches.push((i * 4, target as usize));
                }
            } else if (w & 0x1F00_0000) == 0x1000_0000 {
                let delta = signed(((w >> 29) & 3) | (((w >> 5) & 0x7FFFF) << 2), 21);
                let target = op.address as i64 + delta;
                if (w & 0x8000_0000) != 0 || target < start as i64 || target >= end as i64 {
                    normalized[i] &= 0x9F00_001F;
                }
            } else if (w & 0x3B00_0000) == 0x1800_0000 {
                let target = op.address as i64 + signed((w >> 5) & 0x7FFFF, 19) * 4;
                if target < start as i64 || target >= end as i64 {
                    normalized[i] &= 0xFF00_001F;
                }
            }
            if (w & 0x9F00_0000) != 0x9000_0000 {
                continue;
            }
            let rd = w & 31;
            let x_name = format!("x{rd}");
            let w_name = format!("w{rd}");
            let alias_name = match rd {
                29 => "fp",
                30 => "lr",
                _ => "",
            };
            let lim = (i + 9).min(words.len());
            for j in (i + 1)..lim {
                let u = words[j];
                if ((u & 0xFFC0_0000) == 0x9100_0000 || (u & 0x3B00_0000) == 0x3900_0000)
                    && ((u >> 5) & 31) == rd
                {
                    normalized[j] &= !0x003F_FC00;
                    break;
                }
                if relative_branch(u).is_some()
                    || matches!(ins[j].mnemonic.as_str(), "br" | "blr" | "ret")
                {
                    break;
                }
                let writes_rd = ins[j].regs_write.iter().any(|&r| {
                    let rn = self.md.reg_name(r);
                    rn == x_name || rn == w_name || (!alias_name.is_empty() && rn == alias_name)
                });
                if writes_rd {
                    break;
                }
            }
        }
        let mut hasher = Sha256::new();
        for w in &normalized {
            hasher.update(w.to_le_bytes());
        }
        let digest = hex_lower(&hasher.finalize());
        let entry = (digest, branches);
        self.bodies.insert(start, entry.clone());
        Ok(entry)
    }

    fn import_slots(&mut self) -> &HashMap<usize, String> {
        if self.imports.is_none() {
            let mut map = HashMap::new();
            let img = self.image;
            let parsed: Option<()> = (|| {
                let mod0 = rd32(img, 4)? as usize;
                let dyn_rel = rd32(img, mod0 + 4)? as i32;
                let dyn_off = (mod0 as i64 + i64::from(dyn_rel)) as usize;
                let mut tags: HashMap<i64, u64> = HashMap::new();
                let lim = img.len().saturating_sub(15).min(dyn_off + 4096 * 16);
                let mut pos = dyn_off;
                while pos < lim {
                    let tag = rd64(img, pos)? as i64;
                    let val = rd64(img, pos + 8)?;
                    if tag == 0 {
                        break;
                    }
                    tags.insert(tag, val);
                    pos += 16;
                }
                if tags.get(&20).copied() != Some(7) {
                    return Some(());
                }
                let jmprel = *tags.get(&23)? as usize;
                let pltrelsz = *tags.get(&2)? as usize;
                let symtab = *tags.get(&6)? as usize;
                let strtab = *tags.get(&5)? as usize;
                let mut p = jmprel;
                while p + 24 <= jmprel + pltrelsz {
                    let slot = rd64(img, p)? as usize;
                    let info = rd64(img, p + 8)?;
                    p += 24;
                    if (info & 0xFFFF_FFFF) != 1026 {
                        continue;
                    }
                    let st_name = rd32(img, symtab + ((info >> 32) as usize) * 24)? as usize;
                    let name_off = strtab + st_name;
                    let nul = img.get(name_off..)?.iter().position(|&b| b == 0)?;
                    let s = std::str::from_utf8(&img[name_off..name_off + nul]).ok()?;
                    map.insert(slot, s.to_owned());
                }
                Some(())
            })();
            if parsed.is_none() {
                map.clear();
            }
            self.imports = Some(map);
        }
        // SAFETY: `self.imports` was just populated if `None`.
        self.imports.as_ref().unwrap_or_else(|| unreachable!())
    }

    pub(crate) fn plt_import(&mut self, target: usize) -> Option<String> {
        let limit = self.text_end.min(self.image.len());
        if target + 16 > limit {
            return None;
        }
        let a = rd32(self.image, target)?;
        let b = rd32(self.image, target + 4)?;
        let c = rd32(self.image, target + 8)?;
        let d = rd32(self.image, target + 12)?;
        if (a & 0x9F00_001F) == 0x9000_0010
            && (b & 0xFFC0_03FF) == 0xF940_0211
            && (c & 0xFFC0_03FF) == 0x9100_0210
            && d == 0xD61F_0220
        {
            let imm = ((a >> 29) & 3) | (((a >> 5) & 0x7FFFF) << 2);
            let page = (target as i64 & !0xFFF) + (signed(imm, 21) << 12);
            let lo = i64::from((b >> 10) & 0xFFF) * 8;
            if i64::from((c >> 10) & 0xFFF) == lo {
                let slot = (page + lo) as usize;
                return self.import_slots().get(&slot).cloned();
            }
        }
        None
    }

    fn ensure_plt_targets(&mut self) {
        if self.plt_by_name.is_some() {
            return;
        }
        let mut by_name: HashMap<String, BTreeSet<usize>> = HashMap::new();
        let mut addr_to_name: HashMap<usize, String> = HashMap::new();
        let limit = self.text_end.min(self.image.len());
        let has_slots = !self.import_slots().is_empty();
        if has_slots && limit >= 16 {
            let needle = [0x20u8, 0x02, 0x1F, 0xD6];
            let finder = memchr::memmem::Finder::new(&needle);
            let mut pos = 12usize;
            while pos + 4 <= limit {
                let Some(rel) = finder.find(&self.image[pos..limit]) else {
                    break;
                };
                let at = pos + rel;
                if (at & 3) == 0 {
                    let stub = at - 12;
                    if let Some(name) = self.plt_import(stub) {
                        addr_to_name.insert(stub, name.clone());
                        by_name.entry(name).or_default().insert(stub);
                    }
                }
                pos = at + 1;
            }
        }
        self.plt_by_name = Some(by_name);
        self.plt_addr_to_name = Some(addr_to_name);
    }

    fn ensure_bl_callers(&mut self) {
        if self.bl_index.is_some() {
            return;
        }
        self.ensure_plt_targets();
        let mut index: HashMap<String, BTreeMap<usize, Vec<usize>>> = HashMap::new();
        let addr_to_name = self.plt_addr_to_name.as_ref();
        if let Some(a2n) = addr_to_name {
            if !a2n.is_empty() && !self.functions.is_empty() {
                let limit = (self.text_end.min(self.image.len())) & !3;
                let starts: Vec<usize> = self.functions.keys().copied().collect();
                let ends: Vec<usize> = self.functions.values().copied().collect();
                let has_overlap =
                    (0..starts.len().saturating_sub(1)).any(|k| ends[k] > starts[k + 1]);
                let mut fi = 0usize;
                let mut pc = 0usize;
                while pc + 4 <= limit {
                    let top = self.image[pc + 3];
                    if (0x94..=0x97).contains(&top) {
                        let w = u32::from_le_bytes([
                            self.image[pc],
                            self.image[pc + 1],
                            self.image[pc + 2],
                            top,
                        ]);
                        let target = (pc as i64 + signed(w & 0x03FF_FFFF, 26) * 4) as usize;
                        if let Some(name) = a2n.get(&target) {
                            if !has_overlap {
                                while fi < starts.len() && ends[fi] <= pc {
                                    fi += 1;
                                }
                                if fi < starts.len() && starts[fi] <= pc {
                                    index
                                        .entry(name.clone())
                                        .or_default()
                                        .entry(starts[fi])
                                        .or_default()
                                        .push(pc - starts[fi]);
                                }
                            } else {
                                let mut k = starts.partition_point(|&s| s <= pc);
                                while k > 0 {
                                    k -= 1;
                                    if pc < ends[k] {
                                        index
                                            .entry(name.clone())
                                            .or_default()
                                            .entry(starts[k])
                                            .or_default()
                                            .push(pc - starts[k]);
                                    }
                                }
                            }
                        }
                    }
                    pc += 4;
                }
            }
        }
        self.bl_index = Some(index);
    }

    /// Return `{function_start -> [offsets inside it of bl to name]}`.
    pub fn callers(&mut self, name: &str) -> BTreeMap<usize, Vec<usize>> {
        self.ensure_plt_targets();
        if self
            .plt_by_name
            .as_ref()
            .is_none_or(|m| !m.contains_key(name))
        {
            return BTreeMap::new();
        }
        self.ensure_bl_callers();
        self.bl_index
            .as_ref()
            .and_then(|idx| idx.get(name))
            .cloned()
            .unwrap_or_default()
    }

    fn callee(&mut self, target: usize) -> MatchResult<CalleeRef> {
        let limit = self.text_end.min(self.image.len());
        if target + 16 <= limit {
            if let Some(name) = self.plt_import(target) {
                return Ok(CalleeRef::Import(name));
            }
            if let (Some(a), Some(b)) = (rd32(self.image, target), rd32(self.image, target + 4)) {
                if (a & 0xFFE0_001F) == 0xD400_0001
                    && b == 0xD65F_03C0
                    && !self.functions.contains_key(&target)
                {
                    return Ok(CalleeRef::Svc((a >> 5) & 0xFFFF));
                }
            }
        }
        let Some(&end) = self.functions.get(&target) else {
            return Err(MatchError(format!(
                "callee has no verified boundary or import at {target:#x}"
            )));
        };
        let (body_hash, _) = self.body(target)?;
        Ok(CalleeRef::Function(end - target, body_hash))
    }

    /// Compute the conservative SHA-256 fingerprint of the unwind function starting at `start`.
    pub fn fingerprint(&mut self, start: usize) -> MatchResult<String> {
        if let Some(fp) = self.fingerprints.get(&start) {
            return Ok(fp.clone());
        }
        let (body, branches) = self.body(start)?;
        let mut refs = Vec::with_capacity(branches.len());
        for (off, target) in branches {
            let cref = self.callee(target)?;
            refs.push(serde_json::json!([off, cref.to_json_value()]));
        }
        let payload = serde_json::json!([body, refs]);
        let serialized = serde_json::to_string(&payload)
            .map_err(|e| MatchError(format!("fingerprint json error: {e}")))?;
        let digest = hex_lower(&Sha256::digest(serialized.as_bytes()));
        self.fingerprints.insert(start, digest.clone());
        Ok(digest)
    }

    /// Locate the unique function of `size` matching one of `fingerprints`.
    pub fn locate(&mut self, size: usize, fingerprints: &[String]) -> MatchResult<usize> {
        let candidates: Vec<usize> = self
            .functions
            .iter()
            .filter_map(|(&s, &e)| if e - s == size { Some(s) } else { None })
            .collect();
        let mut matches = Vec::new();
        for start in candidates {
            let Ok(digest) = self.fingerprint(start) else {
                continue;
            };
            if fingerprints.iter().any(|fp| fp == &digest) {
                matches.push(start);
            }
        }
        if matches.len() != 1 {
            return Err(MatchError(format!(
                "{} matching functions (need exactly one)",
                matches.len()
            )));
        }
        Ok(matches[0])
    }

    /// Locate a `FunctionSpec`'s function directly or through its `called_by` direct call.
    pub fn locate_spec(&mut self, spec: &FunctionSpec) -> MatchResult<usize> {
        let Some(caller) = &spec.called_by else {
            return self.locate(spec.size, &spec.fingerprints);
        };
        let site = self.locate(caller.size, &caller.fingerprints)? + caller.call;
        let word = rd32(self.image, site)
            .ok_or_else(|| MatchError(format!("expected a direct call at {site:#x}")))?;
        if (word & 0xFC00_0000) != 0x9400_0000 {
            return Err(MatchError(format!("expected a direct call at {site:#x}")));
        }
        let start = (site as i64 + 4 * signed(word & 0x03FF_FFFF, 26)) as usize;
        if self.functions.get(&start).copied() != Some(start + spec.size) {
            return Err(MatchError(format!("callee at {start:#x} does not match")));
        }
        let fp = self.fingerprint(start)?;
        if !spec.fingerprints.iter().any(|f| f == &fp) {
            return Err(MatchError(format!("callee at {start:#x} does not match")));
        }
        Ok(start)
    }

    /// Return the internal direct-branch target module offsets inside the function starting at `start`.
    pub fn function_branch_targets(&self, start: usize) -> BTreeSet<usize> {
        let mut out = BTreeSet::new();
        let Some(&end) = self.functions.get(&start) else {
            return out;
        };
        let mut off = start;
        while off + 4 <= end {
            if let Some(w) = rd32(self.image, off) {
                if let Some((_, delta)) = relative_branch(w) {
                    let tgt = off as i64 + delta;
                    if tgt >= start as i64 && tgt < end as i64 {
                        out.insert(tgt as usize);
                    }
                }
            }
            off += 4;
        }
        out
    }

    /// Return the registers from `regs` (`x16`, `v16`, ...) read or written by the function at `start`.
    pub fn function_uses(
        &mut self,
        start: usize,
        regs: &BTreeSet<String>,
    ) -> MatchResult<BTreeSet<String>> {
        let end = *self
            .functions
            .get(&start)
            .ok_or_else(|| MatchError(format!("unknown function at {start:#x}")))?;
        let code = &self.image[start..end];
        let mut decode_buf = Vec::with_capacity(code.len());
        for &c in code.as_chunks::<4>().0 {
            let w = u32::from_le_bytes(c);
            let dw = if w == TRAP_WORD { BRK } else { w };
            decode_buf.extend_from_slice(&dw.to_le_bytes());
        }
        let ins = self.md.disasm_strict(&decode_buf, start as u64);
        if ins.len() * 4 != code.len() {
            return Err(MatchError(format!("undecodable function at {start:#x}")));
        }
        let mut got = BTreeSet::new();
        for op in &ins {
            for &r in op.regs_read.iter().chain(op.regs_write.iter()) {
                let nm = self.md.reg_name(r);
                let norm = normalize_reg_base(nm);
                if regs.contains(norm.as_str()) {
                    got.insert(norm);
                }
            }
        }
        Ok(got)
    }

    fn apply_cuts(
        &self,
        start: usize,
        raw_cuts: &[RelativeCut],
        fps_60: bool,
        check_interior: bool,
    ) -> MatchResult<Vec<ResolvedCut>> {
        let need_targets = (fps_60 || check_interior) && raw_cuts.iter().any(|c| c.old.len() > 8);
        let targets = if need_targets {
            self.function_branch_targets(start)
        } else {
            BTreeSet::new()
        };
        let mut cuts = Vec::with_capacity(raw_cuts.len());
        for rc in raw_cuts {
            let off = start + rc.delta;
            let ob = decode_hex(&rc.old).map_err(|e| MatchError(e.0))?;
            if need_targets {
                let mut interior = off + 4;
                while interior < off + ob.len() {
                    if targets.contains(&interior) {
                        return Err(MatchError(format!(
                            "branch targets interior of {}cut at {off:#x}",
                            if fps_60 { "fps_60 " } else { "" }
                        )));
                    }
                    interior += 4;
                }
            }
            if self.image.get(off..off + ob.len()) != Some(ob.as_slice()) {
                return Err(MatchError(format!("original bytes differ at {off:#x}")));
            }
            cuts.push(ResolvedCut {
                offset: off,
                old: rc.old.clone(),
                new: rc.new.clone(),
                reason: format!("{} [function match]", rc.reason),
            });
        }
        Ok(cuts)
    }

    /// Match a single `CutRule` (single-function, multi-function, `calls`, or `locate`).
    pub fn match_patch(&mut self, rule: &CutRule) -> MatchResult<Vec<ResolvedCut>> {
        validate_cut_rule(rule).map_err(|e| MatchError(e.0))?;
        match &rule.kind {
            CutRuleKind::Single(spec) => {
                let start = self.locate_spec(spec)?;
                if let Some(check) = &spec.check {
                    check(self, start)?;
                }
                self.apply_cuts(start, &spec.cuts, rule.fps_60, false)
            }
            CutRuleKind::Multi(fns) => {
                let mut cuts = Vec::new();
                let mut starts = BTreeSet::new();
                let mut misses = Vec::new();
                let n = fns.len();
                for (i, spec) in fns.iter().enumerate() {
                    let sub_rule = CutRule {
                        name: rule.name.clone(),
                        alias_only: rule.alias_only,
                        fps_60: rule.fps_60,
                        kind: CutRuleKind::Single(spec.clone()),
                    };
                    match self.match_patch(&sub_rule) {
                        Err(e) => {
                            misses.push(format!(
                                "function {} of {n} ({} bytes): {e}",
                                i + 1,
                                spec.size
                            ));
                        }
                        Ok(got) => {
                            let start = got[0].offset - spec.cuts[0].delta;
                            if !starts.insert(start) {
                                misses.push(format!(
                                    "function {} of {n} matched a function another one did",
                                    i + 1
                                ));
                            } else {
                                cuts.extend(got);
                            }
                        }
                    }
                }
                if !misses.is_empty() {
                    let mut msg = misses.join("; ");
                    if misses.len() < n {
                        msg.push_str(&format!("; the other {} matched", n - misses.len()));
                    }
                    return Err(MatchError(msg));
                }
                Ok(cuts)
            }
            CutRuleKind::Calls { symbols, find } => {
                let (start, calls) = locate_callers(self, symbols)?;
                let raw_cuts = find(self, start, &calls)?;
                let end = self.functions[&start];
                validate_cuts(&raw_cuts, end - start, rule.fps_60).map_err(|e| MatchError(e.0))?;
                self.apply_cuts(start, &raw_cuts, rule.fps_60, true)
            }
            CutRuleKind::Locate { locate } => {
                let entries = locate(self)?;
                if entries.is_empty() {
                    return Err(MatchError(
                        "image-anchored cut rule must return (start, cuts) or [(start, cuts), ...]"
                            .to_owned(),
                    ));
                }
                let mut cuts = Vec::new();
                let mut starts = BTreeSet::new();
                for (start, raw_cuts) in entries {
                    let Some(&end) = self.functions.get(&start) else {
                        return Err(MatchError(format!(
                            "located start {start:#x} is not a verified unwind function"
                        )));
                    };
                    if !starts.insert(start) {
                        return Err(MatchError(format!(
                            "located function {start:#x} matched more than once"
                        )));
                    }
                    validate_cuts(&raw_cuts, end - start, rule.fps_60)
                        .map_err(|e| MatchError(e.0))?;
                    cuts.extend(self.apply_cuts(start, &raw_cuts, rule.fps_60, true)?);
                }
                Ok(cuts)
            }
        }
    }

    /// Prepare a verified single-function JSON recipe from one reviewed cut.
    pub fn recipe(
        &mut self,
        offset: usize,
        old: &str,
        new: &str,
        name: &str,
    ) -> MatchResult<JsonSingleRule> {
        let ob = decode_hex(old).map_err(|e| MatchError(e.0))?;
        let starts: Vec<usize> = self
            .functions
            .iter()
            .filter_map(|(&s, &e)| {
                if s <= offset && offset + ob.len() <= e {
                    Some(s)
                } else {
                    None
                }
            })
            .collect();
        if starts.len() != 1 {
            return Err(MatchError(
                "cut must belong to exactly one complete unwind function".to_owned(),
            ));
        }
        let start = starts[0];
        let size = self.functions[&start] - start;
        let fp = self.fingerprint(start)?;
        let rule = CutRule {
            name: name.to_owned(),
            alias_only: false,
            fps_60: false,
            kind: CutRuleKind::Single(FunctionSpec {
                size,
                fingerprints: vec![fp.clone()],
                cuts: vec![RelativeCut {
                    delta: offset - start,
                    old: old.to_owned(),
                    new: new.to_owned(),
                    reason: name.to_owned(),
                }],
                called_by: None,
                check: None,
            }),
        };
        validate_cut_rule(&rule).map_err(|e| MatchError(e.0))?;
        if self.image.get(offset..offset + ob.len()) != Some(ob.as_slice()) {
            return Err(MatchError("original bytes do not match".to_owned()));
        }
        self.match_patch(&rule)?;
        Ok(JsonSingleRule {
            name: name.to_owned(),
            size,
            fingerprints: vec![fp],
            cuts: vec![(
                offset - start,
                old.to_owned(),
                new.to_owned(),
                name.to_owned(),
            )],
        })
    }

    /// Prepare a verified single- or multi-function JSON recipe from several reviewed cuts.
    pub fn patch_recipe(
        &mut self,
        cuts: &[(usize, String, String, String)],
        name: &str,
    ) -> MatchResult<JsonRecipe> {
        let mut by_fn: BTreeMap<usize, Vec<RelativeCut>> = BTreeMap::new();
        for (offset, old, new, reason) in cuts {
            let ob = decode_hex(old).map_err(|e| MatchError(e.0))?;
            let starts: Vec<usize> = self
                .functions
                .iter()
                .filter_map(|(&s, &e)| {
                    if s <= *offset && *offset + ob.len() <= e {
                        Some(s)
                    } else {
                        None
                    }
                })
                .collect();
            if starts.len() != 1 {
                return Err(MatchError(format!(
                    "cut at {offset:#x} must belong to exactly one complete unwind function"
                )));
            }
            if self.image.get(*offset..*offset + ob.len()) != Some(ob.as_slice()) {
                return Err(MatchError(format!(
                    "original bytes do not match at {offset:#x}"
                )));
            }
            by_fn.entry(starts[0]).or_default().push(RelativeCut {
                delta: *offset - starts[0],
                old: old.clone(),
                new: new.clone(),
                reason: reason.clone(),
            });
        }
        let mut specs = Vec::new();
        let mut json_parts = Vec::new();
        for (s, fn_cuts) in by_fn {
            let size = self.functions[&s] - s;
            let fp = self.fingerprint(s)?;
            json_parts.push(JsonFnPart {
                size,
                fingerprints: vec![fp.clone()],
                cuts: fn_cuts
                    .iter()
                    .map(|c| (c.delta, c.old.clone(), c.new.clone(), c.reason.clone()))
                    .collect(),
            });
            specs.push(FunctionSpec {
                size,
                fingerprints: vec![fp],
                cuts: fn_cuts,
                called_by: None,
                check: None,
            });
        }
        let rule = if specs.len() == 1 {
            let Some(one) = specs.into_iter().next() else {
                return Err(MatchError("empty cuts".to_owned()));
            };
            CutRule {
                name: name.to_owned(),
                alias_only: false,
                fps_60: false,
                kind: CutRuleKind::Single(one),
            }
        } else {
            CutRule {
                name: name.to_owned(),
                alias_only: false,
                fps_60: false,
                kind: CutRuleKind::Multi(specs),
            }
        };
        validate_cut_rule(&rule).map_err(|e| MatchError(e.0))?;
        self.match_patch(&rule)?;
        if json_parts.len() == 1 {
            let Some(p) = json_parts.into_iter().next() else {
                return Err(MatchError("empty cuts".to_owned()));
            };
            Ok(JsonRecipe::Single(JsonSingleRule {
                name: name.to_owned(),
                size: p.size,
                fingerprints: p.fingerprints,
                cuts: p.cuts,
            }))
        } else {
            Ok(JsonRecipe::Multi(JsonMultiRule {
                name: name.to_owned(),
                functions: json_parts,
            }))
        }
    }
}

fn normalize_reg_base(r: &str) -> String {
    let bytes = r.as_bytes();
    if bytes.len() >= 2 && bytes[1..].iter().all(|b| b.is_ascii_digit()) {
        if bytes[0] == b'w' {
            return format!("x{}", &r[1..]);
        }
        if matches!(bytes[0], b'b' | b'h' | b's' | b'd' | b'q' | b'v') {
            return format!("v{}", &r[1..]);
        }
    }
    r.to_owned()
}

fn locate_callers(
    module: &mut MatchImage<'_>,
    syms: &[String],
) -> MatchResult<(usize, Vec<usize>)> {
    if syms.is_empty() {
        return Err(MatchError("invalid calls anchor".to_owned()));
    }
    let mut found = module.callers(&syms[0]);
    for sym in &syms[1..] {
        let other = module.callers(sym);
        found.retain(|s, _| other.contains_key(s));
    }
    if found.len() != 1 {
        let label = if syms.len() == 1 {
            syms[0].clone()
        } else {
            syms.join(" and ")
        };
        return Err(MatchError(format!(
            "{} functions call {label} (need exactly one)",
            found.len()
        )));
    }
    let Some((start, offsets)) = found.into_iter().next() else {
        return Err(MatchError("no caller".to_owned()));
    };
    Ok((start, offsets))
}

/// Validate function size/name/fingerprints.
pub fn validate_function(
    name: &str,
    size: usize,
    fingerprints: &[String],
) -> std::result::Result<(), ValidationError> {
    if name.is_empty() || size == 0 || (size & 3) != 0 {
        return Err(ValidationError("invalid function size/name".to_owned()));
    }
    if fingerprints.is_empty() {
        return Err(ValidationError("missing function fingerprints".to_owned()));
    }
    for digest in fingerprints {
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(ValidationError("invalid function fingerprint".to_owned()));
        }
    }
    Ok(())
}

/// Validate `called_by` locator.
pub fn validate_called_by(
    caller: &CalledBy,
    name: &str,
) -> std::result::Result<(), ValidationError> {
    validate_function(name, caller.size, &caller.fingerprints)?;
    if (caller.call & 3) != 0 || caller.call >= caller.size {
        return Err(ValidationError("invalid function-relative call".to_owned()));
    }
    Ok(())
}

/// Validate function-relative cuts against `size` and PC-relative replacement rules.
pub fn validate_cuts(
    cuts: &[RelativeCut],
    size: usize,
    position_independent: bool,
) -> std::result::Result<(), ValidationError> {
    if cuts.is_empty() {
        return Err(ValidationError("function patch has no cuts".to_owned()));
    }
    let mut used = BTreeSet::new();
    for c in cuts {
        let ob = decode_hex(&c.old)?;
        let nb = decode_hex(&c.new)?;
        if c.reason.is_empty()
            || ob.is_empty()
            || nb.is_empty()
            || (ob.len() & 3) != 0
            || (nb.len() & 3) != 0
            || (c.delta & 3) != 0
            || (!position_independent && ob.len() != nb.len())
            || c.delta + ob.len() > size
        {
            return Err(ValidationError("invalid function-relative cut".to_owned()));
        }
        for pos in c.delta..c.delta + ob.len() {
            if !used.insert(pos) {
                return Err(ValidationError("overlapping cuts".to_owned()));
            }
        }
        if position_independent {
            for (side, raw) in [("original", &ob), ("replacement", &nb)] {
                for &ch in raw.as_chunks::<4>().0 {
                    let w = u32::from_le_bytes(ch);
                    if is_pc_relative(w) {
                        return Err(ValidationError(format!(
                            "fps_60 {side} must not contain PC-relative instructions"
                        )));
                    }
                }
            }
        } else {
            for (i, &ch) in nb.as_chunks::<4>().0.iter().enumerate() {
                let w = u32::from_le_bytes(ch);
                let in_fn_branch = relative_branch(w).is_some_and(|(_, d)| {
                    let t = (c.delta + i * 4) as i64 + d;
                    t >= 0 && t < size as i64
                });
                if is_pc_relative(w) && !in_fn_branch {
                    return Err(ValidationError(
                        "replacement must not contain PC-relative instructions, except branches inside the matched function"
                            .to_owned(),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Validate a `CutRule`.
pub fn validate_cut_rule(rule: &CutRule) -> std::result::Result<(), ValidationError> {
    if rule.alias_only && rule.fps_60 {
        return Err(ValidationError(
            "alias_only and fps_60 cannot both be set".to_owned(),
        ));
    }
    if rule.name.is_empty() {
        return Err(ValidationError("invalid function size/name".to_owned()));
    }
    match &rule.kind {
        CutRuleKind::Single(spec) => {
            validate_function(&rule.name, spec.size, &spec.fingerprints)?;
            if let Some(cb) = &spec.called_by {
                validate_called_by(cb, &rule.name)?;
            }
            validate_cuts(&spec.cuts, spec.size, rule.fps_60)?;
        }
        CutRuleKind::Multi(fns) => {
            if fns.len() < 2 {
                return Err(ValidationError(
                    "a patch of several functions needs at least two".to_owned(),
                ));
            }
            for spec in fns {
                validate_function(&rule.name, spec.size, &spec.fingerprints)?;
                if let Some(cb) = &spec.called_by {
                    validate_called_by(cb, &rule.name)?;
                }
                validate_cuts(&spec.cuts, spec.size, rule.fps_60)?;
            }
        }
        CutRuleKind::Calls { symbols, .. } => {
            if symbols.is_empty()
                || symbols.iter().any(|s| s.is_empty())
                || symbols.iter().collect::<BTreeSet<_>>().len() != symbols.len()
            {
                return Err(ValidationError(
                    "an anchored function patch names the imported symbol it calls".to_owned(),
                ));
            }
        }
        CutRuleKind::Locate { .. } => {}
    }
    Ok(())
}

/// Resolve verified cuts across grouped alternative implementations without mutating `image`.
pub fn resolve(
    module: &mut MatchImage<'_>,
    rules: &[CutRule],
    red: bool,
    report: &mut dyn FnMut(&str),
    outcomes: Option<&mut Vec<CutOutcome>>,
    alias_only: Option<&mut BTreeSet<usize>>,
    fps_60: Option<&mut BTreeSet<usize>>,
) -> MatchResult<Vec<ResolvedCut>> {
    if rules.is_empty() {
        return Ok(Vec::new());
    }
    // Preserve first-seen group order as in Python dict.
    let mut group_order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<&CutRule>> = HashMap::new();
    for r in rules {
        if !groups.contains_key(&r.name) {
            group_order.push(r.name.clone());
        }
        groups.entry(r.name.clone()).or_default().push(r);
    }

    let mut cuts = Vec::new();
    let mut outcomes = outcomes;
    let mut alias_only = alias_only;
    let mut fps_60 = fps_60;

    for name in group_order {
        let alts = &groups[&name];
        let mut found: Vec<(usize, &CutRule, Vec<ResolvedCut>)> = Vec::new();
        let mut misses: Vec<String> = Vec::new();
        for (idx, rule) in alts.iter().enumerate() {
            match module.match_patch(rule) {
                Ok(got) => found.push((idx + 1, *rule, got)),
                Err(e) => misses.push(e.0),
            }
        }
        if found.len() != 1 {
            let why = if !found.is_empty() {
                format!("{} implementations match (need exactly one)", found.len())
            } else {
                misses.join("; ")
            };
            let prefix = if red { "[RED] " } else { "" };
            report(&format!("{prefix}function patch '{name}' skipped: {why}"));
            if let Some(ref mut out) = outcomes {
                out.push(CutOutcome {
                    name: name.clone(),
                    offsets: None,
                    why,
                });
            }
            continue;
        }
        let (i, matched_rule, got) = found.remove(0);
        if let Some(ref mut ao) = alias_only {
            if matched_rule.alias_only {
                ao.extend(got.iter().map(|c| c.offset));
            }
        }
        if let Some(ref mut f60) = fps_60 {
            if matched_rule.fps_60 {
                f60.extend(got.iter().map(|c| c.offset));
            }
        }
        let offs_str = got
            .iter()
            .map(|c| format!("{:#x}", c.offset))
            .collect::<Vec<_>>()
            .join(", ");
        let suffix = if alts.len() > 1 {
            format!(" (implementation {i} of {})", alts.len())
        } else {
            String::new()
        };
        report(&format!(
            "function patch '{name}': matched at {offs_str}{suffix}"
        ));
        if let Some(ref mut out) = outcomes {
            out.push(CutOutcome {
                name: name.clone(),
                offsets: Some(got.iter().map(|c| c.offset).collect()),
                why: format!("implementation {i} of {}", alts.len()),
            });
        }
        cuts.extend(got);
    }

    let mut occupied = BTreeSet::new();
    for c in &cuts {
        let len = c.old.len() / 2;
        for pos in c.offset..c.offset + len {
            if !occupied.insert(pos) {
                return Err(MatchError("function patches overlap".to_owned()));
            }
        }
    }
    Ok(cuts)
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}
