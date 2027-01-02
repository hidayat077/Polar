//! Dynamic proc-loader census (GL / NVN `GetProcAddress` loaders): maps GOT/global slots
//! populated by name and counts call sites outside the loader (port of `dm/tools/loader_census.py`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use polar_core::{nso, EnvOverlay, PolarError, Result};

/// Result of analyzing a module's proc-loader slots and external call sites.
#[derive(Debug, Clone)]
pub struct LoaderCensusReport {
    /// `slot_addr -> joined symbol name(s)`
    pub slots: BTreeMap<u64, String>,
    /// `symbol_name -> reference count outside loader`
    pub refs: BTreeMap<String, usize>,
    /// `symbol_name -> sorted call/load offsets`
    pub sites: BTreeMap<String, Vec<usize>>,
}

impl LoaderCensusReport {
    /// Format the report identically to `loader_census.py`.
    pub fn format_lines(&self, want_sites: &[String]) -> Vec<String> {
        let mut fams: HashMap<String, usize> = HashMap::new();
        for nm in self.slots.values() {
            let prefix = if nm.starts_with("gl") {
                nm.get(..2).unwrap_or(nm)
            } else {
                nm.get(..3).unwrap_or(nm)
            };
            *fams.entry(prefix.to_owned()).or_insert(0) += 1;
        }
        let mut fam_list: Vec<(String, usize)> = fams.into_iter().collect();
        fam_list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let fam_summary = fam_list
            .iter()
            .take(6)
            .map(|(k, v)| format!("{k}* {v}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut lines = Vec::new();
        lines.push(format!(
            "{} slots stored by a loader ({fam_summary}); {} loaded by other code:",
            self.slots.len(),
            self.refs.len()
        ));
        for (nm, cnt) in &self.refs {
            lines.push(format!("  {cnt:4}  {nm}"));
        }
        for nm in want_sites {
            let offs = self
                .sites
                .get(nm)
                .map(|v| {
                    v.iter()
                        .map(|x| format!("{x:#x}"))
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            lines.push(format!("{nm}: {offs}"));
        }
        lines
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

#[inline]
fn adrp(w: u32, pc: u64) -> Option<(u32, u64)> {
    if (w & 0x9F00_0000) != 0x9000_0000 {
        return None;
    }
    let mut imm = ((i64::from((w >> 5) & 0x7FFFF) << 2) | i64::from((w >> 29) & 3)) << 12;
    if (imm & (1i64 << 32)) != 0 {
        imm -= 1i64 << 33;
    }
    Some((w & 31, ((pc as i64 & !0xFFF) + imm) as u64))
}

#[inline]
fn addimm(w: u32) -> Option<(u32, u32, u64)> {
    if (w & 0xFFC0_0000) == 0x9100_0000 {
        Some((w & 31, (w >> 5) & 31, u64::from((w >> 10) & 0xFFF)))
    } else {
        None
    }
}

#[inline]
fn ldr64(w: u32) -> Option<(u32, u32, u64)> {
    if (w & 0xFFC0_0000) == 0xF940_0000 {
        Some((w & 31, (w >> 5) & 31, u64::from((w >> 10) & 0xFFF) * 8))
    } else {
        None
    }
}

#[inline]
fn is_call(w: u32) -> bool {
    (w & 0xFC00_0000) == 0x9400_0000 || (w & 0xFFFF_FC1F) == 0xD63F_0000
}

#[inline]
fn is_str_x0(w: u32, base: u32) -> bool {
    (w & 0xFFC0_03FF) == (0xF900_0000 | (base << 5)) && ((w >> 10) & 0xFFF) == 0
}

#[inline]
fn str_x0(w: u32) -> Option<(u32, u64)> {
    if (w & 0xFFC0_001F) == 0xF900_0000 {
        Some(((w >> 5) & 31, u64::from((w >> 10) & 0xFFF) * 8))
    } else {
        None
    }
}

/// Return `{address -> relocated target address}` from `DT_RELA` and `DT_RELR`.
pub fn got_values(img: &[u8]) -> HashMap<u64, u64> {
    let mut out = HashMap::new();
    let Some(mod0_u32) = rd32(img, 4) else {
        return out;
    };
    let mod0 = mod0_u32 as usize;
    if img.get(mod0..mod0 + 4) != Some(b"MOD0") {
        return out;
    }
    let Some(dyn_rel) = rd32(img, mod0 + 4) else {
        return out;
    };
    let dyn_off = (mod0 as i64 + i64::from(dyn_rel as i32)) as usize;
    let mut tags: HashMap<i64, u64> = HashMap::new();
    for k in 0..4096usize {
        let pos = dyn_off + k * 16;
        let (Some(t), Some(v)) = (rd64(img, pos), rd64(img, pos + 8)) else {
            break;
        };
        let tag = t as i64;
        if tag == 0 {
            break;
        }
        tags.entry(tag).or_insert(v);
    }
    if let (Some(&rela), Some(&relasz)) = (tags.get(&7), tags.get(&8)) {
        let symtab = tags.get(&6).copied();
        for k in 0..(relasz / 24) as usize {
            let pos = rela as usize + k * 24;
            let (Some(off), Some(info), Some(add)) =
                (rd64(img, pos), rd64(img, pos + 8), rd64(img, pos + 16))
            else {
                break;
            };
            let rtype = info & 0xFFFF_FFFF;
            if rtype == 1027 {
                out.insert(off, add);
            } else if (rtype == 257 || rtype == 1025) && symtab.is_some() {
                if let Some(st) = symtab {
                    let sym_off = st as usize + ((info >> 32) as usize) * 24 + 6;
                    if let (Some(shndx_b), Some(val)) =
                        (img.get(sym_off..sym_off + 2), rd64(img, sym_off + 2))
                    {
                        let shndx = u16::from_le_bytes([shndx_b[0], shndx_b[1]]);
                        if shndx != 0 {
                            out.insert(off, val.wrapping_add(add));
                        }
                    }
                }
            }
        }
    }
    if let (Some(&relr), Some(&relrsz)) = (tags.get(&36), tags.get(&35)) {
        let mut where_off = 0u64;
        for k in 0..(relrsz / 8) as usize {
            let Some(e) = rd64(img, relr as usize + k * 8) else {
                break;
            };
            if (e & 1) == 0 {
                where_off = e;
                if let Some(v) = rd64(img, where_off as usize) {
                    out.insert(where_off, v);
                }
                where_off += 8;
            } else {
                for b in 0..63u64 {
                    if ((e >> (b + 1)) & 1) != 0 {
                        let a = where_off + b * 8;
                        if let Some(v) = rd64(img, a as usize) {
                            out.insert(a, v);
                        }
                    }
                }
                where_off += 63 * 8;
            }
        }
    }
    out
}

/// Emit `(word_index, address)` for every 64-bit load whose base holds a known address.
pub fn known_loads(words: &[u32], got: &HashMap<u64, u64>) -> Vec<(usize, u64)> {
    let mut out = Vec::new();
    let mut val: HashMap<u32, Vec<u64>> = HashMap::new();
    for (i, &w) in words.iter().enumerate() {
        if let Some((rd, page)) = adrp(w, (i * 4) as u64) {
            val.insert(rd, vec![page]);
            continue;
        }
        if let Some((rd, rn, imm)) = addimm(w) {
            if let Some(base_vals) = val.get(&rn) {
                let next: Vec<u64> = base_vals.iter().map(|&x| x.wrapping_add(imm)).collect();
                val.insert(rd, next);
            } else {
                val.remove(&rd);
            }
            continue;
        }
        if let Some((rt, rn, off)) = ldr64(w) {
            let ats: Vec<u64> = val
                .get(&rn)
                .map(|vs| vs.iter().map(|&x| x.wrapping_add(off)).collect())
                .unwrap_or_default();
            let mut held = Vec::new();
            for at in ats {
                out.push((i, at));
                if let Some(&h) = got.get(&at) {
                    held.push(h);
                }
            }
            if !held.is_empty() {
                val.insert(rt, held);
            } else {
                val.remove(&rt);
            }
            continue;
        }
        let is_mov = (w & 0xFFE0_FFE0) == 0xAA00_03E0;
        let is_csel = (w & 0xFFE0_0C00) == 0x9A80_0000;
        if is_mov || is_csel {
            let rm = (w >> 16) & 31;
            let rn = (w >> 5) & 31;
            let ok = if is_csel {
                val.contains_key(&rm) && val.contains_key(&rn)
            } else {
                val.contains_key(&rm)
            };
            if ok {
                let mut merged = val.get(&rm).cloned().unwrap_or_default();
                if is_csel {
                    if let Some(v2) = val.get(&rn) {
                        merged.extend_from_slice(v2);
                    }
                }
                val.insert(w & 31, merged);
            } else {
                val.remove(&(w & 31));
            }
            continue;
        }
        if (w & 0xFC00_0000) == 0x9400_0000 || (w & 0xFFFF_FC1F) == 0xD63F_0000 {
            for k in 0..19 {
                val.remove(&k);
            }
            val.remove(&30);
            continue;
        }
        if (w & 0xFC00_0000) == 0x1400_0000 {
            for k in 0..19 {
                val.remove(&k);
            }
            val.remove(&29);
            val.remove(&30);
            continue;
        }
        if w == 0xD65F_03C0 || (w & 0xFFFF_FC1F) == 0xD61F_0000 {
            val.clear();
            continue;
        }
        if (w & 0x0A00_0000) == 0x0800_0000 {
            if (w & 0x3A00_0000) == 0x2800_0000 {
                if ((w >> 22) & 1) != 0 {
                    val.remove(&(w & 31));
                    val.remove(&((w >> 10) & 31));
                }
                if ((w >> 23) & 1) != 0 || ((w >> 24) & 1) == 0 {
                    val.remove(&((w >> 5) & 31));
                }
            } else {
                let load = if (w & 0x3B00_0000) == 0x3900_0000 {
                    ((w >> 22) & 3) != 0
                } else {
                    if (w & 0x3B20_0000) == 0x3800_0000 && ((w >> 10) & 1) != 0 {
                        val.remove(&((w >> 5) & 31));
                    }
                    ((w >> 22) & 3) != 0
                        || matches!(
                            w & 0x3F00_0000,
                            0x0800_0000 | 0x1800_0000 | 0x5800_0000 | 0x9800_0000
                        )
                };
                if load {
                    val.remove(&(w & 31));
                }
            }
            continue;
        }
        if (w & 0x1C00_0000) == 0x1400_0000 && (w & 0xFFF0_0000) != 0xD530_0000 {
            continue;
        }
        val.remove(&(w & 31));
    }
    out
}

fn read_ascii_cstr(img: &[u8], p: u64) -> Option<String> {
    let start = usize::try_from(p).ok()?;
    if start >= img.len() {
        return None;
    }
    let end_limit = (start + 256).min(img.len());
    let rel_nul = img[start..end_limit].iter().position(|&b| b == 0)?;
    if rel_nul == 0 {
        return None;
    }
    let slice = &img[start..start + rel_nul];
    if !slice.is_ascii() {
        return None;
    }
    String::from_utf8(slice.to_vec()).ok()
}

/// Analyze an uncompressed module image and text length.
pub fn analyze_image(img: &[u8], text_end: usize) -> LoaderCensusReport {
    let n = text_end.min(img.len()) / 4;
    let words: Vec<u32> = img[..n * 4]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| u32::from_le_bytes(c))
        .collect();
    let mut slot_names: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    let mut loader: BTreeSet<usize> = BTreeSet::new();
    let mut page: HashMap<u32, u64> = HashMap::new();

    if n >= 7 {
        for i in 4..n - 3 {
            if let Some((rd, p)) = adrp(words[i], (i * 4) as u64) {
                page.insert(rd, p);
            } else if let Some((rd, rn, imm)) = addimm(words[i]) {
                if let Some(&base) = page.get(&rn) {
                    page.insert(rd, base.wrapping_add(imm));
                }
            }
            if !is_call(words[i]) {
                continue;
            }
            let mut name: Option<String> = None;
            for k in (i - 4)..(i - 1) {
                if let (Some((rd, p)), Some((sd, sn, simm))) =
                    (adrp(words[k], (k * 4) as u64), addimm(words[k + 1]))
                {
                    if (rd == 0 || rd == 1) && sn == rd && sd == rd {
                        name = read_ascii_cstr(img, p.wrapping_add(simm));
                    }
                }
            }
            let Some(nm) = name else {
                continue;
            };
            let r = adrp(words[i + 1], ((i + 1) * 4) as u64);
            let l = ldr64(words[i + 2]);
            let s = str_x0(words[i + 1]);
            let s2 = str_x0(words[i + 2]);
            let at = if let (Some((rd, p)), Some((ld, ln, loff))) = (r, l) {
                if ln == rd && is_str_x0(words[i + 3], ld) {
                    Some(p.wrapping_add(loff))
                } else {
                    None
                }
            } else {
                None
            }
            .or_else(|| {
                if let (Some((rd, p)), Some((sb, soff))) = (r, s2) {
                    if sb == rd {
                        return Some(p.wrapping_add(soff));
                    }
                }
                if let Some((sb, soff)) = s {
                    if sb != 0 && sb != 1 {
                        if let Some(&p) = page.get(&sb) {
                            return Some(p.wrapping_add(soff));
                        }
                    }
                }
                None
            });
            let Some(at) = at else {
                continue;
            };
            let list = slot_names.entry(at).or_default();
            if !list.contains(&nm) {
                list.push(nm);
            }
            for step in 0..8 {
                loader.insert((i - 4 + step) * 4);
            }
        }
    }

    let mut slots: BTreeMap<u64, String> = BTreeMap::new();
    for (at, mut names) in slot_names {
        names.sort_by_key(|s| s.len());
        slots.insert(at, names.join(" / "));
    }

    let got = got_values(img);
    let mut refs: BTreeMap<String, usize> = BTreeMap::new();
    let mut sites: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, at) in known_loads(&words, &got) {
        let off = i * 4;
        if let Some(nm) = slots.get(&at) {
            if !loader.contains(&off) {
                *refs.entry(nm.clone()).or_insert(0) += 1;
                sites.entry(nm.clone()).or_default().push(off);
            }
        }
    }

    LoaderCensusReport { slots, refs, sites }
}

/// Load an NSO or raw binary image from `path` and run the loader census.
pub fn analyze_path(path: &Path, env: &EnvOverlay) -> Result<LoaderCensusReport> {
    let raw = fs::read(path).map_err(|e| PolarError::io(path.display().to_string(), e))?;
    if raw.starts_with(b"NSO0") {
        let m = nso::load_with_env(&raw, &path.to_string_lossy(), env)?;
        Ok(analyze_image(&m.image, m.text_end()))
    } else {
        Ok(analyze_image(&raw, raw.len()))
    }
}
